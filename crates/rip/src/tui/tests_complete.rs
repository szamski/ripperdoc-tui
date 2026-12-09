//! Completion in the running TUI: the popup above the prompt, its keys, and the notification that
//! brings the agent's commands.

use super::*;
use ratatui::{Terminal, backend::TestBackend};
use rip_proto::{AgentCommand, Role, State};
use std::{os::unix::net::UnixListener, sync::atomic::Ordering};

fn app() -> (App, UnixListener) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "rc{}-{}.sock",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.home = std::env::temp_dir().join(format!("rc-home-{}", std::process::id()));
    (a, l)
}

fn thread(id: &str, cwd: &str, state: State) -> Thread {
    Thread {
        id: id.into(),
        project: "/p".into(),
        provider: Provider::Claude {
            permission_mode: None,
            model: None,
            effort: None,
        },
        cwd: cwd.into(),
        state,
        provider_session: None,
        role: Role::Plain,
        worktree: None,
        imported_from: None,
        title: None,
        model: None,
        updated_at: 0,
        archived_at: None,
        created_by: None,
        agents_running: 0,
    }
}

fn cmd(name: &str, desc: &str, skill: bool) -> AgentCommand {
    AgentCommand {
        name: name.into(),
        description: Some(desc.into()),
        hint: None,
        skill,
    }
}

fn open(a: &mut App, state: State) {
    a.upsert(thread("thread-01", "/nonexistent-cwd", state));
    a.open_thread("thread-01".into());
    a.agent_cmds.insert(
        "thread-01".into(),
        AgentCommands {
            commands: vec![
                cmd(
                    "context",
                    "Show context window usage and session stats",
                    false,
                ),
                cmd("compact", "Compress conversation history", false),
                cmd("swiftui-expert-skill", "Use when writing SwiftUI", true),
            ],
            mcp: vec![],
        },
    );
}

fn key(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn type_str(a: &mut App, s: &str) {
    for c in s.chars() {
        a.key(key(KeyCode::Char(c)));
    }
}

fn render(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect()
}

#[test]
fn slash_popup_accepts_with_tab_and_enter() {
    let (mut a, _l) = app();
    open(&mut a, State::Idle);
    type_str(&mut a, "/con");
    a.key(key(KeyCode::Tab));
    assert_eq!(a.input, "/context ");
    // The space ended the word: no popup, so Enter sends rather than completes.
    assert!(a.popup().is_none());

    a.input.clear();
    type_str(&mut a, "/com");
    a.key(ctrl('n'));
    assert_eq!(a.popup().unwrap().sel, 0, "one match: next wraps to itself");
    a.key(key(KeyCode::Enter));
    assert_eq!(a.input, "/compact ");
}

#[test]
fn ctrl_p_and_ctrl_n_move_the_selection_and_do_not_switch_the_provider_on_home() {
    let (mut a, _l) = app();
    type_str(&mut a, "/");
    assert!(a.claude);
    a.key(ctrl('n'));
    a.key(ctrl('p'));
    assert!(
        a.claude && a.screen == Screen::Home,
        "ctrl+p/n belong to the popup"
    );
    assert_eq!(a.popup().unwrap().rows[0].label, "/attach");
    // Without a popup ctrl+p opens the layer of the next thread (`tests_r1`).
}

#[test]
fn esc_closes_the_popup_and_is_not_the_first_half_of_esc_esc() {
    let (mut a, _l) = app();
    open(&mut a, State::Running);
    type_str(&mut a, "/co");
    assert!(a.popup().is_some());
    a.key(key(KeyCode::Esc));
    assert!(a.popup().is_none() && a.armed.is_none());
    assert_eq!(a.input, "/co", "the text stays");
    // Typing on brings the popup back; Esc with none is the usual arming.
    a.key(key(KeyCode::Char('n')));
    assert!(a.popup().is_some());
    a.key(key(KeyCode::Esc));
    a.key(key(KeyCode::Backspace));
    a.input.clear();
    a.key(key(KeyCode::Esc));
    assert!(
        a.armed.is_some(),
        "without a popup Esc arms the stop as before"
    );
}

#[test]
fn enter_on_a_typed_out_command_sends_instead_of_completing() {
    let (mut a, _l) = app();
    open(&mut a, State::Idle);
    type_str(&mut a, "/context");
    // Exact match: Enter is not taken by the popup (the send itself needs ripd; the input going
    // into a job shows it left the prompt).
    a.key(key(KeyCode::Enter));
    assert!(a.input.is_empty() || a.job.is_some());
}

#[test]
fn the_commands_notification_replaces_the_thread_list_of_the_open_stream_only() {
    let (mut a, _l) = app();
    a.sub = Some(Sub {
        thread: "thread-01".into(),
        epoch: 7,
        stream: Stream {
            stop: Default::default(),
            open: Default::default(),
        },
    });
    let c = AgentCommands {
        commands: vec![cmd("x", "", false)],
        mcp: vec!["xcode".into()],
    };
    a.net(Msg::Commands(6, "thread-01".into(), c.clone()));
    assert!(a.agent_cmds.is_empty(), "a stale stream is ignored");
    a.net(Msg::Commands(7, "thread-01".into(), c.clone()));
    assert_eq!(a.agent_cmds["thread-01"], c);
    let m = rip_proto::Rpc::notification(
        "commands",
        json!({"thread": "thread-01", "commands": [{"name": "context"}], "mcp": ["a"]}),
    );
    let Some(Msg::Commands(7, t, got)) = commands(7, m) else {
        panic!("not decoded")
    };
    assert_eq!(
        (
            t.as_str(),
            got.commands[0].name.as_str(),
            got.mcp[0].as_str()
        ),
        ("thread-01", "context", "a")
    );
}

#[test]
fn popup_is_drawn_above_the_prompt_in_a_thread_and_on_home_at_100_and_45_columns() {
    for (w, h) in [(100u16, 30u16), (45, 24)] {
        let (mut a, _l) = app();
        open(&mut a, State::Idle);
        type_str(&mut a, "/");
        let rows = render(&mut a, w, h);
        let top = rows
            .iter()
            .position(|r| r.contains("commands"))
            .expect("popup frame");
        let sel = rows
            .iter()
            .position(|r| r.contains("❯ /attach"))
            .expect("selected row");
        let input = rows
            .iter()
            .rposition(|r| r.contains("❯ /"))
            .expect("prompt");
        assert!(top < sel && sel < input, "{w}x{h}\n{}", rows.join("\n"));
        assert!(rows.iter().any(|r| r.contains("/help")));
        for r in &rows {
            assert!(r.chars().count() <= w as usize);
        }
        // Home: same popup, no thread (so no /queue).
        let (mut a, _l) = app();
        type_str(&mut a, "/");
        let rows = render(&mut a, w, h);
        assert!(
            rows.iter().any(|r| r.contains("❯ /attach")),
            "{}",
            rows.join("\n")
        );
        assert!(!rows.iter().any(|r| r.contains("/queue")));
    }
}

#[test]
fn at_completes_files_of_the_threads_directory() {
    let d = std::env::temp_dir().join(format!("rc-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("notes.txt"), "x").unwrap();
    let (mut a, _l) = app();
    a.upsert(thread("thread-01", &d.display().to_string(), State::Idle));
    a.open_thread("thread-01".into());
    type_str(&mut a, "read @not");
    a.key(key(KeyCode::Tab));
    assert_eq!(a.input, "read @notes.txt ");
    std::fs::remove_dir_all(&d).unwrap();
}
