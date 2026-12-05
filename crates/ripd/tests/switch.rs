//! Stage 19A: full access, model and effort reach the agent's argv; a thread changes model, effort
//! or agent while idle (and not while a turn runs); a new agent is told the conversation once.
//! Fake `claude` and `grok` are shell scripts that keep their argv and what they are sent.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// Every start appends its argv to `argv.log`, every message to `in.log`; "slow" keeps a turn open.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in
*--no-session-persistence*) echo '"T"'; exit 0;;
esac
echo "$*" >> "$PWD/argv.log"
echo '{"type":"system","subtype":"init","session_id":"c1","model":"claude-opus-5-5"}'
while read -r l; do
  printf "%s\n" "$l" >> "$PWD/in.log"
  case "$l" in *slow*) sleep 2;; esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"ok from claude"}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":[]}'
done
"#;

// Answers any number of prompts (ids 3, 4, ...) and keeps them in `prompts.log`.
const FAKE_GROK: &str = r#"#!/bin/sh
echo "$*" >> "$PWD/grok-argv.log"
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
n=3
while read -r l; do
  printf "%s\n" "$l" >> "$PWD/prompts.log"
  echo '{"jsonrpc":"2.0","id":'$n',"result":{"stopReason":"end_turn"}}'
  n=$((n+1))
