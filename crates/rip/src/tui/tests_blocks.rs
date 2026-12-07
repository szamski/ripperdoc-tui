//! The blocks of the conversation (stage B1): the user's block, the thought and tool bands that
//! open on a click, code with its label and `[Copy]`, the line under an answer, the row above the
//! prompt. Each draws into a TestBackend; `dump_the_conversation` writes the demo to
//! `$RIP_DUMP_DIR`.

use super::tests_design::ansi;
use super::tests_feel::typed;
use super::tests_look::{app, draw, ev, open, text};
use super::theme as th;
use super::*;
use ratatui::layout::Position;
use rip_proto::{Event, State};
use serde_json::json;
use std::time::{Duration, Instant};

fn evt(id: &str, seq: u64, ts: i64, kind: EventKind, payload: Value) -> Event {
    Event {
        ts,
        ..ev(id, seq, kind, payload)
    }
}

fn call(id: &str, seq: u64, name: &str, cmd: &str) -> Event {
    ev(
        id,
        seq,
        EventKind::ToolCall,
        json!({"id": format!("t{seq}"), "name": name, "input": {"command": cmd}}),
    )
}

fn done(id: &str, seq: u64, of: u64) -> Event {
    ev(
        id,
        seq,
        EventKind::ToolResult,
        json!({"id": format!("t{of}"), "content": "ok", "is_error": false}),
    )
}

fn click(a: &mut App, col: u16, row: u16) {
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

/// Click the first cell of `needle` (its lowest row on the screen).
fn click_on(a: &mut App, screen: &str, needle: &str) {
    let (row, line) = screen
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains(needle))
        .last()
        .unwrap_or_else(|| panic!("no {needle:?} on\n{screen}"));
    let col = line[..line.find(needle).unwrap()].chars().count();
    click(a, col as u16, row as u16);
}

fn shown(a: &mut App, w: u16, h: u16) -> String {
    text(&draw(a, w, h))
}

fn working(status: &str, detail: Option<&str>, secs: u64) -> chat::Act {
    chat::Act {
        status: status.into(),
        detail: detail.map(String::from),
        start: Instant::now() - Duration::from_secs(secs),
    }
}

/// A thread whose agent thought (seen live, as ripd stores no thinking) before it answered.
fn thinking_thread(a: &mut App, id: &str) {
    open(a, id, State::Idle);
    let user = evt(
        id,
        1,
        1_000,
        EventKind::UserMsg,
        json!({"text": "why is it slow"}),
    );
    a.events.insert(id.into(), vec![user.clone()]);
    a.live
        .entry(id.into())
        .or_default()
        .push("thinking", "the index is missing");
    a.live.entry(id.into()).or_default().push("text", "an");
    shown(a, 100, 24);
    a.live.remove(id);
    a.events.insert(
        id.into(),
        vec![
            user,
            ev(id, 2, EventKind::AgentText, json!({"text": "add an index"})),
        ],
    );
}

#[test]
fn the_user_block_is_raised_behind_an_accent_bar_with_padding_and_a_muted_time() {
    let (mut a, _l) = app();
    let id = "b1000001-1";
    open(&mut a, id, State::Idle);
    a.events.insert(
        id.into(),
        vec![evt(
            id,
            1,
            1_000_000,
            EventKind::UserMsg,
            json!({"text": "fix the build"}),
        )],
    );
    let screen = shown(&mut a, 100, 16);
    let rows: Vec<&str> = screen.lines().collect();
    let at = rows
        .iter()
        .position(|r| r.contains("┃  fix the build"))
        .unwrap();
    // A row of padding above and below, the bar on all three, the time at the right end.
    assert_eq!(rows[at - 1].trim(), "┃", "{screen}");
    assert_eq!(rows[at + 1].trim(), "┃", "{screen}");
    let clock = &rows[at][rows[at].len() - 5..];
    assert_eq!(clock.as_bytes()[2], b':', "{screen}");
    // Under the accent colour of the theme, apart from the dimmer bar of a message not delivered.
    let buf = draw(&mut a, 100, 16);
    let bar = buf[(2, at as u16)].fg;
    assert_eq!(bar, th::ACCENT.fg().fg.unwrap_or(bar));
    // A phone has no room for the time.
    let narrow = shown(&mut a, 45, 16);
    assert!(
        narrow.contains("┃ fix the build") && !narrow.contains(&clock.to_string()),
        "{narrow}"
    );
}

#[test]
fn a_thought_is_one_band_that_a_click_opens_and_closes() {
    let (mut a, _l) = app();
    let id = "b1000002-1";
    thinking_thread(&mut a, id);
    let screen = shown(&mut a, 100, 20);
    assert!(screen.contains("› Thought for "), "{screen}");
    assert!(
        !screen.contains("the index is missing"),
        "collapsed: {screen}"
    );
    click_on(&mut a, &screen, "› Thought for ");
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("⌄ Thought for ") && screen.contains("the index is missing"),
        "expanded: {screen}"
    );
    click_on(&mut a, &screen, "⌄ Thought for ");
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("› Thought for ") && !screen.contains("the index is missing"),
        "{screen}"
    );
}

