//! Rex program resume (OSC 7577, https://www.superlogical.com/rex/docs/build/program-resume):
//! tells the terminal which command brings this `rip` back (the open thread) after the terminal
//! restarts. Only active when the terminal gave us `OSC7577_TOKEN`; a hint, never required.
//!
//! The token is taken out of the environment at startup (`init`), so no child of `rip` (ripd
//! autostart, git, gt, cargo, ...) inherits it: a child that could write to the terminal must not
//! be able to register a command that later runs with the user's rights.

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

const ENV: &str = "OSC7577_TOKEN";
/// The spec's minimum limits: total length (OSC prefix and ST included) and `argv` elements.
const MAX_LEN: usize = 2048;
const MAX_ARGV: usize = 64;

static TOKEN: OnceLock<String> = OnceLock::new();
/// What the terminal was last told (argv, cwd), so an unchanged state is not reported again.
static LAST: Mutex<Option<(Vec<String>, String)>> = Mutex::new(None);

/// Call first in `main`, before any thread exists (removing an environment variable is only
/// sound then).
pub fn init() {
    let token = std::env::var(ENV).ok();
    // SAFETY: single-threaded here, see above.
    unsafe { std::env::remove_var(ENV) };
    if let Some(t) = token.filter(|t| valid_token(t)) {
        let _ = TOKEN.set(t);
    }
}

/// For the exec that turns this process into a newer `rip`: the same program, which reports
/// again, so it keeps the token (a child would not).
pub fn keep_for_exec(cmd: &mut std::process::Command) -> &mut std::process::Command {
    match TOKEN.get() {
        Some(t) => cmd.env(ENV, t),
        None => cmd,
    }
}

/// Report how to reopen what the TUI shows: `thread` is (id, cwd) of the open thread, `None` at
/// home. Does nothing unless the terminal offers resume, or while the state is unchanged.
pub fn sync(thread: Option<(&str, &str)>) {
    let Some(token) = TOKEN.get() else { return };
    let argv = argv(thread.map(|t| t.0));
    // A remote thread's directory is on the other machine.
    let cwd = thread
        .filter(|_| crate::conn::remote_url().is_none())
        .map(|t| t.1.to_string())
        .filter(|c| !c.is_empty())
        .or_else(|| std::env::current_dir().ok()?.to_str().map(String::from))
        .unwrap_or_default();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref().is_some_and(|l| l.0 == argv && l.1 == cwd) {
        return;
    }
    let cwd_opt = (!cwd.is_empty()).then_some(cwd.as_str());
    // A command that cannot be reported must not leave the earlier one in its place.
    let seq = sequence(
        token,
        std::process::id(),
        now(),
        &Body::Resume(&argv, cwd_opt),
    )
    .or_else(|| sequence(token, std::process::id(), now(), &Body::Clear));
    *last = Some((argv, cwd));
    if let Some(seq) = seq {
        send(&seq);
    }
}

/// The user ended `rip`: nothing to resume. Never call it on SIGHUP/SIGTERM or a lost terminal,
/// which is exactly when the record is needed.
pub fn clear() {
    let Some(token) = TOKEN.get() else { return };
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(seq) = sequence(token, std::process::id(), now(), &Body::Clear) {
        send(&seq);
    }
}

/// `rip [--host NAME | --remote URL] [tui --thread ID]`. The remote token is never part of it (it would be
/// stored by the terminal): a resumed remote session needs RIPPERDOC_TOKEN in its environment.
fn argv(thread: Option<&str>) -> Vec<String> {
    let exe = rip_proto::exe_on_disk()
        .ok()
        .filter(|p| p.is_absolute())
        .and_then(|p| p.to_str().map(String::from))
        .unwrap_or_else(|| "rip".into());
    let mut v = vec![exe];
    // A saved host reopens by name (its token stays in the hosts file); an ad-hoc remote by URL.
    if let Some(name) = crate::conn::host_name() {
        v.extend(["--host".into(), name]);
    } else if let Some(url) = crate::conn::remote_url() {
        v.extend(["--remote".into(), url]);
    }
    if let Some(id) = thread {
        v.extend(["tui".into(), "--thread".into(), id.into()]);
    }
    v
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn send(seq: &str) {
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = tty.write_all(seq.as_bytes());
    }
}

/// 22 to 64 characters of `[A-Za-z0-9_-]`.
fn valid_token(t: &str) -> bool {
    (22..=64).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

enum Body<'a> {
    Resume(&'a [String], Option<&'a str>),
    Clear,
}

