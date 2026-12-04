//! Stage 8: live deltas and activity are notifications only; the database holds whole messages.
//! Fake `claude` (stream_event lines) and ACP (many chunks) agents are shell scripts.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// Per message: thinking, text in three pieces (a pause before the last, for a late subscriber),
// the whole text block as an `assistant` message, then a Bash tool call and its result.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
echo "$*" >> "$PWD/claude.args"
echo '{"type":"system","subtype":"init","session_id":"c1"}'
se() { echo '{"type":"stream_event","session_id":"c1","parent_tool_use_id":null,"event":'"$1"'}'; }
while read -r l; do
  se '{"type":"message_start","message":{}}'
  se '{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}'
  se '{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}'
  se '{"type":"content_block_stop","index":0}'
  se '{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}'
  se '{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hel"}}'
  se '{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lo "}}'
  sleep 1
  se '{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"world"}}'
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"Hello world"}]}}'
  se '{"type":"content_block_stop","index":1}'
  se '{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"Bash","input":{}}}'
  se '{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"command\": \"ls\"}"}}'
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}'
  sleep 0.5
  echo '{"type":"user","session_id":"c1","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt","is_error":false}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":[]}'
done
"#;

// Our ACP client numbers requests deterministically (initialize=1, session/new=2, first prompt=3).
// Chunks of one message, a thought, a tool call, and chunks of a second message.
const FAKE_ACP: &str = r#"#!/bin/sh
up() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":'"$1"'}}'; }
chunk() { up '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l
sleep 0.5
up '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"pondering"}}'
chunk a; chunk b; chunk c; sleep 0.3
up '{"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","rawInput":{"command":"ls -la"}}'
up '{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"text","text":"x"}]}'
chunk d; chunk e; sleep 0.3
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
cat >/dev/null
"#;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("st-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(home: &Path) -> Daemon {
    script(&home.join("bin"), "claude", FAKE_CLAUDE);
    let path = format!(
        "{}:{}",
        home.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", home)
            .env("PATH", path)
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

/// Notifications that arrive while a call waits for its answer are kept, in order.
struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    id: u64,
    seen: Vec<Rpc>,
}

impl Client {
    fn connect(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        Self {
            r: BufReader::new(w.try_clone().unwrap()),
            w,
            id: 0,
            seen: vec![],
        }
    }
    fn read(&mut self) -> Rpc {
        let mut l = String::new();
        assert!(self.r.read_line(&mut l).unwrap() > 0, "connection closed");
        serde_json::from_str(&l).unwrap()
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let line = serde_json::to_string(&Rpc::request(self.id, method, params)).unwrap();
        writeln!(self.w, "{line}").unwrap();
        loop {
            let m = self.read();
            if m.id == Some(json!(self.id)) {
                assert!(m.error.is_none(), "{method}: {:?}", m.error);
                return m.result.unwrap();
            }
            self.seen.push(m);
        }
    }
    /// Read notifications until `done` says so (it sees each one, including past ones first).
    fn until(&mut self, mut done: impl FnMut(&[Rpc]) -> bool) {
        while !done(&self.seen) {
            let m = self.read();
            self.seen.push(m);
        }
    }
    fn of(&self, method: &str) -> Vec<Value> {
        of(&self.seen, method)
    }
}

fn of(seen: &[Rpc], method: &str) -> Vec<Value> {
    seen.iter()
        .filter(|m| m.method.as_deref() == Some(method))
        .map(|m| m.params.clone().unwrap())
        .collect()
}

fn deltas(seen: &[Rpc], kind: &str) -> Vec<String> {
    of(seen, "delta")
        .iter()
        .filter(|d| d["kind"] == kind)
        .map(|d| d["text"].as_str().unwrap().to_string())
        .collect()
}

fn is_idle(e: &Value) -> bool {
    e["kind"] == "state_changed" && e["payload"]["state"] == "idle"
}

fn has_idle(seen: &[Rpc]) -> bool {
    seen.iter()
        .filter(|m| m.method.as_deref() == Some("event"))
        .any(|m| is_idle(m.params.as_ref().unwrap()))
}

/// `(kind, text)` of every stored event of the thread, read the way a fresh client would.
fn stored(home: &Path, thread: &str) -> Vec<(String, String)> {
    let mut c = Client::connect(home);
    c.call("events.subscribe", json!({"thread": thread, "from_seq": 1}));
    c.until(has_idle);
    c.of("event")
        .iter()
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["payload"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect()
}

#[test]
fn claude_deltas_and_activity_are_live_only() {
    let home = dir("claude");
    let cwd = home.join("w");
    std::fs::create_dir_all(&cwd).unwrap();
    let daemon = start(&home);
    let mut a = Client::connect(&home);
    let id = a.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": cwd}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    // The thread list stream carries the activity of every thread.
    let mut list = Client::connect(&home);
    list.call("threads.subscribe", json!({}));
    a.call("events.subscribe", json!({"thread": id, "from_seq": 1}));
    a.call("thread.send", json!({"thread": id, "text": "go"}));

    // A subscriber that joins after "lo " was written sees the activity at once, and only the
    // deltas from then on.
    a.until(|s| deltas(s, "text").len() == 2);
    let mut late = Client::connect(&home);
    late.call("events.subscribe", json!({"thread": id, "from_seq": 1}));
    late.until(|s| !of(s, "activity").is_empty());
    assert_eq!(late.of("activity")[0]["activity"]["status"], "writing");

    // The end of the turn clears the activity, just before or after the idle event.
    let cleared = |s: &[Rpc]| {
        of(s, "activity")
            .last()
            .is_some_and(|a| a["activity"].is_null())
    };
    a.until(|s| has_idle(s) && cleared(s));
    late.until(|s| has_idle(s) && cleared(s));
    list.until(cleared);

    // The whole turn, as it came in pieces.
    assert_eq!(deltas(&a.seen, "text"), ["Hel", "lo ", "world"]);
    assert_eq!(deltas(&a.seen, "thinking"), ["hmm"]);
    assert_eq!(deltas(&a.seen, "tool_input"), [r#"{"command": "ls"}"#]);
    assert_eq!(deltas(&late.seen, "text"), ["world"]);
    assert!(deltas(&late.seen, "thinking").is_empty());
    let status = |c: &Client| -> Vec<(String, Option<String>)> {
        let mut v: Vec<_> = c
            .of("activity")
            .iter()
            .map(|a| {
                (
                    a["activity"]["status"].as_str().unwrap_or("-").to_string(),
                    a["activity"]["detail"].as_str().map(String::from),
                )
            })
            .collect();
        v.dedup();
        v
    };
    let want = [
        ("thinking", None),
        ("writing", None),
        ("tool", Some("Bash")),
        ("tool", Some("Bash: ls")),
        ("thinking", None),
        ("-", None),
    ]
    .map(|(s, d)| (s.to_string(), d.map(String::from)));
    assert_eq!(status(&a), want);
    assert_eq!(status(&list), want);
    let first = &list.of("activity")[0]["activity"];
    assert!(
        first["since"].as_i64().unwrap() > 0
            && first["now"].as_i64().unwrap() >= first["since"].as_i64().unwrap()
    );
    assert!(
        std::fs::read_to_string(cwd.join("claude.args"))
            .unwrap()
            .contains("--include-partial-messages")
    );

    // Stored: whole messages only, no delta, no activity.
    let want = [
        ("user_msg", "go"),
        ("state_changed", ""),
        ("agent_text", "Hello world"),
        ("tool_call", ""),
        ("tool_result", ""),
        ("state_changed", ""),
    ]
    .map(|(k, t)| (k.to_string(), t.to_string()));
    assert_eq!(stored(&home, &id), want);

    // And a restarted ripd has the same history.
    drop(daemon);
    let _daemon = start(&home);
    assert_eq!(stored(&home, &id), want);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn acp_chunks_are_one_stored_message_each() {
    let home = dir("acp");
    let agent = script(&home.join("bin"), "agent.sh", FAKE_ACP);
    let _daemon = start(&home);
    let mut a = Client::connect(&home);
    let id = a.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": home}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    a.call("events.subscribe", json!({"thread": id, "from_seq": 1}));
    a.call("thread.send", json!({"thread": id, "text": "go"}));
    a.until(has_idle);

    assert_eq!(deltas(&a.seen, "text"), ["a", "b", "c", "d", "e"]);
    assert_eq!(deltas(&a.seen, "thinking"), ["pondering"]);
    // No AgentText per chunk: "abc" closes at the tool call, "de" at the end of the turn.
    let texts: Vec<String> = a
        .of("event")
        .iter()
        .filter(|e| e["kind"] == "agent_text")
        .map(|e| e["payload"]["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(texts, ["abc", "de"]);
    let kinds: Vec<String> = stored(&home, &id).into_iter().map(|e| e.0).collect();
    assert_eq!(
        kinds,
        [
            "user_msg",
            "state_changed",
            "agent_text",
            "tool_call",
            "tool_result",
            "agent_text",
            "state_changed"
        ]
    );
    let _ = std::fs::remove_dir_all(&home);
}
