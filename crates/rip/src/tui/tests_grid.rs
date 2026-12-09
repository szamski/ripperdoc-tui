//! Polish C: one grid under every screen, one grammar of key hints, one key per action, one way
//! to write a folder, a picker as tall as its list, and the recent threads on Home.

use super::tests_feel::{app, ev, open, render, thread};
use super::{
    Hit, Screen,
    keys::{self, Ctx, Flags},
    layout::{PAD_RIGHT, pad_x},
    ui::short_path,
};
use ratatui::layout::Position;
use rip_proto::{Event, EventKind, State};
use serde_json::json;
use std::collections::BTreeMap;

const SIZES: [(u16, u16); 2] = [(120, 40), (80, 30)];

/// First and last occupied column of a row.
fn span(row: &str) -> Option<(usize, usize)> {
    let cells: Vec<char> = row.chars().collect();
    let first = cells.iter().position(|c| *c != ' ')?;
    let last = cells.iter().rposition(|c| *c != ' ')?;
    Some((first, last))
}

fn rows(text: &str) -> Vec<&str> {
    text.lines().collect()
}

fn row_with<'a>(rows: &[&'a str], needle: &str) -> &'a str {
    rows.iter()
        .find(|r| r.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?}\n{}", rows.join("\n")))
}

fn col_of(row: &str, needle: &str) -> usize {
    let at = row.find(needle).unwrap();
    row[..at].chars().count()
}

fn at(id: &str, seq: u64, kind: EventKind, payload: serde_json::Value) -> Event {
    Event {
        ts: 1_700_000_000_000 + seq as i64,
        ..ev(id, seq, kind, payload)
    }
}

/// A turn with a message, a tool group and an answer, as the transcript draws them.
fn turn(id: &str) -> Vec<Event> {
    let call = |seq: u64, cmd: &str| {
        at(
            id,
            seq,
            EventKind::ToolCall,
            json!({"id": format!("t{seq}"), "name": "Bash", "input": {"command": cmd}}),
        )
    };
    let result = |seq: u64, of: u64| {
        at(
            id,
            seq,
            EventKind::ToolResult,
            json!({"id": format!("t{of}"), "content": "ok", "is_error": false}),
        )
    };
    vec![
        at(id, 1, EventKind::UserMsg, json!({"text": "fix it"})),
        call(2, "cargo test"),
        result(3, 2),
        call(4, "git diff"),
        result(5, 4),
        at(id, 6, EventKind::AgentText, json!({"text": "all done"})),
    ]
}

/// The right edge of a box (a `╮` or `╯`) and its left edge (`╭` or `╰`) in `row`.
fn box_edges(row: &str) -> (usize, usize) {
    let (first, last) = span(row).unwrap();
    (first, last)
}

#[test]
fn the_thread_screen_shares_one_grid() {
    for (w, h) in SIZES {
        let (mut a, _l) = app();
        let id = "c000aa11-1";
        open(&mut a, id, State::Idle);
        // The thinking is seen while it streams, before the rest of the turn is stored.
        a.events.insert(id.into(), turn(id)[..1].to_vec());
        a.live.entry(id.into()).or_default().push("thinking", "hmm");
        render(&mut a, w, h);
        a.live.remove(id);
        a.events.insert(id.into(), turn(id));
        let text = render(&mut a, w, h);
        let rows = rows(&text);
        // The conversation sits 3 columns in from the sidebar's rule; the header keeps the page
        // margin. Everything in it shares that one left edge: the bar, the bands, the answer, the
        // prompt box.
        let m = 3;
        let right = w as usize - m - 1;
        let msg = format!("{w}x{h}\n{text}");
        assert_eq!(span(rows[0]).unwrap().0, pad_x(w) as usize, "header {msg}");
        let user = row_with(&rows, "▍ fix it");
        assert_eq!(col_of(user, "▍"), m, "{msg}");
        // The text of the message follows its bar; bands and the answer are flush with the bar.
        assert_eq!(col_of(user, "fix it"), m + 2, "{msg}");
        for band in ["› Thought for", "› Ran 2 commands"] {
            assert_eq!(col_of(row_with(&rows, band), "›"), m, "{band} {msg}");
        }
        assert_eq!(col_of(row_with(&rows, "all done"), "all done"), m, "{msg}");
        // Right rail: the prompt box; the time in the message ends one column inside the fill.
        let top = rows.iter().rposition(|r| r.contains('╭')).unwrap();
        assert_eq!(box_edges(rows[top]), (m, right), "prompt box {msg}");
        // No row of hints under the box: it is the last row of the screen.
        assert_eq!(
            span(rows[rows.len() - 1]).unwrap(),
            (m, right),
            "box end {msg}"
        );
    }
}

