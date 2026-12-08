//! The conversation screens of the Figma file (01 Home, 02 idle conversation, 04 command cards and
//! inline edits, 16 child-thread reports and the `↓ bottom` pill, 17 a narrow terminal): what each
//! says in text, and `dump_the_conversation_screens` writing them as ANSI to `$RIP_DUMP_DIR`.

use super::{
    tests_design::ansi,
    tests_look::{app, draw, ev, text, thread},
    theme as th, *,
};
use ratatui::buffer::Buffer;
use std::{os::unix::net::UnixListener, path::Path};

const NOW: i64 = 1_795_000_000_000;
const ID: &str = "e0000000-1";

fn at(seq: u64, ts: i64, kind: EventKind, p: Value) -> Event {
    Event {
        ts,
        ..ev(ID, seq, kind, p)
    }
}

fn tool(seq: u64, name: &str, input: Value, ts: i64) -> Event {
    at(
        seq,
        ts,
        EventKind::ToolCall,
        json!({"id": format!("t{seq}"), "name": name, "input": input}),
    )
}

fn result(seq: u64, of: u64, content: &str, err: bool, ts: i64) -> Event {
    at(
        seq,
        ts,
        EventKind::ToolResult,
        json!({"id": format!("t{of}"), "content": content, "is_error": err}),
    )
}

fn idle(seq: u64, ts: i64) -> Event {
    at(seq, ts, EventKind::StateChanged, json!({"state": "idle"}))
}

/// The thread the sidebar of the design lists first, with its model and mode.
fn base(state: State) -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 3_600_000);
    let mut t = thread(ID, state, "events query is slow", NOW);
    t.provider = Provider::Claude {
        permission_mode: Some("auto".into()),
        model: Some("claude-opus-5-5".into()),
        effort: None,
    };
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(ID.into());
    a.usage.insert(
        ID.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            context_used: 105_000,
            context_window: Some(256_000),
            eco: Some(rip_proto::Eco {
                wh_min: 0.3,
                wh_max: 0.3,
                gco2_min: 0.1,
                gco2_max: 0.1,
                ml_min: 0.1,
                ml_max: 0.1,
            }),
            ..Default::default()
        },
    );
    a.limits = vec![super::tests_look::limit("five_hour", 18.0, "allowed")];
    (a, l)
}

const SQL: &str = "The table has an index on `id` only, so **every read of a thread walks all events.**\nA migration that adds the missing index fixes it:\n\n```sql\n-- migrations/0007.sql\nCREATE INDEX IF NOT EXISTS idx_events_thread_seq ON events (thread, seq);\n```";

/// 02: the idle conversation.
fn idle_conversation(w: u16) -> (App, UnixListener) {
    let (mut a, l) = base(State::Idle);
    let t = NOW;
    let msg = if w < 100 {
        "A thread's events load slowly on a big database. Fix it."
    } else {
        "A thread's events load slowly on a big database. Find out why and fix it."
    };
    let user = at(1, t, EventKind::UserMsg, json!({"text": msg}));
    let evs = vec![
        user.clone(),
        tool(2, "Read", json!({"file_path": "crates/ripd/src/db.rs"}), t),
        result(3, 2, "ok", false, t),
        tool(4, "Read", json!({"file_path": "migrations/0006.sql"}), t),
        result(5, 4, "ok", false, t),
        tool(6, "Grep", json!({"pattern": "events"}), t),
        result(7, 6, "ok", false, t),
        at(8, t + 5_000, EventKind::AgentText, json!({"text": SQL})),
        tool(
            9,
            "Bash",
            json!({"command": "cargo test -p ripd db::"}),
            t + 6_000,
        ),
        result(10, 9, "ok", false, t + 7_000),
        tool(
            11,
            "Edit",
            json!({"file_path": "migrations/0007.sql", "old_string": "", "new_string": "x"}),
            t + 8_000,
        ),
        result(12, 11, "ok", false, t + 9_000),
        at(
            13,
            t + 10_000,
            EventKind::AgentText,
            json!({"text": "Done. The index is in migrations/0007.sql and the six db:: tests pass. Reading a thread now seeks instead of scanning."}),
        ),
        idle(14, t + 79_000),
    ];
    // The thinking before the first read: 4 seconds, seen live while the message was all there was.
    a.events.insert(ID.into(), vec![user]);
    let live = a.live.entry(ID.into()).or_default();
    live.push("thinking", "the table has no index on thread");
    live.spent = Duration::from_secs(4);
    live.push("text", "x");
    draw(&mut a, w, 30);
    a.live.remove(ID);
    a.events.insert(ID.into(), evs);
    // `Thought for 4s` is recorded by the cache at the first draw; the rest is stored.
    a.tally.stats.entry(ID.into()).or_default().insert(
        1,
        super::status::TurnStat {
            tokens: Some(51_000),
            model: Some("claude-opus-5-5".into()),
        },
    );
    (a, l)
}

