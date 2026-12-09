//! The thread sidebar: the flat list, the tree under a parent and what each row says, the card, Ctrl+b, opening by itself on a child
//! or a program (and not again after it was hidden by hand), a click that switches thread, the
//! layout at 160, 120 and 80 columns. `RIP_DUMP_DIR` makes `dump_the_sidebar` write ANSI screens.

use super::{
    keys,
    orch::Orch,
    tests_design::ansi,
    tests_feel::{ctrl, press, serving},
    tests_look::{app, draw, ev, open, text, thread},
    theme as th, *,
};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use std::{os::unix::net::UnixListener, path::Path};

const NOW: i64 = 1_795_000_000_000;
const P: &str = "a0000000-1";
const C1: &str = "a0000000-2";
const C2: &str = "a0000000-3";
const G: &str = "a0000000-4";
const X: &str = "b0000000-1";

fn child(id: &str, of: &str, state: State, title: &str) -> Thread {
    Thread {
        created_by: Some(of.into()),
        ..thread(id, state, title, NOW)
    }
}

fn act(a: &mut App, id: &str, detail: &str) {
    a.act.insert(
        id.into(),
        chat::Act {
            status: "tool".into(),
            detail: Some(detail.into()),
            start: Instant::now() - Duration::from_secs(95),
        },
    );
}

/// The open thread P with two children (and a grandchild), another thread at work, a quiet one
/// and an archived child that must not be listed. The sidebar is on (by hand).
fn family() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 3 * 3_600_000);
    open(&mut a, P, State::Running);
    a.upsert(thread(P, State::Running, "refactor parser", NOW));
    a.upsert(child(C1, P, State::Idle, "the lexer"));
    a.upsert(child(C2, P, State::AwaitingApproval, "the tests"));
    a.upsert(child(G, C1, State::Running, "fuzz it"));
    a.upsert(thread(X, State::Running, "fix login", NOW));
    a.upsert(thread("c0000000-1", State::Idle, "an old chat", NOW));
    a.upsert(Thread {
        archived_at: Some(NOW),
        ..child("a0000000-9", P, State::Idle, "archived kid")
    });
    act(&mut a, P, "Bash: cargo test");
    act(&mut a, G, "Read: lex.rs");
    act(&mut a, X, "Edit: src/login.rs");
    a.side_track(false);
    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

fn render(a: &mut App, w: u16, h: u16) -> String {
    text(&th::scoped(th::Theme::Terminal, || draw(a, w, h)))
}

/// The first `n` columns of every row.
fn left(screen: &str, n: usize) -> String {
    screen
        .lines()
        .map(|l| l.chars().take(n).collect::<String>().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn at(s: &str, needle: &str) -> usize {
    s.find(needle)
        .unwrap_or_else(|| panic!("no {needle:?} in\n{s}"))
}

fn click(a: &mut App, at: Position) {
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        a.mouse_event(MouseEvent {
            kind,
            column: at.x,
            row: at.y,
            modifiers: KeyModifiers::NONE,
        });
    }
}

#[test]
fn the_family_comes_in_tree_order_with_state_and_what_each_does() {
    let (mut a, _l) = family();
    let screen = render(&mut a, 120, 30);
    let side = left(&screen, 32);
    // Every thread in one flat list: what works or waits first, each child under its parent, the
    // quiet ones last. No count, no section headers; an archived child is not listed.
    let order = [
        "THREADS",
        "refactor parser",
        "the lexer",
        "fuzz it",
        "the tests",
        "fix login",
        "an old chat",
    ];
    let pos: Vec<usize> = order.iter().map(|n| at(&side, n)).collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{side}");
    assert!(
        !side.contains("archived kid")
            && !side.contains("Current")
            && !side.contains("Active")
            && !side.contains('┃'),
        "{side}"
    );
    let label = side.lines().find(|l| l.contains("THREADS")).unwrap();
    assert_eq!(label.trim_matches([' ', '│']), "THREADS");
    // A child is indented under its parent, a grandchild under the child.
    let col = |n: &str| {
        let l = side.lines().find(|l| l.contains(n)).unwrap();
        l.chars()
            .take_while(|c| *c != n.chars().next().unwrap())
            .count()
    };
    assert!(col("the lexer") > col("refactor parser"), "{side}");
    assert!(col("fuzz it") > col("the lexer"), "{side}");
    // Under each title: the agent, the state and how long a working thread has been at it (or
    // since a quiet one did anything); a thread that waits for the user says so.
    assert!(side.contains("claude · needs you"), "{side}");
    let sub = |title: &str| {
        let l: Vec<&str> = side.lines().collect();
        let i = l.iter().position(|l| l.contains(title)).unwrap();
        l[i + 1].trim_matches([' ', '│']).to_string()
    };
    assert_eq!(sub("the lexer"), "claude · idle 3h", "{side}");
    assert_eq!(sub("refactor parser"), "claude · running 1m35s", "{side}");
    let quiet = side.lines().find(|l| l.contains("the lexer")).unwrap();
    let busy = side
        .lines()
        .find(|l| l.contains("refactor parser"))
        .unwrap();
    // Working rows have the spinner, a quiet one the hollow dot.
    assert!(busy.chars().any(|c| "⠋⠙⠹⠸⠼⠴⠦⠧".contains(c)), "{busy}");
    assert!(quiet.contains('○'), "{quiet}");
    // The separator closes the column and the thread view keeps the rest.
    assert!(
        screen
            .lines()
            .skip(2)
            .take(20)
            .all(|l| l.chars().nth(31) == Some('│')),
        "{screen}"
    );
    assert!(
        screen.contains("[esc] stop") && !screen.contains("Esc Esc:stop"),
        "{screen}"
    );
}

#[test]
fn with_one_thread_it_says_so_and_on_home_it_lists_what_works() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Idle);
    a.side.shown = true;
    a.side.manual = true;
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(
        side.contains("THREADS") && side.contains("fix the build"),
        "{side}"
    );
    // Home: no open thread, all of them; the menu moves right of the column.
    let (mut a, _l) = family();
    a.screen = Screen::Home;
    a.current = None;
    let screen = render(&mut a, 120, 30);
    let side = left(&screen, 32);
    assert!(side.contains("fix login"), "{side}");
    assert!(side.contains("refactor parser"), "{side}");
    assert!(
        side.contains("an old chat"),
        "the quiet ones are listed too: {side}"
    );
    let (menu, _) = a.hit_named("menu").expect("Home draws its menu");
    assert!(menu.x >= 32, "{menu:?}");
}

