//! `rip doctor` and `rip setup` as a user runs them: an isolated HOME and RIPPERDOC_HOME, a fake
//! `claude` (it only ever answers `--version`) first in a PATH of its own, and no ripd, launchd,
//! systemd or Rex config of this machine anywhere near.

use serde_json::Value;
use std::{
    io::Write,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct World {
    base: PathBuf,
}

impl World {
    fn new(name: &str, claude: bool) -> Self {
        let base =
            std::env::temp_dir().join(format!("rip-doctor-it-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(base.join("home")).unwrap();
        if claude {
            // Anything but `--version` (a session would be `-p`, `--print`, stream-json ...) fails.
            script(
                &bin.join("claude"),
                "#!/bin/sh\n[ \"$1\" = --version ] && [ $# -eq 1 ] && { echo '9.9.9 (Claude Code)'; exit 0; }\ntouch \"$(dirname \"$0\")/../claude-session\"\nexit 9\n",
            );
        }
        // doctor must find ripd and must not start it.
        script(
            &bin.join("ripd"),
            "#!/bin/sh\ntouch \"$(dirname \"$0\")/../ripd-ran\"\n",
        );
        Self { base }
    }

    fn rip(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rip"));
        c.args(args)
            .env("HOME", self.base.join("home"))
            .env("RIPPERDOC_HOME", self.base.join("rip"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.base.join("bin").display()),
            )
            .env("COLORTERM", "truecolor")
            .env_remove("XDG_DATA_HOME")
            .env_remove("TERM_PROGRAM")
            .env_remove("REX_CONFIG")
            .env_remove("RIPPERDOC_REMOTE")
            .env_remove("RIPPERDOC_TOKEN")
            .env("NO_COLOR", "1");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.rip(args).output().unwrap()
    }
}

fn check<'a>(j: &'a Value, id: &str) -> &'a Value {
    j["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no check {id} in {j}"))
}

#[test]
fn a_fresh_machine_with_claude_passes_and_nothing_is_started() {
    let w = World::new("fresh", true);
    // A saved host that nobody listens on: offline is a warning, not a failure.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut add = w
        .rip(&[
            "host",
            "add",
            "dead",
            &format!("ws://127.0.0.1:{port}"),
            "--token-file",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    add.stdin.take().unwrap().write_all(b"tok\n").unwrap();
    assert!(add.wait_with_output().unwrap().status.success());
    let snapshot = |d: &Path| {
        let mut v: Vec<_> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        v.sort();
        v
    };
    let before = snapshot(&w.base.join("rip"));

    let out = w.run(&["doctor", "--json"]);
    let j: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    assert!(out.status.success(), "{j:#}");
    assert_eq!(j["ok"], true);
    assert_eq!(check(&j, "claude")["level"], "ok");
    assert!(
        check(&j, "claude")["message"]
            .as_str()
            .unwrap()
            .contains("9.9.9")
    );
    assert_eq!(check(&j, "ripd")["level"], "ok");
    assert!(
        check(&j, "ripd")["message"]
            .as_str()
            .unwrap()
            .contains("not running")
    );
    assert_eq!(check(&j, "truecolor")["level"], "ok");
    assert_eq!(check(&j, "host:dead")["level"], "warn");
    assert_eq!(check(&j, "service")["level"], "ok");
    // Read only: no ripd, no agent session, and the ripperdoc home is as it was.
    assert!(!w.base.join("ripd-ran").exists());
    assert!(!w.base.join("claude-session").exists());
    assert_eq!(snapshot(&w.base.join("rip")), before);

    // The same in words: marks, one-line fixes, the summary.
    let out = w.run(&["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("✓ claude 9.9.9"), "{text}");
    assert!(
        text.contains("! host dead is offline") && text.contains("    → "),
        "{text}"
    );
    assert!(text.contains("0 failure(s)"), "{text}");
}

#[test]
fn a_missing_claude_is_a_failure_with_a_fix_and_exit_one() {
    let w = World::new("noclaude", false);
    let out = w.run(&["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("✗ `claude` is not on PATH"), "{text}");
    assert!(text.contains("→ install Claude Code"), "{text}");
    let j: Value = serde_json::from_slice(&w.run(&["doctor", "--json"]).stdout).unwrap();
    assert_eq!(j["ok"], false);
}

#[test]
fn rex_wiring_is_read_from_the_rex_config_and_never_written() {
    let w = World::new("rex", true);
    let cfg = w.base.join("init.lua");
    let wired = "dofile(os.getenv(\"HOME\") .. \"/r/contrib/rex/ripperdoc.lua\")\n";
    let run = |text: &str| {
        std::fs::write(&cfg, text).unwrap();
        let out = w
            .rip(&["doctor", "--json"])
            .env("TERM_PROGRAM", "rex")
            .env("REX_CONFIG", &cfg)
            .output()
            .unwrap();
        assert!(out.status.success());
        let j: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            std::fs::read_to_string(&cfg).unwrap(),
            text,
            "doctor edited the Rex config"
        );
        (
            check(&j, "rex")["message"].clone(),
            check(&j, "rex-lua")["level"].clone(),
        )
    };
    let (rex, lua) = run("-- nothing here\n");
    assert_eq!(
        (rex.as_str().unwrap(), lua.as_str().unwrap()),
        ("running in Rex", "warn")
    );
    assert_eq!(run(wired).1, "ok");
}

#[test]
fn setup_prints_a_checklist_and_installs_the_skill_without_clobbering_edits() {
    let w = World::new("setup", true);
    let out = w.run(&["setup"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("rip doctor") && text.contains("rip setup skill"),
        "{text}"
    );

    // The default is ~/.claude/skills of HOME (a temp one here), --dir picks another.
    let out = w.run(&["setup", "skill"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("set up ripperdoc"),
        "{text}"
    );
    let skill = w.base.join("home/.claude/skills/ripperdoc-setup/SKILL.md");
    let body = std::fs::read_to_string(&skill).unwrap();
    assert!(body.starts_with("---\nname: ripperdoc-setup\n"), "{body}");
    assert!(
        skill
            .with_file_name("references")
            .join("config-keys.md")
            .is_file()
    );
    assert!(String::from_utf8_lossy(&w.run(&["setup", "skill"]).stdout).contains("up to date"));

    std::fs::write(&skill, "mine\n").unwrap();
    let out = w.run(&["setup", "skill"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--force"));
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), "mine\n");
    assert!(w.run(&["setup", "skill", "--force"]).status.success());
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), body);

    let dir = w.base.join("elsewhere");
    assert!(
        w.run(&["setup", "skill", "--dir", dir.to_str().unwrap()])
            .status
            .success()
    );
    assert!(dir.join("ripperdoc-setup/SKILL.md").is_file());
}
