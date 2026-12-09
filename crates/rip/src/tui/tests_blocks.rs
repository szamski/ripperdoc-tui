//! The blocks of the conversation (stage B1): the user's block, the thought and tool bands that
//! open on a click, code with its label and `[Copy]`, the line under an answer, the row above the
//! prompt. Each draws into a TestBackend; `dump_the_conversation` writes the demo to
//! `$RIP_DUMP_DIR`.

use super::tests_design::ansi;
use super::tests_feel::typed;
use super::tests_look::{app, draw, ev, open, text};
use super::theme as th;
use super::*;
use ratatui::{layout::Position, style::Color};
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

/// Two clicks: what opens a band (the first one selects it).
fn double_click_on(a: &mut App, screen: &str, needle: &str) {
    click_on(a, screen, needle);
    click_on(a, screen, needle);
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
fn the_user_block_is_one_raised_row_behind_an_accent_bar() {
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
        .position(|r| r.contains("▍ fix the build"))
        .unwrap();
    // One row of text: no padding row above or below it, and no time (the design has none).
    assert!(
        !rows[at - 1].contains('▍') && !rows[at + 1].contains('▍'),
        "{screen}"
    );
    assert!(rows[at].trim_end().ends_with("fix the build"), "{screen}");
    // Under the accent colour of the theme, apart from the dimmer bar of a message not delivered.
    let buf = draw(&mut a, 100, 16);
    let bar = buf[(3, at as u16)].fg;
    assert_eq!(bar, th::ACCENT.fg().fg.unwrap_or(bar)); // On a surface it has half a row of padding above and below (the bar stops at the text); the
    // terminal theme, with no surface of its own, has no half rows.
    assert!(!screen.contains('▄') && !screen.contains('▀'), "{screen}");
    let on = th::scoped(th::Theme::Ripperdoc, || text(&draw(&mut a, 100, 16)));
    let rows: Vec<&str> = on.lines().collect();
    let at = rows.iter().position(|r| r.contains("▍ fix")).unwrap();
    assert!(
        rows[at - 1].contains("▄▄▄▄") && rows[at + 1].contains("▀▀▀▀"),
        "{on}"
    );
    assert!(
        !rows[at - 1].contains('▍') && !rows[at + 1].contains('▍'),
        "{on}"
    );
}

/// The `terminal` theme with `reported` as the background the terminal told: the screen of a
/// thread with one message, and the cells (the message, the ground below it) with their colours.
fn terminal_message(reported: Option<th::Rgb>) -> (String, ratatui::buffer::Buffer, usize) {
    let (mut a, _l) = app();
    let id = "b1000098-1";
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
    th::scoped(th::Theme::Terminal, || {
        th::with_reported_bg(reported, || {
            let buf = draw(&mut a, 100, 16);
            let screen = text(&buf);
            let at = screen
                .lines()
                .position(|r| r.contains("▍ fix the build"))
                .unwrap();
            (screen, buf, at)
        })
    })
}

#[test]
fn in_the_terminal_theme_the_message_stands_out_by_a_fill_derived_from_the_reported_background() {
    let ground = |buf: &ratatui::buffer::Buffer, at: usize| buf[(60, at as u16 + 5)].bg;
    let dark = th::Rgb(0x0d, 0x11, 0x17);
    let (screen, buf, at) = terminal_message(Some(dark));
    let fill = buf[(60, at as u16)].bg;
    assert_ne!(fill, Color::Reset, "{screen}");
    assert_eq!(
        ground(&buf, at),
        Color::Reset,
        "the ground stays the terminal's: {screen}"
    );
    // The one row of the message is on it to the right edge, the rows around it are not.
    assert_eq!(buf[(90, at as u16)].bg, fill, "row {at}\n{screen}");
    for row in [at - 1, at + 1] {
        assert_ne!(buf[(90, row as u16)].bg, fill, "row {row}\n{screen}");
    }
    assert!(
        screen.contains("▍ fix the build"),
        "the bar stays: {screen}"
    );
    if let Color::Rgb(r, g, b) = fill {
        assert!(
            r > 0x0d && g > 0x11 && b > 0x17,
            "lighter than the ground: {fill:?}"
        );
    }
    // A light ground gets a darker fill.
    let light = th::Rgb(0xfa, 0xf8, 0xf5);
    let (screen, buf, at) = terminal_message(Some(light));
    let fill = buf[(60, at as u16)].bg;
    assert_ne!(fill, Color::Reset, "{screen}");
    if let Color::Rgb(r, g, b) = fill {
        assert!(
            r < 0xfa && g < 0xf8 && b < 0xf5,
            "darker than the ground: {fill:?}"
        );
    }
}

#[test]
fn in_the_terminal_theme_without_an_answer_the_message_has_no_fill_but_keeps_its_bar() {
    let (screen, buf, at) = terminal_message(None);
    for (x, row) in [(60, at), (90, at + 1), (90, at - 1)] {
        assert_eq!(buf[(x, row as u16)].bg, Color::Reset, "{screen}");
    }
    let rows: Vec<&str> = screen.lines().collect();
    assert!(rows[at].contains("▍ fix the build"), "{screen}");
    assert!(rows[at + 1].trim().is_empty(), "{screen}");
}

/// Writes the message in `terminal` with a dark reported ground, a light one and none to
/// `$RIP_DUMP_DIR` (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_terminal_message() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bg) in [
        ("dark-0d1117", Some(th::Rgb(0x0d, 0x11, 0x17))),
        ("light-faf8f5", Some(th::Rgb(0xfa, 0xf8, 0xf5))),
        ("no-reply", None),
    ] {
        let (_, buf, _) = terminal_message(bg);
        let path = std::path::Path::new(&dir).join(format!("terminal-message-{name}.ansi.txt"));
        std::fs::write(path, ansi(&buf)).unwrap();
    }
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
    double_click_on(&mut a, &screen, "› Thought for ");
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("⌄ Thought for ") && screen.contains("the index is missing"),
        "expanded: {screen}"
    );
    double_click_on(&mut a, &screen, "⌄ Thought for ");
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
        screen.contains("› Explored 1 file, ran 1 command · now: cargo test"),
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
    double_click_on(&mut a, &screen, "› Explored");
    let screen = shown(&mut a, 100, 20);
    assert!(
        screen.contains("⌄ Explored 1 file, ran 2 commands") && screen.contains("✓ git diff"),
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
    assert_eq!(
        a.toast.as_ref().map(|t| t.0.as_str()),
        Some("Copied 3 lines")
    );
    assert!(a.status.is_empty(), "a copy is no error: {}", a.status);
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

/// A real-looking usage of a thread: most of the context is cache read, little is output.
fn used(output: u64, turns: u64) -> rip_proto::Usage {
    rip_proto::Usage {
        provider: "claude".into(),
        model: Some("claude-opus-4-7".into()),
        input_tokens: 3 * turns,
        output_tokens: output,
        cache_read_tokens: 1_200_000 * turns,
        cache_write_tokens: 40_000 * turns,
        context_used: 146_000,
        ..Default::default()
    }
}

/// The screen after a turn of 9 s that came after `prior` earlier turns of the thread, when the
/// thread's usage was `before` as the turn began and `after` once it was over.
fn nine_second_turn(
    prior: u64,
    before: Option<rip_proto::Usage>,
    after: rip_proto::Usage,
) -> String {
    let (mut a, _l) = app();
    let id = "b1000099-1";
    open(&mut a, id, State::Idle);
    let mut evs = vec![];
    for n in 0..prior {
        let seq = evs.len() as u64 + 1;
        evs.push(evt(
            id,
            seq,
            1_000 + n as i64,
            EventKind::UserMsg,
            json!({"text": "old"}),
        ));
        evs.push(evt(
            id,
            seq + 1,
            2_000 + n as i64,
            EventKind::StateChanged,
            json!({"state": "idle"}),
        ));
    }
    let seq = evs.len() as u64 + 1;
    evs.push(evt(
        id,
        seq,
        100_000,
        EventKind::UserMsg,
        json!({"text": "go"}),
    ));
    evs.push(evt(
        id,
        seq + 1,
        109_000,
        EventKind::AgentText,
        json!({"text": "done"}),
    ));
    evs.push(evt(
        id,
        seq + 2,
        109_000,
        EventKind::StateChanged,
        json!({"state": "idle"}),
    ));
    a.events.insert(id.into(), evs);
    if let Some(u) = before {
        a.net(Msg::Usage(id.into(), Box::new(u)));
    }
    a.upsert(super::tests_look::thread(id, State::Running, "t", 0));
    let act = Activity {
        status: "thinking".into(),
        detail: None,
        since: 0,
        now: 0,
    };
    a.net(Msg::Activity(id.into(), Some(Box::new(act))));
    a.net(Msg::Usage(id.into(), Box::new(after.clone())));
    a.net(Msg::Thread(Box::new(super::tests_look::thread(
        id,
        State::Idle,
        "t",
        0,
    ))));
    a.net(Msg::Usage(id.into(), Box::new(after)));
    shown(&mut a, 100, 20)
}

#[test]
fn the_rate_is_the_output_of_the_turn_over_its_time_whatever_the_cache_read() {
    // 450 output tokens in 9 s; 1.2M tokens were read from the cache and must not count.
    let screen = nine_second_turn(1, Some(used(5_000, 1)), used(5_450, 2));
    assert!(screen.contains("opus-4.7 · 9s · 50 tok/s"), "{screen}");
    // The first turn of a thread that had no usage yet: its whole output is the turn's.
    let screen = nine_second_turn(0, None, used(450, 1));
    assert!(screen.contains("opus-4.7 · 9s · 50 tok/s"), "{screen}");
}

#[test]
fn without_the_usage_the_turn_began_with_there_is_no_rate_rather_than_the_threads_total() {
    // Earlier turns exist but their usage had not come: 90k output over 9 s would read 10000 tok/s.
    let screen = nine_second_turn(3, None, used(90_000, 4));
    assert!(screen.contains("opus-4.7 · 9s"), "{screen}");
    assert!(!screen.contains("tok/s"), "{screen}");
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
        .position(|r| r.contains("Running cargo test · 48s"))
        .unwrap();
    let row = rows[at];
    assert!(row.trim_start().starts_with("⠋ Running"), "{row:?}");
    assert!(
        row.contains("12.3k") && row.ends_with("[esc] stop"),
        "{row:?}"
    );
    assert!(
        rows[at + 1].contains('╭'),
        "directly above the prompt\n{screen}"
    );
    // [esc] stop is a click target, the same one the hover lights.
    let x = row
        .find("[esc] stop")
        .map(|i| row[..i].chars().count())
        .unwrap() as u16;
    assert_eq!(a.hit_at(Position::new(x + 1, at as u16)), Some(Hit::Stop));
    // At 40 columns the clock goes first, then the tokens: [esc] stop stays.
    let narrow = shown(&mut a, 40, 20);
    assert!(
        narrow.contains("Running cargo test · 48s") && narrow.contains("[esc] stop"),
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

#[test]
fn what_ripd_writes_into_a_thread_is_a_muted_system_line_never_the_persons_bar() {
    let (mut a, _l) = app();
    let id = "b1000077-1";
    open(&mut a, id, State::Idle);
    let brief = format!(
        "{}p\", run by ripd.\n\nSTANDING\n(none)\n\nTASK\nship it\n",
        rip_proto::orch::COORDINATOR_PROMPT
    );
    let msgs = [
        (1, brief.as_str()),
        (2, "[ripd] inbox: 1 new"),
        (3, "fix the build"),
    ];
    a.events.insert(
        id.into(),
        msgs.iter()
            .map(|(n, t)| evt(id, *n, 1_000_000, EventKind::UserMsg, json!({ "text": t })))
            .collect(),
    );
    let screen = shown(&mut a, 100, 24);
    let row = |s: &str, needle: &str| s.lines().find(|l| l.contains(needle)).unwrap().to_string();
    // The notice is one muted line, the brief a closed band; only the person's message has the bar.
    assert!(
        !row(&screen, "ripd · inbox: 1 new").contains('▍'),
        "{screen}"
    );
    assert!(
        !row(&screen, "Brief · coordinator").contains('▍'),
        "{screen}"
    );
    assert!(
        !screen.contains("STANDING") && !screen.contains("[ripd]"),
        "{screen}"
    );
    assert!(screen.contains("▍ fix the build"), "{screen}");
    // The row of the message and the brand of the header: nothing else wears a bar.
    assert_eq!(screen.matches('▍').count(), 2, "{screen}");
    // The band opens on a click, its text behind a dim bar of its own.
    double_click_on(&mut a, &screen, "› Brief · coordinator");
    let screen = shown(&mut a, 100, 24);
    assert!(
        screen.contains("STANDING") && screen.contains("ship it"),
        "{screen}"
    );
    assert!(
        !row(&screen, "Brief · coordinator").contains('▍'),
        "{screen}"
    );
    // The muted line is muted: not the text colour of the person's message.
    let buf = draw(&mut a, 100, 24);
    let y = screen
        .lines()
        .position(|l| l.contains("ripd · inbox"))
        .unwrap();
    let x = screen.lines().nth(y).unwrap().find("ripd").unwrap();
    assert_eq!(
        buf[(x as u16, y as u16)].fg,
        th::MUTED.fg().fg.unwrap_or_default()
    );
}

#[test]
fn sent_steering_and_queued_messages_look_different() {
    use super::blocks::{Delivery, user_block};
    let bar = |steer, d| {
        let l = user_block("go", &[], 60, steer, d);
        let bar = l
            .iter()
            .find_map(|l| l.spans.first().map(|s| s.style.fg))
            .unwrap();
        (bar, l.iter().map(|l| l.to_string()).collect::<Vec<_>>())
    };
    let (sent, rows) = bar(false, Delivery::Sent);
    assert!(
        rows.iter()
            .all(|r| !r.contains("steering") && !r.contains("queued"))
    );
    let (steer, rows) = bar(true, Delivery::Steer);
    assert!(
        rows.iter().any(|r| r.contains("↪ go")) && rows.iter().any(|r| r.contains("steering ·"))
    );
    let (queued, rows) = bar(false, Delivery::Queued);
    assert!(rows.iter().any(|r| r.contains("queued ·")), "{rows:?}");
    // A steer is on its way into the turn: the accent bar of a sent message. A queued one waits:
    // the dim bar.
    assert_eq!(steer, sent);
    assert_ne!(queued, sent);
    assert_eq!(queued, Some(th::BAR.color()));
}

#[test]
fn a_copy_is_a_toast_under_the_prompt_not_an_error_in_its_place() {
    let (mut a, _l) = app();
    let id = "b1000042-1";
    open(&mut a, id, State::Idle);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "show"})),
            ev(
                id,
                2,
                EventKind::AgentText,
                json!({"text": "```sh\nls\npwd\n```"}),
            ),
        ],
    );
    let screen = shown(&mut a, 100, 20);
    click_on(&mut a, &screen, "[Copy]");
    assert!(a.status.is_empty());
    let screen = shown(&mut a, 100, 20);
    let foot = screen.lines().last().unwrap();
    assert!(foot.trim_end().ends_with("✓ Copied 2 lines"), "{foot}");
    // Neutral news: the OK colour, never the error one.
    let buf = draw(&mut a, 100, 20);
    let x = foot.chars().position(|c| c == '✓').unwrap() as u16;
    assert_ne!(buf[(x, 19)].fg, th::ERROR.color());
    // It goes by itself and the row goes with it.
    a.toast = a
        .toast
        .take()
        .map(|(t, at)| (t, at - Duration::from_secs(3)));
    assert!(a.expire() && a.toast.is_none());
    let foot = shown(&mut a, 100, 20);
    assert!(!foot.contains("Copied"), "{foot}");
    assert!(
        foot.lines().last().unwrap().trim_start().starts_with('╰'),
        "{foot}"
    );
}
