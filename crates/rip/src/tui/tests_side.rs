//! The thread sidebar: the family tree and what each row says, Ctrl+b, opening by itself on a child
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
    let side = left(&screen, 30);
    // The open thread's family, each child under its parent; then the other threads at work.
    let order = [
        "THREADS",
        "refactor parser",
        "the lexer",
        "fuzz it",
        "the tests",
        "Active",
        "fix login",
    ];
    let pos: Vec<usize> = order.iter().map(|n| at(&side, n)).collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{side}");
    // A quiet unrelated thread and an archived child are not listed.
    assert!(
        !side.contains("an old chat") && !side.contains("archived kid"),
        "{side}"
    );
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
        l[i + 1]
            .trim_end_matches('│')
            .trim()
            .trim_start_matches('┃')
            .trim()
            .to_string()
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
            .take(20)
            .all(|l| l.chars().nth(29) == Some('│')),
        "{screen}"
    );
    assert!(screen.contains("Esc Esc:stop"), "{screen}");
}

#[test]
fn with_one_thread_it_says_so_and_on_home_it_lists_what_works() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Idle);
    a.side.shown = true;
    a.side.manual = true;
    let side = left(&render(&mut a, 120, 30), 30);
    assert!(
        side.contains("THREADS") && side.contains("fix the build"),
        "{side}"
    );
    assert!(side.contains("Nothing else is running."), "{side}");
    // Home: no open thread, only what works; the menu moves right of the column.
    let (mut a, _l) = family();
    a.screen = Screen::Home;
    a.current = None;
    let screen = render(&mut a, 120, 30);
    let side = left(&screen, 30);
    assert!(!side.contains("Current"), "{side}");
    assert!(
        side.contains("Active") && side.contains("fix login"),
        "{side}"
    );
    assert!(side.contains("refactor parser"), "{side}");
    let (menu, _) = a.hit_named("menu").expect("Home draws its menu");
    assert!(menu.x >= 30, "{menu:?}");
}

#[test]
fn ctrl_b_shows_it_with_the_keys_and_hides_it_again() {
    let (mut a, _l) = app();
    open(&mut a, P, State::Idle);
    a.upsert(child(C1, P, State::Idle, "the lexer"));
    assert!(!left(&render(&mut a, 120, 30), 30).contains("THREADS"));
    ctrl(&mut a, 'b');
    let side = left(&render(&mut a, 120, 30), 30);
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
    let side = left(&render(&mut a, 120, 30), 30);
    assert!(
        side.contains("Ctrl+b:hide"),
        "it keeps its place, the prompt has the keys: {side}"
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
    assert!(!left(&render(&mut a, 120, 30), 30).contains("THREADS"));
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
    let side = left(&render(&mut a, 120, 30), 30);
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
    assert!(left(&render(&mut a, 100, 30), 30).contains("THREADS"));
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
    assert!(r3.y > r0.y && r0.height == 2, "{r0:?} {r3:?}");
    assert!(matches!(h0, Hit::Side(_)));
    let (r1, _) = a.hit_named("side:1").unwrap();
    // Hover lights the row; a click opens it.
    a.hover = a.hit_at(Position::new(r1.x + 3, r1.y));
    assert!(matches!(a.hover, Some(Hit::Side(_))));
    click(&mut a, Position::new(r1.x + 3, r1.y));
    assert_eq!(a.current.as_deref(), Some(C1));
    let side = left(&render(&mut a, 120, 30), 30);
    assert!(side.contains("refactor parser"), "the family stays: {side}");
    assert_eq!(
        a.side.drawn.len(),
        8,
        "the header, two sections and five rows"
    );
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
fn a_crowd_folds_its_quiet_threads_and_a_click_lists_them_and_a_header_folds_the_section() {
    let (mut a, _l) = crowd(6, 6);
    let side = left(&render(&mut a, 120, 60), 30);
    // The header counts them, the section too; eight are listed, what works among them.
    assert!(
        side.contains("THREADS") && side.contains("Current 13"),
        "{side}"
    );
    assert!(
        side.contains("busy 5") && side.contains("quiet 0"),
        "{side}"
    );
    assert!(
        !side.contains("quiet 1") && side.contains("5 more"),
        "{side}"
    );
    // The row is a target, named for review mode; a click lists the rest, another folds them again
    // with the cursor on the row.
    let (r, h) = a.hit_named("side-section:1").expect("the overflow row");
    assert!(matches!(h, Hit::SideHead(_)));
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 60), 30);
    assert!(
        side.contains("quiet 5") && side.contains("show fewer"),
        "{side}"
    );
    let (r, _) = a.hit_named("side-section:1").unwrap();
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 60), 30);
    assert!(
        !side.contains("quiet 5") && side.contains("5 more"),
        "{side}"
    );
    // A click on a section's header folds it (its count stays), another opens it.
    let (r, _) = a.hit_named("side-section").expect("the header");
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 60), 30);
    assert!(
        side.contains("Current 13") && !side.contains("busy 0"),
        "{side}"
    );
    click(&mut a, Position::new(r.x + 3, r.y));
    assert!(left(&render(&mut a, 120, 60), 30).contains("busy 0"));
}

