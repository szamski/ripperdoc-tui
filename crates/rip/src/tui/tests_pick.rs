//! Selecting a block of the transcript (`nav.rs`): a click selects it and frames it, a second click
//! opens it, Esc and a click on nothing let go; and the scrollbar (`feel::bar_thumb`, `ui::scrollbar`).

use super::feel::bar_thumb;
use super::tests_feel::{app, ev, open, press, render};
use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Cell,
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
};

fn click(a: &mut App, col: usize, row: usize) {
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        a.mouse_event(MouseEvent {
            kind,
            column: col as u16,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        });
    }
}

/// Where `needle` first is on a rendered screen: (cell, row).
fn find(text: &str, needle: &str) -> (usize, usize) {
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} on\n{text}"));
    (line[..line.find(needle).unwrap()].chars().count(), row)
}

/// `go`, two calls of tool `name`, `done`.
fn run(a: &mut App, id: &str, name: &str) {
    open(a, id, State::Idle);
    let tool = |seq: u64| {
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
    evs.extend(tool(2));
    evs.extend(tool(4));
    evs.push(ev(id, 6, EventKind::AgentText, json!({"text": "done"})));
    a.events.insert(id.into(), evs);
}

fn cell(text: &str, col: usize, row: usize) -> char {
    text.lines()
        .nth(row)
        .and_then(|l| l.chars().nth(col))
        .unwrap_or(' ')
}

#[test]
fn a_click_selects_a_block_and_a_second_one_opens_it() {
    let (mut a, _l) = app();
    run(&mut a, "9c1c0001-1", "Bash");
    let (w, h) = (60, 20);
    let text = render(&mut a, w, h);
    let (x, y) = find(&text, "Ran 2 commands");
    assert!(a.block_at.is_none() && cell(&text, 2, y) == ' ', "{text}");

    // The first click: the band is selected and framed (corners on the empty rows around it, the
    // sides on its own row, in the margins), and nothing opens.
    click(&mut a, x, y);
    let text = render(&mut a, w, h);
    assert!(a.block_at.is_some() && !text.contains("✓ ls"), "{text}");
    let right = w as usize - 3;
    assert_eq!(
        (cell(&text, 2, y), cell(&text, right, y)),
        ('│', '│'),
        "{text}"
    );
    assert_eq!(
        (cell(&text, 2, y - 1), cell(&text, right, y - 1)),
        ('┌', '┐'),
        "{text}"
    );
    assert_eq!(
        (cell(&text, 2, y + 1), cell(&text, right, y + 1)),
        ('└', '┘'),
        "{text}"
    );

    // The second click within the double-click time opens it; the block stays selected.
    click(&mut a, x, y);
    let text = render(&mut a, w, h);
    assert!(text.contains("✓ ls") && a.block_at.is_some(), "{text}");

    // A slow second click only selects again.
    let (x, y) = find(&text, "⌄ Ran 2 commands");
    a.last_click = Some((
        Instant::now() - Duration::from_millis(400),
        a.block_at.unwrap(),
    ));
    click(&mut a, x, y);
    assert!(render(&mut a, w, h).contains("✓ ls"));

    // A click on nothing lets go (Esc with a block selected is Home: `esc_walks_the_ladder`).
    click(&mut a, x, y);
    assert!(a.block_at.is_some());
    let text = render(&mut a, w, h);
    let (_, blank) = (0..h as usize)
        .map(|r| (0, r))
        .find(|(_, r)| *r > 1 && text.lines().nth(*r).is_some_and(str::is_empty))
        .unwrap();
    click(&mut a, 20, blank);
    assert!(a.block_at.is_none());
}

#[test]
fn a_click_on_text_selects_its_message_and_enter_opens_a_selected_tool_line() {
    let (mut a, _l) = app();
    run(&mut a, "9c1c0002-1", "Edit");
    let (w, h) = (60, 20);
    let text = render(&mut a, w, h);
    let (x, y) = find(&text, "done");
    click(&mut a, x, y);
    let text = render(&mut a, w, h);
    assert!(a.block_at.is_some() && a.sel.is_none(), "{text}");
    assert_eq!(cell(&text, 2, y), '│', "{text}");
    assert_eq!(cell(&text, 2, y - 1), '┌', "{text}");

    // Enter on a selected tool line opens the output of its turn.
    let (x, y) = find(&text, "Edited");
    click(&mut a, x, y);
    click(&mut a, x, y);
    let text = render(&mut a, w, h);
    let (x, y) = find(&text, "⏺ Edit");
    click(&mut a, x, y);
    assert!(a.overlay.is_none() && a.tool_at_cursor());
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.overlay, Some(Overlay::Viewer(_))));
}

