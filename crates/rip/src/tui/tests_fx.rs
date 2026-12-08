//! The GUI feel (`feel.rs`, `links.rs`): clickable footer hints, the pointer shape and the highlight
//! under the pointer, a scrollbar that drags, links in a drawn frame, and the header that always
//! shows the limits, the estimate and the context.

use super::tests_feel::{app, ev, open, press, render, thread};
use super::theme as th;
use super::ui::unix_secs;
use super::*;
use ratatui::{
    Terminal, TerminalOptions, Viewport,
    backend::{CrosstermBackend, TestBackend},
    buffer::Buffer,
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
    style::Modifier,
};

fn mouse(a: &mut App, kind: MouseEventKind, column: u16, row: u16) {
    let m = MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    if kind == MouseEventKind::Moved {
        // What the loop does with a motion report.
        let at = Position::new(column, row);
        a.hover = a.hit_at(at);
        a.fx.at = Some(at);
    } else {
        a.mouse_event(m);
    }
}

fn click(a: &mut App, column: u16, row: u16) {
    mouse(a, MouseEventKind::Down(MouseButton::Left), column, row);
    mouse(a, MouseEventKind::Up(MouseButton::Left), column, row);
}

fn frame(a: &mut App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    term.backend().buffer().clone()
}

fn row_of(text: &str, needle: &str) -> (u16, u16) {
    let (y, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?}\n{text}"));
    let x = line[..line.find(needle).unwrap()].chars().count();
    (x as u16, y as u16)
}

#[test]
fn a_click_on_a_footer_hint_does_what_its_key_does() {
    let (mut a, _l) = app();
    let id = "fx00aa11-1";
    open(&mut a, id, State::Running);
    a.input = "now".into();
    let text = render(&mut a, 120, 24);
    // Ctrl+s is the other follow-up: with Enter steering, it queues.
    let (x, y) = row_of(&text, "Ctrl+s:queue");
    click(&mut a, x + 2, y);
    assert_eq!(a.job.take().expect("a job").mode, "queue");
    // `?:help` opens the key list, `Ctrl+t:expand tools` flips the tool groups.
    let (x, y) = row_of(&text, "?:help");
    click(&mut a, x, y);
    assert!(matches!(a.overlay, Some(Overlay::List(_))));
    a.overlay = None;
    let before = a.tools_open;
    let (x, y) = row_of(&render(&mut a, 120, 24), "Ctrl+t:expand tools");
    click(&mut a, x + 1, y);
    assert_ne!(a.tools_open, before);
    // Hints that are not actions of their own (`Esc Esc` while idle is stop: not clickable then).
    let (x, y) = row_of(&render(&mut a, 120, 24), "Shift+Tab:mode");
    assert!(a.hit_at(Position::new(x, y)).is_some());
}

#[test]
fn hover_lifts_what_a_click_would_hit_and_sets_the_pointer() {
    let (mut a, _l) = app();
    a.mouse = true;
    a.fx.caps.pointer = true;
    open(&mut a, "fx00aa11-2", State::Idle);
    let text = render(&mut a, 100, 24);
    let (x, y) = row_of(&text, "?:help");
    let plain = frame(&mut a, 100, 24);
    mouse(&mut a, MouseEventKind::Moved, x, y);
    assert_eq!(a.pointer_shape(), "pointer");
    let lifted = frame(&mut a, 100, 24);
    assert_ne!(
        plain[(x, y)].style(),
        lifted[(x, y)].style(),
        "the hint is lifted"
    );
    assert_eq!(
        plain[(x + 20, y)].style(),
        lifted[(x + 20, y)].style(),
        "only the hint"
    );
    // The prompt and the transcript select text; the rest is the arrow.
    let (px, py) = row_of(&text, "❯");
    mouse(&mut a, MouseEventKind::Moved, px + 4, py);
    assert_eq!(a.pointer_shape(), "text");
    let top = a.chat_at.0.y + 1;
    mouse(&mut a, MouseEventKind::Moved, 5, top);
    assert_eq!(a.pointer_shape(), "text");
    mouse(&mut a, MouseEventKind::Moved, 5, 0);
    assert_eq!(a.pointer_shape(), "default");
}