#[test]
fn ctrl_b_shows_it_with_the_keys_and_hides_it_again() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Idle);
    a.upsert(child(C1, P, State::Idle, "the lexer"));
    assert!(!left(&render(&mut a, 120, 30), 32).contains("THREADS"));
    ctrl(&mut a, 'b');
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(
        side.contains("THREADS") && side.contains("the lexer"),
        "{side}"
    );
    assert!(
        side.contains("Esc:back"),
        "the keys are the sidebar's: {side}"
    );
    // The cursor is on the open thread; Down goes to its child, Enter opens it.
    press(&mut a, KeyCode::Down);
    render(&mut a, 120, 30);
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.current.as_deref(), Some(C1));
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(
        side.contains("THREADS") && !side.contains("Esc:back") && !side.contains("Ctrl+b:hide"),
        "it keeps its place, the prompt has the keys, nothing is drawn under the list: {side}"
    );
    // Typing goes to the prompt; Esc from the sidebar does not leave the thread.
    ctrl(&mut a, 'b');
    ctrl(&mut a, 'b');
    render(&mut a, 120, 30);
    press(&mut a, KeyCode::Esc);
    assert_eq!(a.screen, Screen::Thread);
    typed_a(&mut a);
    assert_eq!(a.input, "a");
    ctrl(&mut a, 'b');
    assert!(!left(&render(&mut a, 120, 30), 32).contains("THREADS"));
}

fn typed_a(a: &mut App) {
    press(a, KeyCode::Char('a'));
}

#[test]
fn it_opens_by_itself_for_a_child_or_a_program_and_not_again_after_a_hand_hid_it() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Running);
    // One thread: hidden. A thread list on connect is the baseline, not news.
    a.side_track(false);
    render(&mut a, 120, 30);
    assert!(!a.side_open());
    a.upsert(child(C1, P, State::Running, "the lexer"));
    assert!(a.side_open(), "a child of the open thread");
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(side.contains("the lexer"), "{side}");
    // Hidden by hand: the next child does not bring it back, for this thread.
    ctrl(&mut a, 'b');
    assert!(!a.side_open());
    a.upsert(child(C2, P, State::Running, "the tests"));
    assert!(!a.side_open());
    // A program does not either, there; on another thread it does.
    a.upsert(program("login", State::Running));
    assert!(!a.side_open());
    open(&mut a, X, State::Idle);
    a.side_track(false);
    a.upsert(program("signup", State::Running));
    assert!(a.side_open(), "a program started");
    // Showing it by hand forgives the thread.
    open(&mut a, P, State::Running);
    a.side_track(false);
    assert!(a.side.declined.contains(P));
    show_by_hand(&mut a);
    assert!(a.side_open() && !a.side.declined.contains(P));
}

/// What Ctrl+b does when the sidebar is not on screen.
fn show_by_hand(a: &mut App) {
    a.side.shown = false;
    render(a, 120, 30);
    ctrl(a, 'b');
    render(a, 120, 30);
}

fn program(slug: &str, state: State) -> Thread {
    Thread {
        role: Role::Coordinator {
            program: slug.into(),
        },
        ..thread(
            &format!("d{:07}-1", slug.len()),
            state,
            &format!("orchestrate {slug}"),
            NOW,
        )
    }
}

#[test]
fn it_does_not_open_by_itself_on_a_narrow_terminal_but_ctrl_b_shows_it_down_to_60() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Running);
    a.side_track(false);
    a.upsert(child(C1, P, State::Running, "the lexer"));
    assert!(a.side_open());
    for w in [99u16, 80] {
        let screen = render(&mut a, w, 30);
        assert!(!screen.contains("THREADS"), "{w}\n{screen}");
        assert!(a.hit_named("side").is_none(), "{w}");
    }
    // Wider it appears; by hand it also does at 80 and 60, in a narrower column.
    assert!(left(&render(&mut a, 100, 30), 32).contains("THREADS"));
    show_by_hand(&mut a);
    for (w, col) in [(80u16, 26), (60, 24)] {
        let screen = render(&mut a, w, 30);
        let side = left(&screen, col);
        assert!(
            side.contains("THREADS") && side.contains("the lexer"),
            "{w}\n{screen}"
        );
        assert!(
            screen.lines().all(|l| l.chars().count() <= w as usize),
            "{screen}"
        );
        assert_eq!(a.side.rect.width, col as u16, "{w}");
    }
    // Under 60 there is no room: it says so.
    ctrl(&mut a, 'b');
    render(&mut a, 59, 30);
    ctrl(&mut a, 'b');
    assert!(a.status.contains("60 columns"), "{}", a.status);
    assert!(!render(&mut a, 59, 30).contains("THREADS"));
}

