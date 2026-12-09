//! Stage 9: the per-thread queue (SQLite, one message per turn), steer and interrupt, for a fake
//! `claude` and a fake ACP agent (bash scripts that play the protocols as they were observed on
//! the real CLI: a message written mid-turn is taken into it, `interrupt` ends the turn with an
//! `error_during_execution` result, and the next message then works as usual).

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// "slow..." messages keep the turn open (25 s) until they are interrupted, or until another message
// arrives mid-turn: that one is taken into the turn (the reply names it), as the CLI (2.1.337) does.
// "ask..." messages wait for an approval; a message that arrives meanwhile is only logged. A text
// containing "bg" starts a background subagent first, which never reports back (until one
// containing "fin" arrives). Any other message is
// answered at once. The reply names the message so the order of turns can be read from the log;
// interrupts are logged to `claude.interrupts`.
const FAKE_CLAUDE: &str = r#"#!/bin/bash
echo "$*" >> "$PWD/claude.args"
echo '{"type":"system","subtype":"init","session_id":"c1"}'
turn=0
ack='{"type":"control_response","response":{"subtype":"success","request_id":"x","response":{"still_queued":[]}}}'
while read -r l; do
  case "$l" in *'"subtype":"interrupt"'*) echo interrupt >> "$PWD/claude.interrupts"; echo "$ack"; continue;; esac
  turn=$((turn+1))
  text=$(echo "$l" | sed 's/.*"content":"\([^"]*\)".*/\1/')
  echo "$text" >> "$PWD/claude.msgs"
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"working '"$text"'"}]}}'
  case "$text" in *bg*)
    echo '{"type":"system","subtype":"task_started","task_id":"tk1","tool_use_id":"ag1","description":"scan repo","task_type":"local_agent","is_backgrounded":true}';;
  esac
  case "$text" in *fin*)
    echo '{"type":"system","subtype":"task_notification","task_id":"tk1","tool_use_id":"ag1","status":"completed"}';;
  esac
  case "$text" in ask*)
    echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"tu1","input":{"command":"ls"}}}';;
  esac
  case "$text" in slow*|ask*)
    i=0; aborted=0
    while [ $i -lt 25 ]; do
      if read -t 1 -r m; then
        case "$m" in
        *'"subtype":"interrupt"'*)
          echo interrupt >> "$PWD/claude.interrupts"
          echo "$ack"
          echo '{"type":"user","session_id":"c1","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}'
          echo '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"c1"}'
          aborted=1; break;;
        *'"type":"control_response"'*) break;;
        *)
          got=$(echo "$m" | sed 's/.*"content":"\([^"]*\)".*/\1/')
          echo "$got" >> "$PWD/claude.msgs"
          case "$text" in slow*) text=$got; break;; esac;;
        esac
      fi
      i=$((i+1))
    done
    [ $aborted = 1 ] && continue;;
  esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"reply to '"$text"'"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
done
"#;

// Prompts are numbered from 3 on. A "slow" prompt waits for `session/cancel` (25 s at most) and
// answers it with `stopReason: cancelled`; every prompt is logged to `acp.msgs`.
const FAKE_ACP: &str = r#"#!/bin/bash
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
while read -r l; do
  id=$(echo "$l" | sed 's/.*"id":\([0-9]*\).*/\1/')
  text=$(echo "$l" | sed 's/.*"text":"\([^"]*\)".*/\1/')
  echo "$text" >> "$PWD/acp.msgs"
  chunk "working $text"
  case "$text" in slow*)
    i=0; cancelled=0
    while [ $i -lt 25 ]; do
      if read -t 1 -r m; then
        case "$m" in *session/cancel*)
          echo '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"cancelled"}}'
          cancelled=1; break;;
        esac
      fi
      i=$((i+1))
    done
    [ $cancelled = 1 ] && continue;;
  esac
  chunk "reply to $text"
  echo '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
done
"#;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("q9-{name}-{}", std::process::id()));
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

struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    id: u64,
}

impl Client {
    fn connect(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        Self {
            r: BufReader::new(w.try_clone().unwrap()),
            w,
            id: 0,
        }
    }
    fn read(&mut self) -> Option<Rpc> {
        let mut l = String::new();
        (self.r.read_line(&mut l).ok()? > 0).then(|| serde_json::from_str(&l).unwrap())
    }
    /// The result, or the error message.
    fn try_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.id += 1;
        let req = Rpc::request(self.id, method, params);
        writeln!(self.w, "{}", serde_json::to_string(&req).unwrap()).unwrap();
        loop {
            let m = self.read().expect("connection closed");
            if m.id == Some(json!(self.id)) {
                return m
                    .error
                    .map_or_else(|| Ok(m.result.unwrap()), |e| Err(e.message));
            }
        }
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }
}