#[test]
fn the_jump_lands_on_a_band_and_enter_opens_it() {
    let (mut a, _l) = app();
    let id = "b1000003-1";
    thinking_thread(&mut a, id);
    shown(&mut a, 100, 20);
    // Blocks from the bottom: the answer, the thought, the message.
    for _ in 0..2 {
        typed(&mut a, "[");
        shown(&mut a, 100, 20);
    }
    assert!(a.fold_at_cursor(), "the jump is on the thought band");
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let screen = shown(&mut a, 100, 20);
    assert!(screen.contains("the index is missing"), "{screen}");
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!shown(&mut a, 100, 20).contains("the index is missing"));
}

#[test]
fn a_tool_band_counts_what_ran_and_what_runs() {
    let (mut a, _l) = app();
    let id = "b1000004-1";
    open(&mut a, id, State::Running);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            call(id, 2, "Read", "a.rs"),
            done(id, 3, 2),
            call(id, 4, "Bash", "cargo test"),
        ],
    );
    a.act
        .insert(id.into(), working("tool", Some("Bash: cargo test"), 3));
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("› ⠋ Exploring 1 file, running 1 command · now: Bash cargo test"),
        "{screen}"
    );
    a.events.get_mut(id).unwrap().extend([
        done(id, 5, 4),
        call(id, 6, "Bash", "git diff"),
        done(id, 7, 6),
    ]);
    a.upsert(super::tests_look::thread(id, State::Idle, "t", 0));
    a.act.remove(id);
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("› Explored 1 file, ran 2 commands"),
        "{screen}"
    );
    // The band opens on a click: chevron down, the calls under it.
    click_on(&mut a, &screen, "› Explored");
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("⌄ Explored 1 file, ran 2 commands") && screen.contains("⏺ Bash  git diff"),
        "{screen}"
    );
}

#[test]
fn code_is_a_raised_panel_with_its_language_and_a_copy_button() {
    // The theme is per thread of the test (`scoped`), not the process's setting.
    th::scoped(th::Theme::by_name("tokyo-night").unwrap(), code_panel);
}

fn code_panel() {
    let (mut a, _l) = app();
    let id = "b1000005-1";
    open(&mut a, id, State::Idle);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "show"})),
            ev(
                id,
                2,
                EventKind::AgentText,
                json!({"text": "Here:\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n"}),
            ),
        ],
    );
    let screen = shown(&mut a, 100, 20);
    let rows: Vec<&str> = screen.lines().collect();
    let head = rows
        .iter()
        .position(|r| r.contains("rust") && r.contains("[Copy]"))
        .unwrap();
    assert!(rows[head + 1].contains("fn main()"), "{screen}");
    // The panel is a surface of its own: its rows have the raised background.
    let buf = draw(&mut a, 100, 20);
    let pad = rows[head + 1].chars().count() as u16 - 1;
    assert_eq!(
        buf[(pad.min(98), head as u16 + 1)].bg,
        th::RAISED.bg_style().bg.unwrap()
    );
    // A click on [Copy] copies the code: three lines.
    click_on(&mut a, &screen, "[Copy]");
    assert_eq!(a.status, "copied 3 lines");
}

#[test]
fn a_finished_turn_ends_in_model_duration_and_rate() {
    let (mut a, _l) = app();
    let id = "b1000006-1";
    open(&mut a, id, State::Idle);
    let usage = |out: u64| {
        Msg::Usage(
            id.into(),
            Box::new(rip_proto::Usage {
                provider: "claude".into(),
                model: Some("claude-opus-4-7".into()),
                output_tokens: out,
                ..Default::default()
            }),
        )
    };
    // The turn runs while the thread is open: its start, its tokens, its end.
    a.net(usage(100));
    a.upsert(super::tests_look::thread(id, State::Running, "t", 0));
    a.net(Msg::Activity(
        id.into(),
        Some(Box::new(Activity {
            status: "thinking".into(),
            detail: None,
            since: 0,
            now: 0,
        })),
    ));
    a.events.insert(
        id.into(),
        vec![
            evt(id, 1, 1_000, EventKind::UserMsg, json!({"text": "go"})),
            evt(id, 2, 21_000, EventKind::AgentText, json!({"text": "done"})),
            evt(
                id,
                3,
                21_000,
                EventKind::StateChanged,
                json!({"state": "idle"}),
            ),
        ],
    );
    a.net(usage(900));
    a.net(Msg::Thread(Box::new(super::tests_look::thread(
        id,
        State::Idle,
        "t",
        0,
    ))));
    a.net(usage(900));
    let screen = shown(&mut a, 100, 20);
    // 800 tokens in 20 s.
    assert!(screen.contains("opus-4.7 · 20s · 40 tok/s"), "{screen}");
}

