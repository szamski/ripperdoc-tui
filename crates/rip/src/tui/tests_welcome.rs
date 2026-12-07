//! Stage 20, the first run: Home says once where the setup help is, in the Tip row, at a phone's
//! width and a laptop's, and never gets in the way of the logo, the card or the prompt.

use super::tests_feel::app;
use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
};
use unicode_width::UnicodeWidthStr;

fn rows(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect()
}

#[test]
fn the_hint_replaces_only_the_tip_row_at_every_width() {
    let (mut a, _l) = app();
    for (w, h) in [(45, 30), (80, 24), (120, 40)] {
        a.hint = false;
        let plain = rows(&mut a, w, h);
        a.hint = true;
        let hinted = rows(&mut a, w, h);
        let tip = a.home_geo(ratatui::layout::Rect::new(0, 0, w, h)).tip.y as usize;
        assert!(
            plain[tip].contains("Tip: "),
            "{w}x{h}\n{}",
            plain.join("\n")
        );
        for (y, (p, q)) in plain.iter().zip(&hinted).enumerate() {
            if y != tip {
                assert_eq!(p, q, "{w}x{h} row {y} changed");
            }
        }
        let line = &hinted[tip];
        assert!(!line.contains("Tip: "), "{w}x{h}: {line}");
        assert!(line.contains("rip setup skill"), "{w}x{h}: {line}");
        assert!(line.contains("rip doctor"), "{w}x{h}: {line}");
        // Logo block, version, tagline and the menu are all still there.
        let text = hinted.join("\n");
        assert!(text.contains("RipperDoc") && text.contains(env!("CARGO_PKG_VERSION")));
        assert!(text.contains(logo::tagline(0.0, false)) && text.contains("New thread"));
    }
}

#[test]
fn the_longest_wording_that_fits_is_used() {
    let (mut a, _l) = app();
    a.hint = true;
    let tip = |a: &mut App, w, h| {
        let t = a.home_geo(ratatui::layout::Rect::new(0, 0, w, h)).tip.y as usize;
        rows(a, w, h)[t].trim().to_string()
    };
    let wide = tip(&mut a, 120, 40);
    assert!(
        wide.starts_with(
            "New here? rip setup skill installs a guided setup · rip doctor checks your install"
        ),
        "{wide}"
    );
    let phone = tip(&mut a, 45, 30);
    assert!(
        phone.starts_with("New here? rip setup skill · rip doctor") && phone.width() <= 45,
        "{phone}"
    );
}

#[test]
fn esc_dismisses_it_for_good_and_a_typed_prompt_keeps_its_esc() {
    let (mut a, _l) = app();
    assert!(!state::welcomed(&a.home));
    a.hint = true;
    a.input = "draft".into();
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    // Esc cleared the draft, as before; the hint waits for an empty prompt.
    assert!(a.input.is_empty() && a.hint && !state::welcomed(&a.home));
    a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!a.hint && state::welcomed(&a.home));
    assert!(!rows(&mut a, 80, 24).join("\n").contains("New here?"));
}

#[test]
fn a_click_on_the_hint_dismisses_it() {
    let (mut a, _l) = app();
    a.hint = true;
    let (w, h) = (120, 40);
    let out = rows(&mut a, w, h);
    let row = out.iter().position(|l| l.contains("New here?")).unwrap();
    let col = out[row].find("New here?").unwrap() as u16;
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!a.hint && state::welcomed(&a.home));
}

#[test]
fn the_marker_is_a_file_in_the_home_and_a_missing_home_is_made() {
    let home = std::env::temp_dir().join(format!("rf-welcome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    assert!(!state::welcomed(&home));
    state::set_welcomed(&home).unwrap();
    assert!(state::welcomed(&home) && home.join("welcomed").is_file());
}
