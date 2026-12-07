//! Stage B3: `/orchestrate`. The form explains every field and says what is wrong inline; the
//! program view shows the coordinator, the workers, the inbox and the gates, and opens a thread
//! from a row. `RIP_DUMP_DIR` makes `dump_orchestrate` write the screens to look at.

use super::{
    orch::{Orch, Snap, View},
    tests_design::ansi,
    tests_feel::{app, call, ctrl, press, quiet, render, serving, thread, typed},
    tests_look::draw,
    theme as th, *,
};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use rip_proto::orch::{Gate, InboxPointer, InboxRow, Unit};
use std::path::Path;

const COORD: &str = "c0000000-1";

fn coordinator(program: &str, state: State) -> Thread {
    Thread {
        role: Role::Coordinator {
            program: program.into(),
        },
        updated_at: 1_795_000_000_000,
        ..thread(COORD, state)
    }
}

fn worker(id: &str, program: &str, unit: &str, state: State) -> Thread {
    Thread {
        role: Role::Worker {
            program: program.into(),
            parent: COORD.into(),
            unit: unit.into(),
        },
        updated_at: 1_795_000_000_000,
        ..thread(id, state)
    }
}

fn unit(id: &str, state: &str, branch: &str, pr: &str) -> Unit {
    Unit {
        id: id.into(),
        track: "main".into(),
        state: state.into(),
        branch: branch.into(),
        pr: pr.into(),
        sha: String::new(),
        brief: String::new(),
    }
}

/// A program in flight: u1 works, u2 is done and reported, u3 waits for an approval, one gate is open.
fn running_program() -> (App, std::os::unix::net::UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(1_795_000_000_000 + 125_000);
    a.upsert(coordinator("login", State::Idle));
    a.upsert(worker("w0000000-1", "login", "u1", State::Running));
    a.upsert(worker("w0000000-2", "login", "u2", State::Idle));
    a.upsert(worker("w0000000-3", "login", "u3", State::AwaitingApproval));
    a.act.insert(
        "w0000000-1".into(),
        chat::Act {
            status: "tool".into(),
            detail: Some("Bash: cargo test".into()),
            start: Instant::now(),
        },
    );
    let mut v = View::new("login");
    v.goals.insert(
        "u1".into(),
        "Move the login screen to the design system".into(),
    );
    v.goals
        .insert("u2".into(), "Rewrite the signup form".into());
    v.snap = Snap {
        units: vec![
            unit("u1", "in-flight", "feat/login", ""),
            unit("u2", "done", "feat/signup", "42"),
            unit("u3", "in-flight", "", ""),
        ],
        inbox: vec![InboxRow {
            pointer: InboxPointer {
                ts: "2026-12-07T10:00:00.000Z".into(),
                agent: "w0000000-2".into(),
                unit: "u2".into(),
                status: "done".into(),
                report: "/r/u2-3.md".into(),
            },
            text: Some("\nSignup form rewritten, tests pass.\nPR 42 opened.".into()),
        }],
        gates: vec![Gate::Open {
            id: "g1".into(),
            question: "Merge the login PR now?".into(),
            options: "yes|no".into(),
            default_answer: "no".into(),
        }],
        ok: true,
    };
    a.overlay = Some(Overlay::Orch(Orch::Program(v)));
    (a, l)
}

fn form(a: &mut App) {
    a.overlay = Some(Overlay::Orch(Orch::form(true)));
}

