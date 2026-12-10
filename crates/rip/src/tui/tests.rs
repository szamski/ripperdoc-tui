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
    // A verification run may set RIPPERDOC_NO_NOTIFY; these tests are about the statuses.
    a.quiet = false;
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
            model: None,
            effort: None,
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
            "Ctrl+n",
            "Resume",
            "Ctrl+r",
            // 40 columns have no room for the whole label next to `Ctrl+Shift+i`.
            if w < 44 {
                "Import from T3"
            } else {
                "Import from T3 Code (1)"
            },
            "Ctrl+Shift+i",
            "Quit",
            "Ask anything",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
        // The branch is in the header (a phone's has the chips instead).
        assert!(w < 50 || text.contains("main "), "{w}x{h}\n{text}");
        // The caption sits in the box when the placeholder leaves it room (not at 40 columns).
        assert!(
            w < 45 || text.contains("default · default"),
            "{w}x{h}\n{text}"
        );
        // Whatever the width, no row may be wider than the screen (the buffer is exact), and the
        // input box has to be there.
        assert!(text.contains('╭') && text.contains('╯'), "{w}x{h}\n{text}");
    }
    // The logo is the largest rendition the card has room for (no picture without graphics); the
    // narrowest screens get the one-row mark.
    let first =
        |a: &App, w: u16, h: u16| match a.home_geo(ratatui::layout::Rect::new(0, 2, w, h - 2)).mark
        {
            super::ui::Mark::Art(art) => art.text()[0].trim().to_string(),
            _ => panic!("{w}x{h}: no text logo"),
        };
    let (wide, mid, small) = (first(&a, 160, 40), first(&a, 80, 24), first(&a, 60, 30));
    assert!(render(&mut a, 160, 40).contains(&wide));
    assert!(render(&mut a, 80, 24).contains(&mid));
    assert!(render(&mut a, 60, 30).contains(&small));
    assert!(wide != mid && mid != small);
    // The phone's 44-column logo has no frame around it.
    let phone = first(&a, 45, 30);
    assert!(render(&mut a, 45, 30).contains(&phone));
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
            "reply text",
            "⏺ Bash  ls -la",
            "↳ total 0",
            "Bash wants to run  rm x",
            "1 Yes",
            "4 Tell it what to do",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
        assert!(text.contains('╭'), "{w}x{h}: no input box\n{text}");
        // The message is a block of three rows: it is there where the card leaves the room.
        if h >= 40 {
            assert!(text.contains("▍ hello there"), "{w}x{h}\n{text}");
        }
    }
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
            "4 sessions",
            "Imported conversation",
            "orchestrate prog",
            "worker u1",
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
    a.overlay = Some(Overlay::Orch(orch::Orch::Form(orch::Form {
        slug: "ship-it".into(),
        prompt: "do the thing".into(),
        field: 2,
        ..orch::Form::new(true)
    })));
    for (w, h) in SIZES {
        let text = render(&mut a, w, h);
        for want in [
            "Orchestrate",
            "Name",
            "ship-it",
            "‹ claude ›",
            "do the thing",
            "Enter:start",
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
    assert_eq!(a.picked_in(&p).len(), 1);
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
fn the_logo_is_still_while_typing_and_the_tagline_is_the_constant() {
    let (mut a, _l) = app();
    a.anim = true;
    a.t = 0.05; // inside the boot
    let boot = render(&mut a, 120, 40);
    assert!(boot.contains("> jacking in_"), "{boot}");
    a.input = "x".into();
    let typing = render(&mut a, 120, 40);
    assert!(
        typing.contains(logo::TAGLINE) && !typing.contains("jacking"),
        "{typing}"
    );
    a.input.clear();
    a.t = 30.0;
    assert!(render(&mut a, 120, 40).contains(logo::TAGLINE));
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
    // Not while typing: the prompt is the user's, the logo holds still.
    a.input = "hel".into();
    assert!(!a.moving());
    a.input.clear();
    a.anim = false;
    assert!(!a.moving());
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
    // The middle goes, the root and the last folders stay whole; the same form at every width.
    assert_eq!(
        short_path("/usr/local/src/ripperdoc-tui", 24),
        "/…/src/ripperdoc-tui"
    );
    assert_eq!(
        short_path("/usr/local/src/ripperdoc-tui", 18),
        "/…/ripperdoc-tui"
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
    assert!(text.contains("Approval needed 1/2"), "{text}");
    assert_eq!(a.chosen().unwrap().seq, 2);
    a.key(key(KeyCode::Char(']')));
    assert_eq!(a.chosen().unwrap().seq, 3);
    assert!(render(&mut a, 40, 20).contains("Approval needed 2/2"));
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
            .filter(|l| l.contains('╭') || l.contains('╰'))
            .count()
    };
    // The prompt's box is the only one (the logo is not framed).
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
    assert!(text.contains("Ctrl+x:remove"), "{text}");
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
    for _ in 0..5 {
        a.key(tab);
        seen.push(a.mode.clone());
    }
    assert_eq!(
        seen,
        [
            "default",
            "acceptEdits",
            "auto",
            "plan",
            "full-access",
            "default"
        ]
    );
    a.key(tab);
    for size in [(45, 24), (80, 24)] {
        let text = render(&mut a, size.0, size.1);
        assert!(text.contains("acceptEdits"), "{text}");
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
            model: None,
            effort: None,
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
            "what is this?",
            "red.png",
            "[file: x.bin]",
            "default · plan",
        ] {
            assert!(text.contains(want), "{w}x{h} lacks {want:?}\n{text}");
        }
        // The picture under the block names it; no `[img: …]` chip on top of that.
        assert!(!text.contains("[img: red.png]"), "{w}x{h}\n{text}");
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

/// What Rex runs after a restart is `rip tui --thread <id>`: it lands in that thread.
#[test]
fn the_thread_flag_reopens_that_thread() {
    use clap::Parser;
    let args = crate::Args::try_parse_from(["rip", "tui", "--thread", "t-12"]).unwrap();
    let Some(crate::Cli::Tui {
        thread: Some(prefix),
    }) = args.cmd
    else {
        panic!("--thread is not parsed");
    };
    let (mut a, l) = app();
    let list = json!([thread("t-1234", State::Idle), thread("u-9", State::Idle)]);
    let calls = answering(l, list);
    a.open_flag(&prefix);
    assert_eq!(calls.recv().unwrap().0, "thread.list");
    assert_eq!(a.screen, Screen::Thread);
    assert_eq!(a.current.as_deref(), Some("t-1234"));

    // A thread that is gone leaves the home screen, with the reason.
    let (mut a, l) = app();
    let _calls = answering(l, json!([thread("u-9", State::Idle)]));
    a.open_flag("t-12");
    assert_eq!((a.screen, a.current.as_deref()), (Screen::Home, None));
    assert!(a.status.contains("no thread matches"), "{}", a.status);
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
        let at = rows.iter().position(|r| {
            r.trim_start().starts_with("⠋ Running cargo test · 48s") && r.ends_with("[esc] stop")
        });
        let at = at.unwrap_or_else(|| panic!("{w}: no indicator\n{text}"));
        assert!(
            rows[at + 1].contains('╭'),
            "{w}: the prompt box is not next\n{text}"
        );
    }
    // The spinner turns with the tick; the label follows what ripd says.
    a.tick = 1;
    assert!(render(&mut a, 45, 20).contains(" ⠙ Running cargo test · 48s"));
    a.tick = 12;
    a.act.insert(id.into(), working("thinking", None, 125));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("⠼ Thinking · 2m05s") && text.contains("[esc] stop"),
        "{text}"
    );
    a.act.insert(id.into(), working("writing", None, 3));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Responding · 3s") && text.contains("[esc] stop"),
        "{text}"
    );
    // A long command gives way to the time, which stays.
    a.act.insert(
        id.into(),
        working("tool", Some(&format!("Bash: {}", "x".repeat(80))), 7),
    );
    let text = render(&mut a, 40, 20);
    assert!(
        text.contains("xxx… · 7s") && text.contains("[esc] stop"),
        "{text}"
    );
    // Waiting for an approval does not spin; an idle thread shows nothing.
    a.upsert(thread(id, State::AwaitingApproval));
    let text = render(&mut a, 45, 20);
    assert!(!text.contains("Thinking") && !text.contains('⠹'), "{text}");
    a.upsert(thread(id, State::Idle));
    let text = render(&mut a, 45, 20);
    assert!(
        !text.contains("Thinking") && !text.contains("pproval") && !text.contains("⠹"),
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
    assert!(
        text.contains("Reading src/main.rs · 48s") && text.contains("[esc] stop"),
        "{text}"
    );
    // ripd's clock is not ours: only the difference counts.
    a.net(activity("approval", None));
    a.upsert(thread(id, State::Running));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Waiting for approval · 48s") && text.contains("[esc] stop"),
        "{text}"
    );
    a.net(Msg::Activity(id.into(), None));
    assert!(a.act.is_empty());
    assert!(
        render(&mut a, 45, 20).contains("Thinking"),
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

fn limit(window: &str, pct: f64, ends_in: i64, status: &str, overage: bool) -> rip_proto::Limit {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    rip_proto::Limit {
        provider: "claude".into(),
        window: window.into(),
        used_pct: pct,
        resets_at: now + ends_in,
        status: status.into(),
        overage,
    }
}

#[test]
fn usage_and_limits_fill_the_header_the_status_line_and_the_warning() {
    let (mut a, _l) = app();
    let id = "dd44dd44-1";
    open(&mut a, id, State::Running);
    // The context before the turn, then a turn that adds to it.
    let usage = |context: u64, eco: Option<rip_proto::Eco>| {
        Msg::Usage(
            id.into(),
            Box::new(rip_proto::Usage {
                provider: "claude".into(),
                cost_usd: 0.42,
                context_used: context,
                context_window: Some(256_000),
                eco,
                ..Default::default()
            }),
        )
    };
    let eco = rip_proto::Eco {
        wh_min: 2.0,
        wh_max: 4.0,
        ..Default::default()
    };
    a.net(usage(46_000, Some(eco)));
    a.net(Msg::Activity(
        id.into(),
        Some(Box::new(Activity {
            status: "tool".into(),
            detail: Some("Bash: cargo test".into()),
            since: 1_000,
            now: 5_000,
        })),
    ));
    a.net(usage(58_300, Some(eco)));
    a.net(Msg::Limits(vec![
        limit("five_hour", 75.0, 4350, "allowed", false),
        limit("seven_day", 18.0, 200_000, "allowed", false),
        // Over already: never shown.
        limit("seven_day_opus", 99.0, -10, "allowed", false),
    ]));
    let wide = render(&mut a, 120, 40);
    let head = wide.lines().next().unwrap();
    for want in ["ctx ▰▰▱▱▱▱▱▱▱▱ 23%", "5h 75%"] {
        assert!(head.contains(want), "{want}\n{wide}");
    }
    // The cost is not a header chip; the energy estimate is, at 100 columns and more.
    assert!(!head.contains('$') && head.contains("eco 3.0 Wh"), "{wide}");
    assert!(!wide.contains("opus") && !wide.contains("limit"), "{wide}");
    // Only the most pressing window: no reset time, no week.
    assert!(!head.contains('↻') && !head.contains("week"), "{wide}");
    // The tokens the turn has added to the context.
    assert!(wide.contains("↓ 12.3k tok"), "{wide}");
    // Without the estimate switch the energy goes; a model it has no figures for has none anyway.
    a.eco = false;
    assert!(!render(&mut a, 120, 40).contains("Wh"));
    a.eco = true;
    a.net(usage(58_300, None));
    assert!(!render(&mut a, 120, 40).contains("Wh"));
    // Narrower: less, and at 45 columns only the 5-hour percentage.
    let mid = render(&mut a, 80, 30);
    assert!(mid.lines().next().unwrap().contains("5h 75%"), "{mid}");
    let narrow = render(&mut a, 45, 30);
    let head = narrow.lines().next().unwrap();
    assert!(
        head.contains("5h 75%") && !head.contains("week") && !head.contains('$'),
        "{narrow}"
    );
    // From 80% the chip is warm; a window the provider refuses, or overage, warns in words.
    a.net(Msg::Limits(vec![limit(
        "five_hour",
        92.0,
        600,
        "allowed_warning",
        false,
    )]));
    assert!(render(&mut a, 120, 40).contains("near limit"));
    a.net(Msg::Limits(vec![limit(
        "five_hour",
        100.0,
        600,
        "rejected",
        true,
    )]));
    assert!(render(&mut a, 120, 40).contains("limit reached"));
    a.net(Msg::Limits(vec![limit(
        "five_hour",
        30.0,
        600,
        "allowed",
        true,
    )]));
    assert!(render(&mut a, 120, 40).contains("usage credit"));
    // Another provider's windows are not this thread's.
    let mut other = limit("five_hour", 99.0, 600, "rejected", false);
    other.provider = "grok".into();
    a.net(Msg::Limits(vec![other]));
    let text = render(&mut a, 120, 40);
    assert!(
        !text.contains("99%") && !text.contains("limit reached"),
        "{text}"
    );
    // The end of the turn forgets its baseline.
    a.net(Msg::Activity(id.into(), None));
    assert!(a.turn_base.is_empty());
}

#[test]
fn home_names_itself_at_the_right_of_the_header_and_has_no_tip_row() {
    let (mut a, _l) = app();
    let version = concat!("v", env!("CARGO_PKG_VERSION"));
    for (w, name) in [(120, true), (60, true), (59, false), (45, false)] {
        let text = render(&mut a, w, 30);
        let head = text.lines().next().unwrap();
        assert_eq!(head.trim_end().ends_with(version), name, "{w}\n{text}");
        assert!(
            !text.contains("RipperDoc"),
            "no name above the logo\n{text}"
        );
        assert!(!text.contains("Tip: "), "{w}\n{text}");
    }
}

#[test]
fn compacting_and_retrying_are_told_in_the_status_line() {
    let (mut a, _l) = app();
    let id = "ee55ee55-1";
    open(&mut a, id, State::Running);
    let say = |a: &mut App, status: &str, detail: Option<&str>| {
        a.net(Msg::Activity(
            id.into(),
            Some(Box::new(Activity {
                status: status.into(),
                detail: detail.map(String::from),
                since: 1_000,
                now: 3_000,
            })),
        ));
        render(a, 100, 20)
    };
    assert!(say(&mut a, "compacting", None).contains("Compacting"));
    let text = say(
        &mut a,
        "retrying",
        Some("attempt 2/10 · rate_limit · in 4s"),
    );
    assert!(
        text.contains("Retrying (attempt 2/10 · rate_limit · in 4s)"),
        "{text}"
    );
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
        assert!(
            rows_of(&text)
                .iter()
                .any(|r| r.contains('▍') && r.contains("hello there")),
            "{w}\n{text}"
        );
        assert!(
            text.contains("⠋ Waiting for response · 0s") && text.contains("[esc] stop"),
            "{w}\n{text}"
        );
    }
    assert!(a.spinning(), "the clock runs from the first frame");
    // ripd stores the message: its copy replaces ours, once.
    let epoch = a.epoch;
    a.net(Msg::Event(
        epoch,
        ev(id, 1, EventKind::UserMsg, json!({"text": "hello there"})),
    ));
    let text = render(&mut a, 45, 20);
    assert_eq!(text.matches("▍ hello there").count(), 1, "{text}");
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
    // Only the prompt has it again, the transcript does not.
    assert_eq!(text.matches("again").count(), 1, "{text}");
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
    let rows = rows_of(&text);
    // A thin bar in front of the last words, at most three rows of them.
    let row = rows
        .iter()
        .find(|r| r.starts_with(" ┃ ") && r.ends_with("and the final conclusion"))
        .unwrap_or_else(|| panic!("no thinking line\n{text}"));
    assert!(row.chars().count() <= 45, "{row}");
    assert!(rows.iter().filter(|r| r.starts_with(" ┃ ")).count() <= 3);
    assert!(!text.contains("very first idea"), "{text}");
    // The status line and the block say it once each.
    assert_eq!(text.matches("Thinking").count(), 2, "{text}");
    // The text starts: the bar is gone and the thought is one line with its time.
    a.net(Msg::Delta(epoch, id.into(), "text".into(), "Answer".into()));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Answer") && !rows_of(&text).iter().any(|r| r.starts_with(" ┃ ")),
        "{text}"
    );
    assert!(text.contains("› Thought for 0s"), "{text}");
    // Only the tail of a long thought is shown live; the story kept to open the band is bounded.
    let mut l = chat::Live::default();
    l.push("thinking", &"é".repeat(10_000));
    assert!(l.think.len() <= 302 && l.think.is_char_boundary(0));
    assert!(l.story.len() <= 12_002 && l.story.is_char_boundary(0));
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
    assert!(rows.iter().any(|r| r.contains("⠸ long job")), "{text}");
    assert!(rows.iter().any(|r| r.contains("● done job")), "{text}");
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
        "explain",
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
        "✕ boom",
    ] {
        assert!(narrow.contains(want), "45: lacks {want:?}\n{narrow}");
    }
    // The cache holds what was drawn, and another width starts over.
    assert_eq!(a.chat[id].n, 6);
    assert_eq!(
        a.chat[id].w, 43,
        "the width of the transcript, a column free on each side"
    );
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
    // Three lines per alt+arrow, both ways; the wheel does the same.
    let alt = |c| KeyEvent::new(c, KeyModifiers::ALT);
    a.key(alt(KeyCode::Up));
    a.key(alt(KeyCode::Up));
    assert_eq!(a.scroll, 6);
    a.key(alt(KeyCode::Down));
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
    a.key(alt(KeyCode::Up));
    let text = render(&mut a, 45, 24);
    assert!(text.contains(" ↓ bottom "), "{text}");
    // With text in the prompt the arrows move its cursor; only alt+up/down scroll.
    a.input = "draft".into();
    a.key(key(KeyCode::Up));
    assert_eq!((a.scroll, a.cursor()), (3, 0));
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert_eq!(a.scroll, 6);
    assert_eq!(a.input, "draft");
    // With text, End is the editor's; ctrl+End jumps to the bottom.
    a.key(key(KeyCode::End));
    assert_eq!((a.scroll, a.cursor()), (6, 5));
    a.key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
    assert_eq!(a.scroll, 0);
    // With an empty prompt Home / End are the top and the bottom, and so is ctrl+e.
    a.input.clear();
    a.key(key(KeyCode::Home));
    assert_eq!(a.scroll, TOP);
    render(&mut a, 45, 24);
    assert!(a.scroll > 0 && a.scroll < TOP, "clamped by the draw");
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
    assert!(
        after.contains(&format!(" ↓ bottom · {new} new  Ctrl+e ")),
        "{after}"
    );
    a.key(ctrl('e'));
    let end = render(&mut a, 45, 24);
    assert!(end.contains("three") && !end.contains(" new "), "{end}");
}

