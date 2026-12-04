use super::logo::{self, Glitch, Rng, neon_rgb, paint};
use super::ui::{clip, fit, short_path, wrap};
use super::*;
use ratatui::{Terminal, backend::TestBackend, style::Color, style::Style};
use rip_proto::{DaemonState, ImportedFrom, State, Worktree};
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
    // Never the developer's own config or clipboard images.
    a.home = std::env::temp_dir().join(format!("rt-home-{}", std::process::id()));
    (a, l)
}

/// A directory of its own with a file of each name in it (the content is not an image, only the
/// extension matters to the prompt).
fn files(names: &[&str]) -> std::path::PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "rt-files-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&d).unwrap();
    for n in names {
        std::fs::write(d.join(n), "x").unwrap();
    }
    d.canonicalize().unwrap()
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
        title: None,
        model: None,
        updated_at: 0,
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
    // The wide logo needs room; narrower screens get RIPPER over DOC, then the spaced title.
    assert!(render(&mut a, 160, 40).contains("██▀███   ██▓ ██▓███   ██▓███"));
    assert!(render(&mut a, 45, 30).contains("▓█████▄  ▒█████"));
    assert!(render(&mut a, 30, 20).contains("╶┤ R I P P E R D O C ├╴"));
    assert!(render(&mut a, 22, 20).contains("RIPPERDOC"));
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
    a.tools_open = true;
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
            "▌ hello there",
            "reply text",
            "⏺ Bash  ls -la",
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
fn logo_variants_have_one_width_and_pick_by_size() {
    let width_of = |rows: &[String]| {
        let w = rows[0].chars().count();
        for r in rows {
            assert_eq!(r.chars().count(), w, "{r:?}");
        }
        w
    };
    // wide: 10 art rows and the circuit line, 73 columns.
    let wide = logo::rows(120, 40);
    assert_eq!((wide.len(), width_of(&wide)), (11, 73));
    // stack: RIPPER over DOC, 21 rows and the circuit line.
    let stack = logo::rows(60, 30);
    assert_eq!((stack.len(), width_of(&stack)), (21, 47));
    // phone: RIP / PER / DOC, the 5 solid rows of each.
    let phone = logo::rows(45, 30);
    assert_eq!((phone.len(), width_of(&phone)), (15, 26));
    // mini one-liner, then plain text.
    let mini = logo::rows(30, 20);
    assert_eq!((mini.len(), width_of(&mini)), (1, logo::MINI_W as usize));
    assert_eq!(logo::rows(20, 10), ["RIPPERDOC"]);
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

#[test]
fn the_prompt_grows_with_its_text_up_to_six_rows() {
    let (mut a, _l) = app();
    a.input = "one\ntwo\nthree".into();
    let text = render(&mut a, 40, 24);
    for want in ["❯ one", "  two", "  three"] {
        assert!(text.contains(want), "{text}");
    }
    let boxed = |t: &str| {
        t.lines()
            .filter(|l| l.contains('┌') || l.contains('└'))
            .count()
    };
    assert_eq!(boxed(&text), 2);
    // Ten rows: the box stops at six and shows the last ones.
    a.input = (1..=10)
        .map(|n| format!("row{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let text = render(&mut a, 40, 30);
    assert!(
        text.contains("row10") && text.contains("row5") && !text.contains("row4"),
        "{text}"
    );
    // A long line wraps instead of scrolling sideways.
    a.input = "word ".repeat(30);
    assert!(render(&mut a, 40, 30).matches("word").count() >= 25);
    // Newline keys do not send; they are in the text.
    a.input.clear();
    a.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
    a.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    a.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
    assert_eq!(a.input, "a\nb\n\n");
}

#[test]
fn a_paste_keeps_its_newlines_and_a_dragged_image_becomes_a_chip() {
    let (mut a, _l) = app();
    let d = files(&["my shot.png", "notes.txt", "plain.png"]);
    a.paste("line one\r\nline two\n\nline four");
    assert_eq!(a.input, "line one\nline two\n\nline four");
    a.input.clear();
    // A terminal escapes the space of a dragged file like a shell does.
    a.paste(&format!("{}/my\\ shot.png", d.display()));
    assert!(a.input.is_empty());
    assert_eq!(a.attached, [d.join("my shot.png")]);
    let text = render(&mut a, 45, 24);
    assert!(text.contains("[img: my shot.png]"), "{text}");
    // Other files and a word that merely looks like a file stay text.
    a.paste(&format!("{}/notes.txt", d.display()));
    assert_eq!(a.input, format!("{}/notes.txt ", d.display()));
    a.input.clear();
    a.paste("plain.png");
    assert_eq!(a.input, "plain.png");
    // Pasting does nothing under an overlay (it has no free text but its own fields).
    a.overlay = Some(Overlay::Picker(Picker::default()));
    a.paste("zzz");
    assert_eq!(a.input, "plain.png");
}

#[test]
fn image_paths_in_the_text_are_chips_and_leave_the_message() {
    let (mut a, _l) = app();
    let d = files(&["a.PNG", "b.jpg", "c.txt"]);
    a.cwd = d.display().to_string();
    a.input = format!("look at {}/a.PNG and b.jpg now c.txt nope.png", d.display());
    let (text, found) = a.split_input();
    assert_eq!(text, "look at and now c.txt nope.png");
    assert_eq!(found, [d.join("a.PNG"), d.join("b.jpg")]);
    let text = render(&mut a, 45, 24);
    assert!(text.contains("[img: a.PNG] [img: b.jpg]"), "{text}");
    assert!(text.contains("ctrl+x"), "{text}");
    // ctrl+x takes the last chip away, from the text first, then the added ones.
    a.attached.push(d.join("c.txt"));
    let ctrl_x = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
    a.key(ctrl_x);
    assert_eq!(a.split_input().1, [d.join("c.txt"), d.join("a.PNG")]);
    a.key(ctrl_x);
    a.key(ctrl_x);
    assert!(a.attached.is_empty());
    assert_eq!(a.input, "look at and now c.txt nope.png");
}

#[test]
fn slash_attach_takes_images_as_chips_and_other_files_as_paths() {
    let (mut a, _l) = app();
    let d = files(&["i.webp", "doc.txt"]);
    a.cwd = d.display().to_string();
    a.input = "/attach i.webp".into();
    assert!(a.slash());
    assert_eq!((a.input.as_str(), a.attached.len()), ("", 1));
    a.input = "/attach doc.txt".into();
    assert!(a.slash());
    assert_eq!(a.input, format!("{}/doc.txt ", d.display()));
    assert_eq!(a.attached.len(), 1);
    // A missing file changes nothing but the status.
    a.input = "/attach nope.png".into();
    assert!(a.slash());
    assert_eq!(a.input, "/attach nope.png");
    assert!(a.status.contains("no such file"));
    a.input = "/attach".into();
    assert!(a.slash() && a.status.contains("usage"));
    // Only the command itself is one.
    a.input = "/attachment".into();
    assert!(!a.slash());
}

#[test]
fn shift_tab_walks_the_modes_and_the_caption_shows_them() {
    let (mut a, _l) = app();
    let tab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    let mut seen = vec![a.mode.clone()];
    for _ in 0..4 {
        a.key(tab);
        seen.push(a.mode.clone());
    }
    assert_eq!(seen, ["default", "acceptEdits", "auto", "plan", "default"]);
    a.key(tab);
    for size in [(40, 20), (45, 24), (80, 24)] {
        let text = render(&mut a, size.0, size.1);
        assert!(text.contains("claude · default · acceptEdits"), "{text}");
        // The model name takes the room the key hint had on a narrow panel.
        assert_eq!(text.contains("shift+tab"), size.0 >= 80, "{text}");
    }
    // The choice outlives the TUI, in the config file next to the other lines.
    std::fs::create_dir_all(&a.home).unwrap();
    std::fs::write(
        a.home.join("config"),
        "# mine\nother=1\npermission_mode=auto\n",
    )
    .unwrap();
    assert_eq!(state::read_mode(&a.home).as_deref(), Some("auto"));
    state::write_mode(&a.home, "plan").unwrap();
    let cfg = std::fs::read_to_string(a.home.join("config")).unwrap();
    assert_eq!(cfg, "# mine\nother=1\npermission_mode=plan\n");
    // grok has no modes: no cycle, and the caption says acp.
    a.claude = false;
    a.key(tab);
    assert_eq!(a.mode, "acceptEdits");
    assert!(render(&mut a, 40, 20).contains("grok · acp"));
}

#[test]
fn a_thread_shows_its_mode_and_attachments_in_the_transcript() {
    let (mut a, _l) = app();
    let id = "7a7a7a7a-1";
    a.upsert(Thread {
        provider: Provider::Claude {
            permission_mode: Some("plan".into()),
        },
        ..thread(id, State::Idle)
    });
    let grok = "8b8b8b8b-2";
    a.upsert(Thread {
        provider: Provider::Acp {
            command: vec!["grok".into()],
        },
        ..thread(grok, State::Idle)
    });
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::UserMsg,
            json!({"text": "what is this?", "attachments": [
                {"path": "/h/a/1-red.png", "name": "red.png", "mime": "image/png"},
                {"path": "/h/a/2-x.bin", "name": "x.bin", "mime": "application/octet-stream"}]}),
        )],
    );
    for (w, h) in [(40, 20), (45, 24), (80, 24)] {
        let text = render(&mut a, w, h);
        for want in [
            "▌ what is this?",
            "[img: red.png]",
            "[file: x.bin]",
            "claude · default · plan",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
    a.current = Some(grok.into());
    assert!(render(&mut a, 45, 24).contains("grok · acp"));
}

#[test]
fn the_footer_says_when_ripd_is_reloading() {
    let (mut a, _l) = app();
    let drain = |turns| DaemonState {
        draining: true,
        active_turns: turns,
        error: None,
    };
    a.net(Msg::Daemon(drain(2)));
    assert!(render(&mut a, 45, 20).contains("reloading after 2 turns…"));
    a.net(Msg::Daemon(drain(1)));
    assert!(render(&mut a, 45, 20).contains("reloading after 1 turn…"));
    a.upsert(thread("9c9c9c9c-1", State::Running));
    a.screen = Screen::Thread;
    a.current = Some("9c9c9c9c-1".into());
    assert!(render(&mut a, 45, 20).contains("reloading after 1 turn…"));
    // Done: the daemon came back (a fresh snapshot), or it gave up and said why.
    a.net(Msg::Snapshot(vec![]));
    assert_eq!(a.drain, None);
    a.net(Msg::Daemon(drain(3)));
    a.net(Msg::Daemon(DaemonState {
        draining: false,
        active_turns: 3,
        error: Some("reload aborted: 3 turn(s) still running".into()),
    }));
    assert_eq!(a.drain, None);
    assert!(render(&mut a, 60, 20).contains("reload aborted"));
}

#[test]
fn the_picker_shows_titles_and_ages_for_every_thread() {
    let (mut a, _l) = app();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    a.upsert(Thread {
        title: Some("fix the flaky login test".into()),
        updated_at: now - 5 * 60_000,
        ..thread("aaaa0000-1", State::Idle)
    });
    a.upsert(Thread {
        title: Some("rename the module".into()),
        updated_at: now - 3 * 3_600_000,
        ..thread("bbbb0000-2", State::Idle)
    });
    a.overlay = Some(Overlay::Picker(Picker::default()));
    for (w, h) in [(40, 20), (45, 24), (80, 24)] {
        let text = render(&mut a, w, h);
        for want in ["fix the flaky", "rename the", "5m", "3h"] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
    }
}

#[test]
fn a_view_comes_back_after_an_exec() {
    let (mut a, _l) = app();
    let d = files(&["keep.png", "gone.png"]);
    std::fs::remove_file(d.join("gone.png")).unwrap();
    a.restore_view(Some(state::View {
        thread: Some("abcd1234-5".into()),
        input: "half a\nmessage".into(),
        attached: vec![d.join("keep.png"), d.join("gone.png")],
        menu: 1,
        claude: false,
    }));
    assert_eq!(a.screen, Screen::Thread);
    assert_eq!(a.current.as_deref(), Some("abcd1234-5"));
    assert_eq!(
        (a.input.as_str(), a.menu, a.claude),
        ("half a\nmessage", 1, false)
    );
    assert_eq!(a.attached, [d.join("keep.png")]);
    assert!(a.sub.is_some(), "the transcript is followed again");
}

#[test]
fn a_replaced_binary_is_noticed_and_a_missing_one_is_not() {
    let d = files(&["bin"]);
    let f = d.join("bin");
    let stamp = |p: &std::path::Path| {
        let m = std::fs::metadata(p).unwrap();
        (m.len(), std::os::unix::fs::MetadataExt::ino(&m))
    };
    let before = stamp(&f);
    std::fs::remove_file(&f).unwrap();
    std::fs::write(&f, "a longer binary").unwrap();
    assert_ne!(stamp(&f), before);
    // The running test binary is what `Stamp::now` looks at: stable while nobody rebuilds it.
    let s = state::Stamp::now().unwrap();
    assert!(!s.changed());
}

// ---- stage 8: live activity, streaming, markdown in the transcript ------------------------------

/// A thread view on `id` with a transcript stream that is not connected to anything.
fn open(a: &mut App, id: &str, state: State) -> u64 {
    a.upsert(thread(id, state));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.epoch += 1;
    a.sub = Some(Sub {
        thread: id.into(),
        epoch: a.epoch,
        stream: Stream {
            stop: Arc::default(),
            open: Arc::default(),
        },
    });
    a.epoch
}

fn rows_of(text: &str) -> Vec<&str> {
    text.lines().map(str::trim_end).collect()
}

fn working(status: &str, detail: Option<&str>, secs: u64) -> chat::Act {
    chat::Act {
        status: status.into(),
        detail: detail.map(String::from),
        start: Instant::now() - Duration::from_secs(secs),
    }
}

#[test]
fn the_work_indicator_sits_right_above_the_prompt() {
    let (mut a, _l) = app();
    let id = "aa11aa11-1";
    open(&mut a, id, State::Running);
    a.act
        .insert(id.into(), working("tool", Some("Bash: cargo test"), 48));
    for w in [40, 45, 100] {
        let text = render(&mut a, w, 20);
        let rows = rows_of(&text);
        let at = rows
            .iter()
            .position(|r| r.starts_with(" ⠋ Bash: cargo test · 48s"));
        let at = at.unwrap_or_else(|| panic!("{w}: no indicator\n{text}"));
        assert!(
            rows[at + 1].contains('┌'),
            "{w}: the prompt box is not next\n{text}"
        );
    }
    // The spinner turns with the tick; the label follows what ripd says.
    a.tick = 1;
    assert!(render(&mut a, 45, 20).contains(" ⠙ Bash: cargo test · 48s"));
    a.tick = 12;
    a.act.insert(id.into(), working("thinking", None, 125));
    assert!(render(&mut a, 45, 20).contains(" ⠹ thinking · 2m05s"));
    a.act.insert(id.into(), working("writing", None, 3));
    assert!(render(&mut a, 45, 20).contains("writing · 3s"));
    // A long command gives way to the time, which stays.
    a.act.insert(
        id.into(),
        working("tool", Some(&format!("Bash: {}", "x".repeat(80))), 7),
    );
    let text = render(&mut a, 40, 20);
    assert!(text.contains("xxx… · 7s"), "{text}");
    // Waiting for an approval does not spin; an idle thread shows nothing.
    a.upsert(thread(id, State::AwaitingApproval));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains(" ◆ waiting for approval") && !text.contains('⠹'),
        "{text}"
    );
    a.upsert(thread(id, State::Idle));
    let text = render(&mut a, 45, 20);
    assert!(
        !text.contains("thinking") && !text.contains("approval") && !text.contains("⠹"),
        "{text}"
    );
}

#[test]
fn activity_notifications_set_and_clear_the_status() {
    let (mut a, _l) = app();
    let id = "bb22bb22-1";
    open(&mut a, id, State::Running);
    let activity = |status: &str, detail: Option<&str>| {
        Msg::Activity(
            id.into(),
            Some(Box::new(Activity {
                status: status.into(),
                detail: detail.map(String::from),
                since: 1_000,
                now: 49_000,
            })),
        )
    };
    a.net(activity("tool", Some("Read: src/main.rs")));
    let text = render(&mut a, 45, 20);
    assert!(text.contains("Read: src/main.rs · 48s"), "{text}");
    // ripd's clock is not ours: only the difference counts.
    a.net(activity("approval", None));
    a.upsert(thread(id, State::Running));
    assert!(render(&mut a, 45, 20).contains("waiting for approval · 48s"));
    a.net(Msg::Activity(id.into(), None));
    assert!(a.act.is_empty());
    assert!(
        render(&mut a, 45, 20).contains("thinking"),
        "still running, nothing said yet"
    );
    // A finished turn drops a stale activity, and a reconnect forgets all of them.
    a.net(activity("writing", None));
    a.net(Msg::Thread(Box::new(thread(id, State::Idle))));
    assert!(a.act.is_empty());
    a.net(activity("writing", None));
    a.net(Msg::Snapshot(vec![thread(id, State::Running)]));
    assert!(a.act.is_empty());
}

#[test]
fn enter_shows_the_message_and_the_spinner_before_the_call_is_made() {
    let (mut a, _l) = app();
    let id = "cc33cc33-1";
    open(&mut a, id, State::Idle);
    a.input = "hello there".into();
    a.key(key(KeyCode::Enter));
    // Nothing was sent yet: the frame comes first.
    assert!(a.job.is_some() && a.input.is_empty());
    for w in [40, 45, 100] {
        let text = render(&mut a, w, 20);
        assert!(text.contains("▌ hello there"), "{w}\n{text}");
        assert!(text.contains(" ⠋ thinking · 0s"), "{w}\n{text}");
    }
    assert!(a.spinning(), "the clock runs from the first frame");
    // ripd stores the message: its copy replaces ours, once.
    let epoch = a.epoch;
    a.net(Msg::Event(
        epoch,
        ev(id, 1, EventKind::UserMsg, json!({"text": "hello there"})),
    ));
    let text = render(&mut a, 45, 20);
    assert_eq!(text.matches("▌ hello there").count(), 1, "{text}");
    // A send that fails gives the text back and no spinner is left.
    a.sent.insert(
        id.into(),
        chat::Sent {
            text: "again".into(),
            chips: vec![],
            at: Instant::now(),
        },
    );
    a.upsert(thread(id, State::Idle));
    a.status = "thread is busy".into();
    let job = Job {
        thread: id.into(),
        text: "again".into(),
        files: vec![],
        raw: "again".into(),
        chips: vec![],
        mode: "auto",
    };
    a.job_done(job, false);
    assert_eq!(a.input, "again");
    let text = render(&mut a, 45, 20);
    assert!(
        !text.contains('⠋') && text.contains("thread is busy"),
        "{text}"
    );
    assert!(!text.contains("▌ again"), "{text}");
}

#[test]
fn streamed_text_is_drawn_live_and_replaced_by_the_stored_message() {
    let (mut a, _l) = app();
    let id = "dd44dd44-1";
    let epoch = open(&mut a, id, State::Running);
    a.net(Msg::Event(
        epoch,
        ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
    ));
    let delta = |text: &str| Msg::Delta(epoch, id.into(), "text".into(), text.into());
    a.net(delta("# Plan\n\nFirst **bo"));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Plan") && text.contains("First **bo"),
        "{text}"
    );
    a.net(delta("ld** step\n\n```rust\nlet x"));
    let text = render(&mut a, 45, 20);
    // The block that is not closed yet is drawn as a code block already.
    assert!(
        text.contains("First bold step") && text.contains(" rust") && text.contains(" let x"),
        "{text}"
    );
    assert!(!text.contains("```"), "{text}");
    // Its stored version takes its place: the same text once, not twice.
    let whole = "# Plan\n\nFirst **bold** step\n\n```rust\nlet x = 1;\n```";
    a.net(Msg::Event(
        epoch,
        ev(id, 2, EventKind::AgentText, json!({"text": whole})),
    ));
    assert!(a.live.is_empty());
    let text = render(&mut a, 45, 20);
    assert_eq!(text.matches("Plan").count(), 1, "{text}");
    assert_eq!(text.matches("First bold step").count(), 1, "{text}");
    assert!(text.contains(" let x = 1;"), "{text}");
    // The next message streams below it, the first stays.
    a.net(delta("second"));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("First bold step") && text.contains("second"),
        "{text}"
    );
    // A delta of another stream (an old epoch) is ignored, and the end of the turn clears the rest.
    a.net(Msg::Delta(
        epoch - 1,
        id.into(),
        "text".into(),
        "stale".into(),
    ));
    assert!(!render(&mut a, 45, 20).contains("stale"));
    a.net(Msg::Event(
        epoch,
        ev(id, 3, EventKind::StateChanged, json!({"state": "idle"})),
    ));
    assert!(a.live.is_empty());
}