#[test]
fn a_click_on_a_row_opens_that_thread_and_the_rows_are_named_targets() {
    let (mut a, _l) = family();
    render(&mut a, 120, 30);
    assert!(a.hit_named("side").is_some());
    // Named for review mode: the nth row of the sidebar from the top (0: the open thread).
    let (r0, h0) = a.hit_named("side").unwrap();
    let (r3, _) = a.hit_named("side:3").unwrap();
    // The open thread is a card: its two lines and the edge above and below.
    assert!(r3.y > r0.y && r0.height == 4, "{r0:?} {r3:?}");
    assert!(matches!(h0, Hit::Side(_)));
    let (r1, _) = a.hit_named("side:1").unwrap();
    // Hover lights the row; a click opens it.
    a.hover = a.hit_at(Position::new(r1.x + 3, r1.y));
    assert!(matches!(a.hover, Some(Hit::Side(_))));
    click(&mut a, Position::new(r1.x + 3, r1.y));
    assert_eq!(a.current.as_deref(), Some(C1));
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(side.contains("refactor parser"), "the family stays: {side}");
    assert_eq!(a.side.drawn.len(), 7, "the label and six threads");
}

/// The open thread P with `working` children at work and `quiet` idle ones after them.
fn crowd(working: usize, quiet: usize) -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 3_600_000);
    open(&mut a, P, State::Running);
    a.upsert(thread(P, State::Running, "audit", NOW));
    for i in 0..working {
        a.upsert(child(
            &format!("a1{i:06}-1"),
            P,
            State::Running,
            &format!("busy {i}"),
        ));
    }
    for i in 0..quiet {
        a.upsert(child(
            &format!("a2{i:06}-1"),
            P,
            State::Idle,
            &format!("quiet {i}"),
        ));
    }
    a.side_track(false);
    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

#[test]
fn a_crowd_folds_its_quiet_threads_and_a_click_lists_them() {
    let (mut a, _l) = crowd(6, 6);
    let side = left(&render(&mut a, 120, 60), 32);
    // Eight are listed, what works among them; the rest fold under `+ 5 more`.
    assert!(side.contains("THREADS"), "{side}");
    assert!(
        side.contains("busy 5") && side.contains("quiet 0"),
        "{side}"
    );
    assert!(
        !side.contains("quiet 1") && side.contains("+ 5 more"),
        "{side}"
    );
    // The row is a target, named for review mode; a click lists the rest, another folds them again
    // with the cursor on the row.
    let (r, h) = a.hit_named("side-section").expect("the overflow row");
    assert!(matches!(h, Hit::SideHead(_)));
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 60), 32);
    assert!(
        side.contains("quiet 5") && side.contains("show fewer"),
        "{side}"
    );
    let (r, _) = a.hit_named("side-section").unwrap();
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 60), 32);
    assert!(
        !side.contains("quiet 5") && side.contains("+ 5 more"),
        "{side}"
    );
}

#[test]
fn what_works_or_leads_to_the_open_thread_is_never_folded_and_one_quiet_row_is_listed() {
    // Nine at work: all listed past the cap of eight; nothing to fold.
    let (mut a, _l) = crowd(9, 0);
    let side = left(&render(&mut a, 120, 60), 32);
    assert!(side.contains("busy 8") && !side.contains("more"), "{side}");
    // One quiet row past the cap is not worth a row of its own.
    let (mut a, _l) = crowd(8, 1);
    let side = left(&render(&mut a, 120, 60), 32);
    assert!(side.contains("quiet 0") && !side.contains("more"), "{side}");
    // The open thread is listed wherever it is: it is on the way, and a quiet one.
    let (mut a, _l) = crowd(0, 12);
    a.current = Some("a2000011-1".into());
    let side = left(&render(&mut a, 120, 60), 32);
    assert!(side.contains("quiet 11"), "{side}");
}

#[test]
fn with_nothing_to_list_it_has_a_header_and_says_what_goes_there() {
    let (mut a, _l) = app();
    a.screen = Screen::Home;
    a.side.shown = true;
    a.side.manual = true;
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(side.contains("THREADS"), "{side}");
    assert!(
        side.contains("No threads yet.") && side.contains("are listed here."),
        "{side}"
    );
}

/// The pointer lifts a row with a faint raised ground and no border; the cursor is the card with a
/// stronger tint; no row has the accent bar of the first pass.
#[test]
fn the_pointer_lifts_a_row_without_a_border_and_the_cursor_takes_the_card() {
    let (mut a, _l) = family();
    let t = th::Theme::by_name("ripperdoc").unwrap();
    render(&mut a, 120, 30);
    a.hover = a.hit_named("side:1").map(|(_, h)| h);
    let (buf, hover, bg) = th::scoped(t, || {
        (
            draw(&mut a, 120, 30),
            th::HOVER.bg_color(),
            th::BG.bg_color(),
        )
    });
    let (r1, _) = a.hit_named("side:1").unwrap();
    // The box of a card: its two lines and the edge rows above and below them, all with the faint
    // ground and nothing drawn round it.
    assert_eq!(r1.height, 4, "{r1:?}");
    for y in r1.top()..r1.bottom() {
        // The row is a child: the box starts at the indent.
        for x in [3, 8, 29] {
            assert_eq!(buf[(x, y)].bg, hover, "{x},{y}");
        }
        for x in [0, 1, 2, 30, 31] {
            assert_eq!(
                buf[(x, y)].bg,
                bg,
                "outside the box stays the ground: {x},{y}"
            );
        }
    }
    assert_eq!(buf[(8, r1.bottom())].bg, bg, "the row below the box");
    let screen = text(&buf);
    assert!(!screen.contains('┃'), "{screen}");
    let corners = left(&screen, 32)
        .lines()
        .filter(|l| l.contains('▔'))
        .count();
    assert_eq!(corners, 1, "only the open thread is a card");
    // The cursor on that row: it is the card, with the tint lifted.
    a.hover = None;
    a.side.focus = true;
    a.side.sel = a
        .side
        .drawn
        .iter()
        .position(|t| *t == Some(side::Target::Thread(C1.into())))
        .unwrap();
    let buf = th::scoped(t, || draw(&mut a, 120, 30));
    let (x, y) = card(&buf, "the lexer");
    assert_eq!(buf[(x, y)].symbol(), "🭽", "the quiet thread is a card too");
    assert_eq!(buf[(x, y)].fg, th::scoped(t, || th::BORDER_FOCUS.color()));
    assert_eq!(
        buf[(x + 3, y + 1)].bg,
        th::scoped(t, || th::HILITE.bg_color())
    );
}

