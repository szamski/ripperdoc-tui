//! Selecting text of the transcript with the mouse and copying it: the text and its gutter, a press
//! that stays a click, the selection through a scroll, Esc, and the one clipboard path.

use super::tests_feel::{app, ev, open, press, render};
use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
    style::Modifier,
};

fn mouse(a: &mut App, kind: MouseEventKind, col: usize, row: usize) {
    a.mouse_event(MouseEvent {
        kind,
        column: col as u16,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
}

fn down(a: &mut App, col: usize, row: usize) {
    mouse(a, MouseEventKind::Down(MouseButton::Left), col, row);
}

fn drag(a: &mut App, col: usize, row: usize) {
    mouse(a, MouseEventKind::Drag(MouseButton::Left), col, row);
}

fn up(a: &mut App, col: usize, row: usize) {
    mouse(a, MouseEventKind::Up(MouseButton::Left), col, row);
}

/// Where `needle` first is on the rendered screen: (cell, row).
fn find(text: &str, needle: &str) -> (usize, usize) {
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} on\n{text}"));
    (line[..line.find(needle).unwrap()].chars().count(), row)
}

/// A thread with a message and a reply of two paragraphs.
fn chat(a: &mut App, id: &str) {
    open(a, id, State::Idle);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "hello there"})),
            ev(
                id,
                2,
                EventKind::AgentText,
                json!({"text": "first line of the answer\n\nsecond paragraph here"}),
            ),
        ],
    );
}

/// The text of the cells drawn REVERSED, row by row (rows without any left out).
fn lit(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| {
            (0..w)
                .filter(|&x| buf[(x, y)].modifier.contains(Modifier::REVERSED))
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        // The `↓ ctrl+e bottom` row is drawn in reverse too.
        .filter(|r| !r.is_empty() && !r.contains("ctrl+e"))
        .collect()
}

fn osc(text: &str) -> String {
    viewer::osc52(text)
}

#[test]
fn a_drag_over_two_partial_rows_copies_them_without_the_gutter() {
    let (mut a, _l) = app();
    chat(&mut a, "5e1ec7aa-1");
    let screen = render(&mut a, 45, 20);
    // From inside the first reply row to the end of "second": the middle blank row is whole.
    let (x0, y0) = find(&screen, "line of");
    let (x1, y1) = find(&screen, "second");
    down(&mut a, x0, y0);
    drag(&mut a, x0 + 3, y0);
    drag(&mut a, x1 + 5, y1);
    up(&mut a, x1 + 5, y1);
    let want = "line of the answer\n\nsecond";
    assert_eq!(a.emit, [osc(want)]);
    assert_eq!(
        a.toast.as_ref().map(|t| t.0.as_str()),
        Some("Copied 3 lines")
    );
    assert_eq!(lit(&mut a, 45, 20), ["line of the answer", "second"]);

    // Starting on the message's row from its first cell: the bar and the padding are not copied
    // (the padding row under it and the gap before the reply are two blank rows).
    let (_, yu) = find(&screen, "hello there");
    a.emit.clear();
    down(&mut a, 1, yu);
    drag(&mut a, x1 + 5, y1);
    up(&mut a, x1 + 5, y1);
    let want = "hello there\n\n\nfirst line of the answer\n\nsecond";
    assert_eq!(a.emit, [osc(want)]);
    assert_eq!(
        a.toast.as_ref().map(|t| t.0.as_str()),
        Some("Copied 6 lines")
    );
}

#[test]
fn a_drag_upwards_copies_the_same_text() {
    let (mut a, _l) = app();
    chat(&mut a, "5e1ec7aa-2");
    let screen = render(&mut a, 45, 20);
    let (x0, y0) = find(&screen, "first");
    let (x1, y1) = find(&screen, "second");
    down(&mut a, x1 + 5, y1);
    drag(&mut a, x0, y0);
    up(&mut a, x0, y0);
    assert_eq!(
        a.emit,
        [osc("first line of the answer\n\nsecond")],
        "{screen}"
    );
}

#[test]
fn a_press_without_movement_is_a_click_and_copies_nothing() {
    let (mut a, _l) = app();
    chat(&mut a, "5e1ec7aa-3");
    let screen = render(&mut a, 45, 20);
    let (x, y) = find(&screen, "first");
    down(&mut a, x, y);
    up(&mut a, x, y);
    assert!(a.sel.is_none() && a.emit.is_empty() && a.status.is_empty());
    // Moving within the cell it began in is no move either.
    down(&mut a, x, y);
    drag(&mut a, x, y);
    up(&mut a, x, y);
    assert!(a.sel.is_none() && a.emit.is_empty());

    // A press on a tool line is the click it was (it selects the block); a drag from it selects
    // no text.
    let id = "5e1ec7aa-4";
    open(&mut a, id, State::Idle);
    let tool = |seq: u64, name: &str| {
        [
            ev(
                id,
                seq,
                EventKind::ToolCall,
                json!({"id": format!("t{seq}"), "name": name, "input": {"command": "ls"}}),
            ),
            ev(
                id,
                seq + 1,
                EventKind::ToolResult,
                json!({"id": format!("t{seq}"), "content": "ok", "is_error": false}),
            ),
        ]
    };
    let mut evs = vec![ev(id, 1, EventKind::UserMsg, json!({"text": "go"}))];
    evs.extend(tool(2, "Bash"));
    evs.extend(tool(4, "Bash"));
    evs.push(ev(id, 6, EventKind::AgentText, json!({"text": "done"})));
    a.events.insert(id.into(), evs);
    let screen = render(&mut a, 60, 20);
    let (x, y) = find(&screen, "Ran 2 commands");
    down(&mut a, x, y);
    drag(&mut a, x + 4, y);
    up(&mut a, x + 4, y);
    // The band is a button: a click selects it, a second one opens it (no text selection, nothing
    // copied).
    assert!(a.overlay.is_none() && a.sel.is_none());
    assert!(a.emit.is_empty());
    assert!(a.block_at.is_some());
    assert!(!render(&mut a, 60, 20).contains("✓ ls"));
    down(&mut a, x, y);
    up(&mut a, x, y);
    assert!(render(&mut a, 60, 20).contains("✓ ls"));
}

#[test]
fn the_selection_survives_a_scroll() {
    let (mut a, _l) = app();
    let id = "5e1ec7aa-5";
    open(&mut a, id, State::Idle);
    let mut evs = vec![];
    for i in 0..12u64 {
        evs.push(ev(
            id,
            2 * i + 1,
            EventKind::UserMsg,
            json!({"text": format!("question {i}")}),
        ));
        evs.push(ev(
            id,
            2 * i + 2,
            EventKind::AgentText,
            json!({"text": format!("reply {i} line one\n\nreply {i} line two")}),
        ));
    }
    a.events.insert(id.into(), evs);
    let screen = render(&mut a, 45, 24);
    let (x0, y0) = find(&screen, "reply 10 line one");
    let (x1, y1) = find(&screen, "reply 10 line two");
    down(&mut a, x0, y0);
    drag(&mut a, x1 + 16, y1);
    let before = lit(&mut a, 45, 24);
    assert_eq!(before, ["reply 10 line one", "reply 10 line two"]);
    // The wheel moves the text and the highlight with it, and keeps the selection.
    mouse(&mut a, MouseEventKind::ScrollUp, 5, 5);
    assert!(a.scroll > 0 && a.sel.is_some());
    assert_eq!(lit(&mut a, 45, 24), before);
    let shifted = render(&mut a, 45, 24);
    assert!(find(&shifted, "reply 10 line one").1 > y0, "{shifted}");
    // Above the transcript the view scrolls a step per drag event, and the selection reaches up.
    let was = a.scroll;
    drag(&mut a, x0, 0);
    assert_eq!(a.scroll, was + a.scroll_lines);
    up(&mut a, x0, 0);
    let text = a.toast.as_ref().map_or(String::new(), |t| t.0.clone());
    assert!(text.starts_with("Copied ") && a.emit.len() == 1, "{text}");
    let copied = String::from_utf8(
        base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            a.emit[0]
                .trim_start_matches("\x1b]52;c;")
                .trim_end_matches('\x07'),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        copied.lines().count() > 3 && copied.ends_with('r'),
        "{copied:?}"
    );
}

#[test]
fn esc_lets_go_of_the_selection_and_does_nothing_else() {
    let (mut a, _l) = app();
    let id = "5e1ec7aa-6";
    open(&mut a, id, State::Running);
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::AgentText,
            json!({"text": "some words in a row"}),
        )],
    );
    let screen = render(&mut a, 45, 20);
    let (x, y) = find(&screen, "words");
    down(&mut a, x, y);
    drag(&mut a, x + 4, y);
    up(&mut a, x + 4, y);
    assert_eq!(lit(&mut a, 45, 20), ["words"]);
    // Esc on a working thread would arm the stop, and on an idle one go home: neither now.
    press(&mut a, KeyCode::Esc);
    assert!(a.sel.is_none() && a.armed.is_none() && a.screen == Screen::Thread);
    assert!(lit(&mut a, 45, 20).is_empty());
    // Any other key lets go too, and then does what it does.
    down(&mut a, x, y);
    drag(&mut a, x + 4, y);
    up(&mut a, x + 4, y);
    press(&mut a, KeyCode::Char('a'));
    assert!(a.sel.is_none() && a.input == "a");
    // So does the next click.
    down(&mut a, x, y);
    drag(&mut a, x + 4, y);
    up(&mut a, x + 4, y);
    down(&mut a, x, y);
    assert!(a.sel.is_none());
}

