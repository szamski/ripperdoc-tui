//! Stage 10: the model of a thread, subagents pinned to their call, the agent-written title and
//! the Rex variables of the agent process. Fake `claude` and ACP agents are shell scripts.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// The title run (`--no-session-persistence`) records its arguments and prompt and answers with a
// quoted title; the agent records its environment and pid, and runs one subagent per message.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in
*--no-session-persistence*)
  echo "$*" > "$PWD/title.args"
  cat > "$PWD/title.prompt"
  echo '"Fix Login Redirect."'
  exit 0;;
esac
env | grep -E '^(RIPPERDOC_RX_|RX_OWNER)' | sort > "$PWD/agent.env"
echo $$ > "$PWD/agent.pid"
init='{"type":"system","subtype":"init","session_id":"c1","model":"claude-haiku-5-5"}'
echo "$init"
while read -r l; do
  echo "$init"
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"tool_use","id":"ag1","name":"Agent","input":{"description":"scan repo","prompt":"look"}}]}}'
  echo '{"type":"system","subtype":"task_started","task_id":"tk1","tool_use_id":"ag1","description":"scan repo","task_type":"local_agent","is_backgrounded":false}'
  echo '{"type":"system","subtype":"task_started","task_id":"sh1","tool_use_id":"bg1","description":"a shell","task_type":"local_bash"}'
  echo '{"type":"assistant","session_id":"c1","parent_tool_use_id":"ag1","message":{"content":[{"type":"tool_use","id":"k1","name":"Read","input":{"file_path":"a.rs"}}]}}'
  echo '{"type":"user","session_id":"c1","parent_tool_use_id":"ag1","message":{"content":[{"type":"tool_result","tool_use_id":"k1","content":"boom","is_error":true}]}}'
  echo '{"type":"assistant","session_id":"c1","parent_tool_use_id":"ag1","message":{"content":[{"type":"text","text":"subagent chatter"}]}}'
  echo '{"type":"system","subtype":"task_notification","task_id":"tk1","tool_use_id":"ag1","status":"completed","usage":{"duration_ms":3000}}'
  echo '{"type":"user","session_id":"c1","message":{"content":[{"type":"tool_result","tool_use_id":"ag1","content":"done","is_error":false}]}}'
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"All done"}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":[]}'
done
"#;

// Like grok: the model in the `session/new` answer, a spawn tool call the agent marks as a task, the
// vendor notifications of the subagent and the updates of its own session.
const FAKE_ACP: &str = r#"#!/bin/sh
env | grep -E '^(RIPPERDOC_RX_|RX_OWNER)' | sort > "$PWD/agent.env"
up() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$1'","update":'"$2"'}}'; }
vendor() { echo '{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"s1","update":'"$1"'}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"currentModelId":"grok-4.7"}}}'
read l
up s1 '{"sessionUpdate":"tool_call","toolCallId":"sp1","title":"task","rawInput":{},"_meta":{"x.ai/tool":{"kind":"task"}}}'
up s1 '{"sessionUpdate":"tool_call_update","toolCallId":"sp1","status":"completed","content":[{"type":"text","text":"started"}]}'
vendor '{"sessionUpdate":"subagent_spawned","subagent_id":"ch1","child_session_id":"ch1","description":"Count files"}'
up ch1 '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"child chatter"}}'
up ch1 '{"sessionUpdate":"tool_call","toolCallId":"k1","title":"ls","rawInput":{"command":"ls"}}'
up ch1 '{"sessionUpdate":"tool_call_update","toolCallId":"k1","status":"completed","content":[{"type":"text","text":"a b"}]}'
vendor '{"sessionUpdate":"subagent_finished","subagent_id":"ch1","child_session_id":"ch1","status":"completed","duration_ms":2000,"tool_calls":1}'
up s1 '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"counted"}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
cat >/dev/null
"#;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sa-{name}-{}", std::process::id()));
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
}