/// The top-left corner of the card the thread titled `title` is in.
fn card(buf: &ratatui::buffer::Buffer, title: &str) -> (u16, u16) {
    let screen = text(buf);
    let y = screen
        .lines()
        .position(|l| l.chars().take(32).collect::<String>().contains(title))
        .unwrap_or_else(|| panic!("no {title:?} in\n{screen}")) as u16;
    let line = screen.lines().nth(y as usize - 1).unwrap();
    let x = line.chars().position(|c| c == '🭽').unwrap_or(0) as u16;
    (x, y - 1)
}

#[test]
fn a_program_row_opens_its_view() {
    let (mut a, l) = app();
    let coordinator = program("login", State::Running);
    let id = coordinator.id.clone();
    a.upsert(coordinator);
    a.upsert(Thread {
        role: Role::Worker {
            program: "login".into(),
            parent: id.clone(),
            unit: "u1".into(),
        },
        ..thread("e0000000-1", State::Running, "worker u1", NOW)
    });
    a.screen = Screen::Thread;
    a.current = Some(id);
    a.side.shown = true;
    a.side.manual = true;
    let _rx = serving(l, |_, _| json!([]));
    let side = left(&render(&mut a, 120, 30), 32);
    assert!(side.contains("login") && side.contains("1/1"), "{side}");
    assert!(side.contains("worker u1"), "{side}");
    let (r, _) = a
        .hit_named("side-program")
        .expect("the program row is a target");
    click(&mut a, Position::new(r.x + 2, r.y));
    let Some(Overlay::Orch(Orch::Program(v))) = &a.overlay else {
        panic!("no program view")
    };
    assert_eq!(v.program, "login");
}

#[test]
fn the_wheel_over_it_scrolls_the_column_and_not_the_transcript() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Running);
    for i in 0..14 {
        a.upsert(thread(
            &format!("f{i:07}-1"),
            State::Running,
            &format!("job {i:02}"),
            NOW,
        ));
    }
    a.side.shown = true;
    a.side.manual = true;
    // The view follows the open thread (the last of them, it works the least recently)...
    let side = left(&render(&mut a, 120, 24), 32);
    assert!(
        side.contains("fix the build") && !side.contains("job 00"),
        "{side}"
    );
    // ... until the wheel takes it away.
    for _ in 0..30 {
        a.mouse_event(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        render(&mut a, 120, 24);
    }
    let side = left(&render(&mut a, 120, 24), 32);
    assert!(
        side.contains("job 00") && !side.contains("fix the build"),
        "{side}"
    );
    assert_eq!(a.scroll, 0);
    // Over the transcript the wheel is the transcript's.
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 70,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    assert!(a.scroll > 0);
    // The clock ticks for the spinners while a visible column has a working thread.
    assert!(a.side_spins());
}

#[test]
fn the_layout_at_160_120_and_80_columns_with_and_without_the_sidebar() {
    for (w, col) in [(160u16, 32usize), (120, 32), (80, 26)] {
        let (mut a, _l) = family();
        a.side.manual = true;
        let with = render(&mut a, w, 30);
        assert!(
            with.lines().all(|l| l.chars().count() <= w as usize),
            "{w}\n{with}"
        );
        assert!(left(&with, col).contains("THREADS"), "{w}\n{with}");
        // The thread view (the prompt) starts right of the column, and nothing is drawn under it.
        let prompt = |s: &str| {
            s.lines()
                .find(|l| l.contains('❯'))
                .unwrap()
                .chars()
                .take_while(|c| *c != '❯')
                .count()
        };
        assert!(prompt(&with) >= col, "{w}\n{with}");
        assert!(!with.contains("Ctrl+b:hide"), "{w}\n{with}");
        a.side.shown = false;
        let without = render(&mut a, w, 30);
        assert!(prompt(&without) < col, "{w}\n{without}");
        assert!(!without.contains("THREADS"), "{w}");
        assert_eq!(a.side.rect.width, 0);
        assert!(a.hit_named("side").is_none());
    }
}

/// A thread that finished a minute ago, and one on another machine, under the open thread.
fn more_threads(a: &mut App) {
    a.upsert(Thread {
        updated_at: a.now_ms.unwrap() - 60_000,
        ..child("a0000000-5", P, State::Idle, "docs page")
    });
    let dial: hosts::Dial = Arc::new(|| anyhow::bail!("not dialled here"));
    a.peers.push(hosts::Peer::new("vps", dial));
    a.upsert(child("vps/a0000000-6", P, State::Idle, "deploy smoke"));
}

