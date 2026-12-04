//! Stage 14: the commands, skills and MCP servers an agent reports reach subscribers and survive
//! in the store; slash commands and `@file` mentions travel to the agent as written. Fake `claude`
//! and ACP agents are shell scripts that report what claude 2.1 and grok report.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// `init` names the commands and the skills (a subset) and the MCP servers; `commands_changed`
// follows with descriptions (a ` (user)` ending belongs to the description), and init comes again
// with every turn, as it does in claude. Every line written to stdin is kept.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in
*--no-session-persistence*) echo '"T"'; exit 0;;
esac
init='{"type":"system","subtype":"init","session_id":"c1","model":"claude-haiku-5-5","slash_commands":["context","pingcmd","pingskill","ponytail:ponytail"],"skills":["pingskill","ponytail:ponytail"],"mcp_servers":[{"name":"xcode","status":"connected"},{"name":"broken","status":"failed"},{"name":"ctx7","status":"connected"}]}'
echo "$init"
echo '{"type":"system","subtype":"commands_changed","commands":[{"name":"context","description":"Show context usage","argumentHint":"","descriptionEnding":""},{"name":"pingcmd","description":"Probe command (user)","argumentHint":"<arg>","descriptionEnding":" (user)"},{"name":"pingskill","description":"Probe  skill   text (user)","argumentHint":"","descriptionEnding":" (user)"},{"name":"ponytail:ponytail","description":"Lazy mode (plugin)","argumentHint":"","descriptionEnding":" (plugin)"}]}'
while read -r l; do
  echo "$l" >> "$PWD/in.log"
  echo "$init"
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"ok"}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":[]}'
done
"#;

// Like grok: the commands come before the answer to `session/new` (as a `session/update` of that
// session) and again, changed, during the turn. The prompt request is kept.
const FAKE_ACP: &str = r#"#!/bin/sh
up() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$1'","update":'"$2"'}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l
up s1 '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Compress history","input":null},{"name":"always-approve","description":"Toggle","input":{"hint":"on|off"}},{"name":"my-skill","description":"A skill","input":null,"_meta":{"scope":"user","path":"/h/.grok/skills/my-skill/SKILL.md"}}]}'
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l; echo "$l" > "$PWD/prompt.json"
up s1 '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Compress history","input":null},{"name":"late","description":"Arrived later","input":null}]}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
cat >/dev/null
"#;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cm-{name}-{}", std::process::id()));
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
        }
    }
}

/// The `commands` notification a fresh subscriber of the thread gets once `ok` accepts one (the
/// stored list is replayed on subscribing; a change after that arrives live).
fn commands_where(home: &Path, thread: &str, ok: impl Fn(&Value) -> bool) -> Value {
    let mut c = Client::connect(home);
    c.call("events.subscribe", json!({"thread": thread, "from_seq": 1}));
    let t = Instant::now();
    loop {
        assert!(
            t.elapsed() < Duration::from_secs(12),
            "no matching commands"
        );
        let m = c.read();
        if m.method.as_deref() == Some("commands") {
            let p = m.params.unwrap();
            if ok(&p) {
                return p;
            }
        }
    }
}