done
"#;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sw-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn script(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(home: &Path, grok: bool) -> Daemon {
    script(&home.join("bin"), "claude", FAKE_CLAUDE);
    if grok {
        script(&home.join("bin"), "grok", FAKE_GROK);
    }
    let path = format!(
        "{}:{}",
        home.join("bin").display(),
        // Without a grok of ours the real one, if any, must not be found either.
        if grok {
            std::env::var("PATH").unwrap()
        } else {
            "/usr/bin:/bin".into()
        }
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
    fn raw(&mut self, method: &str, params: Value) -> Rpc {
        self.id += 1;
        let line = serde_json::to_string(&Rpc::request(self.id, method, params)).unwrap();
        writeln!(self.w, "{line}").unwrap();
        loop {
            let mut l = String::new();
            assert!(self.r.read_line(&mut l).unwrap() > 0, "connection closed");
            let m: Rpc = serde_json::from_str(&l).unwrap();
            if m.id == Some(json!(self.id)) {
                return m;
            }
        }
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        let m = self.raw(method, params);
        assert!(m.error.is_none(), "{method}: {:?}", m.error);
        m.result.unwrap()
    }
    fn fails(&mut self, method: &str, params: Value) -> String {
        self.raw(method, params)
            .error
            .expect("expected an error")
            .message
    }
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(12), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn state(c: &mut Client, id: &str) -> String {
    let all = c.call("thread.list", Value::Null);
    let t = all
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap();
    t["state"].as_str().unwrap().to_string()
}

fn idle(home: &Path, id: &str) {
    until("idle", || state(&mut Client::connect(home), id) == "idle");
}

fn read(cwd: &Path, file: &str) -> String {
    std::fs::read_to_string(cwd.join(file)).unwrap_or_default()
}

/// Every event of the thread (what the stored log replays on subscribing).
fn infos(home: &Path, id: &str) -> Vec<String> {
    let mut c = Client::connect(home);
    c.call("events.subscribe", json!({"thread": id, "from_seq": 1}));
    c.w.set_read_timeout(Some(Duration::from_millis(600)))
        .unwrap();
    let mut out = vec![];
    loop {
        let mut l = String::new();
        if c.r.read_line(&mut l).unwrap_or(0) == 0 {
            return out;
        }
        let m: Rpc = serde_json::from_str(&l).unwrap();
        if m.method.as_deref() == Some("event") {
            let p = m.params.unwrap();
            if p["kind"] == "info" {
                out.push(
                    p["payload"]["message"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
        }
    }
}

#[test]
fn full_access_model_and_effort_switches_and_a_new_agent_hears_the_conversation_once() {
    let home = dir("flow");
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let _daemon = start(&home, true);
    let mut c = Client::connect(&home);

    let installed = c.call("agents.installed", Value::Null);
    assert_eq!(installed, json!({"claude": true, "grok": true}));

    // full-access reaches claude as bypassPermissions, with the model and the effort.
    let id = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "full-access", "model": "opus", "effort": "high"}},
               "cwd": cwd, "prompt": "hello"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    until("first turn", || read(&cwd, "in.log").contains("hello"));
    idle(&home, &id);
    let argv = read(&cwd, "argv.log");
    for want in [
        "--permission-mode bypassPermissions",
        "--model opus",
        "--effort high",
    ] {
        assert!(argv.contains(want), "{want} in {argv}");
    }
    assert!(
        !argv.contains("full-access") && !argv.contains("--resume"),
        "{argv}"
    );

    // Same agent, other model and effort: the session goes on (--resume), mode untouched.
    let t = c.call(
        "thread.switch",
        json!({"thread": id, "provider": "claude", "model": "sonnet", "effort": "low"}),
    );
    assert_eq!(t["provider"]["claude"]["model"], "sonnet");
    assert_eq!(t["provider"]["claude"]["permission_mode"], "full-access");
    assert_eq!(t["provider_session"], "c1");
    c.call("thread.send", json!({"thread": id, "text": "again"}));
    until("second start", || {
        read(&cwd, "argv.log").lines().count() == 2
    });
    let second = read(&cwd, "argv.log").lines().nth(1).unwrap().to_string();
    for want in [
        "--resume c1",
        "--model sonnet",
        "--effort low",
        "--permission-mode bypassPermissions",
    ] {
        assert!(second.contains(want), "{want} in {second}");
    }
    idle(&home, &id);

    // Not while a turn runs.
    c.call("thread.send", json!({"thread": id, "text": "slow one"}));
    let e = c.fails("thread.switch", json!({"thread": id, "provider": "grok"}));
    assert!(e.contains("busy"), "{e}");
    idle(&home, &id);

    // Another agent: same thread, a new session that is told what was said, once; the mode stays.
    let t = c.call("thread.switch", json!({"thread": id, "provider": "grok"}));
    assert_eq!(t["id"], id.as_str());
    assert!(t["provider_session"].is_null());
    assert!(
        infos(&home, &id)
            .iter()
            .any(|m| m.starts_with("→ switched to grok"))
    );
    c.call("thread.send", json!({"thread": id, "text": "now you"}));
    until("grok prompt", || {
        read(&cwd, "prompts.log").lines().count() == 1
    });
    let first = read(&cwd, "prompts.log");
    assert!(
        first.contains("Earlier conversation")
            && first.contains("hello")
            && first.contains("ok from claude"),
        "{first}"
    );
    assert!(first.contains("now you"), "{first}");
    assert!(read(&cwd, "grok-argv.log").contains("agent --always-approve stdio"));
    idle(&home, &id);
    c.call("thread.send", json!({"thread": id, "text": "and again"}));
    until("second grok prompt", || {
        read(&cwd, "prompts.log").lines().count() == 2
    });
    let both = read(&cwd, "prompts.log");
    assert_eq!(both.matches("Earlier conversation").count(), 1, "{both}");
    idle(&home, &id);

    // And back: claude starts a fresh session (no --resume), still in full access, and hears it all.
    let t = c.call(
        "thread.switch",
        json!({"thread": id, "provider": "claude", "model": "haiku"}),
    );
    assert_eq!(t["provider"]["claude"]["permission_mode"], "full-access");
    c.call("thread.send", json!({"thread": id, "text": "welcome back"}));
    until("third claude start", || {
        read(&cwd, "argv.log").lines().count() == 3
    });
    let third = read(&cwd, "argv.log").lines().nth(2).unwrap().to_string();
    assert!(
        third.contains("--model haiku")
            && third.contains("--permission-mode bypassPermissions")
            && !third.contains("--resume"),
        "{third}"
    );
    until("seeded message", || {
        read(&cwd, "in.log").contains("welcome back")
    });
    let inlog = read(&cwd, "in.log");
    let last = inlog.lines().last().unwrap();
    assert!(
        last.contains("Earlier conversation") && last.contains("and again"),
        "{last}"
    );
}

#[test]
fn a_missing_agent_is_not_offered_and_a_bad_model_is_refused() {
    let home = dir("missing");
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let _daemon = start(&home, false);
    let mut c = Client::connect(&home);
    assert_eq!(
        c.call("agents.installed", Value::Null),
        json!({"claude": true, "grok": false})
    );
    let id = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": null}}, "cwd": cwd}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let e = c.fails(
        "thread.switch",
        json!({"thread": id, "provider": "claude", "model": "--bad"}),
    );
    assert!(e.contains("invalid model"), "{e}");
    let e = c.fails(
        "thread.switch",
        json!({"thread": id, "provider": "claude", "effort": "extreme"}),
    );
    assert!(e.contains("effort"), "{e}");
}

// Like grok with a tool to run: asks, and goes on when answered (the answer is kept).
const FAKE_GROK_ASKS: &str = r#"#!/bin/sh
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l
echo '{"jsonrpc":"2.0","id":77,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"t1","title":"rm"},"options":[{"optionId":"no","name":"No","kind":"reject_once"},{"optionId":"yes","name":"Yes","kind":"allow_once"}]}}'
read -r r; printf "%s\n" "$r" > "$PWD/answer.json"
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
cat >/dev/null
"#;

#[test]
fn acp_full_access_answers_the_agents_questions_itself() {
    let home = dir("acp");
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let _daemon = start(&home, true);
    script(&home.join("bin"), "grok", FAKE_GROK_ASKS);
    let mut c = Client::connect(&home);
    let id = c.call(
        "thread.create",
        json!({"provider": {"acp": {"command": ["grok", "agent", "stdio"]}}, "cwd": cwd}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let t = c.call(
        "thread.configure",
        json!({"thread": id, "permission_mode": "full-access"}),
    );
    assert_eq!(
        t["provider"]["acp"]["command"],
        json!(["grok", "agent", "--always-approve", "stdio"])
    );
    assert!(
        c.fails(
            "thread.configure",
            json!({"thread": id, "permission_mode": "plan"})
        )
        .contains("full-access")
    );
    c.call("thread.send", json!({"thread": id, "text": "go"}));
    until("the answer", || {
        read(&cwd, "answer.json").contains("optionId")
    });
    assert!(
        read(&cwd, "answer.json").contains(r#""optionId":"yes""#),
        "{}",
        read(&cwd, "answer.json")
    );
    idle(&home, &id);
}