/// The Figma design: each thread a glyph and two lines (`agent · state time`), one blank line
/// between rows, the thread that needs the user in the attention colour on its second line.
#[test]
fn a_row_is_a_glyph_a_title_and_agent_state_time_with_a_blank_line_between_rows() {
    let (mut a, _l) = family();
    more_threads(&mut a);
    // Nothing is open: no card, only rows.
    a.screen = Screen::Home;
    a.current = None;
    let side = left(&render(&mut a, 120, 40), 32);
    let rows: Vec<&str> = side.lines().collect();
    let sub = |title: &str| {
        let i = rows.iter().position(|l| l.contains(title)).unwrap();
        let glyph = rows[i].trim_start().chars().next().unwrap();
        (
            glyph,
            rows[i + 1].trim_matches([' ', '│']).to_string(),
            rows[i + 2].trim_matches([' ', '│']).to_string(),
            // The glyph column, then the text: both lines start at the same place.
            rows[i]
                .find(title)
                .map(|b| rows[i][..b].chars().count())
                .unwrap()
                - rows[i + 1].chars().position(char::is_alphabetic).unwrap(),
        )
    };
    assert_eq!(sub("refactor parser").1, "claude · running 1m35s", "{side}");
    assert_eq!(sub("refactor parser").0, '⠋');
    assert_eq!(sub("the tests").0, '◆', "{side}");
    assert_eq!(sub("the tests").1, "claude · needs you", "{side}");
    assert_eq!(sub("docs page").0, '✓', "{side}");
    assert_eq!(sub("docs page").1, "claude · done", "{side}");
    assert_eq!(sub("the lexer").0, '○');
    assert_eq!(sub("the lexer").1, "claude · idle 3h", "{side}");
    assert_eq!(sub("deploy smoke").0, '⇄');
    assert_eq!(sub("deploy smoke").1, "claude · on vps", "{side}");
    for t in [
        "refactor parser",
        "the tests",
        "docs page",
        "the lexer",
        "deploy smoke",
    ] {
        assert!(sub(t).2.is_empty(), "one blank line after {t}\n{side}");
        assert_eq!(sub(t).3, 0, "{t}: the text column\n{side}");
    }
    assert!(!side.contains('╭') && !side.contains('┃'), "{side}");
    // With surfaces and nothing selected the waiting thread is its glyph and second line in the
    // attention colour, no card; the others keep their muted second line.
    let t = th::Theme::by_name("ripperdoc").unwrap();
    let buf = th::scoped(t, || draw(&mut a, 120, 40));
    let screen = text(&buf);
    let y = screen
        .lines()
        .position(|l| l.contains("the tests"))
        .unwrap() as u16;
    let attn = th::scoped(t, || th::ATTENTION.color());
    assert_eq!(buf[(5, y)].symbol(), "◆");
    assert_eq!(buf[(5, y)].fg, attn);
    assert_eq!(buf[(7, y + 1)].fg, attn, "the second line");
    assert_eq!(buf[(7, y + 1)].bg, th::scoped(t, || th::BG.bg_color()));
    let y = screen
        .lines()
        .position(|l| l.contains("the lexer"))
        .unwrap() as u16;
    assert_eq!(buf[(7, y + 1)].fg, th::scoped(t, || th::MUTED.color()));
}

/// The selected row is a card, as the design draws the thread that needs you: a rounded box, its
/// border the colour of the state at half strength on a tenth of it (yellow running, green done,
/// the strong line colour on the raised ground when quiet), the title primary, the glyph and,
/// for a waiting thread, the second line in the colour. The cursor is the card with the colour at
/// full strength on a fifth of it.
#[test]
fn the_selected_row_is_a_card_in_the_colour_of_its_state() {
    let (mut a, _l) = family();
    more_threads(&mut a);
    let t = th::Theme::by_name("ripperdoc").unwrap();
    // The open thread, and what the card is made of: the title and the glyph, the box.
    for (id, title, glyph, family) in [
        (C2, "the tests", "◆", Some(th::ATTENTION)),
        (X, "fix login", "", Some(th::RUNNING)),
        ("a0000000-5", "docs page", "✓", Some(th::OK)),
        (C1, "the lexer", "○", None),
        ("vps/a0000000-6", "deploy smoke", "⇄", None),
    ] {
        a.current = Some(id.into());
        let buf = th::scoped(t, || draw(&mut a, 120, 40));
        let (x, y) = card(&buf, title);
        let want = |strong: bool| -> (_, _) {
            th::scoped(t, || match family {
                Some(c) if strong => (c.color(), c.blend(th::BG, 0.8).bg_color()),
                Some(c) => (
                    c.blend(th::BG, 0.5).color(),
                    c.blend(th::BG, 0.9).bg_color(),
                ),
                None if strong => (th::BORDER_FOCUS.color(), th::HILITE.bg_color()),
                None => (th::BORDER_FOCUS.color(), th::RAISED.bg_color()),
            })
        };
        let (edge, fill) = want(false);
        // The frame is flush: `▔` and `▁` above and below (on the tint) with corners that join
        // them to the sides, which are eighth bars in the edge colour on the tint.
        assert_eq!(buf[(x, y)].symbol(), "🭽", "{title}");
        assert_eq!(buf[(x + 1, y)].symbol(), "▔", "{title}");
        assert_eq!(buf[(x, y)].fg, edge, "{title}: the border");
        assert_eq!(buf[(x, y + 1)].symbol(), "▏");
        assert_eq!(buf[(x, y + 1)].fg, edge);
        assert_eq!(buf[(x, y + 1)].bg, fill, "{title}: the side is on the tint");
        assert_eq!(buf[(x, y + 3)].symbol(), "🭼", "{title}");
        assert_eq!(buf[(x + 4, y + 1)].bg, fill, "{title}: the tint");
        assert_ne!(fill, th::scoped(t, || th::BG.bg_color()), "{title}");
        assert_eq!(
            buf[(x + 4, y + 1)].fg,
            th::scoped(t, || th::TEXT.color()),
            "{title}: primary"
        );
        if !glyph.is_empty() {
            assert_eq!(buf[(x + 2, y + 1)].symbol(), glyph, "{title}");
        }
        // The second line: the colour of the box for a waiting thread, else muted.
        let sub = buf[(x + 4, y + 2)].fg;
        let own = if id == C2 { th::ATTENTION } else { th::MUTED };
        assert_eq!(sub, th::scoped(t, || own.color()), "{title}: second line");
        // The cursor: the same card, stronger.
        a.side.focus = true;
        a.side.sel = a
            .side
            .drawn
            .iter()
            .position(|d| *d == Some(side::Target::Thread(id.into())))
            .unwrap();
        let buf = th::scoped(t, || draw(&mut a, 120, 40));
        let (edge, fill) = want(true);
        let (x, y) = card(&buf, title);
        assert_eq!(buf[(x, y)].fg, edge, "{title}: the cursor's border");
        assert_eq!(buf[(x + 4, y + 1)].bg, fill, "{title}: the cursor's tint");
        a.side.focus = false;
    }
    // The card does not move the rows: its edges are the lines between rows.
    let height = |a: &mut App, id: &str| {
        a.current = Some(id.into());
        let screen = left(&render(a, 120, 40), 32);
        (
            screen
                .lines()
                .position(|l| l.contains("the tests"))
                .unwrap(),
            screen
                .lines()
                .position(|l| l.contains("an old chat"))
                .unwrap(),
        )
    };
    assert_eq!(height(&mut a, C2), height(&mut a, "c0000000-1"));
    assert_eq!(height(&mut a, C2), height(&mut a, X));
}

