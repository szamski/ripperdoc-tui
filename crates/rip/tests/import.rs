//! `rip import t3` end to end: list, import by number, `--all`, and the label in `rip ls`, against
//! a synthetic T3 database. Needs the `ripd` binary next to `rip` (`cargo test --workspace`).

use rusqlite::Connection;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

fn db(path: &Path, root: &Path) {
    let c = Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE projection_projects (project_id TEXT, title TEXT, workspace_root TEXT, deleted_at TEXT);
         CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT, title TEXT,
           default_provider TEXT, active_provider_thread_id TEXT, updated_at TEXT, archived_at TEXT,
           deleted_at TEXT, payload_json TEXT);
         CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT, driver TEXT,
           provider_session_id TEXT, payload_json TEXT);
         CREATE TABLE orchestration_v2_projection_provider_sessions (provider_session_id TEXT, payload_json TEXT);
         CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT, thread_id TEXT,
           ordinal INTEGER, type TEXT, status TEXT, payload_json TEXT);",
    )
    .unwrap();
    c.execute(
        "INSERT INTO projection_projects VALUES ('p', 'P', ?1, NULL)",
        [root.display().to_string()],
    )
    .unwrap();
    for (id, title, updated) in [
        ("t1", "First thread", "2026-11-02T10:00:00.000Z"),
        ("t2", "Second thread", "2026-11-03T10:00:00.000Z"),
    ] {
        c.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, 'p', ?2, 'codex', NULL, ?3, NULL, NULL, '{}')",
            [id, title, updated],
        )
        .unwrap();
        c.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES (?1, ?2, 1, 'user_message', 'completed', ?3)",
            [
                format!("{id}-1"),
                id.to_string(),
                r#"{"text":"hello","startedAt":"2026-11-02T10:00:00.000Z"}"#.to_string(),
            ],
        )
        .unwrap();
    }
}

#[test]
fn import_t3_from_the_cli() {
    let base: PathBuf = std::env::temp_dir().join(format!("rip-imp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (home, proj) = (base.join("h"), base.join("proj"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    db(&base.join("t3.sqlite"), &proj);
    let rip = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_rip"))
            .args(args)
            .current_dir(&proj)
            .env("RIPPERDOC_HOME", &home)
            .env("RIPPERDOC_T3_DB", base.join("t3.sqlite"))
            .env_remove("RIPPERDOC_REMOTE")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap() + &String::from_utf8_lossy(&o.stderr)
    };

    let list = rip(&["import", "t3"]);
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 2, "{list}");
    assert!(
        lines[0].contains("Second thread") && lines[0].contains("history-only"),
        "{list}"
    );
    assert!(
        lines[1].contains("First thread") && lines[1].contains(" t1"),
        "{list}"
    );

    // By number, then by id prefix; the second time it is the same thread.
    let first = rip(&["import", "t3", "2"]);
    assert!(
        first.contains("imported, history-only") && first.contains("First thread"),
        "{first}"
    );
    assert!(rip(&["import", "t3", "t1"]).contains("already imported"));
    assert!(rip(&["import", "t3", "--list"]).contains("imported:"));
    assert!(rip(&["import", "t3", "--all"]).contains("Second thread"));
    assert!(rip(&["import", "t3", "--all"]).contains("nothing to import"));

    let ls = rip(&["ls"]);
    assert_eq!(ls.lines().count(), 2, "{ls}");
    assert!(
        ls.contains("t3:\"First thread\"") && ls.contains("t3:\"Second thread\""),
        "{ls}"
    );

    // `rip ls --json` (read by contrib/rex/ripperdoc.lua): the T3 title as title, newest first
    // (both fixture threads share a message time, so only the order of updated_at is checked).
    let rows: serde_json::Value = serde_json::from_str(&rip(&["ls", "--json"])).unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    let mut titles: Vec<_> = rows.iter().map(|r| r["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(titles, ["First thread", "Second thread"]);
    assert!(rows[0]["updated_at"].as_i64() >= rows[1]["updated_at"].as_i64());
    for r in rows {
        assert_eq!(r["cwd"], proj.canonicalize().unwrap().to_str().unwrap());
        assert_eq!(r["agent"], "claude");
        assert!(r["state"].is_string() && r["id"].as_str().unwrap().len() > 8);
    }

    let pid = std::fs::read_to_string(home.join("ripd.lock")).unwrap();
    let _ = Command::new("kill").arg(pid.trim()).status();
    std::thread::sleep(Duration::from_millis(300));
    let _ = std::fs::remove_dir_all(&base);
}