fn call(home: &Path, method: &str, params: Value) -> Value {
    Client::connect(home).call(method, params)
}

fn create(home: &Path, provider: Value) -> String {
    let cwd = home.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let t = call(
        home,
        "thread.create",
        json!({"provider": provider, "cwd": cwd}),
    );
    t["id"].as_str().unwrap().to_string()
}

fn claude() -> Value {
    json!({"claude": {"permission_mode": null}})
}

fn acp(home: &Path) -> Value {
    let bin = script(&home.join("bin"), "fake-acp", FAKE_ACP);
    json!({"acp": {"command": [bin]}})
}

fn send(home: &Path, thread: &str, text: &str, mode: &str) -> Value {
    call(
        home,
        "thread.send",
        json!({"thread": thread, "text": text, "mode": mode}),
    )
}

/// All stored events of a thread right now.
fn events(home: &Path, thread: &str) -> Vec<Value> {
    let mut c = Client::connect(home);
    c.call("events.subscribe", json!({"thread": thread, "from_seq": 1}));
    c.w.set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let mut out = vec![];
    while let Some(m) = c.read() {
        if m.method.as_deref() == Some("event") {
            out.push(m.params.unwrap());
        }
    }
    out
}

fn wait_for(
    home: &Path,
    thread: &str,
    what: &str,
    mut ok: impl FnMut(&[Value]) -> bool,
) -> Vec<Value> {
    let t = Instant::now();
    loop {
        let evs = events(home, thread);
        if ok(&evs) {
            return evs;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}: {evs:#?}"
        );
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn texts(evs: &[Value], kind: &str) -> Vec<String> {
    evs.iter()
        .filter(|e| e["kind"] == kind)
        .map(|e| {
            e["payload"]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

fn states(evs: &[Value]) -> Vec<String> {
    evs.iter()
        .filter(|e| e["kind"] == "state_changed")
        .map(|e| e["payload"]["state"].as_str().unwrap().to_string())
        .collect()
}

fn idle_with(n: usize) -> impl FnMut(&[Value]) -> bool {
    move |evs| texts(evs, "user_msg").len() >= n && states(evs).last().is_some_and(|s| s == "idle")
}

fn queue(home: &Path, thread: &str) -> Value {
    call(home, "queue.list", json!({"thread": thread}))
}

fn queue_texts(q: &Value) -> Vec<String> {
    q["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["text"].as_str().unwrap().to_string())
        .collect()
}

fn lines(home: &Path, file: &str) -> Vec<String> {
    std::fs::read_to_string(home.join("work").join(file))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn messages_sent_during_a_turn_are_queued_and_delivered_one_turn_each() {
    let home = dir("queue");
    let _d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "slowish", "auto");
    // Busy: both go to the queue (mode auto and mode queue alike), the first reply not yet out.
    assert_eq!(send(&home, &t, "second", "auto")["queued"], true);
    assert_eq!(send(&home, &t, "third", "queue")["queued"], true);
    assert_eq!(queue_texts(&queue(&home, &t)), ["second", "third"]);
    // End the slow turn the polite way so the queue takes over.
    call(&home, "thread.interrupt", json!({"thread": t}));
    // Interrupted: the queue is held, nothing starts by itself.
    wait_for(&home, &t, "interrupted idle", idle_with(1));
    std::thread::sleep(Duration::from_millis(700));
    let q = queue(&home, &t);
    assert_eq!(
        (queue_texts(&q), q["paused"].clone()),
        (vec!["second".into(), "third".into()], json!(true))
    );
    assert_eq!(lines(&home, "claude.msgs"), ["slowish"]);
    // `queue.resume` starts the first; the second follows when its turn ends.
    call(&home, "queue.resume", json!({"thread": t}));
    let evs = wait_for(&home, &t, "both delivered", idle_with(3));
    assert_eq!(texts(&evs, "user_msg"), ["slowish", "second", "third"]);
    assert_eq!(lines(&home, "claude.msgs"), ["slowish", "second", "third"]);
    // Delivered one at a time: each user message comes after the previous turn went idle.
    let kinds: Vec<String> = evs
        .iter()
        .filter(|e| {
            e["kind"] == "user_msg"
                || (e["kind"] == "state_changed" && e["payload"]["state"] == "idle")
        })
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_msg",
            "state_changed",
            "user_msg",
            "state_changed",
            "user_msg",
            "state_changed"
        ]
    );
    assert!(queue_texts(&queue(&home, &t)).is_empty());
}

#[test]
fn a_queue_without_interrupt_runs_on_by_itself() {
    let home = dir("auto");
    let _d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "first", "auto");
    send(&home, &t, "second", "auto");
    send(&home, &t, "third", "auto");
    let evs = wait_for(&home, &t, "all three", idle_with(3));
    assert_eq!(texts(&evs, "agent_text").len(), 6);
    assert_eq!(lines(&home, "claude.msgs"), ["first", "second", "third"]);
}

#[test]
fn the_queue_survives_a_restart_and_waits_after_a_failed_turn() {
    let home = dir("restart");
    let mut d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "slow one", "auto");
    send(&home, &t, "after restart", "auto");
    assert_eq!(queue_texts(&queue(&home, &t)), ["after restart"]);
    // The daemon dies in the middle of the turn.
    d.0.kill().unwrap();
    d.0.wait().unwrap();
    let _d = start(&home);
    let evs = wait_for(&home, &t, "failed turn", |e| {
        states(e).last().is_some_and(|s| s == "failed")
    });
    assert!(evs.iter().any(|e| e["kind"] == "error"));
    // Still queued, and held: the turn that failed is not followed by another on its own.
    std::thread::sleep(Duration::from_millis(700));
    let q = queue(&home, &t);
    assert_eq!(
        (queue_texts(&q), q["paused"].clone()),
        (vec!["after restart".into()], json!(true))
    );
    call(&home, "queue.resume", json!({"thread": t}));
    let evs = wait_for(&home, &t, "delivery", |e| {
        texts(e, "user_msg").contains(&"after restart".to_string())
            && states(e).last().is_some_and(|s| s == "idle")
    });
    assert!(texts(&evs, "agent_text").contains(&"reply to after restart".to_string()));
    assert!(queue_texts(&queue(&home, &t)).is_empty());
}

#[test]
fn a_queued_message_keeps_its_attachment() {
    let home = dir("attach");
    let _d = start(&home);
    let t = create(&home, claude());
    let png = home.join("pic.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n0000").unwrap();
    send(&home, &t, "slow job", "auto");
    call(
        &home,
        "thread.send",
        json!({"thread": t, "text": "look", "mode": "queue", "attachments": [{"path": png}]}),
    );
    let q = queue(&home, &t);
    assert_eq!(q["items"][0]["attachments"][0]["name"], "pic.png");
    assert_eq!(q["items"][0]["attachments"][0]["mime"], "image/png");
    call(&home, "thread.interrupt", json!({"thread": t}));
    wait_for(&home, &t, "idle", idle_with(1));
    call(&home, "queue.resume", json!({"thread": t}));
    let evs = wait_for(&home, &t, "delivery", idle_with(2));
    let msg = evs.iter().rfind(|e| e["kind"] == "user_msg").unwrap();
    assert_eq!(msg["payload"]["attachments"][0]["name"], "pic.png");
}

#[test]
fn queue_remove_takes_the_last_one_a_given_one_or_all() {
    let home = dir("remove");
    let _d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "slow job", "auto");
    for m in ["a", "b", "c", "d"] {
        send(&home, &t, m, "auto");
    }
    let q = call(&home, "queue.remove", json!({"thread": t}));
    assert_eq!(queue_texts(&q), ["a", "b", "c"]);
    let id = q["items"][1]["id"].clone();
    let q = call(&home, "queue.remove", json!({"thread": t, "id": id}));
    assert_eq!(queue_texts(&q), ["a", "c"]);
    let q = call(&home, "queue.remove", json!({"thread": t, "all": true}));
    assert!(queue_texts(&q).is_empty());
    assert!(queue_texts(&queue(&home, &t)).is_empty());
    // Nothing waits any more: the interrupt leaves the thread idle and silent.
    call(&home, "thread.interrupt", json!({"thread": t}));
    wait_for(&home, &t, "idle", idle_with(1));
    assert_eq!(lines(&home, "claude.msgs"), ["slow job"]);
}

#[test]
fn claude_interrupt_ends_the_turn_without_a_failure() {
    let home = dir("int-claude");
    let _d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "slow job", "auto");
    wait_for(&home, &t, "agent text", |e| {
        !texts(e, "agent_text").is_empty()
    });
    call(&home, "thread.interrupt", json!({"thread": t}));
    let evs = wait_for(&home, &t, "idle", |e| {
        states(e).last().is_some_and(|s| s == "idle")
    });
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
    assert!(
        evs.iter()
            .any(|e| e["kind"] == "info" && e["payload"]["message"] == "interrupted")
    );
    // Not running any more: another interrupt is an error, a new message works as usual.
    let err = Client::connect(&home).try_call("thread.interrupt", json!({"thread": t}));
    assert!(err.unwrap_err().contains("not running"));
    send(&home, &t, "next", "auto");
    let evs = wait_for(&home, &t, "next turn", idle_with(2));
    assert!(texts(&evs, "agent_text").contains(&"reply to next".to_string()));
}