#[test]
fn thinking_is_one_dim_line_with_the_last_words() {
    let (mut a, _l) = app();
    let id = "ee55ee55-1";
    let epoch = open(&mut a, id, State::Running);
    let think = |t: &str| Msg::Delta(epoch, id.into(), "thinking".into(), t.into());
    a.net(think("the very first idea that should scroll away "));
    a.net(think(&"filler words ".repeat(40)));
    a.net(think("and the final conclusion"));
    let text = render(&mut a, 45, 20);
    let row = rows_of(&text)
        .into_iter()
        .find(|r| r.starts_with("thinking… "))
        .unwrap_or_else(|| panic!("no thinking line\n{text}"));
    assert!(
        row.ends_with("and the final conclusion") && row.chars().count() <= 45,
        "{row}"
    );
    assert!(!text.contains("very first idea"), "{text}");
    assert_eq!(text.matches("thinking…").count(), 1);
    // The text starts: the thinking line is gone.
    a.net(Msg::Delta(epoch, id.into(), "text".into(), "Answer".into()));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Answer") && !text.contains("thinking…"),
        "{text}"
    );
    // Only the tail of a long thought is kept.
    let mut l = chat::Live::default();
    l.push("thinking", &"é".repeat(1000));
    assert!(l.think.len() <= 302 && l.think.is_char_boundary(0));
}