#[test]
fn the_pointer_shows_a_chip_as_a_pill_a_button_as_a_link_and_a_row_as_a_lifted_row() {
    let (mut a, _l) = app();
    a.mouse = true;
    a.fx.caps.pointer = true;
    let id = "fx00aa11-9";
    open(&mut a, id, State::Idle);
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::AgentText,
            json!({"text": "Here:\n\n```sh\nls\n```"}),
        )],
    );
    let json = r#"{"provider":"claude","model":"claude-opus-5-5","input_tokens":1,"output_tokens":1,
        "cache_read_tokens":0,"cache_write_tokens":0,"cost_usd":1.0,"context_used":226670,
        "context_window":1000000}"#;
    let m = rip_proto::Rpc::notification(
        "usage",
        json!({"thread": id, "usage": serde_json::from_str::<Value>(json).unwrap()}),
    );
    a.net(usage(m).expect("a usage message"));
    let groknight = th::Theme::by_name("groknight").unwrap();
    let (rest, hover, bg) = th::scoped(groknight, || {
        let rest = frame(&mut a, 100, 24);
        let hover = th::HOVER.bg_color();
        let r = a.hit_named("usage").expect("the context chip").0;
        mouse(&mut a, MouseEventKind::Moved, r.x + 2, r.y);
        (rest, (r, frame(&mut a, 100, 24)), hover)
    });
    // The chip: the surface behind it, and a space on each side of it (a pill); not further.
    let (r, lit) = hover;
    for x in r.x - 1..=r.right() {
        assert_eq!(lit[(x, r.y)].bg, bg, "{x}: the pill");
        assert_ne!(rest[(x, r.y)].bg, bg, "{x}");
    }
    assert_ne!(lit[(r.x - 2, r.y)].bg, bg, "the pill is one space wider");
    // [Copy]: no block behind it, its letters underlined (the quiet grey turned to the text colour).
    let (lit, plain, r) = th::scoped(groknight, || {
        let plain = frame(&mut a, 100, 24);
        let r = a.hit_named("copy").expect("the copy button").0;
        mouse(&mut a, MouseEventKind::Moved, r.x + 1, r.y);
        (frame(&mut a, 100, 24), plain, r)
    });
    for x in r.x..r.right() {
        let (p, l) = (&plain[(x, r.y)], &lit[(x, r.y)]);
        assert_eq!(p.bg, l.bg, "{x}: no block");
        if !l.symbol().trim().is_empty() {
            assert!(l.modifier.contains(Modifier::UNDERLINED), "{x}");
        }
    }
    // A row of a list keeps the lift across its width (a footer hint is a button: no block).
    let (lit, r) = th::scoped(groknight, || {
        let r = a.hit_named("key:help").expect("a footer hint").0;
        mouse(&mut a, MouseEventKind::Moved, r.x, r.y);
        (frame(&mut a, 100, 24), r)
    });
    assert!(lit[(r.x, r.y)].modifier.contains(Modifier::UNDERLINED));
    assert_ne!(lit[(r.x, r.y)].bg, bg);
}

fn long_thread(a: &mut App, id: &str, n: u64) {
    open(a, id, State::Idle);
    let mut evs = vec![];
    for i in 0..n {
        evs.push(ev(
            id,
            2 * i + 1,
            EventKind::UserMsg,
            json!({"text": format!("q{i}")}),
        ));
        evs.push(ev(
            id,
            2 * i + 2,
            EventKind::AgentText,
            json!({"text": format!("answer {i}")}),
        ));
    }
    a.events.insert(id.into(), evs);
}

#[test]
fn the_scrollbar_drags_the_view() {
    let (mut a, _l) = app();
    a.mouse = true;
    long_thread(&mut a, "fx00aa11-3", 40);
    render(&mut a, 80, 24);
    let (x, y, h) = a.fx.bar.expect("a bar");
    assert!(h > 5 && a.anchor.1 > h as usize);
    // Down on the top row: the start of the thread. The drag follows the pointer, past the ends too.
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), x, y);
    assert!(a.fx.drag);
    let top = a.scroll;
    assert!(top > 0);
    mouse(
        &mut a,
        MouseEventKind::Drag(MouseButton::Left),
        x,
        y + h / 2,
    );
    let mid = a.scroll;
    assert!(mid < top && mid > 0, "{mid} {top}");
    assert_eq!(a.pointer_shape(), "pointer");
    mouse(
        &mut a,
        MouseEventKind::Drag(MouseButton::Left),
        3,
        y + h + 9,
    );
    assert_eq!(a.scroll, 0, "dragged below the bar: the end");
    mouse(&mut a, MouseEventKind::Up(MouseButton::Left), 3, y + h + 9);
    assert!(!a.fx.drag);
    // Without a press on the bar a drag selects text, it does not scroll.
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 10, y + 2);
    mouse(&mut a, MouseEventKind::Drag(MouseButton::Left), 20, y + 4);
    assert_eq!(a.scroll, 0);
}

/// Where a backend writes, to read it back.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn linked(a: &mut App, id: &str, dir: &std::path::Path, text: &str) {
    let mut t = thread(id, State::Idle);
    t.cwd = dir.display().to_string();
    a.upsert(t);
    a.open_thread(id.into());
    a.events.insert(
        id.into(),
        vec![ev(id, 1, EventKind::AgentText, json!({ "text": text }))],
    );
}

