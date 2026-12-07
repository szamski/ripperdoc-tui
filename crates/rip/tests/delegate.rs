//! Delegation to another machine, end to end on this one: two isolated ripd (A, and B behind a
//! loopback WebSocket that needs its token), linked with `rip host invite` / `rip host link`, and
//! an agent thread of A that uses the MCP tools of `rip mcp` with `host` to start, message, read
//! and list threads on B, and that is told by A's ripd when B's thread ends a turn. Both agents are
//! fake `claude` scripts; nothing touches the real ripperdoc home or another machine.
//! Needs the `ripd` binary next to `rip` (build the workspace: `cargo test --workspace`).

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio},
    time::{Duration, Instant},
};

// Answers every message with "reply to <message>"; `slow:` ones take a few seconds.
const FAKE_CLAUDE: &str = r#"#!/bin/bash
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read -r l; do
  text=$(echo "$l" | sed 's/.*"content":"\([^"]*\)".*/\1/')
  case "$text" in slow:*) sleep 4;; esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"reply to '"$text"'"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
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
    a: PathBuf,
    b: PathBuf,
    /// A directory on "machine" A and one on B.
    a_proj: PathBuf,
    b_proj: PathBuf,
    url: String,
    bin: PathBuf,
    a_ripd: Option<Proc>,
    _b_ripd: Proc,
}

fn start_ripd(home: &Path, bin: &Path, ws: Option<&str>) -> Proc {
    let ripd = Path::new(env!("CARGO_BIN_EXE_rip")).with_file_name("ripd");
    assert!(
        ripd.exists(),
        "build the workspace first: {}",
        ripd.display()
    );
    let _ = std::fs::remove_file(home.join("ripd.sock"));
    let mut c = Command::new(ripd);
    c.env("RIPPERDOC_HOME", home)
        .env("RIPPERDOC_REPO", "")
        .env("RIPPERDOC_NO_NOTIFY", "1")
        .env_remove("RIPPERDOC_WS")
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    if let Some(ws) = ws {
        c.env("RIPPERDOC_WS", ws);
    }
    let p = Proc(c.spawn().unwrap());
    let t = Instant::now();
    while UnixStream::connect(home.join("ripd.sock")).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    p
}

