//! `rip doctor`: is this install able to run ripperdoc, and what is the one-line fix when it is not.
//! Read-only: it never starts ripd, never starts an agent session (`claude --version` and `ripd --version`
//! only, with a timeout), never edits a config. The checks are pure functions of an [`Env`] and of what the
//! daemons answered, so they are tested without touching the machine they run on.

use crate::{
    conn::{self, Target, TokenRejected},
    service,
};
use serde_json::json;
use std::{
    collections::HashMap,
    io::IsTerminal,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// `claude --version` gets this long; a probe never waits for a hung binary.
const CLAUDE_SECS: u64 = 5;
/// Every daemon (this machine's and each saved host's) gets this long to answer, all at once.
const PROBE: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Check {
    pub id: String,
    pub level: Level,
    pub msg: String,
    /// One line: what to run. An ok check may carry one as a hint.
    pub fix: Option<String>,
}

fn check(id: &str, level: Level, msg: impl Into<String>, fix: Option<String>) -> Check {
    Check {
        id: id.into(),
        level,
        msg: msg.into(),
        fix,
    }
}
fn ok(id: &str, msg: impl Into<String>) -> Check {
    check(id, Level::Ok, msg, None)
}
fn hint(id: &str, msg: impl Into<String>, fix: impl Into<String>) -> Check {
    check(id, Level::Ok, msg, Some(fix.into()))
}
fn warn(id: &str, msg: impl Into<String>, fix: impl Into<String>) -> Check {
    check(id, Level::Warn, msg, Some(fix.into()))
}
fn fail(id: &str, msg: impl Into<String>, fix: impl Into<String>) -> Check {
    check(id, Level::Fail, msg, Some(fix.into()))
}

/// What the checks look at, injected so a test can describe any machine.
pub struct Env {
    /// The user's `$HOME` (service files, Rex config, `~/.t3`).
    pub user_home: PathBuf,
    /// `$RIPPERDOC_HOME`.
    pub rip_home: PathBuf,
    /// The directories of `$PATH`.
    pub path: Vec<PathBuf>,
    /// The directory of this `rip`: its sibling `ripd` is what autostart starts.
    pub exe_dir: Option<PathBuf>,
    pub vars: HashMap<String, String>,
}

impl Env {
    pub fn real() -> Self {
        Self {
            user_home: std::env::var_os("HOME").unwrap_or_default().into(),
            rip_home: rip_proto::home_dir(),
            path: std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect(),
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(Path::to_path_buf)),
            vars: std::env::vars().collect(),
        }
    }

    fn var(&self, k: &str) -> Option<&str> {
        self.vars
            .get(k)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    fn rex_running(&self) -> bool {
        self.var("TERM_PROGRAM")
            .is_some_and(|t| t.eq_ignore_ascii_case("rex"))
            || self.vars.keys().any(|k| k.starts_with("REX_"))
    }

    /// `$REX_CONFIG` (the file, or the directory holding `init.lua`), else `~/.config/rex/init.lua`.
    fn rex_config(&self) -> PathBuf {
        match self.var("REX_CONFIG") {
            Some(p) if Path::new(p).is_dir() => Path::new(p).join("init.lua"),
            Some(p) => p.into(),
            None => self.user_home.join(".config/rex/init.lua"),
        }
    }

    /// Rex is in use on this machine: running in it, or configured.
    fn rex_relevant(&self) -> bool {
        self.rex_running() || self.rex_config().exists()
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
        find_in(&self.path, name)
    }
}

/// The first executable file called `name` in `dirs`.
fn find_in(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    dirs.iter().map(|d| d.join(name)).find(|p| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// What a daemon answered when asked for its status.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Probe {
    Up {
        version: Option<String>,
        /// Routines that fire on a webhook.
        webhooks: usize,
    },
    Down(String),
    /// A remote ripd answered 401.
    Rejected,
}

fn status(c: &mut conn::Conn) -> anyhow::Result<(Option<String>, usize)> {
    let v = c.call("daemon.status", json!({}))?;
    // A ripd that predates `routine.list` simply has none.
    let webhooks = c
        .call("routine.list", json!({}))
        .ok()
        .and_then(|r| {
            r.as_array().map(|a| {
                a.iter()
                    .filter(|x| x["schedule"]["type"] == "webhook")
                    .count()
            })
        })
        .unwrap_or(0);
    Ok((v["version"].as_str().map(String::from), webhooks))
}

/// `local` first, then each saved host, all asked at the same time through `conn::on_each`; one
/// that has not answered in [`PROBE`] counts as down.
fn probe_all(targets: &[Target]) -> Vec<Probe> {
    let (tx, rx) = mpsc::channel();
    for (i, t) in targets.iter().cloned().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let r = conn::on_each(std::slice::from_ref(&t), false, status)
                .pop()
                .map_or_else(|| Err(anyhow::anyhow!("no answer")), |(_, r)| r);
            let _ = tx.send((
                i,
                match r {
                    Ok((version, webhooks)) => Probe::Up { version, webhooks },
                    Err(e) if e.downcast_ref::<TokenRejected>().is_some() => Probe::Rejected,
                    Err(e) => Probe::Down(format!("{e:#}")),
                },
            ));
        });
    }
    let end = Instant::now() + PROBE;
    let mut out = vec![Probe::Down(format!("no answer in {} s", PROBE.as_secs())); targets.len()];
    for _ in targets {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok((i, p)) => out[i] = p,
            Err(_) => break,
        }
    }
    out
}

