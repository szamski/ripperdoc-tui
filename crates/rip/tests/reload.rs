//! `rip reload`: the build runs where `rip` runs, a failed one restarts nothing, a good one is
//! installed over the binaries in use and the daemon execs it. A fake `cargo` stands in for the
//! real one. Needs the `ripd` binary next to `rip` (`cargo test --workspace`).

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

struct World {
    home: PathBuf,
    root: PathBuf,
    repo: PathBuf,
    path: String,
}

impl Drop for World {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(self.home.join("ripd.lock")) {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(self.home.parent().unwrap());
    }
}

/// `<base>/root/bin/{rip,ripd}` (copies of the real ones: the install target), a repo with the two
/// crates, and a `cargo` that prints `cargo_body` of a script.
fn world(name: &str, cargo_body: &str) -> World {
    let base = std::env::temp_dir().join(format!("rr-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (home, root, repo, fake) = (
        base.join("h"),
        base.join("root"),
        base.join("repo"),
        base.join("fake"),
    );
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(&fake).unwrap();
    let rip = PathBuf::from(env!("CARGO_BIN_EXE_rip"));
    for b in ["rip", "ripd"] {
        std::fs::copy(rip.with_file_name(b), root.join("bin").join(b))
            .unwrap_or_else(|e| panic!("{b} must be built next to rip: {e}"));
    }
    for c in ["ripd", "rip"] {
        let d = repo.join("crates").join(c);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("Cargo.toml"), format!("[package]\nname = \"{c}\"\n")).unwrap();
    }
    let cargo = fake.join("cargo");
    std::fs::write(&cargo, cargo_body).unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", fake.display(), std::env::var("PATH").unwrap());
    World {
        home,
        root,
        repo,
        path,
    }
}

impl World {
    fn rip(&self, args: &[&str]) -> Output {
        Command::new(self.root.join("bin/rip"))
            .args(args)
            .current_dir(&self.repo)
            .env("RIPPERDOC_HOME", &self.home)
            .env("RIPPERDOC_REPO", &self.repo)
            .env("PATH", &self.path)
            .env("FAKE_LOG", self.home.join("cargo.log"))
            .env("FAKE_ROOT", &self.root)
            .env("FAKE_NEW", self.root.parent().unwrap().join("new"))
            .output()
            .unwrap()
    }

    fn status(&self) -> Value {
        self.try_status().unwrap()
    }

    /// `None` in the gap of an exec.
    fn try_status(&self) -> Option<Value> {
        let w = UnixStream::connect(self.home.join("ripd.sock")).ok()?;
        w.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
        let mut r = BufReader::new(w.try_clone().ok()?);
        let line = serde_json::to_string(&Rpc::request(1, "daemon.status", json!({}))).unwrap();
        writeln!(&w, "{line}").ok()?;
        let mut l = String::new();
        r.read_line(&mut l).ok()?;
        serde_json::from_str::<Rpc>(&l).ok()?.result
    }
}