#[test]
fn the_key_is_in_the_one_table_the_footer_and_help_read() {
    assert!(keys::help_text().contains("Threads  Ctrl+b  the thread sidebar"));
    // Neither a thread nor Home has a footer (the design has none): the key is in the help.
    let (mut a, _l) = app();
    open(&mut a, P, State::Idle);
    assert!(!render(&mut a, 160, 30).contains("Ctrl+b:sidebar"));
    a.screen = Screen::Home;
    a.current = None;
    assert!(!render(&mut a, 160, 30).contains("Ctrl+b:sidebar"));
}

/// Writes the sidebar in the `terminal`, `ripperdoc` and `groknight` (surfaces) themes to `$RIP_DUMP_DIR`
/// (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_sidebar() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["terminal", "ripperdoc", "groknight"] {
        let t = th::Theme::by_name(n).unwrap();
        let mut all = String::new();
        for (title, w, h, on) in [
            ("160 columns, sidebar", 160u16, 32u16, true),
            ("120 columns, sidebar", 120, 32, true),
            ("80 columns, sidebar (by hand)", 80, 32, true),
            ("120 columns, no sidebar", 120, 32, false),
            ("home, 120 columns, sidebar", 120, 32, true),
        ] {
            let (mut a, _l) = family();
            a.side.shown = on;
            if title.starts_with("home") {
                a.screen = Screen::Home;
                a.current = None;
            }
            if title.contains("(by hand)") {
                a.side.focus = true;
                a.side.snap = true;
            }
            let buf = th::scoped(t, || draw(&mut a, w, h));
            all.push_str(&format!("\x1b[0m=== {n}: {title} ===\n"));
            all.push_str(&ansi(&buf));
            all.push('\n');
        }
        std::fs::write(Path::new(&dir).join(format!("sidebar-{n}.ansi.txt")), all).unwrap();
    }
}

/// The screen of the Figma design (the sidebar with a running, a waiting, a done, a quiet and a
/// remote thread; a conversation with the person's message, two bands, an answer and an approval)
/// in `ripperdoc`, 120x34, to `$RIP_DUMP_DIR/design.ansi.txt`; nothing without the variable.
#[test]
fn dump_the_design() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    let (mut a, _l) = app();
    a.now_ms = Some(NOW + 2 * 3_600_000);
    let id = "d0000000-1";
    let mut t = thread(id, State::AwaitingApproval, "refactor acp map_update", NOW);
    t.provider = Provider::Claude {
        permission_mode: Some("auto".into()),
        model: Some("claude-opus-5-5".into()),
        effort: None,
    };
    t.updated_at = NOW + 2 * 3_600_000 - 5_000;
    a.upsert(t);
    // The design's list: flat, what works first, then the rest (the newest first).
    let at = a.now_ms.unwrap();
    a.upsert(Thread {
        updated_at: at - 1_000,
        ..thread("d0000000-2", State::Running, "fix flaky snapshot test", NOW)
    });
    a.upsert(Thread {
        updated_at: at - 120_000,
        ..thread("d0000000-3", State::Idle, "docs: routines page", NOW)
    });
    a.upsert(thread(
        "d0000000-4",
        State::Idle,
        "bump ratatui to 0.30",
        NOW,
    ));
    let dial: hosts::Dial = Arc::new(|| anyhow::bail!("not dialled here"));
    a.peers.push(hosts::Peer::new("vps", dial));
    a.upsert(thread("vps/d0000000-5", State::Idle, "deploy smoke", NOW));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    act(&mut a, "d0000000-2", "Bash: cargo test");
    a.act.get_mut("d0000000-2").unwrap().start = Instant::now() - Duration::from_secs(72);
    let at = |seq: u64, kind, p| ev(id, seq, kind, p);
    let call = |seq: u64, name: &str, input| {
        at(
            seq,
            EventKind::ToolCall,
            json!({"id": format!("t{seq}"), "name": name, "input": input}),
        )
    };
    let mut evs = vec![at(
        1,
        EventKind::UserMsg,
        json!({"text": "map_update drops rawOutput line numbers for Grok edits. Fix it and add a test."}),
    )];
    for (i, n) in [
        "Read", "Read", "Read", "Read", "Read", "Grep", "Grep", "Bash", "Bash", "Bash",
    ]
    .iter()
    .enumerate()
    {
        evs.push(call(
            2 + i as u64,
            n,
            json!({"command": "cargo check", "file_path": "src/map.rs", "pattern": "map_update"}),
        ));
        evs.push(at(
            100 + i as u64,
            EventKind::ToolResult,
            json!({"id": format!("t{}", 2 + i), "content": "ok", "is_error": false}),
        ));
    }
    evs.push(at(
        20,
        EventKind::AgentText,
        json!({"text": "Found it: the ACP diff mapper rebuilds hunks without the original line offsets. I patched `crates/ripd/src/acp/map.rs` and added a regression test."}),
    ));
    evs.push(at(
        21,
        EventKind::ApprovalRequest,
        json!({"request_id": "r21", "options": [],
            "tool_call": {"toolCallId": "tu21", "title": "Bash",
                "rawInput": {"command": "cargo test -p ripd acp::map"}}}),
    ));
    a.events.insert(id.into(), evs);
    a.live
        .entry(id.into())
        .or_default()
        .push("thinking", "the hunks lose their offsets");
    th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 120, 34));
    a.live.remove(id);
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_usd: 0.0,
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
        },
    );
    a.turn_base.insert(id.into(), Some(0));
    a.limits = vec![super::tests_look::limit("five_hour", 18.0, "allowed")];
    a.side.shown = true;
    a.side.manual = true;
    let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 120, 34));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(Path::new(&dir).join("design.ansi.txt"), ansi(&buf)).unwrap();
    std::fs::write(Path::new(&dir).join("design.txt"), text(&buf)).unwrap();
}