#[test]
fn claude_steer_goes_into_the_running_turn_without_interrupting() {
    let home = dir("steer-claude");
    let _d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "slow job", "auto");
    wait_for(&home, &t, "agent text", |e| {
        !texts(e, "agent_text").is_empty()
    });
    assert_eq!(send(&home, &t, "do this instead", "steer")["queued"], false);
    let evs = wait_for(&home, &t, "steered turn", |e| {
        texts(e, "agent_text").contains(&"reply to do this instead".to_string())
            && states(e).last().is_some_and(|s| s == "idle")
    });
    // Stored at once with the steer flag; one turn took both messages, nothing was interrupted, and
    // the thread never went idle in between (one running, one idle).
    let steered = evs.iter().rfind(|e| e["kind"] == "user_msg").unwrap();
    assert_eq!(steered["payload"]["steer"], true);
    assert_eq!(texts(&evs, "user_msg"), ["slow job", "do this instead"]);
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
    assert_eq!(states(&evs), ["running", "idle"]);
    assert_eq!(lines(&home, "claude.msgs"), ["slow job", "do this instead"]);
    assert!(lines(&home, "claude.interrupts").is_empty());
    // A steer with nothing running is a plain send.
    assert_eq!(send(&home, &t, "plain", "steer")["queued"], false);
    wait_for(&home, &t, "plain turn", idle_with(3));
    assert!(lines(&home, "claude.interrupts").is_empty());
}