// ---- the checks ---------------------------------------------------------------------------

/// `on_disk` is what `ripd --version` says, asked only while no ripd answers.
pub fn check_versions(mine: &str, local: &Probe, on_disk: Option<&str>) -> Check {
    match local {
        Probe::Up {
            version: Some(v), ..
        } if v == mine => ok("versions", format!("rip {mine} and ripd {v} match")),
        Probe::Up {
            version: Some(v), ..
        } => warn(
            "versions",
            format!("rip is {mine} but the running ripd is {v}"),
            "`rip reload --no-build` restarts ripd on the binaries on disk (reinstall rip and ripd together first)",
        ),
        Probe::Up { version: None, .. } => warn(
            "versions",
            format!("rip is {mine}; the running ripd is too old to report its version"),
            "`rip reload --no-build` restarts ripd on the binaries on disk",
        ),
        _ => match on_disk {
            Some(v) if v == mine => ok(
                "versions",
                format!("rip {mine} and the ripd binary {v} match (ripd is not running)"),
            ),
            Some(v) => warn(
                "versions",
                format!("rip is {mine} but the ripd binary is {v}"),
                "reinstall both together: `brew upgrade ripperdoc`, the install script again, or from a checkout `cargo install --locked --path crates/rip --path crates/ripd`",
            ),
            None => ok(
                "versions",
                format!("rip {mine}; ripd is not running, so its version is checked once it is"),
            ),
        },
    }
}

/// ripd answers on the socket, or can be started by the next `rip` (`ripd` next to it or on PATH).
pub fn check_ripd(local: &Probe, binary: Option<&Path>) -> Check {
    match (local, binary) {
        (Probe::Up { .. }, _) => ok("ripd", "ripd is running and answers on its socket"),
        (_, Some(b)) => ok(
            "ripd",
            format!(
                "ripd is not running; the next `rip` starts it ({})",
                b.display()
            ),
        ),
        (p, None) => fail(
            "ripd",
            format!(
                "ripd is not running and its binary is not next to rip or on PATH{}",
                match p {
                    Probe::Down(e) => format!(" ({e})"),
                    _ => String::new(),
                }
            ),
            "install both binaries: `brew install szamski/tap/ripperdoc`, the install script of the latest release, or from a checkout `cargo install --locked --path crates/rip --path crates/ripd`",
        ),
    }
}

