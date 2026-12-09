//! Fix round 2 (TUI): what a refused delete says, the resume list newest first, an approval and
//! its rule wrapped whole, the agent layer on a phone, and the worktree switch of a new thread.

use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind},
};
use rip_proto::State;
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    sync::atomic::AtomicUsize,
};

fn app() -> (App, UnixListener) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("r2{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.cwd = "/usr/local/src/ripperdoc-tui".into();
    a.home = std::env::temp_dir().join(format!("r2-home-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&a.home).unwrap();
    (a, l)
}

fn thread(id: &str, project: &str, title: &str, updated_at: i64) -> Thread {
    Thread {
        id: id.into(),
        project: project.into(),
        provider: Provider::Claude {
            permission_mode: None,
            model: None,
            effort: None,
        },
        cwd: project.into(),
        state: State::Idle,
        provider_session: None,
        role: Role::Plain,
        worktree: None,
        imported_from: None,
        title: Some(title.into()),
        model: None,
        updated_at,
        archived_at: None,
        created_by: None,
        agents_running: 0,
    }
}

fn ev(thread: &str, seq: u64, kind: EventKind, payload: Value) -> Event {
    Event {
        thread: thread.into(),
        seq,
        ts: 0,
        kind,
        payload,
    }
}

fn render(a: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(a: &mut App, code: KeyCode) {
    a.key(KeyEvent::new(code, KeyModifiers::NONE));
}

/// What is on the screen, without spacing, borders or rails: wrapped text reads as it was written.
fn squeezed(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !"┃│▏▕▌▁▔".contains(*c))
        .collect()
}

fn open(a: &mut App, id: &str, state: State) {
    a.upsert(Thread {
        state,
        ..thread(id, "/p", "fix the build", 0)
    });
    a.screen = Screen::Thread;
    a.current = Some(id.into());
}

/// A fake ripd that answers every call with an error (what ripd says when it refuses).
fn refusing(l: UnixListener, message: &'static str) {
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let _ = writeln!(
                w,
                "{}",
                json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32000, "message": message}})
            );
        }
    });
}

#[test]
fn a_refused_delete_says_why_and_the_way_out_at_45_columns() {
    let (mut a, l) = app();
    // ripd's own words: the reason first, the path last.
    refusing(
        l,
        "3 uncommitted or untracked path(s); nothing was deleted. Commit or discard them, or archive instead. Worktree: /private/tmp/claude-artifacts/27deffb0/worktrees/rip-1234abcd",
    );
    a.upsert(thread("aaaa0001-1", "/w/alpha", "alpha one", 1));
    a.overlay = Some(Overlay::Picker(Picker::default()));
    a.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    press(&mut a, KeyCode::Char('y'));
    for w in [40, 45] {
        let text = render(&mut a, w, 24);
        let flat = squeezed(&text);
        assert!(
            flat.contains(&squeezed("3 uncommitted or untracked path(s)"))
                && flat.contains(&squeezed("Commit or discard them, or archive instead.")),
            "{w} cols:\n{text}"
        );
    }
    assert!(a.threads.iter().any(|t| t.id == "aaaa0001-1"));
}

#[test]
fn the_resume_list_has_the_newest_first_within_each_project() {
    let (mut a, _l) = app();
    a.upsert(thread("aaaa0001-1", "/w/alpha", "alpha old", 100));
    a.upsert(thread("bbbb0001-1", "/w/beta", "beta mid", 200));
    a.upsert(thread("aaaa0002-1", "/w/alpha", "alpha new", 300));
    a.upsert(thread("bbbb0002-1", "/w/beta", "beta oldest", 50));
    let p = Picker::default();
    let order: Vec<&str> = a
        .picked_in(&p)
        .iter()
        .map(|t| t.title.as_deref().unwrap())
        .collect();
    // The project of the newest thread leads; inside a project the newest thread does.
    assert_eq!(order, ["alpha new", "alpha old", "beta mid", "beta oldest"]);
    a.overlay = Some(Overlay::Picker(p));
    let text = render(&mut a, 45, 24);
    let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("no {s:?}\n{text}"));
    assert!(at("alpha new") < at("alpha old") && at("alpha old") < at("beta mid"));
    // The cursor starts on the first row: the newest thread.
    assert!(matches!(&a.overlay, Some(Overlay::Picker(p)) if p.sel == 0));
}

#[test]
fn a_delete_names_the_worktree_and_an_empty_list_says_so() {
    let (mut a, _l) = app();
    a.overlay = Some(Overlay::Picker(Picker::default()));
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("no sessions yet") && !text.contains("no matching"),
        "{text}"
    );
    a.upsert(thread("aaaa0001-1", "/w/alpha", "alpha one", 1));
    for c in "zzz".chars() {
        press(&mut a, KeyCode::Char(c));
    }
    assert!(render(&mut a, 45, 24).contains("no matching sessions"));
    for _ in 0..3 {
        press(&mut a, KeyCode::Backspace);
    }
    // Without a worktree the question is about the history; with one the worktree and its branch
    // are named before the y.
    a.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    let flat = squeezed(&render(&mut a, 45, 24));
    assert!(flat.contains(&squeezed("and its history? y / N")), "{flat}");
    press(&mut a, KeyCode::Esc);
    a.upsert(Thread {
        worktree: Some(rip_proto::Worktree {
            path: "/h/worktrees/x".into(),
            branch: "rip/x".into(),
            repo: "/w/alpha".into(),
        }),
        ..thread("aaaa0001-1", "/w/alpha", "alpha one", 1)
    });
    a.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    for w in [40, 45] {
        let flat = squeezed(&render(&mut a, w, 24));
        assert!(
            flat.contains(&squeezed("its history, worktree and branch? y / N")),
            "{w} cols: {flat}"
        );
    }
}