#[test]
fn enter_steers_in_a_turn_ctrl_s_queues_and_an_idle_thread_just_sends() {
    let (mut a, _l) = app();
    let id = "6600ff66-1";
    open(&mut a, id, State::Running);
    a.input = "no, this instead".into();
    a.key(key(KeyCode::Enter));
    let j = a.job.take().unwrap();
    assert_eq!((j.mode, j.text.as_str()), ("steer", "no, this instead"));
    assert!(a.input.is_empty());
    a.input = "next step".into();
    a.key(ctrl('s'));
    assert_eq!(a.job.take().unwrap().mode, "queue");
    assert!(a.sent.is_empty(), "a queued message is not shown as sent");
    // The design has no row of key hints under the prompt: nothing of the kind is drawn.
    let text = render(&mut a, 45, 20);
    assert!(!text.contains("Ctrl+s:queue"), "{text}");
    // Settings can swap them back: Enter queues, ctrl+s steers.
    a.set_field("follow_up", "queue");
    a.input = "later".into();
    a.key(key(KeyCode::Enter));
    assert_eq!(a.job.take().unwrap().mode, "queue");
    a.input = "now".into();
    a.key(ctrl('s'));
    assert_eq!(a.job.take().unwrap().mode, "steer");
    a.set_field("follow_up", "steer");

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
        text.contains("▍ go left") && text.contains("▍ ↪ go right"),
        "{text}"
    );
    // The steer is not taken yet (nothing of the agent follows it): the block says so.
    assert!(
        text.contains("steering · the agent takes it after th"),
        "{text}"
    );
    // Once the agent goes on, it is just a message.
    a.net(Msg::Event(
        epoch,
        ev(id, 3, EventKind::AgentText, json!({"text": "going right"})),
    ));
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("▍ ↪ go right") && !text.contains("steering ·"),
        "{text}"
    );
}

#[test]
fn the_queue_shows_in_the_transcript_and_a_held_one_says_how_to_go_on() {
    let (mut a, _l) = app();
    let id = "6600ff66-4";
    let epoch = open(&mut a, id, State::Running);
    a.net(Msg::Queue(
        epoch,
        id.into(),
        queued(&["first words\nof it", "second"], false),
    ));
    // Each waiting message is a block of its own, dim, saying it waits.
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("▍ first words") && text.contains("▍ of it") && text.contains("▍ second"),
        "{text}"
    );
    assert_eq!(text.matches("queued · click to steer").count(), 2, "{text}");
    assert!(!text.contains("queue paused"), "{text}");
    // A click on one opens the queue layer on it (Enter there steers with it).
    let rows = rows_of(&text);
    let y = rows.iter().position(|r| r.contains("▍ second")).unwrap();
    a.click(Position::new(8, y as u16));
    match &a.overlay {
        Some(Overlay::Rows(r)) => assert_eq!(r.sel, 1),
        _ => panic!("no queue layer"),
    }
    a.overlay = None;
    a.net(Msg::Queue(epoch, id.into(), queued(&["x", "y"], true)));
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("queue paused (2) — Enter to resume"),
        "{text}"
    );
    // A queue that emptied leaves nothing.
    a.net(Msg::Queue(epoch, id.into(), queued(&[], false)));
    let text = render(&mut a, 45, 24);
    assert!(
        !text.contains("queued ·") && !text.contains("paused"),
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
        (
            "queue.remove".into(),
            json!({"thread": id, "all": false, "id": 2})
        )
    );
    assert!(a.queue[id].items.is_empty());
    // The queued message is back in the prompt to edit or send again.
    assert_eq!((a.input.as_str(), a.cursor), ("two", 3));
    a.input.clear();
    a.cursor = 0;
    // Not on a prompt with text: that is chip removal / nothing.
    a.input = "typing".into();
    a.key(ctrl('x'));
    assert!(calls.try_recv().is_err());
    a.input.clear();

    // Esc has to be pressed twice, in a row, to stop a working agent.
    a.key(key(KeyCode::Esc));
    assert!(a.armed.is_some() && calls.try_recv().is_err());
    assert!(render(&mut a, 45, 20).contains("esc again to stop"));
    a.key(key(KeyCode::Char('x')));
    assert!(a.armed.is_none(), "any other key disarms");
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
fn a_queued_message_waits_under_the_answer_being_written() {
    let (mut a, _l) = app();
    let id = "b1000040-1";
    let epoch = open(&mut a, id, State::Running);
    a.net(Msg::Event(
        epoch,
        ev(id, 1, EventKind::UserMsg, json!({"text": "first task"})),
    ));
    a.live
        .entry(id.into())
        .or_default()
        .push("text", "the answer so far");
    a.net(Msg::Queue(
        epoch,
        id.into(),
        QueueState {
            items: vec![rip_proto::Queued {
                id: 7,
                text: "then this".into(),
                attachments: vec![],
            }],
            paused: false,
        },
    ));
    let screen = render(&mut a, 80, 24);
    let row = |needle: &str| screen.lines().position(|l| l.contains(needle)).unwrap();
    assert!(
        row("first task") < row("the answer so far") && row("the answer so far") < row("then this"),
        "{screen}"
    );
}

