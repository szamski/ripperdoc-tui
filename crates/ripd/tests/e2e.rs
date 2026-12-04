//! ripd + a fake ACP agent (a shell script): disconnect mid-stream, resubscribe, restart.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// Our ACP client numbers requests deterministically (initialize=1, session/new=2, first prompt=3),
// which is what lets a dumb script play the agent.
const FAKE_AGENT: &str = r#"#!/bin/sh
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l
chunk a; sleep 0.3; chunk b; sleep 0.3; chunk c; sleep 0.3
echo '{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"t1","title":"rm"},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}'
read resp
case "$resp" in *'"optionId":"yes"'*) chunk allowed;; *) chunk denied;; esac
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

fn start(home: &Path) -> Daemon {
    start_env(home, &[])
}

fn start_env(home: &Path, env: &[(&str, String)]) -> Daemon {
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", home)
            .envs(env.iter().map(|(k, v)| (k, v)))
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

struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    id: u64,
    // Events that arrive while waiting for a call response.
    buffered: std::collections::VecDeque<Value>,
}

impl Client {
    fn connect(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        Self {
            r: BufReader::new(w.try_clone().unwrap()),
            w,
            id: 0,
            buffered: Default::default(),
        }
    }
    fn read(&mut self) -> Rpc {
        let mut l = String::new();
        assert!(self.r.read_line(&mut l).unwrap() > 0, "connection closed");
        serde_json::from_str(&l).unwrap()
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(
            self.w,
            "{}",
            serde_json::to_string(&Rpc::request(self.id, method, params)).unwrap()
        )
        .unwrap();
        loop {
            let m = self.read();
            if m.id == Some(json!(self.id)) {
                assert!(m.error.is_none(), "{method}: {:?}", m.error);
                return m.result.unwrap();
            }
            if m.method.as_deref() == Some("event") {
                self.buffered.push_back(m.params.unwrap());
            }
        }
    }
    fn next_event(&mut self) -> Value {
        if let Some(ev) = self.buffered.pop_front() {
            return ev;
        }
        loop {
            let m = self.read();
            if m.method.as_deref() == Some("event") {
                return m.params.unwrap();
            }
        }
    }
    /// True when no event with `seq >= from` shows up within a moment.
    fn quiet(&mut self, thread: &str, from: u64) -> bool {
        self.call(
            "events.subscribe",
            json!({"thread": thread, "from_seq": from}),
        );
        self.w
            .set_read_timeout(Some(Duration::from_millis(700)))
            .unwrap();
        let mut l = String::new();
        let quiet = self.r.read_line(&mut l).is_err();
        self.w
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        quiet
    }
    /// Collect events until `stop` says so (inclusive); `stop` may also talk back, e.g. answer an approval.
    fn collect(
        &mut self,
        from: u64,
        thread: &str,
        mut stop: impl FnMut(&mut Self, &Value) -> bool,
    ) -> Vec<Value> {
        self.call(
            "events.subscribe",
            json!({"thread": thread, "from_seq": from}),
        );
        let mut out = vec![];
        loop {
            let ev = self.next_event();
            out.push(ev.clone());
            if stop(self, &ev) {
                return out;
            }
        }
    }
}

fn is_state(ev: &Value, s: &str) -> bool {
    ev["kind"] == "state_changed" && ev["payload"]["state"] == s
}

fn seqs(evs: &[Value]) -> Vec<u64> {
    evs.iter().map(|e| e["seq"].as_u64().unwrap()).collect()
}