#[test]
fn what_works_or_leads_to_the_open_thread_is_never_folded_and_one_quiet_row_is_listed() {
    // Nine at work: all listed past the cap of eight; nothing to fold.
    let (mut a, _l) = crowd(9, 0);
    let side = left(&render(&mut a, 120, 60), 30);
    assert!(side.contains("busy 8") && !side.contains("more"), "{side}");
    // One quiet row past the cap is not worth a row of its own.
    let (mut a, _l) = crowd(8, 1);
    let side = left(&render(&mut a, 120, 60), 30);
    assert!(side.contains("quiet 0") && !side.contains("more"), "{side}");
    // The open thread is listed wherever it is: it is on the way, and a quiet one.
    let (mut a, _l) = crowd(0, 12);
    a.current = Some("a2000011-1".into());
    let side = left(&render(&mut a, 120, 60), 30);
    assert!(side.contains("quiet 11"), "{side}");
}

#[test]
fn with_nothing_to_list_it_has_a_header_and_says_what_goes_there() {
    let (mut a, _l) = app();
    a.screen = Screen::Home;
    a.side.shown = true;
    a.side.manual = true;
    let side = left(&render(&mut a, 120, 30), 30);
    assert!(side.contains("THREADS"), "{side}");
    assert!(
        side.contains("No threads yet.") && side.contains("are listed here."),
        "{side}"
    );
}