impl World {
    /// The MCP `reload` tool of a plain thread (`--reload-only`), called the way an agent does,
    /// from the repository: the tool's result as `(is_error, text)`.
    fn mcp_reload(&self, args: Value) -> (bool, String) {
        let mut child = Command::new(self.root.join("bin/rip"))
            .args(["mcp", "--thread", "t1", "--reload-only", "--socket"])
            .arg(self.home.join("ripd.sock"))
            .current_dir(&self.repo)
            .env("RIPPERDOC_HOME", &self.home)
            .env("RIPPERDOC_REPO", &self.repo)
            .env("PATH", &self.path)
            .env("FAKE_LOG", self.home.join("cargo.log"))
            .env("FAKE_ROOT", &self.root)
            .env("FAKE_NEW", self.root.parent().unwrap().join("new"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "reload", "arguments": args}});
        writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
        let out = child.wait_with_output().unwrap();
        let r: Value = serde_json::from_str(text(&out.stdout).lines().next().unwrap()).unwrap();
        (
            r["result"]["isError"] == true,
            r["result"]["content"][0]["text"].as_str().unwrap().into(),
        )
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn a_failed_build_restarts_nothing() {
    let w = world(
        "fail",
        "#!/bin/sh\necho \"cargo $*\" >> \"$FAKE_LOG\"\necho 'error: boom in the compiler' >&2\nexit 101\n",
    );
    assert!(w.rip(&["ls"]).status.success());
    let before = w.status();

    let out = w.rip(&["reload"]);
    let err = text(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("nothing was restarted"), "{err}");
    assert!(
        err.contains("crates/ripd"),
        "the first failing crate is named: {err}"
    );
    // Not draining, same daemon, still answering: the agent was told, not the daemon.
    let after = w.status();
    assert_eq!(after["boot"], before["boot"]);
    assert_eq!(after["draining"], false);
    // The agent's tool says the same, in its result, and restarts nothing either.
    let (is_error, msg) = w.mcp_reload(json!({}));
    assert!(is_error, "{msg}");
    assert!(
        msg.contains("boom in the compiler") && msg.contains("nothing was restarted"),
        "{msg}"
    );
    assert_eq!(w.status()["boot"], before["boot"]);
    // The build was a cargo install of ripd, over the binaries in use, and stopped there.
    let log = std::fs::read_to_string(w.home.join("cargo.log")).unwrap();
    assert_eq!(log.lines().count(), 2, "one per call: {log}");
    assert!(
        log.contains(&format!(
            "install --locked --force --path crates/ripd --root {}",
            w.root.display()
        )),
        "{log}"
    );
}

#[test]
fn a_good_build_is_installed_and_the_daemon_execs_it() {
    // Like cargo install: the new file replaces the old one (a new inode), never overwrites it.
    let w = world(
        "ok",
        r#"#!/bin/sh
echo "cargo $*" >> "$FAKE_LOG"
while [ $# -gt 0 ]; do case "$1" in --path) p=$2;; --root) r=$2;; esac; shift; done
name=$(basename "$p")
cp "$FAKE_NEW/$name" "$r/bin/$name.tmp" && mv "$r/bin/$name.tmp" "$r/bin/$name"
"#,
    );
    // What "the build" produces: copies of the binaries, so it is the replacement that is run.
    let new = w.root.parent().unwrap().join("new");
    std::fs::create_dir_all(&new).unwrap();
    for b in ["rip", "ripd"] {
        std::fs::copy(w.root.join("bin").join(b), new.join(b)).unwrap();
    }
    assert!(w.rip(&["ls"]).status.success());
    let before = w.status();
    let ino = |p: &Path| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(p).unwrap());
    let (ripd_before, rip_before) = (ino(&w.root.join("bin/ripd")), ino(&w.root.join("bin/rip")));

    let out = w.rip(&["reload", "--timeout", "10"]);
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("ripd reloaded"), "{err}");
    let after = w.status();
    assert_ne!(after["boot"], before["boot"]);
    assert_eq!(after["pid"], before["pid"], "an exec keeps the pid");
    assert_eq!(after["draining"], false);
    assert_ne!(ino(&w.root.join("bin/ripd")), ripd_before);
    assert_ne!(ino(&w.root.join("bin/rip")), rip_before);
    let log = std::fs::read_to_string(w.home.join("cargo.log")).unwrap();
    let paths: Vec<&str> = log
        .lines()
        .map(|l| {
            l.split("--path ")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
        })
        .collect();
    assert_eq!(paths, ["crates/ripd", "crates/rip"], "daemon first: {log}");

    // --no-build only restarts; cargo is not called.
    let out = w.rip(&["reload", "--no-build"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_ne!(w.status()["boot"], after["boot"]);
    assert_eq!(
        std::fs::read_to_string(w.home.join("cargo.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );

    // The agent's tool: builds, asks for the restart and returns at once (nothing runs in this
    // test, so the daemon restarts as soon as it has been asked).
    let boot = w.status()["boot"].clone();
    let (is_error, msg) = w.mcp_reload(json!({}));
    assert!(!is_error, "{msg}");
    assert!(msg.starts_with("built and installed ripperdoc"), "{msg}");
    let t = std::time::Instant::now();
    while w.try_status().is_none_or(|s| s["boot"] == boot) {
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "the daemon did not restart"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let (is_error, msg) = w.mcp_reload(json!({"build": false}));
    assert!(!is_error && msg.starts_with("ripd restarts"), "{msg}");

    // --build outside the repository is an error that says what to do.
    let out = Command::new(w.root.join("bin/rip"))
        .args(["reload", "--build"])
        .current_dir(std::env::temp_dir())
        .env("RIPPERDOC_HOME", &w.home)
        .env_remove("RIPPERDOC_REPO")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("not inside the ripperdoc repository"),
        "{}",
        text(&out.stderr)
    );
}