/// Can ripd write its state: the home itself, or, before the first run, the nearest directory
/// above it that exists.
pub fn check_home(home: &Path) -> Check {
    let writable = |p: &Path| {
        std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()))
            // SAFETY: `access` only reads the NUL-terminated path.
            .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
    };
    let fix = format!("make it writable for you: `chmod u+w {}`", home.display());
    if home.exists() && !home.is_dir() {
        return fail(
            "home",
            format!("{} is a file, not a directory", home.display()),
            "move it away, or point RIPPERDOC_HOME at a directory",
        );
    }
    if home.is_dir() {
        return if writable(home) {
            ok("home", format!("{} is writable", home.display()))
        } else {
            fail("home", format!("{} is not writable", home.display()), fix)
        };
    }
    match home.ancestors().skip(1).find(|a| a.is_dir()) {
        Some(a) if writable(a) => ok(
            "home",
            format!("{} will be created on first run", home.display()),
        ),
        _ => fail(
            "home",
            format!("{} cannot be created here", home.display()),
            "point RIPPERDOC_HOME at a directory you can write",
        ),
    }
}

/// `claude` on PATH; `version` runs it with `--version` (and nothing else).
pub fn check_claude(
    found: Option<&Path>,
    version: &dyn Fn(&Path) -> Result<String, String>,
) -> Check {
    let Some(bin) = found else {
        return fail(
            "claude",
            "`claude` is not on PATH",
            "install Claude Code, run `claude` once to log in, and make sure its directory is on PATH",
        );
    };
    match version(bin) {
        Ok(v) => ok("claude", format!("claude {v} ({})", bin.display())),
        Err(e) => warn(
            "claude",
            format!(
                "{} found, but `claude --version` failed: {e}",
                bin.display()
            ),
            "run `claude --version` yourself; reinstall or update Claude Code when it fails",
        ),
    }
}

pub fn check_grok(found: Option<&Path>) -> Check {
    match found {
        Some(p) => ok("grok", format!("grok found ({})", p.display())),
        None => hint(
            "grok",
            "`grok` is not on PATH (optional: only the grok agent needs it)",
            "install the grok CLI if you want `agent=grok` threads",
        ),
    }
}

pub fn check_git(found: Option<&Path>) -> Check {
    match found {
        Some(p) => ok("git", format!("git found ({})", p.display())),
        None => warn(
            "git",
            "`git` is not on PATH: worktrees, the diff view and the branch in the header need it",
            "install git (macOS: `xcode-select --install`)",
        ),
    }
}

pub fn check_rex(env: &Env) -> Check {
    if env.rex_running() {
        ok("rex", "running in Rex")
    } else {
        ok("rex", "not running in Rex (optional integration)")
    }
}

pub fn check_truecolor(env: &Env) -> Check {
    match env.var("COLORTERM") {
        Some("truecolor" | "24bit") => ok("truecolor", "truecolor terminal (COLORTERM)"),
        other => warn(
            "truecolor",
            format!(
                "COLORTERM is {}: the neon logo and the cyberpunk theme approximate their colours",
                other.map_or("unset".into(), |v| format!("'{v}'"))
            ),
            "use a truecolor terminal (or `export COLORTERM=truecolor` if yours is one); Settings `color` picks 256 or 16",
        ),
    }
}

/// Nothing can be detected: say how to look.
pub fn check_nerd_font() -> Check {
    hint(
        "nerd-font",
        "Nerd Font cannot be detected from here (icons=unicode works without one)",
        "check: `printf '\\ue0a0 \\uf121\\n'` shows two icons, not boxes; then Settings `icons` = nerd",
    )
}

pub fn check_rx(env: &Env) -> Check {
    match env.find("rx") {
        Some(p) => ok("rx", format!("rx wrapper on PATH ({})", p.display())),
        None if env.rex_relevant() => warn(
            "rx",
            "the `rx` wrapper is not on PATH (optional: agent windows in Rex)",
            "`install -m755 contrib/rex/rx ~/.local/bin/rx && mkdir -p ~/.agents/bin && ln -sf ~/.local/bin/rx ~/.agents/bin/rx` from the repository",
        ),
        None => ok("rx", "`rx` wrapper not needed without Rex"),
    }
}