#[test]
fn a_turn_the_person_stopped_says_so_and_a_finished_one_ends_in_its_summary() {
    let (mut a, _l) = app();
    let id = "b1000041-1";
    open(&mut a, id, State::Idle);
    let at = |ts, e: Event| Event { ts, ..e };
    let turn = |stopped: bool| {
        let mut evs = vec![
            at(1_000, ev(id, 1, EventKind::UserMsg, json!({"text": "go"}))),
            at(
                9_000,
                ev(id, 2, EventKind::AgentText, json!({"text": "half of it"})),
            ),
        ];
        // What ripd stores when the person pressed Stop, then the idle state.
        if stopped {
            evs.push(at(
                9_000,
                ev(id, 3, EventKind::Info, json!({"message": "interrupted"})),
            ));
        }
        let seq = evs.len() as u64 + 1;
        evs.push(at(
            9_000,
            ev(id, seq, EventKind::StateChanged, json!({"state": "idle"})),
        ));
        evs
    };
    // A turn that ended by itself: its summary, no stop.
    a.events.insert(id.into(), turn(false));
    let screen = render(&mut a, 80, 20);
    assert!(
        screen.contains("Worked for 8s") && !screen.contains("Stopped"),
        "{screen}"
    );
    // A stopped one ends in the marker (not the muted italic of other notices), not in a summary.
    a.events.insert(id.into(), turn(true));
    a.chat.remove(id);
    let screen = render(&mut a, 80, 20);
    assert!(
        screen.contains("Stopped by you") && !screen.contains("Worked for"),
        "{screen}"
    );
    assert!(!screen.contains("interrupted"), "{screen}");
    let buf = super::tests_look::draw(&mut a, 80, 20);
    let (x, y) = {
        let rows: Vec<&str> = screen.lines().collect();
        let y = rows
            .iter()
            .position(|r| r.contains("Stopped by you"))
            .unwrap();
        (
            rows[y].chars().position(|c| c == 'S').unwrap() as u16,
            y as u16,
        )
    };
    assert_eq!(buf[(x, y)].fg, super::theme::WARNING.color());
}

#[test]
fn ctrl_c_leaves_an_idle_thread_and_esc_goes_home() {
    let (mut a, _l) = app();
    open(&mut a, "6600ff66-6", State::Idle);
    a.key(key(KeyCode::Esc));
    assert_eq!(a.screen, Screen::Home);
    open(&mut a, "6600ff66-6", State::Idle);
    a.key(ctrl('c'));
    assert!(!a.quit && a.quit_at.is_some(), "the first one only asks");
    assert!(render(&mut a, 45, 20).contains("press Ctrl+c again to quit"));
    a.key(ctrl('c'));
    assert!(a.quit);
}

#[test]
fn ctrl_g_switches_the_mouse_and_keeps_the_choice_in_the_config() {
    let (mut a, _l) = app();
    a.home = files(&[]);
    open(&mut a, "7711aa77-1", State::Idle);
    assert!(a.mouse && state::read_mouse(&a.home));
    // The footer does not carry it (it is a Settings row, "Capture mouse").
    assert!(!render(&mut a, 120, 20).contains("Ctrl+g"));
    a.key(ctrl('g'));
    assert!(!a.mouse && a.mouse_sync);
    assert!(!state::read_mouse(&a.home));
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
    let sum = "› Ran 3 commands, edited 2 files, wrote 1 file · 1 failed";
    assert_eq!(rows.iter().filter(|r| r.trim() == sum).count(), 1, "{text}");
    assert!(!text.contains("⏺ Bash"), "{text}");
    // Worked together as one tool group, flush with the message.
    assert!(rows.iter().any(|r| r.starts_with("   › Ran")), "{text}");
    assert!(
        text.contains("all done") && text.contains("fix it"),
        "{text}"
    );
    // At 45 columns the failure still shows; the sentence is cut.
    let narrow = render(&mut a, 45, 24);
    assert!(
        narrow.contains("› Ran 3 commands, edited 2 fi… · 1 failed"),
        "{narrow}"
    );
    // ctrl+t opens every group (and keeps the choice), ctrl+t again folds them.
    a.key(ctrl('t'));
    assert!(a.tools_open && state::read_tools(&a.home));
    let open_text = render(&mut a, 80, 30);
    // A command is a card (✓ / ✕, how long); the failure keeps its output under a bar.
    assert_eq!(open_text.matches("cmd ·").count(), 3, "{open_text}");
    assert!(open_text.contains("┃ boom"), "{open_text}");
    assert!(open_text.contains("⌄ Ran 3 commands"), "{open_text}");
    a.key(ctrl('t'));
    assert!(!a.tools_open && !state::read_tools(&a.home));
    assert!(render(&mut a, 80, 24).contains(sum));
}

#[test]
fn alt_i_imports_on_home_ctrl_t_only_folds_and_an_approval_is_never_folded() {
    let (mut a, l) = app();
    let calls = answering(l, json!([]));
    // Ctrl+t is the tools key of a thread; on Home it does nothing, and import has its own key.
    a.key(ctrl('t'));
    assert!(calls.try_recv().is_err(), "Ctrl+t no longer imports");
    a.key(KeyEvent::new(
        KeyCode::Char('i'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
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
    // The last call has no result: the group is in the present tense while the approval waits.
    assert!(text.contains("› ⠋ Running 3 commands"), "{text}");
    assert!(text.contains("Bash wants to run  rm x"), "{text}");
    assert!(!text.contains("APPROVAL NEEDED"), "{text}");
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
    let text = render(&mut a, 100, 20);
    assert!(
        text.contains("› Explored 1 file, ran 2 commands, edited 1 file · now: cargo test"),
        "{text}"
    );
    // The turn is over: names again.
    a.act.remove(id);
    a.upsert(thread(id, State::Idle));
    let text = render(&mut a, 100, 20);
    assert!(
        text.contains("› Explored 1 file, ran 2 commands, edited 1 file") && !text.contains("now:"),
        "{text}"
    );
}

#[test]
fn a_group_whose_tool_waits_for_an_approval_says_so_in_the_present_tense() {
    let (mut a, _l) = app();
    let id = "7003aa11-2";
    open(&mut a, id, State::AwaitingApproval);
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            call(id, 2, "Read", "a"),
            result(id, 3, 2, "x", false),
            call(id, 4, "Bash", "rm x"),
            ev(
                id,
                5,
                EventKind::StateChanged,
                json!({"state": "awaiting_approval"}),
            ),
            ev(
                id,
                6,
                EventKind::ApprovalRequest,
                json!({"request_id": "r", "tool_call": {"title": "Bash", "rawInput": {"command": "rm x"}},
                       "options": [{"name": "Allow"}, {"name": "Deny"}]}),
            ),
        ],
    );
    let text = render(&mut a, 100, 24);
    assert!(
        text.contains("› Explored 1 file, ran 1 command · Waiting for approval"),
        "{text}"
    );
    // A call that has its result is past: nothing waits, nothing runs.
    a.upsert(thread(id, State::Idle));
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            call(id, 2, "Bash", "ls"),
            result(id, 3, 2, "x", true),
        ],
    );
    let text = render(&mut a, 100, 24);
    assert!(text.contains("› Ran 1 command · 1 failed"), "{text}");
}

#[test]
fn the_band_of_a_group_opens_that_group_alone_and_ctrl_t_folds_all_again() {
    let (mut a, _l) = app();
    let id = "7003aa11-3";
    open(&mut a, id, State::Idle);
    let say = |seq: u64, t: &str| ev(id, seq, EventKind::AgentText, json!({"text": t}));
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            call(id, 2, "Bash", "first"),
            result(id, 3, 2, "one", false),
            say(4, "between"),
            call(id, 5, "Bash", "second"),
            result(id, 6, 5, "two", false),
            say(7, "end"),
        ],
    );
    let text = render(&mut a, 80, 24);
    assert_eq!(text.matches("› Ran 1 command").count(), 2, "{text}");
    // A click anywhere on the band of the first group opens it, the other stays a line.
    let first = text
        .lines()
        .position(|l| l.contains("› Ran 1 command"))
        .unwrap();
    click_at(&mut a, 70, first as u16);
    click_at(&mut a, 70, first as u16);
    let text = render(&mut a, 80, 24);
    assert!(
        text.contains("✓ first") && !text.contains("✓ second"),
        "{text}"
    );
    assert_eq!(text.matches("› Ran 1 command").count(), 1, "{text}");
    assert_eq!(text.matches("⌄ Ran 1 command").count(), 1, "{text}");
    assert!(!a.tools_open);
    // Its band closes it again.
    let at = text
        .lines()
        .position(|l| l.contains("⌄ Ran 1 command"))
        .unwrap();
    click_at(&mut a, 70, at as u16);
    click_at(&mut a, 70, at as u16);
    let text = render(&mut a, 80, 24);
    assert!(!text.contains("⏺ Bash  first"), "{text}");
    assert_eq!(text.matches("› Ran 1 command").count(), 2, "{text}");
    // Ctrl+t is still for all of them, and starts over from folded groups.
    a.key(ctrl('t'));
    a.key(ctrl('t'));
    let text = render(&mut a, 80, 24);
    assert_eq!(text.matches("› Ran 1 command").count(), 2, "{text}");
}