#[test]
fn spinners_show_in_the_picker_and_on_home() {
    let (mut a, _l) = app();
    a.upsert(Thread {
        title: Some("long job".into()),
        ..thread("ff66ff66-1", State::Running)
    });
    a.upsert(Thread {
        title: Some("done job".into()),
        ..thread("ff66ff66-2", State::Idle)
    });
    assert!(a.spinning());
    assert!(render(&mut a, 45, 20).contains("⠋ 1 running"));
    a.tick = 3;
    assert!(render(&mut a, 45, 20).contains("⠸ 1 running"));
    a.overlay = Some(Overlay::Picker(Picker::default()));
    let text = render(&mut a, 45, 20);
    let rows = rows_of(&text);
    assert!(
        rows.iter()
            .any(|r| r.contains("⠸ claude") && r.contains("long job")),
        "{text}"
    );
    assert!(
        rows.iter()
            .any(|r| r.contains("● claude") && r.contains("done job")),
        "{text}"
    );
    // Nothing runs, nothing ticks: the screen is redrawn for events only.
    a.upsert(thread("ff66ff66-1", State::Idle));
    assert!(!a.spinning());
    a.overlay = Some(Overlay::Import(Import::default()));
    a.upsert(thread("ff66ff66-1", State::Running));
    assert!(!a.spinning(), "the import list has nothing to spin");
}