fn names(p: &Value) -> Vec<String> {
    p["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect()
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn claude_commands_skills_and_mcp_reach_subscribers_and_slash_goes_through_as_written() {
    let home = dir("claude");
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let _daemon = start(&home);
    let mut c = Client::connect(&home);
    let id = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": cwd,
               "prompt": "/pingcmd with an arg"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Descriptions come with `commands_changed`: wait for them, not just for init's names.
    let p = commands_where(&home, &id, |p| p["commands"][0]["description"].is_string());
    assert_eq!(
        names(&p),
        ["context", "pingcmd", "pingskill", "ponytail:ponytail"]
    );
    let by = |n: &str| {
        p["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == n)
            .unwrap()
            .clone()
    };
    // The description loses its ` (user)` ending, whitespace is flattened, the hint is kept.
    assert_eq!(by("pingcmd")["description"], "Probe command");
    assert_eq!(by("pingcmd")["hint"], "<arg>");
    assert_eq!(by("pingskill")["description"], "Probe skill text");
    assert!(by("context")["hint"].is_null());
    // Skills are the ones init lists as such; a failed MCP server is not offered.
    let skills: Vec<bool> = ["context", "pingcmd", "pingskill", "ponytail:ponytail"]
        .iter()
        .map(|n| by(n)["skill"] == true)
        .collect();
    assert_eq!(skills, [false, false, true, true]);
    assert_eq!(p["mcp"], json!(["xcode", "ctx7"]));

    // A reopened thread has them from the store, replayed on subscribing.
    until("first turn", || {
        std::fs::read_to_string(cwd.join("in.log")).is_ok_and(|l| l.contains("pingcmd"))
    });
    let again = commands_where(&home, &id, |_| true);
    assert_eq!(again["commands"], p["commands"]);

    // A slash command reaches the CLI as typed, in a plain user message.
    until("idle", || {
        c.call("thread.list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == id && t["state"] == "idle")
    });
    c.call("thread.send", json!({"thread": id, "text": "/pingskill"}));
    until("second turn", || {
        std::fs::read_to_string(cwd.join("in.log")).is_ok_and(|l| l.lines().count() == 2)
    });
    let log = std::fs::read_to_string(cwd.join("in.log")).unwrap();
    let texts: Vec<String> = log
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            v["message"]["content"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(texts, ["/pingcmd with an arg", "/pingskill"]);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn acp_commands_before_session_new_are_kept_and_a_later_update_replaces_them() {
    let home = dir("acp");
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let agent = script(&home, "grokish.sh", FAKE_ACP);
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("note.txt"), "x").unwrap();
    std::fs::write(home.join("outside.txt"), "x").unwrap();
    let _daemon = start(&home);
    let mut c = Client::connect(&home);
    let id = c.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": cwd,
               "prompt": "/compact then read @note.txt, @../outside.txt and @nope.txt."}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();

    // The list sent before `session/new` was answered was not dropped with the rest of the
    // handshake's chatter (first list: hint and skill flag), and the one sent in the turn replaced
    // it.
    let first = commands_where(&home, &id, |p| names(p).contains(&"my-skill".to_string()));
    assert_eq!(
        first["commands"][1],
        json!({"name": "always-approve", "description": "Toggle", "hint": "on|off", "skill": false})
    );
    assert_eq!(first["commands"][2]["skill"], true);
    let last = commands_where(&home, &id, |p| names(p) == ["compact", "late"]);
    assert_eq!(last["commands"][0]["description"], "Compress history");
    assert_eq!(last["mcp"], json!([]));

    // The prompt: the text as written, plus a `resource_link` for the one mention that is a file
    // inside the thread's directory. `../outside.txt` and a missing file stay text.
    until("prompt", || cwd.join("prompt.json").exists());
    let prompt: Value =
        serde_json::from_str(&std::fs::read_to_string(cwd.join("prompt.json")).unwrap()).unwrap();
    let blocks = prompt["params"]["prompt"].as_array().unwrap();
    assert_eq!(
        blocks[0]["text"],
        "/compact then read @note.txt, @../outside.txt and @nope.txt."
    );
    let links: Vec<&Value> = blocks
        .iter()
        .filter(|b| b["type"] == "resource_link")
        .collect();
    assert_eq!(links.len(), 1, "{blocks:?}");
    assert_eq!(links[0]["name"], "note.txt");
    let uri = links[0]["uri"].as_str().unwrap();
    assert!(
        uri.starts_with("file:///") && uri.ends_with("/proj/note.txt"),
        "{uri}"
    );
    let _ = std::fs::remove_dir_all(&home);
}