fn world(name: &str) -> World {
    let root = std::env::temp_dir().join(format!("rip-deleg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (a, b, bin) = (root.join("a"), root.join("b"), root.join("bin"));
    let (a_proj, b_proj) = (root.join("a-proj"), root.join("b-proj"));
    for d in [&a, &b, &bin, &a_proj, &b_proj] {
        std::fs::create_dir_all(d).unwrap();
    }
    let claude = bin.join("claude");
    std::fs::write(&claude, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let a_ripd = start_ripd(&a, &bin, None);
    let b_ripd = start_ripd(&b, &bin, Some(&format!("127.0.0.1:{port}")));
    World {
        a_proj: a_proj.canonicalize().unwrap(),
        b_proj: b_proj.canonicalize().unwrap(),
        url: format!("ws://127.0.0.1:{port}"),
        a,
        b,
        bin,
        a_ripd: Some(a_ripd),
        _b_ripd: b_ripd,
    }
}

fn rip(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rip"))
        .args(args)
        .env("RIPPERDOC_HOME", home)
        .env("RIPPERDOC_NO_NOTIFY", "1")
        .env("PATH", "/usr/bin:/bin")
        .env_remove("RIPPERDOC_REMOTE")
        .env_remove("RIPPERDOC_TOKEN")
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn rpc(home: &Path, method: &str, params: Value) -> Value {
    let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
    w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    writeln!(
        &w,
        "{}",
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
    )
    .unwrap();
    let mut l = String::new();
    BufReader::new(&w).read_line(&mut l).unwrap();
    let m: Value = serde_json::from_str(&l).unwrap();
    assert!(m["error"].is_null(), "{method}: {m}");
    m["result"].clone()
}

fn thread_on(home: &Path, id: &str) -> Value {
    rpc(home, "thread.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

fn root_thread(home: &Path, cwd: &Path) -> String {
    let t = rpc(
        home,
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": null}}, "cwd": cwd}),
    );
    t["id"].as_str().unwrap().to_string()
}

fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(40), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct Mcp {
    child: Child,
    w: ChildStdin,
    r: BufReader<ChildStdout>,
    id: u64,
}

fn mcp(home: &Path, thread: &str, dir: &Path) -> Mcp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rip"))
        .args(["mcp", "--thread", thread, "--plain", "--socket"])
        .arg(home.join("ripd.sock"))
        .current_dir(dir)
        .env("RIPPERDOC_HOME", home)
        .env_remove("RIPPERDOC_REPO")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    Mcp {
        w: child.stdin.take().unwrap(),
        r: BufReader::new(child.stdout.take().unwrap()),
        child,
        id: 0,
    }
}

impl Mcp {
    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        self.id += 1;
        writeln!(
            self.w,
            "{}",
            json!({"jsonrpc": "2.0", "id": self.id, "method": "tools/call",
                "params": {"name": name, "arguments": args}})
        )
        .unwrap();
        let mut l = String::new();
        self.r.read_line(&mut l).unwrap();
        let m: Value = serde_json::from_str(&l).unwrap();
        let r = &m["result"];
        (
            r["isError"] == true,
            r["content"][0]["text"].as_str().unwrap().to_string(),
        )
    }

    /// The id a successful `thread_create` reports (`created thread [HOST/]ID...`).
    fn create(&mut self, args: Value) -> String {
        let (err, text) = self.tool("thread_create", args);
        assert!(!err, "{text}");
        text.strip_prefix("created thread ")
            .and_then(|t| t.split([' ', ';']).next())
            .unwrap_or_else(|| panic!("{text}"))
            .to_string()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `rip host invite` on B and `rip host link` on A, as a person would do it.
fn link(w: &World) {
    let o = rip(&w.b, &["host", "invite", "--url", &w.url, "--name", "b"]);
    assert!(o.status.success(), "{}", text(&o));
    let line = String::from_utf8(o.stdout).unwrap();
    let f: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(f[..3], ["rip", "host", "link"], "{line}");
    assert_eq!(f[3..5], ["b", w.url.as_str()], "{line}");
    let o = rip(&w.a, &["host", "link", f[3], f[4], f[5]]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("ok") && text(&o).contains("host=\"b\""),
        "{}",
        text(&o)
    );
}

#[test]
fn link_proves_the_connection_and_never_prints_or_saves_a_bad_one() {
    let w = world("link");
    let token = std::fs::read_to_string(w.b.join("token")).unwrap();
    let token = token.trim();
    // The invite line is the one thing that carries the token; the placeholder is marked as one.
    let o = rip(&w.b, &["host", "invite", "--name", "Bee"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("rip host link bee wss://"));
    assert!(String::from_utf8_lossy(&o.stdout).contains(token));
    assert!(!String::from_utf8_lossy(&o.stderr).contains(token));
    // A wrong token: refused, not saved, and the token is not echoed.
    let o = rip(&w.a, &["host", "link", "b", &w.url, "not-the-token"]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("not saved") && !text(&o).contains("not-the-token"),
        "{}",
        text(&o)
    );
    // Nobody there: refused with the reason, not saved (`add` would save it as offline).
    let o = rip(&w.a, &["host", "link", "dead", "ws://127.0.0.1:1", token]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("cannot reach dead") && !text(&o).contains(token),
        "{}",
        text(&o)
    );
    assert!(!w.a.join("hosts").exists());
    // The right one: saved, and the host answers.
    link(&w);
    let hosts = std::fs::read_to_string(w.a.join("hosts")).unwrap();
    assert!(hosts.contains("b ws://127.0.0.1:") && hosts.contains(token));
    let o = rip(&w.a, &["host", "ls"]);
    assert!(text(&o).contains("online"), "{}", text(&o));
}

#[test]
fn an_agent_delegates_to_another_machine_and_is_told_when_it_finishes() {
    let w = world("flow");
    link(&w);
    let root = root_thread(&w.a, &w.a_proj);
    let mut m = mcp(&w.a, &root, &w.a_proj);

    // Needs a directory on the other machine, and a machine that is linked.
    let (err, t) = m.tool("thread_create", json!({"prompt": "x", "host": "b"}));
    assert!(err && t.contains("absolute path on b"), "{t}");
    let (err, t) = m.tool(
        "thread_create",
        json!({"prompt": "x", "host": "nope", "cwd": "/"}),
    );
    assert!(
        err && t.contains("no host 'nope'") && t.contains("b, local"),
        "{t}"
    );

    // The thread is made on B, below A's thread in depth, and A's thread is told when it answers.
    let id = m.create(json!({"prompt": "build it", "host": "b", "cwd": w.b_proj}));
    assert!(id.starts_with("b/"), "{id}");
    let id = id.trim_start_matches("b/").to_string();
    let far = thread_on(&w.b, &id);
    assert_eq!(far["created_by"], json!("remote:1"));
    assert_eq!(far["cwd"], json!(w.b_proj));
    assert!(thread_on(&w.a, &id).is_null(), "nothing was made on A");
    let told = until("the finished message in the creator's thread", || {
        let r = rpc(&w.a, "thread.result", json!({"thread": root}));
        let r = r["result"].as_str().unwrap().to_string();
        r.contains(&format!("thread b/{id}")).then_some(r)
    });
    assert!(
        told.contains("finished") && told.contains("reply to build it"),
        "{told}"
    );

    // Read, by prefix and with the id as the message wrote it; and the list names it the same way.
    for args in [
        json!({"thread": &id[..8], "host": "b"}),
        json!({"thread": format!("b/{id}")}),
    ] {
        let (err, t) = m.tool("thread_read", args);
        assert!(
            !err && t.contains(&format!("thread b/{id}"))
                && t.contains("state: idle")
                && t.contains("reply to build it")
                && !t.contains("remote:"),
            "{t}"
        );
    }
    let (err, list) = m.tool("thread_list", json!({"host": "b"}));
    assert!(!err && list.contains(&format!("b/{id}")), "{list}");
    let (_, local) = m.tool("thread_list", json!({}));
    // (The creator's title quotes the id, so look at the start of the rows.)
    assert!(!local.lines().any(|l| l.starts_with(&id)), "{local}");

    // A message goes to B's thread; its next turn is reported too.
    let (err, t) = m.tool(
        "thread_send",
        json!({"thread": format!("b/{id}"), "text": "and now this"}),
    );
    assert!(!err && t.contains(&format!("b/{id}")), "{t}");
    until("the second report", || {
        let r = rpc(&w.a, "thread.result", json!({"thread": root}));
        r["result"]
            .as_str()
            .unwrap()
            .contains("reply to and now this")
            .then_some(())
    });
    let (err, t) = m.tool("thread_read", json!({"thread": &id, "host": "b"}));
    assert!(!err && t.contains("reply to and now this"), "{t}");

    // An agent thread refuses to read what is not there.
    let (err, t) = m.tool("thread_read", json!({"thread": "zzzzzzzz", "host": "b"}));
    assert!(err && t.contains("no thread matches"), "{t}");
}

#[test]
fn a_thread_made_on_another_machine_works_in_its_creators_mode() {
    let w = world("mode");
    link(&w);
    // B's default for new threads is `auto`; a creator that has to ask must not get around that.
    for mode in ["default", "acceptEdits", "plan"] {
        let root = rpc(
            &w.a,
            "thread.create",
            json!({"provider": {"claude": {"permission_mode": mode}}, "cwd": w.a_proj}),
        )["id"]
            .as_str()
            .unwrap()
            .to_string();
        let id = mcp(&w.a, &root, &w.a_proj)
            .create(json!({"prompt": "work", "host": "b", "cwd": w.b_proj}))
            .trim_start_matches("b/")
            .to_string();
        assert_eq!(
            thread_on(&w.b, &id)["provider"]["claude"]["permission_mode"],
            json!(mode)
        );
    }
}

#[test]
fn the_report_still_comes_when_the_creators_ripd_restarts_meanwhile() {
    let mut w = world("restart");
    link(&w);
    let root = root_thread(&w.a, &w.a_proj);
    let id = {
        let mut m = mcp(&w.a, &root, &w.a_proj);
        m.create(json!({"prompt": "slow: take your time", "host": "b", "cwd": w.b_proj}))
    };
    let id = id.trim_start_matches("b/").to_string();
    assert_eq!(thread_on(&w.b, &id)["state"], json!("running"));
    // A's ripd goes away and comes back (a reload does the same) while B's thread still works.
    drop(w.a_ripd.take());
    w.a_ripd = Some(start_ripd(&w.a, &w.bin, None));
    let told = until("the report after the restart", || {
        let r = rpc(&w.a, "thread.result", json!({"thread": root}));
        let r = r["result"].as_str().unwrap().to_string();
        r.contains(&format!("thread b/{id}")).then_some(r)
    });
    assert!(told.contains("reply to slow: take your time"), "{told}");
}

#[test]
fn depth_and_message_limits_hold_across_machines() {
    let w = world("limits");
    link(&w);
    let root = root_thread(&w.a, &w.a_proj);
    // root -> c1 -> c2 on A, so what c2 starts on B is the third in the chain.
    let c1 = mcp(&w.a, &root, &w.a_proj).create(json!({"prompt": "go deeper"}));
    let c2 = mcp(&w.a, &c1, &w.a_proj).create(json!({"prompt": "go deeper"}));
    let mut m = mcp(&w.a, &c2, &w.a_proj);
    let far = m
        .create(json!({"prompt": "work", "host": "b", "cwd": w.b_proj}))
        .trim_start_matches("b/")
        .to_string();
    assert_eq!(thread_on(&w.b, &far)["created_by"], json!("remote:3"));
    // That thread cannot delegate any further, not on B and not back to A.
    let mut on_b = mcp(&w.b, &far, &w.b_proj);
    let (err, t) = on_b.tool("thread_create", json!({"prompt": "one too many"}));
    assert!(err && t.contains("at most 3 deep"), "{t}");
    // A thread that is already three deep on A cannot delegate either.
    let c3 = mcp(&w.a, &c2, &w.a_proj).create(json!({"prompt": "deeper still"}));
    assert!(c3.len() > 8);
    let mut m3 = mcp(&w.a, &c3, &w.a_proj);
    let (err, t) = m3.tool(
        "thread_create",
        json!({"prompt": "x", "host": "b", "cwd": w.b_proj}),
    );
    assert!(err && t.contains("at most 3 deep"), "{t}");
    // Twenty messages an hour to one thread of B, then no more.
    let mut sent = 0;
    let last = loop {
        let (err, t) = m.tool(
            "thread_send",
            json!({"thread": format!("b/{far}"), "text": "again"}),
        );
        if err {
            break t;
        }
        sent += 1;
        assert!(sent <= 20, "no limit");
    };
    assert_eq!(sent, 20);
    assert!(last.contains("20 messages"), "{last}");
}
