//! Stage B2: help as a grouped, filtered list, `/usage` as a card, the permission-mode dropdown and
//! the header chip that opens `/usage`. `RIP_DUMP_DIR` writes each screen as text and as ANSI at
//! 100 and 60 columns to look at.

use super::{
    modal::{Entry, Kind, List},
    tests_design::ansi,
    tests_feel::{app, call, open, press, render, serving, typed},
    tests_look::{draw, scene, text},
    theme as th, *,
};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use rip_proto::State;
use std::path::Path;

fn click(a: &mut App, column: u16, row: u16) {
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

/// Where `needle` starts on the screen (column, row).
fn at(screen: &str, needle: &str) -> (u16, u16) {
    screen
        .lines()
        .enumerate()
        .find_map(|(y, l)| {
            l.find(needle)
                .map(|b| (l[..b].chars().count() as u16, y as u16))
        })
        .unwrap_or_else(|| panic!("no {needle:?}\n{screen}"))
}

fn list(a: &App) -> &List {
    match &a.overlay {
        Some(Overlay::List(l)) => l,
        _ => panic!("no list"),
    }
}

/// The groups of the help, in order, and the number of rows under each.
fn groups(l: &List) -> Vec<(&'static str, usize)> {
    let mut out: Vec<(&'static str, usize)> = vec![];
    for i in l.visible() {
        match &l.entries[i] {
            Entry::Head(g) => out.push((g, 0)),
            Entry::Row { .. } => out.last_mut().unwrap().1 += 1,
        }
    }
    out
}

#[test]
fn help_is_grouped_one_row_per_binding_from_the_one_table() {
    let (mut a, _l) = app();
    a.open_help();
    let l = list(&a);
    let g = groups(l);
    let names: Vec<_> = g.iter().map(|(n, _)| *n).collect();
    for want in [
        "Conversation",
        "Navigation",
        "Threads",
        "Panes",
        "Settings",
        "Commands",
    ] {
        assert!(names.contains(&want), "{names:?}");
    }
    // Every key and every command of the tables is a row of exactly one group.
    let rows: usize = g.iter().map(|(_, n)| n).sum();
    assert_eq!(rows, keys::help_rows().len());
    for (_, key, _) in keys::help_rows() {
        assert!(
            l.entries
                .iter()
                .any(|e| matches!(e, Entry::Row { key: k, .. } if *k == key)),
            "{key}"
        );
    }
    // One row per binding, the key and its text on the same line, at a laptop's width and a phone's.
    for (w, h) in [(100, 30), (60, 30), (45, 24)] {
        let t = render(&mut a, w, h);
        let row = t.lines().find(|l| l.contains("Shift+Enter")).unwrap();
        assert!(row.contains("new line"), "{w}\n{t}");
        assert!(
            t.contains("Conversation") && t.contains("type to filter"),
            "{w}\n{t}"
        );
    }
}

#[test]
fn help_filters_by_typing_scrolls_and_closes() {
    let (mut a, _l) = app();
    a.open_help();
    let before = groups(list(&a)).len();
    // A word of the key, of the text or of the group; every word must match.
    typed(&mut a, "drawer");
    let g = groups(list(&a));
    assert_eq!(
        g.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        ["Panes", "Commands"],
        "{g:?}"
    );
    let t = render(&mut a, 100, 30);
    assert!(
        t.contains("Alt+o") && t.contains("/pop") && !t.contains("Shift+Enter"),
        "{t}"
    );
    assert!(t.contains("drawer") && t.contains("Esc:clear"), "{t}");
    // Enter on the filtered list closes it; Esc first clears the filter.
    press(&mut a, KeyCode::Esc);
    assert!(list(&a).query.is_empty() && groups(list(&a)).len() == before);
    // Nothing matches: it says so, and arrows do no harm.
    typed(&mut a, "zzzz");
    press(&mut a, KeyCode::Down);
    assert!(render(&mut a, 100, 30).contains("no key matches"));
    press(&mut a, KeyCode::Backspace);
    press(&mut a, KeyCode::Backspace);
    press(&mut a, KeyCode::Backspace);
    press(&mut a, KeyCode::Backspace);
    // Arrows move through the rows only (never a group title) and the list scrolls to keep the row.
    let first = list(&a).sel;
    for _ in 0..30 {
        press(&mut a, KeyCode::Down);
        assert!(matches!(list(&a).entries[list(&a).sel], Entry::Row { .. }));
    }
    assert!(list(&a).sel > first);
    let t = render(&mut a, 100, 20);
    assert!(
        !t.contains("send; in a turn"),
        "scrolled past the first row\n{t}"
    );
    press(&mut a, KeyCode::End);
    let last = render(&mut a, 100, 20);
    assert!(last.contains("/quit"), "{last}");
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
}

#[test]
fn a_picked_help_row_opens_its_whole_text_and_a_click_picks_a_row() {
    let (mut a, _l) = app();
    a.open_help();
    // At 60 columns the text of a row is cut; the picked one opens under itself.
    let t = render(&mut a, 60, 30);
    assert!(
        t.contains("send; in a turn it steers (cuts the") && t.contains("Settings"),
        "{t}"
    );
    let (x, y) = at(&t, "Shift+Enter");
    click(&mut a, x, y);
    let t = render(&mut a, 60, 30);
    // The row is picked and the first one closed again.
    let row = t.lines().find(|l| l.contains("Shift+Enter")).unwrap();
    assert!(row.contains('❯'), "{t}");
    assert!(!t.contains("turn short"), "{t}");
}

#[test]
fn a_click_on_the_mode_opens_the_list_and_enter_or_a_tap_picks_one() {
    let (mut a, _l) = app();
    assert_eq!(a.mode, "default");
    let t = render(&mut a, 100, 30);
    let (x, y) = at(&t, "claude · default");
    click(&mut a, x + 20, y);
    assert_eq!(list(&a).kind, Kind::Mode);
    let t = render(&mut a, 100, 30);
    for m in ["default", "acceptEdits", "auto", "plan", "full-access"] {
        assert!(t.contains(m), "{m}\n{t}");
    }
    assert!(
        t.contains("Permission mode") && t.contains("never asks"),
        "{t}"
    );
    // The current one is picked and marked.
    let row = t
        .lines()
        .find(|l| l.contains("default") && l.contains("asks before"))
        .unwrap();
    assert!(row.contains('❯') && row.contains('✓'), "{t}");
    // Esc leaves the mode as it was.
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none() && a.mode == "default");
    // Arrows and Enter.
    a.open_mode();
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none() && a.mode == "auto");
    assert_eq!(state::new_thread_mode(&a.home), "auto", "saved");
    // A tap on a row.
    a.open_mode();
    let t = render(&mut a, 60, 30);
    let (x, y) = at(&t, "acceptEdits");
    click(&mut a, x + 3, y);
    assert!(a.overlay.is_none() && a.mode == "acceptEdits");
    // A digit.
    a.open_mode();
    press(&mut a, KeyCode::Char('4'));
    assert_eq!(a.mode, "plan");
    // Shift+Tab still walks to the next one.
    a.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(a.mode, "full-access");
}