#[test]
fn a_thread_counts_its_running_subagents_after_the_turn_ends() {
    let home = dir("agents-running");
    let _d = start(&home);
    let t = create(&home, claude());
    let running = |home: &Path| {
        let all = call(home, "thread.list", json!({}));
        all.as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == t.as_str())
            .map(|x| x["agents_running"].as_u64().unwrap_or(0))
    };
    send(&home, &t, "bg one", "auto");
    wait_for(&home, &t, "the turn", idle_with(1));
    // Idle, but its background subagent still works.
    assert_eq!(running(&home), Some(1));
    send(&home, &t, "fin", "auto");
    wait_for(&home, &t, "the second turn", idle_with(2));
    assert_eq!(running(&home), Some(0));
}

#[test]
fn claude_steer_keeps_background_subagents_running_but_stop_still_interrupts() {
    let home = dir("steer-bg");
    let _d = start(&home);
    let t = create(&home, claude());
    send(&home, &t, "slow bg job", "auto");
    wait_for(&home, &t, "the subagent", |e| {
        e.iter()
            .any(|e| e["kind"] == "task" && e["payload"]["background"] == true)
    });
    send(&home, &t, "do this instead", "steer");
    let evs = wait_for(&home, &t, "steered turn", |e| {
        texts(e, "agent_text").contains(&"reply to do this instead".to_string())
            && states(e).last().is_some_and(|s| s == "idle")
    });
    // The message was taken into the turn: no interrupt (it would stop the subagent), no "interrupted".
    assert!(lines(&home, "claude.interrupts").is_empty());
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
    assert!(!evs.iter().any(|e| e["payload"]["message"] == "interrupted"));
    assert_eq!(
        lines(&home, "claude.msgs"),
        ["slow bg job", "do this instead"]
    );
    // An explicit interrupt still interrupts, subagent or not.
    send(&home, &t, "slow bg again", "auto");
    wait_for(&home, &t, "second turn", |e| {
        texts(e, "agent_text").contains(&"working slow bg again".to_string())
    });
    call(&home, "thread.interrupt", json!({"thread": t}));
    let evs = wait_for(&home, &t, "interrupted", |e| {
        e.iter()
            .any(|e| e["kind"] == "info" && e["payload"]["message"] == "interrupted")
    });
    assert_eq!(lines(&home, "claude.interrupts"), ["interrupt"]);
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
}