#[test]
fn the_transcript_is_formatted_markdown_at_45_and_100_columns() {
    let (mut a, _l) = app();
    let id = "1177aa11-1";
    a.tools_open = true;
    a.upsert(thread(id, State::Idle));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    let reply = "## Result\n\nIt **works**: see `main.rs`.\n\n- one\n  - nested\n\n> quote\n\n| Component | Responsibility |\n|---|---|\n| ripd daemon | owns threads and agents and everything else |\n\n```rust\nlet a_rather_long_binding_name = compute(1, 2, 3);\n```\n";
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "explain"})),
            ev(
                id,
                2,
                EventKind::ToolCall,
                json!({"name": "Bash", "input": {"command": "ls -la"}}),
            ),
            ev(
                id,
                3,
                EventKind::ToolResult,
                json!({"content": "total 8\nfile-a\nfile-b\nfile-c"}),
            ),
            ev(id, 4, EventKind::AgentText, json!({"text": reply})),
            ev(id, 5, EventKind::Error, json!({"message": "boom"})),
            ev(id, 6, EventKind::Info, json!({"message": "note"})),
        ],
    );
    let wide = render(&mut a, 100, 40);
    let rows = rows_of(&wide);
    for want in [
        "▌ explain",
        "⏺ Bash  ls -la",
        "  ↳ total 8 (+3 lines)",
        "Result",
        "It works: see main.rs.",
        "• one",
        "  ◦ nested",
        "│ quote",
        "Component   │ Responsibility",
        "ripd daemon │ owns threads and agents and everything else",
        " rust",
        " let a_rather_long_binding_name = compute(1, 2, 3);",
        "✕ boom",
        "note",
    ] {
        assert!(
            rows.iter().any(|r| r.contains(want)),
            "100: lacks {want:?}\n{wide}"
        );
    }
    assert!(
        !wide.contains("##") && !wide.contains("**") && !wide.contains("```"),
        "{wide}"
    );
    // The same on a phone: the table becomes records and the long code line wraps.
    let narrow = rows_of(&render(&mut a, 45, 40)).join("\n");
    for want in [
        "Result",
        "Component: ripd daemon",
        "Responsibility: owns threads",
        "↩",
        "✕ boom",
    ] {
        assert!(narrow.contains(want), "45: lacks {want:?}\n{narrow}");
    }
    // The cache holds what was drawn, and another width starts over.
    assert_eq!(a.chat[id].n, 6);
    assert_eq!(a.chat[id].w, 45);
}