/// The `dofile(... "ripperdoc.lua")` line in the Rex config (read only: it is never edited).
pub fn check_rex_lua(env: &Env) -> Check {
    if !env.rex_relevant() {
        return ok("rex-lua", "Rex key mode not needed without Rex");
    }
    let cfg = env.rex_config();
    let fix = format!(
        "add to {}: dofile(os.getenv(\"HOME\") .. \"/<repo>/contrib/rex/ripperdoc.lua\"), then `rex config reload`",
        cfg.display()
    );
    match std::fs::read_to_string(&cfg) {
        Err(_) => warn(
            "rex-lua",
            format!(
                "no Rex config at {} (REX_CONFIG names another place)",
                cfg.display()
            ),
            fix,
        ),
        Ok(text)
            if text.lines().any(|l| {
                let l = l.trim();
                !l.starts_with("--") && l.contains("ripperdoc.lua")
            }) =>
        {
            ok(
                "rex-lua",
                format!("ripperdoc.lua is loaded from {}", cfg.display()),
            )
        }
        Ok(_) => warn(
            "rex-lua",
            format!(
                "{} does not load ripperdoc.lua (optional: key mode)",
                cfg.display()
            ),
            fix,
        ),
    }
}

/// One saved host.
pub fn check_host(name: &str, p: &Probe, mine: &str) -> Check {
    let id = format!("host:{name}");
    match p {
        Probe::Up {
            version: Some(v), ..
        } if v != mine => warn(
            &id,
            format!("host {name} is online with ripd {v}, this rip is {mine}"),
            format!("update rip and ripd on {name} to {mine}"),
        ),
        Probe::Up { version, .. } => ok(
            &id,
            format!(
                "host {name} is online (ripd {})",
                version.as_deref().unwrap_or("?")
            ),
        ),
        Probe::Down(e) => warn(
            &id,
            format!("host {name} is offline: {e}"),
            "check `tailscale status` and that its ripd runs with --ws (`rip service install --ws 127.0.0.1:7878` there)",
        ),
        Probe::Rejected => fail(
            &id,
            format!("host {name} rejected the token"),
            format!(
                "`rip host add {name} <url> --token-file FILE` with the token `rip token` prints on that host"
            ),
        ),
    }
}

pub fn check_service(env: &Env) -> Check {
    let f = service::Kind::here().file(&env.user_home);
    if f.exists() {
        ok(
            "service",
            format!("login service installed ({})", f.display()),
        )
    } else {
        hint(
            "service",
            "no login service (ripd starts on first use)",
            "optional, for a machine reached over --ws: `rip service install --dry-run`",
        )
    }
}

/// Webhook routines need the hook token that `ripd --ws` creates.
pub fn check_webhook(local: &Probe, hook_token: bool) -> Check {
    match local {
        Probe::Up { webhooks: 0, .. } => ok("webhook", "no webhook routines"),
        Probe::Up { webhooks, .. } if hook_token => ok(
            "webhook",
            format!("{webhooks} webhook routine(s); hook_token present"),
        ),
        Probe::Up { webhooks, .. } => warn(
            "webhook",
            format!("{webhooks} webhook routine(s) but no hook_token yet"),
            "start ripd with --ws (`rip service install --ws 127.0.0.1:7878`), then `rip token --hook`",
        ),
        _ => ok(
            "webhook",
            "webhook routines not checked (ripd is not running)",
        ),
    }
}

pub fn check_t3(env: &Env) -> Check {
    if env.user_home.join(".t3").is_dir() {
        hint(
            "t3",
            "T3 Code data found (~/.t3)",
            "bring it in: `rip import t3 --all-projects --list`; routines: `rip routine import-t3 ~/.t3/userdata/statev2.sqlite` (imported off)",
        )
    } else {
        ok("t3", "no T3 Code data")
    }
}