#[test]
fn resubscribe_and_restart() {
    let home: PathBuf = std::env::temp_dir().join(format!("ripd-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let script = home.join("fake-agent.sh");
    std::fs::write(&script, FAKE_AGENT).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let daemon = start(&home);
    let mut a = Client::connect(&home);
    let thread = a.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [script]}}, "cwd": home, "prompt": "hi"}),
    );
    let id = thread["id"].as_str().unwrap().to_string();

    // First client reads until the second chunk, then drops mid-turn.
    let mut chunks = 0;
    let first = a.collect(1, &id, |_, ev| {
        chunks += (ev["kind"] == "agent_text") as u32;
        chunks == 2
    });
    drop(a);

    // Second client resumes right after the last event it saw and answers the approval.
    let last = *seqs(&first).last().unwrap();
    let mut b = Client::connect(&home);
    let rest = b.collect(last + 1, &id, |c, ev| {
        if ev["kind"] == "approval_request" {
            let rid = ev["payload"]["request_id"].as_str().unwrap().to_string();
            c.call(
                "approval.respond",
                json!({"thread": id, "request_id": rid, "decision": "allow"}),
            );
        }
        is_state(ev, "idle")
    });

    // Exactly the missing events, no gap and no duplicate.
    assert_eq!(seqs(&rest)[0], last + 1);
    let all: Vec<Value> = first.iter().chain(&rest).cloned().collect();
    assert_eq!(seqs(&all), (1..=all.len() as u64).collect::<Vec<_>>());
    let text: String = all
        .iter()
        .filter(|e| e["kind"] == "agent_text")
        .map(|e| e["payload"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "abcallowed");
    assert!(all.iter().any(|e| is_state(e, "awaiting_approval")));

    // Full history from a fresh client matches what the two partial streams saw.
    let mut c = Client::connect(&home);
    let n = all.len();
    assert_eq!(
        c.collect(0, &id, |_, ev| ev["seq"].as_u64().unwrap() as usize == n),
        all
    );
    drop((b, c));

    // Restart: history and thread survive.
    drop(daemon);
    let _daemon = start(&home);
    let mut d = Client::connect(&home);
    let list = d.call("thread.list", json!({}));
    assert_eq!(list[0]["id"], json!(id));
    assert_eq!(list[0]["state"], "idle");
    assert_eq!(
        d.collect(1, &id, |_, ev| ev["seq"].as_u64().unwrap() as usize == n),
        all
    );

    let _ = std::fs::remove_dir_all(&home);
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// The first pid line of `file` must stop existing within a few seconds.
fn gone(file: &Path, nth: usize) -> bool {
    let pid = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .nth(nth)
        .unwrap()
        .to_string();
    let t = Instant::now();
    while alive(&pid) {
        if t.elapsed() > Duration::from_secs(5) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn texts(evs: &[Value]) -> String {
    evs.iter()
        .filter(|e| e["kind"] == "agent_text")
        .map(|e| e["payload"]["text"].as_str().unwrap())
        .collect()
}

fn last_seq(evs: &[Value]) -> u64 {
    *seqs(evs).last().unwrap()
}

// Each `collect` adds a subscription to its connection, so the load tests use a fresh client per
// phase (the first test above does too).
// ACP agent that supports session/load. It replays "REPLAYED" before answering a load, answers
// every prompt with "ok", and is steered by marker files in its cwd.
const LOAD_AGENT: &str = r#"#!/bin/sh
echo $$ >> "$PWD/acp.pids"
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
rid() { echo "$1" | sed 's/.*"id":\([0-9]*\).*/\1/'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
read l
case "$l" in
*session/load*)
  echo load >> "$PWD/acp.calls"
  if [ -f "$PWD/reject-load" ]; then
    echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"no such session"}}'
    read l; echo '{"jsonrpc":"2.0","id":3,"result":{"sessionId":"s2"}}'
  else
    chunk REPLAYED; echo '{"jsonrpc":"2.0","id":2,"result":null}'
  fi;;
*) echo new >> "$PWD/acp.calls"; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}';;
esac
# Vendor chatter every 300 ms (like Grok's): must not keep an idle agent alive.
( while :; do echo '{"jsonrpc":"2.0","method":"_x.ai/ping","params":{}}'; sleep 0.3; done ) &
while read l; do
  if [ -f "$PWD/hang" ]; then cat >/dev/null; fi
  chunk ok; echo '{"jsonrpc":"2.0","id":'"$(rid "$l")"',"result":{"stopReason":"end_turn"}}'
