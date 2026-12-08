//! Edits in the conversation: the diff under an `Edit`, `MultiEdit` or `Write` call, and the fold
//! of a long one. Each draws the thread into a TestBackend and reads the text.

use super::edits::{self, Edit};
use super::tests_look::{app, draw, ev, open, text};
use super::*;
use rip_proto::{Event, State};
use serde_json::json;

const ID: &str = "e1000001-1";

/// The call and its result are the last of the turn: the group still grows, so the diff is shown
/// (a finished turn is its band alone).
fn thread(a: &mut App, call: Value, result: &str) {
    open(a, ID, State::Idle);
    a.events.insert(
        ID.into(),
        vec![
            ev(ID, 1, EventKind::UserMsg, json!({"text": "fix it"})),
            ev(ID, 2, EventKind::ToolCall, call),
            ev(
                ID,
                3,
                EventKind::ToolResult,
                json!({"id": "t1", "content": result, "is_error": false}),
            ),
        ],
    );
}

fn screen(a: &mut App) -> String {
    text(&draw(a, 100, 30))
}

/// Click the first cell of `needle` on the screen.
fn click_on(a: &mut App, screen: &str, needle: &str) {
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} on\n{screen}"));
    let col = line[..line.find(needle).unwrap()].chars().count();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col as u16,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
}

fn edit_call(name: &str, input: Value) -> Value {
    json!({"id": "t1", "name": name, "input": input})
}

#[test]
fn an_edit_shows_its_diff_numbered_from_the_snippet_of_the_result() {
    let (mut a, _l) = app();
    thread(
        &mut a,
        edit_call(
            "Edit",
            json!({"file_path": "src/a.rs", "old_string": "let x = 1;\nlet y = 2;", "new_string": "let x = 1;\nlet y = 3;"}),
        ),
        "The file src/a.rs has been updated. Here's the result of running `cat -n` on a snippet:\n     4\tlet x = 1;\n     5\tlet y = 3;\n",
    );
    let s = screen(&mut a);
    assert!(s.contains("Edit src/a.rs +1 -1"), "{s}");
    assert!(s.contains("4   let x = 1;"), "{s}");
    assert!(s.contains("5 - let y = 2;"), "{s}");
    assert!(s.contains("5 + let y = 3;"), "{s}");
    // The diff is the result: no `↳ Updated` line next to it.
    assert!(!s.contains("↳"), "{s}");
}

#[test]
fn the_result_of_the_current_claude_cli_has_no_snippet_so_the_diff_has_no_numbers() {
    // What ripd stores for an `Edit` of the Claude CLI: one line, as read from its events.
    let (mut a, _l) = app();
    thread(
        &mut a,
        edit_call(
            "Edit",
            json!({"file_path": "src/a.rs", "old_string": "let y = 2;", "new_string": "let y = 3;"}),
        ),
        "The file src/a.rs has been updated successfully.",
    );
    let s = screen(&mut a);
    assert!(s.contains("Edit src/a.rs +1 -1"), "{s}");
    assert!(
        s.contains("- let y = 2;") && s.contains("+ let y = 3;"),
        "{s}"
    );
    assert!(!s.contains("5 - let"), "{s}");
}

#[test]
fn a_multiedit_shows_each_hunk_apart_and_no_numbers_it_does_not_know() {
    let (mut a, _l) = app();
    thread(
        &mut a,
        edit_call(
            "MultiEdit",
            json!({"file_path": "src/b.rs", "edits": [
                {"old_string": "alpha", "new_string": "ALPHA"},
                {"old_string": "beta\ngamma", "new_string": "beta"},
            ]}),
        ),
        "Applied 2 edits to src/b.rs",
    );
    let s = screen(&mut a);
    assert!(s.contains("Edit src/b.rs · 2 edits +1 -2"), "{s}");
    let rows: Vec<&str> = s.lines().map(str::trim_end).collect();
    let at = rows.iter().position(|r| r.contains("- alpha")).expect(&s);
    assert!(rows[at + 1].contains("+ ALPHA"), "{s}");
    assert!(rows[at + 2].trim() == "⋯", "{s}");
    assert!(rows[at + 3].contains("  beta"), "{s}");
    assert!(rows[at + 4].contains("- gamma"), "{s}");
}

#[test]
fn a_write_shows_its_content_as_added_from_line_one() {
    let (mut a, _l) = app();
    thread(
        &mut a,
        edit_call(
            "Write",
            json!({"file_path": "notes.md", "content": "# Notes\n\nfirst\n"}),
        ),
        "File created successfully at: notes.md",
    );
    let s = screen(&mut a);
    assert!(s.contains("Write notes.md +3 -0"), "{s}");
    assert!(s.contains("1 + # Notes"), "{s}");
    assert!(s.contains("3 + first"), "{s}");
}

