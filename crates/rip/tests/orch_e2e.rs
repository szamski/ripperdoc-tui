//! ripd + `rip mcp` + shell-script ACP agents: a coordinator delegates over MCP, workers finish,
//! the inbox carries their reports and the coordinator is woken exactly once per batch.
//! Needs the `ripd` binary next to `rip` (build the workspace: `cargo test --workspace`).

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

// Our ACP client numbers requests deterministically (initialize=1, session/new=2, prompts 3, 4, ...).
// One script plays both roles: a session/new that carries an MCP server is the coordinator.
const FAKE_GROK: &str = r#"#!/bin/sh
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l
case "$l" in *'"mcpServers":[{'*) role=coord;; *) role=worker;; esac
echo "NEW $role $l" >> "$AGENT_LOG"
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
while read l; do
  id=$(echo "$l" | sed 's/^.\{0,40\}"id":\([0-9]*\).*/\1/')
  if [ $role = coord ]; then
    echo "PROMPT $l" >> "$AGENT_LOG"
    case "$l" in *slow*) sleep 4;; esac
    chunk "coordinator ack"
  else
    sleep 0.4
    chunk "WORKER-DONE"
  fi
  echo '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
done
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Env {
    home: PathBuf,
    path: String,
    log: PathBuf,
}

impl Env {
    fn rip(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rip"));
        c.env("RIPPERDOC_HOME", &self.home).env("PATH", &self.path);
        c
    }

    fn ripd(&self) -> Daemon {
        let ripd = Path::new(env!("CARGO_BIN_EXE_rip")).with_file_name("ripd");
        assert!(
            ripd.exists(),
            "build the workspace first: {}",
            ripd.display()
        );
        let sock = self.home.join("ripd.sock");
        let _ = std::fs::remove_file(&sock);
        let d = Daemon(
            Command::new(ripd)
                .env("RIPPERDOC_HOME", &self.home)
                .env("RIPPERDOC_RIP_BIN", env!("CARGO_BIN_EXE_rip"))
                .env("PATH", &self.path)
                .env("AGENT_LOG", &self.log)
                .spawn()
                .unwrap(),
        );
        let t = Instant::now();
        while UnixStream::connect(&sock).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        d
    }

    /// stdout of `rip orch --store <home>/prog ...`, trimmed; panics on a non-zero exit.
    fn orch(&self, args: &[&str]) -> String {
        let store = self.home.join("prog");
        let out = self
            .rip()
            .arg("orch")
            .arg("--store")
            .arg(&store)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "orch {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn log_lines(&self, prefix: &str) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with(prefix))
            .map(String::from)
            .collect()
    }

    fn wake_prompts(&self) -> Vec<String> {
        self.log_lines("PROMPT")
            .into_iter()
            .filter(|l| l.contains("[ripd] inbox:"))
            .collect()
    }

