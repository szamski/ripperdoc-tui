//! A child thread's report to its creator (`[ripd] thread ID (TITLE) finished:` + the answer) is a
//! row of the conversation, not a message of the person: folded, openable, grouped when many, and
//! with no `queued · click to steer` line under it while it waits.

use super::tests_feel::{app, ev, open, render, thread};
use super::*;
use rip_proto::{QueueState, Queued};
use serde_json::json;

const KID: &str = "a40dada1-32fb-4cdf-90b6-e09a99e8958c";

fn report(title: &str, what: &str, body: &str) -> String {
    format!("[ripd] thread {KID} ({title}) {what}:\n{body}")
}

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

fn parent(texts: &[String]) -> (App, std::os::unix::net::UnixListener) {
    let (mut a, l) = app();
    let id = "9a7e0001-1";
    open(&mut a, id, State::Idle);
    let mut evs = vec![ev(
        id,
        1,
        EventKind::UserMsg,
        json!({"text": "look into the configs"}),
    )];
    evs.extend(
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| ev(id, 2 + i as u64, EventKind::UserMsg, json!({"text": t}))),
    );
    a.events.insert(id.into(), evs);
    (a, l)
}

#[test]
fn a_report_is_one_folded_row_that_opens_on_a_click() {
    let (mut a, _l) = parent(&[report(
        "Check the config notes",
        "finished",
        "Nothing to report.",
    )]);
    let text = render(&mut a, 100, 24);
    assert!(
        text.contains("› ✓ Check the config notes · finished"),
        "{text}"
    );
    assert!(text.contains("[open]"), "{text}");
    assert!(!text.contains("[ripd]") && !text.contains(KID), "{text}");
    assert!(!text.contains("Nothing to report."), "folded\n{text}");
    // The first click selects the block, the second opens it.
    click_on(&mut a, &text, "Check the config notes");
    click_on(&mut a, &text, "Check the config notes");
    let text = render(&mut a, 100, 24);
    assert!(text.contains("⌄ ✓ Check the config notes"), "{text}");
    assert!(text.contains("Nothing to report."), "{text}");
}

#[test]
fn a_failed_report_says_so_and_a_titleless_one_shows_the_short_id() {
    let (mut a, _l) = parent(&[
        report("", "failed", "error: boom"),
        "[ripd] thread mini/abcdef123456 (build it) finished:".into(),
    ]);
    let text = render(&mut a, 100, 24);
    assert!(text.contains("› ✕ a40dada1 · failed"), "{text}");
    // Nothing to read behind a report with no text: a row, no chevron.
    assert!(text.contains("↳ ✓ build it · finished"), "{text}");
}

#[test]
fn open_goes_to_the_thread_that_reported() {
    let (mut a, _l) = parent(&[report("Check the config notes", "finished", "ok")]);
    a.upsert(thread(KID, State::Idle));
    let text = render(&mut a, 100, 24);
    click_on(&mut a, &text, "[open]");
    assert_eq!(a.current.as_deref(), Some(KID));
    // A thread that is gone is said so, and nothing moves.
    let (mut a, _l) = parent(&[report("Check the config notes", "finished", "ok")]);
    let text = render(&mut a, 100, 24);
    click_on(&mut a, &text, "[open]");
    assert_eq!(a.current.as_deref(), Some("9a7e0001-1"));
    assert!(a.status.contains("not in the list"), "{}", a.status);
}

