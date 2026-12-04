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
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", home)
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
