//! Stage 4 from the client side: `rip --remote ws://...` (token, no autostart), `rip token`,
//! `rip thread new --worktree` and `rip worktree ls`. Needs the `ripd` binary next to `rip`.

use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

const FAKE_AGENT: &str = r#"#!/bin/sh
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l; chunk hello-remote
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
cat >/dev/null
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn rip(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rip"));
    c.env("RIPPERDOC_HOME", home)
        .env_remove("RIPPERDOC_REMOTE")
        .env_remove("RIPPERDOC_TOKEN");
    c
}

fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

#[test]
fn remote_cli_and_worktree() {
    let base = std::env::temp_dir().join(format!("rip-rem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (server, client) = (base.join("s"), base.join("c"));
    let repo = base.join("repo");
    for d in [&server, &client, &repo] {
        std::fs::create_dir_all(d).unwrap();
    }
    let agent = base.join("agent.sh");
    std::fs::write(&agent, FAKE_AGENT).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("ws://127.0.0.1:{port}");
    let ripd = Path::new(env!("CARGO_BIN_EXE_rip")).with_file_name("ripd");
    assert!(
        ripd.exists(),
        "build the workspace first: {}",
        ripd.display()
    );
    // No real `claude` call to title the threads of a test.
    std::fs::write(server.join("config"), "auto_title=off\n").unwrap();
    let _d = Daemon(
        Command::new(ripd)
            .env("RIPPERDOC_HOME", &server)
            .env("RIPPERDOC_WS", format!("127.0.0.1:{port}"))
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(server.join("ripd.sock")).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }

    let token = ok(rip(&server).arg("token").output().unwrap());
    assert_eq!(token.len(), 64);
    // `client` is a different, empty home: nothing may start or touch a local daemon there.
    let remote = |args: &[&str]| {
        let mut c = rip(&client);
        c.args(["--remote", &url])
            .args(args)
            .env("RIPPERDOC_TOKEN", &token);
        c
    };
    assert_eq!(ok(remote(&["ls"]).output().unwrap()), "");

    let bad = rip(&client)
        .args(["--remote", &url, "--token", "wrong", "ls"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("rejected the token"));
    let none = rip(&client)
        .args(["--remote", &url, "ls"])
        .output()
        .unwrap();
    assert!(!none.status.success());
    assert!(String::from_utf8_lossy(&none.stderr).contains("needs a token"));
    // The token is also accepted from the environment; --remote can come from it too.
    let o = rip(&client)
        .env("RIPPERDOC_REMOTE", &url)
        .env("RIPPERDOC_TOKEN", &token)
        .arg("ls")
        .output()
        .unwrap();
    assert_eq!(ok(o), "");

    let id = ok(remote(&[
        "thread",
        "new",
        "--provider",
        "acp",
        "--worktree=wt1",
        "--cwd",
    ])
    .arg(&repo)
    .args(["hello", "--"])
    .arg(&agent)
    .output()
    .unwrap());
    let ls = ok(remote(&["ls"]).output().unwrap());
    assert!(
        ls.starts_with(&id[..8]) && ls.contains("worktree:rip/wt1"),
        "{ls}"
    );
    let wl = ok(remote(&["worktree", "ls"]).output().unwrap());
    assert!(wl.contains("rip/wt1") && wl.contains("worktrees"), "{wl}");

    // tail over the WebSocket: replay shows the whole turn.
    let mut tail = remote(&["tail", &id[..8], "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(tail.stdout.take().unwrap());
    let mut text = String::new();
    while !text.contains("hello-remote") {
        let mut l = String::new();
        assert!(
            out.read_line(&mut l).unwrap() > 0,
            "tail ended early: {text}"
        );
        text += &l;
    }
    let _ = tail.kill();
    let _ = tail.wait();

    assert!(!client.join("ripd.sock").exists() && !client.join("ripd.log").exists());
    let _ = std::fs::remove_dir_all(PathBuf::from(&base));
}