/// 04: a turn with a failed and a running command and an edit.
fn commands() -> (App, UnixListener) {
    let (mut a, l) = base(State::Running);
    let t = a.now_ms.unwrap() - 41_000;
    let users = at(
        1,
        t,
        EventKind::UserMsg,
        json!({"text": "Check the build, the docs and the examples before the release."}),
    );
    let new = "users.post(\"/\", (req, res) => {\n  const { email, name } = req.body;\n  if (!email) return res.status(400).json({ error: \"email is required\" });\n  const id = String(db.size + 1);\n  db.set(id, { id, email, name });";
    let old = "users.post(\"/\", (req, res) => {\n  const id = String(db.size + 1);\n  db.set(id, { id, ...req.body });";
    let evs = vec![
        users,
        tool(2, "Bash", json!({"command": "cargo check"}), t),
        result(3, 2, "ok", false, t + 3_000),
        tool(
            4,
            "Edit",
            json!({"file_path": "src/routes/users.js", "old_string": old, "new_string": new}),
            t + 4_000,
        ),
        result(
            5,
            4,
            "The file src/routes/users.js has been updated. Here's the result of running `cat -n`:\n     6\tusers.post(\"/\", (req, res) => {\n     7\t  const { email, name } = req.body;",
            false,
            t + 5_000,
        ),
        tool(
            6,
            "Bash",
            json!({"command": "cargo test --workspace"}),
            t + 6_000,
        ),
        result(
            7,
            6,
            "Exit code 101\ntest result: FAILED. 40 passed; 1 failed; 0 ignored\nfailures:  parser::empty_input",
            true,
            t + 18_000,
        ),
        tool(
            8,
            "Bash",
            json!({"command": "cargo clippy --all-targets"}),
            t + 30_000,
        ),
    ];
    a.events.insert(ID.into(), evs);
    a.act.insert(
        ID.into(),
        chat::Act {
            status: "tool".into(),
            detail: Some("Bash: cargo clippy --all-targets".into()),
            start: Instant::now() - Duration::from_secs(4),
        },
    );
    a.turn_base.insert(ID.into(), Some(103_600));
    // The job behind the running card, with what it has printed.
    a.jobs.list.push(super::jobs::Job {
        id: "j1".into(),
        call: "t8".into(),
        thread: ID.into(),
        cmd: "cargo clippy --all-targets".into(),
        start: a.now_ms.unwrap() / 1000 - 4,
        pid: std::process::id(),
        block: "block:j1".into(),
        ..Default::default()
    });
    a.jobs.tails.insert(
        "block:j1".into(),
        vec![
            "    Checking ripd v0.1.0 (crates/ripd)".into(),
            "    Checking rip v0.1.0 (crates/rip)".into(),
        ],
    );
    (a, l)
}