done
"#;

#[test]
fn acp_idle_kill_resume_and_fallback() {
    let home: PathBuf = std::env::temp_dir().join(format!("ripd-e2e-idle-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let agent = script(&home, "load-agent.sh", LOAD_AGENT);
    let env = [("RIPPERDOC_IDLE_SECS", "1".to_string())];

    let daemon = start_env(&home, &env);
    let mut c = Client::connect(&home);
    let t = c.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": home, "prompt": "one"}),
    );
    let id = t["id"].as_str().unwrap().to_string();
    let mut all = Client::connect(&home).collect(1, &id, |_, ev| is_state(ev, "idle"));
    assert_eq!(texts(&all), "ok");

    // (a) quiet for IDLE_SECS: the process goes away without any event...
    assert!(gone(&home.join("acp.pids"), 0), "idle agent was not killed");
    assert!(
        Client::connect(&home).quiet(&id, last_seq(&all) + 1),
        "idle kill must not emit events"
    );
    // ...and the next send loads the session; the replayed update never reaches the history.
    c.call("thread.send", json!({"thread": id, "text": "two"}));
    let more =
        Client::connect(&home).collect(last_seq(&all) + 1, &id, |_, ev| is_state(ev, "idle"));
    all.extend(more);
    assert_eq!(texts(&all), "okok");
    assert!(
        std::fs::read_to_string(home.join("acp.calls"))
            .unwrap()
            .ends_with("new\nload\n")
    );

    // (b) the agent rejects session/load: Error with the reason, fresh session, answer still arrives.
    assert!(gone(&home.join("acp.pids"), 1));
    std::fs::write(home.join("reject-load"), "").unwrap();
    c.call("thread.send", json!({"thread": id, "text": "three"}));
    let more =
        Client::connect(&home).collect(last_seq(&all) + 1, &id, |_, ev| is_state(ev, "idle"));
    assert!(
        more.iter().any(|e| e["kind"] == "error"
            && e["payload"]["message"]
                .as_str()
                .unwrap()
                .contains("no such session")),
        "{more:?}"
    );
    assert_eq!(texts(&more), "ok");
    all.extend(more);
    assert_eq!(
        c.call("thread.list", json!({}))[0]["provider_session"],
        "s2"
    );

    // A turn cut off by a ripd restart leaves the thread Failed; the next send still works.
    assert!(gone(&home.join("acp.pids"), 2));
    std::fs::remove_file(home.join("reject-load")).unwrap();
    std::fs::write(home.join("hang"), "").unwrap();
    c.call("thread.send", json!({"thread": id, "text": "four"}));
    let more =
        Client::connect(&home).collect(last_seq(&all) + 1, &id, |_, ev| is_state(ev, "running"));
    all.extend(more);
    drop((c, daemon));
    std::fs::remove_file(home.join("hang")).unwrap();
    let _daemon = start_env(&home, &env);
    let mut c = Client::connect(&home);
    assert_eq!(c.call("thread.list", json!({}))[0]["state"], "failed");
    c.call("thread.send", json!({"thread": id, "text": "five"}));
    let more = Client::connect(&home).collect(0, &id, |_, ev| {
        ev["seq"].as_u64().unwrap() > last_seq(&all) && is_state(ev, "idle")
    });
    assert!(texts(&more[last_seq(&all) as usize..]).ends_with("ok"));
    assert_eq!(c.call("thread.list", json!({}))[0]["state"], "idle");
    drop(c);
    let _ = std::fs::remove_dir_all(&home);
}

// Claude fake speaking stream-json plus the control protocol: each user message triggers a
// `can_use_tool` request, and the answer decides the text. A marker file makes --resume fail the
// way the real CLI does (an error `result`, then exit 1).
const FAKE_CLAUDE: &str = r#"#!/bin/sh
echo $$ >> "$PWD/claude.pids"
echo "$*" >> "$PWD/claude.args"
case "$*" in *--resume*)
  if [ -f "$PWD/reject-resume" ]; then
    echo '{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found"],"session_id":"c1","startup_failure_reason":"resume_target_not_found"}'
    exit 1
  fi;;