    fn threads(&self) -> Vec<Value> {
        let w = UnixStream::connect(self.home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        writeln!(
            &w,
            r#"{{"jsonrpc":"2.0","id":1,"method":"thread.list","params":{{}}}}"#
        )
        .unwrap();
        let mut l = String::new();
        BufReader::new(&w).read_line(&mut l).unwrap();
        serde_json::from_str::<Value>(&l).unwrap()["result"]
            .as_array()
            .unwrap()
            .clone()
    }
}

fn until(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(
            t.elapsed() < Duration::from_secs(secs),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct Mcp {
    child: Child,
    w: ChildStdin,
    r: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(env: &Env, thread: &str) -> Self {
        let mut child = env
            .rip()
            .args(["mcp", "--thread", thread, "--socket"])
            .arg(env.home.join("ripd.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            w: child.stdin.take().unwrap(),
            r: BufReader::new(child.stdout.take().unwrap()),
            child,
            id: 0,
        }
    }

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

    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let m = self.call("tools/call", json!({"name": name, "arguments": args}));
        let r = &m["result"];
        (
            r["isError"] == true,
            r["content"][0]["text"].as_str().unwrap().to_string(),
        )
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn brief(goal: &str) -> Value {
    json!({"goal": goal, "scope": "none", "context": "test", "acceptance": "reply",
        "verify": "none", "timebox": "1 minute", "forbidden": "anything", "report": "one line"})
}

#[test]
fn delegate_report_wake_and_restart() {
    let home = std::env::temp_dir().join(format!("rip-orch-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let grok = home.join("bin/grok");
    std::fs::write(&grok, FAKE_GROK).unwrap();
    std::fs::set_permissions(&grok, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = Env {
        path: format!(
            "{}:{}",
            home.join("bin").display(),
            std::env::var("PATH").unwrap()
        ),
        log: home.join("agents.log"),
        home,
    };

    let daemon = env.ripd();
    // The coordinator's first turn is slow so both workers finish while it is busy.
    let out = env
        .rip()
        .args(["orch", "coordinator", "prog", "--provider", "grok", "--cwd"])
        .arg(&env.home)
        .arg("slow start")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let coordinator = String::from_utf8(out.stdout).unwrap().trim().to_string();
    until("coordinator session", 10, || {
        !env.log_lines("NEW coord").is_empty()
    });
    let new = &env.log_lines("NEW coord")[0];
    assert!(
        new.contains(r#""mcpServers":[{"#)
            && new.contains(r#""name":"ripd""#)
            && new.contains(&coordinator),
        "{new}"
    );

    let mut mcp = Mcp::start(&env, &coordinator);
    let init = mcp.call("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(
        mcp.call("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        16
    );

    // A brief with a missing field is refused: no unit, no worker thread.
    let mut bad = brief("g");
    bad.as_object_mut().unwrap().remove("verify");
    let before = env.threads().len();
    let (is_error, text) = mcp.tool(
        "delegate",
        json!({"brief": bad, "provider": "grok", "cwd": env.home, "unit": "bad"}),
    );
    assert!(is_error && text.contains("verify"), "{text}");
    assert_eq!(env.threads().len(), before);
    assert_eq!(env.orch(&["unit", "list"]), "(no units)");

    // A coordinator in the default mode cannot hand a worker more freedom than its own.
    let (is_error, text) = mcp.tool(
        "delegate",
        json!({"brief": brief("g"), "provider": "claude", "permission_mode": "bypassPermissions",
               "cwd": env.home, "unit": "esc"}),
    );
    assert!(is_error && text.contains("more permissive"), "{text}");
    assert_eq!(env.threads().len(), before);
    assert_eq!(env.orch(&["unit", "list"]), "(no units)");

    for unit in ["w1", "w2"] {
        let (is_error, text) = mcp.tool(
            "delegate",
            json!({"brief": brief("say pong"), "provider": "grok", "cwd": env.home, "unit": unit}),
        );
        assert!(
            !is_error && text.contains(&format!("delegated unit {unit}")),
            "{text}"
        );
    }
    until("both reports", 15, || env.orch(&["inbox", "count"]) == "2");
    let (_, drained) = mcp.tool("inbox_drain", json!({"peek": true}));
    assert_eq!(drained.matches("WORKER-DONE").count(), 2, "{drained}");
    // A finished worker does not close its unit: the unit state is the coordinator's call.
    assert!(env.orch(&["unit", "get", "w1"]).contains("\tin-flight\t"));
    let (is_error, _) = mcp.tool("unit_set", json!({"id": "w1", "state": "done"}));
    assert!(!is_error && env.orch(&["unit", "get", "w1"]).contains("\tdone\t"));

    // One wake for the whole batch, delivered after the busy turn ends.
    until("wake", 15, || !env.wake_prompts().is_empty());
    std::thread::sleep(Duration::from_millis(1500));
    let wakes = env.wake_prompts();
    assert_eq!(wakes.len(), 1, "{wakes:?}");
    assert!(wakes[0].contains("[ripd] inbox: 2 new"), "{wakes:?}");

    // Idle coordinator: the next report wakes it with just the new entry.
    let (is_error, _) = mcp.tool(
        "delegate",
        json!({"brief": brief("say pong"), "provider": "grok", "cwd": env.home, "unit": "w3"}),
    );
    assert!(!is_error);
    until("second wake", 15, || env.wake_prompts().len() == 2);
    assert!(env.wake_prompts()[1].contains("[ripd] inbox: 1 new"));

    let threads = env.threads();
    let workers: Vec<_> = threads
        .iter()
        .filter(|t| t["role"].get("worker").is_some())
        .collect();
    assert_eq!(workers.len(), 3);
    assert!(
        workers
            .iter()
            .all(|t| t["role"]["worker"]["parent"] == coordinator.as_str())
    );
    assert_eq!(
        threads
            .iter()
            .filter(|t| t["role"].get("coordinator").is_some())
            .count(),
        1
    );
    assert!(env.log_lines("NEW worker")[0].contains(r#""mcpServers":[]"#));

    // A restart changes nothing: same inbox, no repeated wake.
    let inbox = env.orch(&["--json", "inbox", "drain", "--peek"]);
    drop(mcp);
    drop(daemon);
    let _daemon = env.ripd();
    assert_eq!(env.orch(&["--json", "inbox", "drain", "--peek"]), inbox);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(env.wake_prompts().len(), 2);

    // `worktree: true` puts the worker in rip/<program>-<unit>; a refused delegation leaves none.
    let repo = env.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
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
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);
    let mut mcp = Mcp::start(&env, &coordinator);
    let delegate = |mcp: &mut Mcp, unit: &str, cwd: &Path| {
        mcp.tool(
            "delegate",
            json!({"brief": brief("say pong"), "provider": "grok", "cwd": cwd, "unit": unit, "worktree": true}),
        )
    };
    let (is_error, text) = delegate(&mut mcp, "w4", &repo);
    assert!(!is_error, "{text}");
    let w4 = env
        .threads()
        .into_iter()
        .find(|t| t["role"]["worker"]["unit"] == "w4")
        .unwrap();
    assert_eq!(w4["worktree"]["branch"], "rip/prog-w4");
    let path = PathBuf::from(w4["worktree"]["path"].as_str().unwrap());
    assert!(path.is_dir() && w4["cwd"] == path.to_str().unwrap());
    let (is_error, text) = delegate(&mut mcp, "w4", &repo);
    assert!(is_error && text.contains("already exists"), "{text}");
    let (is_error, text) = delegate(&mut mcp, "w5", &env.home);
    assert!(
        is_error && text.contains("not inside a git work tree"),
        "{text}"
    );
    assert_eq!(
        env.threads()
            .iter()
            .filter(|t| t["worktree"].is_object())
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(&env.home);
}

impl Env {
    /// The first event of a thread, read from a fresh subscription.
    fn first_event(&self, thread: &str) -> Value {
        let w = UnixStream::connect(self.home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        writeln!(
            &w,
            r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"thread":"{thread}","from_seq":1}}}}"#
        )
        .unwrap();
        let mut r = BufReader::new(&w);
        let mut l = String::new();
        r.read_line(&mut l).unwrap();
        l.clear();
        r.read_line(&mut l).unwrap();
        serde_json::from_str::<Value>(&l).unwrap()["params"].clone()
    }
}

#[test]
fn coordinator_preamble_and_failed_wake() {
    let home = std::env::temp_dir().join(format!("rip-orch-pre-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let grok = home.join("bin/grok");
    std::fs::write(&grok, FAKE_GROK).unwrap();
    std::fs::set_permissions(&grok, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = Env {
        path: format!(
            "{}:{}",
            home.join("bin").display(),
            std::env::var("PATH").unwrap()
        ),
        log: home.join("agents.log"),
        home,
    };
    let daemon = env.ripd();
    env.orch(&["init"]);
    env.orch(&["standing", "add", "Keep PRs small"]);
    let out = env
        .rip()
        .args(["orch", "coordinator", "prog", "--provider", "grok", "--cwd"])
        .arg(&env.home)
        .arg("slow start")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let coordinator = String::from_utf8(out.stdout).unwrap().trim().to_string();

    // The preamble is the first user message, once, with the standing orders pasted in.
    until("first prompt", 10, || !env.log_lines("PROMPT").is_empty());
    let first = env.first_event(&coordinator);
    let text = first["payload"]["text"].as_str().unwrap();
    assert_eq!(first["kind"], "user_msg");
    assert!(
        text.starts_with("You are the coordinator of the orchestrate program \"prog\"")
            && text.contains("mcp__ripd__")
            && text.contains("unit_set")
            && text.contains("ledger_record")
            && text.contains("1. Keep PRs small")
            && text.ends_with("slow start\n"),
        "{text}"
    );
    assert!(env.log_lines("PROMPT")[0].contains("1. Keep PRs small"));

    // A restart in the middle of that (slow) turn leaves the coordinator Failed ...
    drop(daemon);
    let _daemon = env.ripd();
    let state = |env: &Env| env.threads()[0]["state"].as_str().unwrap().to_string();
    assert_eq!(state(&env), "failed");

    // ... and a worker's report still wakes it, with the plain wake message, not a second preamble.
    let mut mcp = Mcp::start(&env, &coordinator);
    let (is_error, text) = mcp.tool(
        "delegate",
        json!({"brief": brief("say pong"), "provider": "grok", "cwd": env.home, "unit": "w1"}),
    );
    assert!(!is_error, "{text}");
    until("wake of the failed coordinator", 15, || {
        !env.wake_prompts().is_empty()
    });
    assert!(env.wake_prompts()[0].contains("[ripd] inbox: 1 new"));
    until("coordinator idle", 10, || state(&env) == "idle");
    assert_eq!(
        env.log_lines("PROMPT")
            .iter()
            .filter(|l| l.contains("You are the coordinator"))
            .count(),
        1
    );
    drop(mcp);
    let _ = std::fs::remove_dir_all(&env.home);
}