/// 16: the parent of two threads that reported, the view a few rows off the end.
fn reports() -> (App, UnixListener) {
    let (mut a, l) = base(State::Running);
    let t = NOW;
    let rep = |seq: u64, title: &str, body: &str| {
        at(
            seq,
            t + 20_000,
            EventKind::UserMsg,
            json!({"text": format!("[ripd] thread a40dada1-32fb-4cdf-90b6-e09a99e8958c ({title}) finished:\n{body}")}),
        )
    };
    let text = |seq: u64, s: &str| at(seq, t + 21_000, EventKind::AgentText, json!({"text": s}));
    let evs = vec![
        at(
            1,
            t,
            EventKind::UserMsg,
            json!({"text": "Check the build, the docs and the examples before the release."}),
        ),
        tool(2, "Bash", json!({"command": "cargo check"}), t),
        result(3, 2, "ok", false, t + 1_000),
        tool(4, "Bash", json!({"command": "cargo clippy"}), t + 1_000),
        result(5, 4, "ok", false, t + 2_000),
        tool(6, "Bash", json!({"command": "cargo test"}), t + 2_000),
        result(7, 6, "1 test failed", false, t + 8_000),
        tool(8, "Read", json!({"file_path": "src/a.rs"}), t + 8_500),
        result(9, 8, "ok", false, t + 8_900),
        text(
            10,
            "Build and lint are fine, one test fails (parser::empty_input); waiting for the two children.",
        ),
        idle(11, t + 9_000),
        rep(
            12,
            "Check the docs for broken links",
            "DOCS: no broken links in 34 pages; two anchors point at renamed headings (guide/setup.md#install, api.md#threads). Fixed both.",
        ),
        text(
            13,
            "DOCS: no broken links in 34 pages; two anchors point at renamed headings\n(guide/setup.md#install, api.md#threads). Fixed both.",
        ),
        rep(
            14,
            "Run the examples and report what fails",
            "EXAMPLES: all three run; the CLI one takes 41s because it builds in debug.",
        ),
        text(
            15,
            "EXAMPLES: all three run; the CLI one takes 41s because it builds in debug.\n\nBoth children are done. Docs are fixed, the examples pass; one test still fails.",
        ),
    ];
    // The view is read a few rows up while the last two blocks come in: `2 new`.
    let n = evs.len() - 2;
    a.events.insert(ID.into(), evs[..n].to_vec());
    draw(&mut a, 140, 16);
    a.key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
    draw(&mut a, 140, 16);
    a.events.insert(ID.into(), evs);
    (a, l)
}

/// 01: Home.
fn home() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 2 * 3_600_000);
    a.branch = Some("main".into());
    a.cwd = "/Users/me/Work/acme-api".into();
    let mut t = thread(
        "e1000000-1",
        State::AwaitingApproval,
        "refactor acp map_update",
        NOW + 2 * 3_600_000 - 5_000,
    );
    t.provider = Provider::Acp {
        command: vec!["grok".into(), "agent".into(), "stdio".into()],
    };
    a.upsert(t);
    a.upsert(thread(
        "e1000000-2",
        State::Idle,
        "docs: routines page",
        NOW + 2 * 3_600_000 - 720_000,
    ));
    a.upsert(thread(
        "e1000000-3",
        State::Idle,
        "bump ratatui to 0.30",
        NOW,
    ));
    a.screen = Screen::Home;
    a.current = None;
    (a, l)
}

fn narrow() -> (App, UnixListener) {
    idle_conversation(80)
}

fn shot(a: &mut App, w: u16, h: u16) -> Buffer {
    th::scoped(th::Theme::Ripperdoc, || draw(a, w, h))
}

fn rows_of(buf: &Buffer) -> Vec<String> {
    text(buf)
        .lines()
        .map(|l| l.trim_end().to_string())
        .collect()
}

fn row_with<'a>(rows: &'a [String], needle: &str) -> (usize, &'a str) {
    rows.iter()
        .enumerate()
        .find(|(_, r)| r.contains(needle))
        .map(|(i, r)| (i, r.as_str()))
        .unwrap_or_else(|| panic!("no {needle:?} in\n{}", rows.join("\n")))
}

#[test]
fn home_is_the_header_the_logo_the_tagline_start_and_the_recent_threads() {
    let (mut a, _l) = home();
    let rows = rows_of(&shot(&mut a, 140, 30));
    let all = rows.join("\n");
    assert!(
        rows[0]
            .trim_start()
            .starts_with("▍rip · ⎇ main /Users/me/Work/acme-api"),
        "{all}"
    );
    assert!(
        rows[0]
            .trim_end()
            .ends_with(concat!("v", env!("CARGO_PKG_VERSION"))),
        "{all}"
    );
    assert!(rows[1].chars().all(|c| c == '─'), "{all}");
    for want in [
        "Many agents. One nervous system.",
        "START",
        "RECENT THREADS",
        "❯ Ctrl+n  New thread",
        "Ctrl+r  Resume",
        "Ctrl+o  Orchestrate",
        "Ctrl+q  Quit",
        "refactor acp map_update",
        "grok · needs you",
        "docs: routines page",
        "claude · idle 12m",
        "bump ratatui to 0.30",
        "Ask anything…",
    ] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
    // No tip row and no footer; the prompt's box is the only frame (the card of the thread that
    // needs you is two thin lines).
    assert!(
        !all.contains("Tip:") && !all.contains("Ctrl+q:quit"),
        "{all}"
    );
    assert_eq!(rows.iter().filter(|r| r.contains('╭')).count(), 1, "{all}");
    assert!(rows.last().unwrap().contains('╯'), "{all}");
    // START and RECENT THREADS share a row; the menu starts under it.
    let (y, line) = row_with(&rows, "START");
    assert!(line.contains("RECENT THREADS"), "{all}");
    assert!(rows[y + 1].contains("❯ Ctrl+n  New thread"), "{all}");
}