#[test]
fn in_a_thread_the_mode_list_switches_the_thread_and_grok_has_two() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "b2b2aa11-1";
    open(&mut a, id, State::Idle);
    let t = render(&mut a, 100, 30);
    // The mode is the last part of the caption, the agent and model the rest.
    let (_, y) = at(&t, "claude · ");
    let line = t.lines().nth(y as usize).unwrap();
    let x = line[..line.rfind("default").unwrap()].chars().count();
    click(&mut a, x as u16 + 2, y);
    assert_eq!(list(&a).kind, Kind::Mode);
    press(&mut a, KeyCode::Char('4'));
    let (m, p) = call(&rx);
    assert_eq!(m, "thread.configure");
    assert_eq!(
        (&p["thread"], &p["permission_mode"]),
        (&json!(id), &json!("plan"))
    );
    // The footer hint opens it too.
    let t = render(&mut a, 100, 30);
    let (x, y) = at(&t, "Shift+Tab:mode");
    click(&mut a, x + 2, y);
    assert_eq!(list(&a).kind, Kind::Mode);
    press(&mut a, KeyCode::Esc);
    // Grok: asking about everything, or full access.
    a.upsert(Thread {
        provider: Provider::Acp {
            command: vec!["grok".into()],
        },
        ..thread_of(id)
    });
    a.open_mode();
    let Some(Overlay::List(l)) = &a.overlay else {
        panic!()
    };
    let n = l
        .entries
        .iter()
        .filter(|e| matches!(e, Entry::Row { .. }))
        .count();
    assert_eq!(n, 2);
    let t = render(&mut a, 100, 30);
    assert!(
        t.contains("asks about everything") && t.contains("full-access"),
        "{t}"
    );
    press(&mut a, KeyCode::Enter);
    assert!(
        a.overlay.is_none(),
        "the current one: nothing to do but close"
    );
}

fn thread_of(id: &str) -> Thread {
    super::tests_feel::thread(id, State::Idle)
}