/// Every check. `hosts` are the saved hosts (name, answer); `claude_version` runs `BIN --version`
/// (for `claude`, and for `ripd` when it is not running).
pub fn run_checks(
    env: &Env,
    local: &Probe,
    hosts: &[(String, Probe)],
    claude_version: &dyn Fn(&Path) -> Result<String, String>,
) -> Vec<Check> {
    let ripd = env
        .exe_dir
        .as_ref()
        .map(|d| d.join("ripd"))
        .filter(|p| p.exists())
        .or_else(|| env.find("ripd"));
    // `ripd --version` only when ripd does not answer; it starts nothing.
    let on_disk = match (local, ripd.as_deref()) {
        (Probe::Up { .. }, _) | (_, None) => None,
        (_, Some(bin)) => claude_version(bin)
            .ok()
            .map(|v| v.strip_prefix("ripd ").unwrap_or(&v).to_string()),
    };
    let mut v = vec![
        check_versions(VERSION, local, on_disk.as_deref()),
        check_ripd(local, ripd.as_deref()),
        check_home(&env.rip_home),
        check_claude(env.find("claude").as_deref(), claude_version),
        check_grok(env.find("grok").as_deref()),
        check_git(env.find("git").as_deref()),
        check_rex(env),
        check_truecolor(env),
        check_nerd_font(),
        check_rx(env),
        check_rex_lua(env),
    ];
    if hosts.is_empty() {
        v.push(hint(
            "hosts",
            "no saved hosts",
            "optional, other machines running ripd: `rip host add NAME ws://... --token-file FILE`",
        ));
    }
    v.extend(hosts.iter().map(|(n, p)| check_host(n, p, VERSION)));
    v.push(check_service(env));
    v.push(check_webhook(
        local,
        env.rip_home.join("hook_token").exists(),
    ));
    v.push(check_t3(env));
    v
}

/// `BIN --version` with a deadline; the process is killed when it does not finish in time.
fn claude_version(bin: &Path) -> Result<String, String> {
    let mut child = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let end = Instant::now() + Duration::from_secs(CLAUDE_SECS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer in {CLAUDE_SECS} s"));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut so, &mut out);
    }
    if !status.success() {
        return Err(format!("exited with {status}"));
    }
    Ok(out
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(60)
        .collect())
}

pub fn render(checks: &[Check], color: bool) -> String {
    let paint = |level: Level, s: &str| {
        let code = match level {
            Level::Ok => "32",
            Level::Warn => "33",
            Level::Fail => "31",
        };
        if color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };
    let mut out = String::from("ripperdoc doctor\n");
    for c in checks {
        let mark = match c.level {
            Level::Ok => "✓",
            Level::Warn => "!",
            Level::Fail => "✗",
        };
        out += &format!("{} {}\n", paint(c.level, mark), c.msg);
        if let Some(f) = &c.fix {
            out += &format!("    → {f}\n");
        }
    }
    let n = |l| checks.iter().filter(|c| c.level == l).count();
    out += &format!(
        "\n{} ok, {} warning(s), {} failure(s)\n",
        n(Level::Ok),
        n(Level::Warn),
        n(Level::Fail)
    );
    out
}

pub fn to_json(checks: &[Check]) -> serde_json::Value {
    json!({
        "ok": checks.iter().all(|c| c.level != Level::Fail),
        "checks": checks.iter().map(|c| json!({
            "id": c.id, "level": c.level.name(), "message": c.msg, "fix": c.fix,
        })).collect::<Vec<_>>(),
    })
}

