//! Stage 19D: the thread tools every thread gets over MCP (`thread_create`, `thread_send`,
//! `thread_read`, `thread_list`), called through the stdio interface of `rip mcp` against a real
//! ripd whose agent is a fake `claude`; `reload` only in the ripperdoc repository; the guards.
//! Needs the `ripd` binary next to `rip` (build the workspace: `cargo test --workspace`).

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

// Answers every message with "reply to <message>".
const FAKE_CLAUDE: &str = r#"#!/bin/bash
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read -r l; do
  text=$(echo "$l" | sed 's/.*"content":"\([^"]*\)".*/\1/')
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"reply to '"$text"'"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
done
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct World {
    home: PathBuf,
    /// Not inside any ripperdoc checkout.
    cwd: PathBuf,
    _d: Daemon,
}

fn world(name: &str) -> World {
    let root = std::env::temp_dir().join(format!("rip-19d-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let bin = home.join("bin");
    let cwd = root.join("proj");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let claude = bin.join("claude");
    std::fs::write(&claude, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ripd = Path::new(env!("CARGO_BIN_EXE_rip")).with_file_name("ripd");
    assert!(
        ripd.exists(),
        "build the workspace first: {}",
        ripd.display()
    );
    let d = Daemon(
        Command::new(ripd)
            .env("RIPPERDOC_HOME", &home)
            .env("RIPPERDOC_REPO", "")
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(home.join("ripd.sock")).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    World {
        home,
        cwd: cwd.canonicalize().unwrap(),
        _d: d,
    }
}

impl World {
    fn rpc(&self, method: &str, params: Value) -> Value {
        let w = UnixStream::connect(self.home.join("ripd.sock")).unwrap();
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

    fn thread(&self, id: &str) -> Value {
        self.rpc("thread.list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn root_thread(&self) -> String {
        let t = self.rpc(
            "thread.create",
            json!({"provider": {"claude": {"permission_mode": null}}, "cwd": self.cwd}),
        );
        t["id"].as_str().unwrap().to_string()
    }

    fn mcp(&self, thread: &str, args: &[&str], dir: &Path) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rip"))
            .args(["mcp", "--thread", thread, "--socket"])
            .arg(self.home.join("ripd.sock"))
            .args(args)
            .current_dir(dir)
            .env("RIPPERDOC_HOME", &self.home)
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
}

struct Mcp {
    child: Child,
    w: ChildStdin,
    r: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(
            self.w,
            "{}",
            json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})
        )
        .unwrap();
        let mut l = String::new();
        self.r.read_line(&mut l).unwrap();
        let m: Value = serde_json::from_str(&l).unwrap();
        assert_eq!(m["id"], self.id);
        m
    }

    fn names(&mut self) -> Vec<String> {
        let m = self.call("tools/list", json!({}));
        m["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let m = self.call("tools/call", json!({"name": name, "arguments": args}));
        let r = &m["result"];
        (
            r["isError"] == true,
            r["content"][0]["text"].as_str().unwrap().to_string(),
        )
    }

    /// The id a successful `thread_create` reports.
    fn create(&mut self, args: Value) -> String {
        let (err, text) = self.tool("thread_create", args);
        assert!(!err, "{text}");
        text.strip_prefix("created thread ")
            .and_then(|t| t.split(' ').next())
            .unwrap_or_else(|| panic!("{text}"))
            .trim_end_matches(';')
            .to_string()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

const THREAD_TOOLS: [&str; 4] = ["thread_create", "thread_send", "thread_read", "thread_list"];
const TERMINAL_TOOLS: [&str; 3] = ["terminal_list", "terminal_read", "terminal_send"];

#[test]
fn every_thread_lists_the_thread_tools_and_reload_only_in_the_repository() {
    let w = world("list");
    let root = w.root_thread();
    // A plain thread outside the repository: the four thread tools and the three terminal tools.
    let mut plain = w.mcp(&root, &["--plain"], &w.cwd);
    assert_eq!(
        plain.names(),
        [THREAD_TOOLS.as_slice(), &TERMINAL_TOOLS].concat()
    );
    // In the repository `reload` joins them (the old flag still works).
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut in_repo = w.mcp(&root, &["--reload-only"], repo);
    let names = in_repo.names();
    assert_eq!(names[..4], THREAD_TOOLS);
    assert_eq!(names[4..7], TERMINAL_TOOLS);
    assert_eq!(names[7..], ["reload"]);
    // A coordinator keeps its orchestrator tools and has the thread tools besides.
    let mut coordinator = w.mcp(&root, &[], &w.cwd);
    let names = coordinator.names();
    assert!(names.contains(&"delegate".to_string()) && names.contains(&"inbox_drain".to_string()));
    assert!(
        [THREAD_TOOLS.as_slice(), &TERMINAL_TOOLS]
            .concat()
            .iter()
            .all(|t| names.contains(&t.to_string()))
    );
    assert!(!names.contains(&"reload".to_string()));
}

#[test]
fn an_agent_creates_messages_reads_and_lists_threads() {
    let w = world("flow");
    let root = w.root_thread();
    let mut mcp = w.mcp(&root, &["--plain"], &w.cwd);

    let child = mcp.create(json!({"prompt": "build it"}));
    let t = w.thread(&child);
    assert_eq!(t["created_by"], json!(root));
    assert_eq!(t["cwd"], json!(w.cwd));

    // Read by a prefix once it has answered.
    let short = &child[..8];
    let text = until("the child's answer", || {
        let (err, text) = mcp.tool("thread_read", json!({"thread": short}));
        assert!(!err, "{text}");
        text.contains("reply to build it").then_some(text)
    });
    assert!(
        text.contains("state: idle") && text.contains(&format!("created by: {root}")),
        "{text}"
    );

    // The creator was told, as a message of its own thread.
    until("the report in the creator's thread", || {
        let evs = w.rpc("thread.result", json!({"thread": root}));
        evs["result"]
            .as_str()
            .filter(|r| r.contains("reply to [ripd] thread"))
            .map(|_| ())
    });

    // A message to the child arrives headed with the sender and gets answered.
    let (err, text) = mcp.tool(
        "thread_send",
        json!({"thread": short, "text": "and now this"}),
    );
    assert!(!err && text.contains(&child), "{text}");
    until("the child's second answer", || {
        let (_, text) = mcp.tool("thread_read", json!({"thread": &child}));
        text.contains(&format!("reply to [message from thread {root}"))
            .then_some(())
    });

    // A thread cannot message itself; unknown and ambiguous targets are errors, not panics.
    let (err, text) = mcp.tool("thread_send", json!({"thread": root, "text": "me"}));
    assert!(err && text.contains("cannot message itself"), "{text}");
    let (err, _) = mcp.tool("thread_send", json!({"thread": "zzzzzzzz", "text": "x"}));
    assert!(err);
    let (err, text) = mcp.tool("thread_create", json!({}));
    assert!(err && text.contains("prompt is required"), "{text}");
    let (err, text) = mcp.tool("thread_create", json!({"prompt": "x", "provider": "gpt"}));
    assert!(err && text.contains("unknown provider"), "{text}");

    // The list shows both, with who made the child; archived ones only on request.
    let (err, list) = mcp.tool("thread_list", json!({}));
    assert!(
        !err && list.contains(&child) && list.contains(&format!("from {root}")),
        "{list}"
    );
    assert!(list.contains(&root));
    let (_, only) = mcp.tool("thread_list", json!({"state": "failed"}));
    assert_eq!(only, "(no threads)");
    w.rpc("thread.archive", json!({"thread": child}));
    let (_, list) = mcp.tool("thread_list", json!({}));
    // (The creator's title quotes the child's id, so look at the start of the rows.)
    let listed = |list: &str| list.lines().any(|l| l.starts_with(&child));
    assert!(!listed(&list), "{list}");
    let (_, list) = mcp.tool("thread_list", json!({"archived": true}));
    assert!(listed(&list) && list.contains("archived"), "{list}");
}

#[test]
fn the_depth_of_agent_made_threads_is_capped_through_the_tools_too() {
    let w = world("depth");
    let root = w.root_thread();
    let mut parent = root;
    for _ in 0..3 {
        let mut mcp = w.mcp(&parent, &["--plain"], &w.cwd);
        parent = mcp.create(json!({"prompt": "go deeper"}));
    }
    let mut deepest = w.mcp(&parent, &["--plain"], &w.cwd);
    let (err, text) = deepest.tool("thread_create", json!({"prompt": "one too many"}));
    assert!(err && text.contains("at most 3 deep"), "{text}");
}

#[test]
fn thread_create_takes_a_model_and_an_effort_and_refuses_what_is_not_argv_safe() {
    let w = world("model");
    let root = w.root_thread();
    let mut mcp = w.mcp(&root, &["--plain"], &w.cwd);
    let id = mcp.create(json!({"prompt": "x", "model": "opus", "effort": "high"}));
    assert_eq!(
        w.thread(&id)["provider"],
        // The root was made without a mode, so it got the new-thread default and passed it on.
        json!({"claude": {"permission_mode": "auto", "model": "opus", "effort": "high"}})
    );
    for (args, want) in [
        (json!({"prompt": "x", "model": "--evil"}), "invalid model"),
        (json!({"prompt": "x", "effort": "turbo"}), "effort must be"),
        (
            json!({"prompt": "x", "provider": "grok", "model": "opus"}),
            "claude only",
        ),
    ] {
        let (err, text) = mcp.tool("thread_create", args);
        assert!(err && text.contains(want), "{text}");
    }
}