#[test]
fn home_shares_one_grid_with_its_prompt() {
    for (w, h) in SIZES {
        let (mut a, _l) = app();
        let text = render(&mut a, w, h);
        let rows = rows(&text);
        let m = pad_x(w) as usize;
        let right = w as usize - m - 1;
        let msg = format!("{w}x{h}\n{text}");
        assert_eq!(span(rows[0]).unwrap().0, m, "header {msg}");
        // The prompt box is the only one (nothing is framed above it) and spans the grid.
        let tops: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].contains('╭')).collect();
        assert_eq!(tops.len(), 1, "{msg}");
        for t in tops {
            assert_eq!(box_edges(rows[t]), (m, right), "row {t} {msg}");
        }
        assert_eq!(span(rows[rows.len() - 1]).unwrap().0, m, "footer {msg}");
    }
}

#[test]
fn the_picker_screens_start_at_the_left_rail() {
    for (w, h) in SIZES {
        let (mut a, _l) = app();
        open(&mut a, "c001aa11-1", State::Idle);
        a.go_home();
        a.open_picker();
        let text = render(&mut a, w, h);
        let rows = rows(&text);
        let m = pad_x(w) as usize;
        let msg = format!("{w}x{h}\n{text}");
        let top = rows.iter().position(|r| r.contains('╭')).unwrap();
        assert_eq!(box_edges(rows[top]), (m, w as usize - m - 1), "{msg}");
        assert_eq!(span(rows[rows.len() - 1]).unwrap().0, m, "footer {msg}");
    }
}

#[test]
fn the_picker_is_as_tall_as_its_list() {
    for (w, h) in SIZES {
        let (mut a, _l) = app();
        a.go_home();
        // Nothing to list: a card with a line that says so, not a screen of frame.
        a.open_picker();
        let text = render(&mut a, w, h);
        let rows = rows(&text);
        let bottom = rows.iter().position(|r| r.contains('╰')).unwrap();
        assert!(bottom <= 6, "{w}x{h}: {bottom}\n{text}");
        assert!(text.contains("no sessions yet"), "{text}");
        // One thread: its rows and the frame.
        a.overlay = None;
        open(&mut a, "c002aa11-1", State::Idle);
        a.go_home();
        a.open_picker();
        let text = render(&mut a, w, h);
        let bottom = rows_bottom(&text);
        assert!(bottom <= 13, "{w}x{h}: {bottom}\n{text}");
        assert!(text.contains("thread c002aa11-1"), "{text}");
        assert!(text.contains("Enter:open"), "{text}");
    }
}

fn rows_bottom(text: &str) -> usize {
    text.lines().position(|r| r.contains('╰')).unwrap()
}

#[test]
fn home_lists_the_recent_threads_finished_ones_too_and_a_click_opens_one() {
    let (mut a, _l) = app();
    for (n, st) in [(1, State::Idle), (2, State::Running), (3, State::Idle)] {
        let mut t = thread(&format!("c003aa11-{n}"), st);
        t.updated_at = 1_700_000_000_000 + n;
        a.upsert(t);
    }
    // An archived thread is not recent.
    let mut old = thread("c003aa11-9", State::Idle);
    old.updated_at = 1;
    old.archived_at = Some(2);
    a.upsert(old);
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        assert!(text.contains("RECENT THREADS"), "{w}x{h}\n{text}");
        for n in 1..=3 {
            assert!(
                text.contains(&format!("thread c003aa11-{n}")),
                "{w}x{h}\n{text}"
            );
        }
        assert!(!text.contains("c003aa11-9"), "{text}");
    }
    // A click on the row opens the thread (the newest is first).
    render(&mut a, 120, 40);
    let r = a
        .hits
        .borrow()
        .iter()
        .find(|(_, h)| *h == Hit::Recent(0))
        .map(|(r, _)| *r)
        .expect("a hit area for the first recent thread");
    a.click(Position::new(r.x + 3, r.y));
    assert_eq!(a.screen, Screen::Thread);
    assert_eq!(a.current.as_deref(), Some("c003aa11-3"));
    // Without room they are left out rather than squeezing the logo and the menu.
    a.go_home();
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("New thread") && !text.contains("RECENT"),
        "{text}"
    );
}

