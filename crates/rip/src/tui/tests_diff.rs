//! The diff view of Stage 20: everything the thread changed first, ←/→ through the turns, folding,
//! and the restore with its yes and its refusals. A fake ripd answers `snapshots.*`.

use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{KeyEvent, KeyModifiers},
    layout::Position,
};
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    sync::{atomic::Ordering, mpsc},
};

const LONG: &str = "new line with a very long tail that has to wrap at forty five columns because it is way too long for a phone";

fn diff_text(turn: u64) -> String {
    let lib = format!(
        "diff --git a/src/lib.rs b/src/lib.rs\nindex 1..2 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@ fn main\n keep\n-old line\n+{LONG}\n"
    );
    let new = "diff --git a/docs/new.md b/docs/new.md\nnew file mode 100644\n--- /dev/null\n+++ b/docs/new.md\n@@ -0,0 +1 @@\n+hello\n";
    if turn == 1 { lib } else { lib + new }
}

fn snapshot_diff(turn: u64, diff: String) -> Value {
    json!({"turn": turn, "files": [], "diff": diff, "truncated": false})
}

/// A ripd that answers `snapshots.*`; `restore` answers the n-th restore. The receiver sees every
/// (method, params).
fn ripd(
    l: UnixListener,
    diff: impl Fn(u64) -> String + Send + 'static,
    restore: Vec<Value>,
) -> mpsc::Receiver<(String, Value)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        let mut restores = restore.into_iter();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let method = m["method"].as_str().unwrap().to_string();
            let result = match method.as_str() {
                "snapshots.list" => json!([
                    {"id": 1, "kind": "turn", "turn": 1, "before": "a", "after": "b", "ts": 1},
                    {"id": 2, "kind": "turn", "turn": 2, "before": "b", "after": "c", "ts": 2},
                ]),
                "snapshots.diff" => {
                    let t = m["params"]["turn"].as_u64().unwrap();
                    snapshot_diff(t, diff(t))
                }
                "snapshots.restore" => restores.next().unwrap(),
                _ => Value::Null,
            };
            let _ = tx.send((method, m["params"].clone()));
            // A restore answer `{"__error": text}` is ripd refusing.
            let reply = match result["__error"].as_str() {
                Some(e) => {
                    json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32000, "message": e}})
                }
                None => json!({"jsonrpc": "2.0", "id": m["id"], "result": result}),
            };
            let _ = writeln!(w, "{reply}");
        }
    });
    rx
}

fn app() -> (App, UnixListener) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "rd{}-{}.sock",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.home = std::env::temp_dir().join(format!("rd-home-{}", std::process::id()));
    a.screen = Screen::Thread;
    a.current = Some("tttt1234-1".into());
    (a, l)
}

fn frame(a: &mut App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    term.backend().buffer().clone()
}