#[test]
fn the_scrollbar_thumb_is_a_quiet_block_on_a_faint_track() {
    // 100 rows seen through 10: a thumb of one row, at the bottom while the view follows the end.
    assert_eq!(bar_thumb(100, 10, 0), (9, 1));
    assert_eq!(bar_thumb(100, 10, 90), (0, 1));
    assert_eq!(bar_thumb(20, 10, 0), (5, 5));

    let (mut a, _l) = app();
    let id = "9c1c0003-1";
    open(&mut a, id, State::Idle);
    let evs = (1..=40)
        .map(|n| {
            ev(
                id,
                n,
                EventKind::UserMsg,
                json!({"text": format!("message {n}")}),
            )
        })
        .collect();
    a.events.insert(id.into(), evs);
    let (w, h) = (60u16, 20u16);
    let col = |a: &mut App| {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h).map(|y| buf[(w - 1, y)].clone()).collect::<Vec<_>>()
    };
    theme::scoped(theme::Theme::Cyberpunk, || {
        // Following the end: a faint track, the thumb in the last row of it, fainter than at rest.
        let cells = col(&mut a);
        let (thumb, track): (Vec<_>, Vec<_>) = cells.iter().partition(|c| c.symbol() == "█");
        assert!(!thumb.is_empty() && !track.is_empty());
        let last = cells.iter().rposition(|c| c.symbol() == "█").unwrap();
        assert!(
            cells
                .get(last + 1)
                .is_none_or(|c| c.bg != theme::BAND.bg_color())
        );
        assert!(
            track
                .iter()
                .filter(|c| c.bg == theme::BAND.bg_color())
                .count()
                > 3
        );
        let rest = theme::BAND.blend(theme::HILITE, 0.4);
        assert!(
            thumb
                .iter()
                .all(|c| c.fg == rest.color() && c.bg == rest.bg_color())
        );
        // Scrolled back it is the theme's `scrollbar_fg` (HILITE), and higher; no arrows.
        a.scroll = 20;
        let up = col(&mut a);
        assert!(
            up.iter()
                .all(|c| c.symbol() != "█" || c.bg == theme::HILITE.bg_color())
        );
        assert!(up.iter().all(|c| !"▲▼↑↓".contains(c.symbol())));
        let at = |cs: &[Cell]| cs.iter().position(|c| c.symbol() == "█").unwrap();
        assert!(at(&up) < at(&cells));
    });
}

#[test]
fn the_pill_above_the_prompt_is_small_clickable_and_the_prompt_is_unfocused_while_it_shows() {
    let (mut a, _l) = app();
    let id = "9c1c0004-1";
    open(&mut a, id, State::Idle);
    let evs = (1..=40)
        .map(|n| {
            ev(
                id,
                n,
                EventKind::UserMsg,
                json!({"text": format!("message {n}")}),
            )
        })
        .collect();
    a.events.insert(id.into(), evs);
    let (w, h) = (60, 20);
    // At the end: no pill, the prompt has the keys (no placeholder).
    let text = render(&mut a, w, h);
    assert!(
        !text.contains("↓ bottom") && !text.contains("❯ message"),
        "{text}"
    );
    // Scrolled away with an empty prompt: the pill, and the prompt waits unfocused.
    a.scroll = 12;
    let text = render(&mut a, w, h);
    assert!(
        text.contains("↓ bottom") && text.contains("❯ message"),
        "{text}"
    );
    // The pill is in the middle of the transcript, not a bar across it.
    let (x, y) = find(&text, "↓ bottom");
    assert!(x > 10 && x < 40, "{x}");
    click(&mut a, x, y);
    assert_eq!(a.scroll, 0);
    let text = render(&mut a, w, h);
    assert!(!text.contains("↓ bottom"), "{text}");
    // Text in the prompt is being written, scrolled away or not: it keeps the keys.
    a.scroll = 12;
    a.input = "draft".into();
    assert!(!a.browsing());
}