fn card(a: &mut App, id: &str, cmd: &str) {
    open(a, id, State::AwaitingApproval);
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::ApprovalRequest,
            json!({"request_id": "r1", "tool_call": {"title": "Bash", "rawInput": {"command": cmd}}}),
        )],
    );
}

#[test]
fn the_request_and_the_rule_to_save_are_wrapped_whole_before_confirming() {
    let (mut a, _l) = app();
    let cmd = "cargo test -p ripd --features very-long-feature-name-here && echo finished-all-the-checks-here";
    card(&mut a, "7025aa11-1", cmd);
    for (w, h) in [(40, 24), (45, 24), (45, 36)] {
        let text = render(&mut a, w, h);
        assert!(
            squeezed(&text).contains(&squeezed(cmd)),
            "{w}x{h} request:\n{text}"
        );
    }
    a.key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    let rule = a.rule().unwrap();
    assert!(rule.len() > 90, "{rule}");
    for (w, h) in [(40, 24), (45, 24), (45, 36)] {
        let text = render(&mut a, w, h);
        assert!(text.contains("Always allow?"), "{w}x{h}\n{text}");
        assert!(
            squeezed(&text).contains(&squeezed(&rule)),
            "{w}x{h} rule:\n{text}"
        );
        assert!(!text.contains('…'), "{w}x{h} cut:\n{text}");
    }
}

#[test]
fn two_whole_agent_messages_stay_apart_and_old_chunks_run_together() {
    let (mut a, _l) = app();
    let id = "6600ff66-1";
    open(&mut a, id, State::Idle);
    let text = |seq, t: &str, whole: bool| {
        let mut p = json!({"text": t});
        if whole {
            p["whole"] = json!(true);
        }
        ev(id, seq, EventKind::AgentText, p)
    };
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            text(2, "slow one", true),
            text(3, "fake claude says", true),
            ev(id, 4, EventKind::UserMsg, json!({"text": "again"})),
            text(5, "ans", false),
            text(6, "wer", false),
        ],
    );
    let screen = render(&mut a, 45, 24);
    assert!(!screen.contains("slow onefake"), "{screen}");
    assert!(
        screen
            .lines()
            .any(|l| l.contains("slow one") && !l.contains("fake claude"))
            && screen.lines().any(|l| l.contains("fake claude says")),
        "{screen}"
    );
    assert!(screen.contains("answer"), "{screen}");
}

#[test]
fn the_epoch_after_a_usage_limit_is_not_shown() {
    let (mut a, _l) = app();
    let id = "6600ff66-2";
    open(&mut a, id, State::Failed);
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::Error,
            json!({"message": "Claude AI usage limit reached|1796466986"}),
        )],
    );
    let screen = render(&mut a, 45, 24);
    assert!(screen.contains("usage limit reached"), "{screen}");
    assert!(
        !screen.contains("1796466986") && !screen.contains('|'),
        "{screen}"
    );
}

#[test]
fn every_option_of_the_agent_layer_is_in_view_at_40_columns() {
    let (mut a, _l) = app();
    let dirs = vec![
        "/srv/a/very/long/project/directory/name".into(),
        "/p/x".into(),
    ];
    a.overlay = Some(Overlay::Model(model::Pick::for_new(
        (true, true),
        true,
        None,
        None,
        ("default", false),
        dirs,
        "/p/x",
    )));
    for w in [40, 45] {
        let screen = render(&mut a, w, 36);
        // Every row, with its value and the arrows, fits.
        for row in ["Agent", "Model", "Effort", "Mode", "Worktree", "Dir"] {
            let l = screen.lines().find(|l| l.contains(row));
            assert!(
                l.is_some_and(|l| l.contains('‹') && l.contains('›')),
                "{w} cols: {row}\n{screen}"
            );
        }
        assert!(
            screen.lines().all(|l| l.chars().count() <= usize::from(w)),
            "{w}\n{screen}"
        );
    }
    // The `‹` of the effort row goes back: from the first, round to the last.
    let screen = render(&mut a, 40, 36);
    let (y, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("Effort"))
        .unwrap();
    let col = line[..line.find('‹').unwrap()].chars().count();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col as u16,
        row: y as u16,
        modifiers: KeyModifiers::NONE,
    });
    let Some(Overlay::Model(p)) = &a.overlay else {
        panic!("closed")
    };
    assert_eq!(p.choice().2.as_deref(), Some("max"));
}

#[test]
fn the_worktree_switch_of_the_new_thread_layer_reaches_thread_create() {
    let (mut a, _l) = app();
    assert!(a.create_params(&None)["worktree"].is_null());
    a.overlay = Some(Overlay::Model(model::Pick::for_new(
        (true, true),
        true,
        None,
        None,
        ("default", false),
        vec![],
        "/p/x",
    )));
    // Agent, Model, Effort, Mode, then Worktree: right once switches it on.
    for _ in 0..4 {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Right);
    assert!(render(&mut a, 45, 24).contains("Worktree"));
    press(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none() && a.new_worktree);
    let params = a.create_params(&Some("go".into()));
    assert_eq!(params["worktree"], json!({}));
    // What ripd reads: a worktree with a default name.
    let p: rip_proto::CreateParams = serde_json::from_value(params).unwrap();
    assert!(p.worktree.is_some_and(|w| w.name.is_none()));
}