/// The pointer's ground on a recent thread is the box a card of it would have: its two lines and
/// the blank rows above and below, over the width of the row and nothing else.
#[test]
fn the_pointer_on_a_recent_thread_lifts_the_box_of_a_card() {
    use super::{tests_look::draw, theme as th};
    let (mut a, _l) = app();
    for n in 1..=3 {
        let mut t = thread(&format!("c003aa11-{n}"), State::Idle);
        t.updated_at = 1_700_000_000_000 + n;
        a.upsert(t);
    }
    render(&mut a, 120, 40);
    let (r, h) = a.hit_named("recent:1").expect("the second recent thread");
    a.hover = Some(h);
    let t = th::Theme::by_name("ripperdoc").unwrap();
    let (buf, hover, bg) = th::scoped(t, || {
        (
            draw(&mut a, 120, 40),
            th::HOVER.bg_color(),
            th::BG.bg_color(),
        )
    });
    if let Ok(dir) = std::env::var("RIP_DUMP_DIR") {
        let ansi = super::tests_design::ansi(&buf);
        std::fs::write(std::path::Path::new(&dir).join("home-hover.ansi.txt"), ansi).unwrap();
    }
    assert_eq!(r.height, 4, "{r:?}");
    for y in r.top()..r.bottom() {
        for x in [r.x, r.x + 5, r.right() - 1] {
            assert_eq!(buf[(x, y)].bg, hover, "{x},{y}");
        }
        for x in [r.x - 1, r.right()] {
            assert_eq!(buf[(x, y)].bg, bg, "outside the box: {x},{y}");
        }
    }
    for y in [r.y - 1, r.bottom()] {
        assert_eq!(buf[(r.x + 5, y)].bg, bg, "beyond the box: {y}");
    }
}

#[test]
fn one_grammar_of_key_hints_everywhere() {
    let ctxs = [
        Ctx::Home,
        Ctx::Idle,
        Ctx::Busy,
        Ctx::Approval,
        Ctx::Ask,
        Ctx::Popup,
        Ctx::Always,
        Ctx::Reason,
        Ctx::Picker,
        Ctx::Import,
    ];
    for ctx in ctxs {
        for bits in 0..32u8 {
            let f = Flags {
                claude: bits & 1 != 0,
                tools: bits & 2 != 0,
                steer: bits & 4 != 0,
                many: bits & 8 != 0,
                browse: bits & 16 != 0,
            };
            for (key, word) in keys::footer(ctx, f) {
                assert!(
                    !key.starts_with("ctrl") && !key.starts_with("alt") && !key.contains('^'),
                    "{ctx:?}: {key}"
                );
                assert!(!key.contains(" ↓") && !key.contains("↑ "), "{ctx:?}: {key}");
                assert!(!word.contains(':'), "{ctx:?}: {word}");
            }
        }
    }
    // The pickers write their footer with the same formatter as a thread's.
    let (mut a, _l) = app();
    open(&mut a, "c004aa11-1", State::Idle);
    a.open_picker();
    let text = render(&mut a, 120, 30);
    let foot = text.lines().last().unwrap();
    assert!(
        foot.contains(
            "Enter:open │ Esc:close │ ↑↓:select │ Tab:archived │ Ctrl+a:archive │ Ctrl+d:delete"
        ),
        "{foot}"
    );
    // The menu of Home names its keys the way the footer does.
    a.overlay = None;
    a.go_home();
    let text = render(&mut a, 120, 40);
    assert!(
        text.contains("Ctrl+n") && text.contains("Ctrl+r") && !text.contains("ctrl+"),
        "{text}"
    );
}

#[test]
fn every_chord_is_one_action() {
    // A modified key (Ctrl, Alt, Shift, F-key) written twice in the table says the same thing.
    let mut words: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (_, binds) in keys::SECTIONS {
        for b in *binds {
            let chord = ["Ctrl+", "Alt+", "Shift+"]
                .iter()
                .any(|p| b.1.starts_with(p))
                || (b.1.starts_with('F') && b.1.len() <= 3);
            if chord {
                let w = words.entry(b.1).or_default();
                if !w.contains(&b.2) {
                    w.push(b.2);
                }
            }
        }
    }
    for (key, w) in &words {
        assert_eq!(w.len(), 1, "{key} is {w:?}");
    }
    // The one that was two: Ctrl+t folds the tools; import has a key of its own.
    assert_eq!(words["Ctrl+t"], ["tools"]);
    assert_eq!(words["Ctrl+Shift+i"], ["import"]);
}

