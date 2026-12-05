//! T3 Code import against a synthetic T3 database holding just the tables and columns ripd reads
//! (docs/t3-import.md), with fake `claude` and `grok` agents.

use rip_proto::Rpc;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

const SCHEMA: &str = "
CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT, workspace_root TEXT NOT NULL, deleted_at TEXT);
CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT,
  title TEXT NOT NULL, default_provider TEXT NOT NULL, active_provider_thread_id TEXT, updated_at TEXT NOT NULL,
  archived_at TEXT, deleted_at TEXT, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, driver TEXT,
  provider_session_id TEXT, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_provider_sessions (provider_session_id TEXT PRIMARY KEY, payload_json TEXT NOT NULL);
CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL, type TEXT NOT NULL, status TEXT NOT NULL, payload_json TEXT NOT NULL);";

// Logs its arguments and every message it is sent (one JSON line each) in its cwd. A marker file
// makes --resume fail the way the real CLI does (an error `result`, then exit 1).
const FAKE_CLAUDE: &str = r#"#!/bin/sh
echo "$*" >> "$PWD/claude.args"
case "$*" in *--resume*)
  if [ -f "$PWD/reject-resume" ]; then
    echo '{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found"],"session_id":"c1"}'
    exit 1
  fi;;
esac
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read -r l; do
  printf '%s\n' "$l" >> "$PWD/claude.stdin"
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"ok"}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":[]}'
done
"#;

// ACP agent that supports session/load and notes which of load/new it was asked for.
const FAKE_GROK: &str = r#"#!/bin/sh
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
rid() { echo "$1" | sed 's/.*"id":\([0-9]*\).*/\1/'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
read l
case "$l" in
*session/load*) echo "load $l" >> "$PWD/acp.calls"; echo '{"jsonrpc":"2.0","id":2,"result":null}';;
*) echo new >> "$PWD/acp.calls"; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}';;
esac
while read l; do
  chunk ok; echo '{"jsonrpc":"2.0","id":'"$(rid "$l")"',"result":{"stopReason":"end_turn"}}'
done
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(home: &Path, env: &[(&str, String)]) -> Daemon {
    let sock = home.join("ripd.sock");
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
}

impl Client {
    fn connect(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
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
    fn try_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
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
                return match m.error {
                    Some(e) => Err(e.message),
                    None => Ok(m.result.unwrap()),
                };
            }
        }
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }
    /// A fresh connection per call: each `events.subscribe` stays on its connection for good.
    fn events(home: &Path, thread: &str, from: u64, stop: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut c = Self::connect(home);
        c.call(
            "events.subscribe",
            json!({"thread": thread, "from_seq": from}),
        );
        let mut out = vec![];
        loop {
            let m = c.read();
            if m.method.as_deref() == Some("event") {
                let ev = m.params.unwrap();
                out.push(ev.clone());
                if stop(&ev) {
                    return out;
                }
            }
        }
    }
}

fn idle(ev: &Value) -> bool {
    ev["kind"] == "state_changed" && ev["payload"]["state"] == "idle"
}

fn short_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rd-{name}-{}", std::process::id()));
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

