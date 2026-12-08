//! The modals share one look (`modal::frame_at`): the screen under them dimmed, a rounded frame, the
//! title and `[x]` in the first row, one line of keys at the bottom. A render test per screen holds
//! the words of the design; `RIP_DUMP_DIR` makes `dump_the_modals` write ANSI screens to look at.

use super::{
    image::testing,
    lists::Kind as RowKind,
    screens::{
        defaults_screen, help_screen, history_screen, image_screen, settings_screen, usage_screen,
    },
    tests_design::ansi,
    tests_look::{draw, text},
    theme as th, *,
};
use std::path::Path;

const W: u16 = 140;
const H: u16 = 36;

fn shot(a: &mut App) -> ratatui::buffer::Buffer {
    th::scoped(th::Theme::Ripperdoc, || draw(a, W, H))
}

#[test]
fn usage_is_a_modal_with_the_design_s_sections() {
    let (mut a, _l) = usage_screen();
    let t = text(&shot(&mut a));
    for want in [
        "Usage",
        "[x]",
        "This thread",
        "opus-5.5",
        "61K / 200K  30%",
        "Tokens",
        "cache read",
        "Limits",
        "Session (5h)",
        "used",
        "elapsed",
        "resets",
        "History",
        "Last 14 days",
        "Last 24 hours",
        "by model",
        "y:copy │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn the_defaults_dialog_lists_the_options_of_the_row_under_it() {
    let (mut a, _l) = defaults_screen(false);
    let t = text(&shot(&mut a));
    for want in [
        "New threads  defaults",
        "Who answers, how hard it thinks",
        "Agent",
        "‹ claude ›",
        "‹ Opus 5.5 ›",
        "claude-opus-5-5",
        "[ Save ]",
        "Enter:save │ Space:list │ ←→:change │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    let (mut a, _l) = defaults_screen(true);
    let t = text(&shot(&mut a));
    for want in [
        "Opus (latest)",
        "Opus 5.5",
        "claude-opus-5-5",
        "Sonnet (latest)",
        "the agent decides",
        "✓",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn settings_are_two_columns_with_the_tip_of_the_row_on_a_band() {
    let (mut a, _l) = settings_screen();
    let t = text(&shot(&mut a));
    for want in [
        "Settings  /settings · F2",
        "Appearance",
        "Threads",
        "Notifications",
        "‹ collapsed ›",
        "Permission mode (new)",
        "Mode of new threads",
        "↑↓:move │ ←→:change",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    // Two columns: a left and a right section share a row.
    assert!(
        t.lines()
            .any(|l| l.contains("Appearance") && l.contains("Threads")),
        "{t}"
    );
}

#[test]
fn help_is_grouped_in_two_columns_and_filtered_by_typing() {
    let (mut a, _l) = help_screen();
    let t = text(&shot(&mut a));
    for want in [
        "Help  keys and commands",
        "type to filter: a key, a word, a /command",
        "Conversation",
        "↑↓:scroll │ type:filter │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    if let Some(Overlay::List(l)) = &mut a.overlay {
        l.query = "steer".into();
    }
    let t = text(&shot(&mut a));
    assert!(t.contains("steer") && t.contains("Esc:clear"), "{t}");
}

#[test]
fn the_history_finder_sits_over_the_prompt_with_the_matches_marked() {
    let (mut a, _l) = history_screen();
    let buf = shot(&mut a);
    let t = text(&buf);
    for want in [
        "History  6 messages · this thread first",
        "4 of 6",
        "Make the missing config file",
        "this thread · 10:39",
        "Enter:put it in the prompt │ ↑↓:select │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    // The matched word is in the accent of keys.
    let row = t
        .lines()
        .position(|l| l.contains("Make the missing config"))
        .unwrap();
    let col = t.lines().nth(row).unwrap().find("config").unwrap();
    let c = &buf[(col as u16, row as u16)];
    assert_eq!(c.fg, th::scoped(th::Theme::Ripperdoc, || th::MARK.color()));
    // The finder ends where the prompt begins.
    let prompt = t
        .lines()
        .position(|l| l.contains('❯') && l.contains("auto"))
        .unwrap_or(H as usize);
    let end = t.lines().position(|l| l.contains("Enter:put it")).unwrap();
    assert!(end < prompt, "{t}");
    let _ = RowKind::History;
}

#[test]
fn a_picture_is_in_a_frame_with_its_name_and_the_way_out_under_it() {
    let (mut a, _l, d) = image_screen();
    testing::on(&d);
    shot(&mut a);
    testing::settle();
    let t = text(&shot(&mut a));
    for want in ["image · architecture.png  1280×720", "Esc:close", "╭", "╯"] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

/// Writes the six screens as ANSI (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_modals() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let put = |name: &str, a: &mut App| {
        let buf = shot(a);
        std::fs::write(Path::new(&dir).join(format!("{name}.ansi.txt")), ansi(&buf)).unwrap();
        std::fs::write(Path::new(&dir).join(format!("{name}.txt")), text(&buf)).unwrap();
    };
    put("09-usage", &mut usage_screen().0);
    put("10-defaults", &mut defaults_screen(true).0);
    put("11-settings", &mut settings_screen().0);
    put("12-help", &mut help_screen().0);
    put("13-history", &mut history_screen().0);
    let (mut a, _l, d) = image_screen();
    testing::on(&d);
    shot(&mut a);
    testing::settle();
    put("14-image", &mut a);
}
