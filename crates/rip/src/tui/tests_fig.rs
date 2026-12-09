//! The screen of the Figma design ("TUI window", node 4:8 of Ripperdoc - Landing & Docs) at 140x28
//! in the `ripperdoc` theme: what the header, the conversation, the approval card, the status row
//! and the prompt say and where. `RIP_DUMP_DIR` makes `dump_the_figma_design` write it as ANSI.

use super::{
    screens::{DESIGN_ID, design},
    tests_design::ansi,
    tests_look::{draw, ev},
    theme as th, *,
};
use std::path::Path;

const ID: &str = DESIGN_ID;

/// The screen as the design shows it, to `$RIP_DUMP_DIR/design.ansi.txt` (run with
/// `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_figma_design() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    let (mut a, _l) = design();
    let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 140, 28));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(Path::new(&dir).join("design.ansi.txt"), ansi(&buf)).unwrap();
    std::fs::write(
        Path::new(&dir).join("design.txt"),
        super::tests_look::text(&buf),
    )
    .unwrap();
}

/// The design plus the card of the agents (a terminal of 160 columns has room for it), to
/// `$RIP_DUMP_DIR/card.ansi.txt`.
#[test]
fn dump_the_agent_card() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    let (mut a, _l) = design();
    a.panel.hidden = false;
    a.panel.git.insert(
        ID.into(),
        rip_proto::panel::GitInfo {
            branch: Some("feature/card".into()),
            added: 12,
            removed: 3,
        },
    );
    let at = |seq: u64, kind, p| ev(ID, seq, kind, p);
    let evs = a.events.get_mut(ID).unwrap();
    evs.push(at(
        30,
        EventKind::ToolCall,
        json!({"id": "ag1", "name": "Agent", "input": {"description": "Map the query paths"}}),
    ));
    evs.push(at(
        31,
        EventKind::Task,
        json!({"id": "ag2", "status": "running", "description": "Write the tests"}),
    ));
    evs.push(at(
        32,
        EventKind::Task,
        json!({"id": "ag2", "status": "completed", "duration_ms": 14_000}),
    ));
    for e in evs.iter_mut().filter(|e| e.seq >= 30) {
        e.ts = ui::unix_secs() * 1000 - 40_000;
    }
    let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 160, 28));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(Path::new(&dir).join("card.ansi.txt"), ansi(&buf)).unwrap();
    std::fs::write(
        Path::new(&dir).join("card.txt"),
        super::tests_look::text(&buf),
    )
    .unwrap();
}

/// What the frame says in the header, the status row and the prompt, and where.
#[test]
fn the_header_the_status_row_and_the_prompt_say_what_the_figma_frame_says() {
    let (mut a, _l) = design();
    let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 140, 28));
    let t = super::tests_look::text(&buf);
    let rows: Vec<&str> = t.lines().collect();
    // Header: the brand and the counts, the context, the most pressing window and the estimate;
    // no folder, branch, title or reset time. A subtle rule under it, the sidebar's joining it.
    assert!(
        rows[0].starts_with("  ▍RIPPERDOC · 5 threads · 1 needs you"),
        "{t}"
    );
    assert!(
        rows[0]
            .trim_end()
            .ends_with("ctx ▰▰▰▰▱▱▱▱▱▱ 41%   5h 18%   eco 0.3 Wh"),
        "{t}"
    );
    assert!(!rows[0].contains('↻') && !rows[0].contains("week") && !rows[0].contains('⎇'));
    assert!(
        rows[1].contains('┬') && rows[1].chars().all(|c| "─┬".contains(c)),
        "{t}"
    );
    // The conversation column (right of the sidebar's rule): the status row says what it waits for
    // and how long, the tokens and the stop control; no key hints anywhere, not under the box.
    let conv = |r: &str| r.chars().skip(32).collect::<String>();
    let status = rows
        .iter()
        .find(|r| r.contains("Waiting for approval"))
        .unwrap();
    assert!(
        conv(status)
            .trim_start()
            .contains("Waiting for approval · 1"),
        "{status}"
    );
    assert!(
        status.trim_end().ends_with("↓ 3.2k tok   [esc] stop"),
        "{status}"
    );
    assert!(
        rows.iter()
            .all(|r| !conv(r).contains("Esc:") && !conv(r).contains("Ctrl+")),
        "{t}"
    );
    // The prompt: `❯` on the first row, the model and the mode at the end of it, the box last.
    let first = rows.iter().find(|r| r.contains('❯')).unwrap();
    assert!(
        conv(first)
            .trim_end()
            .ends_with("claude-opus-5-5 · auto  │"),
        "{first}"
    );
    assert!(
        conv(rows[rows.len() - 1]).trim_start().starts_with('╰'),
        "{t}"
    );
}

/// The options of the approval are in one row: ← → (and ↑ ↓) walk them, Enter answers the one
/// that is lifted, the digits answer at once.
#[test]
fn the_arrows_walk_the_inline_approval_options_and_enter_answers_the_one_they_stop_on() {
    use super::tests_feel::{call, open, press, requests, serving};
    let (mut a, l) = super::tests_feel::app();
    let rx = serving(l, |_, _| json!({}));
    let id = "d0000001-1";
    open(&mut a, id, State::AwaitingApproval);
    requests(&mut a, id, &["ls"]);
    render_once(&mut a);
    assert_eq!(a.opt, 0);
    press(&mut a, KeyCode::Right);
    press(&mut a, KeyCode::Right);
    assert_eq!(a.opt, 2, "→ → lands on 3 No");
    press(&mut a, KeyCode::Left);
    press(&mut a, KeyCode::Right);
    assert_eq!(a.opt, 2);
    press(&mut a, KeyCode::Enter);
    assert_eq!(call(&rx).1["decision"], "deny");
}

fn render_once(a: &mut App) {
    super::tests_feel::render(a, 100, 30);
}

/// The cursor of the design: `❯` and a block in the accent after it while the prompt is empty;
/// with text there is none drawn (the terminal's own cursor is the one).
#[test]
fn an_empty_prompt_draws_the_cyan_block_and_typed_text_does_not() {
    let (mut a, _l) = design();
    let (buf, accent) = th::scoped(th::Theme::Ripperdoc, || {
        (draw(&mut a, 140, 28), th::ACCENT.color())
    });
    let t = super::tests_look::text(&buf);
    let (y, line) = t
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains('❯'))
        .unwrap();
    let x = line.chars().take_while(|c| *c != '❯').count() as u16;
    assert_eq!(buf[(x, y as u16)].fg, accent, "❯ is the accent");
    assert_eq!(buf[(x + 2, y as u16)].bg, accent, "{t}");
    a.input = "hi".into();
    let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 140, 28));
    assert_ne!(buf[(x + 2, y as u16)].bg, accent);
}
