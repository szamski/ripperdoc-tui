//! The thread sidebar: the family tree and what each row says, Ctrl+b, opening by itself on a child
//! or a program (and not again after it was hidden by hand), a click that switches thread, the
//! layout at 160, 120 and 80 columns. `RIP_DUMP_DIR` makes `dump_the_sidebar` write ANSI screens.

use super::{
    keys,
    orch::Orch,
    tests_design::ansi,
    tests_feel::{ctrl, press, serving},
    tests_look::{app, draw, open, text, thread},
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
        "Threads",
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
    // What a working thread does now, what waits for the user, how long a quiet one has been so.
    assert!(side.contains("Running cargo test"), "{side}");
    assert!(side.contains("Reading lex.rs"), "{side}");
    assert!(side.contains("needs you"), "{side}");
    let quiet = side.lines().find(|l| l.contains("the lexer")).unwrap();
    assert!(quiet.contains("3h"), "{quiet}");
    let busy = side
        .lines()
        .find(|l| l.contains("refactor parser"))
        .unwrap();
    assert!(busy.contains("1m35s"), "{busy}");
    // Working rows have the spinner, a quiet one the idle dot.
    assert!(busy.chars().any(|c| "⠋⠙⠹⠸⠼⠴⠦⠧".contains(c)), "{busy}");
    assert!(quiet.contains('●'), "{quiet}");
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
        side.contains("Threads") && side.contains("fix the build"),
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
    assert!(!left(&render(&mut a, 120, 30), 30).contains("Threads"));
    ctrl(&mut a, 'b');
    let side = left(&render(&mut a, 120, 30), 30);
    assert!(
        side.contains("Threads") && side.contains("the lexer"),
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
    assert!(!left(&render(&mut a, 120, 30), 30).contains("Threads"));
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
        assert!(!screen.contains("Threads"), "{w}\n{screen}");
        assert!(a.hit_named("side").is_none(), "{w}");
    }
    // Wider it appears; by hand it also does at 80 and 60, in a narrower column.
    assert!(left(&render(&mut a, 100, 30), 30).contains("Threads"));
    show_by_hand(&mut a);
    for (w, col) in [(80u16, 26), (60, 24)] {
        let screen = render(&mut a, w, 30);
        let side = left(&screen, col);
        assert!(
            side.contains("Threads") && side.contains("the lexer"),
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
    assert!(!render(&mut a, 59, 30).contains("Threads"));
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
    let side = left(&render(&mut a, 120, 40), 30);
    // The header counts them, the section too; eight are listed, what works among them.
    assert!(
        side.contains("Threads") && side.contains("Current 13"),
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
    let side = left(&render(&mut a, 120, 40), 30);
    assert!(
        side.contains("quiet 5") && side.contains("show fewer"),
        "{side}"
    );
    let (r, _) = a.hit_named("side-section:1").unwrap();
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 40), 30);
    assert!(
        !side.contains("quiet 5") && side.contains("5 more"),
        "{side}"
    );
    // A click on a section's header folds it (its count stays), another opens it.
    let (r, _) = a.hit_named("side-section").expect("the header");
    click(&mut a, Position::new(r.x + 3, r.y));
    let side = left(&render(&mut a, 120, 40), 30);
    assert!(
        side.contains("Current 13") && !side.contains("busy 0"),
        "{side}"
    );
    click(&mut a, Position::new(r.x + 3, r.y));
    assert!(left(&render(&mut a, 120, 40), 30).contains("busy 0"));
}

#[test]
fn what_works_or_leads_to_the_open_thread_is_never_folded_and_one_quiet_row_is_listed() {
    // Nine at work: all listed past the cap of eight; nothing to fold.
    let (mut a, _l) = crowd(9, 0);
    let side = left(&render(&mut a, 120, 40), 30);
    assert!(side.contains("busy 8") && !side.contains("more"), "{side}");
    // One quiet row past the cap is not worth a row of its own.
    let (mut a, _l) = crowd(8, 1);
    let side = left(&render(&mut a, 120, 40), 30);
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
    assert!(side.contains("Threads"), "{side}");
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
        assert!(left(&with, col).contains("Threads"), "{w}\n{with}");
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
        assert!(!without.contains("Threads"), "{w}");
        assert_eq!(a.side.rect.width, 0);
        assert!(a.hit_named("side").is_none());
    }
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
    assert!(left(&render(&mut a, 160, 30), 30).contains("Threads"));
}

/// Writes the sidebar in the `terminal` theme and in `groknight` (surfaces) to `$RIP_DUMP_DIR`
/// (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_sidebar() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["terminal", "groknight"] {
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