fn render(a: &mut App, w: u16, h: u16) -> String {
    let buf = frame(a, w, h);
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The screen with every run of white space (a wrap) as one space.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn press(a: &mut App, code: KeyCode) {
    a.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn typed(a: &mut App, c: char) {
    press(a, KeyCode::Char(c));
}

fn calls(rx: &mpsc::Receiver<(String, Value)>) -> Vec<(String, Value)> {
    std::thread::sleep(std::time::Duration::from_millis(50));
    rx.try_iter().collect()
}

fn open(a: &mut App) {
    press(a, KeyCode::F(3));
    assert!(matches!(a.overlay, Some(Overlay::Diff(_))), "{}", a.status);
}

#[test]
fn it_opens_on_everything_the_thread_changed_and_reads_at_both_widths() {
    for w in [45u16, 120] {
        let (mut a, l) = app();
        let rx = ripd(l, diff_text, vec![]);
        open(&mut a);
        let text = render(&mut a, w, 24);
        for want in [
            "all turns",
            "2 files +2 -1",
            "src/lib.rs",
            "docs/new.md",
            "- old line",
            "+ new line",
            " 1   keep",
        ] {
            assert!(text.contains(want), "{w} cols: no {want:?}\n{text}");
        }
        // The long line is wrapped, never cut: its end is on screen, at 45 columns after a `↳`.
        let flat: String = text.lines().collect::<Vec<_>>().join("");
        assert!(flat.contains("for a phone"), "{w} cols\n{text}");
        assert_eq!(text.contains('↳'), w == 45, "{w} cols\n{text}");
        assert_eq!(
            calls(&rx)
                .iter()
                .map(|(m, p)| (m.as_str(), p["turn"].as_u64()))
                .collect::<Vec<_>>(),
            [("snapshots.list", None), ("snapshots.diff", Some(0))]
        );
    }
}

#[test]
fn added_and_removed_lines_are_signed_and_coloured() {
    // The tint is a cyberpunk surface; the terminal theme keeps its own ground.
    theme::scoped(theme::Theme::Cyberpunk, || {
        let (mut a, l) = app();
        let _rx = ripd(l, diff_text, vec![]);
        open(&mut a);
        let buf = frame(&mut a, 45, 24);
        // A column of margin, then the gutter ` 2 `: the number, then the sign, then the text.
        let sign_row = |sign: &str| {
            (0..24)
                .find(|&y| buf[(4, y)].symbol() == sign && buf[(6, y)].symbol() != " ")
                .unwrap_or_else(|| panic!("no {sign} row"))
        };
        let (add, del) = (sign_row("+"), sign_row("-"));
        assert_eq!(buf[(4, add)].fg, theme::OK.color());
        assert_eq!(
            buf[(2, add)].fg,
            theme::MUTED.color(),
            "the number is muted"
        );
        assert_eq!(buf[(4, del)].fg, theme::ERROR.color());
        assert_eq!(buf[(6, add)].bg, theme::diff_bg(true).bg_color());
        assert_eq!(buf[(6, del)].bg, theme::diff_bg(false).bg_color());
        assert_ne!(buf[(6, add)].bg, buf[(6, 23)].bg, "tinted");
        // The tint runs under the number as well, and stops at the margin.
        assert_eq!(buf[(2, add)].bg, buf[(6, add)].bg, "the gutter is tinted");
        assert_ne!(buf[(0, add)].bg, buf[(6, add)].bg, "the margin is not");
    });
}

#[test]
fn the_gutter_numbers_the_lines_and_hunks_say_what_they_skip() {
    let (mut a, l) = app();
    let two = |_| {
        "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n@@ -18,3 +18,3 @@ fn later\n ctx\n-old\n+new\n tail\n"
            .to_string()
    };
    let _rx = ripd(l, two, vec![]);
    open(&mut a);
    let t = render(&mut a, 60, 16);
    for want in [
        " 1   one",
        " 2 - two",
        " 2 + TWO",
        "⋯ 15 unchanged lines · fn later",
        "18   ctx",
        "19 - old",
        "19 + new",
        "20   tail",
    ] {
        assert!(t.contains(want), "no {want:?}\n{t}");
    }
    assert!(!t.contains("@@"), "{t}");
}

#[test]
fn arrows_walk_the_turns_and_come_back_to_all_of_them() {
    let (mut a, l) = app();
    let rx = ripd(l, diff_text, vec![]);
    open(&mut a);
    press(&mut a, KeyCode::Right);
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("turn 1/2") && !text.contains("docs/new.md"),
        "{text}"
    );
    press(&mut a, KeyCode::Left);
    assert!(render(&mut a, 45, 24).contains("all turns"));
    // Left of all of them is the newest turn.
    press(&mut a, KeyCode::Left);
    assert!(render(&mut a, 45, 24).contains("turn 2/2"));
    let turns: Vec<_> = calls(&rx)
        .into_iter()
        .filter(|(m, _)| m == "snapshots.diff")
        .map(|(_, p)| p["turn"].as_u64().unwrap())
        .collect();
    assert_eq!(turns, [0, 1, 0, 2]);
}

#[test]
fn a_tap_on_the_arrows_and_a_header_does_what_the_keys_do() {
    let (mut a, l) = app();
    let _rx = ripd(l, diff_text, vec![]);
    open(&mut a);
    render(&mut a, 45, 24);
    // Under the header of the thread (two rows) the title row has the arrows and the cross.
    a.click(Position::new(44 - 2, 2));
    assert!(a.overlay.is_none(), "the cross closes it");
    open(&mut a);
    render(&mut a, 45, 24);
    a.click(Position::new(7, 2));
    assert!(render(&mut a, 45, 24).contains("turn 2/2"));
    // A tap on a file header folds it.
    a.click(Position::new(3, 4));
    let text = render(&mut a, 45, 24);
    assert!(text.contains("▸") && !text.contains("+ new line"), "{text}");
}

#[test]
fn a_file_folds_and_tab_moves_between_files() {
    let (mut a, l) = app();
    let _rx = ripd(l, diff_text, vec![]);
    open(&mut a);
    press(&mut a, KeyCode::Enter);
    let text = render(&mut a, 120, 24);
    assert!(text.contains("▸") && !text.contains("+ new line") && text.contains("+ hello"));
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Enter);
    let text = render(&mut a, 120, 24);
    assert!(!text.contains("+ hello"), "{text}");
    press(&mut a, KeyCode::Enter);
    assert!(render(&mut a, 120, 24).contains("+ hello"));
}