#[test]
fn the_idle_conversation_is_a_user_row_bands_markdown_a_code_block_and_the_summary() {
    let (mut a, _l) = idle_conversation(140);
    a.side.shown = true;
    a.side.manual = true;
    let rows = rows_of(&shot(&mut a, 140, 30));
    let all = rows.join("\n");
    let (u, user) = row_with(&rows, "▍ A thread's events load slowly");
    // One row of text on the raised ground, a blank row, then the bands.
    assert!(
        rows[u + 1].ends_with('│') && rows[u + 2].contains("› Thought for 4s"),
        "{all}"
    );
    assert!(user.contains("Find out why and fix it."), "{all}");
    for want in [
        "› Explored 2 files, 1 search",
        "every read of a thread walks all events.",
        "sql",
        "[Copy]",
        "-- migrations/0007.sql",
        "CREATE INDEX IF NOT EXISTS idx_events_thread_seq ON events (thread, seq);",
        "› Ran 1 command, edited 1 file",
        "Done. The index is in migrations/0007.sql",
        "opus-5.5 · 1m19s · 646 tok/s",
        "claude-opus-5-5 · auto",
    ] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
    // The finished turn keeps what its edit changed under the band (a closed turn is no longer
    // bands alone), but no card of a command that went well.
    for want in ["⌄ Write migrations/0007.sql +1 -0", "1 + x"] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
}

#[test]
fn command_cards_and_an_inline_edit_diff_sit_under_their_band_while_the_turn_runs() {
    let (mut a, _l) = commands();
    a.side.shown = true;
    a.side.manual = true;
    let rows = rows_of(&shot(&mut a, 140, 30));
    let all = rows.join("\n");
    for want in [
        "› Ran 3 commands, edited 1 file · 1 failed · now: cargo clippy --all-targets",
        "⌄ Edit src/routes/users.js +3 -1",
        "7 +   const { email, name } = req.body;",
        "8 -   db.set(id, { id, ...req.body });",
        "⌄ ✕ cargo test --workspace · 12s · failed · exit 101",
        "┃ failures:  parser::empty_input",
        "⌄ ⠋ cargo clippy --all-targets · 4s",
        "[open]",
        "⠋ Running cargo clippy --all-targets · 4s",
        "[esc] stop",
    ] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
    // A blank row between the blocks.
    let (e, _) = row_with(&rows, "⌄ Edit src/routes/users.js");
    let (c, _) = row_with(&rows, "⌄ ✕ cargo test");
    assert!(
        rows[e - 1].ends_with('│') && rows[c - 1].ends_with('│'),
        "{all}"
    );
}

#[test]
fn a_turn_that_is_over_keeps_its_edit_diff_and_its_failed_command_card() {
    let (mut a, _l) = commands();
    // The same turn, without the command still running, closed by the agent's answer.
    let mut evs = a.events[ID].clone();
    evs.truncate(7);
    evs.push(at(
        8,
        NOW + 1,
        EventKind::AgentText,
        json!({"text": "One test fails: parser::empty_input."}),
    ));
    evs.push(idle(9, NOW + 2));
    a.events.insert(ID.into(), evs);
    a.act.remove(ID);
    a.side.shown = true;
    a.side.manual = true;
    let rows = rows_of(&shot(&mut a, 140, 30));
    let all = rows.join("\n");
    for want in [
        "› Ran 2 commands, edited 1 file · 1 failed",
        "⌄ Edit src/routes/users.js +3 -1",
        "7 +   const { email, name } = req.body;",
        "⌄ ✕ cargo test --workspace · 12s · failed · exit 101",
        "One test fails: parser::empty_input.",
    ] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
    // A command that went well is in the band's count, not a card of its own.
    assert!(!all.contains("cargo check"), "{all}");
}