#[test]
fn a_row_is_barred_on_both_lines_and_lifted_across_the_width_by_the_cursor_and_less_by_the_pointer()
{
    let (mut a, _l) = family();
    let screen = render(&mut a, 120, 30);
    let side = left(&screen, 30);
    // The open thread (selected while the keys are not the column's): its bar on the title and the
    // line under it; the rest have none.
    let rows: Vec<&str> = side.lines().collect();
    let at = rows
        .iter()
        .position(|l| l.contains("refactor parser"))
        .unwrap();
    assert!(
        rows[at].starts_with(" ┃") && rows[at + 1].starts_with(" ┃"),
        "{side}"
    );
    assert!(!rows[at + 2].starts_with(" ┃"), "{side}");
    // With surfaces the lift is the whole width, the pointer's row has the lighter surface.
    let t = th::Theme::by_name("groknight").unwrap();
    a.hover = a.hit_named("side:1").map(|(_, h)| h);
    let buf = th::scoped(t, || {
        (
            draw(&mut a, 120, 30),
            th::HILITE.bg_color(),
            th::HOVER.bg_color(),
        )
    });
    let (buf, hilite, hover) = buf;
    let (r0, _) = a.hit_named("side").unwrap();
    let (r1, _) = a.hit_named("side:1").unwrap();
    for x in [0, 1, 14, 28] {
        assert_eq!(buf[(x, r0.y)].bg, hilite, "{x}");
        assert_eq!(buf[(x, r1.y)].bg, hover, "{x}");
    }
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
    let side = left(&render(&mut a, 120, 30), 30);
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
    let side = left(&render(&mut a, 120, 24), 30);
    assert!(side.contains("job 00") || side.contains("job 01"), "{side}");
    assert!(!side.contains("job 13"), "{side}");
    for _ in 0..12 {
        a.mouse_event(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        render(&mut a, 120, 24);
    }
    let side = left(&render(&mut a, 120, 24), 30);
    assert!(
        side.contains("job 13") && !side.contains("job 00"),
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
    for (w, col) in [(160u16, 30usize), (120, 30), (80, 26)] {
        let (mut a, _l) = family();
        a.side.manual = true;
        let with = render(&mut a, w, 30);
        let foot = with.lines().last().unwrap();
        assert!(
            with.lines().all(|l| l.chars().count() <= w as usize),
            "{w}\n{with}"
        );
        assert!(left(&with, col).contains("THREADS"), "{w}\n{with}");
        // The thread view (footer, prompt) starts right of the column.
        let at_foot = foot.chars().skip(col).collect::<String>();
        assert!(at_foot.contains("Esc Esc:stop"), "{w}: {foot:?}");
        a.side.shown = false;
        let without = render(&mut a, w, 30);
        let foot = without.lines().last().unwrap();
        assert!(
            foot.find("Esc Esc:stop").is_some_and(|x| x < col),
            "{w}: {foot:?}"
        );
        assert!(!without.contains("THREADS"), "{w}");
        assert_eq!(a.side.rect.width, 0);
        assert!(a.hit_named("side").is_none());
    }
}

/// The Figma design: each thread a glyph and two lines (`agent · state time`), a thread that
/// needs the user a card in the warning colour on a dark tint of it, one blank line between rows.
#[test]
fn a_row_is_a_glyph_a_title_and_agent_state_time_and_a_thread_that_needs_you_is_a_card() {
    let (mut a, _l) = family();
    // A thread that finished a minute ago, and one on another machine.
    a.upsert(Thread {
        updated_at: a.now_ms.unwrap() - 60_000,
        ..child("a0000000-5", P, State::Idle, "docs page")
    });
    let dial: hosts::Dial = Arc::new(|| anyhow::bail!("not dialled here"));
    a.peers.push(hosts::Peer::new("mikrus", dial));
    a.upsert(child("mikrus/a0000000-6", P, State::Idle, "deploy smoke"));
    let side = left(&render(&mut a, 120, 40), 30);
    let sub = |title: &str| {
        let l: Vec<&str> = side.lines().collect();
        let i = l.iter().position(|l| l.contains(title)).unwrap();
        // The glyph before the title, the line under it, and a blank line after that.
        let glyph = l[i].trim_start_matches([' ', '┃']).chars().next().unwrap();
        let under = l[i + 1]
            .trim_end_matches('│')
            .trim()
            .trim_start_matches('┃');
        (
            glyph,
            under.trim().to_string(),
            l[i + 2].trim_end_matches('│').trim().to_string(),
        )
    };
    assert_eq!(sub("refactor parser").1, "claude · running 1m35s", "{side}");
    assert_eq!(sub("refactor parser").0, '⠋');
    assert_eq!(&sub("docs page").0.to_string(), "✓", "{side}");
    assert_eq!(sub("docs page").1, "claude · done", "{side}");
    assert_eq!(sub("the lexer").0, '○');
    assert_eq!(sub("the lexer").1, "claude · idle 3h", "{side}");
    assert_eq!(sub("deploy smoke").0, '⇄');
    assert_eq!(sub("deploy smoke").1, "claude · on mikrus", "{side}");
    assert!(
        ["refactor parser", "docs page", "the lexer", "deploy smoke"]
            .iter()
            .all(|t| sub(t).2.is_empty()),
        "one blank line between rows\n{side}"
    );
    // The thread that needs the user: a box round the two lines, the glyph and the title inside.
    let rows: Vec<&str> = side.lines().collect();
    let at = rows.iter().position(|l| l.contains("the tests")).unwrap();
    assert!(rows[at - 1].trim_start().starts_with("╭─"), "{side}");
    assert!(rows[at].trim_start().starts_with("│◆ the tests"), "{side}");
    assert!(
        rows[at + 1]
            .trim_start()
            .starts_with("│  claude · needs you"),
        "{side}"
    );
    assert!(rows[at + 2].trim_start().starts_with("╰─"), "{side}");
    // With surfaces the box is in the attention colour on its tint, the line under the title the
    // same colour; the cursor makes the box heavy and the tint lifted. `ripperdoc` is where
    // attention is not the warning colour.
    let t = th::Theme::by_name("ripperdoc").unwrap();
    let (r, _) = a.hit_named("side:3").expect("the card is a row");
    let (buf, attn, tint, lifted) = th::scoped(t, || {
        assert_ne!(th::ATTENTION.color(), th::WARNING.color());
        (
            draw(&mut a, 120, 40),
            th::ATTENTION.color(),
            th::TINT.bg_color(),
            th::TINT_HILITE.bg_color(),
        )
    });
    let (x, y) = (r.x + 3, r.y);
    assert_eq!(buf[(x, y)].symbol(), "╭");
    assert_eq!(buf[(x, y)].fg, attn);
    assert_eq!(buf[(x + 1, y + 1)].fg, attn, "the glyph");
    assert_eq!(
        buf[(x + 3, y + 2)].fg,
        attn,
        "the second line is in the colour of the box"
    );
    assert_eq!(buf[(x + 3, y + 2)].bg, tint);
    assert_ne!(buf[(x + 3, y + 2)].bg, th::BG.bg_color());
    a.side.focus = true;
    a.side.sel = a
        .side
        .drawn
        .iter()
        .position(|t| *t == Some(side::Target::Thread(C2.into())))
        .unwrap();
    let buf = th::scoped(t, || draw(&mut a, 120, 40));
    assert_eq!(buf[(x, y)].symbol(), "┏");
    assert_eq!(buf[(x + 3, y + 2)].bg, lifted, "the cursor lifts the tint");
    assert_ne!(lifted, tint);
}

#[test]
fn the_key_is_in_the_one_table_the_footer_and_help_read() {
    assert!(keys::help_text().contains("Threads  Ctrl+b  the thread sidebar"));
    let (mut a, _l) = app();
    open(&mut a, P, State::Idle);
    let screen = render(&mut a, 160, 30);
    assert!(
        screen.lines().last().unwrap().contains("Ctrl+b:sidebar"),
        "{screen}"
    );
    // A click on the hint does what the key does.
    let (r, _) = a.hit_named("key:sidebar").expect("a footer hint");
    click(&mut a, Position::new(r.x + 1, r.y));
    assert!(left(&render(&mut a, 160, 30), 30).contains("THREADS"));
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
    a.upsert(t);
    a.upsert(child(
        "d0000000-2",
        id,
        State::Running,
        "fix flaky snapshot test",
    ));
    a.upsert(Thread {
        updated_at: NOW + 2 * 3_600_000 - 120_000,
        ..child("d0000000-3", id, State::Idle, "docs: routines page")
    });
    a.upsert(child("d0000000-4", id, State::Idle, "bump ratatui to 0.30"));
    let dial: hosts::Dial = Arc::new(|| anyhow::bail!("not dialled here"));
    a.peers.push(hosts::Peer::new("mikrus", dial));
    a.upsert(child("mikrus/d0000000-5", id, State::Idle, "deploy smoke"));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    act(&mut a, "d0000000-2", "Bash: cargo test");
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