#[test]
fn the_status_line_above_the_prompt_has_the_clock_the_tokens_and_a_stop_button() {
    let (mut a, _l) = app();
    let id = "b1000007-1";
    open(&mut a, id, State::Running);
    a.act
        .insert(id.into(), working("tool", Some("Bash: cargo test"), 48));
    a.turn_base.insert(id.into(), Some(1_000));
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            context_used: 13_300,
            ..Default::default()
        },
    );
    let screen = shown(&mut a, 100, 20);
    let rows: Vec<&str> = screen.lines().collect();
    let at = rows
        .iter()
        .position(|r| r.contains("Running cargo test… 48s"))
        .unwrap();
    let row = rows[at];
    assert!(row.trim_start().starts_with("⠋ Running"), "{row:?}");
    assert!(row.contains("12.3k") && row.ends_with("[stop]"), "{row:?}");
    assert!(
        rows[at + 1].contains('╭'),
        "directly above the prompt\n{screen}"
    );
    // [stop] is a click target, the same one the hover lights.
    let x = row
        .find("[stop]")
        .map(|i| row[..i].chars().count())
        .unwrap() as u16;
    assert_eq!(a.hit_at(Position::new(x + 1, at as u16)), Some(Hit::Stop));
    // At 40 columns the clock goes first, then the tokens: [stop] stays.
    let narrow = shown(&mut a, 40, 20);
    assert!(
        narrow.contains("Running cargo test… 48s") && narrow.contains("[stop]"),
        "{narrow}"
    );
}

/// The demo conversation of the stage, at 100 and 60 columns, as text and as ANSI, to
/// `$RIP_DUMP_DIR` (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_conversation() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    th::scoped(
        th::Theme::by_name(&std::env::var("RIP_DUMP_THEME").unwrap_or("terminal".into())).unwrap(),
        || dump(&dir),
    );
}

fn dump(dir: &str) {
    let (mut a, _l) = app();
    let id = "b1000099-1";
    open(&mut a, id, State::Idle);
    let t0 = 1_700_000_000_000;
    let user = evt(
        id,
        1,
        t0,
        EventKind::UserMsg,
        json!({"text": "why is the build slow? find the cause and fix it"}),
    );
    a.events.insert(id.into(), vec![user.clone()]);
    a.live.entry(id.into()).or_default().push(
        "thinking",
        "The index of the table is missing, every query scans it. A migration adds it.",
    );
    a.live.entry(id.into()).or_default().push("text", "x");
    shown(&mut a, 100, 30);
    a.live.remove(id);
    let events = vec![
        user,
        call(id, 2, "Read", "src/db.rs"),
        done(id, 3, 2),
        call(id, 4, "Bash", "cargo test"),
        done(id, 5, 4),
        call(id, 6, "Edit", "migrations/0007.sql"),
        done(id, 7, 6),
        evt(
            id,
            8,
            t0 + 5_000,
            EventKind::AgentText,
            json!({"text": "The query scans the whole table. A migration adds the index:\n\n```sql\nCREATE INDEX idx_events_thread ON events (thread, seq);\n```\n\nThe suite is green again."}),
        ),
        evt(
            id,
            9,
            t0 + 36_000,
            EventKind::StateChanged,
            json!({"state": "idle"}),
        ),
        evt(
            id,
            10,
            t0 + 60_000,
            EventKind::UserMsg,
            json!({"text": "ship it"}),
        ),
    ];
    a.events.insert(id.into(), events);
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-4-7".into()),
            ..Default::default()
        },
    );
    let mut all = String::new();
    let mut plain = String::new();
    for w in [100u16, 60] {
        for (label, open_all) in [("collapsed", false), ("expanded", true)] {
            if open_all {
                let keys: Vec<u64> = vec![2, super::blocks::THOUGHT_KEY | 2];
                a.groups_open.entry(id.into()).or_default().extend(keys);
            }
            let buf = draw(&mut a, w, 34);
            all.push_str(&format!("== {w} cols, {label}\n{}\n", ansi(&buf)));
            plain.push_str(&format!("== {w} cols, {label}\n{}\n\n", text(&buf)));
        }
        a.groups_open.clear();
    }
    // The same thread while the next turn runs: the status line above the prompt.
    a.upsert(super::tests_look::thread(
        id,
        State::Running,
        "fix the build",
        0,
    ));
    a.act
        .insert(id.into(), working("tool", Some("Bash: cargo test"), 48));
    a.turn_base.insert(id.into(), Some(1_000));
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-4-7".into()),
            context_used: 13_300,
            ..Default::default()
        },
    );
    for w in [100u16, 60] {
        let buf = draw(&mut a, w, 34);
        all.push_str(&format!("== {w} cols, running\n{}\n", ansi(&buf)));
        plain.push_str(&format!("== {w} cols, running\n{}\n\n", text(&buf)));
    }
    std::fs::write(format!("{dir}/conversation.ansi"), all).unwrap();
    std::fs::write(format!("{dir}/conversation.txt"), plain).unwrap();
}