#[test]
fn a_report_is_a_raised_row_with_open_and_the_pill_says_what_came_in_below() {
    let (mut a, _l) = reports();
    a.side.shown = true;
    a.side.manual = true;
    let buf = shot(&mut a, 140, 16);
    let rows = rows_of(&buf);
    let all = rows.join("\n");
    let (r, line) = row_with(
        &rows,
        "› ✓ Check the docs for broken links · finished · reported",
    );
    assert!(line.trim_end().ends_with("[open]"), "{all}");
    assert!(
        row_with(&rows, "› ✓ Run the examples and report what fails")
            .1
            .contains("[open]"),
        "{all}"
    );
    // The pill: the arrow and `bottom`, the count of the news, the key; centred above the status.
    let (p, pill) = row_with(&rows, "↓ bottom · ");
    assert!(pill.contains(" new  Ctrl+e"), "{all}");
    assert!(p > r && rows[p + 1].contains("[esc] stop"), "{all}");
    let at = pill.chars().position(|c| c == '↓').unwrap();
    let mid = (32 + 140) / 2;
    assert!(
        at.abs_diff(mid) < 20,
        "centred in the conversation: {at}\n{all}"
    );
}

#[test]
fn the_narrow_terminal_keeps_every_row_inside_80_columns_and_the_caption_in_the_box() {
    let (mut a, _l) = narrow();
    let rows = rows_of(&shot(&mut a, 80, 30));
    let all = rows.join("\n");
    assert!(rows.iter().all(|r| r.chars().count() <= 80), "{all}");
    assert!(rows[0].trim_start().starts_with("▍rip"), "{all}");
    assert!(rows[0].contains("ctx ▰▰▱▱▱ 41%"), "{all}");
    for want in [
        "› Thought for 4s",
        "› Explored 2 files, 1 search",
        "[Copy]",
        "› Ran 1 command, edited 1 file",
        "opus-5.5 · 1m19s · 646 tok/s",
        "claude-opus-5-5 · auto",
    ] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
    assert!(rows.last().unwrap().contains('╯'), "{all}");
}

#[test]
fn the_approval_card_has_two_rows_between_its_thin_edges() {
    let (mut a, _l) = super::tests_fig::design();
    let rows = rows_of(&shot(&mut a, 140, 28));
    let all = rows.join("\n");
    let (r, row) = row_with(&rows, "◆ Bash wants to run");
    assert!(row.contains('▏') && row.trim_end().ends_with('▕'), "{all}");
    // The content rows are the two, the edges the thin lines above and below, no empty rows.
    assert!(
        rows[r - 1].contains("▁▁▁▁") && rows[r + 2].contains("▔▔▔▔"),
        "{all}"
    );
    assert!(
        rows[r + 1].contains("1 Yes") && rows[r + 1].contains("4 Tell it what to do"),
        "{all}"
    );
}

/// The screens, to `$RIP_DUMP_DIR/<name>.ansi.txt` (run with `COLORTERM=truecolor`); nothing without
/// the variable.
#[test]
fn dump_the_conversation_screens() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let put = |name: &str, buf: &Buffer| {
        std::fs::write(Path::new(&dir).join(format!("{name}.ansi.txt")), ansi(buf)).unwrap();
        std::fs::write(Path::new(&dir).join(format!("{name}.txt")), text(buf)).unwrap();
    };
    let (mut a, _l) = home();
    put("s01", &shot(&mut a, 140, 30));
    let (mut a, _l) = idle_conversation(140);
    a.side.shown = true;
    a.side.manual = true;
    put("s02", &shot(&mut a, 140, 30));
    let (mut a, _l) = commands();
    a.side.shown = true;
    a.side.manual = true;
    put("s04", &shot(&mut a, 140, 30));
    let (mut a, _l) = reports();
    a.side.shown = true;
    a.side.manual = true;
    put("s16", &shot(&mut a, 140, 16));
    let (mut a, _l) = narrow();
    put("s17", &shot(&mut a, 80, 30));
    let (mut a, _l) = super::tests_fig::design();
    put("s08", &shot(&mut a, 140, 28));
}