#[test]
fn copy_out_emits_osc_52_and_runs_no_tool_under_test() {
    let (mut a, _l) = app();
    assert_eq!(a.copy_out("one\ntwo"), 2);
    assert_eq!(a.emit, [osc("one\ntwo")]);
    assert!(!viewer::pipe_out("never reaches a clipboard"));
}

#[test]
fn the_external_tool_is_for_a_local_session_that_did_not_opt_out() {
    let env = |set: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            set.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    };
    assert!(viewer::tool_ok(false, env(&[])));
    assert!(!viewer::tool_ok(true, env(&[])));
    assert!(!viewer::tool_ok(
        false,
        env(&[("RIPPERDOC_NO_CLIPBOARD", "1")])
    ));
    assert!(!viewer::tool_ok(
        false,
        env(&[("SSH_CONNECTION", "1.2.3.4 22 5.6.7.8 22")])
    ));
    assert!(!viewer::tool_ok(false, env(&[("SSH_TTY", "/dev/pts/1")])));
}

#[test]
fn the_text_of_rows_keeps_what_a_row_holds_after_its_gutter() {
    let rows: Vec<String> = [
        " ❯ question here",
        "   │ fn main() {",
        "   │     body();",
        "     • item",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        select::text(&rows, (0, 0), (3, 40)),
        "question here\nfn main() {\n    body();\n  • item"
    );
    // Cut inside a row: the cells are taken as they are drawn, wide ones whole.
    let wide = vec!["   日本語 text".to_string()];
    assert_eq!(select::text(&wide, (0, 3), (0, 6)), "日本");
    assert_eq!(select::text(&wide, (0, 4), (0, 4)), "");
}
