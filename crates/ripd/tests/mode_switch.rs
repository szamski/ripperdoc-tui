//! A permission mode switched while a turn is in flight counts at once: the running `claude` keeps
//! the mode it started with, but it asks ripd (`--permission-prompt-tool stdio`), so ripd answers
//! with the mode the thread has now. Fake `claude` that asks through `can_use_tool` and logs the
//! `control_response` it gets back.

mod common;
use common::*;
use serde_json::{Value, json};
use std::{
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};

// "go" asks for Bash twice and then a question; "edits" for Bash, Edit, Bash.
const FAKE_CLAUDE: &str = r#"#!/bin/bash
echo '{"type":"system","subtype":"init","session_id":"c1"}'
ask() {
  echo '{"type":"control_request","request_id":"'$1'","request":{"subtype":"can_use_tool","tool_name":"'$2'","tool_use_id":"tu'$1'","input":{"command":"ls","questions":[{"question":"Which?","header":"H","multiSelect":false,"options":[{"label":"A","description":""},{"label":"B","description":""}]}]}}}'
  read -r resp
  echo "$resp" >> "$(dirname "$0")/claude.resp"
}
while read -r l; do
  case "$l" in
    *edits*) ask e1 Bash; ask e2 Edit; ask e3 Bash;;
    *) ask q1 Bash; ask q2 Bash; ask q3 AskUserQuestion;;
  esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"done"}]}}'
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

fn start_daemon(home: &Path) -> Daemon {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let p = bin.join("claude");
    std::fs::write(&p, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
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

fn state(home: &Path, thread: &str) -> String {
    events(home, thread)
        .iter()
        .rfind(|e| e["kind"] == "state_changed")
        .map_or("", |e| e["payload"]["state"].as_str().unwrap())
        .into()
}

/// The ids of the requests the user was asked about, in order.
fn asked(home: &Path, thread: &str) -> Vec<String> {
    events(home, thread)
        .iter()
        .filter(|e| e["kind"] == "approval_request")
        .map(|e| e["payload"]["request_id"].as_str().unwrap().into())
        .collect()
}

/// `request_id: behavior` of what the fake claude got back.
fn answered(home: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(home.join("bin/claude.resp"))
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            let r = &v["response"];
            (
                r["request_id"].as_str().unwrap().into(),
                r["response"]["behavior"].as_str().unwrap().into(),
            )
        })
        .collect()
}

/// Waits until the user is being asked `request_id`.
fn waiting_on(home: &Path, thread: &str, request_id: &str) {
    until(request_id, || {
        (state(home, thread) == "awaiting_approval"
            && asked(home, thread).last().map(String::as_str) == Some(request_id))
        .then_some(())
    });
}

fn allow(home: &Path, thread: &str, request_id: &str) {
    call(
        home,
        "approval.respond",
        json!({"thread": thread, "request_id": request_id, "decision": "allow"}),
    );
}

fn mode(home: &Path, thread: &str, mode: &str) -> Value {
    call(
        home,
        "thread.configure",
        json!({"thread": thread, "permission_mode": mode}),
    )
}

#[test]
fn full_access_mid_turn_allows_the_pending_and_the_next_requests_but_not_a_question() {
    let root = dir("mode-full");
    let home = root.join("home");
    let _d = start_daemon(&home);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "go"}));
    waiting_on(&home, &id, "q1");

    mode(&home, &id, "full-access");
    // q1 (pending) and q2 (asked after the switch) go through; the question is still asked.
    waiting_on(&home, &id, "q3");
    assert_eq!(asked(&home, &id), ["q1", "q3"]);
    assert_eq!(
        answered(&home),
        [("q1".into(), "allow".into()), ("q2".into(), "allow".into())]
    );
    // The info line says it applies to approvals now.
    assert!(events(&home, &id).iter().any(|e| {
        e["kind"] == "info"
            && e["payload"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("approvals follow it now"))
    }));

    call(
        &home,
        "approval.answer",
        json!({"thread": id, "request_id": "q3", "answers": [["A"]]}),
    );
    until("idle", || (state(&home, &id) == "idle").then_some(()));
    assert_eq!(answered(&home).len(), 3);
}

#[test]
fn accept_edits_mid_turn_allows_edit_tools_and_still_asks_for_the_rest() {
    let root = dir("mode-edits");
    let home = root.join("home");
    let _d = start_daemon(&home);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "edits"}));
    waiting_on(&home, &id, "e1");

    // A Bash request stays pending under acceptEdits.
    mode(&home, &id, "acceptEdits");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(state(&home, &id), "awaiting_approval");
    assert!(answered(&home).is_empty());

    allow(&home, &id, "e1");
    // e2 is an Edit: no question; e3 is Bash again.
    waiting_on(&home, &id, "e3");
    assert_eq!(asked(&home, &id), ["e1", "e3"]);
    allow(&home, &id, "e3");
    until("idle", || (state(&home, &id) == "idle").then_some(()));
    assert_eq!(
        answered(&home),
        [
            ("e1".into(), "allow".into()),
            ("e2".into(), "allow".into()),
            ("e3".into(), "allow".into())
        ]
    );
}