#[test]
fn a_long_transcript_scrolls_from_the_cache() {
    let (mut a, _l) = app();
    let id = "2288bb22-1";
    a.upsert(thread(id, State::Idle));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.events.insert(id.into(), history(id, 300));
    let text = render(&mut a, 45, 24);
    assert!(text.contains("fn f299() {}"), "{text}");
    // PageUp walks back through the whole history, one screenful at a time.
    for _ in 0..40 {
        a.key(key(KeyCode::PageUp));
        render(&mut a, 45, 24);
    }
    assert!(a.scroll > 0);
    assert!(
        render(&mut a, 45, 24).contains("Answer 2"),
        "scrolled far back"
    );
    a.scroll = usize::MAX / 2;
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("question 0") && !text.contains("question 299"),
        "{text}"
    );
    assert_eq!(a.chat[id].n, 900);
}

/// `n` question/answer pairs of 3 events each (the answer is a few lines of markdown).
fn history(id: &str, n: u64) -> Vec<Event> {
    let mut evs = vec![];
    for n in 0..n {
        let body =
            format!("## Answer {n}\n\n- point **a**\n- point `b`\n\n```rust\nfn f{n}() {{}}\n```");
        for (i, (kind, payload)) in [
            (EventKind::UserMsg, json!({"text": format!("question {n}")})),
            (EventKind::AgentText, json!({"text": body})),
            (EventKind::StateChanged, json!({"state": "idle"})),
        ]
        .into_iter()
        .enumerate()
        {
            evs.push(ev(id, 3 * n + i as u64 + 1, kind, payload));
        }
    }
    evs
}

/// Answers every call on the app's connection with `result`; the receiver sees (method, params).
fn answering(l: UnixListener, result: Value) -> mpsc::Receiver<(String, Value)> {
    use std::io::{BufRead, Write};
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let _ = tx.send((m["method"].as_str().unwrap().into(), m["params"].clone()));
            let _ = writeln!(
                w,
                "{}",
                json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
            );
        }
    });
    rx
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn wheel(kind: MouseEventKind) -> MouseEvent {
    MouseEvent {
        kind,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    }
}

fn queued(texts: &[&str], paused: bool) -> QueueState {
    QueueState {
        items: texts
            .iter()
            .zip(1..)
            .map(|(t, id)| rip_proto::Queued {
                id,
                text: (*t).into(),
                attachments: vec![],
            })
            .collect(),
        paused,
    }
}

#[test]
fn arrows_wheel_and_halves_scroll_and_a_row_says_where_you_are() {
    let (mut a, _l) = app();
    let id = "5599ee55-1";
    a.upsert(thread(id, State::Idle));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.events.insert(id.into(), history(id, 100));
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("fn f99() {}") && !text.contains(" ↓ "),
        "{text}"
    );
    // Three lines per press with an empty prompt, both ways; the wheel does the same.
    a.key(key(KeyCode::Up));
    a.key(key(KeyCode::Up));
    assert_eq!(a.scroll, 6);
    a.key(key(KeyCode::Down));
    assert_eq!(a.scroll, 3);
    a.mouse_event(wheel(MouseEventKind::ScrollUp));
    assert_eq!(a.scroll, 6);
    a.mouse_event(wheel(MouseEventKind::ScrollDown));
    a.mouse_event(wheel(MouseEventKind::ScrollDown));
    a.mouse_event(wheel(MouseEventKind::ScrollDown));
    assert_eq!(a.scroll, 0, "the wheel stops at the bottom");
    // ctrl+u / ctrl+d move half of the visible lines.
    render(&mut a, 45, 24);
    let half = a.view_h / 2;
    assert!(half > 3, "{half}");
    a.key(ctrl('u'));
    assert_eq!(a.scroll, half);
    a.key(ctrl('d'));
    assert_eq!(a.scroll, 0);
    // Off the bottom a row of its own says so (and how to get back).
    a.key(key(KeyCode::Up));
    let text = render(&mut a, 45, 24);
    assert!(text.contains(" ↓ ctrl+e bottom"), "{text}");
    // With text in the prompt only alt+arrows scroll.
    a.input = "draft".into();
    a.key(key(KeyCode::Up));
    assert_eq!(a.scroll, 3);
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert_eq!(a.scroll, 6);
    assert_eq!(a.input, "draft");
    // End and ctrl+e both jump to the bottom.
    a.key(key(KeyCode::End));
    assert_eq!(a.scroll, 0);
    a.scroll = 9;
    a.key(ctrl('e'));
    assert_eq!(a.scroll, 0);
    assert!(!render(&mut a, 45, 24).contains(" ↓ "));
}

#[test]
fn what_you_read_stays_put_while_news_arrives_and_is_counted() {
    let (mut a, _l) = app();
    let id = "5599ee55-2";
    a.upsert(thread(id, State::Running));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.events.insert(id.into(), history(id, 100));
    render(&mut a, 45, 24);
    for _ in 0..4 {
        a.key(key(KeyCode::PageUp));
    }
    let before = render(&mut a, 45, 24);
    let off = a.scroll;
    a.events.get_mut(id).unwrap().push(ev(
        id,
        301,
        EventKind::AgentText,
        json!({"text": "one\n\ntwo\n\nthree"}),
    ));
    let after = render(&mut a, 45, 24);
    assert!(a.scroll > off, "the offset follows the news");
    assert_eq!(rows_of(&before)[1..10], rows_of(&after)[1..10], "{after}");
    let new = a.anchor.1 - a.bottom;
    assert!(new >= 5, "{new}");
    assert!(after.contains(&format!("↓ {new} new · ctrl+e")), "{after}");
    a.key(ctrl('e'));
    let end = render(&mut a, 45, 24);
    assert!(
        end.contains("three") && !end.contains("new · ctrl+e"),
        "{end}"
    );
}

