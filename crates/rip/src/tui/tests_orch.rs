//! Stage B3: `/orchestrate`. The form helps the field that has the focus and says what is wrong
//! inline; the program view shows the coordinator, the workers, the inbox and the gates with one
//! state per row, opens a thread from a row and answers a gate from a choice list.
//! `RIP_DUMP_DIR` makes `dump_orchestrate` write the screens to look at.

use super::{
    orch::{Form, Orch, Snap, View},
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
fn the_form_helps_the_focused_field_only_and_the_placeholders_repeat_nothing() {
    let (mut a, _l) = app();
    form(&mut a);
    for (w, h) in [(100, 30), (60, 24), (40, 20)] {
        let text = render(&mut a, w, h);
        for want in ["Name", "Agent", "Task", "Folder", "Start program", "Enter:"] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    // One line of help, for the field with the focus; the example is the placeholder, once.
    let helps = [
        "letters, digits",
        "Runs the coordinator",
        "get done, in plain",
    ];
    for (stop, want) in helps.iter().enumerate() {
        let text = render(&mut a, 100, 30);
        for (i, h) in helps.iter().enumerate() {
            assert_eq!(text.contains(h), i == stop, "stop {stop}, {h:?}\n{text}");
        }
        assert_eq!(text.matches("login-redesign").count(), 1, "{text}");
        assert!(text.contains("e.g. move every screen"), "{text}");
        assert!(text.contains(want), "{text}");
        press(&mut a, KeyCode::Tab);
    }
    // On the button: only what Start does.
    let text = render(&mut a, 100, 30);
    assert!(text.contains("Starts the coordinator"), "{text}");
    assert!(!text.contains("letters, digits") && !text.contains("Runs the coordinator"));
    // A roomy screen says what a program is, in one line.
    assert!(
        text.contains("A coordinator splits your task into units"),
        "{text}"
    );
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
            "yes / no · default no",
            "needs you",
            "needs you",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    // The same rows at any height: no explainer lines under the titles.
    let text = render(&mut a, 100, 40);
    for gone in [
        "plans the work",
        "has not read",
        "wait for you",
        "keeps score",
    ] {
        assert!(!text.contains(gone), "{text}");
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
        "none yet: the coordinator has not delegated anything",
        "no reports waiting",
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

/// A program whose coordinator is idle with its workers' turns over: u1 done and read, u2 reported
/// (its report is unread in the inbox), u3 ended its turn without one; a gate waits for the person.
fn finished_program() -> App {
    let (mut a, l) = app();
    drop(l);
    a.now_ms = Some(1_795_000_000_000 + 125_000);
    a.upsert(coordinator("login", State::Idle));
    for (i, u) in ["u1", "u2", "u3"].iter().enumerate() {
        a.upsert(worker(
            &format!("w0000000-{}", i + 1),
            "login",
            u,
            State::Idle,
        ));
    }
    let mut v = View::new("login");
    v.snap = Snap {
        units: vec![
            unit("u1", "done", "feat/one", "41"),
            unit("u2", "in-flight", "feat/two", ""),
            unit("u3", "in-flight", "", ""),
        ],
        inbox: vec![InboxRow {
            pointer: InboxPointer {
                ts: "2026-12-07T10:00:00.000Z".into(),
                agent: "w0000000-2".into(),
                unit: "u2".into(),
                status: "done".into(),
                report: "/r/u2-1.md".into(),
            },
            text: Some("U2: all green.".into()),
        }],
        gates: vec![Gate::Open {
            id: "ship".into(),
            question: "Ship it?".into(),
            options: "yes,no".into(),
            default_answer: "no".into(),
        }],
        ok: true,
    };
    a.overlay = Some(Overlay::Orch(Orch::Program(v)));
    a
}

#[test]
fn every_row_has_one_state_and_unread_is_counted_on_the_inbox_only() {
    let mut a = finished_program();
    for (w, h) in [(120, 40), (80, 30)] {
        let text = render(&mut a, w, h);
        let row = |needle: &str| {
            text.lines()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("no {needle:?}\n{text}"))
                .to_string()
        };
        // A worker's word follows the unit and its report; never `finished` beside `in-flight`.
        for gone in [
            "finished",
            "in-flight",
            "unit in",
            "need you",
            "keeps score",
        ] {
            assert!(!text.contains(gone), "{w}x{h} has {gone:?}\n{text}");
        }
        assert!(row("u1  ").contains("done"), "{text}");
        assert!(row("u2  ").contains("reported"), "{text}");
        assert!(row("u3  ").contains("idle"), "{text}");
        assert!(text.contains("its turn ended without a report"), "{text}");
        assert!(text.contains("U2: all green."), "{text}");
        // The coordinator waits, and says for what; the inbox carries the only count of unread.
        assert!(
            text.contains("waiting for your answer at gate ship"),
            "{text}"
        );
        assert_eq!(text.matches("unread").count(), 1, "{w}x{h}\n{text}");
        assert!(text.contains("Inbox · 1 unread"), "{text}");
        // The header says what needs the person.
        assert!(text.contains("needs you: 1 gate"), "{text}");
        assert!(
            text.contains("◆ ship") && row("◆ ship").contains("needs you"),
            "{text}"
        );
    }
    // The coordinator is done once every unit is, and workers still working are waited for.
    let Some(Overlay::Orch(Orch::Program(v))) = &mut a.overlay else {
        panic!()
    };
    v.snap.gates.clear();
    for u in &mut v.snap.units {
        u.state = "done".into();
    }
    let text = render(&mut a, 100, 30);
    assert!(text.contains("all 3 units done"), "{text}");
    a.upsert(worker("w0000000-3", "login", "u3", State::Running));
    let Some(Overlay::Orch(Orch::Program(v))) = &mut a.overlay else {
        panic!()
    };
    v.snap.units[2].state = "in-flight".into();
    let text = render(&mut a, 100, 30);
    assert!(text.contains("waiting for 1 worker"), "{text}");
}

#[test]
fn glyph_and_colour_say_the_same_thing_in_every_section() {
    let mut a = finished_program();
    let t = th::Theme::by_name("groknight").unwrap();
    let buf = th::scoped(t, || draw(&mut a, 100, 40));
    let text = tests_look::text(&buf);
    let fg = |needle: &str, back: usize| {
        let (y, line) = text
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(needle))
            .unwrap();
        let x = line[..line.find(needle).unwrap()].chars().count() - back;
        (
            buf[(x as u16, y as u16)].symbol().to_string(),
            buf[(x as u16, y as u16)].fg,
        )
    };
    th::scoped(t, || {
        let color = |r: th::Role| r.fg().fg.unwrap();
        // Idle is muted, never green; done is green; the coordinator that waits is the accent; what
        // needs the person is the attention colour.
        assert_eq!(fg("coordinator", 2), ("●".into(), color(th::ACCENT)));
        assert_eq!(fg("u1 ", 2), ("✓".into(), color(th::OK)));
        assert_eq!(fg("u3 ", 2), ("●".into(), color(th::MUTED)));
        assert_eq!(fg("ship  Ship", 2), ("◆".into(), color(th::ATTENTION)));
    });
}

#[test]
fn a_gate_is_answered_from_the_program_view_through_ripd() {
    let (mut a, l) = running_program();
    let rx = serving(l, |m, p| match (m, p["op"]["op"].as_str()) {
        ("orch", Some("gate_resolve")) => json!({
            "kind": "resolved", "id": "g1", "question": "Merge the login PR now?",
            "options": "yes|no", "defaultAnswer": "no", "answer": p["op"]["answer"],
        }),
        _ => json!([]),
    });
    let text = render(&mut a, 100, 30);
    // Rows: the coordinator, u1..u3, the inbox's u2, then the gate.
    for _ in 0..5 {
        press(&mut a, KeyCode::Down);
    }
    let text2 = render(&mut a, 100, 30);
    assert!(text2.contains("Enter:answer"), "{text}\n{text2}");
    press(&mut a, KeyCode::Enter);
    // The choices open over the view; the default has the focus, and nothing was sent yet.
    let text = render(&mut a, 100, 30);
    for want in [
        "Gate · g1",
        "Merge the login PR now?",
        "1 yes",
        "2 no",
        "default",
    ] {
        assert!(text.contains(want), "lacks {want:?}\n{text}");
    }
    let line = text.lines().find(|l| l.contains("2 no")).unwrap();
    assert!(line.contains("❯"), "the default has the focus: {line}");
    assert!(quiet(&rx));
    // Up to `yes`, Enter: ripd is told which program, which gate and which answer.
    press(&mut a, KeyCode::Up);
    press(&mut a, KeyCode::Enter);
    let (m, p) = call(&rx);
    assert_eq!(m, "orch");
    assert_eq!(p["program"], "login");
    assert_eq!(p["op"]["op"], "gate_resolve");
    assert_eq!(p["op"]["id"], "g1");
    assert_eq!(p["op"]["answer"], "yes");
    // The view read the program again and the choices are gone.
    let ops: Vec<String> = (0..3)
        .map(|_| call(&rx).1["op"]["op"].as_str().unwrap().to_string())
        .collect();
    assert!(ops.contains(&"gate_list".to_string()), "{ops:?}");
    let Some(Overlay::Orch(Orch::Program(v))) = &a.overlay else {
        panic!("the view closed")
    };
    assert!(v.pick.is_none());
}

#[test]
fn a_digit_answers_a_gate_and_escape_leaves_it_unanswered() {
    let (mut a, l) = running_program();
    let rx = serving(l, |_, _| json!([]));
    render(&mut a, 100, 30);
    for _ in 0..5 {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Enter);
    press(&mut a, KeyCode::Esc);
    assert!(matches!(&a.overlay, Some(Overlay::Orch(Orch::Program(v))) if v.pick.is_none()));
    assert!(quiet(&rx));
    press(&mut a, KeyCode::Enter);
    typed(&mut a, "2");
    let (_, p) = call(&rx);
    assert_eq!(p["op"]["id"], "g1");
    assert_eq!(p["op"]["answer"], "no");
}

#[test]
fn a_gate_with_free_text_options_still_gets_its_default_as_a_choice() {
    let p = super::orch::Pick::new("g", "q", "approve, reject | defer", "reject");
    assert_eq!(p.options, ["approve", "reject", "defer"]);
    assert_eq!((p.default, p.sel), (1, 1));
    // A default the options do not name is added, so it can always be chosen.
    let p = super::orch::Pick::new("g", "q", "yes|no", "maybe");
    assert_eq!(p.options, ["yes", "no", "maybe"]);
    assert_eq!(p.default, 2);
}

#[test]
fn a_narrow_screen_shows_every_action_whole() {
    let (mut a, _l) = running_program();
    // The gate row and its footer at 80 columns: nothing the person must act on is cut.
    let text = render(&mut a, 80, 30);
    let gate = text.lines().find(|l| l.contains("yes / no")).unwrap();
    assert!(gate.contains("default no") && !gate.contains('…'), "{text}");
    assert!(!text.contains("rip orch gate resolve"), "{text}");
    for _ in 0..5 {
        press(&mut a, KeyCode::Down);
    }
    let text = render(&mut a, 80, 30);
    let foot = text.lines().rev().find(|l| l.contains("Enter:")).unwrap();
    assert!(
        foot.contains("Enter:answer") && foot.contains("Esc:back"),
        "{text}"
    );
    // The choices fit a phone as well.
    press(&mut a, KeyCode::Enter);
    for (w, h) in [(80, 30), (40, 20)] {
        let text = render(&mut a, w, h);
        for want in ["Gate · g1", "1 yes", "2 no", "default"] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
        let foot = text.lines().rev().find(|l| l.contains("Enter:")).unwrap();
        assert!(foot.contains("answer"), "{w}x{h}\n{text}");
    }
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

/// The Figma frame 15a: the form with a name, grok, a task being typed and a folder.
fn figma_form() -> App {
    let (mut a, l) = app();
    drop(l);
    a.cwd = format!(
        "{}/Work/acme-api",
        std::env::var("HOME").unwrap_or_default()
    );
    let mut f = Form::new(false);
    f.slug = "release-checks".into();
    f.prompt = "Check the docs, the examples and the changelog before the release".into();
    f.field = 2;
    a.overlay = Some(Overlay::Orch(Orch::Form(f)));
    a
}

/// The Figma frame 15b: a grok coordinator waiting at the gate `ship`, three workers that reported,
/// their three reports unread, the gate selected.
fn figma_program() -> App {
    let (mut a, l) = app();
    drop(l);
    let now = 1_795_000_000_000 + 600_000;
    a.now_ms = Some(now);
    let grok = Provider::Acp {
        command: vec!["grok".into()],
    };
    a.upsert(Thread {
        provider: grok,
        updated_at: now - 60_000,
        ..coordinator("release-checks", State::Idle)
    });
    let mut v = View::new("release-checks");
    let mut units = vec![];
    let mut inbox = vec![];
    for (i, (name, goal, report, ago)) in [
        (
            "docs",
            "Check every link in the docs",
            "DOCS: no broken links in 34 pages",
            120_000,
        ),
        (
            "examples",
            "Run every example and report what fails",
            "EXAMPLES: all three run; the CLI one is slow (41s)",
            60_000,
        ),
        (
            "changelog",
            "Check that the changelog names every change",
            "CHANGELOG: one change is missing (#212 health checks)",
            0,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("w0000000-{}", i + 1);
        a.upsert(Thread {
            updated_at: now - ago,
            ..worker(&id, "release-checks", name, State::Idle)
        });
        v.goals.insert(name.into(), goal.into());
        units.push(unit(name, "in-flight", "", ""));
        inbox.push(InboxRow {
            pointer: InboxPointer {
                ts: "2026-12-07T10:00:00.000Z".into(),
                agent: id,
                unit: name.into(),
                status: "done".into(),
                report: format!("/r/{name}.md"),
            },
            text: Some(report.into()),
        });
    }
    v.snap = Snap {
        units,
        inbox,
        gates: vec![Gate::Open {
            id: "ship".into(),
            question: "All checks are in. Ship the release?".into(),
            options: "yes|no".into(),
            default_answer: "no".into(),
        }],
        ok: true,
    };
    v.sel = 7;
    a.overlay = Some(Overlay::Orch(Orch::Program(v)));
    a
}

#[test]
fn the_form_is_boxed_fields_after_the_design() {
    let mut a = figma_form();
    let text = render(&mut a, 120, 34);
    for want in [
        "Orchestrate  new program",
        "[×]",
        "A coordinator splits your task into units and starts a worker for each. Workers report",
        "to its inbox; gates wait for you before anything ships.",
        "╭",
        "│ release-checks",
        "Agent",
        "‹ grok ›   claude · grok",
        "❯ Task",
        "│ Check the docs, the examples and the changelog before the release",
        "What the program should get done, in plain words; the coordinator splits it up.",
        "│ ~/Work/acme-api",
        "[ Start program ]",
        "Enter:start │ Tab:next │ ←→:agent │ Esc:back",
    ] {
        assert!(text.contains(want), "lacks {want:?}\n{text}");
    }
    // Only the field with the focus has the yellow frame and its help.
    let buf = draw(&mut a, 120, 34);
    let y = |needle: &str| {
        tests_look::text(&buf)
            .lines()
            .position(|l| l.contains(needle))
            .unwrap() as u16
    };
    let edge = |y: u16| buf[(12, y)].fg;
    let yellow = th::MARK.fg().fg;
    let task = y("Check the docs, the examples");
    assert_eq!(Some(edge(task)), yellow);
    assert_ne!(Some(edge(y("release-checks"))), yellow);
    // A phone gets the short sentence, not the paragraph cut in the middle.
    let text = render(&mut a, 40, 26);
    assert!(text.contains("A task, split between workers."), "{text}");
    assert!(!text.contains("gates wait"), "{text}");
    // A short screen drops the boxes, not the fields.
    let text = render(&mut a, 100, 16);
    for want in ["Name", "Agent", "Task", "Folder", "Start program"] {
        assert!(text.contains(want), "{text}");
    }
}

#[test]
fn the_program_view_is_sections_of_rows_and_the_selected_one_is_a_card() {
    let mut a = figma_program();
    let text = render(&mut a, 120, 34);
    for want in [
        "Orchestrate  release-checks  · 0 working · needs you: 1 gate",
        "[×]",
        "Coordinator ──",
        "● coordinator  grok",
        "waiting for your answer at gate ship",
        "Workers · 3 ──",
        "✓ docs       Check every link in the docs",
        "reported · 2m",
        "reported · 1m",
        "reported · now",
        "Inbox · 3 unread ──",
        "● docs → coordinator",
        "DOCS: no broken links in 34 pages",
        "Gates · 1 ──",
        "◆ ship  All checks are in. Ship the release?",
        "needs you",
        "yes / no · default no",
    ] {
        assert!(text.contains(want), "lacks {want:?}\n{text}");
    }
    // The selected row is a rounded card in the colour of its state, the rows around it stay put.
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().position(|l| l.contains("◆ ship")).unwrap();
    assert!(
        lines[at - 1].contains('╭') && lines[at + 2].contains('╰'),
        "{text}"
    );
    let moved = {
        press(&mut a, KeyCode::Up);
        render(&mut a, 120, 34)
    };
    let again = moved.lines().position(|l| l.contains("◆ ship")).unwrap();
    assert_eq!(
        again,
        at - 1 + 1,
        "the gate moved when the card left it\n{moved}"
    );
    // The card is magenta, as what needs the person is everywhere.
    let mut b = figma_program();
    let buf = draw(&mut b, 120, 34);
    assert_eq!(buf[(2, at as u16 - 1)].symbol(), "╭");
    let magenta = th::ATTENTION.blend(th::BG, 0.8).fg().fg;
    assert_eq!(Some(buf[(2, at as u16 - 1)].fg), magenta);
    // A tight screen lifts the row instead of drawing the card.
    let (mut b, _l) = running_program();
    let text = render(&mut b, 100, 22);
    assert!(text.contains("Gates · 2") && !text.contains('╭'), "{text}");
}

/// The form and the program view as text and with ANSI colours in `$RIP_DUMP_DIR` (run with
/// `COLORTERM=truecolor`; `RIP_DUMP_THEME` picks the theme, `ripperdoc` by default): the Figma
/// frames 15a and 15b at 120x34, and the older scenes at 100 and 60 columns; nothing without the
/// variable.
#[test]
fn dump_orchestrate() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let t =
        th::Theme::by_name(&std::env::var("RIP_DUMP_THEME").unwrap_or("ripperdoc".into())).unwrap();
    let write = |name: &str, buf: &ratatui::buffer::Buffer| {
        std::fs::write(
            Path::new(&dir).join(format!("{name}.txt")),
            tests_look::text(buf),
        )
        .unwrap();
        std::fs::write(Path::new(&dir).join(format!("{name}.ansi.txt")), ansi(buf)).unwrap();
    };
    for (name, mut a, h) in [
        ("15a", figma_form(), 34),
        ("15b", figma_program(), 34),
        ("15b-tight", figma_program(), 24),
        ("15a-tight", figma_form(), 16),
    ] {
        write(name, &th::scoped(t, || draw(&mut a, 120, h)));
    }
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
            write(
                &format!("orch-{what}-{name}"),
                &th::scoped(t, || draw(a, size.0, size.1)),
            );
        }
    }
}