// ---- the subagents of the open thread -------------------------------------------------------

/// The family of `family()` where the open thread P has a subagent at work (`ag1`), one that
/// finished (`ag2`) and a child thread; no right card (the tests have it off), so what the
/// sidebar lists is all there is.
fn with_agents() -> (App, UnixListener) {
    let (mut a, l) = family();
    let agent = |seq, id: &str, task: &str| {
        ev(
            P,
            seq,
            EventKind::ToolCall,
            json!({"id": id, "name": "Agent", "input": {"description": task, "prompt": task}}),
        )
    };
    a.events.insert(
        P.into(),
        vec![
            agent(1, "ag2", "Write the tests"),
            ev(
                P,
                2,
                EventKind::ToolResult,
                json!({"id": "ag2", "content": "done", "is_error": false}),
            ),
            agent(3, "ag1", "Map the query paths"),
        ],
    );
    (a, l)
}

/// The title of the agent view that is open.
fn viewing(a: &App) -> String {
    match &a.overlay {
        Some(Overlay::Viewer(v)) => v.title.clone(),
        _ => String::new(),
    }
}

#[test]
fn the_open_threads_subagents_are_listed_under_it_and_a_click_or_enter_opens_the_agent() {
    let (mut a, _l) = with_agents();
    let side = left(&render(&mut a, 120, 30), 32);
    // Under the open thread, before its children; running first, then the finished one.
    let order = [
        "refactor parser",
        "Map the query paths",
        "Write the tests",
        "the lexer",
    ];
    let pos: Vec<usize> = order.iter().map(|n| at(&side, n)).collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{side}");
    // One level in, as a child thread is, with the state under the task.
    let col = |s: &str, n: &str| s.lines().find_map(|l| l.find(n)).unwrap();
    assert_eq!(
        col(&side, "Map the query paths"),
        col(&side, "the lexer"),
        "{side}"
    );
    assert!(
        side.contains("running ·") && side.contains("done ·"),
        "{side}"
    );
    // Enter on the row (↑↓ reach it): the agent's view, as the card opens it.
    a.side.focus = true;
    a.side.snap = true;
    render(&mut a, 120, 30);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert_eq!(viewing(&a), "Agent · Map the query paths");
    // A click on the finished one.
    a.overlay = None;
    render(&mut a, 120, 30);
    let (r, _) = a.hit_named("side:2").unwrap();
    click(&mut a, Position::new(r.x + 3, r.y));
    assert_eq!(viewing(&a), "Agent · Write the tests");
    assert_eq!(a.current.as_deref(), Some(P), "it stayed on the thread");
}

#[test]
fn the_pointer_on_a_subagent_lifts_the_box_of_a_card_not_the_whole_column() {
    let (mut a, _l) = with_agents();
    let t = th::Theme::by_name("ripperdoc").unwrap();
    render(&mut a, 120, 30);
    a.hover = a.hit_named("side:1").map(|(_, h)| h);
    let (buf, hover, bg) = th::scoped(t, || {
        (
            draw(&mut a, 120, 30),
            th::HOVER.bg_color(),
            th::BG.bg_color(),
        )
    });
    let (r, _) = a.hit_named("side:1").unwrap();
    assert!(text(&buf).contains("Map the query paths"));
    assert_eq!(r.height, 4, "its two lines and the edge rows: {r:?}");
    for y in r.top()..r.bottom() {
        for x in [3, 8, 29] {
            assert_eq!(buf[(x, y)].bg, hover, "{x},{y}");
        }
        for x in [0, 1, 2, 30, 31] {
            assert_eq!(buf[(x, y)].bg, bg, "outside the box: {x},{y}");
        }
    }
}

#[test]
fn the_subagent_list_is_bounded_and_a_new_subagent_opens_the_sidebar_once() {
    let (mut a, _l) = with_agents();
    let evs = a.events.get_mut(P).unwrap();
    for i in 0..4 {
        evs.push(ev(
            P,
            10 + i,
            EventKind::ToolCall,
            json!({"id": format!("x{i}"), "name": "Agent", "input": {"description": format!("extra {i}")}}),
        ));
    }
    // Six agents, four shown (as the card shows them), the rest a note.
    let side = left(&render(&mut a, 120, 40), 32);
    assert!(side.contains("+ 2 more"), "{side}");
    assert!(
        !side.contains("Write the tests"),
        "the finished one is past the cap: {side}"
    );

    // A subagent that starts opens the sidebar, as a child thread does; a replay is no news.
    let (mut a, _l) = app();
    a.now_ms = Some(NOW);
    open(&mut a, P, State::Running);
    a.side_track(false);
    let mut call = ev(
        P,
        1,
        EventKind::ToolCall,
        json!({"id": "ag1", "name": "Agent", "input": {"description": "scan"}}),
    );
    call.ts = NOW - 300_000;
    a.panel_event(&call);
    assert!(!a.side_open(), "history");
    call.ts = NOW;
    a.panel_event(&call);
    assert!(a.side_open(), "a subagent started");
    // Hidden by hand: not again, on this thread.
    render(&mut a, 120, 30);
    ctrl(&mut a, 'b');
    assert!(!a.side_open());
    a.panel_event(&call);
    assert!(!a.side_open());
}