#[test]
fn enter_queues_in_a_turn_ctrl_s_steers_and_an_idle_thread_just_sends() {
    let (mut a, _l) = app();
    let id = "6600ff66-1";
    open(&mut a, id, State::Running);
    a.input = "next step".into();
    a.key(key(KeyCode::Enter));
    let j = a.job.take().unwrap();
    assert_eq!((j.mode, j.text.as_str()), ("queue", "next step"));
    assert!(a.sent.is_empty(), "a queued message is not shown as sent");
    assert!(a.input.is_empty());
    a.input = "no, this instead".into();
    a.key(ctrl('s'));
    assert_eq!(a.job.take().unwrap().mode, "steer");
    let text = render(&mut a, 45, 20);
    assert!(text.contains("ctrl+s steer · esc esc stop"), "{text}");

    open(&mut a, "6600ff66-2", State::Idle);
    a.input = "hello".into();
    a.key(key(KeyCode::Enter));
    assert_eq!(a.job.take().unwrap().mode, "auto");
    assert!(a.sent.contains_key("6600ff66-2"));
}

#[test]
fn a_steering_message_is_marked_in_the_transcript() {
    let (mut a, _l) = app();
    let id = "6600ff66-3";
    let epoch = open(&mut a, id, State::Running);
    a.net(Msg::Event(
        epoch,
        ev(id, 1, EventKind::UserMsg, json!({"text": "go left"})),
    ));
    a.net(Msg::Event(
        epoch,
        ev(
            id,
            2,
            EventKind::UserMsg,
            json!({"text": "go right", "steer": true}),
        ),
    ));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("▌ go left") && text.contains("▌ ↪ go right"),
        "{text}"
    );
}

#[test]
fn the_queue_shows_above_the_prompt_and_a_held_one_says_how_to_go_on() {
    let (mut a, _l) = app();
    let id = "6600ff66-4";
    let epoch = open(&mut a, id, State::Running);
    a.net(Msg::Queue(
        epoch,
        id.into(),
        queued(&["first words\nof it", "second"], false),
    ));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("queued (2): first words of it · ctrl+x"),
        "{text}"
    );
    let rows = rows_of(&text);
    let at = rows.iter().position(|r| r.contains("queued (2)")).unwrap();
    assert!(rows[at + 1].contains('┌'), "right above the prompt: {text}");
    // A long first message is cut to the row, without the hint.
    a.net(Msg::Queue(
        epoch,
        id.into(),
        queued(
            &["a very long message that cannot possibly fit in the row"],
            false,
        ),
    ));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("queued (1): a very long message that can…"),
        "{text}"
    );
    a.net(Msg::Queue(epoch, id.into(), queued(&["x", "y"], true)));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("queue paused (2) — Enter to resume"),
        "{text}"
    );
    // A queue that emptied leaves no row.
    a.net(Msg::Queue(epoch, id.into(), queued(&[], false)));
    let text = render(&mut a, 45, 20);
    assert!(
        !text.contains("queued (") && !text.contains("paused"),
        "{text}"
    );
}

#[test]
fn ctrl_x_unqueues_ctrl_c_and_esc_esc_stop_and_enter_resumes_a_held_queue() {
    let (mut a, l) = app();
    let calls = answering(l, json!({"items": [], "paused": false}));
    let id = "6600ff66-5";
    let epoch = open(&mut a, id, State::Running);
    let q = |paused| Msg::Queue(epoch, id.into(), queued(&["one", "two"], paused));
    a.net(q(false));
    a.key(ctrl('x'));
    assert_eq!(
        calls.try_recv().unwrap(),
        ("queue.remove".into(), json!({"thread": id, "all": false}))
    );
    assert!(a.queue[id].items.is_empty());
    // Not on a prompt with text: that is chip removal / nothing.
    a.input = "typing".into();
    a.key(ctrl('x'));
    assert!(calls.try_recv().is_err());
    a.input.clear();

    // Esc has to be pressed twice, in a row, to stop a working agent.
    a.key(key(KeyCode::Esc));
    assert!(a.armed && calls.try_recv().is_err());
    assert!(render(&mut a, 45, 20).contains("esc again to stop"));
    a.key(key(KeyCode::Char('x')));
    assert!(!a.armed, "any other key disarms");
    a.key(key(KeyCode::Esc));
    a.key(key(KeyCode::Esc));
    assert_eq!(
        calls.try_recv().unwrap(),
        ("thread.interrupt".into(), json!({"thread": id}))
    );
    assert_eq!(a.screen, Screen::Thread);
    // ctrl+c stops too, and does not leave; ctrl+q does.
    a.input.clear();
    a.key(ctrl('c'));
    assert_eq!(calls.try_recv().unwrap().0, "thread.interrupt");
    assert!(!a.quit);

    // Held after the interrupt: Enter on the empty prompt lets it go on.
    a.upsert(thread(id, State::Idle));
    a.net(q(true));
    a.key(key(KeyCode::Enter));
    assert_eq!(
        calls.try_recv().unwrap(),
        ("queue.resume".into(), json!({"thread": id}))
    );
    a.key(ctrl('q'));
    assert!(a.quit);
}

#[test]
fn ctrl_c_leaves_an_idle_thread_and_esc_goes_home() {
    let (mut a, _l) = app();
    open(&mut a, "6600ff66-6", State::Idle);
    a.key(key(KeyCode::Esc));
    assert_eq!(a.screen, Screen::Home);
    open(&mut a, "6600ff66-6", State::Idle);
    a.key(ctrl('c'));
    assert!(a.quit);
}

#[test]
fn ctrl_g_switches_the_mouse_and_keeps_the_choice_in_the_config() {
    let (mut a, _l) = app();
    a.home = files(&[]);
    open(&mut a, "7711aa77-1", State::Idle);
    assert!(a.mouse && state::read_mouse(&a.home));
    assert!(render(&mut a, 45, 20).contains("ctrl+g mouse:on"));
    a.key(ctrl('g'));
    assert!(!a.mouse && a.mouse_sync);
    assert!(!state::read_mouse(&a.home));
    assert!(render(&mut a, 45, 20).contains("ctrl+g mouse:off"));
    assert!(
        std::fs::read_to_string(a.home.join("config"))
            .unwrap()
            .contains("mouse=off")
    );
    a.key(ctrl('g'));
    assert!(a.mouse && state::read_mouse(&a.home));
}

