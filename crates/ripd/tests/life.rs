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

#[test]
fn an_agent_cannot_make_a_thread_more_permissive_than_itself() {
    let root = dir("esc");
    let home = root.join("home");
    let _d = start(&home);
    let proj = root.join("proj");
    let plain = create(&home, &proj);
    let mode = |m: &str| json!({"claude": {"permission_mode": m}});
    let e = make(
        &home,
        &proj,
        json!({"parent": plain, "provider": mode("bypassPermissions")}),
    )
    .unwrap_err();
    assert!(e.contains("more permissive"), "{e}");
    // The same mode, or a narrower one, is fine; none means the creator's own.
    assert!(make(&home, &proj, json!({"parent": plain})).is_ok());
    assert!(
        make(
            &home,
            &proj,
            json!({"parent": plain, "provider": mode("plan")})
        )
        .is_ok()
    );
    // A creator with full access may hand it on.
    let full = make(&home, &proj, json!({"provider": mode("full-access")})).unwrap();
    let full = full["id"].as_str().unwrap();
    let c = make(
        &home,
        &proj,
        json!({"parent": full, "provider": mode("bypassPermissions")}),
    )
    .unwrap();
    assert_eq!(
        c["provider"]["claude"]["permission_mode"],
        "bypassPermissions"
    );
}

#[test]
fn a_thread_cannot_message_one_that_runs_with_more_freedom_than_itself() {
    let root = dir("sendesc");
    let home = root.join("home");
    let _d = start(&home);
    let proj = root.join("proj");
    let plain = create(&home, &proj);
    let mode = |m: &str| json!({"claude": {"permission_mode": m}});
    let full = make(&home, &proj, json!({"provider": mode("full-access")})).unwrap();
    let full = full["id"].as_str().unwrap().to_string();
    let send = |from: &str, to: &str| {
        try_call(
            &home,
            "thread.send",
            json!({"thread": to, "text": "do it", "from": from}),
        )
    };
    let e = send(&plain, &full).unwrap_err();
    assert!(e.contains("more permissive"), "{e}");
    assert!(
        events(&home, &full).iter().all(|e| e["kind"] != "user_msg"),
        "a refused message is not delivered"
    );
    // Down is fine, and so is a narrower child answering its own creator (but no other thread).
    assert!(send(&full, &plain).is_ok());
    let child = make(
        &home,
        &proj,
        json!({"parent": full, "provider": mode("plan")}),
    )
    .unwrap();
    let child = child["id"].as_str().unwrap().to_string();
    assert!(send(&child, &full).is_ok());
    assert!(send(&child, &plain).is_err());
    let other_full = make(&home, &proj, json!({"provider": mode("full-access")})).unwrap();
    assert!(send(&child, other_full["id"].as_str().unwrap()).is_err());
}

#[test]
fn a_thread_an_agent_makes_keeps_the_rule_key_of_its_creator_whatever_cwd_it_picks() {
    let root = dir("rulekey");
    let home = root.join("home");
    let _d = start(&home);
    let (mine, other) = (root.join("mine"), root.join("other"));
    std::fs::create_dir_all(&other).unwrap();
    let parent = create(&home, &mine);
    let child = make(&home, &other, json!({"parent": parent})).unwrap();
    assert_eq!(child["project"], json!(mine));
    assert_eq!(child["cwd"], json!(other));
    // A person's thread is keyed by the directory it starts in.
    let own = make(&home, &other, json!({})).unwrap();
    assert_eq!(own["project"], json!(other));
}

