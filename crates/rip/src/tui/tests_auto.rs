//! Review mode: key specs, named click targets and the caption bar of the autopilot.

use super::auto::{Auto, parse_key};
use super::tests_feel::{app, render};
use super::theme as th;
use super::*;
use crate::demo::script::{Scenario, builtin};

#[test]
fn key_specs_are_the_keys_a_person_presses() {
    let k = |s| parse_key(s).unwrap();
    assert_eq!(k("enter").code, KeyCode::Enter);
    assert_eq!(k("shift+tab").code, KeyCode::BackTab);
    assert_eq!(k("alt+left").modifiers, KeyModifiers::ALT);
    let h = k("ctrl+shift+h");
    assert_eq!(
        (h.code, h.modifiers),
        (
            KeyCode::Char('H'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )
    );
    let s = k("ctrl+s");
    assert_eq!(
        (s.code, s.modifiers),
        (KeyCode::Char('s'), KeyModifiers::CONTROL)
    );
    assert_eq!(k("f2").code, KeyCode::F(2));
    assert!(parse_key("hyper+x").is_err());
    assert!(parse_key("").is_err());
}

#[test]
fn a_named_target_is_found_on_the_drawn_screen_and_the_nth_counts_from_the_top() {
    th::scoped(th::Theme::by_name("groknight").unwrap(), || {
        let (mut a, _l) = app();
        render(&mut a, 120, 40);
        let (first, _) = a.hit_named("menu").expect("Home draws its menu");
        let (second, _) = a.hit_named("menu:1").expect("and more than one row");
        assert!(second.y > first.y);
        assert!(a.hit_named("allow").is_none());
    });
}

#[test]
fn the_caption_bar_takes_the_last_row_and_hides_no_footer() {
    th::scoped(th::Theme::by_name("groknight").unwrap(), || {
        let text = builtin("tour").unwrap();
        let sc = Scenario::parse(text).unwrap();
        let (mut a, _l) = app();
        let plain = render(&mut a, 120, 40);
        let auto = Auto::new(&sc, "rip".into(), "f.toml".into(), false, false).unwrap();
        a.set_auto(auto);
        let shown = render(&mut a, 120, 40);
        let (p, s): (Vec<_>, Vec<_>) = (plain.lines().collect(), shown.lines().collect());
        assert!(s.last().unwrap().contains("step 1/"), "{shown}");
        // The row the screen ends with (Home has no footer: the prompt's box) is still there,
        // just above the bar.
        let foot = s[s.len() - 2];
        assert!(foot.contains('╯'), "{shown}");
        assert!(p[p.len() - 1].contains('╯'), "{plain}");
    });
}

#[test]
fn recording_has_no_bar_and_only_quit_keys_act() {
    th::scoped(th::Theme::by_name("groknight").unwrap(), || {
        let sc = Scenario::parse(builtin("tour").unwrap()).unwrap();
        let (mut a, _l) = app();
        let auto = Auto::new(&sc, "rip".into(), "f.toml".into(), false, false).unwrap();
        a.set_auto(auto.recording(true));
        let shown = render(&mut a, 120, 40);
        assert!(!shown.contains("step 1/"), "{shown}");
        assert!(shown.lines().last().unwrap().contains('╯'), "{shown}");
        let key = |c| Term::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        for c in [' ', '+', '-'] {
            assert!(!a.auto_input(&key(c)));
        }
        assert!(!a.quit);
        a.auto_input(&key('q'));
        assert!(a.quit);
    });
}