struct Fixture {
    home: PathBuf,
    root: PathBuf,
    env: Vec<(&'static str, String)>,
}

/// Project `root` with: A (claude, session file present), B (claude, session file missing),
/// D (archived grok), plus a deleted thread, a subagent thread, an empty thread and a thread of
/// another project, none of which may show up.
fn fixture(name: &str) -> Fixture {
    let base = short_dir(name);
    let (home, root, other, cfg) = (
        base.join("h"),
        base.join("proj"),
        base.join("other"),
        base.join("cfg"),
    );
    for d in [&home, &root, &other, &cfg] {
        std::fs::create_dir_all(d).unwrap();
    }
    let enc: String = root
        .display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    std::fs::create_dir_all(cfg.join("projects").join(&enc)).unwrap();
    std::fs::write(cfg.join("projects").join(&enc).join("sess-A.jsonl"), "{}\n").unwrap();
    script(&base.join("bin"), "claude", FAKE_CLAUDE);
    script(&base.join("bin"), "grok", FAKE_GROK);

    let db = base.join("t3.sqlite");
    let c = Connection::open(&db).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    for (id, dir, deleted) in [
        ("p1", &root, None),
        ("p2", &other, None),
        ("p3", &root, Some("x")),
    ] {
        c.execute(
            "INSERT INTO projection_projects VALUES (?1, ?1, ?2, ?3)",
            params![id, dir.display().to_string(), deleted],
        )
        .unwrap();
    }
    let thread = |id: &str,
                  project: &str,
                  title: &str,
                  driver: &str,
                  session: Option<&str>,
                  updated: &str,
                  flags: (bool, bool, bool)| {
        let (archived, deleted, subagent) = flags;
        let lineage = if subagent {
            json!({"relationshipToParent": "subagent"})
        } else {
            json!({"relationshipToParent": null})
        };
        let active = session.map(|_| format!("pt-{id}"));
        c.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                project,
                title,
                driver,
                active,
                updated,
                archived.then_some("2026-11-01T00:00:00.000Z"),
                deleted.then_some("2026-11-02T00:00:00.000Z"),
                json!({"worktreePath": null, "lineage": lineage}).to_string()
            ],
        )
        .unwrap();
        if let Some(s) = session {
            c.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?2, ?3, ?4)",
                params![
                    format!("pt-{id}"),
                    driver,
                    format!("ps-{id}"),
                    json!({"nativeThreadRef": {"driver": driver, "nativeId": s}}).to_string()
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO orchestration_v2_projection_provider_sessions VALUES (?1, ?2)",
                params![
                    format!("ps-{id}"),
                    json!({"cwd": root.display().to_string()}).to_string()
                ],
            )
            .unwrap();
        }
    };
    let item = |thread: &str, ordinal: i64, ty: &str, status: &str, payload: Value| {
        c.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                format!("{thread}-{ordinal}"),
                thread,
                ordinal,
                ty,
                status,
                payload.to_string()
            ],
        )
        .unwrap();
    };
    let msg = |thread: &str, ordinal: i64, ty: &str, text: &str, at: &str| {
        item(
            thread,
            ordinal,
            ty,
            "completed",
            json!({"id": format!("{thread}-{ordinal}"), "text": text, "startedAt": at}),
        );
    };
    thread(
        "A",
        "p1",
        "Resumable claude",
        "claudeAgent",
        Some("sess-A"),
        "2026-11-25T10:40:00.000Z",
        (false, false, false),
    );
    thread(
        "B",
        "p1",
        "Session file gone",
        "claudeAgent",
        Some("sess-B"),
        "2026-11-24T10:00:00.000Z",
        (false, false, false),
    );
    thread(
        "D",
        "p1",
        "Old grok chat",
        "grok",
        Some("g-1"),
        "2026-11-23T10:00:00.000Z",
        (true, false, false),
    );
    thread(
        "C",
        "p1",
        "Deleted",
        "claudeAgent",
        Some("sess-C"),
        "2026-11-22T10:00:00.000Z",
        (false, true, false),
    );
    thread(
        "S",
        "p1",
        "Subagent work",
        "claudeAgent",
        Some("sess-S"),
        "2026-11-21T10:00:00.000Z",
        (false, false, true),
    );
    thread(
        "E",
        "p1",
        "Empty",
        "claudeAgent",
        None,
        "2026-11-20T10:00:00.000Z",
        (false, false, false),
    );
    thread(
        "X",
        "p2",
        "Elsewhere",
        "claudeAgent",
        Some("sess-X"),
        "2026-11-19T10:00:00.000Z",
        (false, false, false),
    );
    // Inserted out of order: T3's `ordinal` is the order.
    msg(
        "A",
        6,
        "assistant_message",
        "six",
        "2026-11-25T10:36:32.000Z",
    );
    item(
        "A",
        5,
        "dynamic_tool",
        "completed",
        json!({"id": "tool-2", "toolName": "Read", "input": {"file_path": "/x"}, "output": {"ok": true},
        "startedAt": "2026-11-25T10:36:31.000Z", "completedAt": "2026-11-25T10:36:31.200Z"}),
    );
    msg(
        "A",
        4,
        "user_message",
        "and 3+3?",
        "2026-11-25T10:36:30.000Z",
    );
    item(
        "A",
        7,
        "reasoning",
        "completed",
        json!({"id": "r", "text": "thinking", "startedAt": "2026-11-25T10:36:33.000Z"}),
    );
    msg(
        "A",
        3,
        "assistant_message",
        "four",
        "2026-11-25T10:36:22.000Z",
    );
    item(
        "A",
        2,
        "command_execution",
        "completed",
        json!({"id": "tool-1", "input": "echo hi", "output": "hi\n", "exitCode": 0,
        "startedAt": "2026-11-25T10:36:21.000Z", "completedAt": "2026-11-25T10:36:21.500Z"}),
    );
    msg(
        "A",
        1,
        "user_message",
        "what is 2+2?",
        "2026-11-25T10:36:20.312Z",
    );
    for t in ["B", "D", "C", "S", "X"] {
        msg(
            t,
            1,
            "user_message",
            &format!("q-{t}"),
            "2026-11-20T10:00:00.000Z",
        );
        msg(
            t,
            2,
            "assistant_message",
            &format!("a-{t}"),
            "2026-11-20T10:00:05.000Z",
        );
    }
    let path = format!(
        "{}:{}",
        base.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    Fixture {
        home,
        root,
        env: vec![
            ("PATH", path),
            ("RIPPERDOC_T3_DB", db.display().to_string()),
            ("CLAUDE_CONFIG_DIR", cfg.display().to_string()),
        ],
    }
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|t| t["t3_thread_id"].as_str().unwrap())
        .collect()
}

