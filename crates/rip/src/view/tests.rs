//! `rip view`: the target syntax, the rows of a file, when a diff is read again, and a live view
//! against a fake ripd and a file that changes.

use super::*;
use ratatui::{Terminal, backend::TestBackend};
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

fn text_of(t: &Terminal<TestBackend>) -> Vec<String> {
    let b = t.backend().buffer();
    (0..b.area.height)
        .map(|y| {
            (0..b.area.width)
                .map(|x| b.cell((x, y)).unwrap().symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

fn shot(v: &mut View, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| v.draw(f)).unwrap();
    text_of(&t)
}

fn entry(id: u64, turn: u64, open: bool) -> SnapshotEntry {
    SnapshotEntry {
        id,
        kind: "turn".into(),
        turn: Some(turn),
        before: "a".into(),
        after: (!open).then(|| "b".into()),
        ts: 0,
    }
}

#[test]
fn a_target_is_a_path_with_an_optional_line() {
    let dir = std::env::temp_dir().join(format!("rv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let odd = dir.join("a:7");
    std::fs::write(&odd, "x").unwrap();
    // A file that exists as given wins over the reading as PATH:LINE.
    assert_eq!(
        split_target(odd.to_str().unwrap()),
        (odd.to_str().unwrap().into(), None)
    );
    assert_eq!(
        split_target("src/lib.rs:42"),
        ("src/lib.rs".into(), Some(42))
    );
    assert_eq!(split_target("src/lib.rs"), ("src/lib.rs".into(), None));
    // Not a line: zero, text, nothing before the colon.
    assert_eq!(split_target("a.rs:0"), ("a.rs:0".into(), None));
    assert_eq!(split_target("a.rs:x"), ("a.rs:x".into(), None));
    assert_eq!(split_target(":5"), (":5".into(), None));
    assert_eq!(
        absolute("a/b.rs", Path::new("/w")),
        PathBuf::from("/w/a/b.rs")
    );
    assert_eq!(
        absolute("/x/b.rs", Path::new("/w")),
        PathBuf::from("/x/b.rs")
    );
}

#[test]
fn a_file_is_numbered_folded_and_markdown_is_rendered() {
    let src = format!("one\n{}\n\tthree\u{1b}[31m\n", "long ".repeat(12));
    let (rows, first) = file_rows("a.rs", &src, 20);
    assert_eq!(first.len(), 3);
    // The long line takes several rows; the next line starts after them.
    assert!(first[2] - first[1] >= 3, "{first:?}");
    let flat: Vec<String> = rows
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect();
    assert!(flat[0].trim_start().starts_with("1 one"), "{flat:?}");
    assert!(flat[first[1] + 1].trim_start().starts_with('↳'), "{flat:?}");
    // The control character is a dot, never an escape on the terminal.
    assert!(flat.iter().all(|r| !r.contains('\u{1b}')), "{flat:?}");
    assert!(flat[first[2]].contains("three"), "{flat:?}");
    // Markdown has no line map and no gutter.
    let (md_rows, md_first) = file_rows("README.md", "# Title\n\ntext\n", 30);
    assert!(md_first.is_empty());
    let head: String = md_rows[0]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(head.contains("Title") && !head.contains("1 "), "{head}");
}

#[test]
fn a_diff_is_read_again_when_a_turn_lands_or_the_open_turn_ages() {
    let s = |n, last, open| Sig { n, last, open };
    let calm = Duration::from_secs(1);
    // Nothing read yet.
    assert!(stale(None, s(1, 1, false), calm));
    // Unchanged and closed: never, however old.
    assert!(!stale(
        Some(s(2, 2, false)),
        s(2, 2, false),
        Duration::from_secs(999)
    ));
    // The next turn landed.
    assert!(stale(Some(s(1, 1, false)), s(2, 2, false), calm));
    // A turn opened, then closed (same count, other id / after).
    assert!(stale(Some(s(2, 2, true)), s(2, 2, false), calm));
    // The open turn is compared with the work tree: again only after OPEN_EVERY.
    assert!(!stale(Some(s(2, 2, true)), s(2, 2, true), calm));
    assert!(stale(Some(s(2, 2, true)), s(2, 2, true), OPEN_EVERY));
    // From entries.
    let es = [entry(1, 1, false), entry(2, 2, true)];
    assert_eq!(sig(&es), s(2, 2, true));
    assert_eq!(turns_of(&es), [1, 2]);
}

const D1: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new one\n";
const D2: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+newer two\ndiff --git a/docs/x.md b/docs/x.md\nnew file mode 100644\n--- /dev/null\n+++ b/docs/x.md\n@@ -0,0 +1 @@\n+hi\n";

/// A ripd with `turns` closed turns that can grow; counts the `snapshots.diff` calls.
fn ripd(
    l: UnixListener,
    turns: Arc<AtomicUsize>,
    diffs: Arc<AtomicUsize>,
    asked: Arc<Mutex<Vec<u64>>>,
) {
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: serde_json::Value = serde_json::from_str(&line).unwrap();
            let result = match m["method"].as_str().unwrap() {
                "snapshots.list" => {
                    let n = turns.load(Ordering::SeqCst);
                    json!((1..=n)
                        .map(|i| json!({"id": i, "kind": "turn", "turn": i, "before": "a", "after": "b", "ts": 1}))
                        .collect::<Vec<_>>())
                }
                "snapshots.diff" => {
                    diffs.fetch_add(1, Ordering::SeqCst);
                    let t = m["params"]["turn"].as_u64().unwrap();
                    asked.lock().unwrap().push(t);
                    let d = if turns.load(Ordering::SeqCst) < 2 {
                        D1
                    } else {
                        D2
                    };
                    json!({"turn": t, "files": [], "diff": d, "truncated": false})
                }
                _ => serde_json::Value::Null,
            };
            let reply = json!({"jsonrpc": "2.0", "id": m["id"], "result": result});
            writeln!(w, "{reply}").unwrap();
        }
    });
}

/// The view, how many turns the fake ripd has, how many diffs it served, and which turns were asked.
type Live = (
    View,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<u64>>>,
);

fn diff_view(turn: u64) -> Live {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "rv{}-{}.sock",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let (turns, diffs, asked) = (
        Arc::new(AtomicUsize::new(1)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(Mutex::new(vec![])),
    );
    ripd(l, turns.clone(), diffs.clone(), asked.clone());
    let now = Instant::now();
    let v = View::new(
        Src::Diff {
            conn: Some(conn),
            thread: "t-1".into(),
            turn,
            turns: vec![],
            sig: None,
            loaded: now,
            listed: now,
        },
        false,
    );
    (v, turns, diffs, asked)
}

/// Pretends the last look at ripd was long ago.
fn age(v: &mut View, by: Duration) {
    if let Src::Diff { listed, loaded, .. } = &mut v.src {
        *listed -= by;
        *loaded -= by;
    }
}

#[test]
fn the_diff_follows_the_thread_when_the_next_turn_lands() {
    let (mut v, turns, diffs, _) = diff_view(0);
    let at_45 = shot(&mut v, 45, 12);
    assert!(
        at_45[0].contains("all turns") && at_45[0].contains("1 file +1 -1"),
        "{at_45:?}"
    );
    assert!(at_45.iter().any(|r| r.contains("new one")), "{at_45:?}");
    assert!(at_45.last().unwrap().contains("q close"), "{at_45:?}");
    assert_eq!(diffs.load(Ordering::SeqCst), 1);

    // Nothing changed: ripd is asked for the list, not for the diff again.
    age(&mut v, Duration::from_secs(3));
    v.refresh(false);
    assert_eq!(diffs.load(Ordering::SeqCst), 1);
    // Looked at again before LIST_EVERY: not even the list.
    v.refresh(false);
    assert_eq!(diffs.load(Ordering::SeqCst), 1);

    // The next turn lands: the view shows it, the scroll stays.
    v.scroll = 1;
    turns.store(2, Ordering::SeqCst);
    age(&mut v, Duration::from_secs(3));
    v.refresh(false);
    assert_eq!(diffs.load(Ordering::SeqCst), 2);
    assert!(v.dirty);
    let after = shot(&mut v, 45, 12);
    assert!(after[0].contains("2 files"), "{after:?}");
    assert!(after.iter().any(|r| r.contains("newer two")), "{after:?}");
}

#[test]
fn arrows_walk_the_turns_and_a_turn_flag_starts_on_one() {
    let (mut v, turns, _, asked) = diff_view(2);
    turns.store(2, Ordering::SeqCst);
    // Started on turn 2 of a thread that then had one turn: the ripd answers for what is asked.
    assert_eq!(asked.lock().unwrap()[0], 2);
    v.refresh(true);
    let s = shot(&mut v, 45, 10);
    assert!(s[0].contains("turn 2/2"), "{s:?}");
    // → wraps to all turns, → again to turn 1.
    v.key(KeyCode::Right, false);
    assert!(shot(&mut v, 45, 10)[0].contains("all turns"));
    v.key(KeyCode::Right, false);
    assert!(shot(&mut v, 45, 10)[0].contains("turn 1/2"));
    assert_eq!(*asked.lock().unwrap().last().unwrap(), 1);
    v.key(KeyCode::Char('q'), false);
    assert!(v.quit);
}

fn file_view(path: &Path, line: Option<usize>) -> View {
    View::new(
        Src::File {
            path: path.to_string_lossy().into_owned(),
            line,
            stamp: None,
            looked: Instant::now(),
        },
        line.is_some(),
    )
}

#[test]
fn a_file_is_shown_at_its_line_and_read_again_when_it_changes() {
    let dir = std::env::temp_dir().join(format!("rv-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.rs");
    let body = |tag: &str| {
        (1..=40)
            .map(|i| format!("line {i} {tag}\n"))
            .collect::<String>()
    };
    std::fs::write(&f, body("v1")).unwrap();
    let mut v = file_view(&f, Some(20));
    let s = shot(&mut v, 40, 10);
    // PATH:LINE puts the line near the top.
    assert!(s[0].contains("a.rs:20"), "{s:?}");
    assert!(s[1].contains("line 18 v1"), "{s:?}");
    assert!(s.last().unwrap().contains("q close"), "{s:?}");
    assert_eq!(v.scroll, 17);

    // Same stamp: left alone. A changed file (other length): read again, same scroll.
    v.refresh(false);
    assert!(!matches!(&v.src, Src::File { stamp: None, .. }));
    std::fs::write(&f, body("v2 and a little longer")).unwrap();
    if let Src::File { looked, .. } = &mut v.src {
        *looked -= Duration::from_secs(1);
    }
    v.dirty = false;
    v.refresh(false);
    assert!(v.dirty);
    let s = shot(&mut v, 40, 10);
    assert!(s[1].contains("line 18 v2"), "{s:?}");
    assert_eq!(v.scroll, 17);

    // A file that is gone says so instead of closing the pane.
    std::fs::remove_file(&f).unwrap();
    if let Src::File { looked, .. } = &mut v.src {
        *looked -= Duration::from_secs(1);
    }
    v.refresh(false);
    let s = shot(&mut v, 40, 10);
    let all = s.join(" ").to_lowercase();
    assert!(all.contains("no such file"), "{s:?}");
    // A binary file is not dumped.
    std::fs::write(&f, [0u8, 1, 2, 3]).unwrap();
    v.refresh(true);
    assert!(shot(&mut v, 40, 10).join(" ").contains("binary file"));
}