/// The frame of the block at `y` (`n` rows), as (left, right) glyphs of the margins per row.
fn frame(text: &str, w: usize, y: usize, n: usize) -> Vec<(char, char)> {
    (y..y + n)
        .map(|r| (cell(text, 2, r), cell(text, w - 3, r)))
        .collect()
}

#[test]
fn an_opened_band_is_framed_with_the_rows_it_opened() {
    let (mut a, _l) = app();
    run(&mut a, "9c1c0004-1", "Bash");
    let (w, h) = (60, 20);
    let text = render(&mut a, w, h);
    let (x, y) = find(&text, "Ran 2 commands");
    click(&mut a, x, y);
    click(&mut a, x, y);
    let text = render(&mut a, w, h);
    assert!(text.contains("✓ ls"), "{text}");
    // The band and its two commands (a blank row before each) are one block: sides on all five
    // rows, a corner on each of the empty rows around it.
    let w = w as usize;
    assert_eq!(frame(&text, w, y, 5), [('│', '│'); 5], "{text}");
    assert_eq!(frame(&text, w, y - 1, 1), [('┌', '┐')], "{text}");
    assert_eq!(frame(&text, w, y + 5, 1), [('└', '┘')], "{text}");
}

#[test]
fn a_block_with_no_empty_row_beside_it_has_its_corners_on_its_own_rows() {
    let (mut a, _l) = app();
    let id = "9c1c0005-1";
    open(&mut a, id, State::Idle);
    let call = |seq: u64, call_id: &str, name: &str, parent: Option<&str>| {
        let mut p =
            json!({"id": call_id, "name": name, "input": {"command": "ls", "description": "Map"}});
        if let Some(parent) = parent {
            p["parent"] = parent.into();
        }
        if name == "Agent" {
            p["subagent"] = json!(true);
        }
        ev(id, seq, EventKind::ToolCall, p)
    };
    let result = |seq: u64, of: &str| {
        ev(
            id,
            seq,
            EventKind::ToolResult,
            json!({"id": of, "content": "ok", "is_error": false}),
        )
    };
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            call(2, "b1", "Bash", None),
            result(3, "b1"),
            call(4, "ag", "Agent", None),
            call(5, "c1", "Grep", Some("ag")),
            call(6, "c2", "Read", Some("ag")),
            result(7, "ag"),
            ev(id, 8, EventKind::AgentText, json!({"text": "done"})),
        ],
    );
    a.tools_open = true;
    let (w, h) = (60, 20);
    let text = render(&mut a, w, h);
    // The subagent's line and its two tools sit directly under the band's own rows.
    let (x, y) = find(&text, "Map");
    let y = text
        .lines()
        .enumerate()
        .skip(y)
        .find(|(_, l)| l.contains("Map") && !l.contains("Bash"))
        .map_or(y, |(r, _)| r);
    click(&mut a, x + 2, y);
    let text = render(&mut a, w, h);
    let w = w as usize;
    assert_eq!(
        frame(&text, w, y, 3),
        [('┌', '┐'), ('│', '│'), ('└', '┘')],
        "{text}"
    );
}

#[test]
fn a_wrapped_message_is_framed_on_every_row() {
    let (mut a, _l) = app();
    let id = "9c1c0006-1";
    open(&mut a, id, State::Idle);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            ev(
                id,
                2,
                EventKind::AgentText,
                json!({"text": "this answer is long enough to wrap over three rows of a narrow terminal, which is what it does when a line is longer than the room it has, and then some more words", "whole": true}),
            ),
        ],
    );
    let (w, h) = (60, 20);
    let text = render(&mut a, w, h);
    let (x, y) = find(&text, "this answer");
    click(&mut a, x, y);
    let text = render(&mut a, w, h);
    let rows = text
        .lines()
        .skip(y)
        .take_while(|l| l.chars().any(char::is_alphabetic))
        .count();
    assert!(rows >= 3, "{text}");
    let w = w as usize;
    let mut want = vec![('│', '│'); rows];
    assert_eq!(frame(&text, w, y, rows), want, "{text}");
    want = vec![('┌', '┐')];
    assert_eq!(frame(&text, w, y - 1, 1), want, "{text}");
    assert_eq!(frame(&text, w, y + rows, 1), [('└', '┘')], "{text}");
}