// A turn stuck on an approval has nothing running to lose: a steer cuts it short as it always did.
// With a subagent at work it does not: the message waits behind the approval, and nothing is stopped.
#[test]
fn claude_steer_on_an_approval_interrupts_only_without_subagents() {
    let home = dir("steer-ask");
    let _d = start(&home);
    let t = create(&home, claude());
    let asked = |e: &[Value]| {
        e.iter().any(|e| e["kind"] == "approval_request")
            && states(e).last().is_some_and(|s| s == "awaiting_approval")
    };
    send(&home, &t, "ask first", "auto");
    wait_for(&home, &t, "the approval", asked);
    send(&home, &t, "go left", "steer");
    wait_for(&home, &t, "steered turn", |e| {
        texts(e, "agent_text").contains(&"reply to go left".to_string())
            && states(e).last().is_some_and(|s| s == "idle")
    });
    assert_eq!(lines(&home, "claude.interrupts"), ["interrupt"]);
    assert_eq!(lines(&home, "claude.msgs"), ["ask first", "go left"]);

    send(&home, &t, "ask bg second", "auto");
    let evs = wait_for(&home, &t, "the second approval", |e| {
        e.iter().filter(|e| e["kind"] == "approval_request").count() == 2
            && states(e).last().is_some_and(|s| s == "awaiting_approval")
    });
    send(&home, &t, "go right", "steer");
    wait_for(&home, &t, "the message sent", |_| {
        lines(&home, "claude.msgs").contains(&"go right".to_string())
    });
    assert_eq!(
        lines(&home, "claude.interrupts").len(),
        1,
        "no second interrupt"
    );
    let rid = evs
        .iter()
        .rfind(|e| e["kind"] == "approval_request")
        .unwrap()["payload"]["request_id"]
        .clone();
    call(
        &home,
        "approval.respond",
        json!({"thread": t, "request_id": rid, "decision": "deny"}),
    );
    let evs = wait_for(&home, &t, "idle again", |e| {
        texts(e, "agent_text").contains(&"reply to ask bg second".to_string())
            && states(e).last().is_some_and(|s| s == "idle")
    });
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
}

#[test]
fn acp_interrupt_cancels_and_steer_cancels_then_prompts() {
    let home = dir("acp");
    // The fake agent reads the start of the message; `rx_wrap` would put its note there.
    std::fs::write(home.join("config"), "rx_wrap=off\n").unwrap();
    let _d = start(&home);
    let p = acp(&home);
    let t = create(&home, p.clone());
    send(&home, &t, "slow job", "auto");
    wait_for(&home, &t, "agent text", |e| {
        !texts(e, "agent_text").is_empty() || states(e).len() == 1
    });
    std::thread::sleep(Duration::from_millis(600));
    // Interrupt: `session/cancel`, then the thread is idle with an Info and no error.
    call(&home, "thread.interrupt", json!({"thread": t}));
    let evs = wait_for(&home, &t, "idle", |e| {
        states(e).last().is_some_and(|s| s == "idle")
    });
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
    assert!(
        evs.iter()
            .any(|e| e["kind"] == "info" && e["payload"]["message"] == "interrupted")
    );
    // Steer: cancel, and the new prompt follows in the same session.
    send(&home, &t, "slow again", "auto");
    std::thread::sleep(Duration::from_millis(600));
    send(&home, &t, "go left", "steer");
    // (The chunks of one message are stored as one text.)
    let evs = wait_for(&home, &t, "steered turn", |e| {
        texts(e, "agent_text")
            .iter()
            .any(|t| t.ends_with("reply to go left"))
            && states(e).last().is_some_and(|s| s == "idle")
    });
    assert!(!evs.iter().any(|e| e["kind"] == "error"), "{evs:#?}");
    let steered = evs.iter().rfind(|e| e["kind"] == "user_msg").unwrap();
    assert_eq!(steered["payload"]["steer"], true);
    assert_eq!(
        lines(&home, "acp.msgs"),
        ["slow job", "slow again", "go left"]
    );
}