fn usage_msg(id: &str, context: u64) -> Msg {
    Msg::Usage(
        id.into(),
        Box::new(rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-4-7".into()),
            input_tokens: 12_400,
            output_tokens: 3_400,
            cache_read_tokens: 1_200_000,
            cache_write_tokens: 40_000,
            cost_usd: 0.42,
            context_used: context,
            context_window: Some(256_000),
            eco: None,
        }),
    )
}

#[test]
fn the_header_chips_open_usage() {
    let (mut a, _l) = scene("thread");
    a.net(usage_msg("5c0de000-1", 46_000));
    a.limits = vec![super::tests_look::limit("five_hour", 42.0, "allowed")];
    for chip in ["ctx ▰▰▱▱▱▱▱▱▱▱ 18%", "5h 42%"] {
        let t = render(&mut a, 120, 30);
        let (x, y) = at(&t, chip);
        assert_eq!(y, 0, "{t}");
        click(&mut a, x + 1, y);
        assert!(matches!(a.overlay, Some(Overlay::Usage(_))), "{chip}");
        let t = render(&mut a, 120, 30);
        assert!(
            t.contains("Usage") && t.contains("This thread") && t.contains("Limits"),
            "{t}"
        );
        press(&mut a, KeyCode::Esc);
        assert!(a.overlay.is_none());
    }
}

#[test]
fn usage_fits_a_phone_and_scrolls_where_the_screen_is_short() {
    let (mut a, _l) = scene("usage");
    for (w, h) in [(60u16, 30u16), (45, 40), (40, 40), (100, 30)] {
        let t = render(&mut a, w, h);
        for want in [
            "Usage",
            "This thread",
            "context",
            "46K / 256K",
            "Tokens",
            "cache read",
            "Limits",
            "Session (5h)",
            "Weekly · all models",
            "82%",
        ] {
            assert!(t.contains(want), "{w}x{h}: {want}\n{t}");
        }
        assert!(
            t.lines().all(|l| l.chars().count() <= w as usize),
            "{w}\n{t}"
        );
        // Nothing of the content is cut (no row is longer than the card's text).
        let Some(Overlay::Usage(u)) = &a.overlay else {
            panic!()
        };
        let iw = modal::inner_w(w, 84);
        for l in u.lines(iw, ui::unix_secs()) {
            assert!(l.width() <= iw, "{w}: {l}");
        }
    }
    // A short screen: the top first, the end after End; the keys say so.
    let short = render(&mut a, 60, 12);
    assert!(
        short.contains("This thread") && !short.contains("Weekly") && short.contains("↑↓:scroll"),
        "{short}"
    );
    press(&mut a, KeyCode::End);
    let end = render(&mut a, 60, 12);
    assert!(
        end.contains("History") && end.contains("loading…") && !end.contains("This thread"),
        "{end}"
    );
    press(&mut a, KeyCode::Home);
    assert!(render(&mut a, 60, 12).contains("This thread"));
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
}

#[test]
fn usage_opened_from_the_slash_popup_closes_it_covers_the_transcript_and_shows_real_tokens() {
    use super::tests_feel::ev;
    let (mut a, _l) = app();
    let id = "5c0de000-9";
    open(&mut a, id, State::Idle);
    let long =
        "BLEEDWORD in the middle of a line of the answer that runs on and on, wider than the card";
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "hello"})),
            ev(id, 2, EventKind::AgentText, json!({"text": long})),
        ],
    );
    // What a turn of Claude reports: every kind of token, the context against its window.
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-4-7".into()),
            input_tokens: 12_400,
            output_tokens: 3_400,
            cache_read_tokens: 48_000,
            cache_write_tokens: 0,
            context_window: Some(200_000),
            context_used: 61_000,
            ..Default::default()
        },
    );
    typed(&mut a, "/usage");
    let before = render(&mut a, 120, 30);
    assert!(
        before.contains("commands") && before.contains("Tab:accept"),
        "{before}"
    );
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.overlay, Some(Overlay::Usage(_))));
    let t = render(&mut a, 120, 30);
    // The popup and its footer are gone with the prompt's line they completed.
    assert!(!t.contains("commands") && !t.contains("Tab:accept"), "{t}");
    // The card has a ground of its own: nothing of the transcript shows around it.
    assert!(!t.contains("BLEEDWORD") && !t.contains("hello"), "{t}");
    let card = t.lines().find(|l| l.contains("Usage")).unwrap();
    let (x0, x1) = (card.find('╭').unwrap(), card.rfind('╮').unwrap());
    for (row, l) in t.lines().enumerate() {
        let cells: Vec<char> = l.chars().collect();
        let outside = cells
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < x0 || *i > x1 + 2)
            .all(|(_, c)| *c == ' ');
        assert!(outside, "row {row} has cells outside the card\n{t}");
    }
    // Real numbers, and only the kinds that were reported (cache write was 0: no empty bar).
    for want in [
        "61K / 200K",
        "input",
        "12K",
        "output",
        "3.4K",
        "cache read",
        "48K",
    ] {
        assert!(t.contains(want), "lacks {want}\n{t}");
    }
    assert!(!t.contains("cache write"), "{t}");
    // An agent that reports no tokens at all says so in one row instead of four empty bars.
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            context_window: Some(200_000),
            context_used: 61_000,
            ..Default::default()
        },
    );
    press(&mut a, KeyCode::Esc);
    a.open_usage();
    let t = render(&mut a, 120, 30);
    assert!(
        t.contains("not reported by this agent") && !t.contains("░░░░ 0"),
        "{t}"
    );
    // Esc gives the prompt back, with no popup.
    press(&mut a, KeyCode::Esc);
    let t = render(&mut a, 120, 30);
    assert!(t.contains("BLEEDWORD") && !t.contains("commands"), "{t}");
}