/// Prints the report; the exit code is 0 unless a check failed.
pub fn run(as_json: bool) -> anyhow::Result<i32> {
    let env = Env::real();
    // A broken hosts file is a finding, not a reason to skip the other checks.
    let (targets, hosts_err) = match conn::all_targets() {
        Ok(t) => (t, None),
        Err(e) => (vec![Target::Local], Some(format!("{e:#}"))),
    };
    let probes = probe_all(&targets);
    let hosts: Vec<(String, Probe)> = targets
        .iter()
        .zip(&probes)
        .skip(1)
        .map(|(t, p)| (t.label(), p.clone()))
        .collect();
    let mut checks = run_checks(&env, &probes[0], &hosts, &claude_version);
    if let Some(e) = hosts_err {
        checks.push(fail(
            "hosts",
            format!("the saved hosts cannot be read: {e}"),
            format!("fix or remove {}", env.rip_home.join("hosts").display()),
        ));
    }
    if as_json {
        println!("{}", to_json(&checks));
    } else {
        let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        print!("{}", render(&checks, color));
    }
    Ok(i32::from(checks.iter().any(|c| c.level == Level::Fail)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!(
            "rip-doctor-{}-{name}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn exe(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn env(base: &Path, vars: &[(&str, &str)]) -> Env {
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        Env {
            user_home: base.join("home"),
            rip_home: base.join("rip"),
            path: vec![bin],
            exe_dir: None,
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn up(v: &str) -> Probe {
        Probe::Up {
            version: Some(v.into()),
            webhooks: 0,
        }
    }

    #[test]
    fn versions_match_differ_or_wait_for_the_daemon() {
        assert_eq!(check_versions("1.0.0", &up("1.0.0"), None).level, Level::Ok);
        let c = check_versions("1.0.0", &up("0.9.0"), None);
        assert_eq!(c.level, Level::Warn);
        assert!(c.fix.unwrap().contains("rip reload --no-build"));
        let old = Probe::Up {
            version: None,
            webhooks: 0,
        };
        assert_eq!(check_versions("1.0.0", &old, None).level, Level::Warn);
        assert_eq!(
            check_versions("1.0.0", &Probe::Down("x".into()), None).level,
            Level::Ok
        );
        // Not running: the binary on disk is asked (`ripd --version`).
        let down = Probe::Down("x".into());
        assert_eq!(
            check_versions("1.0.0", &down, Some("1.0.0")).level,
            Level::Ok
        );
        let c = check_versions("1.0.0", &down, Some("0.9.0"));
        assert!(
            c.level == Level::Warn && c.msg.contains("ripd binary is 0.9.0"),
            "{c:?}"
        );
    }

    #[test]
    fn ripd_is_up_autostartable_or_missing() {
        let down = Probe::Down("refused".into());
        assert_eq!(check_ripd(&up("1"), None).level, Level::Ok);
        let c = check_ripd(&down, Some(Path::new("/x/ripd")));
        assert!(c.level == Level::Ok && c.msg.contains("starts it"), "{c:?}");
        let c = check_ripd(&down, None);
        assert!(c.level == Level::Fail && c.msg.contains("refused"), "{c:?}");
        let fix = c.fix.unwrap();
        assert!(
            fix.contains("brew install") && fix.contains("cargo install"),
            "{fix}"
        );
    }

    #[test]
    fn the_home_must_be_writable_or_creatable() {
        let base = tmp("home");
        assert_eq!(check_home(&base).level, Level::Ok);
        let later = check_home(&base.join("a/b/ripperdoc"));
        assert!(
            later.level == Level::Ok && later.msg.contains("created"),
            "{later:?}"
        );
        let file = base.join("file");
        std::fs::write(&file, "").unwrap();
        assert_eq!(check_home(&file).level, Level::Fail);
        // Root writes anywhere, so the read-only cases only mean something to other users.
        if unsafe { libc::geteuid() } != 0 {
            let ro = base.join("ro");
            std::fs::create_dir(&ro).unwrap();
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
            assert_eq!(check_home(&ro).level, Level::Fail);
            assert_eq!(check_home(&ro.join("ripperdoc")).level, Level::Fail);
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn claude_missing_fails_and_a_broken_one_warns() {
        let fine = |_: &Path| Ok("2.1.0 (Claude Code)".to_string());
        assert_eq!(check_claude(None, &fine).level, Level::Fail);
        let c = check_claude(Some(Path::new("/b/claude")), &fine);
        assert!(c.level == Level::Ok && c.msg.contains("2.1.0"), "{c:?}");
        let c = check_claude(Some(Path::new("/b/claude")), &|_| {
            Err("no answer in 5 s".into())
        });
        assert!(
            c.level == Level::Warn && c.msg.contains("no answer"),
            "{c:?}"
        );
    }

    #[test]
    fn claude_version_runs_only_version_and_gives_up_on_a_hung_binary() {
        let d = tmp("claude");
        let ok = d.join("claude");
        // Prints its arguments: anything but `--version` would show.
        std::fs::write(&ok, "#!/bin/sh\necho \"fake $*\"\n").unwrap();
        std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(claude_version(&ok).unwrap(), "fake --version");
        let bad = d.join("bad");
        std::fs::write(&bad, "#!/bin/sh\nexit 3\n").unwrap();
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(claude_version(&bad).unwrap_err().contains("exited"));
    }

    #[test]
    fn optional_tools_never_fail() {
        assert_eq!(check_grok(None).level, Level::Ok);
        assert_eq!(check_git(None).level, Level::Warn);
        assert_eq!(check_nerd_font().level, Level::Ok);
        assert!(check_nerd_font().fix.unwrap().contains("printf"));
    }

    #[test]
    fn truecolor_comes_from_colorterm() {
        let b = tmp("color");
        for (v, level) in [
            (vec![("COLORTERM", "truecolor")], Level::Ok),
            (vec![("COLORTERM", "24bit")], Level::Ok),
            (vec![("COLORTERM", "")], Level::Warn),
            (vec![], Level::Warn),
        ] {
            assert_eq!(check_truecolor(&env(&b, &v)).level, level, "{v:?}");
        }
    }

    #[test]
    fn rex_is_detected_from_term_program_or_rex_vars() {
        let b = tmp("rex");
        assert!(env(&b, &[("TERM_PROGRAM", "rex")]).rex_running());
        assert!(env(&b, &[("REX_BLOCK", "1")]).rex_running());
        assert!(!env(&b, &[("TERM_PROGRAM", "Apple_Terminal")]).rex_running());
        // Without Rex, its extras are not findings.
        let e = env(&b, &[]);
        assert_eq!(check_rx(&e).level, Level::Ok);
        assert_eq!(check_rex_lua(&e).level, Level::Ok);
    }

    #[test]
    fn rx_is_found_on_path_and_missing_only_matters_in_rex() {
        let b = tmp("rx");
        let e = env(&b, &[("TERM_PROGRAM", "rex")]);
        assert_eq!(check_rx(&e).level, Level::Warn);
        exe(&e.path[0], "rx");
        assert_eq!(check_rx(&e).level, Level::Ok);
    }

    #[test]
    fn the_lua_line_is_read_never_written() {
        let b = tmp("lua");
        let e = env(&b, &[("TERM_PROGRAM", "rex")]);
        // No config yet.
        let c = check_rex_lua(&e);
        assert!(c.level == Level::Warn && c.fix.unwrap().contains("dofile"));
        let cfg = e.rex_config();
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        // A commented-out line does not count.
        let text = "-- dofile(\"/r/contrib/rex/ripperdoc.lua\")\nrex.bind()\n";
        std::fs::write(&cfg, text).unwrap();
        assert_eq!(check_rex_lua(&e).level, Level::Warn);
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), text);
        std::fs::write(
            &cfg,
            "dofile(os.getenv(\"HOME\") .. \"/r/contrib/rex/ripperdoc.lua\")\n",
        )
        .unwrap();
        assert_eq!(check_rex_lua(&e).level, Level::Ok);
    }

    #[test]
    fn rex_config_follows_the_env_var_to_a_file_or_a_directory() {
        let b = tmp("rexcfg");
        let dir = b.join("cfgdir");
        std::fs::create_dir_all(&dir).unwrap();
        let e = env(&b, &[("REX_CONFIG", dir.to_str().unwrap())]);
        assert_eq!(e.rex_config(), dir.join("init.lua"));
        let e = env(&b, &[("REX_CONFIG", "/x/my.lua")]);
        assert_eq!(e.rex_config(), Path::new("/x/my.lua"));
        assert_eq!(
            env(&b, &[]).rex_config(),
            b.join("home/.config/rex/init.lua")
        );
    }

    #[test]
    fn a_host_is_online_offline_mismatched_or_rejected() {
        assert_eq!(check_host("mini", &up("1.0.0"), "1.0.0").level, Level::Ok);
        let c = check_host("mini", &up("0.9.0"), "1.0.0");
        assert!(c.level == Level::Warn && c.id == "host:mini", "{c:?}");
        let c = check_host("mini", &Probe::Down("timed out".into()), "1.0.0");
        assert!(c.level == Level::Warn && c.msg.contains("offline"), "{c:?}");
        // A rejected token is not "offline": retrying cannot fix it.
        let c = check_host("mini", &Probe::Rejected, "1.0.0");
        assert!(c.level == Level::Fail && c.fix.unwrap().contains("rip host add mini"));
    }

    #[test]
    fn the_service_is_a_file_in_the_service_managers_directory() {
        let b = tmp("svc");
        let e = env(&b, &[]);
        let c = check_service(&e);
        assert!(c.level == Level::Ok && c.fix.is_some(), "{c:?}");
        let f = service::Kind::here().file(&e.user_home);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "").unwrap();
        let c = check_service(&e);
        assert!(c.fix.is_none() && c.msg.contains("installed"), "{c:?}");
    }

    #[test]
    fn webhook_routines_need_the_hook_token() {
        let hooks = |n| Probe::Up {
            version: None,
            webhooks: n,
        };
        assert_eq!(check_webhook(&hooks(0), false).level, Level::Ok);
        assert_eq!(check_webhook(&hooks(2), true).level, Level::Ok);
        let c = check_webhook(&hooks(2), false);
        assert!(c.level == Level::Warn && c.fix.unwrap().contains("--ws"));
        assert_eq!(
            check_webhook(&Probe::Down("x".into()), false).level,
            Level::Ok
        );
    }

    #[test]
    fn t3_is_a_hint_not_a_read() {
        let b = tmp("t3");
        let e = env(&b, &[]);
        assert!(check_t3(&e).fix.is_none());
        // Only the directory's existence is looked at: nothing in it is read.
        std::fs::create_dir_all(e.user_home.join(".t3")).unwrap();
        let c = check_t3(&e);
        assert!(c.level == Level::Ok && c.fix.unwrap().contains("rip import t3"));
    }

    #[test]
    fn a_bare_machine_fails_only_where_ripperdoc_cannot_run() {
        let b = tmp("bare");
        let e = env(&b, &[]);
        let all = run_checks(&e, &Probe::Down("refused".into()), &[], &|_| Ok("x".into()));
        let failed: Vec<&str> = all
            .iter()
            .filter(|c| c.level == Level::Fail)
            .map(|c| c.id.as_str())
            .collect();
        // No ripd binary, no claude: exactly the two things that stop it.
        assert_eq!(failed, ["ripd", "claude"], "{all:#?}");
        // Every check has an id, a message, and a fix when it is not ok.
        assert!(all.iter().all(|c| !c.id.is_empty() && !c.msg.is_empty()));
        assert!(all.iter().all(|c| c.level == Level::Ok || c.fix.is_some()));
    }

    #[test]
    fn report_and_json_say_the_same_and_the_exit_follows_failures() {
        let cs = vec![
            ok("a", "fine"),
            warn("b", "meh", "do x"),
            fail("c", "broken", "do y"),
        ];
        let text = render(&cs, false);
        assert!(
            text.contains("✓ fine\n") && text.contains("! meh\n    → do x\n"),
            "{text}"
        );
        assert!(text.contains("✗ broken") && text.contains("1 ok, 1 warning(s), 1 failure(s)"));
        let j = to_json(&cs);
        assert_eq!(j["ok"], false);
        assert_eq!(j["checks"][1]["level"], "warn");
        assert_eq!(j["checks"][2]["fix"], "do y");
        assert_eq!(to_json(&cs[..2])["ok"], true);
    }
}