#[test]
fn the_tint_of_the_sidebars_card_reaches_its_frame() {
    let (mut a, _l) = family();
    th::scoped(th::Theme::Ripperdoc, || {
        let buf = draw(&mut a, 120, 30);
        let ground = th::BG.bg_color();
        let (card, _) = a.hit_named("side:0").unwrap();
        let (mut sides, mut edges) = (0, 0);
        for y in card.y..card.bottom() {
            // (The column's own rule is the 32nd.)
            let row: Vec<_> = (0..31).map(|x| &buf[(x, y)]).collect();
            // The top and bottom edges are eighth blocks on the tint (their own padding) ...
            for c in row.iter().filter(|c| "▁▔".contains(c.symbol())) {
                assert_ne!(c.bg, ground, "row {y}: {:?}", c.symbol());
                edges += 1;
            }
            // ... and the side bars sit in tinted cells, so the tint reaches the line.
            for c in row.iter().filter(|c| "▏▕".contains(c.symbol())) {
                assert_ne!(c.bg, ground, "row {y}: the side is tinted");
                sides += 1;
            }
        }
        assert_eq!(sides, 4, "two rows, two sides each");
        assert!(edges > 10, "a top and a bottom edge");
    });
}

#[test]
fn two_blank_lines_lie_between_rows_and_a_card_keeps_one_from_its_neighbours() {
    let (mut a, _l) = family();
    let screen = render(&mut a, 120, 40);
    let rows: Vec<String> = left(&screen, 30).lines().map(String::from).collect();
    let at = |t: &str| rows.iter().position(|l| l.contains(t)).unwrap();
    let blank = |i: usize| rows[i].trim().is_empty();
    // The open thread is the card: its edges are the blank line next to it, one more is left.
    let open = at("refactor parser");
    assert!(
        rows[open - 1].contains('╭') && rows[open + 2].contains('╰'),
        "{screen}"
    );
    assert!(blank(open - 2) && blank(open + 3), "{screen}");
    assert!(!blank(open - 3) && !blank(open + 4), "{screen}");
    // Two quiet rows: two blank lines between them.
    let (x, old) = (at("fix login"), at("an old chat"));
    assert!(
        blank(old - 1) && blank(old - 2) && !blank(old - 3),
        "{screen}"
    );
    assert!(old > x, "{screen}");
    // Selecting another thread moves nothing.
    a.side.focus = true;
    a.side.sel = a.side.drawn.iter().rposition(Option::is_some).unwrap();
    let moved = left(&render(&mut a, 120, 40), 30);
    let after = |t: &str| moved.lines().position(|l| l.contains(t)).unwrap();
    for t in ["refactor parser", "fix login", "an old chat"] {
        assert_eq!(after(t), at(t), "{t} moved\n{moved}");
    }
}

#[test]
fn an_idle_thread_whose_subagents_run_is_waiting_and_not_done() {
    let (mut a, _l) = app();
    a.now_ms = Some(NOW + 60_000);
    open(&mut a, P, State::Idle);
    // The other thread finished later, so by age it would lead the list.
    a.upsert(Thread {
        agents_running: 2,
        ..thread(P, State::Idle, "refactor parser", NOW)
    });
    a.upsert(thread(X, State::Idle, "fix login", NOW + 1_000));
    a.upsert(Thread {
        agents_running: 1,
        ..thread("c0000000-1", State::Idle, "one agent", NOW - 5_000)
    });
    a.side.shown = true;
    a.side.manual = true;
    let side = left(&render(&mut a, 120, 40), 32);
    // The column is too narrow for `claude · waiting · 2 agents`: the agent's name goes.
    assert!(side.contains("waiting · 2 agents"), "{side}");
    assert!(side.contains("waiting · 1 agent "), "{side}");
    // Only the thread that really finished says `done`, and the waiting ones come first.
    assert_eq!(side.matches("claude · done").count(), 1, "{side}");
    assert!(
        at(&side, "refactor parser") < at(&side, "fix login"),
        "{side}"
    );
    assert!(at(&side, "one agent") < at(&side, "fix login"), "{side}");
    assert!(
        !side.contains('✓') || side.matches('✓').count() == 1,
        "{side}"
    );
    // The spinner ticks for it.
    assert!(a.side_spins());
    // Without subagents it is done again, and nothing spins.
    a.upsert(thread(P, State::Idle, "refactor parser", NOW));
    a.upsert(thread("c0000000-1", State::Idle, "one agent", NOW - 5_000));
    render(&mut a, 120, 40);
    assert!(!a.side_spins());
}

#[test]
fn home_lists_a_thread_that_waits_for_its_subagents_as_working() {
    let (mut a, _l) = app();
    a.now_ms = Some(NOW + 60_000);
    a.upsert(Thread {
        agents_running: 2,
        ..thread(P, State::Idle, "refactor parser", NOW)
    });
    let home = render(&mut a, 120, 40);
    assert!(home.contains("claude · waiting · 2 agents"), "{home}");
    assert!(!home.contains("done"), "{home}");
    assert!(home.contains("1 running"), "{home}");
    // The clock ticks for the spinner on Home too.
    assert!(a.spinning());
}