#[test]
fn an_edit_that_failed_is_not_a_diff() {
    let (mut a, _l) = app();
    thread(
        &mut a,
        edit_call(
            "Edit",
            json!({"file_path": "src/a.rs", "old_string": "x", "new_string": "y"}),
        ),
        "x",
    );
    a.events.get_mut(ID).unwrap()[2].payload["is_error"] = json!(true);
    a.events.get_mut(ID).unwrap()[2].payload["content"] = json!("String not found");
    let s = screen(&mut a);
    assert!(!s.contains("+1 -1"), "{s}");
}

fn long_write() -> Value {
    let body: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    edit_call("Write", json!({"file_path": "big.txt", "content": body}))
}

#[test]
fn a_long_diff_is_cut_and_opens_on_a_click_on_its_band() {
    let (mut a, _l) = app();
    thread(&mut a, long_write(), "File created successfully");
    let s = screen(&mut a);
    assert!(s.contains("Write big.txt +30 -0"), "{s}");
    assert!(s.contains("10 + line 10"), "{s}");
    assert!(!s.contains("11 + line 11"), "{s}");
    assert!(s.contains("⋯ 20 more lines"), "{s}");
    // The first click selects the block, the second opens it.
    click_on(&mut a, &s, "Write big.txt");
    let s = screen(&mut a);
    click_on(&mut a, &s, "Write big.txt");
    let s = screen(&mut a);
    assert!(s.contains("30 + line 30"), "{s}");
    assert!(!s.contains("more line"), "{s}");
}

#[test]
fn a_short_diff_folds_to_its_band() {
    let (mut a, _l) = app();
    thread(
        &mut a,
        edit_call(
            "Write",
            json!({"file_path": "n.txt", "content": "one\ntwo\n"}),
        ),
        "ok",
    );
    let s = screen(&mut a);
    assert!(s.contains("2 + two"), "{s}");
    click_on(&mut a, &s, "Write n.txt");
    let s = screen(&mut a);
    click_on(&mut a, &s, "Write n.txt");
    let s = screen(&mut a);
    assert!(s.contains("Write n.txt +2 -0"), "{s}");
    assert!(!s.contains("2 + two"), "{s}");
}

#[test]
fn an_acp_diff_in_the_result_is_the_edit() {
    let ev = |content: Value| -> Vec<Event> {
        vec![
            ev(
                ID,
                1,
                EventKind::ToolCall,
                json!({"id": "t1", "name": "Edit f.rs", "input": {}}),
            ),
            ev(
                ID,
                2,
                EventKind::ToolResult,
                json!({"id": "t1", "content": content, "is_error": false}),
            ),
        ]
    };
    let one = json!([{"type": "diff", "path": "f.rs", "oldText": "a\nb\n", "newText": "a\nc\n", "_meta": {"new_line": 7}}]);
    let got = edits::build(&ev(one)).remove("t1").unwrap();
    assert_eq!(
        got,
        Edit {
            verb: "Edit",
            path: "f.rs".into(),
            hunks: vec![("a\nb\n".into(), "a\nc\n".into())],
            start: Some(7),
        }
    );
    // Two files in one call: not told apart, so no block.
    let two = json!([
        {"type": "diff", "path": "f.rs", "oldText": "a", "newText": "b"},
        {"type": "diff", "path": "g.rs", "oldText": "a", "newText": "b"},
    ]);
    assert!(edits::build(&ev(two)).is_empty());
}

#[test]
fn context_far_from_a_change_is_a_gap() {
    let old: String = (1..=20).map(|n| format!("l{n}\n")).collect();
    let new = old.replace("l10\n", "ten\n");
    let shown = diff::inline(&[(old, new)], Some(1), 60);
    let rows: Vec<String> = shown
        .rows
        .iter()
        .map(|r| {
            r.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect();
    assert_eq!(rows.len(), 1 + 3 + 2 + 3 + 1, "{rows:#?}");
    assert!(rows[0].contains("⋯ 6 unchanged lines"), "{rows:#?}");
    assert!(rows[4].contains("10 - l10"), "{rows:#?}");
    assert!(rows[5].contains("10 + ten"), "{rows:#?}");
    assert!(rows[9].contains("⋯ 7 unchanged lines"), "{rows:#?}");
}