#[test]
fn a_tall_diff_scrolls_and_says_there_is_more() {
    let (mut a, l) = app();
    let big = |_| {
        let mut s =
            "diff --git a/big.txt b/big.txt\n--- a/big.txt\n+++ b/big.txt\n@@ -0,0 +1,80 @@\n"
                .to_string();
        for i in 0..80 {
            s += &format!("+line {i}\n");
        }
        s
    };
    let _rx = ripd(l, big, vec![]);
    open(&mut a);
    let text = render(&mut a, 45, 12);
    assert!(text.contains("+ line 0") && !text.contains("+ line 79") && text.contains('▼'));
    press(&mut a, KeyCode::End);
    let text = render(&mut a, 45, 12);
    assert!(text.contains("+ line 79") && !text.contains("+ line 0\n") && text.contains('▲'));
    press(&mut a, KeyCode::Home);
    assert!(render(&mut a, 45, 12).contains("+ line 0"));
}

#[test]
fn undo_asks_first_names_the_turn_and_sends_the_restore_on_a_yes() {
    let (mut a, l) = app();
    let rx = ripd(
        l,
        diff_text,
        vec![
            json!({"restored": false, "conflicts": ["src/lib.rs"], "files": [], "safety": "s".repeat(40)}),
            json!({"restored": true, "conflicts": [], "files": [{"path": "src/lib.rs", "status": "M"}],
                   "safety": "abcdef0123456789abcdef", "skipped": ["vendor/x"], "warnings": ["3 git-ignored files were not restored"]}),
        ],
    );
    open(&mut a);
    // Everything at once is not a turn: nothing to undo yet, and no call.
    typed(&mut a, 'u');
    assert!(render(&mut a, 45, 24).contains("pick a turn"));
    press(&mut a, KeyCode::Right);
    // The hint belonged to "all turns"; it does not follow to a turn.
    assert!(!render(&mut a, 45, 24).contains("pick a turn"));
    typed(&mut a, 'u');
    for w in [45, 120] {
        let text = render(&mut a, w, 24);
        assert!(
            flat(&text).contains("before turn 1? That undoes turn 1")
                && text.contains("[ y  Restore ]"),
            "{w}\n{text}"
        );
    }
    // Anything but y is a no.
    typed(&mut a, 'n');
    assert!(!render(&mut a, 45, 24).contains("Restore ]"));
    let before = calls(&rx);
    assert!(
        before.iter().all(|(m, _)| m != "snapshots.restore"),
        "{before:?}"
    );

    // y: ripd refuses (a file changed outside the agent); the question comes back for a force.
    typed(&mut a, 'u');
    typed(&mut a, 'y');
    let text = render(&mut a, 45, 24);
    assert!(
        flat(&text).contains("changed outside the agent: src/lib.rs")
            && text.contains("nothing was changed")
            && text.contains("[ y  Overwrite ]"),
        "{text}"
    );
    typed(&mut a, 'y');
    let text = render(&mut a, 45, 24);
    for want in [
        "restored 1 file(s)",
        "skipped: vendor/x",
        "warning: 3 git-ignored files",
        "undo with: rip snapshots restore tttt1234 --tree abcdef012345",
    ] {
        assert!(flat(&text).contains(want), "no {want:?}\n{text}");
    }
    assert!(!text.contains("[ y"));
    let restores: Vec<Value> = calls(&rx)
        .into_iter()
        .filter(|(m, _)| m == "snapshots.restore")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(
        restores,
        [
            json!({"thread": "tttt1234-1", "turn": 1, "force": false}),
            json!({"thread": "tttt1234-1", "turn": 1, "force": true}),
        ]
    );
}