#[test]
fn delete_loses_nothing_that_is_not_in_git_and_nothing_another_thread_stands_on() {
    let root = dir("wtsafe");
    let home = root.join("home");
    let _d = start(&home);
    let proj = repo(&root, "proj");
    let new_wt = |home: &Path| {
        let t = make(home, &proj, json!({"worktree": {}})).unwrap();
        (
            t["id"].as_str().unwrap().to_string(),
            std::path::PathBuf::from(t["worktree"]["path"].as_str().unwrap()),
        )
    };
    let shadows = || std::fs::read_dir(home.join("snapshots")).map_or(0, |d| d.count());

    // A git-ignored file (a .env copy, a local database) is as precious as an untracked one.
    let (t, wt) = new_wt(&home);
    turn(&home, &t, "hi");
    std::fs::write(wt.join("ignored.log"), "local only\n").unwrap();
    let e = try_call(&home, "thread.delete", json!({"thread": t})).unwrap_err();
    assert!(e.contains("1 ignored files (ignored.log)"), "{e}");
    assert!(wt.join("ignored.log").exists() && thread(&home, &t).is_object());
    std::fs::remove_file(wt.join("ignored.log")).unwrap();

    // Ignored files only: the refusal names the top-level entries, `force` takes them along.
    // Untracked (not ignored) files are refused even with `force`.
    let (u, uwt) = new_wt(&home);
    std::fs::write(uwt.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
    git(&uwt, &["add", ".gitignore"]);
    git(&uwt, &["commit", "-q", "-m", "ignore"]);
    for d in ["target/debug", "node_modules/x"] {
        std::fs::create_dir_all(uwt.join(d)).unwrap();
        std::fs::write(uwt.join(d).join("f"), "x").unwrap();
    }
    let e = try_call(&home, "thread.delete", json!({"thread": u})).unwrap_err();
    assert!(
        e.contains("2 ignored files (node_modules/, target/)"),
        "{e}"
    );
    std::fs::write(uwt.join("notes.txt"), "n").unwrap();
    let e = try_call(&home, "thread.delete", json!({"thread": u, "force": true})).unwrap_err();
    assert!(e.contains("untracked"), "{e}");
    assert!(uwt.join("target").exists());
    std::fs::remove_file(uwt.join("notes.txt")).unwrap();
    let d = call(&home, "thread.delete", json!({"thread": u, "force": true}));
    assert_eq!(d["worktree"], "removed");
    assert!(!uwt.exists());

    // A fork that works in the same directory: refused for the source, fine for the fork.
    let f = call(&home, "thread.fork", json!({"thread": t}));
    let fork = f["id"].as_str().unwrap().to_string();
    assert_eq!(f["cwd"], json!(wt));
    let e = try_call(&home, "thread.delete", json!({"thread": t})).unwrap_err();
    assert!(e.contains(&fork[..8]), "{e}");
    assert!(wt.is_dir());
    let d = call(&home, "thread.delete", json!({"thread": fork}));
    assert_eq!(d["worktree"], "none");
    assert_eq!(shadows(), 1);

    // Commits made with HEAD detached would be on no branch after the worktree is gone.
    git(&wt, &["checkout", "-q", "--detach"]);
    std::fs::write(wt.join("work.txt"), "w\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "detached work"]);
    let e = try_call(&home, "thread.delete", json!({"thread": t})).unwrap_err();
    assert!(e.contains("no branch"), "{e}");
    assert!(wt.join("work.txt").exists());
    git(&wt, &["branch", "saved"]);
    let d = call(&home, "thread.delete", json!({"thread": t}));
    assert_eq!(d["worktree"], "removed");
    assert!(!wt.exists());
    assert!(git(&proj, &["branch", "--list", "saved"]).contains("saved"));
    // The worktree is gone, and so is the snapshot repository that was only ever its own.
    assert_eq!(shadows(), 0);
}

#[test]
fn an_interrupt_ends_a_claude_that_closed_its_output_but_keeps_running() {
    let root = dir("eof");
    let home = root.join("home");
    let _d = start(&home);
    // Replaces the fake before the agent is started: init, then stdout closed, process alive.
    let fake = home.join("bin").join("claude");
    std::fs::write(
        &fake,
        "#!/bin/bash\necho '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"c1\"}'\nexec 1>&-\nsleep 60\n",
    )
    .unwrap();
    let t = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": t, "text": "hi"}));
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(thread(&home, &t)["state"], "running");
    call(&home, "thread.interrupt", json!({"thread": t}));
    until("the thread to fail", || {
        (thread(&home, &t)["state"] == "failed").then_some(())
    });
}