#[test]
fn the_form_explains_every_field_in_plain_words() {
    let (mut a, _l) = app();
    form(&mut a);
    for (w, h) in [(100, 30), (60, 24), (40, 20)] {
        let text = render(&mut a, w, h);
        for want in [
            "Name",
            "Agent",
            "Task",
            "Folder",
            "login-redesign",
            "Default: claude",
            "Required",
            "Start the program",
            "enter",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    // The roomy screen says what a program is, and an example of a task.
    let text = render(&mut a, 100, 30);
    for want in [
        "coordinator agent",
        "Example: login-redesign",
        "Example: move every screen",
    ] {
        assert!(text.contains(want), "{text}");
    }
}

#[test]
fn the_form_says_what_is_wrong_where_it_is_wrong() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    form(&mut a);
    // Nothing is complained about before Start.
    let text = render(&mut a, 100, 30);
    assert!(!text.contains("Give the program a name"), "{text}");
    // Enter on an empty form: both required fields say so, nothing is sent, the first has focus.
    press(&mut a, KeyCode::Enter);
    let text = render(&mut a, 100, 30);
    assert!(text.contains("Give the program a name."), "{text}");
    assert!(
        text.contains("Say what the program should get done."),
        "{text}"
    );
    assert!(quiet(&rx));
    // A name with a space or a slash is refused while it is typed.
    typed(&mut a, "bad name");
    assert!(render(&mut a, 100, 30).contains("no spaces or slashes"));
    for _ in 0.."bad name".len() {
        press(&mut a, KeyCode::Backspace);
    }
    typed(&mut a, "ship-it");
    let text = render(&mut a, 100, 30);
    assert!(
        !text.contains("no spaces") && !text.contains("Give the program a name"),
        "{text}"
    );
    // The task is still empty: Enter puts the focus on it.
    press(&mut a, KeyCode::Enter);
    let Some(Overlay::Orch(Orch::Form(f))) = &a.overlay else {
        panic!("the form closed")
    };
    assert_eq!(f.field, 2);
    assert!(quiet(&rx));
    // The same inline messages fit a phone.
    assert!(
        render(&mut a, 40, 20).contains("Say what the program"),
        "{}",
        render(&mut a, 40, 20)
    );
}

#[test]
fn a_name_that_is_taken_is_refused_before_ripd_is_asked() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    a.upsert(coordinator("login", State::Idle));
    form(&mut a);
    typed(&mut a, "login");
    let text = render(&mut a, 100, 30);
    assert!(text.contains("already running"), "{text}");
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Tab);
    typed(&mut a, "do it");
    press(&mut a, KeyCode::Enter);
    assert!(quiet(&rx));
    assert!(matches!(a.overlay, Some(Overlay::Orch(Orch::Form(_)))));
}

#[test]
fn start_sends_the_coordinator_and_opens_the_program_view() {
    let (mut a, l) = app();
    let started = Thread {
        role: Role::Coordinator {
            program: "ship-it".into(),
        },
        ..thread(COORD, State::Running)
    };
    let reply = serde_json::to_value(&started).unwrap();
    let rx = serving(l, move |m, _| match m {
        "orch.coordinator" => reply.clone(),
        _ => json!([]),
    });
    form(&mut a);
    typed(&mut a, "ship-it");
    press(&mut a, KeyCode::Tab);
    ctrl(&mut a, 'p');
    ctrl(&mut a, 'p');
    press(&mut a, KeyCode::Tab);
    typed(&mut a, "do the thing");
    press(&mut a, KeyCode::Enter);
    let (m, p) = call(&rx);
    assert_eq!(m, "orch.coordinator");
    assert_eq!(p["program"], "ship-it");
    assert_eq!(p["prompt"], "do the thing");
    assert_eq!(p["provider"], "claude");
    // The program view opened and read the bookkeeping, and only read it.
    let Some(Overlay::Orch(Orch::Program(v))) = &a.overlay else {
        panic!("no program view")
    };
    assert_eq!(v.program, "ship-it");
    let mut ops = vec![];
    for _ in 0..3 {
        let (m, p) = call(&rx);
        assert_eq!(m, "orch");
        ops.push((
            p["op"]["op"].as_str().unwrap().to_string(),
            p["op"]["peek"].clone(),
        ));
    }
    assert!(ops.contains(&("unit_list".into(), Value::Null)), "{ops:?}");
    assert!(
        ops.contains(&("inbox_drain".into(), json!(true))),
        "{ops:?}"
    );
    assert!(ops.contains(&("gate_list".into(), Value::Null)), "{ops:?}");
}