#[test]
fn the_caption_names_the_model() {
    let (mut a, _l) = app();
    assert!(render(&mut a, 45, 24).contains("default · default"));
    a.default_model = Some("claude-opus-4-7".into());
    assert!(render(&mut a, 80, 24).contains("claude-opus-4-7 · default"));
    // On a phone only the mode is left of it: the caption takes at most half of the box.
    let phone = render(&mut a, 45, 24);
    assert!(
        !phone.contains("claude-opus") && phone.contains("  default  │"),
        "{phone}"
    );
    let id = "7004aa11-1";
    let mut t = thread(id, State::Idle);
    t.provider = Provider::Claude {
        permission_mode: Some("auto".into()),
        model: None,
        effort: None,
    };
    t.model = Some("claude-haiku-5-5".into());
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    let text = render(&mut a, 80, 24);
    assert!(text.contains("claude-haiku-5-5 · auto"), "{text}");
    // On a phone the caption keeps at most half of the box: the mode stays.
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("auto  │") && !text.contains("haiku"),
        "{text}"
    );
    let mut g = thread("7005aa11-1", State::Idle);
    g.provider = crate::conn::grok();
    g.model = Some("grok-4.7".into());
    a.upsert(g);
    a.current = Some("7005aa11-1".into());
    let text = render(&mut a, 80, 24);
    assert!(text.contains("grok-4.7 · acp"), "{text}");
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
            .any(|r| r.trim_start().starts_with("⧉ Count files")
                && r.ends_with("running · 2 tools · 32s")),
        "{text}"
    );
    assert!(
        text.contains("› Ran 1 command"),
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
        rows[at + 1].contains("╭"),
        "the counter sits right above the prompt: {text}"
    );
    // Done: the counter goes, the time is the agent's own.
    a.events.insert(id.into(), subagent_run(id, true));
    let text = render(&mut a, 45, 24);
    assert!(
        rows_of(&text)
            .iter()
            .any(|r| r.trim_start().starts_with("⧉ ") && r.ends_with("done · 2 tools · 8s")),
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
fn the_terminal_gets_the_thread_title_agent_icon_and_what_it_does() {
    let (mut a, _l) = app();
    assert_eq!(
        a.osc(),
        "\x1b]2;ripperdoc\x07\x1b]7501;state=idle:title=cmlwcGVyZG9j\x1b\\"
    );
    let id = "7008aa11-1";
    let mut t = thread(id, State::Running);
    t.title = Some("fix the\nflaky test".into());
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    assert_eq!(
        a.osc(),
        "\x1b]2;p · fix the flaky test\x07\x1b]7501;state=working:app=claude-code:title=cCDCtyBmaXggdGhlIGZsYWt5IHRlc3Q=:msg=VGhpbmtpbmc=\x1b\\"
    );
    let mut g = thread("7009aa11-1", State::Idle);
    g.provider = crate::conn::grok();
    g.title = Some("grok job".into());
    a.upsert(g);
    a.current = Some("7009aa11-1".into());
    a.phase = activity::Phase::Idle;
    assert!(
        a.osc()
            .ends_with("state=idle:app=grok:title=cCDCtyBncm9rIGpvYg==\x1b\\")
    );
}

#[test]
fn rex_status_follows_the_turn_approval_error_and_idle() {
    let (mut a, _l) = app();
    let id = "7010aa11-1";
    let state_of = |a: &mut App| {
        let o = a.osc();
        let s = o.split("state=").nth(1).unwrap();
        s.split([':', '\x1b']).next().unwrap().to_string()
    };
    open(&mut a, id, State::Running);
    assert_eq!(state_of(&mut a), "working");
    // A tool in use is the message.
    a.act
        .insert(id.into(), working("tool", Some("Bash: cargo test"), 3));
    assert!(a.osc().contains("msg=UnVubmluZyBjYXJnbyB0ZXN0"));
    // An approval blocks, with the request as the message.
    a.upsert(thread(id, State::AwaitingApproval));
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::ApprovalRequest,
            json!({"request_id": "r1", "tool_call": {"title": "Bash", "rawInput": {"command": "first-cmd"}}}),
        )],
    );
    let o = a.osc();
    assert!(o.contains("state=blocked:kind=permission:"), "{o}");
    assert!(o.contains("msg=QXBwcm92ZTogQmFzaCBmaXJzdC1jbWQ="), "{o}");
    // The turn ends: done, and it stays done until the user does something.
    a.events.clear();
    a.upsert(thread(id, State::Idle));
    assert_eq!(state_of(&mut a), "done");
    assert!(a.osc().contains("msg=VHVybiBmaW5pc2hlZA=="));
    assert_eq!(state_of(&mut a), "done");
    // The message is the gist of what the agent said in that turn, not of an earlier one.
    let said = |text: &str| ev(id, 2, EventKind::AgentText, json!({"text": text}));
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "go"})),
            said("Fixed the flaky test. Ran 12 times."),
        ],
    );
    assert!(a.osc().contains("msg=Rml4ZWQgdGhlIGZsYWt5IHRlc3Qu"));
    a.events.insert(
        id.into(),
        vec![
            said("An answer of the turn before."),
            ev(id, 3, EventKind::UserMsg, json!({"text": "again"})),
        ],
    );
    assert!(a.osc().contains("msg=VHVybiBmaW5pc2hlZA=="));
    a.key(key(KeyCode::Char('x')));
    assert_eq!(state_of(&mut a), "idle");
    // A question is told as it is asked, without a lead.
    a.upsert(thread(id, State::AwaitingApproval));
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::ApprovalRequest,
            json!({"request_id": "r2", "questions": [{"question": "Which format?"}]}),
        )],
    );
    let o = a.osc();
    assert!(
        o.contains("kind=question:") && o.contains("msg=V2hpY2ggZm9ybWF0Pw=="),
        "{o}"
    );
    a.events.clear();
    a.upsert(thread(id, State::Idle));
    a.key(key(KeyCode::Char('x')));
    // A failed turn is an error with ripd's message; the next turn is working again.
    a.upsert(thread(id, State::Running));
    assert_eq!(state_of(&mut a), "working");
    a.events.insert(
        id.into(),
        vec![ev(id, 1, EventKind::Error, json!({"message": "boom"}))],
    );
    a.upsert(thread(id, State::Failed));
    let o = a.osc();
    assert!(
        o.contains("state=error:") && o.contains("msg=Ym9vbQ=="),
        "{o}"
    );
    a.upsert(thread(id, State::Running));
    assert_eq!(state_of(&mut a), "working");
    // A turn the user stopped ends idle, not done.
    a.interrupted = true;
    a.upsert(thread(id, State::Idle));
    assert_eq!(state_of(&mut a), "idle");
    // Leaving the thread mid-turn: Home counts it as working, it is not done.
    a.upsert(thread(id, State::Running));
    assert_eq!(state_of(&mut a), "working");
    a.go_home();
    assert_eq!(state_of(&mut a), "working");
    assert!(a.osc().contains("msg=MSB3b3JraW5n"), "1 working");
}

// ---- mouse clicks ------------------------------------------------------------------------

fn click_at(a: &mut App, col: u16, row: u16) {
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

/// Click on the first cell of `needle` in a rendered screen (its lowest line, as the prompt and
/// what sits above it come last).
fn click_on(a: &mut App, text: &str, needle: &str) {
    let (row, line) = text
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains(needle))
        .last()
        .unwrap_or_else(|| panic!("no {needle:?} on\n{text}"));
    let col = line[..line.find(needle).unwrap()].chars().count();
    click_at(a, col as u16, row as u16);
}

/// Two clicks: what opens a band or a tool call (the first one selects the block).
fn double_click_on(a: &mut App, text: &str, needle: &str) {
    click_on(a, text, needle);
    click_on(a, text, needle);
}

fn claude_in(mode: &str) -> Provider {
    Provider::Claude {
        permission_mode: Some(mode.into()),
        model: None,
        effort: None,
    }
}

fn grok_thread(id: &str, full: bool) -> Thread {
    Thread {
        provider: if full {
            crate::conn::grok_full_access()
        } else {
            grok()
        },
        ..thread(id, State::Idle)
    }
}

#[test]
fn full_access_has_its_own_colour_and_a_caption_that_survives_a_narrow_screen() {
    assert_eq!(ui::mode_color("full-access"), theme::ERROR);
    for m in ["default", "acceptEdits", "auto", "plan"] {
        assert_ne!(ui::mode_color(m), theme::ERROR, "{m}");
    }

    // Home: the mode of the next thread, for claude and for grok (which has two modes).
    let (mut a, _l) = app();
    a.mode = "full-access".into();
    for size in [(45, 24), (80, 24)] {
        let text = render(&mut a, size.0, size.1);
        assert!(text.contains("full-access"), "{text}");
    }
    assert!(
        matches!(a.provider(), Provider::Claude { permission_mode: Some(m), .. } if m == "full-access")
    );
    a.claude = false;
    assert!(render(&mut a, 45, 24).contains("grok · full-access"));
    assert!(a.provider().full_access());
    a.mode = "plan".into();
    assert!(render(&mut a, 40, 20).contains("grok · acp"));
    assert!(!a.provider().full_access());

    // A thread: the effort a thread was given is in the caption, and gives way before the mode does.
    let (mut a, _l) = app();
    let id = "1a1a1a1a-1";
    open(&mut a, id, State::Idle);
    a.upsert(Thread {
        provider: Provider::Claude {
            permission_mode: Some("bypassPermissions".into()),
            model: Some("opus".into()),
            effort: Some("high".into()),
        },
        ..thread(id, State::Idle)
    });
    let text = render(&mut a, 100, 24);
    assert!(text.contains("opus · high · full-access"), "{text}");
    for width in [45, 40, 36] {
        let text = render(&mut a, width, 24);
        assert!(text.contains("full-access"), "{width}: {text}");
        assert!(!text.contains("high"), "{width}: {text}");
    }
    // The model the agent reports wins over the one that was asked for.
    a.upsert(Thread {
        model: Some("claude-sonnet-5-5".into()),
        provider: claude_in("plan"),
        ..thread(id, State::Idle)
    });
    assert!(render(&mut a, 80, 24).contains("claude-sonnet-5-5 · plan"));
}

#[test]
fn grok_in_a_thread_toggles_between_asking_and_full_access() {
    let (mut a, l) = app();
    let rx = answering(l, json!({}));
    let id = "2b2b2b2b-1";
    open(&mut a, id, State::Idle);
    a.upsert(grok_thread(id, false));
    let text = render(&mut a, 60, 24);
    assert!(text.contains("grok · acp"), "{text}");
    a.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        (method.as_str(), &params["permission_mode"]),
        ("thread.configure", &json!("full-access"))
    );
    a.upsert(grok_thread(id, true));
    let text = render(&mut a, 60, 24);
    assert!(text.contains("grok · full-access"), "{text}");
    a.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let (_, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(params["permission_mode"], "default");
}

/// What `ctrl+p` shows, at the sizes a phone and a laptop give.
#[test]
fn the_agent_layer_lists_agents_models_and_efforts_at_any_width() {
    let (mut a, l) = app();
    let _calls = answering(l, json!({"claude": true, "grok": true}));
    let id = "3c3c3c3c-1";
    open(&mut a, id, State::Idle);
    a.key(ctrl('p'));
    assert!(matches!(a.overlay, Some(Overlay::Model(_))));
    for (w, h) in [(45, 24), (80, 24), (160, 40)] {
        let text = render(&mut a, w, h);
        for want in [
            "Agent & model",
            "Agent",
            "claude",
            "Model",
            "default",
            "Effort",
            "[ Switch ]",
            "Same session continues",
        ] {
            assert!(text.contains(want), "{w}x{h}: {want} missing in\n{text}");
        }
        // Nothing runs off the screen: every row fits.
        assert!(
            text.lines().all(|l| l.chars().count() <= w as usize),
            "{text}"
        );
    }
    // The Model row names versions the way a person does and keeps the id for the CLI.
    a.key(key(KeyCode::Down));
    for _ in 0..2 {
        a.key(key(KeyCode::Right));
    }
    let text = render(&mut a, 80, 24);
    assert!(text.contains("‹ Opus 5.5 ›"), "{text}");
    for _ in 0..2 {
        a.key(key(KeyCode::Left));
    }
    assert!(!render(&mut a, 80, 24).contains("Opus"));
    a.key(key(KeyCode::Up));
    // Each row shows its current value and ←→ steps through the rest, at 40 columns too.
    for k in [KeyCode::Down, KeyCode::Down, KeyCode::Left] {
        a.key(key(k));
    }
    let text = render(&mut a, 40, 20);
    assert!(text.contains("‹ max ›"), "{text}");
    assert!(text.lines().all(|l| l.chars().count() <= 40), "{text}");
    a.key(key(KeyCode::Esc));
    assert!(a.overlay.is_none());
}