#[test]
fn a_drawn_frame_carries_the_osc_8_links() {
    let (mut a, _l) = app();
    let dir = std::env::temp_dir().join(format!("fx-links-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
    let id = "fx00aa11-4";
    linked(
        &mut a,
        id,
        &dir,
        "edited src/lib.rs:7 in https://github.com/o/r/pull/9 (nope.rs:1)",
    );
    // The terminal does not do links: no escape sequence, the text as it was.
    let text = render(&mut a, 100, 24);
    assert!(
        text.contains("src/lib.rs:7 in https://github.com/o/r/pull/9"),
        "{text}"
    );
    assert_eq!(a.fx.links.len(), 2, "{:?}", a.fx.links);
    // One that does: the bytes a terminal receives for the frame.
    a.fx.caps.links = true;
    let bytes = Shared::default();
    let mut term = Terminal::with_options(
        CrosstermBackend::new(bytes.clone()),
        TerminalOptions {
            viewport: Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 24)),
        },
    )
    .unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let out = String::from_utf8_lossy(&bytes.0.lock().unwrap()).to_string();
    let file = format!("vscode://file{}/src/lib.rs:7", dir.display());
    assert!(
        out.contains(&format!(";{file}\x1b\\l\x1b]8;;\x1b\\")),
        "{out:?}"
    );
    assert!(
        out.contains(";https://github.com/o/r/pull/9\x1b\\"),
        "{out:?}"
    );
    assert!(!out.contains("nope.rs\x1b") && !out.contains("nope.rs:1\x1b"));
    // The text between the links is not linked; every link is closed after its character.
    assert_eq!(
        out.matches("\x1b]8;id=").count(),
        out.matches("\x1b]8;;\x1b\\").count()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_click_on_a_thread_id_opens_that_thread_and_a_drag_over_it_does_not() {
    let (mut a, _l) = app();
    let dir = std::env::temp_dir();
    a.upsert(thread("3f2a1b9c-0000-0000-0000-000000000000", State::Idle));
    linked(&mut a, "fx00aa11-5", &dir, "thread 3f2a1b9c finished");
    let text = render(&mut a, 100, 24);
    let (x, y) = row_of(&text, "3f2a1b9c");
    // A drag that selects is not a click.
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), x + 1, y);
    mouse(&mut a, MouseEventKind::Drag(MouseButton::Left), x + 6, y);
    mouse(&mut a, MouseEventKind::Up(MouseButton::Left), x + 6, y);
    assert_eq!(a.current.as_deref(), Some("fx00aa11-5"));
    press(&mut a, KeyCode::Esc);
    let _ = render(&mut a, 100, 24);
    a.screen = Screen::Thread;
    a.current = Some("fx00aa11-5".into());
    render(&mut a, 100, 24);
    click(&mut a, x + 2, y);
    assert_eq!(
        a.current.as_deref(),
        Some("3f2a1b9c-0000-0000-0000-000000000000")
    );
}

#[test]
fn the_header_always_shows_the_limits_the_estimate_and_the_context() {
    let (mut a, _l) = app();
    let id = "fx00aa11-6";
    open(&mut a, id, State::Idle);
    // The usage as ripd stores it (a real row), through the decoding of both streams.
    let json = r#"{"provider":"claude","model":"claude-opus-5-5","input_tokens":368,"output_tokens":189445,
        "cache_read_tokens":26660204,"cache_write_tokens":1221146,"cost_usd":11.27,"context_used":226670,
        "context_window":1000000,"eco":{"wh_min":299.2,"wh_max":528.8,"gco2_min":1.0,"gco2_max":2.0,
        "ml_min":1.0,"ml_max":2.0}}"#;
    let m = rip_proto::Rpc::notification(
        "usage",
        json!({"thread": id, "usage": serde_json::from_str::<Value>(json).unwrap()}),
    );
    a.net(usage(m).expect("a usage message"));
    let head = |a: &mut App, w| render(a, w, 24).lines().next().unwrap().to_string();
    // No window yet: the context, and the estimate where there is room.
    let h = head(&mut a, 120);
    assert!(h.contains("226K / 1.0M") && h.contains("↯ 414 Wh"), "{h}");
    assert!(!head(&mut a, 80).contains("Wh"));
    // A quiet account still shows its windows (it used to wait for 70%).
    let now = unix_secs();
    let win = |name: &str, pct: f64| rip_proto::Limit {
        provider: "claude".into(),
        window: name.into(),
        used_pct: pct,
        resets_at: now + 4000,
        status: "allowed".into(),
        overage: false,
    };
    a.net(Msg::Limits(vec![
        win("five_hour", 12.0),
        win("seven_day", 3.0),
    ]));
    let h = head(&mut a, 120);
    assert!(
        h.contains("5h ░░░░ 12%") && h.contains("week 3%") && h.contains("↯ 414 Wh"),
        "{h}"
    );
    let h = head(&mut a, 80);
    assert!(
        h.contains("5h 12% ↻") && h.contains("week 3%") && h.contains("226K / 1.0M"),
        "{h}"
    );
    // At a phone's width the context and the 5-hour percentage still fit.
    for w in [40, 45] {
        let h = head(&mut a, w);
        assert!(
            h.contains("226K / 1.0M") && h.contains("5h 12%"),
            "{w}: {h}"
        );
    }
    a.eco = false;
    assert!(!head(&mut a, 120).contains("Wh"));
}
