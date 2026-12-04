use super::logo::{self, Glitch, Rng, neon_rgb, paint};
use super::ui::{clip, fit, short_path, wrap};
use super::*;
use ratatui::{Terminal, backend::TestBackend, style::Color, style::Style};
use rip_proto::{ImportedFrom, State, Worktree};
use std::os::unix::net::UnixListener;
use std::sync::atomic::AtomicUsize;

/// An App on a connection nobody answers: enough to draw and to press keys that call nothing.
fn app() -> (App, UnixListener) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "rt{}-{}.sock",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.truecolor = true;
    a.branch = Some("main".into());
    a.cwd = "/usr/local/src/ripperdoc-tui".into();
    (a, l)
}

fn thread(id: &str, state: State) -> Thread {
    Thread {
        id: id.into(),
        project: "/p".into(),
        provider: Provider::Claude {
            permission_mode: None,
        },
        cwd: "/p/proj".into(),
        state,
        provider_session: None,
        role: Role::Plain,
        worktree: None,
        imported_from: None,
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

fn t3(id: &str, imported: Option<&str>, resumable: bool) -> T3Thread {
    T3Thread {
        t3_thread_id: id.into(),
        title: format!("T3 conversation about {id} with a rather long title"),
        provider: "claudeAgent".into(),
        updated_at: "2026-12-04T10:20:30.000Z".into(),
        message_count: 42,
        archived: id == "arch",
        imported_thread: imported.map(String::from),
        resumable,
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

fn key(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

const SIZES: [(u16, u16); 3] = [(40, 20), (80, 24), (160, 40)];

#[test]
fn home_renders_at_all_sizes() {
    let (mut a, _l) = app();
    a.t3 = vec![t3("a", None, true)];
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        for want in [
            "New thread",
            "ctrl+n",
            "Resume",
            "ctrl+r",
            "Import from T3 Code (1)",
            "ctrl+t",
            "Quit",
            "Ask anything",
            "claude · default",
            "main ",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
        // Whatever the width, no row may be wider than the screen (the buffer is exact), and the
        // input box has to be there.
        assert!(text.contains('┌') && text.contains('┘'), "{w}x{h}\n{text}");
    }
    // The big logo needs room; the narrow ones fall back to the compact one.
    assert!(render(&mut a, 160, 40).contains("██╔══██╗"));
    assert!(render(&mut a, 40, 20).contains("█▀▄ █ █▀▀ █▀▀ ██▄"));
    assert!(render(&mut a, 30, 20).contains("RIPPERDOC"));
}

#[test]
fn home_hides_import_without_new_t3_threads_and_shows_disconnect() {
    let (mut a, _l) = app();
    a.t3 = vec![t3("a", Some("x"), true)];
    a.connected = false;
    let text = render(&mut a, 40, 20);
    assert!(!text.contains("Import from T3"), "{text}");
    assert!(text.contains("disconnected"), "{text}");
    a.claude = false;
    assert!(render(&mut a, 40, 20).contains("grok · acp"));
}

#[test]
fn thread_view_renders_at_all_sizes() {
    let (mut a, _l) = app();
    let id = "1a2b3c4d-0000";
    let mut t = thread(id, State::AwaitingApproval);
    t.worktree = Some(Worktree {
        path: "/w".into(),
        branch: "rip/x".into(),
        repo: "/r".into(),
    });
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "hello there"})),
            ev(id, 2, EventKind::AgentText, json!({"text": "reply "})),
            ev(id, 3, EventKind::AgentText, json!({"text": "text"})),
            ev(id, 4, EventKind::ToolCall, json!({"name": "Bash", "input": {"command": "ls -la"}})),
            ev(id, 5, EventKind::ToolResult, json!({"content": "total 0"})),
            ev(id, 6, EventKind::StateChanged, json!({"state": "awaiting_approval"})),
            ev(
                id,
                7,
                EventKind::ApprovalRequest,
                json!({"request_id": "r", "tool_call": {"title": "Bash", "rawInput": {"command": "rm x"}},
                       "options": [{"name": "Allow"}, {"name": "Deny"}]}),
            ),
        ],
    );
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        for want in [
            "claude",
            "1a2b3c4d",
            "approval",
            "❯ hello there",
            "reply text",
            "› Bash ls -la",
            "↳ total 0",
            "APPROVAL NEEDED",
            "approvals 1/1",
            "esc home",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
        assert!(text.contains('┌'), "{w}x{h}: no input box\n{text}");
    }
    // Wide enough for the worktree, too narrow for it at 40 columns.
    assert!(render(&mut a, 160, 40).contains("worktree rip/x"));
    assert!(!render(&mut a, 40, 20).contains("worktree"));
}

