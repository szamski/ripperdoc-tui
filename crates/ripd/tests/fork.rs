//! Stage 18A: `thread.fork`. The new thread has the conversation up to a turn in its own log, and
//! its agent (a fake `claude` that logs what it is sent) gets it as context in front of the first
//! message, once.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;

fn sent(home: &Path) -> Vec<String> {
    std::fs::read_to_string(home.join("bin/claude.msgs"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn thread(home: &Path, id: &str) -> Value {
    call(home, "thread.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap()
        .clone()
}

#[test]
fn a_fork_has_the_history_and_its_agent_is_told_it_once() {
    let root = dir("fork");
    let home = root.join("home");
    let _d = start(&home);
    let proj = root.join("proj");
    let t = create(&home, &proj);
    turn(&home, &t, "first question");
    turn(&home, &t, "second question");
    turn(&home, &t, "third question");

    // Up to the end of turn 2.
    let f = call(&home, "thread.fork", json!({"thread": t, "turn": 2}));
    let fid = f["id"].as_str().unwrap().to_string();
    assert_ne!(fid, t);
    assert_eq!(f["cwd"], json!(proj));
    assert_eq!(f["state"], "idle");
    assert_eq!(f["provider"], thread(&home, &t)["provider"]);
    assert_eq!(f["provider_session"], Value::Null);
    assert!(f["worktree"].is_null());
    let evs = events(&home, &fid);
    assert_eq!(
        texts(&evs, "user_msg"),
        ["first question", "second question"]
    );
    assert_eq!(
        texts(&evs, "agent_text"),
        ["reply to first question", "reply to second question"]
    );
    assert!(
        evs.last().unwrap()["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("forked from thread")
    );
    // The source is as it was.
    assert_eq!(texts(&events(&home, &t), "user_msg").len(), 3);

    // Its agent has never seen any of it: the first message carries the history.
    turn(&home, &fid, "fourth question");
    let msg = sent(&home).pop().unwrap();
    assert!(msg.contains("User: first question"), "{msg}");
    assert!(msg.contains("Assistant: reply to second question"), "{msg}");
    assert!(!msg.contains("third question"), "{msg}");
    assert!(msg.ends_with("fourth question"), "{msg}");
    // ...once: the next one goes through as it is.
    turn(&home, &fid, "fifth question");
    assert_eq!(sent(&home).pop().unwrap(), "fifth question");
    let evs = events(&home, &fid);
    assert!(evs.iter().any(|e| {
        e["kind"] == "info"
            && e["payload"]["message"]
                .as_str()
                .unwrap()
                .contains("added to this message as context")
    }));

    // Everything by default; the title says what it is.
    let all = call(&home, "thread.fork", json!({"thread": t}));
    let evs = events(&home, all["id"].as_str().unwrap());
    assert_eq!(texts(&evs, "user_msg").len(), 3);
    assert_eq!(all["title"], "first question (fork)");

    // Bad turns and threads are refused.
    for turn in [0, 4] {
        assert!(try_call(&home, "thread.fork", json!({"thread": t, "turn": turn})).is_err());
    }
    assert!(try_call(&home, "thread.fork", json!({"thread": "nope"})).is_err());
    let empty = create(&home, &proj);
    assert!(try_call(&home, "thread.fork", json!({"thread": empty})).is_err());
}

#[test]
fn a_fork_can_get_a_worktree_of_its_own() {
    let root = dir("forkwt");
    let home = root.join("home");
    let _d = start(&home);
    let proj = repo(&root, "proj");
    let t = create(&home, &proj);
    turn(&home, &t, "edit:a.txt=1");
    let f = call(&home, "thread.fork", json!({"thread": t, "worktree": true}));
    let id = f["id"].as_str().unwrap();
    let wt = f["worktree"]["path"].as_str().unwrap();
    assert!(Path::new(wt).join("README.md").exists());
    assert_eq!(f["worktree"]["branch"], format!("rip/{}", &id[..8]));
    assert_eq!(f["cwd"], json!(wt));
    assert_eq!(f["project"], json!(proj));
    // The agent of the fork works there, not in the project.
    turn(&home, id, "hello"); // carries the history, so it is no command for the fake
    turn(&home, id, "edit:b.txt=2");
    assert!(Path::new(wt).join("b.txt").exists() && !proj.join("b.txt").exists());
    // Without a repository it is an error, and no thread is left behind.
    let plain = create(&home, &root.join("plain"));
    turn(&home, &plain, "hello");
    let n = call(&home, "thread.list", json!({}))
        .as_array()
        .unwrap()
        .len();
    assert!(
        try_call(
            &home,
            "thread.fork",
            json!({"thread": plain, "worktree": true})
        )
        .is_err()
    );
    assert_eq!(
        call(&home, "thread.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        n
    );
}