#[test]
fn the_agent_layer_picks_with_keys_and_clicks_and_switches_the_thread() {
    let (mut a, l) = app();
    let calls = answering(l, json!({"claude": true, "grok": true}));
    let id = "4d4d4d4d-1";
    open(&mut a, id, State::Idle);
    // A click on the agent and model in the caption opens it; the mode is another button.
    let text = render(&mut a, 60, 24);
    click_on(&mut a, &text, "default · default");
    assert!(matches!(a.overlay, Some(Overlay::Model(_))), "{text}");
    assert_eq!(
        calls.recv_timeout(Duration::from_secs(2)).unwrap().0,
        "agents.installed"
    );

    // ↓ to Model, → twice: the latest Opus, then its newest version; ↓ to Effort, ← once: wraps to max.
    for k in [
        KeyCode::Down,
        KeyCode::Right,
        KeyCode::Right,
        KeyCode::Down,
        KeyCode::Left,
    ] {
        a.key(key(k));
    }
    let text = render(&mut a, 60, 24);
    assert!(
        text.contains("‹ Opus 5.5 ›") && text.contains("‹ max ›"),
        "{text}"
    );
    a.key(key(KeyCode::Enter));
    let (method, params) = calls.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "thread.switch");
    assert_eq!(params["thread"], id);
    assert_eq!(
        (&params["provider"], &params["model"], &params["effort"]),
        (&json!("claude"), &json!("claude-opus-5-5"), &json!("max"))
    );
    assert!(a.overlay.is_none());

    // Clicks pick an option and the button sends: grok, which has no model or effort of its own.
    a.key(ctrl('p'));
    calls.recv_timeout(Duration::from_secs(2)).unwrap();
    let text = render(&mut a, 60, 24);
    click_on(&mut a, &text, "Agent");
    let text = render(&mut a, 60, 24);
    assert!(
        text.contains("‹ grok ›") && text.contains("New session;"),
        "{text}"
    );
    click_on(&mut a, &text, "[ Switch ]");
    let (_, params) = calls.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        (&params["provider"], &params["model"], &params["effort"]),
        (&json!("grok"), &json!(null), &json!(null))
    );
}

#[test]
fn the_agent_layer_waits_for_the_turn_and_closes_on_no_change() {
    let (mut a, l) = app();
    let calls = answering(l, json!({"claude": true, "grok": false}));
    let id = "5e5e5e5e-1";
    open(&mut a, id, State::Running);
    a.key(ctrl('p'));
    // grok is not installed: not offered.
    let text = render(&mut a, 60, 24);
    assert!(text.contains("A turn is running"), "{text}");
    assert!(!text.contains("grok"), "{text}");
    a.key(key(KeyCode::Down));
    a.key(key(KeyCode::Right));
    a.key(key(KeyCode::Enter));
    assert!(matches!(a.overlay, Some(Overlay::Model(_))));
    assert!(a.status.contains("stop it"), "{}", a.status);
    calls.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        calls.recv_timeout(Duration::from_millis(300)).is_err(),
        "nothing was sent"
    );
    // Idle again, and nothing changed (back on default): Enter just closes it.
    a.upsert(thread(id, State::Idle));
    a.sent.clear();
    a.key(key(KeyCode::Left));
    a.key(key(KeyCode::Enter));
    assert!(a.overlay.is_none());
    assert!(
        calls.recv_timeout(Duration::from_millis(300)).is_err(),
        "nothing was sent"
    );
}

#[test]
fn the_stop_button_follows_the_hover_and_a_click_on_it_interrupts() {
    let (mut a, l) = app();
    let calls = answering(l, json!({}));
    let id = "6600ff66-7";
    open(&mut a, id, State::Running);
    a.act.insert(id.into(), working("thinking", None, 5));
    let text = render(&mut a, 100, 20);
    let (y, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("[esc] stop"))
        .expect("the work row");
    let x = line[..line.find("[esc] stop").unwrap()].chars().count() as u16;
    // The hit that hover and click share, then the click: it stops the turn.
    assert_eq!(a.hit_at(Position::new(x + 2, y as u16)), Some(Hit::Stop));
    click_at(&mut a, x + 2, y as u16);
    assert_eq!(
        calls.try_recv().unwrap(),
        ("thread.interrupt".into(), json!({"thread": id}))
    );
    // Not while the agent is idle: the button is gone.
    a.upsert(thread(id, State::Idle));
    a.act.remove(id);
    assert!(!render(&mut a, 100, 20).contains("[esc] stop"));
}

/// A transcript subscription that needs no network, so that opening a thread stays offline.
fn offline(a: &mut App, id: &str) {
    a.sub = Some(Sub {
        thread: id.into(),
        epoch: 1,
        stream: Stream {
            stop: Arc::default(),
            open: Arc::default(),
        },
    });
}

#[test]
fn clicking_home_menu_items_does_what_enter_does() {
    let (mut a, _l) = app();
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "Resume");
    assert!(matches!(a.overlay, Some(Overlay::Picker(_))));
    a.overlay = None;
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "Orchestrate");
    assert!(matches!(a.overlay, Some(Overlay::Orch(_))));
    a.overlay = None;
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "Quit");
    assert!(a.quit);
    // Misses, other buttons and the wheel do not.
    a.quit = false;
    click_at(&mut a, 0, 0);
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: 10,
        row: 1,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!a.quit && a.overlay.is_none());
}

#[test]
fn clicking_a_picker_row_opens_that_thread() {
    let (mut a, _l) = app();
    for (id, title) in [("aaaa0001-1", "first job"), ("aaaa0002-1", "second job")] {
        let mut t = thread(id, State::Idle);
        t.title = Some(title.into());
        a.upsert(t);
    }
    offline(&mut a, "aaaa0002-1");
    a.key(ctrl('r'));
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "second job");
    assert!(a.overlay.is_none());
    assert_eq!(a.current.as_deref(), Some("aaaa0002-1"));
    assert_eq!(a.screen, Screen::Thread);
}

#[test]
fn clicking_an_import_row_marks_it_and_one_already_imported_opens() {
    let (mut a, _l) = app();
    a.t3 = vec![t3("a", None, true), t3("b", Some("bbbb0001-1"), true)];
    a.overlay = Some(Overlay::Import(Import::default()));
    offline(&mut a, "bbbb0001-1");
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "T3 conversation about a");
    let Some(Overlay::Import(m)) = &a.overlay else {
        panic!("closed")
    };
    assert!(m.marked.contains("a") && m.sel == 0);
    // The second line of a row belongs to it too.
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "[x] T3 conversation about a");
    let Some(Overlay::Import(m)) = &a.overlay else {
        panic!("closed")
    };
    assert!(m.marked.is_empty());
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "T3 conversation about b");
    assert!(a.overlay.is_none());
    assert_eq!(a.current.as_deref(), Some("bbbb0001-1"));
}

#[test]
fn clicking_a_tool_group_opens_the_full_output_of_its_turn() {
    let (mut a, _l) = app();
    let id = "7020aa11-1";
    open(&mut a, id, State::Idle);
    a.events.insert(id.into(), tool_run(id));
    let text = render(&mut a, 80, 24);
    // The band opens the group; a click on a call in it opens the output.
    double_click_on(&mut a, &text, "› Ran 3 commands");
    assert!(a.overlay.is_none());
    let text = render(&mut a, 80, 30);
    double_click_on(&mut a, &text, "⏺ Edit  cmd");
    let Some(Overlay::Viewer(v)) = &a.overlay else {
        panic!("no layer\n{text}")
    };
    assert!(v.title.starts_with("Tools"), "{}", v.title);
    assert_eq!(v.text.matches("▸ Bash  cmd").count(), 3, "{}", v.text);
    assert!(v.text.contains("  boom") && v.text.contains("(failed)"));
    // The layer is a screen of its own and Esc brings the transcript back, still folded.
    let text = render(&mut a, 80, 24);
    assert!(
        text.contains("Tools  · turn 1") && text.contains("6 calls") && text.contains("y:copy"),
        "{text}"
    );
    a.key(key(KeyCode::Esc));
    assert!(a.overlay.is_none() && !a.tools_open);
    a.groups_open.clear();
    // Elsewhere in the transcript nothing happens.
    let text = render(&mut a, 80, 24);
    click_on(&mut a, &text, "all done");
    assert!(a.overlay.is_none());
}

#[test]
fn clicking_a_subagent_line_opens_the_output_too() {
    let (mut a, _l) = app();
    let id = "7021aa11-1";
    open(&mut a, id, State::Idle);
    a.events.insert(id.into(), subagent_run(id, true));
    let text = render(&mut a, 80, 24);
    double_click_on(&mut a, &text, "⧉ ");
    assert!(matches!(a.overlay, Some(Overlay::Viewer(_))));
}

#[test]
fn clicking_the_caption_lists_the_permission_modes() {
    let (mut a, _l) = app();
    let text = render(&mut a, 45, 24);
    click_on(&mut a, &text, "default · default");
    assert!(matches!(a.overlay, Some(Overlay::List(_))));
    // The second row is acceptEdits, the digit takes it.
    a.key(key(KeyCode::Char('2')));
    assert!(a.overlay.is_none());
    assert_eq!(a.mode, "acceptEdits");
    // Grok has no modes on Home.
    a.claude = false;
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "grok · acp");
    assert!(a.overlay.is_none());
    // In a thread it is a call to ripd.
    let (mut a, l) = app();
    let rx = answering(l, json!({}));
    let id = "7022aa11-1";
    open(&mut a, id, State::Idle);
    a.upsert(Thread {
        provider: claude_in("plan"),
        ..thread(id, State::Idle)
    });
    let text = render(&mut a, 45, 24);
    click_on(&mut a, &text, "plan");
    assert!(matches!(a.overlay, Some(Overlay::List(_))));
    a.key(key(KeyCode::Char('5')));
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "thread.configure");
    assert_eq!(params["permission_mode"], "full-access");
}

#[test]
fn clicking_the_prompt_goes_to_the_tail_of_a_thread() {
    let (mut a, _l) = app();
    let id = "7023aa11-1";
    open(&mut a, id, State::Idle);
    a.events.insert(id.into(), history(id, 30));
    render(&mut a, 40, 20);
    a.scroll = 12;
    a.armed = Some(Instant::now());
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "message");
    assert_eq!(a.scroll, 0);
    assert!(a.armed.is_none());
    // On Home the prompt already has the keyboard: nothing to do.
    a.go_home();
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "Ask anything");
    assert!(a.overlay.is_none() && !a.quit);
}

