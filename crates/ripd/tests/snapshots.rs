//! Stage 18A: snapshots of a thread's working tree around each turn, in a hidden git repository
//! under ripd's home, and the undo built on them. A fake agent edits files of a real git project;
//! the project's own `.git` must come out of all of it byte for byte as it went in.

mod common;
use common::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

/// Every file under `dir` with its bytes: the whole state of a `.git`.
fn tree_bytes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.insert(
                    p.strip_prefix(base).unwrap().display().to_string(),
                    std::fs::read(&p).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn list(home: &Path, t: &str) -> Vec<Value> {
    call(home, "snapshots.list", json!({"thread": t}))
        .as_array()
        .unwrap()
        .clone()
}

/// The turn's end state is taken in the background after the turn.
fn ended(home: &Path, t: &str, turn: u64) -> Value {
    until("the snapshot after the turn", || {
        list(home, t)
            .into_iter()
            .find(|e| e["turn"] == turn && e["after"].is_string())
    })
}

fn paths(v: &Value) -> Vec<(String, String)> {
    v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["status"].as_str().unwrap().into(),
                f["path"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn s(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

#[test]
fn turns_are_snapshotted_diffed_and_restored_without_touching_the_projects_git() {
    let root = dir("snap");
    let home = root.join("home");
    let _d = start(&home);
    let proj = repo(&root, "proj");
    let t = create(&home, &proj);
    let git_before = tree_bytes(&proj.join(".git"));

    turn(&home, &t, "edit:a.txt=one");
    turn(&home, &t, "edit:b.txt=bee");
    turn(&home, &t, "rm:a.txt");
    turn(&home, &t, "edit:ignored.log=noise");
    turn(&home, &t, "big:big.bin");
    turn(&home, &t, "big:we ird[1] *.bin");
    for n in 1..=6 {
        ended(&home, &t, n);
    }

    let entries = list(&home, &t);
    assert_eq!(entries.len(), 6);
    for (i, e) in entries.iter().enumerate() {
        assert_eq!(
            (e["kind"].as_str(), e["turn"].as_u64()),
            (Some("turn"), Some(i as u64 + 1))
        );
        assert_eq!(e["before"].as_str().unwrap().len(), 40);
    }
    // Each turn ends where the next one starts (nothing changed outside the agent).
    for w in entries.windows(2) {
        assert_eq!(w[0]["after"], w[1]["before"]);
    }

    let d = |n: u64| call(&home, "snapshots.diff", json!({"thread": t, "turn": n}));
    let d1 = d(1);
    assert_eq!(paths(&d1), [s("A", "a.txt")]);
    assert!(d1["diff"].as_str().unwrap().contains("+one"), "{d1}");
    assert_eq!(d1["truncated"], false);
    assert_eq!(paths(&d(2)), [s("A", "b.txt")]);
    let d3 = d(3);
    assert_eq!(paths(&d3), [s("D", "a.txt")]);
    assert!(d3["diff"].as_str().unwrap().contains("-one"));
    // .gitignore decides: an ignored file, and an untracked one over 2 MB, are not in a snapshot.
    assert!(paths(&d(4)).is_empty());
    assert!(paths(&d(5)).is_empty());
    assert!(paths(&d(6)).is_empty());
    assert!(try_call(&home, "snapshots.diff", json!({"thread": t, "turn": 9})).is_err());

    // Back to before turn 2: a.txt is back, b.txt is gone, the ignored and the big file stay.
    assert!(proj.join("b.txt").exists() && !proj.join("a.txt").exists());
    let r = call(&home, "snapshots.restore", json!({"thread": t, "turn": 2}));
    assert_eq!(r["restored"], true, "{r}");
    assert_eq!(r["conflicts"], json!([]));
    assert_eq!(paths(&r), [s("A", "a.txt"), s("D", "b.txt")]);
    assert_eq!(read(&proj.join("a.txt")).as_deref(), Some("one\n"));
    assert!(!proj.join("b.txt").exists());
    assert!(proj.join("ignored.log").exists() && proj.join("big.bin").exists());
    // The restore is on the list and in the thread's log.
    let entries = list(&home, &t);
    assert_eq!(entries.len(), 7);
    assert_eq!(entries[6]["kind"], "restore");
    assert_eq!(entries[6]["before"], r["safety"]);
    assert!(events(&home, &t).iter().any(|e| {
        e["kind"] == "info"
            && e["payload"]["message"]
                .as_str()
                .unwrap()
                .contains("before turn 2")
    }));

    // The restore is undone with the safety snapshot it took.
    let u = call(
        &home,
        "snapshots.restore",
        json!({"thread": t, "tree": r["safety"]}),
    );
    assert_eq!(u["restored"], true, "{u}");
    assert_eq!(read(&proj.join("b.txt")).as_deref(), Some("bee\n"));
    assert!(!proj.join("a.txt").exists());
    // A tree that is not one of this thread's is refused.
    assert!(
        try_call(
            &home,
            "snapshots.restore",
            json!({"thread": t, "tree": "0".repeat(40)})
        )
        .is_err()
    );
    assert!(try_call(&home, "snapshots.restore", json!({"thread": t})).is_err());

    // The project's .git is as it was, byte for byte (the first check before any git command of ours).
    assert_eq!(tree_bytes(&proj.join(".git")), git_before);
    assert_eq!(git(&proj, &["stash", "list"]), "");
    assert_eq!(git(&proj, &["branch", "--list"]), "* main");
    // The snapshots live under ripd's home, in a repository of their own.
    let shadow: Vec<_> = std::fs::read_dir(home.join("snapshots")).unwrap().collect();
    assert_eq!(shadow.len(), 1);
}

#[test]
fn files_changed_outside_the_agent_are_reported_not_overwritten() {
    let root = dir("outside");
    let home = root.join("home");
    let _d = start(&home);
    let proj = repo(&root, "proj");
    let t = create(&home, &proj);
    turn(&home, &t, "edit:a.txt=one");
    turn(&home, &t, "edit:b.txt=bee");
    ended(&home, &t, 2);

    // The user edits b.txt (which the restore would delete) and a file the agent never touched.
    std::fs::write(proj.join("b.txt"), "mine\n").unwrap();
    std::fs::write(proj.join("README.md"), "my readme\n").unwrap();
    let r = call(&home, "snapshots.restore", json!({"thread": t, "turn": 2}));
    assert_eq!(r["restored"], false, "{r}");
    assert_eq!(r["conflicts"], json!(["b.txt"]));
    assert_eq!(read(&proj.join("b.txt")).as_deref(), Some("mine\n"));
    assert_eq!(
        list(&home, &t).len(),
        2,
        "a refused restore is not recorded"
    );

    // Before turn 1 would also take a.txt away (nobody but the agent touched it, so no conflict);
    // README.md is the user's and never part of an undo of the agent's work.
    let r = call(&home, "snapshots.restore", json!({"thread": t, "turn": 1}));
    assert_eq!(r["restored"], false);
    assert_eq!(r["conflicts"], json!(["b.txt"]));

    // Forced, it goes through; and the user's README edit (not in the way) survives.
    let r = call(
        &home,
        "snapshots.restore",
        json!({"thread": t, "turn": 2, "force": true}),
    );
    assert_eq!(r["restored"], true, "{r}");
    assert!(!proj.join("b.txt").exists());
    assert_eq!(
        read(&proj.join("README.md")).as_deref(),
        Some("my readme\n")
    );
    // ...and the safety snapshot has the user's b.txt, so even that is undoable.
    let u = call(
        &home,
        "snapshots.restore",
        json!({"thread": t, "tree": r["safety"], "force": true}),
    );
    assert_eq!(u["restored"], true);
    assert_eq!(read(&proj.join("b.txt")).as_deref(), Some("mine\n"));
}

#[test]
fn snapshots_can_be_switched_off_and_a_non_git_directory_works() {
    let root = dir("off");
    let home = root.join("home");
    let _d = start(&home);
    // No git repository at all in the project.
    let plain = root.join("plain");
    let t = create(&home, &plain);
    turn(&home, &t, "edit:x.txt=1");
    ended(&home, &t, 1);
    assert_eq!(list(&home, &t).len(), 1);
    assert_eq!(
        paths(&call(
            &home,
            "snapshots.diff",
            json!({"thread": t, "turn": 1})
        )),
        [s("A", "x.txt")]
    );

    assert_eq!(call(&home, "config.get", json!({}))["snapshots"], "on");
    call(
        &home,
        "config.set",
        json!({"key": "snapshots", "value": "off"}),
    );
    turn(&home, &t, "edit:y.txt=2");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(list(&home, &t).len(), 1, "no new snapshot while off");
    assert!(try_call(&home, "snapshots.restore", json!({"thread": t, "turn": 2})).is_err());
    call(
        &home,
        "config.set",
        json!({"key": "snapshots", "value": "on"}),
    );
    turn(&home, &t, "edit:z.txt=3");
    // Turn 3 is the third user message; turn 2 has no snapshot.
    let e = ended(&home, &t, 3);
    assert_eq!(e["kind"], "turn");
    assert_eq!(list(&home, &t).len(), 2);
    // Snapshots work as a whole: restoring before turn 3 removes z.txt and keeps y.txt.
    let r = call(&home, "snapshots.restore", json!({"thread": t, "turn": 3}));
    assert_eq!(r["restored"], true, "{r}");
    assert!(!plain.join("z.txt").exists() && plain.join("y.txt").exists());
}

#[test]
fn a_home_inside_the_project_is_never_snapshotted() {
    // The directory a thread works in contains ripd's own home (the database, the hidden repository).
    let root = dir("inside");
    let home = root.join("home");
    let _d = start(&home);
    let t = create(&home, &root);
    turn(&home, &t, "edit:a.txt=1");
    ended(&home, &t, 1);
    let r = call(&home, "snapshots.diff", json!({"thread": t, "turn": 1}));
    let files: Vec<_> = paths(&r).into_iter().map(|(_, p)| p).collect();
    assert!(files.iter().all(|p| !p.starts_with("home")), "{files:?}");
    assert!(files.contains(&"a.txt".to_string()), "{files:?}");
}

#[test]
fn turn_zero_is_everything_since_the_first_snapshot() {
    let root = dir("cumul");
    let home = root.join("home");
    let _d = start(&home);
    let proj = repo(&root, "proj");
    let t = create(&home, &proj);
    assert!(
        try_call(&home, "snapshots.diff", json!({"thread": t, "turn": 0}))
            .unwrap_err()
            .contains("no snapshots")
    );
    turn(&home, &t, "edit:a.txt=one");
    turn(&home, &t, "edit:a.txt=two");
    turn(&home, &t, "edit:b.txt=bee");
    for n in 1..=3 {
        ended(&home, &t, n);
    }
    // a.txt changed in two turns but is one file, with its final content, and b.txt is in too.
    let all = call(&home, "snapshots.diff", json!({"thread": t, "turn": 0}));
    assert_eq!(all["turn"], 0);
    assert_eq!(paths(&all), [s("A", "a.txt"), s("A", "b.txt")]);
    let diff = all["diff"].as_str().unwrap();
    assert!(diff.contains("+two") && !diff.contains("+one"), "{diff}");
    // The turn after the first sees only its own change.
    let t2 = call(&home, "snapshots.diff", json!({"thread": t, "turn": 2}));
    assert_eq!(paths(&t2), [s("M", "a.txt")]);
}