/// The whole sequence, or `None` when the spec does not allow it: no element, more than 64,
/// a first element that is neither a bare name nor an absolute path, a control character, a
/// relative `cwd`, or more than 2048 bytes in total.
fn sequence(token: &str, pid: u32, time: u64, body: &Body) -> Option<String> {
    let text_ok = |s: &str| !s.chars().any(char::is_control);
    let mut b = format!("pid={pid}:time={time}");
    match body {
        Body::Clear => b.push_str(":clear=1"),
        Body::Resume(argv, cwd) => {
            let first = argv.first()?;
            let command = first.starts_with('/')
                || !(first.is_empty() || first.starts_with('-') || first.contains('/'));
            if !command || argv.len() > MAX_ARGV || !argv.iter().all(|a| text_ok(a)) {
                return None;
            }
            let enc: Vec<_> = argv.iter().map(|a| STANDARD.encode(a)).collect();
            b.push_str(&format!(":argv={}", enc.join(",")));
            if let Some(cwd) = cwd {
                if !cwd.starts_with('/') || !text_ok(cwd) {
                    return None;
                }
                b.push_str(&format!(":cwd={}", STANDARD.encode(cwd)));
            }
        }
    }
    // Plain SHA-256 of the body, ":" and the token (not an HMAC); the mac comes last.
    let mac = Sha256::digest(format!("{b}:{token}"));
    let seq = format!("\x1b]7577;{b}:mac={mac:x}\x1b\\");
    (seq.len() <= MAX_LEN).then_some(seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "dummy-token-replace-me";

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn resume(pid: u32, argv: &[&str], cwd: Option<&str>) -> Option<String> {
        sequence(TOKEN, pid, 1795543200, &Body::Resume(&strs(argv), cwd))
    }

    /// The reports of the spec (their `mac`s are the real hashes for this token).
    #[test]
    fn spec_vectors() {
        let nvim = resume(
            74877,
            &[
                "nvim",
                "-S",
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim",
            ],
            None,
        );
        assert_eq!(
            nvim.unwrap(),
            "\x1b]7577;pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b\x1b\\"
        );
        let clear = sequence(TOKEN, 74877, 1795543200, &Body::Clear);
        assert_eq!(
            clear.unwrap(),
            "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
        );
        let lazygit = resume(74877, &["lazygit"], Some("/home/user/src/project"));
        assert_eq!(
            lazygit.unwrap(),
            "\x1b]7577;pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1\x1b\\"
        );
    }

    /// Computed by hand: `printf 'pid=7:time=1700000000:argv=cmlw,LS1yZW1vdGU=,d3M6Ly9ob3N0Lw==,dHVp,LS10aHJlYWQ=,dC0x:cwd=L3RtcA==:dummy-token-replace-me' | shasum -a 256`.
    #[test]
    fn thread_report_matches_a_hand_computed_mac() {
        let argv = strs(&["rip", "--remote", "ws://host/", "tui", "--thread", "t-1"]);
        let seq = sequence(TOKEN, 7, 1700000000, &Body::Resume(&argv, Some("/tmp"))).unwrap();
        let body = "pid=7:time=1700000000:argv=cmlw,LS1yZW1vdGU=,d3M6Ly9ob3N0Lw==,dHVp,LS10aHJlYWQ=,dC0x:cwd=L3RtcA==";
        let mac = "1c8cbe84dec5caa4749fd3f489af3b12830238b6652f6534e0fae15bdb9c6f42";
        assert_eq!(seq, format!("\x1b]7577;{body}:mac={mac}\x1b\\"));
    }

    /// What is reported is what `rip` itself accepts: the thread comes back, home is plain `rip`.
    #[test]
    fn reported_argv_is_parsed_by_rip() {
        use clap::Parser;
        let thread = crate::Args::try_parse_from(argv(Some("t-1"))).unwrap();
        assert!(matches!(
            thread.cmd,
            Some(crate::Cli::Tui { thread: Some(t) }) if t == "t-1"
        ));
        let home = crate::Args::try_parse_from(argv(None)).unwrap();
        assert!(home.cmd.is_none());
        assert!(
            argv(None)[0].starts_with('/'),
            "the running executable, as an absolute path"
        );
    }

    #[test]
    fn argv_must_be_reportable() {
        let ok = |a: &[&str]| resume(1, a, None).is_some();
        assert!(ok(&["rip"]));
        assert!(ok(&["/usr/bin/rip", "tui"]));
        assert!(
            ok(&["rip", "", "-x"]),
            "an empty argument is allowed after the first"
        );
        assert!(!ok(&[]));
        assert!(!ok(&[""]), "an empty command");
        assert!(!ok(&["./rip"]), "relative path");
        assert!(!ok(&["bin/rip"]), "relative path");
        assert!(!ok(&["-rip"]), "a bare command cannot start with -");
        assert!(!ok(&["rip", "a\nb"]), "control character");
        assert!(!ok(&["rip", "a\u{85}b"]), "C1 control character");
        let many: Vec<&str> = std::iter::repeat_n("a", 65).collect();
        assert!(!ok(&many), "more than 64 elements");
        assert!(resume(1, &["rip"], Some("rel")).is_none(), "relative cwd");
        assert!(
            resume(1, &["rip"], Some("/a\tb")).is_none(),
            "control character in cwd"
        );
    }

    #[test]
    fn the_whole_sequence_fits_2048_bytes() {
        let at = |n: usize| {
            let id = "x".repeat(n);
            resume(1, &["rip", id.as_str()], None)
        };
        // Largest argument that still fits, found by the check itself (base64 grows by 4/3).
        let fit = (1..2048).take_while(|n| at(*n).is_some()).last().unwrap();
        assert!(fit > 1000);
        assert!(at(fit).unwrap().len() <= 2048);
        assert!(at(fit + 1).is_none());
    }

    #[test]
    fn token_must_be_22_to_64_url_safe_characters() {
        assert!(valid_token(&"a".repeat(22)));
        assert!(valid_token(&"A_-9".repeat(16)));
        assert!(!valid_token(&"a".repeat(21)));
        assert!(!valid_token(&"a".repeat(65)));
        assert!(!valid_token(&format!("{}!", "a".repeat(22))));
        assert!(!valid_token(&format!("{}:", "a".repeat(22))));
        assert!(!valid_token(""));
    }
}
