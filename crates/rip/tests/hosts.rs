//! Stage 20 from the client side: two isolated ripd (this machine's unix socket, and one on a
//! loopback port that needs a token) behind `rip host`, `--host`, `--all-hosts`, `rip watch` and
//! `rip service --dry-run`. Nothing here touches the real ripperdoc home, launchd or systemd, and
//! fake `claude` / `grok` come first in PATH. Needs the `ripd` binary next to `rip`.

use std::{
    io::Read,
    net::TcpListener,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const FAKE_AGENT: &str = r#"#!/bin/sh
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
while read l; do
  case "$l" in *session/prompt*) chunk hi; echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}';; esac
done
"#;

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct World {
    base: PathBuf,
    /// The client's home, and the home of the ripd behind its unix socket.
    local: PathBuf,
    url: String,
    token: String,
    agent: PathBuf,
    _ripds: Vec<Proc>,
}

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl World {
    fn rip(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rip"));
        c.env("RIPPERDOC_HOME", &self.local)
            .env("HOME", self.base.join("home"))
            .env("PATH", self.path())
            .env("RIPPERDOC_NO_NOTIFY", "1")
            .env_remove("TERM_PROGRAM")
            .env_remove("RIPPERDOC_REMOTE")
            .env_remove("RIPPERDOC_TOKEN");
        c
    }

    fn path(&self) -> String {
        format!(
            "{}:{}",
            self.base.join("bin").display(),
            std::env::var("PATH").unwrap()
        )
    }

    fn dir(&self, name: &str) -> PathBuf {
        let d = self.base.join(name);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}

fn start(tag: &str) -> World {
    let base = std::env::temp_dir().join(format!("rip-hosts-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (local, remote) = (base.join("local"), base.join("remote"));
    for d in [&local, &remote, &base.join("bin"), &base.join("home")] {
        std::fs::create_dir_all(d).unwrap();
    }
    // Nothing may reach a real agent: these fail at once if anything starts them.
    for n in ["claude", "grok"] {
        script(&base.join("bin").join(n), "#!/bin/sh\nexit 1\n");
    }
    let agent = base.join("agent.sh");
    script(&agent, FAKE_AGENT);
    let ripd = Path::new(env!("CARGO_BIN_EXE_rip")).with_file_name("ripd");
    assert!(
        ripd.exists(),
        "build the workspace first: {}",
        ripd.display()
    );
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let path = format!(
        "{}:{}",
        base.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let mut ripds = Vec::new();
    for (home, ws) in [(&local, None), (&remote, Some(format!("127.0.0.1:{port}")))] {
        std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
        let mut c = Command::new(&ripd);
        c.env("RIPPERDOC_HOME", home)
            .env("PATH", &path)
            .env_remove("RIPPERDOC_WS");
        if let Some(ws) = ws {
            c.env("RIPPERDOC_WS", ws);
        }
        ripds.push(Proc(c.spawn().unwrap()));
        let t = Instant::now();
        while UnixStream::connect(home.join("ripd.sock")).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    // `ripd --ws` creates the token on start.
    let token = std::fs::read_to_string(remote.join("token"))
        .unwrap()
        .trim()
        .to_string();
    World {
        url: format!("ws://127.0.0.1:{port}"),
        base,
        local,
        token,
        agent,
        _ripds: ripds,
    }
}

fn ok(o: Output) -> String {
    assert!(
        o.status.success(),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

fn err(o: Output) -> String {
    assert!(
        !o.status.success(),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    String::from_utf8_lossy(&o.stderr).into()
}

#[test]
fn ls_and_routines_span_two_hosts() {
    let w = start("span");
    let (repo_l, repo_r) = (w.dir("repo-l"), w.dir("repo-r"));

    // Adding verifies: ok when it answers, offline (but saved) when it does not, and a rejected
    // token is not saved at all.
    let added = ok(w
        .rip()
        .args(["host", "add", "mini", &w.url, "--token", &w.token])
        .output()
        .unwrap());
    assert!(
        added.starts_with("ok ") && added.contains(env!("CARGO_PKG_VERSION")),
        "{added}"
    );
    let bad = err(w
        .rip()
        .args(["host", "add", "bad", &w.url, "--token", "wrong"])
        .output()
        .unwrap());
    assert!(
        bad.contains("not saved") && bad.contains("rejected the token"),
        "{bad}"
    );
    let file = w.base.join("tokenfile");
    std::fs::write(&file, "whatever\n").unwrap();
    let dead = ok(w
        .rip()
        .args(["host", "add", "dead", "ws://127.0.0.1:1", "--token-file"])
        .arg(&file)
        .output()
        .unwrap());
    assert!(dead.starts_with("offline "), "{dead}");
    let e = err(w
        .rip()
        .args(["host", "add", "Local", &w.url, "--token", "x"])
        .output()
        .unwrap());
    assert!(e.contains("invalid host name"), "{e}");
    let e = err(w
        .rip()
        .args(["host", "add", "x", "http://nope", "--token", "x"])
        .output()
        .unwrap());
    assert!(e.contains("ws://"), "{e}");
    let hosts = w.local.join("hosts");
    assert_eq!(
        std::fs::metadata(&hosts).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved = std::fs::read_to_string(&hosts).unwrap();
    assert!(
        saved.contains("mini ") && saved.contains("dead ") && !saved.contains("bad "),
        "{saved}"
    );

    let ls = ok(w.rip().args(["host", "ls"]).output().unwrap());
    let row = |name: &str| {
        ls.lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_default()
            .to_string()
    };
    assert!(row("local").contains("online"), "{ls}");
    assert!(
        row("mini").contains("online") && row("mini").contains(env!("CARGO_PKG_VERSION")),
        "{ls}"
    );
    assert!(row("dead").contains("offline"), "{ls}");

    // One thread on each ripd.
    let new = |host: Option<&str>, cwd: &Path| {
        let mut c = w.rip();
        if let Some(h) = host {
            c.args(["--host", h]);
        }
        c.args(["thread", "new", "--provider", "acp", "--cwd"])
            .arg(cwd)
            .args(["hello", "--"])
            .arg(&w.agent);
        ok(c.output().unwrap()).trim().to_string()
    };
    let (id_l, id_r) = (new(None, &repo_l), new(Some("mini"), &repo_r));

    // `--host` alone sees only that ripd; the merged list has both, plus the offline host as such.
    let only_remote = ok(w.rip().args(["--host", "mini", "ls"]).output().unwrap());
    assert!(
        only_remote.contains(&id_r[..8]) && !only_remote.contains(&id_l[..8]),
        "{only_remote}"
    );
    let all = ok(w.rip().args(["ls", "--all-hosts"]).output().unwrap());
    let line = |id: &str| {
        all.lines()
            .find(|l| l.contains(&id[..8]))
            .unwrap_or_default()
            .to_string()
    };
    assert!(line(&id_l).starts_with("local"), "{all}");
    assert!(line(&id_r).starts_with("mini"), "{all}");
    assert!(
        all.lines()
            .any(|l| l.starts_with("dead") && l.contains("offline")),
        "{all}"
    );
    let json: serde_json::Value = serde_json::from_str(&ok(w
        .rip()
        .args(["ls", "--all-hosts", "--json"])
        .output()
        .unwrap()))
    .unwrap();
    let hosts_of: Vec<_> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["host"].as_str().unwrap())
        .collect();
    assert_eq!(hosts_of.len(), 2);
    assert!(
        hosts_of.contains(&"local") && hosts_of.contains(&"mini"),
        "{json}"
    );

    // A routine lives on the host it was added to, and fires from there.
    let cwd_r = repo_r.to_str().unwrap();
    let added = ok(w
        .rip()
        .args([
            "routine", "add", "--host", "mini", "--title", "nightly", "--every", "1d", "--cwd",
            cwd_r, "do it",
        ])
        .output()
        .unwrap());
    assert!(added.contains("next"), "{added}");
    let rjson = |args: &[&str]| -> serde_json::Value {
        serde_json::from_str(&ok(w.rip().args(args).output().unwrap())).unwrap()
    };
    assert_eq!(
        rjson(&["--host", "mini", "routine", "ls", "--json"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        rjson(&["routine", "ls", "--json"])
            .as_array()
            .unwrap()
            .len(),
        0,
        "not on the local ripd"
    );
    let merged = rjson(&["routine", "ls", "--all-hosts", "--json"]);
    let merged = merged.as_array().unwrap();
    assert_eq!(
        (
            merged.len(),
            merged[0]["host"].as_str(),
            merged[0]["title"].as_str()
        ),
        (1, Some("mini"), Some("nightly"))
    );
    assert_eq!(
        merged[0]["cwd"].as_str(),
        Some(cwd_r),
        "the path is the host's, not canonicalised here"
    );
    let table = ok(w
        .rip()
        .args(["routine", "ls", "--all-hosts"])
        .output()
        .unwrap());
    assert!(
        table
            .lines()
            .any(|l| l.starts_with("mini") && l.contains("nightly")),
        "{table}"
    );
    assert!(
        table
            .lines()
            .any(|l| l.starts_with("dead") && l.contains("offline")),
        "{table}"
    );
    // A relative path means nothing on the other machine.
    let e = err(w
        .rip()
        .args([
            "routine", "add", "--host", "mini", "--title", "x", "--every", "1d", "p",
        ])
        .output()
        .unwrap());
    assert!(e.contains("absolute path"), "{e}");
    // Only a saved host (or `local`) can be named, and host management is local.
    let e = err(w.rip().args(["--host", "nope", "ls"]).output().unwrap());
    assert!(e.contains("no host 'nope'"), "{e}");
    ok(w.rip().args(["--host", "local", "ls"]).output().unwrap());
    let e = err(w
        .rip()
        .args(["--host", "mini", "host", "ls"])
        .output()
        .unwrap());
    assert!(e.contains("local ripperdoc home"), "{e}");

    ok(w.rip().args(["host", "rm", "dead"]).output().unwrap());
    assert!(!ok(w.rip().args(["ls", "--all-hosts"]).output().unwrap()).contains("dead"));
    assert!(err(w.rip().args(["host", "rm", "dead"]).output().unwrap()).contains("no saved host"));
}

#[test]
fn watch_tells_rex_when_a_thread_of_another_host_finishes() {
    let w = start("watch");
    ok(w.rip()
        .args(["host", "add", "mini", &w.url, "--token", &w.token])
        .output()
        .unwrap());
    let repo = w.dir("repo");
    let id = ok(w
        .rip()
        .args([
            "--host",
            "mini",
            "thread",
            "new",
            "--provider",
            "acp",
            "--cwd",
        ])
        .arg(&repo)
        .args(["--"])
        .arg(&w.agent)
        .output()
        .unwrap())
    .trim()
    .to_string();

    // In "Rex": the status goes to stdout, from a watch that is not quiet and from one that is
    // (RIPPERDOC_NO_NOTIFY stays set on it: it must write no record at all).
    let spawn_watch = |quiet: bool| {
        let mut cmd = w.rip();
        cmd.args(["watch", "--all-hosts"])
            .env("TERM_PROGRAM", "rex")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !quiet {
            cmd.env_remove("RIPPERDOC_NO_NOTIFY");
        }
        let mut child = cmd.spawn().unwrap();
        let out = Arc::new(Mutex::new(Vec::new()));
        let errs = Arc::new(Mutex::new(Vec::new()));
        for (mut pipe, sink) in [
            (
                Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>,
                out.clone(),
            ),
            (Box::new(child.stderr.take().unwrap()), errs.clone()),
        ] {
            std::thread::spawn(move || {
                let mut b = [0u8; 256];
                while let Ok(n) = pipe.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                    sink.lock().unwrap().extend_from_slice(&b[..n]);
                }
            });
        }
        (Proc(child), out, errs)
    };
    let (_watch, out, errs) = spawn_watch(false);
    let (_quiet, quiet_out, quiet_errs) = spawn_watch(true);
    let wait = |sink: &Arc<Mutex<Vec<u8>>>, want: &str| {
        let t = Instant::now();
        while !String::from_utf8_lossy(&sink.lock().unwrap()).contains(want) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "no {want:?} in {:?} / {:?}",
                String::from_utf8_lossy(&sink.lock().unwrap()),
                String::from_utf8_lossy(&errs.lock().unwrap())
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait(&errs, "local online");
    wait(&errs, "mini online");
    wait(&quiet_errs, "mini online");

    ok(w.rip()
        .args(["--host", "mini", "send", &id[..8], "go"])
        .output()
        .unwrap());
    // `done` as the thread's own record (`id=`), titled "mini · <project> · <thread>" (base64 of
    // "mini · r" opens the title), with the agent's app.
    wait(&out, "\x1b]7501;state=done:id=rip");
    let text = String::from_utf8_lossy(&out.lock().unwrap()).to_string();
    assert!(text.contains(":title=bWluaSDCtyBy"), "{text:?}");
    // The message is what the agent said ("hi", through `thread.result`), not "Turn finished".
    assert!(text.contains(":msg=aGk=\x1b"), "{text:?}");
    assert!(
        !text.contains("state=blocked") && !text.contains("state=error"),
        "{text:?}"
    );
    // The quiet one saw the same event and wrote nothing.
    std::thread::sleep(Duration::from_millis(500));
    let quiet = String::from_utf8_lossy(&quiet_out.lock().unwrap()).to_string();
    assert_eq!(quiet, "", "RIPPERDOC_NO_NOTIFY writes no status");
    // A TUI (this process, alive) now shows the thread: the next turn is not announced again.
    std::fs::create_dir_all(w.local.join("open")).unwrap();
    std::fs::write(
        w.local.join("open").join(&id),
        std::process::id().to_string(),
    )
    .unwrap();
    ok(w.rip()
        .args(["--host", "mini", "send", &id[..8], "go again"])
        .output()
        .unwrap());
    std::thread::sleep(Duration::from_secs(2));
    let text = String::from_utf8_lossy(&out.lock().unwrap()).to_string();
    assert_eq!(text.matches("state=done").count(), 1, "{text:?}");
}

#[test]
fn service_install_dry_run_prints_the_file_and_changes_nothing() {
    let w = start("service");
    let home = w.base.join("home");
    let o = w
        .rip()
        .args(["service", "install", "--ws", "127.0.0.1:7878", "--dry-run"])
        .output()
        .unwrap();
    let (stderr, stdout) = (String::from_utf8_lossy(&o.stderr).to_string(), ok(o));
    let (file, key) = if cfg!(target_os = "macos") {
        (
            "Library/LaunchAgents/dev.ripperdoc.ripd.plist",
            "<key>KeepAlive</key>",
        )
    } else {
        (".config/systemd/user/ripd.service", "Restart=always")
    };
    assert!(
        stderr.contains(&format!("would write {}", home.join(file).display())),
        "{stderr}"
    );
    assert!(stdout.contains(key) && stdout.contains("--ws"), "{stdout}");
    assert!(
        stdout.contains(&w.local.display().to_string()),
        "RIPPERDOC_HOME is baked in: {stdout}"
    );
    assert!(
        stdout.contains(
            Path::new(env!("CARGO_BIN_EXE_rip"))
                .with_file_name("ripd")
                .to_str()
                .unwrap()
        ),
        "{stdout}"
    );
    assert!(!home.join(file).exists(), "dry run wrote a file");
    ok(w.rip()
        .args(["service", "uninstall", "--dry-run"])
        .output()
        .unwrap());
    let status = ok(w.rip().args(["service", "status"]).output().unwrap());
    assert!(status.contains("not installed"), "{status}");
    let e = err(w
        .rip()
        .args(["service", "install", "--ws", "0.0.0.0:7878", "--dry-run"])
        .output()
        .unwrap());
    assert!(e.contains("loopback"), "{e}");
    let e = err(w
        .rip()
        .args(["--host", "local", "service", "status"])
        .output()
        .unwrap());
    assert!(e.contains("local ripperdoc home"), "{e}");
}