#[test]
fn a_folder_is_written_one_way_at_every_width() {
    let p = "/private/tmp/rip-demo-49200/acme-api";
    for max in 12..p.len() {
        let s = short_path(p, max);
        assert!(s.chars().count() <= max, "{max}: {s}");
        // The folder's own name is whole as long as it can be, and the middle is what goes.
        if max >= "/…/acme-api".len() {
            assert!(s.ends_with("acme-api"), "{max}: {s}");
            assert!(s == p || s.starts_with("/…/"), "{max}: {s}");
        }
    }
    assert_eq!(short_path(p, 80), p);
    let home = std::env::var("HOME").unwrap();
    assert_eq!(short_path(&format!("{home}/Work/x"), 80), "~/Work/x");
    assert_eq!(short_path(&format!("{home}/Work/some/deep/x"), 9), "~/…/x");
}

#[test]
fn the_header_says_neither_the_folder_nor_the_title_and_the_prompt_is_once() {
    let (mut a, _l) = app();
    a.branch = Some("main".into());
    let id = "c005aa11-1";
    let mut t = thread(id, State::Idle);
    t.cwd = a.cwd.clone();
    t.title = Some("why is the build slow? find the cause".into());
    a.upsert(t);
    a.open_thread(id.into());
    a.events.insert(
        id.into(),
        vec![at(
            id,
            1,
            EventKind::UserMsg,
            json!({"text": "why is the build slow? find the cause and fix it"}),
        )],
    );
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        let rows = rows(&text);
        // Once, in the message; the header has the brand and the counts, nothing of the thread.
        assert_eq!(
            text.matches("why is the build slow").count(),
            1,
            "{w}x{h}\n{text}"
        );
        assert!(
            rows[0].trim_start().starts_with("▍RIPPERDOC")
                && !rows[0].contains("main")
                && !rows[0].contains("ripperdoc-tui"),
            "{}",
            rows[0]
        );
    }
}

#[test]
fn command_cards_and_ripd_bands_sit_on_the_same_grid_as_the_other_bands() {
    for (w, h) in SIZES {
        let (mut a, _l) = app();
        let id = "c006aa11-1";
        open(&mut a, id, State::Idle);
        a.events.insert(
            id.into(),
            vec![
                at(id, 1, EventKind::UserMsg, json!({"text": "fix it"})),
                at(
                    id,
                    2,
                    EventKind::UserMsg,
                    json!({"text": "[ripd] inbox: 1 new\nfrom docs: all links fine"}),
                ),
                at(
                    id,
                    3,
                    EventKind::AgentText,
                    json!({"text": "all done\n\n```rust\nlet x = 1;\n```"}),
                ),
                // The last group of the thread: it still grows, so the failed card is shown.
                at(
                    id,
                    4,
                    EventKind::ToolCall,
                    json!({"id": "t4", "name": "Bash", "input": {"command": "cargo test"}}),
                ),
                at(
                    id,
                    5,
                    EventKind::ToolResult,
                    json!({"id": "t4", "content": "Exit code 2\nboom", "is_error": true}),
                ),
            ],
        );
        let text = render(&mut a, w, h);
        let rows = rows(&text);
        let content = 3;
        let msg = format!("{w}x{h}\n{text}");
        let first = |needle: &str, glyph: &str| col_of(row_with(&rows, needle), glyph);
        // The chevron of the band ripd wrote and of a command card are the column of every band.
        assert_eq!(first("ripd · inbox", "›"), content, "{msg}");
        assert_eq!(first("cargo test", "⌄"), content, "{msg}");
        // [Copy] ends two columns inside the right rail (a code block's padding, as on the left).
        let right = w as usize - content - 1 - 2;
        assert_eq!(span(row_with(&rows, "[Copy]")).unwrap().1, right, "{msg}");
        // The output of the failed command hangs from the same column on its bar.
        assert_eq!(col_of(row_with(&rows, "boom"), "┃"), content, "{msg}");
    }
}

#[test]
fn the_open_button_of_a_card_ends_where_the_other_right_edges_do() {
    use super::cards::{Card, Run, render};
    let card = Card {
        cmd: "cargo test --workspace --all-targets".into(),
        run: Run::Running,
        secs: 3,
        rc: None,
        tail: vec![],
        block: Some("block:1".into()),
        gone: false,
        url: None,
    };
    for w in [40usize, 70, 110] {
        let line = render(&card, false, Some(false), w, 0).remove(0);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(
            text.trim_end().chars().count(),
            w - PAD_RIGHT as usize,
            "{w}: {text:?}"
        );
        assert!(text.trim_end().ends_with("[open]"), "{text:?}");
    }
}