#[test]
fn a_refusal_of_ripd_is_shown_and_asks_nothing_more() {
    let (mut a, l) = app();
    let rx = ripd(
        l,
        diff_text,
        vec![json!({"__error": "thread is busy (Running)"})],
    );
    open(&mut a);
    press(&mut a, KeyCode::Right);
    typed(&mut a, 'u');
    typed(&mut a, 'y');
    let text = render(&mut a, 45, 24);
    assert!(
        flat(&text).contains("thread is busy (Running)") && !text.contains("[ y"),
        "{text}"
    );
    // The next key clears it, and the view is still on the turn.
    press(&mut a, KeyCode::Down);
    let text = render(&mut a, 45, 24);
    assert!(
        !text.contains("busy") && text.contains("turn 1/2"),
        "{text}"
    );
    assert_eq!(
        calls(&rx)
            .iter()
            .filter(|(m, _)| m == "snapshots.restore")
            .count(),
        1
    );
}

#[test]
fn escape_sequences_in_a_diff_never_reach_the_terminal() {
    let (mut a, l) = app();
    let evil = |_| {
        "diff --git a/e.txt b/e.txt\n--- a/e.txt\n+++ b/e.txt\n@@ -0,0 +1 @@\n+\x1b[31mred\x1b]0;title\x07\tx\n"
            .to_string()
    };
    let _rx = ripd(l, evil, vec![]);
    open(&mut a);
    let buf = frame(&mut a, 45, 12);
    for y in 0..12 {
        for x in 0..45 {
            assert!(
                !buf[(x, y)].symbol().chars().any(char::is_control),
                "control char at {x},{y}"
            );
        }
    }
    assert!(render(&mut a, 45, 12).contains("·[31mred"));
}

#[test]
fn a_thread_without_snapshots_and_the_home_screen_say_so() {
    let (mut a, _l) = app();
    a.screen = Screen::Home;
    press(&mut a, KeyCode::F(3));
    assert!(a.overlay.is_none() && a.status.contains("open a thread"));

    let (mut a, l) = app();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let _ = writeln!(
                w,
                "{}",
                json!({"jsonrpc": "2.0", "id": m["id"], "result": []})
            );
        }
    });
    a.input = "/diff".into();
    assert!(a.slash(), "/diff is a command of the TUI");
    let text = render(&mut a, 45, 12);
    assert!(text.contains("no snapshots yet"), "{text}");
    // Esc closes it.
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
}

/// The design's diff as a colour dump (`RIP_DUMP_DIR=… cargo test dump_the_diff`).
#[test]
fn the_diff_view_matches_the_design() {
    let dir = std::env::var("RIP_DUMP_DIR").ok();
    let health = [
        "const express = require(\"express\");",
        "const router = express.Router();",
        "",
        "// Liveness: the process is up. Readiness: the index answers.",
        "router.get(\"/healthz\", (_req, res) => res.json({ ok: true }));",
    ]
    .iter()
    .map(|l| format!("+{l}\n"))
    .chain((6..=16).map(|i| format!("+router.use(\"/check{i}\");\n")))
    .collect::<String>();
    let diff = format!(
        "diff --git a/src/routes/health.js b/src/routes/health.js\nnew file mode 100644\n--- /dev/null\n+++ b/src/routes/health.js\n@@ -0,0 +1,16 @@\n{health}\
diff --git a/src/routes/users.js b/src/routes/users.js\n--- a/src/routes/users.js\n+++ b/src/routes/users.js\n@@ -4,7 +4,9 @@ export const users = Router();\n const db = new Map();\n \n users.post(\"/\", (req, res) => {{\n+  const {{ email, name }} = req.body;\n+  if (!email) return res.status(400).json({{ error: \"email is required\" }});\n   const id = String(db.size + 1);\n-  db.set(id, {{ id, ...req.body }});\n+  db.set(id, {{ id, email, name }});\n   res.status(201).json(db.get(id));\n }});\n"
    );
    let (mut a, l) = app();
    super::tests_look::open(&mut a, "tttt1234-1", rip_proto::State::Idle);
    let _rx = ripd(l, move |_| diff.clone(), vec![]);
    open(&mut a);
    let buf = theme::scoped(theme::Theme::Ripperdoc, || frame(&mut a, 150, 32));
    let shown = render(&mut a, 150, 32);
    for want in [
        "Diff  ‹ all turns ›",
        "2 files +19 -1",
        "⋯ 11 more lines",
        "[×]",
    ] {
        assert!(shown.contains(want), "08 {want}\n{shown}");
    }
    if let Some(dir) = dir {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join("08-diff.ansi.txt"),
            super::tests_design::ansi(&buf),
        )
        .unwrap();
    }
}