#[test]
fn the_wheel_moves_the_selection_of_an_overlay() {
    let (mut a, _l) = app();
    for n in 0..8 {
        a.upsert(thread(&format!("88bb{n}bb8-1"), State::Idle));
    }
    a.open_picker();
    a.mouse_event(wheel(MouseEventKind::ScrollDown));
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("picker closed")
    };
    assert_eq!(p.sel, STEP);
    a.mouse_event(wheel(MouseEventKind::ScrollUp));
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("picker closed")
    };
    assert_eq!(p.sel, 0);
    assert_eq!(a.scroll, 0, "the transcript behind it does not move");
}

fn evt(id: &str, seq: u64, ts: i64, kind: EventKind, payload: Value) -> Event {
    Event {
        ts,
        ..ev(id, seq, kind, payload)
    }
}

fn call(id: &str, seq: u64, name: &str, cmd: &str) -> Event {
    ev(
        id,
        seq,
        EventKind::ToolCall,
        json!({"id": format!("t{seq}"), "name": name, "input": {"command": cmd}}),
    )
}

fn result(id: &str, seq: u64, of: u64, text: &str, bad: bool) -> Event {
    ev(
        id,
        seq,
        EventKind::ToolResult,
        json!({"id": format!("t{of}"), "content": text, "is_error": bad}),
    )
}

/// Six tool calls between two messages, one of them failed.
fn tool_run(id: &str) -> Vec<Event> {
    let mut v = vec![ev(id, 1, EventKind::UserMsg, json!({"text": "fix it"}))];
    for (i, (name, bad)) in [
        ("Bash", false),
        ("Bash", true),
        ("Edit", false),
        ("Bash", false),
        ("Edit", false),
        ("Write", false),
    ]
    .iter()
    .enumerate()
    {
        let seq = 2 + 2 * i as u64;
        v.push(call(id, seq, name, "cmd"));
        v.push(result(
            id,
            seq + 1,
            seq,
            if *bad { "boom" } else { "ok" },
            *bad,
        ));
    }
    v.push(ev(
        id,
        14,
        EventKind::AgentText,
        json!({"text": "all done"}),
    ));
    v
}

#[test]
fn tool_calls_between_messages_are_one_line_and_ctrl_t_opens_them() {
    let (mut a, _l) = app();
    let id = "7001aa11-1";
    open(&mut a, id, State::Idle);
    a.events.insert(id.into(), tool_run(id));
    let text = render(&mut a, 80, 24);
    let rows = rows_of(&text);
    let sum = "⏺ 6 tools · 1 failed · Bash ×3 · Edit ×2 · Write   ctrl+t";
    assert_eq!(rows.iter().filter(|r| r.trim() == sum).count(), 1, "{text}");
    assert!(!text.contains("⏺ Bash"), "{text}");
    assert!(
        text.contains("all done") && text.contains("▌ fix it"),
        "{text}"
    );
    // At 45 columns the failure still shows; the names are cut.
    let narrow = render(&mut a, 45, 24);
    assert!(
        narrow.contains("⏺ 6 tools · 1 failed · Bash ×3"),
        "{narrow}"
    );
    assert!(narrow.contains("ctrl+t tools"), "footer: {narrow}");
    // ctrl+t opens every group (and keeps the choice), ctrl+t again folds them.
    a.key(ctrl('t'));
    assert!(a.tools_open && state::read_tools(&a.home));
    let open_text = render(&mut a, 80, 30);
    assert_eq!(open_text.matches("⏺ Bash  cmd").count(), 3, "{open_text}");
    assert!(open_text.contains("  ✕ boom"), "{open_text}");
    assert!(!open_text.contains("6 tools"), "{open_text}");
    a.key(ctrl('t'));
    assert!(!a.tools_open && !state::read_tools(&a.home));
    assert!(render(&mut a, 80, 24).contains(sum));
}

#[test]
fn ctrl_t_still_imports_on_home_and_an_approval_is_never_folded() {
    let (mut a, l) = app();
    let calls = answering(l, json!([]));
    a.key(ctrl('t'));
    assert_eq!(calls.try_recv().unwrap().0, "t3.list");
    assert!(a.status.contains("no T3 Code threads"), "{}", a.status);
    let id = "7002aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    let mut evs = tool_run(id);
    evs.pop();
    evs.push(ev(
        id,
        14,
        EventKind::StateChanged,
        json!({"state": "awaiting_approval"}),
    ));
    evs.push(ev(
        id,
        15,
        EventKind::ApprovalRequest,
        json!({"request_id": "r", "tool_call": {"title": "Bash", "rawInput": {"command": "rm x"}},
               "options": [{"name": "Allow"}, {"name": "Deny"}]}),
    ));
    a.events.insert(id.into(), evs);
    let text = render(&mut a, 45, 24);
    assert!(text.contains("⏺ 6 tools"), "{text}");
    assert!(text.contains("APPROVAL NEEDED: Bash rm x"), "{text}");
}

#[test]
fn the_group_being_written_shows_the_tool_in_use() {
    let (mut a, _l) = app();
    let id = "7003aa11-1";
    open(&mut a, id, State::Running);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            call(id, 2, "Read", "a"),
            result(id, 3, 2, "x", false),
            call(id, 4, "Bash", "cargo test"),
            call(id, 5, "Edit", "b"),
            call(id, 6, "Bash", "cargo test"),
        ],
    );
    a.act
        .insert(id.into(), working("tool", Some("Bash: cargo test"), 5));
    let text = render(&mut a, 60, 20);
    assert!(text.contains("⏺ 4 tools · now: Bash cargo test"), "{text}");
    // The turn is over: names again.
    a.act.remove(id);
    a.upsert(thread(id, State::Idle));
    assert!(render(&mut a, 60, 20).contains("⏺ 4 tools · Bash ×2 · Read · Edit"));
}

#[test]
fn the_caption_names_the_model() {
    let (mut a, _l) = app();
    assert!(render(&mut a, 45, 24).contains("claude · default · default"));
    a.default_model = Some("claude-opus-4-7".into());
    assert!(render(&mut a, 45, 24).contains("claude · opus-4.7 · default"));
    let id = "7004aa11-1";
    let mut t = thread(id, State::Idle);
    t.provider = Provider::Claude {
        permission_mode: Some("auto".into()),
    };
    t.model = Some("claude-haiku-5-5".into());
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    assert!(render(&mut a, 45, 24).contains("claude · haiku-5.5 · auto"));
    let mut g = thread("7005aa11-1", State::Idle);
    g.provider = crate::conn::grok();
    g.model = Some("grok-4.7".into());
    a.upsert(g);
    a.current = Some("7005aa11-1".into());
    assert!(render(&mut a, 45, 24).contains("grok · 4.7 · acp"));
}