esac
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read l; do
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"tool_use","id":"tu1","name":"Write","input":{"file_path":"f"}}]}}'
  echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"f"},"tool_use_id":"tu1"}}'
  read resp
  case "$resp" in
  *'"behavior":"allow"'*'"updatedInput":{"file_path":"f"}'*) t=allowed; d='[]';;
  *) t=denied; d='[{"tool_name":"Write","tool_use_id":"tu1"}]';;
  esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"'$t'"}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":'$d'}'
done
"#;

#[test]
fn claude_approval_idle_resume_and_fallback() {
    let home: PathBuf =
        std::env::temp_dir().join(format!("ripd-e2e-claude-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    script(&home.join("bin"), "claude", FAKE_CLAUDE);
    let path = format!(
        "{}:{}",
        home.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let env = [("PATH", path), ("RIPPERDOC_IDLE_SECS", "1".to_string())];
    let _daemon = start_env(&home, &env);
    let mut c = Client::connect(&home);

    // (c) approval over the control protocol: allow, then deny.
    let t = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": home, "prompt": "go"}),
    );
    let id = t["id"].as_str().unwrap().to_string();
    let answer = |from: u64, decision: &'static str| {
        let tid = id.clone();
        Client::connect(&home).collect(from, &id, move |c, ev| {
            if ev["kind"] == "approval_request" {
                let p = &ev["payload"];
                assert_eq!(p["request_id"], "r1");
                assert_eq!(p["tool_call"]["title"], "Write");
                assert_eq!(p["tool_call"]["rawInput"]["file_path"], "f");
                c.call(
                    "approval.respond",
                    json!({"thread": tid, "request_id": "r1", "decision": decision}),
                );
            }
            is_state(ev, "idle")
        })
    };
    let mut all = answer(1, "allow");
    assert!(all.iter().any(|e| is_state(e, "awaiting_approval")));
    assert_eq!(texts(&all), "allowed");

    c.call("thread.send", json!({"thread": id, "text": "again"}));
    let more = answer(last_seq(&all) + 1, "deny");
    assert_eq!(texts(&more), "denied");
    // The user's own deny is not repeated as a permission-mode error.
    assert!(more.iter().all(|e| e["kind"] != "error"), "{more:?}");
    all.extend(more);

    // Idle kill, silent; the next send resumes the stored session id.
    assert!(
        gone(&home.join("claude.pids"), 0),
        "idle claude was not killed"
    );
    assert!(Client::connect(&home).quiet(&id, last_seq(&all) + 1));
    c.call("thread.send", json!({"thread": id, "text": "third"}));
    let more = answer(last_seq(&all) + 1, "allow");
    assert_eq!(texts(&more), "allowed");
    all.extend(more);
    let args = std::fs::read_to_string(home.join("claude.args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert!(
        !args[0].contains("--resume") && args[1].contains("--resume c1"),
        "{args:?}"
    );
    assert!(args[0].contains("--permission-prompt-tool stdio"));

    // Resume rejected: Error with the reason, new session, the message still gets answered.
    assert!(gone(&home.join("claude.pids"), 1));
    std::fs::write(home.join("reject-resume"), "").unwrap();
    c.call("thread.send", json!({"thread": id, "text": "fourth"}));
    let more = answer(last_seq(&all) + 1, "allow");
    assert!(
        more.iter().any(|e| e["kind"] == "error"
            && e["payload"]["message"]
                .as_str()
                .unwrap()
                .contains("No conversation found")),
        "{more:?}"
    );
    assert_eq!(texts(&more), "allowed");
    assert_eq!(c.call("thread.list", json!({}))[0]["state"], "idle");
    drop(c);
    let _ = std::fs::remove_dir_all(&home);
}