#[test]
fn approval_buttons_answer_and_a_row_picks_the_request() {
    let (mut a, l) = app();
    let rx = answering(l, json!({}));
    let id = "7024aa11-1";
    open(&mut a, id, State::AwaitingApproval);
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
        vec![req(1, "r1", "first-cmd"), req(2, "r2", "second-cmd")],
    );
    for (w, h) in [(40, 20), (45, 24), (80, 24)] {
        let text = render(&mut a, w, h);
        assert!(
            text.contains("1 Yes") && text.contains("3 No") && text.contains("Approval needed 1/2"),
            "{w}x{h}\n{text}"
        );
    }
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "second-cmd");
    assert_eq!(a.chosen().unwrap().seq, 2);
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "1 Yes");
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "approval.respond");
    assert_eq!(params["request_id"], "r2");
    assert_eq!(params["decision"], "allow");
    // The answered one is gone from the list; the other is denied with the Deny row.
    let text = render(&mut a, 40, 20);
    click_on(&mut a, &text, "3 No");
    let (_, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(params["request_id"], "r1");
    assert_eq!(params["decision"], "deny");
}

/// `n` Bash approval requests `r1..` for the thread, the open one at the front.
fn bash_requests(a: &mut App, id: &str, cmds: &[&str]) {
    let evs = cmds
        .iter()
        .enumerate()
        .map(|(i, cmd)| {
            ev(
                id,
                i as u64 + 1,
                EventKind::ApprovalRequest,
                json!({"request_id": format!("r{}", i + 1), "tool_call": {"title": "Bash", "rawInput": {"command": cmd}}}),
            )
        })
        .collect();
    a.events.insert(id.into(), evs);
}

#[test]
fn always_allow_shows_the_rule_before_it_is_saved() {
    let (mut a, l) = app();
    let rx = answering(l, json!({}));
    let id = "7025aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    bash_requests(&mut a, id, &["cargo test -p ripd", "a && b"]);
    // The choices fit the phone, whole words from 80 columns.
    for (w, h) in [(40, 20), (45, 24), (80, 24)] {
        let text = render(&mut a, w, h);
        assert!(
            text.contains("Always in this project") && text.contains("Tell it what to do"),
            "{w}x{h}\n{text}"
        );
    }
    let text = render(&mut a, 80, 24);
    assert!(
        text.contains("2 Always in this project") && text.contains("4 Tell it what to do"),
        "{text}"
    );
    // 2 asks first: the rule is on screen and nothing has been sent.
    a.key(key(KeyCode::Char('2')));
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("Always allow?") && text.contains("Bash(cargo test:*)"),
        "{text}"
    );
    assert!(rx.try_recv().is_err());
    // Anything but a yes leaves it: Esc cancels, other keys do nothing.
    a.key(key(KeyCode::Char('x')));
    a.key(key(KeyCode::Esc));
    assert!(a.choice.is_none() && rx.try_recv().is_err());
    // The button asks too, and the yes button sends it.
    let text = render(&mut a, 45, 24);
    click_on(&mut a, &text, "Always in this project");
    let text = render(&mut a, 45, 24);
    assert!(text.contains("Bash(cargo test:*)"), "{text}");
    click_on(&mut a, &text, "Save rule");
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "approval.respond");
    assert_eq!(params["request_id"], "r1");
    assert_eq!(params["decision"], "allow");
    assert_eq!(params["always"], true);
    // A compound command gets its exact text as the rule, however long.
    a.key(key(KeyCode::Char('2')));
    a.key(key(KeyCode::Enter));
    let (_, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        (&params["request_id"], &params["always"]),
        (&json!("r2"), &json!(true))
    );
    assert!(a.choice.is_none());
}

#[test]
fn a_long_rule_is_wrapped_and_a_plain_allow_asks_nothing() {
    let (mut a, l) = app();
    let rx = answering(l, json!({}));
    let id = "7026aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    bash_requests(
        &mut a,
        id,
        &["echo one && echo two && echo three && echo four"],
    );
    a.key(key(KeyCode::Char('2')));
    let text = render(&mut a, 45, 24);
    // Over two rows at 45 columns, nothing is cut.
    assert!(
        text.contains("Bash(echo one && echo two && echo three") && text.contains("&& echo four)"),
        "{text}"
    );
    a.key(key(KeyCode::Esc));
    // `1` stays a one-key answer without rule or reason.
    a.key(key(KeyCode::Char('1')));
    let (_, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(params.get("always").is_none() && params.get("reason").is_none());
}

