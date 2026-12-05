//! Stage 19D: archive, unarchive and delete over the RPC (a real ripd with a fake `claude`), the
//! worktree cleanup rules of delete, and the guards on threads that agents create and message.
//! Auto-archive has its own test with a fake clock, inside ripd (`hub/life.rs`).

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;

fn thread(home: &Path, id: &str) -> Value {
    call(home, "thread.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

fn make(home: &Path, cwd: &Path, extra: Value) -> Result<Value, String> {
    let mut p = json!({"provider": claude(), "cwd": cwd});
    p.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    try_call(home, "thread.create", p)
}

#[test]
fn archive_hides_nothing_but_the_flag_and_a_message_brings_the_thread_back() {
    let root = dir("arch");
    let home = root.join("home");
    let _d = start(&home);
    let t = create(&home, &root.join("proj"));
    turn(&home, &t, "hello");

    let a = call(&home, "thread.archive", json!({"thread": t}));
    assert!(a["archived_at"].as_i64().unwrap() > 0);
    assert_eq!(thread(&home, &t)["archived_at"], a["archived_at"]);
    // Archiving again changes nothing, and the history is all there.
    call(&home, "thread.archive", json!({"thread": t}));
    assert_eq!(texts(&events(&home, &t), "user_msg"), ["hello"]);

    let u = call(&home, "thread.unarchive", json!({"thread": t}));
    assert!(u["archived_at"].is_null());

    call(&home, "thread.archive", json!({"thread": t}));
    turn(&home, &t, "again");
    assert!(
        thread(&home, &t)["archived_at"].is_null(),
        "a turn on an archived thread restores it"
    );
    assert!(try_call(&home, "thread.archive", json!({"thread": "nope"})).is_err());
}

#[test]
fn delete_removes_the_thread_with_its_history_and_its_search_hits() {
    let root = dir("del");
    let home = root.join("home");
    let _d = start(&home);
    let proj = root.join("proj");
    let (keep, gone) = (create(&home, &proj), create(&home, &proj));
    turn(&home, &keep, "findable words");
    turn(&home, &gone, "findable words");
    // One hit per thread.
    let hits = |h: &Path| {
        call(h, "search", json!({"query": "findable"}))
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["thread_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    until("both threads are indexed", || {
        (hits(&home).len() == 2).then_some(())
    });

    let d = call(&home, "thread.delete", json!({"thread": gone}));
    assert_eq!(d["worktree"], "none");
    assert_eq!(d["branch"], "none");
    assert!(thread(&home, &gone).is_null());
    assert!(thread(&home, &keep).is_object());
    for m in ["thread.send", "thread.archive", "thread.result"] {
        let e = try_call(&home, m, json!({"thread": gone, "text": "x"})).unwrap_err();
        assert!(e.contains("no such thread"), "{m}: {e}");
    }
    assert_eq!(
        hits(&home),
        std::slice::from_ref(&keep),
        "it is gone from search"
    );
    assert_eq!(texts(&events(&home, &keep), "user_msg"), ["findable words"]);
    assert!(try_call(&home, "thread.delete", json!({"thread": gone})).is_err());
}

#[test]
fn delete_cleans_up_the_worktree_ripd_made_and_never_one_with_uncommitted_work() {
    let root = dir("wt");
    let home = root.join("home");
    let _d = start(&home);
    let proj = repo(&root, "proj");
    let new_wt = |home: &Path| {
        let t = make(home, &proj, json!({"worktree": {}})).unwrap();
        (
            t["id"].as_str().unwrap().to_string(),
            std::path::PathBuf::from(t["worktree"]["path"].as_str().unwrap()),
            t["worktree"]["branch"].as_str().unwrap().to_string(),
        )
    };
    let branches = |b: &str| git(&proj, &["branch", "--list", b]);

    // Clean: the worktree and its (merged, empty) branch go.
    let (t, wt, branch) = new_wt(&home);
    assert!(wt.is_dir());
    let d = call(&home, "thread.delete", json!({"thread": t}));
    assert_eq!(
        (d["worktree"].as_str(), d["branch"].as_str()),
        (Some("removed"), Some("deleted"))
    );
    assert!(!wt.exists() && branches(&branch).is_empty());

    // Uncommitted (also untracked) work: refused, and nothing at all is removed.
    let (t, wt, branch) = new_wt(&home);
    turn(&home, &t, "hi");
    std::fs::write(wt.join("scratch.txt"), "precious\n").unwrap();
    let e = try_call(&home, "thread.delete", json!({"thread": t})).unwrap_err();
    assert!(e.contains("uncommitted"), "{e}");
    assert!(wt.join("scratch.txt").exists() && thread(&home, &t).is_object());
    assert_eq!(texts(&events(&home, &t), "user_msg"), ["hi"]);

    // Committed: the worktree goes, the branch with the commit stays.
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    let d = call(&home, "thread.delete", json!({"thread": t}));
    assert_eq!(
        (d["worktree"].as_str(), d["branch"].as_str()),
        (Some("removed"), Some("kept"))
    );
    assert!(!wt.exists());
    assert!(branches(&branch).contains(&branch));

    // A worktree the user made is no concern of ripd's.
    let mine = root.join("mine");
    git(
        &proj,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            mine.to_str().unwrap(),
        ],
    );
    let t = create(&home, &mine);
    std::fs::write(mine.join("wip.txt"), "x").unwrap();
    let d = call(&home, "thread.delete", json!({"thread": t}));
    assert_eq!(d["worktree"], "none");
    assert!(mine.join("wip.txt").exists());
}

#[test]
fn agent_made_threads_nest_three_deep_and_a_thread_cannot_message_itself() {
    let root = dir("guard");
    let home = root.join("home");
    let _d = start(&home);
    let proj = root.join("proj");
    let a = create(&home, &proj);
    let id = |t: Value| t["id"].as_str().unwrap().to_string();

    let c1 = make(&home, &proj, json!({"parent": a})).unwrap();
    assert_eq!(c1["created_by"], json!(a));
    let c1 = id(c1);
    let c2 = id(make(&home, &proj, json!({"parent": c1})).unwrap());
    let c3 = id(make(&home, &proj, json!({"parent": c2})).unwrap());
    let e = make(&home, &proj, json!({"parent": c3})).unwrap_err();
    assert!(e.contains("at most 3 deep"), "{e}");
    let e = make(&home, &proj, json!({"parent": "ghost"})).unwrap_err();
    assert!(e.contains("no such parent"), "{e}");
    // A person's thread starts the count again.
    assert!(make(&home, &proj, json!({})).is_ok());

    let e = try_call(
        &home,
        "thread.send",
        json!({"thread": a, "text": "x", "from": a}),
    )
    .unwrap_err();
    assert!(e.contains("cannot message itself"), "{e}");
    assert!(
        try_call(
            &home,
            "thread.send",
            json!({"thread": a, "text": "x", "from": "ghost"})
        )
        .is_err()
    );
    assert!(
        events(&home, &a).iter().all(|e| e["kind"] != "user_msg"),
        "a refused message is not delivered"
    );

    // From another thread it arrives, headed with who wrote it.
    call(
        &home,
        "thread.send",
        json!({"thread": a, "text": "ping", "from": c1}),
    );
    let msg = until("the message", || {
        texts(&events(&home, &a), "user_msg").into_iter().next()
    });
    assert!(
        msg.starts_with(&format!("[message from thread {c1}")),
        "{msg}"
    );
    assert!(msg.ends_with("ping"), "{msg}");
}

#[test]
fn an_agent_made_thread_reports_to_its_creator_and_can_be_read() {
    let root = dir("report");
    let home = root.join("home");
    let _d = start(&home);
    let proj = root.join("proj");
    let creator = create(&home, &proj);
    let child = make(
        &home,
        &proj,
        json!({"parent": creator, "prompt": "do the thing"}),
    )
    .unwrap();
    let child = child["id"].as_str().unwrap().to_string();

    let note = until("the report", || {
        texts(&events(&home, &creator), "user_msg")
            .into_iter()
            .find(|t| t.starts_with("[ripd] thread"))
    });
    assert!(note.contains(&child) && note.contains("finished"), "{note}");
    assert!(note.ends_with("reply to do the thing"), "{note}");

    let r = call(&home, "thread.result", json!({"thread": child}));
    assert_eq!(r["result"], "reply to do the thing");
    assert_eq!(r["state"], "idle");
    assert_eq!(r["created_by"], json!(creator));
    assert_eq!(r["archived"], false);
}