#[test]
fn import_history_resume_and_context_fallback() {
    let f = fixture("t3");
    let _d = start(&f.home, &f.env);
    let mut c = Client::connect(&f.home);
    let cwd = f.root.join("sub");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.display().to_string();

    // A cwd inside the project finds it; deleted, subagent, empty and foreign threads are not there.
    let list = c.call("t3.list", json!({"cwd": cwd}));
    assert_eq!(ids(&list), ["A", "B", "D"]);
    let by = |id: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|t| t["t3_thread_id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by("A")["title"], "Resumable claude");
    assert_eq!(by("A")["message_count"], 4);
    assert_eq!(by("A")["updated_at"], "2026-11-25T10:40:00.000Z");
    assert_eq!(
        (
            by("A")["resumable"].clone(),
            by("B")["resumable"].clone(),
            by("D")["resumable"].clone()
        ),
        (json!(true), json!(false), json!(true))
    );
    assert_eq!(
        (by("A")["archived"].clone(), by("D")["archived"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(by("D")["provider"], "grok");
    assert!(by("A")["imported_thread"].is_null());
    assert_eq!(
        ids(&c.call("t3.list", json!({"cwd": f.root.parent().unwrap()}))),
        Vec::<&str>::new()
    );

    // Unknown, deleted and foreign ids are refused and nothing is imported.
    for bad in ["C", "S", "X", "nope"] {
        let e = c
            .try_call(
                "t3.import",
                json!({"cwd": cwd, "t3_thread_ids": ["A", bad]}),
            )
            .unwrap_err();
        assert!(e.contains("no T3 thread"), "{bad}: {e}");
    }
    assert!(
        c.call("thread.list", json!({}))
            .as_array()
            .unwrap()
            .is_empty()
    );

    let done = c.call(
        "t3.import",
        json!({"cwd": cwd, "t3_thread_ids": ["A", "B", "D"]}),
    );
    let done = done.as_array().unwrap();
    assert_eq!(
        done.iter()
            .map(|d| (d["resumable"].clone(), d["already_imported"].clone()))
            .collect::<Vec<_>>(),
        [
            (json!(true), json!(false)),
            (json!(false), json!(false)),
            (json!(true), json!(false))
        ]
    );
    let tid = |i: usize| done[i]["thread_id"].as_str().unwrap().to_string();
    let (a, b, d) = (tid(0), tid(1), tid(2));

    // Idempotent: the second import answers with the first and creates nothing.
    let again = c.call(
        "t3.import",
        json!({"cwd": cwd, "t3_thread_ids": ["A", "A"]}),
    );
    for r in again.as_array().unwrap() {
        assert_eq!(
            (
                r["thread_id"].as_str().unwrap(),
                r["already_imported"].clone()
            ),
            (a.as_str(), json!(true))
        );
    }
    let threads = c.call("thread.list", json!({}));
    assert_eq!(threads.as_array().unwrap().len(), 3);
    let thread = |id: &str| {
        threads
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        thread(&a)["imported_from"],
        json!({"source": "t3", "t3_thread_id": "A", "title": "Resumable claude"})
    );
    assert_eq!(thread(&a)["provider_session"], "sess-A");
    assert!(thread(&b)["provider_session"].is_null());
    assert_eq!(
        thread(&d)["provider"],
        json!({"acp": {"command": ["grok", "agent", "stdio"]}})
    );
    assert_eq!(thread(&a)["cwd"], f.root.display().to_string());
    let list = c.call("t3.list", json!({"cwd": cwd}));
    assert_eq!(by_id(&list, "A")["imported_thread"], a.as_str());

    // The transcript is the event log, in T3's order, with T3's timestamps.
    let evs = Client::events(&f.home, &a, 1, |e| e["kind"] == "info");
    let kinds: Vec<_> = evs.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "user_msg",
            "tool_call",
            "tool_result",
            "agent_text",
            "user_msg",
            "tool_call",
            "tool_result",
            "agent_text",
            "info"
        ]
    );
    assert_eq!(evs[0]["ts"], 1_795_602_980_312_i64);
    assert_eq!(evs[0]["payload"]["text"], "what is 2+2?");
    assert_eq!(
        evs[1]["payload"],
        json!({"id": "tool-1", "name": "Bash", "input": {"command": "echo hi"}})
    );
    assert_eq!(
        evs[2]["payload"],
        json!({"id": "tool-1", "content": "hi\n", "is_error": false})
    );
    assert_eq!(evs[5]["payload"]["name"], "Read");
    assert_eq!(evs[6]["payload"]["content"], json!({"ok": true}));
    assert_eq!(evs[7]["payload"]["text"], "six");
    assert!(
        evs[8]["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("will be resumed")
    );
    let last = evs.len() as u64;

    // A resumable Claude session is continued with --resume <T3's id>, in the session's directory.
    c.call("thread.send", json!({"thread": a, "text": "next-a"}));
    let more = Client::events(&f.home, &a, last + 1, idle);
    assert!(
        more.iter()
            .all(|e| e["kind"] != "info" && e["kind"] != "error"),
        "{more:?}"
    );
    let args = std::fs::read_to_string(f.root.join("claude.args")).unwrap();
    assert!(
        args.lines().next().unwrap().contains("--resume sess-A"),
        "{args}"
    );
    let stdin = std::fs::read_to_string(f.root.join("claude.stdin")).unwrap();
    assert!(
        stdin.lines().next().unwrap().contains("next-a") && !stdin.contains("what is 2+2?"),
        "{stdin}"
    );

    // Without a session file the first message carries the history, once, and says so.
    let ev_b = Client::events(&f.home, &b, 1, |e| e["kind"] == "info");
    assert!(
        ev_b[2]["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot be resumed")
    );
    c.call("thread.send", json!({"thread": b, "text": "next-b"}));
    let more = Client::events(&f.home, &b, ev_b.len() as u64 + 1, idle);
    assert!(
        more.iter().any(|e| e["kind"] == "info"
            && e["payload"]["message"]
                .as_str()
                .unwrap()
                .contains("T3 history (2 turns)")),
        "{more:?}"
    );
    let stdin: Vec<String> = std::fs::read_to_string(f.root.join("claude.stdin"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let args: Vec<String> = std::fs::read_to_string(f.root.join("claude.args"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert!(!args[1].contains("--resume"), "{args:?}");
    let first = &stdin[1];
    let pos = |needle: &str| {
        first
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} missing in {first}"))
    };
    assert!(
        pos("User: q-B") < pos("Assistant: a-B")
            && pos("Assistant: a-B") < pos("Reply only to this new message")
    );
    assert!(first.contains("new message:\\n\\nnext-b\""), "{first}");
    c.call("thread.send", json!({"thread": b, "text": "again-b"}));
    Client::events(&f.home, &b, ev_b.len() as u64 + more.len() as u64 + 1, idle);
    let stdin = std::fs::read_to_string(f.root.join("claude.stdin")).unwrap();
    let last_line = stdin.lines().last().unwrap();
    assert!(
        last_line.contains("again-b") && !last_line.contains("q-B"),
        "{last_line}"
    );

    // Grok: session/load with T3's id, no history prepended.
    c.call("thread.send", json!({"thread": d, "text": "next-d"}));
    let ev_d = Client::events(&f.home, &d, 1, idle);
    assert!(ev_d.iter().all(|e| e["kind"] != "error"), "{ev_d:?}");
    assert!(!ev_d.iter().any(|e| {
        e["payload"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("T3 history"))
    }));
    let calls = std::fs::read_to_string(f.root.join("acp.calls")).unwrap();
    assert!(
        calls.starts_with("load ") && calls.contains("\"sessionId\":\"g-1\""),
        "{calls}"
    );

    // The mapping outlives a restart: still one thread per T3 thread.
    drop((c, _d));
    let _d = start(&f.home, &f.env);
    let mut c = Client::connect(&f.home);
    let again = c.call("t3.import", json!({"cwd": cwd, "t3_thread_ids": ["B"]}));
    assert_eq!(again[0]["thread_id"], b.as_str());
    assert_eq!(
        c.call("thread.list", json!({})).as_array().unwrap().len(),
        3
    );
    let _ = std::fs::remove_dir_all(f.root.parent().unwrap());
}

fn by_id(list: &Value, id: &str) -> Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|t| t["t3_thread_id"] == id)
        .unwrap()
        .clone()
}

#[test]
fn no_t3_database_means_nothing_to_import() {
    let base = short_dir("t3none");
    let env = [(
        "RIPPERDOC_T3_DB",
        base.join("missing.sqlite").display().to_string(),
    )];
    let _d = start(&base, &env);
    let mut c = Client::connect(&base);
    assert_eq!(c.call("t3.list", json!({"cwd": base})), json!([]));
    assert!(
        c.try_call("t3.import", json!({"cwd": base, "t3_thread_ids": ["x"]}))
            .unwrap_err()
            .contains("no T3 thread")
    );
    assert!(
        !base.join("missing.sqlite").exists(),
        "must not create the database"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn session_that_vanishes_after_import_still_gets_the_history() {
    let f = fixture("t3gone");
    let _d = start(&f.home, &f.env);
    let mut c = Client::connect(&f.home);
    let cwd = f.root.display().to_string();
    let a = c.call("t3.import", json!({"cwd": cwd, "t3_thread_ids": ["A"]}))[0]["thread_id"]
        .as_str()
        .unwrap()
        .to_string();
    let seen = Client::events(&f.home, &a, 1, |e| e["kind"] == "info").len() as u64;
    std::fs::write(f.root.join("reject-resume"), "").unwrap();
    c.call("thread.send", json!({"thread": a, "text": "next-a"}));
    let more = Client::events(&f.home, &a, seen + 1, idle);
    let msg = |k: &str, needle: &str| {
        more.iter().any(|e| {
            e["kind"] == k
                && e["payload"]["message"]
                    .as_str()
                    .is_some_and(|m| m.contains(needle))
        })
    };
    assert!(msg("error", "could not resume session"), "{more:?}");
    assert!(msg("info", "T3 history (4 turns)"), "{more:?}");
    let stdin = std::fs::read_to_string(f.root.join("claude.stdin")).unwrap();
    assert!(
        stdin.contains("User: what is 2+2?") && stdin.contains("next-a"),
        "{stdin}"
    );
    let _ = std::fs::remove_dir_all(f.root.parent().unwrap());
}

#[test]
fn all_projects_lists_and_imports_every_project_and_the_project_less_threads_once() {
    let mut f = fixture("t3all");
    // A thread without a project (T3's "No project"), which runs in `~/.t3/scratch`.
    let scratch = f.home.join("h/.t3/scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    f.env.push(("HOME", f.home.join("h").display().to_string()));
    let db = &f
        .env
        .iter()
        .find(|(k, _)| *k == "RIPPERDOC_T3_DB")
        .unwrap()
        .1;
    let t3 = Connection::open(db).unwrap();
    t3.execute(
        "INSERT INTO orchestration_v2_projection_threads VALUES ('Z', NULL, 'No project chat', 'claudeAgent', NULL, '2026-11-18T10:00:00.000Z', NULL, NULL, '{}')",
        [],
    )
    .unwrap();
    t3.execute(
        "INSERT INTO orchestration_v2_projection_turn_items VALUES ('Z-1', 'Z', 1, 'user_message', 'completed', ?1)",
        [json!({"id": "z", "text": "hello", "startedAt": "2026-11-18T10:00:00.000Z"}).to_string()],
    )
    .unwrap();
    drop(t3);
    let _d = start(&f.home, &f.env);
    let mut c = Client::connect(&f.home);
    let cwd = f.root.display().to_string();

    // The project of `cwd` alone, unless asked for all.
    assert_eq!(
        ids(&c.call("t3.list", json!({"cwd": cwd}))),
        ["A", "B", "D"]
    );
    let all = json!({"cwd": cwd, "all_projects": true});
    assert_eq!(
        ids(&c.call("t3.list", all.clone())),
        ["A", "B", "D", "X", "Z"]
    );
    let e = c
        .try_call("t3.import", json!({"cwd": cwd, "t3_thread_ids": ["X"]}))
        .unwrap_err();
    assert!(e.contains("no T3 thread"), "{e}");

    let mut pick = |already: bool| {
        let out = c.call(
            "t3.import",
            json!({"cwd": cwd, "all_projects": true, "t3_thread_ids": ["X", "Z"]}),
        );
        let out = out.as_array().unwrap().clone();
        assert!(
            out.iter().all(|o| o["already_imported"] == already),
            "{out:?}"
        );
        out.iter()
            .map(|o| o["thread_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let first = pick(false);
    assert_eq!(
        pick(true),
        first,
        "a second import returns the first threads"
    );
    assert_eq!(
        c.call("thread.list", json!({})).as_array().unwrap().len(),
        2
    );
}