#[test]
fn deny_with_a_reason_types_it_in_the_prompt() {
    let (mut a, l) = app();
    let rx = answering(l, json!({}));
    let id = "7027aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    bash_requests(&mut a, id, &["rm -rf build", "ls"]);
    a.key(key(KeyCode::Char('4')));
    let text = render(&mut a, 45, 24);
    assert!(
        text.contains("Deny, say why") && text.contains("rm -rf build"),
        "{text}"
    );
    // Letters that are answers elsewhere are text now, and the prompt shows them.
    for c in "not a; use dd".chars() {
        a.key(key(KeyCode::Char(c)));
    }
    let text = render(&mut a, 45, 24);
    assert!(text.contains("❯ not a; use dd"), "{text}");
    assert!(rx.try_recv().is_err());
    a.key(key(KeyCode::Enter));
    let (_, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(params["request_id"], "r1");
    assert_eq!(params["decision"], "deny");
    assert_eq!(params["reason"], "not a; use dd");
    assert!(a.input.is_empty() && a.choice.is_none());
    // Esc backs out and takes the half-typed reason with it; an empty one is a plain deny.
    a.key(key(KeyCode::Char('4')));
    a.key(key(KeyCode::Char('x')));
    a.key(key(KeyCode::Esc));
    assert!(a.input.is_empty() && a.choice.is_none() && rx.try_recv().is_err());
    let text = render(&mut a, 45, 24);
    click_on(&mut a, &text, "Tell it what to do");
    let text = render(&mut a, 45, 24);
    click_on(&mut a, &text, "Send");
    let (_, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(params["request_id"], "r2");
    assert_eq!(params["decision"], "deny");
    assert!(params.get("reason").is_none());
}

#[test]
fn only_claude_threads_offer_a_rule_or_a_reason() {
    let (mut a, _l) = app();
    let id = "7028aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    a.threads[0].provider = Provider::Acp {
        command: vec!["grok".into()],
    };
    bash_requests(&mut a, id, &["ls"]);
    let text = render(&mut a, 80, 24);
    assert!(
        text.contains("1 Yes")
            && !text.contains("Always in this project")
            && !text.contains("Tell it what to do"),
        "{text}"
    );
    // Without the Claude adapter a letter or a digit past 2 is only text: no rule, no reason.
    a.key(key(KeyCode::Char('A')));
    a.key(key(KeyCode::Char('4')));
    assert!(a.choice.is_none());
    assert_eq!(a.input, "A4");
}

/// A turn of a user message, thinking, three tools, an answer and its end, 36 s after the start.
fn turn(id: &str) -> Vec<Event> {
    let t0 = 1_780_000_000_000;
    vec![
        evt(id, 1, t0, EventKind::UserMsg, json!({"text": "fix it"})),
        call(id, 2, "Read", "a"),
        result(id, 3, 2, "x", false),
        call(id, 4, "Bash", "cargo test"),
        result(id, 5, 4, "ok", false),
        call(id, 6, "Bash", "git diff"),
        result(id, 7, 6, "ok", false),
        ev(id, 8, EventKind::AgentText, json!({"text": "all done"})),
        evt(
            id,
            9,
            t0 + 36_000,
            EventKind::StateChanged,
            json!({"state": "idle"}),
        ),
    ]
}

#[test]
fn a_finished_turn_is_a_band_a_thought_a_sentence_and_worked_for() {
    let (mut a, _l) = app();
    let id = "1200aa11-1";
    open(&mut a, id, State::Idle);
    // The thinking is seen while it streams, before the rest of the turn is stored.
    a.events.insert(id.into(), turn(id)[..1].to_vec());
    a.live.entry(id.into()).or_default().push("thinking", "hmm");
    a.live.entry(id.into()).or_default().push("text", "all");
    render(&mut a, 100, 24);
    a.live.remove(id);
    a.events.insert(id.into(), turn(id));
    let text = render(&mut a, 100, 24);
    let rows = rows_of(&text);
    let at = |s: &str| {
        rows.iter()
            .position(|r| r.contains(s))
            .unwrap_or_else(|| panic!("{s}\n{text}"))
    };
    // The user's block: one row on the raised ground behind the bar, no time.
    let u = at("▍ fix it");
    assert!(rows[u + 1].trim().is_empty(), "{text}");
    assert!(rows[u].starts_with("   ▍ fix it"), "{:?}", rows[u]);
    // Agent work sits flush with the bar, one blank row between the blocks.
    let (th, tools, done, worked) = (
        at("› Thought for 0s"),
        at("› Explored 1 file, ran 2 commands"),
        at("all done"),
        at("Worked for 36s"),
    );
    assert!(
        u < th && th < tools && tools < done && done < worked,
        "{text}"
    );
    assert_eq!(rows[th], "   › Thought for 0s");
    assert_eq!(rows[tools], "   › Explored 1 file, ran 2 commands");
    assert_eq!(rows[worked], "   Worked for 36s");
    assert!(rows[th + 1].is_empty() && rows[tools + 1].is_empty() && rows[done + 1].is_empty());
    // No room for the time on a phone, and the block keeps its bar.
    let text = render(&mut a, 45, 24);
    assert!(
        rows_of(&text).iter().any(|r| r.trim_end() == " ▍ fix it"),
        "{text}"
    );
    assert!(text.contains("Worked for 36s"), "{text}");
    assert!(text.contains("› Explored 1 file, ran 2 commands"), "{text}");
}

#[test]
fn the_prompt_box_carries_its_caption_in_the_first_row_and_the_thread_has_no_hint_row() {
    let (mut a, _l) = app();
    open(&mut a, "1201aa11-1", State::Idle);
    for (w, caption) in [(120, "default · default"), (45, "default · default")] {
        let text = render(&mut a, w, 24);
        let rows = rows_of(&text);
        // The prompt box is the last thing on the screen: no row of key hints under it.
        assert!(rows.last().unwrap().trim_start().starts_with('╰'), "{text}");
        let first = rows.iter().find(|r| r.contains('❯')).unwrap();
        assert!(first.contains(caption), "{text}");
        assert!(
            !text.contains("Esc:home") && !text.contains("Ctrl+q:quit"),
            "{text}"
        );
    }
    // A running turn: the stop control sits in the status row above the prompt, still no hint row.
    a.upsert(thread("1201aa11-1", State::Running));
    let text = render(&mut a, 120, 24);
    let rows = rows_of(&text);
    assert!(rows.last().unwrap().trim_start().starts_with('╰'), "{text}");
    assert!(
        text.contains("[esc] stop") && !text.contains("Enter:steer"),
        "{text}"
    );
}

#[test]
fn the_thread_header_is_the_brand_and_the_counts_and_names_neither_folder_branch_nor_title() {
    let (mut a, _l) = app();
    let id = "1202aa11-1";
    let mut t = thread(id, State::Idle);
    t.cwd = a.cwd.clone();
    t.title = Some("Fix the tests".into());
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    a.events.insert(
        id.into(),
        vec![ev(
            id,
            1,
            EventKind::UserMsg,
            json!({"text": "please look at the failing build"}),
        )],
    );
    for w in [120, 80, 45] {
        let text = render(&mut a, w, 24);
        let rows = rows_of(&text);
        let head = rows[0];
        // The counts come with the room (from 80 columns of header).
        let lead = match w {
            100.. => "▍RIPPERDOC · 1 thread",
            60.. => "▍RIPPERDOC",
            _ => "▍RIP",
        };
        assert!(head.trim_start().starts_with(lead), "{w}: {head:?}");
        assert!(
            !head.contains("⎇")
                && !head.contains("ripperdoc-tui")
                && !head.contains("Fix the tests"),
            "{w}: {head:?}"
        );
        // A subtle rule under it.
        assert!(rows[1].trim().chars().all(|c| c == '─'), "{w}\n{text}");
    }
}

#[test]
fn home_is_the_header_the_logo_and_menu_rows_with_the_key_first() {
    let (mut a, _l) = app();
    a.t3 = vec![t3("a", None, true)];
    for (w, h) in [(45, 30), (80, 24), (120, 40)] {
        let text = render(&mut a, w, h);
        let rows = rows_of(&text);
        // The header and its rule are the thread screen's; no tip row and no footer without a hint.
        assert!(
            rows[0]
                .trim_start()
                .starts_with(if w < 60 { "▍RIP" } else { "▍RIPPERDOC" }),
            "{w}x{h}\n{text}"
        );
        assert!(rows[1].trim().chars().all(|c| c == '─'), "{w}x{h}\n{text}");
        assert!(!text.contains("Tip: "), "{w}x{h}\n{text}");
        // Nothing is framed: the prompt is the only box, the caption sits inside it.
        assert!(text.contains("default · default"), "{w}x{h}\n{text}");
        // Every menu item has a row of its own, the shortcut first, then the label.
        let geo = a.home_geo(ratatui::layout::Rect::new(0, 2, w, h - 2));
        assert_eq!(geo.menu.len(), 7);
        for (r, (label, key)) in geo.menu.iter().zip([
            ("New thread", "Ctrl+n"),
            ("Resume", "Ctrl+r"),
            ("Orchestrate", "Ctrl+o"),
            ("Settings", "F2"),
            ("Help & keys", "?"),
            ("Import from T3 Code (1)", "Ctrl+Shift+i"),
            ("Quit", "Ctrl+q"),
        ]) {
            let row: String = rows[r.y as usize]
                .chars()
                .skip(r.x as usize)
                .take(r.width as usize)
                .collect();
            let (k, l) = (row.find(key), row.find(label));
            assert!(
                k.is_some() && l.is_some() && k < l,
                "{w}x{h}: {row:?}\n{text}"
            );
        }
        // The menu stays inside the screen.
        assert!(geo.menu[0].right() <= w);
    }
}

#[test]
fn fold_lines_are_found_under_the_indent_and_children_are_not() {
    use ratatui::text::{Line, Span};
    let line = |spans: &[&'static str]| {
        Line::from(spans.iter().map(|s| Span::raw(*s)).collect::<Vec<_>>())
    };
    assert!(chat::is_fold_line(&line(&["  ", "⧉ ", "list files"])));
    assert!(chat::is_fold_line(&line(&["⏺ ", "Bash  ", "cmd"])));
    // A child of a subagent, a thought and a sentence that merely starts like one.
    assert!(!chat::is_fold_line(&line(&["  ⏺ ", "Read src/lib.rs"])));
    assert!(!chat::is_fold_line(&line(&["› ", "Ran", " 3 commands"])));
    assert!(!chat::is_fold_line(&line(&["◆ ", "Thought"])));
    assert!(!chat::is_fold_line(&line(&["⏺ is a dot"])));
    assert!(!chat::is_fold_line(&line(&[])));
}

fn approval_log(id: &str, cmd: &str) -> Vec<Event> {
    vec![
        ev(id, 1, EventKind::UserMsg, json!({"text": "clean up"})),
        ev(
            id,
            2,
            EventKind::ToolCall,
            json!({"id": "tu1", "name": "Bash", "input": {"command": cmd}}),
        ),
        ev(
            id,
            3,
            EventKind::ApprovalRequest,
            json!({"request_id": "r1",
                   "tool_call": {"toolCallId": "tu1", "title": "Bash", "rawInput": {"command": cmd}},
                   "options": [{"name": "Allow"}, {"name": "Deny"}]}),
        ),
        ev(
            id,
            4,
            EventKind::StateChanged,
            json!({"state": "awaiting_approval"}),
        ),
    ]
}

#[test]
fn a_pending_approval_is_asked_once_by_the_card_right_under_the_turn() {
    let (mut a, _l) = app();
    let id = "7010aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    a.events
        .insert(id.into(), approval_log(id, "rm -rf target"));
    // ctrl+t folds nothing that matters here: the request looks the same either way.
    for open_tools in [false, true] {
        a.tools_open = open_tools;
        let text = render(&mut a, 120, 36);
        let rows = rows_of(&text);
        // No second line of the same ask in the transcript.
        assert!(!text.contains("◆ Approval"), "{text}");
        assert!(rows.iter().all(|r| !r.contains("Approval:")), "{text}");
        for gone in ["APPROVAL NEEDED", "Allow / Deny", "a allow, d deny"] {
            assert!(!text.contains(gone), "{gone:?} is back\n{text}");
        }
        assert!(text.contains("1 Yes"), "{text}");
        // The card says the command once; the tool call above it is the tool group's own line
        // (folded: only a count).
        let card = rows
            .iter()
            .position(|r| r.contains("Bash wants to run"))
            .unwrap();
        assert_eq!(
            rows[card..]
                .iter()
                .filter(|r| r.contains("Bash wants to run  rm -rf target"))
                .count(),
            1,
            "{text}"
        );
        // It sits under the last line of the transcript (a blank row apart), not at the prompt: the
        // room between it and the prompt is empty.
        let last = rows[..card]
            .iter()
            .rposition(|r| !r.trim_matches(['┃', '▍', ' ']).is_empty())
            .unwrap();
        assert!(
            card - last <= 3,
            "card at {card}, transcript ends at {last}\n{text}"
        );
        let prompt = rows.iter().rposition(|r| r.contains('╭')).unwrap();
        assert!(prompt - card > 8, "the card is still at the prompt\n{text}");
        // The card never touches the prompt: the row that says it waits is between them.
        assert!(rows[prompt - 1].contains("Waiting for approval"), "{text}");
    }
}

#[test]
fn a_long_approval_wraps_on_a_narrow_screen_and_is_never_cut() {
    let (mut a, _l) = app();
    let id = "7011aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    let cmd = "rm -rf target && cargo clean --manifest-path crates/rip/Cargo.toml && echo finished";
    a.events.insert(id.into(), approval_log(id, cmd));
    let text = render(&mut a, 45, 30);
    let rows = rows_of(&text);
    let at = rows
        .iter()
        .position(|r| r.contains("Bash wants to run"))
        .unwrap_or_else(|| panic!("{text}"));
    // The edge rows are the tint with the line on their outer edge; a blank column each side of the
    // content, so the longest row ends one column before the right rail.
    assert!(
        rows[at - 1].contains("▔▔▔▔") && rows[at + 6].contains("▁▁▁▁"),
        "{text}"
    );
    assert_eq!(
        rows[at..at + 6],
        [
            " ▏ ◆ Bash wants to run  rm -rf target &&   ▕",
            " ▏   cargo clean --manifest-path           ▕",
            " ▏   crates/rip/Cargo.toml && echo         ▕",
            " ▏   finished                              ▕",
            " ▏ 1 Yes   2 Always in this project        ▕",
            " ▏ 3 No   4 Tell it what to do             ▕",
        ],
        "{text}"
    );
    assert!(!text.contains("APPROVAL NEEDED"), "{text}");
    assert!(text.contains("1 Yes"), "{text}");
}

#[test]
fn an_answered_approval_says_allowed_or_denied_in_its_own_glyph_colour_and_word() {
    let (mut a, _l) = app();
    let id = "7012aa11-1";
    open(&mut a, id, State::Running);
    let mut evs = approval_log(id, "rm -rf target");
    evs.push(ev(
        id,
        5,
        EventKind::StateChanged,
        json!({"state": "running"}),
    ));
    a.events.insert(id.into(), evs.clone());
    // Answered elsewhere, the tool has not reported yet: the line is there, with no verdict.
    let text = render(&mut a, 120, 36);
    assert!(
        rows_of(&text).contains(
            &"   ◆ Answered  rm -rf target"
                .replace("rm", "Bash rm")
                .as_str()
        ),
        "{text}"
    );
    assert!(!text.contains("1 Yes"), "{text}");
    // The tool ran: allowed.
    evs.push(ev(
        id,
        6,
        EventKind::ToolResult,
        json!({"id": "tu1", "content": "ok", "is_error": false}),
    ));
    a.events.insert(id.into(), evs.clone());
    let text = render(&mut a, 120, 36);
    assert!(
        rows_of(&text).contains(&"   ✓ Allowed  Bash rm -rf target"),
        "{text}"
    );
    // A message after it settles the line for good, in a narrow pane too, the command wrapped
    // under the command.
    evs.push(ev(id, 7, EventKind::AgentText, json!({"text": "done"})));
    a.events.insert(id.into(), evs.clone());
    let text = render(&mut a, 24, 30);
    let rows = rows_of(&text);
    assert!(
        rows.contains(&" ✓ Allowed  Bash rm -rf") && rows.contains(&"            target"),
        "{text}"
    );
    // Denied: ripd's own message comes back as the tool's error. Any other failure says nothing
    // about the answer. (Fresh threads: the stored lines of an old one never change.)
    for (n, content, line) in [
        (1, "Denied by the user", "   ✕ Denied  Bash rm -rf target"),
        (2, "boom", "   ◆ Answered  Bash rm -rf target"),
    ] {
        let id = format!("7013aa1{n}-1");
        let (mut a, _l) = app();
        open(&mut a, &id, State::Running);
        evs[5] = ev(
            &id,
            6,
            EventKind::ToolResult,
            json!({"id": "tu1", "content": content, "is_error": true}),
        );
        a.events.insert(id, evs.clone());
        let text = render(&mut a, 120, 36);
        assert!(rows_of(&text).contains(&line), "{text}");
    }
}

#[test]
fn the_answer_given_here_is_shown_at_once_allowed_and_denied_in_different_colours() {
    use ratatui::style::Color;
    // The log says nothing of an answer (no result of the tool yet): what was sent is shown.
    let mut seen = vec![];
    for (allow, word, role) in [
        (true, "Allowed", theme::OK),
        (false, "Denied", theme::ERROR),
    ] {
        let (mut a, l) = app();
        let _rx = answering(l, json!({}));
        let id = "7014aa11-1";
        open(&mut a, id, State::AwaitingApproval);
        a.events
            .insert(id.into(), approval_log(id, "git push origin main"));
        a.key(key(KeyCode::Char(if allow { '1' } else { '3' })));
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let buf = theme::scoped(theme::Theme::Cyberpunk, || {
            term.draw(|f| a.draw(f)).unwrap();
            term.backend().buffer().clone()
        });
        let text: Vec<String> = (0..30u16)
            .map(|y| {
                (0..100u16)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect();
        let row = text
            .iter()
            .position(|r| r.contains(&format!("{word}  Bash git push origin main")))
            .unwrap_or_else(|| panic!("no {word} line\n{}", text.join("\n")));
        assert!(
            !text.iter().any(|r| r.contains("Approval needed")),
            "card is still up"
        );
        let x = text[row].find(word).unwrap();
        let x = text[row][..x].chars().count() as u16;
        let fg: Color = buf[(x, row as u16)].fg;
        assert_eq!(
            fg,
            theme::scoped(theme::Theme::Cyberpunk, || role.fg().fg.unwrap()),
            "{word}"
        );
        seen.push(fg);
    }
    assert_ne!(seen[0], seen[1]);
}

#[test]
fn the_card_counts_the_options_it_really_has() {
    // Claude offers four answers; the other agents two: the card counts what it really has.
    for (claude, count) in [(true, "4 Tell it what to do"), (false, "2 No")] {
        let (mut a, _l) = app();
        let id = "7015aa11-1";
        open(&mut a, id, State::AwaitingApproval);
        if !claude {
            a.threads[0].provider = rip_proto::Provider::Acp {
                command: vec!["grok".into()],
            };
        }
        a.events.insert(id.into(), approval_log(id, "cargo test"));
        let text = render(&mut a, 100, 30);
        assert!(text.contains("1 Yes") && text.contains(count), "{text}");
        assert!(claude || !text.contains("3 No"), "{text}");
        assert!(claude || !text.contains("Tell it what to do"), "{text}");
    }
}

/// Not a test: `RIP_SHOTS_DIR=dir cargo test shots -- --ignored` writes each scene as the cells of
/// a screen (`[char, fg, bg, bold, dim, italic]` per cell) for a script that draws them as an image.
#[test]
#[ignore]
fn shots() {
    let Some(dir) = std::env::var_os("RIP_SHOTS_DIR") else {
        return;
    };
    theme::set_mode("truecolor");
    let hex = |c: Color| match c {
        Color::Rgb(r, g, b) => Value::String(format!("#{r:02x}{g:02x}{b:02x}")),
        _ => Value::Null,
    };
    let dump = |a: &mut App, w: u16, h: u16, name: &str| {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<Vec<Value>> = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| {
                        let c = &buf[(x, y)];
                        let m = c.modifier;
                        json!([
                            c.symbol(),
                            hex(c.fg),
                            hex(c.bg),
                            i32::from(m.contains(ratatui::style::Modifier::BOLD)),
                            i32::from(m.contains(ratatui::style::Modifier::DIM)),
                            i32::from(m.contains(ratatui::style::Modifier::ITALIC))
                        ])
                    })
                    .collect()
            })
            .collect();
        let path = std::path::Path::new(&dir).join(format!("{name}-{w}.json"));
        std::fs::write(path, serde_json::to_string(&rows).unwrap()).unwrap();
    };
    for (w, h) in [(120, 40), (45, 30)] {
        let (mut a, _l) = app();
        a.t3 = vec![t3("a", None, true)];
        a.default_model = Some("claude-opus-4-7".into());
        a.menu = 1;
        a.hover = Some(Hit::Menu(2));
        dump(&mut a, w, h, "home");
        let (mut a, _l) = app();
        a.default_model = Some("claude-opus-4-7".into());
        a.anim = true;
        a.t = 1.85;
        dump(&mut a, w, h, "home-glitch");

        // A finished turn, then the next one running.
        let (mut a, _l) = app();
        a.default_model = Some("claude-opus-4-7".into());
        let id = "1200aa11-1";
        open(&mut a, id, State::Running);
        let mut evs = turn(id);
        evs[7] = ev(
            id,
            8,
            EventKind::AgentText,
            json!({"text": "All done. The **fix** is in `src/lib.rs`:\n\n- changed `a - b` to `a + b`\n- `cargo test` passes now\n\n```rust\nfn add(a: i32, b: i32) -> i32 { a + b }\n```"}),
        );
        evs.extend([
            evt(
                id,
                10,
                1_780_000_100_000,
                EventKind::UserMsg,
                json!({"text": "now run the whole suite and fix whatever breaks"}),
            ),
            call(id, 11, "Read", "src/lib.rs"),
            result(id, 12, 11, "x", false),
            call(id, 13, "Bash", "cargo test"),
        ]);
        a.events.insert(id.into(), evs);
        a.act
            .insert(id.into(), working("tool", Some("Bash: cargo test"), 80));
        a.live.entry(id.into()).or_default().push(
            "thinking",
            "The suite takes a minute, so I will wait for the result before touching anything else.",
        );
        a.tick = 3;
        a.net(Msg::Usage(
            id.into(),
            Box::new(rip_proto::Usage {
                provider: "claude".into(),
                cost_usd: 0.42,
                context_used: 46_000,
                context_window: Some(256_000),
                eco: Some(rip_proto::Eco {
                    wh_min: 2.0,
                    wh_max: 4.0,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        ));
        a.act.clear();
        a.net(Msg::Activity(
            id.into(),
            Some(Box::new(Activity {
                status: "tool".into(),
                detail: Some("Bash: cargo test".into()),
                since: 1_000,
                now: 81_000,
            })),
        ));
        a.net(Msg::Usage(
            id.into(),
            Box::new(rip_proto::Usage {
                provider: "claude".into(),
                cost_usd: 0.42,
                context_used: 58_300,
                context_window: Some(256_000),
                eco: Some(rip_proto::Eco {
                    wh_min: 2.0,
                    wh_max: 4.0,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        ));
        a.net(Msg::Limits(vec![
            limit("five_hour", 75.0, 4350, "allowed", false),
            limit("seven_day", 18.0, 200_000, "allowed", false),
        ]));
        dump(&mut a, w, h, "thread-running");
        a.hover = Some(Hit::Stop);
        a.scroll = 4;
        dump(&mut a, w, h, "thread-scrolled");

        let (mut a, _l) = app();
        let id = "1201aa11-1";
        open(&mut a, id, State::Idle);
        a.events.insert(id.into(), turn(id));
        a.focus = false;
        dump(&mut a, w, h, "thread-idle-unfocused");

        let (mut a, _l) = app();
        let id = "1202aa11-1";
        open(&mut a, id, State::AwaitingApproval);
        a.events.insert(
            id.into(),
            vec![
                ev(id, 1, EventKind::UserMsg, json!({"text": "remove the target dir"})),
                ev(
                    id,
                    2,
                    EventKind::ApprovalRequest,
                    json!({"request_id": "r", "tool_call": {"title": "Bash", "rawInput": {"command": "rm -rf target"}},
                           "options": [{"name": "Allow"}, {"name": "Deny"}]}),
                ),
                ev(
                    id,
                    3,
                    EventKind::ApprovalRequest,
                    json!({"request_id": "r2", "tool_call": {"title": "Bash", "rawInput": {"command": "cargo test --workspace"}},
                           "options": [{"name": "Allow"}, {"name": "Deny"}]}),
                ),
            ],
        );
        dump(&mut a, w, h, "thread-approval");

        let (mut a, _l) = app();
        // (`open_settings` asks ripd, which nobody answers here.)
        let values = settings::ROWS
            .iter()
            .map(|r| r.default.to_string())
            .collect();
        a.overlay = Some(Overlay::Settings(settings::Settings::new(values)));
        dump(&mut a, w, h, "settings");

        // Stage 19: the agent and model layer, a question card, the project-grouped list with
        // and without the archived tab, and a thread waiting for a usage limit to reset.
        let (mut a, l) = app();
        let _calls = answering(l, json!({"claude": true, "grok": true}));
        a.default_model = Some("claude-opus-4-7".into());
        open(&mut a, "3c3c3c3c-1", State::Idle);
        a.key(ctrl('p'));
        dump(&mut a, w, h, "model-layer");

        let (mut a, _l) = app();
        let id = "a5c0de01-1";
        open(&mut a, id, State::AwaitingApproval);
        let qs = json!([
            {"question": "How should I format the output of the report?", "header": "Format",
             "multiSelect": false, "options": [
                {"label": "Summary", "description": "Brief overview of the key points only"},
                {"label": "Detailed", "description": "Full explanation with examples and every edge case"},
                {"label": "Table", "description": "Rows and columns"}]},
            {"question": "Which sections?", "header": "Sections", "multiSelect": true, "options": [
                {"label": "Intro", "description": "Opening"}, {"label": "Outro", "description": "Closing"}]}
        ]);
        a.events.insert(
            id.into(),
            vec![
                ev(
                    id,
                    1,
                    EventKind::UserMsg,
                    json!({"text": "write the report"}),
                ),
                ev(
                    id,
                    2,
                    EventKind::ApprovalRequest,
                    json!({"request_id": "r", "tool_call": {"title": "AskUserQuestion",
                           "rawInput": {"questions": qs.clone()}}, "options": [], "questions": qs}),
                ),
            ],
        );
        dump(&mut a, w, h, "question-card");

        let (mut a, _l) = app();
        let at = |id: &str, project: &str, title: &str, archived: Option<i64>| Thread {
            project: project.into(),
            cwd: project.into(),
            title: Some(title.into()),
            archived_at: archived,
            ..thread(id, State::Idle)
        };
        for t in [
            at("aaaa0001-1", "/w/alpha", "fix the flaky test", None),
            at("bbbb0001-1", "/w/beta", "write the release notes", None),
            at("aaaa0002-1", "/w/alpha", "bump the dependencies", None),
            at("bbbb0002-1", "/w/beta", "old spike, archived", Some(1)),
        ] {
            a.upsert(t);
        }
        a.overlay = Some(Overlay::Picker(Picker::default()));
        dump(&mut a, w, h, "thread-list");
        a.overlay = Some(Overlay::Picker(Picker {
            archived: true,
            ..Picker::default()
        }));
        dump(&mut a, w, h, "thread-list-archived");

        let (mut a, _l) = app();
        let id = "7700ff77-5";
        let epoch = open(&mut a, id, State::Failed);
        a.events.insert(
            id.into(),
            vec![
                ev(
                    id,
                    1,
                    EventKind::UserMsg,
                    json!({"text": "refactor the parser"}),
                ),
                ev(
                    id,
                    2,
                    EventKind::Error,
                    json!({"message": "You've hit your limit · resets 14:40"}),
                ),
            ],
        );
        a.net(Msg::Resume(epoch, id.into(), Some(1_796_427_600), true));
        dump(&mut a, w, h, "limit-resume");
    }
    theme::set_mode("auto");
}

#[test]
fn a_thread_a_usage_limit_stopped_says_when_it_resumes() {
    let (mut a, _l) = app();
    let id = "7700ff77-5";
    let epoch = open(&mut a, id, State::Failed);
    let reset = 1_796_427_600;
    let at = super::chat::clock(reset * 1000).unwrap();
    a.net(Msg::Resume(epoch, id.into(), Some(reset), true));
    let text = render(&mut a, 60, 20);
    assert!(text.contains(&format!("limit — resumes at {at}")), "{text}");
    // ripd will not continue it by itself.
    a.net(Msg::Resume(epoch, id.into(), Some(reset), false));
    assert!(render(&mut a, 60, 20).contains(&format!("limit — resets at {at}")));
    // Another stream's message is ignored; the end of the wait clears the row.
    a.net(Msg::Resume(epoch + 1, id.into(), None, true));
    assert!(render(&mut a, 60, 20).contains("limit —"));
    a.net(Msg::Resume(epoch, id.into(), None, true));
    assert!(!render(&mut a, 60, 20).contains("limit —"));
}