fn subagent_run(id: &str, done: bool) -> Vec<Event> {
    let t0 = 1_000_000;
    let mut v = vec![
        ev(id, 1, EventKind::UserMsg, json!({"text": "count"})),
        evt(
            id,
            2,
            t0,
            EventKind::ToolCall,
            json!({"id": "ag1", "name": "Agent", "subagent": true, "input": {"description": "Count files in the project"}}),
        ),
        evt(
            id,
            3,
            t0,
            EventKind::Task,
            json!({"id": "ag1", "status": "running", "description": "Count files in the project", "background": true}),
        ),
        evt(
            id,
            4,
            t0 + 1000,
            EventKind::ToolCall,
            json!({"id": "c1", "parent": "ag1", "name": "Bash", "input": {"command": "ls"}}),
        ),
        evt(
            id,
            5,
            t0 + 2000,
            EventKind::ToolResult,
            json!({"id": "c1", "parent": "ag1", "content": "denied", "is_error": true}),
        ),
        evt(
            id,
            6,
            t0 + 3000,
            EventKind::ToolCall,
            json!({"id": "c2", "parent": "ag1", "name": "Read", "input": {"file_path": "a.txt"}}),
        ),
        // A background agent's tool result says it was launched; that is not its end.
        evt(
            id,
            7,
            t0 + 3500,
            EventKind::ToolResult,
            json!({"id": "ag1", "content": "launched", "is_error": false}),
        ),
        evt(
            id,
            8,
            t0 + 4000,
            EventKind::ToolCall,
            json!({"id": "t9", "name": "Bash", "input": {"command": "date"}}),
        ),
    ];
    if done {
        v.push(evt(
            id,
            9,
            t0 + 9000,
            EventKind::Task,
            json!({"id": "ag1", "status": "completed", "duration_ms": 8600}),
        ));
    }
    v
}

#[test]
fn a_subagent_is_one_line_with_its_tools_and_time_and_a_counter_above_the_prompt() {
    let (mut a, _l) = app();
    let id = "7006aa11-1";
    open(&mut a, id, State::Idle);
    a.now_ms = Some(1_032_000);
    a.events.insert(id.into(), subagent_run(id, false));
    let text = render(&mut a, 45, 24);
    let rows = rows_of(&text);
    assert!(
        rows.iter()
            .any(|r| r.starts_with("⧉ Count files") && r.ends_with("running · 2 tools · 32s")),
        "{text}"
    );
    assert!(
        text.contains("⏺ 1 tool"),
        "its own tools are not the subagent's: {text}"
    );
    assert!(
        !text.contains("⏺ Bash  ls") && !text.contains("Read"),
        "{text}"
    );
    let at = rows
        .iter()
        .position(|r| *r == " ⧉ 1 agent running")
        .expect(&text);
    assert!(
        rows[at + 1].contains("┌"),
        "the counter sits right above the prompt: {text}"
    );
    // Done: the counter goes, the time is the agent's own.
    a.events.insert(id.into(), subagent_run(id, true));
    let text = render(&mut a, 45, 24);
    assert!(
        text.lines()
            .any(|r| r.starts_with("⧉ ") && r.ends_with("done · 2 tools · 8s")),
        "{text}"
    );
    assert!(!text.contains("agent running"), "{text}");
    // ctrl+t shows what it did.
    a.key(ctrl('t'));
    let text = render(&mut a, 45, 30);
    assert!(
        text.contains("  ⏺ Bash  ls")
            && text.contains("  ✕ denied")
            && text.contains("  ⏺ Read  a.txt"),
        "{text}"
    );
    // A subagent that failed, or never reported an end, says so.
    let mut evs = subagent_run(id, false);
    evs.push(evt(
        id,
        9,
        1_005_000,
        EventKind::Task,
        json!({"id": "ag1", "status": "failed", "duration_ms": 4000}),
    ));
    a.events.insert(id.into(), evs);
    a.key(ctrl('t'));
    assert!(render(&mut a, 60, 24).contains("failed · 2 tools · 4s"));
}

#[test]
fn a_subagent_that_acp_announces_has_a_block_without_an_agent_call() {
    let (mut a, _l) = app();
    let id = "7007aa11-1";
    open(&mut a, id, State::Running);
    a.now_ms = Some(20_000);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            evt(id, 2, 5000, EventKind::Task, json!({"id": "s1", "status": "running", "description": "Print the date"})),
            evt(id, 3, 6000, EventKind::ToolCall, json!({"id": "c", "parent": "s1", "name": "run_terminal_command", "input": {"command": "date"}})),
            evt(id, 4, 7000, EventKind::Task, json!({"id": "s1", "status": "completed", "duration_ms": 2100, "tools": 1})),
            evt(id, 5, 8000, EventKind::Task, json!({"id": "s2", "status": "running", "description": "Count files"})),
        ],
    );
    let text = render(&mut a, 60, 24);
    assert!(
        text.contains("⧉ Print the date · done · 1 tool · 2s"),
        "{text}"
    );
    assert!(
        text.contains("⧉ Count files · running · 0 tools · 12s"),
        "{text}"
    );
    assert!(text.contains("⧉ 1 agent running"), "{text}");
}

#[test]
fn the_terminal_gets_the_thread_title_and_agent_icon() {
    let (mut a, _l) = app();
    assert_eq!(
        a.osc(),
        "\x1b]2;ripperdoc\x07\x1b]7501;state=idle:app=\x1b\\"
    );
    let id = "7008aa11-1";
    let mut t = thread(id, State::Running);
    t.title = Some("fix the\nflaky test".into());
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    assert_eq!(
        a.osc(),
        "\x1b]2;fix the flaky test\x07\x1b]7501;state=working:app=claude-code\x1b\\"
    );
    let mut g = thread("7009aa11-1", State::Idle);
    g.provider = crate::conn::grok();
    g.title = Some("grok job".into());
    a.upsert(g);
    a.current = Some("7009aa11-1".into());
    assert!(a.osc().ends_with("state=idle:app=grok\x1b\\"));
}