#[test]
fn thread_view_without_events_and_before_ripd_lists_it() {
    let (mut a, _l) = app();
    a.screen = Screen::Thread;
    a.current = Some("ffffffff-1".into());
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        assert!(text.contains("ffffffff"), "{text}");
    }
    a.upsert(thread("ffffffff-1", State::Idle));
    assert!(render(&mut a, 40, 20).contains("no messages yet"));
}

#[test]
fn overlays_render_at_all_sizes() {
    let (mut a, _l) = app();
    let mut imported = thread("22222222-2", State::Running);
    imported.imported_from = Some(Box::new(ImportedFrom {
        source: "t3".into(),
        t3_thread_id: "x".into(),
        title: "Imported conversation".into(),
    }));
    a.upsert(thread("11111111-1", State::Idle));
    a.upsert(imported);
    a.upsert(Thread {
        role: Role::Coordinator {
            program: "prog".into(),
        },
        ..thread("33333333-3", State::AwaitingApproval)
    });
    a.upsert(Thread {
        role: Role::Worker {
            program: "prog".into(),
            parent: "33333333-3".into(),
            unit: "u1".into(),
        },
        ..thread("44444444-4", State::Failed)
    });
    a.t3 = vec![
        t3("a", None, true),
        t3("b", None, false),
        t3("arch", None, true),
        t3("c", Some("22222222-2"), true),
    ];
    a.overlay = Some(Overlay::Picker(Picker::default()));
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        for want in [
            "Resume",
            "4 threads",
            "Imported conversation",
            "orchestrate prog",
            "worker u1",
            "t3",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    a.overlay = Some(Overlay::Import(Import {
        sel: 1,
        marked: ["a".to_string()].into(),
    }));
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        for want in [
            "Import from T3 Code",
            "1 selected",
            "[x]",
            "[ ]",
            "[✓]",
            "resumable",
            "history only",
            "archived",
        ] {
            // 40x20 shows ~8 two-line rows; all four fit.
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    a.overlay = Some(Overlay::Orch(OrchForm {
        slug: "ship-it".into(),
        claude: true,
        prompt: "do the thing".into(),
        field: 2,
    }));
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        for want in [
            "Orchestrate",
            "slug",
            "ship-it",
            "< claude >",
            "do the thing",
            "enter start",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
}

#[test]
fn picker_filters_and_keeps_selection_on_a_row() {
    let (mut a, _l) = app();
    a.upsert(thread("aaaaaaaa-1", State::Idle));
    a.upsert(Thread {
        cwd: "/p/other".into(),
        ..thread("bbbbbbbb-2", State::Idle)
    });
    let mut p = Picker::default();
    for c in "oth".chars() {
        p = a.picker_key(p, key(KeyCode::Char(c))).unwrap();
    }
    assert_eq!(a.picked(&p.filter).len(), 1);
    p.sel = 1;
    let p = a.picker_key(p, key(KeyCode::Down)).unwrap();
    assert_eq!(p.sel, 0);
    assert!(a.picker_key(p, key(KeyCode::Esc)).is_none());
}

#[test]
fn import_marks_skip_imported_threads() {
    let (mut a, _l) = app();
    a.t3 = vec![
        t3("a", None, true),
        t3("b", Some("x"), true),
        t3("c", None, false),
    ];
    let m = a
        .import_key(Import::default(), key(KeyCode::Char('a')))
        .unwrap();
    assert_eq!(m.marked.len(), 2);
    assert!(!m.marked.contains("b"));
    let m = a.import_key(m, key(KeyCode::Char('a'))).unwrap();
    assert!(m.marked.is_empty());
    let m = a
        .import_key(
            Import {
                sel: 1,
                ..Default::default()
            },
            key(KeyCode::Char(' ')),
        )
        .unwrap();
    assert!(m.marked.is_empty(), "an imported thread cannot be marked");
    let m = a
        .import_key(
            Import {
                sel: 2,
                ..Default::default()
            },
            key(KeyCode::Char(' ')),
        )
        .unwrap();
    assert!(m.marked.contains("c"));
}

#[test]
fn the_screen_only_moves_on_home() {
    let (mut a, _l) = app();
    a.anim = true;
    assert!(a.moving());
    a.screen = Screen::Thread;
    assert!(!a.moving());
    a.screen = Screen::Home;
    a.overlay = Some(Overlay::Picker(Picker::default()));
    assert!(!a.moving());
    a.overlay = None;
    a.anim = false;
    assert!(!a.moving());
}

#[test]
fn glitch_is_deterministic_and_short() {
    for tick in 0..400 {
        assert_eq!(Glitch::at(tick, 6), Glitch::at(tick, 6));
    }
    assert!(!Glitch::at(0, 6).active(), "quiet on the first frame");
    let active = (0..400).filter(|&t| Glitch::at(t, 6).active()).count();
    assert!((1..100).contains(&active), "{active} glitchy ticks of 400");
    let seq = |seed| {
        let mut r = Rng::new(seed);
        (0..8).map(|_| r.next()).collect::<Vec<_>>()
    };
    assert_eq!(seq(7), seq(7));
    assert_ne!(seq(7), seq(8));
    assert_ne!(seq(0), seq(1));
}

#[test]
fn gradient_moves_with_time_and_falls_back_to_256_colours() {
    assert_ne!(neon_rgb(5, 0, 0.0), neon_rgb(5, 0, 0.9));
    assert_ne!(neon_rgb(0, 0, 0.0), neon_rgb(30, 0, 0.0));
    assert!(matches!(paint(neon_rgb(1, 1, 0.0), true), Color::Rgb(..)));
    assert!(matches!(
        paint(neon_rgb(1, 1, 0.0), false),
        Color::Indexed(16..=231)
    ));
    let rows = logo::rows(160, 40);
    let at = |t| format!("{:?}", logo::lines(&rows, 160, t, false, true));
    assert_ne!(at(0.0), at(0.5));
    assert_eq!(at(0.5), at(0.5));
}

#[test]
fn every_logo_row_has_one_width() {
    let rows = logo::rows(160, 40);
    assert_eq!(rows.len(), 6);
    assert!(
        rows.iter()
            .all(|r| r.chars().count() == logo::BIG_W as usize)
    );
    let small = logo::rows(40, 20);
    assert!(
        small
            .iter()
            .all(|r| r.chars().count() == logo::SMALL_W as usize)
    );
    assert_eq!(logo::rows(20, 20), ["RIPPERDOC"]);
}

#[test]
fn hints_shrink_and_paths_abbreviate() {
    let opts = ["long long long", "long", "l"];
    assert_eq!(fit(&opts, 20), "long long long");
    assert_eq!(fit(&opts, 5), "long");
    assert_eq!(fit(&["abc", ""], 1), "");
    assert_eq!(
        short_path("/usr/local/src/ripperdoc-tui", 80),
        "/usr/local/src/ripperdoc-tui"
    );
    assert_eq!(
        short_path("/usr/local/src/ripperdoc-tui", 24),
        "/u/l/src/ripperdoc-tui"
    );
    assert_eq!(
        short_path("/usr/local/src/ripperdoc-tui", 20),
        "/u/l/s/ripperdoc-tui"
    );
    assert!(
        short_path("/usr/local/src/ripperdoc-tui", 12)
            .chars()
            .count()
            <= 12
    );
    assert_eq!(clip("abcdef", 4), "abc…");
}

#[test]
fn wrap_breaks_at_words_and_splits_long_ones() {
    let rows = |text: &str, w, first: &str| {
        let mut out = vec![];
        wrap(&mut out, text, w, Style::new(), first);
        out.iter().map(|l| l.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(rows("aaa bbb ccc", 7, ""), ["aaa bbb", "ccc"]);
    assert_eq!(rows("abcdefghij", 4, ""), ["abcd", "efgh", "ij"]);
    assert_eq!(
        rows("one two\n\n    code here", 9, "❯ "),
        ["❯ one two", "  ", "     code", "     here"]
    );
}

#[test]
fn several_pending_approvals_can_be_picked() {
    let (mut a, _l) = app();
    let id = "5e5e5e5e-1";
    a.upsert(thread(id, State::AwaitingApproval));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    let req = |seq, rid: &str, cmd: &str| {
        ev(
            id,
            seq,
            EventKind::ApprovalRequest,
            json!({"request_id": rid, "tool_call": {"title": "Bash", "rawInput": {"command": cmd}}}),
        )
    };
    a.events.insert(
        id.into(),
        vec![
            ev(
                id,
                1,
                EventKind::StateChanged,
                json!({"state": "awaiting_approval"}),
            ),
            req(2, "r1", "first-cmd"),
            req(3, "r2", "second-cmd"),
        ],
    );
    let text = render(&mut a, 40, 20);
    assert!(text.contains("approvals 1/2"), "{text}");
    assert_eq!(a.chosen().unwrap().seq, 2);
    a.key(key(KeyCode::Char(']')));
    assert_eq!(a.chosen().unwrap().seq, 3);
    assert!(render(&mut a, 40, 20).contains("approvals 2/2"));
    a.key(key(KeyCode::Char('[')));
    assert_eq!(a.chosen().unwrap().seq, 2);
    // Once text is typed, the picking keys are text again.
    a.input = "x".into();
    a.key(key(KeyCode::Char(']')));
    assert_eq!(a.input, "x]");
}