/// The stored events of the thread up to its first idle state, as a fresh client reads them.
fn events(home: &Path, thread: &str) -> Vec<Value> {
    let mut c = Client::connect(home);
    c.call("events.subscribe", json!({"thread": thread, "from_seq": 1}));
    let mut out: Vec<Value> = vec![];
    loop {
        let m = c.read();
        if m.method.as_deref() != Some("event") {
            continue;
        }
        let e = m.params.unwrap();
        let idle = e["kind"] == "state_changed" && e["payload"]["state"] == "idle";
        out.push(e);
        if idle && out.iter().any(|e| e["kind"] == "user_msg") {
            // The turn's own idle comes after the first stored `running`.
            if out.iter().any(|e| e["payload"]["state"] == "running") {
                return out;
            }
        }
    }
}

fn thread(c: &mut Client, id: &str) -> Value {
    c.call("thread.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap()
        .clone()
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn claude_model_subagent_title_and_rex_environment() {
    let home = dir("claude");
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let _daemon = start(&home);
    let mut c = Client::connect(&home);
    let mut watcher = Client::connect(&home);
    watcher.call("threads.subscribe", json!({}));
    let id = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": cwd,
               "prompt": "please fix the login redirect", "rex": "block:01a2-feed"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let evs = events(&home, &id);

    // The subagent: its call, its running state, its own tool call and failed result tagged with
    // the parent, its end with the time the CLI measured. Its chatter and a background shell are
    // not in the transcript.
    let shape: Vec<(String, String)> = evs
        .iter()
        .filter(|e| !matches!(e["kind"].as_str(), Some("user_msg" | "state_changed")))
        .map(|e| {
            let p = &e["payload"];
            let what = match e["kind"].as_str().unwrap() {
                "tool_call" => format!(
                    "{} {}",
                    p["name"].as_str().unwrap(),
                    p["parent"].as_str().unwrap_or("-")
                ),
                "task" => format!(
                    "{} {}",
                    p["status"].as_str().unwrap(),
                    p["id"].as_str().unwrap()
                ),
                "tool_result" => {
                    format!("{} {}", p["is_error"], p["parent"].as_str().unwrap_or("-"))
                }
                _ => p["text"].as_str().unwrap_or_default().to_string(),
            };
            (e["kind"].as_str().unwrap().to_string(), what)
        })
        .collect();
    let want = [
        ("tool_call", "Agent -"),
        ("task", "running ag1"),
        ("tool_call", "Read ag1"),
        ("tool_result", "true ag1"),
        ("task", "completed ag1"),
        ("tool_result", "false -"),
        ("agent_text", "All done"),
    ]
    .map(|(k, w)| (k.to_string(), w.to_string()));
    assert_eq!(shape, want);
    let call = evs.iter().find(|e| e["kind"] == "tool_call").unwrap();
    assert_eq!(call["payload"]["subagent"], true);
    let task = evs
        .iter()
        .find(|e| e["payload"]["status"] == "completed")
        .unwrap();
    assert_eq!(task["payload"]["duration_ms"], 3000);

    // The model from `system/init`.
    assert_eq!(thread(&mut c, &id)["model"], "claude-haiku-5-5");

    // The title run: its arguments, its prompt from stdin, the cleaned answer, the thread, the
    // notification and the window file the Rex side reads.
    until("title", || {
        thread(&mut c, &id)["title"] == "Fix Login Redirect"
    });
    let args = std::fs::read_to_string(home.join("title/title.args")).unwrap();
    for flag in [
        "-p",
        "--model haiku",
        "--no-session-persistence",
        "--output-format text",
    ] {
        assert!(args.contains(flag), "{flag} in {args}");
    }
    let prompt = std::fs::read_to_string(home.join("title/title.prompt")).unwrap();
    assert!(prompt.contains("please fix the login redirect"), "{prompt}");
    assert!(
        !args.contains("please fix"),
        "the message must not be in the arguments: {args}"
    );
    until("window file", || {
        std::fs::read_to_string(home.join("rx").join(&id)).is_ok_and(|w| w == "Fix Login Redirect")
    });
    until("thread notification", || {
        while let Some(m) = watcher.seen.pop() {
            if m.params.is_some_and(|t| t["title"] == "Fix Login Redirect") {
                return true;
            }
        }
        let m = watcher.read();
        watcher.seen.push(m);
        false
    });

    // The agent process: Rex variables, and `RX_OWNER` is the pid of the agent itself.
    let env = std::fs::read_to_string(cwd.join("agent.env")).unwrap();
    let pid = std::fs::read_to_string(cwd.join("agent.pid")).unwrap();
    for line in [
        "RIPPERDOC_RX_APP=claude-code".to_string(),
        "RIPPERDOC_RX_SESSION=proj".to_string(),
        format!("RX_OWNER={}", pid.trim()),
        format!(
            "RIPPERDOC_RX_WINDOW_FILE={}",
            home.join("rx").join(&id).display()
        ),
        format!(
            "RIPPERDOC_RX_SESSION_FILE={}",
            home.join("rx").join(format!("{id}.session")).display()
        ),
    ] {
        assert!(env.lines().any(|l| l == line), "{line} in {env}");
    }
    assert!(
        env.lines().any(|l| l.starts_with("RIPPERDOC_RX_WINDOW=")),
        "{env}"
    );
    // The Rex pane the creating client sent, kept for `rx`; a later message replaces it.
    let session = home.join("rx").join(format!("{id}.session"));
    assert_eq!(
        std::fs::read_to_string(&session).unwrap(),
        "block:01a2-feed"
    );
    c.call(
        "thread.send",
        json!({"thread": id, "text": "again", "rex": "block:01a2-beef"}),
    );
    assert_eq!(
        std::fs::read_to_string(&session).unwrap(),
        "block:01a2-beef"
    );

    // With the title in the config off, the next thread keeps the title of its prompt.
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let off = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": cwd,
               "prompt": "leave this title alone"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    events(&home, &off);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(thread(&mut c, &off)["title"], "leave this title alone");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn acp_model_and_subagent_events_without_an_agent_call() {
    let home = dir("acp");
    let agent = script(&home, "grokish.sh", FAKE_ACP);
    let _daemon = start(&home);
    let mut c = Client::connect(&home);
    let id = c.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": home, "prompt": "count"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let evs = events(&home, &id);
    let shape: Vec<String> = evs
        .iter()
        .filter(|e| !matches!(e["kind"].as_str(), Some("user_msg" | "state_changed")))
        .map(|e| {
            let p = &e["payload"];
            match e["kind"].as_str().unwrap() {
                "task" => format!(
                    "task {} {}",
                    p["status"].as_str().unwrap(),
                    p["id"].as_str().unwrap()
                ),
                "tool_call" | "tool_result" => {
                    format!(
                        "{} parent={}",
                        e["kind"].as_str().unwrap(),
                        p["parent"].as_str().unwrap_or("-")
                    )
                }
                k => format!("{k} {}", p["text"].as_str().unwrap_or_default()),
            }
        })
        .collect();
    assert_eq!(
        shape,
        [
            "task running ch1",
            "tool_call parent=ch1",
            "tool_result parent=ch1",
            "task completed ch1",
            "agent_text counted",
        ]
    );
    let t = thread(&mut c, &id);
    assert_eq!(t["model"], "grok-4.7");
    let env = std::fs::read_to_string(home.join("agent.env")).unwrap();
    assert!(
        env.lines().any(|l| l == "RIPPERDOC_RX_APP=grokish.sh"),
        "{env}"
    );
    assert!(env.lines().any(|l| l.starts_with("RX_OWNER=")), "{env}");
    let _ = std::fs::remove_dir_all(&home);
}
