//! Stage 18A: full-text search over thread messages, on a real ripd with a fake agent. The index
//! (`search.db`) is a cache: it is kept up to date as events arrive and rebuilt from the event log
//! when it is damaged or gone.

mod common;
use common::*;
use serde_json::{Value, json};

fn search(home: &std::path::Path, query: &str, cwd: Option<&std::path::Path>) -> Vec<Value> {
    let hits = call(home, "search", json!({"query": query, "cwd": cwd}));
    hits.as_array().unwrap().clone()
}

fn ids(hits: &[Value]) -> Vec<&str> {
    hits.iter()
        .map(|h| h["thread_id"].as_str().unwrap())
        .collect()
}

#[test]
fn search_finds_ranks_and_filters() {
    let root = dir("search");
    let home = root.join("home");
    let _d = start(&home);
    let (pa, pb) = (root.join("proj-a"), root.join("proj-b"));
    let a = create(&home, &pa);
    let b = create(&home, &pb);
    // `a` says the word three times in a short message, `b` once in a long one.
    turn(&home, &a, "zebra zebra zebra");
    turn(
        &home,
        &b,
        "a long message about many other animals and plants and one zebra somewhere in the middle of it all",
    );
    turn(&home, &b, "completely unrelated migration notes");

    let hits = search(&home, "zebra", None);
    assert_eq!(ids(&hits), [a.as_str(), b.as_str()], "{hits:#?}");
    assert!(hits[0]["score"].as_f64() > hits[1]["score"].as_f64());
    assert!(hits[0]["snippet"].as_str().unwrap().contains("«zebra»"));
    assert_eq!(hits[0]["cwd"], json!(pa));
    assert_eq!(hits[0]["role"], "user");
    assert!(hits[0]["ts"].as_i64().unwrap() > 0);
    assert!(hits[0]["title"].is_string());

    // The agent's text counts, its tool noise does not (the fake has none), and a hit tells which.
    let hits = search(&home, "migration", None);
    assert_eq!(ids(&hits), [b.as_str()]);
    assert_eq!(hits.len(), 1, "one hit per thread");

    // Directory filter: the directory itself, or something below it; a sibling does not match.
    assert_eq!(ids(&search(&home, "zebra", Some(&pa))), [a.as_str()]);
    assert_eq!(
        ids(&search(&home, "zebra", Some(&root))),
        [a.as_str(), b.as_str()]
    );
    assert!(search(&home, "zebra", Some(&root.join("proj"))).is_empty());

    // Every word has to match, case and accents are ignored, the last word is a prefix.
    assert_eq!(ids(&search(&home, "ZEBRA animals", None)), [b.as_str()]);
    assert!(search(&home, "zebra giraffe", None).is_empty());
    assert_eq!(ids(&search(&home, "migrat", None)), [b.as_str()]);
    // Whatever the user types is a valid query.
    for q in [
        "",
        "  ",
        "--",
        "a OR",
        "(",
        "\"",
        "x:y",
        "NEAR(a b)",
        "*",
        "zebra\"",
    ] {
        let _ = search(&home, q, None);
    }
    // limit
    let one = call(&home, "search", json!({"query": "reply", "limit": 1}));
    assert_eq!(one.as_array().unwrap().len(), 1);
}

#[test]
fn the_index_follows_new_messages_and_is_rebuilt_from_the_event_log() {
    let root = dir("rebuild");
    let home = root.join("home");
    let work = root.join("work");
    let t;
    {
        let _d = start(&home);
        t = create(&home, &work);
        turn(&home, &t, "alpha before the crash");
        assert_eq!(ids(&search(&home, "alpha", None)), [t.as_str()]);
    }
    // Garbage in place of the index: ripd starts anyway and builds it again.
    let _ = std::fs::remove_file(home.join("search.db-wal"));
    let _ = std::fs::remove_file(home.join("search.db-shm"));
    std::fs::write(home.join("search.db"), "this is not a database at all").unwrap();
    {
        let _d = start(&home);
        assert_eq!(ids(&search(&home, "alpha", None)), [t.as_str()]);
        turn(&home, &t, "beta after the first rebuild");
        assert_eq!(ids(&search(&home, "beta", None)), [t.as_str()]);
    }
    // A file that is a database but a broken one.
    rusqlite::Connection::open(home.join("search.db"))
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    let mut bytes = std::fs::read(home.join("search.db")).unwrap();
    assert!(bytes.len() > 4096 * 2, "{}", bytes.len());
    bytes[4096..].fill(0xA5);
    let _ = std::fs::remove_file(home.join("search.db-wal"));
    let _ = std::fs::remove_file(home.join("search.db-shm"));
    std::fs::write(home.join("search.db"), bytes).unwrap();
    {
        let _d = start(&home);
        assert_eq!(ids(&search(&home, "alpha", None)), [t.as_str()]);
        assert_eq!(ids(&search(&home, "beta", None)), [t.as_str()]);
    }
    // Gone altogether, and messages that arrived while it was gone are found too.
    std::fs::remove_file(home.join("search.db")).unwrap();
    let _ = std::fs::remove_file(home.join("search.db-wal"));
    let _ = std::fs::remove_file(home.join("search.db-shm"));
    let _d = start(&home);
    assert_eq!(ids(&search(&home, "alpha", None)), [t.as_str()]);
    turn(&home, &t, "gamma live");
    assert_eq!(ids(&search(&home, "gamma", None)), [t.as_str()]);
    // The event log was never touched by any of it: all four messages are still there.
    let evs = events(&home, &t);
    assert_eq!(
        texts(&evs, "user_msg"),
        [
            "alpha before the crash",
            "beta after the first rebuild",
            "gamma live"
        ]
    );
}

#[test]
fn a_search_without_polish_letters_finds_them() {
    let root = dir("search-pl");
    let home = root.join("home");
    let _d = start(&home);
    let a = create(&home, &root.join("proj"));
    turn(&home, &a, "zażółć gęślą jaźń, Łódź");
    for q in ["zazolc", "ZAŻÓŁĆ", "lodz", "gesla"] {
        let hits = search(&home, q, None);
        assert_eq!(ids(&hits), [a.as_str()], "{q}: {hits:#?}");
    }
    // The snippet shows what was said, not what was indexed.
    let hits = search(&home, "zazolc", None);
    assert!(
        hits[0]["snippet"].as_str().unwrap().contains("«zażółć»"),
        "{hits:#?}"
    );
}