#[test]
fn the_program_view_shows_the_coordinator_the_workers_the_inbox_and_the_gates() {
    let (mut a, _l) = running_program();
    for (w, h) in [(100, 30), (60, 24)] {
        let text = render(&mut a, w, h);
        for want in [
            "Orchestrate",
            "login",
            "Coordinator",
            "coordinator",
            "Workers · 3",
            "u1",
            "Move the login screen",
            "working",
            "Running cargo test",
            "u2",
            "done",
            "feat/signup",
            "PR #42",
            "Inbox · 1 unread",
            "u2 → coordinator",
            "Signup form rewritten",
            "Gates · 2",
            "Merge the login PR now?",
            "default no",
            "needs you",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    // One line under each title says what the section is (when the screen is tall enough).
    let text = render(&mut a, 100, 40);
    for want in [
        "plans the work",
        "reports the coordinator has not read",
        "wait for you",
    ] {
        assert!(text.contains(want), "{text}");
    }
    // A phone still names every section and the thing that waits.
    let text = render(&mut a, 40, 20);
    for want in ["Coordinator", "Workers", "u1"] {
        assert!(text.contains(want), "{text}");
    }
}

#[test]
fn an_empty_program_says_what_is_missing_and_a_dead_ripd_still_shows_the_threads() {
    let (mut a, _l) = app();
    a.upsert(coordinator("quiet", State::Idle));
    a.overlay = Some(Overlay::Orch(Orch::Program(View::new("quiet"))));
    let text = render(&mut a, 100, 30);
    for want in [
        "ripd gave no program data",
        "none yet: the coordinator has not handed anything out",
        "empty: every report was read",
        "nothing waits for you",
        "idle until a worker reports",
    ] {
        assert!(text.contains(want), "{text}");
    }
    // Workers ripd has no unit for are still there.
    a.upsert(worker("w0000000-9", "quiet", "u9", State::Running));
    let text = render(&mut a, 100, 30);
    assert!(
        text.contains("Workers · 1") && text.contains("u9"),
        "{text}"
    );
}

#[test]
fn enter_and_a_click_open_the_thread_of_a_row_and_the_arrows_move() {
    let (mut a, l) = running_program();
    let _rx = serving(l, |_, _| json!([]));
    render(&mut a, 100, 30);
    // Row 0 is the coordinator, 1 the first worker.
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none());
    assert_eq!(a.current.as_deref(), Some("w0000000-1"));
    // Ctrl+o inside a worker's thread comes back to its program.
    ctrl(&mut a, 'o');
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::Program(v))) if v.program == "login"));
    // A click on a row does what Enter does there.
    let text = render(&mut a, 100, 30);
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("u2"))
        .unwrap();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: line.find("u2").unwrap() as u16,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(a.current.as_deref(), Some("w0000000-2"));
    // A row under the pointer is a hit area like any other (the hover pass paints it).
    ctrl(&mut a, 'o');
    render(&mut a, 100, 30);
    assert!(
        a.hit_at(Position::new(5, row as u16))
            .is_some_and(|h| matches!(h, Hit::Orch(_)))
    );
}

#[test]
fn the_list_comes_first_when_there_are_programs_and_the_form_when_there_are_none() {
    let (mut a, l) = app();
    let _rx = serving(l, |_, _| json!([]));
    a.open_orch();
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::Form(_)))));
    a.overlay = None;
    a.upsert(coordinator("login", State::Running));
    a.upsert(worker("w0000000-1", "login", "u1", State::Running));
    a.open_orch();
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::List(0)))));
    let text = render(&mut a, 100, 30);
    for want in ["Programs", "login", "1 worker", "1 working", "New program"] {
        assert!(text.contains(want), "{text}");
    }
    // `n` is the new program; Esc from the form goes back to the list, Esc from there closes.
    typed(&mut a, "n");
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::Form(_)))));
    press(&mut a, KeyCode::Esc);
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::List(_)))));
    press(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::Program(v))) if v.program == "login"));
    press(&mut a, KeyCode::Esc);
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
}

#[test]
fn a_program_is_drawn_in_every_theme_with_the_same_text() {
    let (mut a, _l) = running_program();
    let base = tests_look::text(&th::scoped(
        th::Theme::by_name("groknight").unwrap(),
        || draw(&mut a, 100, 30),
    ));
    for n in &th::NAMES[1..] {
        let t = th::Theme::by_name(n).unwrap();
        let got = tests_look::text(&th::scoped(t, || draw(&mut a, 100, 30)));
        assert_eq!(got, base, "program in {n}");
    }
}

/// The form and the program view at 100 and 60 columns, as text and with ANSI colours, in
/// `$RIP_DUMP_DIR` (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_orchestrate() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let t =
        th::Theme::by_name(&std::env::var("RIP_DUMP_THEME").unwrap_or("terminal".into())).unwrap();
    for (name, size) in [("100", (100, 30)), ("60", (60, 24))] {
        let (mut f, _l) = app();
        form(&mut f);
        let (mut e, _l2) = app();
        form(&mut e);
        press(&mut e, KeyCode::Enter);
        let (mut p, _l3) = running_program();
        for (what, a) in [
            ("form", &mut f),
            ("form-errors", &mut e),
            ("program", &mut p),
        ] {
            let buf = th::scoped(t, || draw(a, size.0, size.1));
            std::fs::write(
                Path::new(&dir).join(format!("orch-{what}-{name}.txt")),
                tests_look::text(&buf),
            )
            .unwrap();
            std::fs::write(
                Path::new(&dir).join(format!("orch-{what}-{name}.ansi.txt")),
                ansi(&buf),
            )
            .unwrap();
        }
    }
}