#[test]
fn more_than_three_reports_in_a_row_are_one_row_that_opens() {
    let texts: Vec<String> = (1..=5)
        .map(|i| {
            let what = if i == 2 { "failed" } else { "finished" };
            report(&format!("Unit {i}"), what, "text")
        })
        .collect();
    let (mut a, _l) = parent(&texts);
    let text = render(&mut a, 100, 24);
    assert!(text.contains("› 5 threads reported · 1 failed"), "{text}");
    assert!(!text.contains("Unit 3"), "{text}");
    click_on(&mut a, &text, "5 threads reported");
    click_on(&mut a, &text, "5 threads reported");
    let text = render(&mut a, 100, 24);
    assert!(text.contains("⌄ 5 threads reported"), "{text}");
    assert!(text.contains("Unit 1") && text.contains("Unit 5"), "{text}");
    // Three are shown as they are.
    let (mut a, _l) = parent(&texts[..3]);
    let text = render(&mut a, 100, 24);
    assert!(text.contains("Unit 1") && text.contains("Unit 3"), "{text}");
    assert!(!text.contains("threads reported"), "{text}");
}

#[test]
fn queued_reports_are_rows_without_the_steer_line() {
    let (mut a, _l) = parent(&[]);
    let q = |id, text: String| Queued {
        id,
        text,
        attachments: vec![],
    };
    a.queue.insert(
        "9a7e0001-1".into(),
        QueueState {
            items: vec![
                q(1, report("Unit 1", "finished", "text")),
                q(2, report("Unit 2", "finished", "text")),
                q(3, "and then this".into()),
            ],
            paused: false,
        },
    );
    let text = render(&mut a, 100, 30);
    assert!(text.contains("↳ ✓ Unit 1 · finished · queued"), "{text}");
    assert!(text.contains("↳ ✓ Unit 2 · finished · queued"), "{text}");
    // The person's own message waits as before: one steer line, not three.
    assert_eq!(text.matches("click to steer").count(), 1, "{text}");
    // Many of them are one row.
    let items = (1..=6)
        .map(|i| q(i, report(&format!("Unit {i}"), "finished", "text")))
        .collect();
    a.queue.insert(
        "9a7e0001-1".into(),
        QueueState {
            items,
            paused: false,
        },
    );
    let text = render(&mut a, 100, 30);
    assert!(text.contains("› 6 threads reported"), "{text}");
    assert!(
        !text.contains("click to steer") && !text.contains("Unit 4"),
        "{text}"
    );
}

#[test]
fn reports_joined_into_one_message_are_a_row_each() {
    let joined = [
        report("Unit 1", "finished", "text one"),
        report("Unit 2", "failed", "error: x"),
        report("Unit 3", "finished", ""),
    ]
    .join("\n\n");
    let (mut a, _l) = parent(std::slice::from_ref(&joined));
    let text = render(&mut a, 100, 24);
    assert!(text.contains("› ✓ Unit 1 · finished"), "{text}");
    assert!(text.contains("› ✕ Unit 2 · failed"), "{text}");
    assert!(text.contains("↳ ✓ Unit 3 · finished"), "{text}");
    assert!(
        !text.contains("[ripd]") && !text.contains("text one"),
        "{text}"
    );
    // The second opens on its own, the first stays folded.
    click_on(&mut a, &text, "Unit 2");
    click_on(&mut a, &text, "Unit 2");
    let text = render(&mut a, 100, 24);
    assert!(
        text.contains("error: x") && !text.contains("text one"),
        "{text}"
    );
    // Waiting in the queue, the same message is a queued row each, and more than three fold.
    let (mut a, _l) = parent(&[]);
    let queue = |text: String| QueueState {
        items: vec![Queued {
            id: 1,
            text,
            attachments: vec![],
        }],
        paused: false,
    };
    a.queue.insert("9a7e0001-1".into(), queue(joined));
    let text = render(&mut a, 100, 30);
    assert!(text.contains("↳ ✓ Unit 1 · finished · queued"), "{text}");
    assert!(text.contains("↳ ✕ Unit 2 · failed · queued"), "{text}");
    let many: Vec<_> = (1..=5)
        .map(|i| report(&format!("Unit {i}"), "finished", "t"))
        .collect();
    a.queue
        .insert("9a7e0001-1".into(), queue(many.join("\n\n")));
    let text = render(&mut a, 100, 30);
    assert!(text.contains("› 5 threads reported"), "{text}");
}