#[test]
fn home_has_the_logo_and_tagline_centred_on_top_and_two_columns_under_them() {
    use ratatui::layout::Position;
    let (mut a, _l) = app();
    a.t3 = vec![];
    for n in 1..=3 {
        let t = super::tests_look::thread(
            &format!("c004aa11-{n}"),
            rip_proto::State::Idle,
            &format!("work {n}"),
            1_700_000_000_000 + n,
        );
        a.upsert(t);
    }
    let centre = |r: ratatui::layout::Rect| 2 * r.x + r.width;
    let wide = a.home_geo(ratatui::layout::Rect::new(0, 0, 120, 40));
    let (m0, m1) = (wide.menu[0], wide.menu[1]);
    // Logo, tagline, menu: top to bottom, the first two on the card's centre line.
    assert!(wide.tagline.y >= wide.logo.bottom() && m0.y > wide.tagline.y);
    assert!(centre(wide.logo).abs_diff(centre(wide.card)) <= 1);
    assert!(centre(wide.tagline).abs_diff(centre(wide.card)) <= 1);
    // The recent threads are the right column, from the menu's first row.
    assert_eq!((m1.x, m1.y), (m0.x, m0.y + 1));
    assert_eq!(wide.recent_title.y, m0.y);
    assert!(wide.recent_title.x >= m0.right() && wide.recent[0].y == m0.y + 1);
    assert!(wide.card.contains(Position::new(m0.x, m0.y)));
    // The card is high on the screen: more room under it than over it.
    assert!(wide.card.y - 1 < 40 - wide.card.bottom() - 6);
    let t = render(&mut a, 120, 40);
    assert!(t.contains("New thread") && t.contains(logo::TAGLINE), "{t}");
    // A click on a row of the box does what the row does.
    let (x, y) = at(&t, "Quit");
    click(&mut a, x, y);
    assert!(a.quit);
    // Under 68 columns of content the columns stack: the recent threads under the menu.
    let narrow = a.home_geo(ratatui::layout::Rect::new(0, 0, 70, 40));
    assert!(narrow.menu[0].y >= narrow.tagline.bottom());
    assert!(
        narrow
            .recent
            .first()
            .is_none_or(|r| r.y > narrow.menu[3].y && r.x == narrow.menu[0].x)
    );
    // A short screen drops the big logo for the one-row mark, then for nothing at all.
    let short = a.home_geo(ratatui::layout::Rect::new(0, 0, 120, 16));
    assert!(short.logo.height <= 1 && short.menu.len() == 4);
    assert!(short.menu[3].bottom() <= short.tip.y);
}

/// Writes the screens of this stage to `$RIP_DUMP_DIR` (run with `COLORTERM=truecolor`).
#[test]
fn dump_the_b2_screens() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let t =
        th::Theme::by_name(&std::env::var("RIP_DUMP_THEME").unwrap_or("terminal".into())).unwrap();
    for name in ["home", "help", "usage", "mode"] {
        for (w, h) in [(100, 30), (60, 30), (120, 32)] {
            if w == 120 && name != "home" {
                continue;
            }
            let (mut a, _l) = scene(name);
            let buf = th::scoped(t, || draw(&mut a, w, h));
            let stem = format!("{name}-{w}");
            std::fs::write(Path::new(&dir).join(format!("{stem}.txt")), text(&buf)).unwrap();
            std::fs::write(Path::new(&dir).join(format!("{stem}.ansi.txt")), ansi(&buf)).unwrap();
        }
    }
}
