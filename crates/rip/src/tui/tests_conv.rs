//! The conversation screens of the Figma file (01 Home, 02 idle conversation, 04 command cards and
//! inline edits, 16 child-thread reports and the `↓ bottom` pill, 17 a narrow terminal): what each
//! says in text, and `dump_the_conversation_screens` writing them as ANSI to `$RIP_DUMP_DIR`.

use super::{
    screens::{
        CONV_ID, NOW, at, commands, home, idle, idle_conversation, narrow, reports, with_side,
    },
    tests_design::ansi,
    tests_look::{draw, text},
    theme as th, *,
};
use ratatui::buffer::Buffer;
use std::path::Path;

const ID: &str = CONV_ID;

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
            .starts_with("▍RIPPERDOC · ⎇ main /Users/me/Work/acme-api"),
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
        "F2      Settings",
        "?       Help & keys",
        "Ctrl+q  Quit",
        "refactor acp map_update",
        "p · needs you",
        "docs: routines page",
        "p · idle 12m",
        "bump ratatui to 0.30",
        "Ctrl+r all ›",
        "new thread in",
        "Tab  change where",
        "Ask anything…",
    ] {
        assert!(all.contains(want), "lacks {want:?}\n{all}");
    }
    // No tip row and no footer; the prompt's box is the only frame (the thread that needs you is
    // a row on the raised ground, not a card).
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
    // One grid of rows: the n-th thread is on the n-th row of the menu, both one row each.
    let order = [
        "refactor acp map_update",
        "docs: routines page",
        "migrate the sessions table",
        "bump ratatui",
    ];
    for (i, thread) in order.iter().enumerate() {
        let row = &rows[y + 1 + i];
        let item = ["New thread", "Resume", "Orchestrate", "Settings"][i];
        assert!(
            row.contains(thread) && row.contains(item),
            "row {i}: {row}\n{all}"
        );
    }
    // The thread of another machine carries its tag; the others do not.
    assert!(
        rows[y + 3].contains("◇ mikrus") && !rows[y + 2].contains('◇'),
        "{all}"
    );
    // The where-chips are on the row above the prompt's box.
    let chips = format!("◇ {} ▾", a.this_name());
    let (c, line) = row_with(&rows, "new thread in");
    assert!(
        line.contains(&chips) && line.contains("▸ ") && line.contains("⎇ main ▾"),
        "{all}"
    );
    assert!(rows[c + 1].contains('╭'), "{all}");
}

#[test]
fn the_idle_conversation_is_a_user_row_bands_markdown_a_code_block_and_the_summary() {
    let (mut a, _l) = idle_conversation(140);
    a.side.shown = true;
    a.side.manual = true;
    // (Three rows taller than it was: the half rows of padding of the message and the code.)
    let rows = rows_of(&shot(&mut a, 140, 33));
    let all = rows.join("\n");
    let (u, user) = row_with(&rows, "▍ A thread's events load slowly");
    // One row of text on the raised ground with half a row of padding above and below it, a
    // blank row, then the bands.
    assert!(
        rows[u - 1].contains("▄▄▄▄")
            && rows[u + 1].contains("▀▀▀▀")
            && rows[u + 3].contains("› Thought for 4s"),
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
    assert!(rows[0].trim_start().starts_with("▍RIPPERDOC"), "{all}");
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
fn the_approval_card_has_two_rows_between_its_tinted_edge_rows() {
    let (mut a, _l) = super::screens::design();
    let rows = rows_of(&shot(&mut a, 140, 28));
    let all = rows.join("\n");
    let (_, row) = row_with(&rows, "◆ Bash wants to run");
    assert!(row.contains('▏') && row.trim_end().ends_with('▕'), "{all}");
    // The two content rows, then the edge rows: the card's tint with the line on the outer edge,
    // which are the padding above and below (no blank rows of their own, tall screen or short).
    for h in [28, 22] {
        let rows = rows_of(&shot(&mut a, 140, h));
        let all = rows.join("\n");
        let (r, _) = row_with(&rows, "◆ Bash wants to run");
        assert!(
            rows[r - 1].contains("▔▔▔▔") && rows[r + 2].contains("▁▁▁▁"),
            "{all}"
        );
        assert!(rows[r].contains('▏') && rows[r + 1].contains('▏'), "{all}");
        assert!(
            rows[r + 1].contains("1 Yes") && rows[r + 1].contains("4 Tell it what to do"),
            "{all}"
        );
    }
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
    let (mut a, _l) = with_side(idle_conversation(140));
    put("s02", &shot(&mut a, 140, 30));
    let (mut a, _l) = with_side(commands());
    put("s04", &shot(&mut a, 140, 30));
    let (mut a, _l) = with_side(reports());
    put("s16", &shot(&mut a, 140, 16));
    let (mut a, _l) = narrow();
    put("s17", &shot(&mut a, 80, 30));
    let (mut a, _l) = super::screens::design();
    put("s08", &shot(&mut a, 140, 28));
}
