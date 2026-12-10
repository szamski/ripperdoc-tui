//! The resume list of Stage 19D: one flat list that names each thread's project, archived ones a tab away, archive
//! and delete from the keyboard, and the mark of a thread an agent made.

use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{KeyEvent, KeyModifiers},
};
use rip_proto::State;
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    sync::{atomic::Ordering, mpsc},
};

const SIZES: [u16; 2] = [45, 120];

fn app() -> (App, UnixListener) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "rl{}-{}.sock",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.home = std::env::temp_dir().join(format!("rl-home-{}", std::process::id()));
    (a, l)
}

fn thread(id: &str, project: &str, title: &str) -> Thread {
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
        updated_at: 0,
        archived_at: None,
        created_by: None,
        agents_running: 0,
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

fn press(a: &mut App, code: KeyCode, mods: KeyModifiers) {
    a.key(KeyEvent::new(code, mods));
}

fn ctrl(a: &mut App, c: char) {
    press(a, KeyCode::Char(c), KeyModifiers::CONTROL);
}

/// Answers every call on the app's connection with `result`; the receiver sees (method, params).
fn answering(l: UnixListener, result: Value) -> mpsc::Receiver<(String, Value)> {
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

fn picker(a: &mut App) {
    a.overlay = Some(Overlay::Picker(Picker::default()));
}

fn four(a: &mut App) {
    a.upsert(thread("aaaa0001-1", "/w/alpha", "alpha one"));
    a.upsert(thread("bbbb0001-1", "/w/beta", "beta one"));
    a.upsert(thread("aaaa0002-1", "/w/alpha", "alpha two"));
    a.upsert(Thread {
        archived_at: Some(1),
        ..thread("bbbb0002-1", "/w/beta", "beta old")
    });
}

#[test]
fn the_picker_is_one_flat_list_that_names_each_threads_project_and_hides_the_archived() {
    let (mut a, _l) = app();
    four(&mut a);
    picker(&mut a);
    for w in SIZES {
        let text = render(&mut a, w, 24);
        let at = |s: &str| {
            text.find(s)
                .unwrap_or_else(|| panic!("{w} cols: no {s:?}\n{text}"))
        };
        // The order of the list (no updates here: the order they came in), not alpha's then beta's.
        let order = ["alpha one", "beta one", "alpha two"];
        assert!(
            order.windows(2).all(|p| at(p[0]) < at(p[1])),
            "{w} cols:\n{text}"
        );
        // No project header rows; the selected row's meta line names the project.
        assert!(
            !text.contains("alpha (") && !text.contains("┄"),
            "{w} cols:\n{text}"
        );
        assert!(text.contains("alpha / claude / idle"), "{w} cols:\n{text}");
        assert!(!text.contains("beta old"), "{w} cols:\n{text}");
        assert!(
            text.contains("3 sessions") && text.contains("1 archived"),
            "{w}:\n{text}"
        );
    }
}

#[test]
fn tab_shows_the_archived_threads_and_tab_again_hides_them() {
    let (mut a, _l) = app();
    four(&mut a);
    picker(&mut a);
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    for w in SIZES {
        let text = render(&mut a, w, 24);
        assert!(text.contains("beta old"), "{w} cols:\n{text}");
        assert!(text.contains("archived"), "{w} cols:\n{text}");
    }
    // The filter still applies, and the selection stays on a row.
    for c in "old".chars() {
        press(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("closed")
    };
    assert_eq!(a.picked_in(p).len(), 1);
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("closed")
    };
    assert!(a.picked_in(p).is_empty());
    assert!(render(&mut a, 45, 24).contains("no matching sessions"));
}

#[test]
fn ctrl_a_archives_or_restores_the_selected_thread() {
    let (mut a, l) = app();
    four(&mut a);
    picker(&mut a);
    // ripd answers with the thread as it is now.
    let archived = Thread {
        archived_at: Some(5),
        ..thread("aaaa0001-1", "/w/alpha", "alpha one")
    };
    let rx = answering(l, serde_json::to_value(&archived).unwrap());
    ctrl(&mut a, 'a');
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
        ("thread.archive".into(), json!({"thread": "aaaa0001-1"}))
    );
    let text = render(&mut a, 120, 24);
    assert!(
        !text.contains("alpha one") && text.contains("alpha two"),
        "{text}"
    );
    // With the archive shown the same key restores.
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    let sel = a
        .picked_in(&Picker {
            archived: true,
            ..Picker::default()
        })
        .iter()
        .position(|t| t.id == "aaaa0001-1")
        .unwrap();
    let Some(Overlay::Picker(p)) = &mut a.overlay else {
        panic!("closed")
    };
    p.sel = sel;
    ctrl(&mut a, 'a');
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .0,
        "thread.unarchive"
    );
}

#[test]
fn ctrl_d_asks_and_only_a_y_deletes() {
    let (mut a, l) = app();
    four(&mut a);
    picker(&mut a);
    let rx = answering(
        l,
        json!({"thread": "aaaa0001-1", "worktree": "none", "branch": "none"}),
    );
    ctrl(&mut a, 'd');
    for w in SIZES {
        let text = render(&mut a, w, 24);
        assert!(
            text.contains("delete") && text.contains("y / N"),
            "{w} cols:\n{text}"
        );
    }
    // Anything but y is a no; nothing was asked of ripd and the picker is still open.
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(rx.try_recv().is_err());
    assert!(matches!(&a.overlay, Some(Overlay::Picker(p)) if p.confirm.is_none()));
    assert!(render(&mut a, 120, 24).contains("alpha one"));

    ctrl(&mut a, 'd');
    press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
        (
            "thread.delete".into(),
            json!({"thread": "aaaa0001-1", "force": false})
        )
    );
    for w in SIZES {
        let text = render(&mut a, w, 24);
        assert!(
            !text.contains("alpha one") && text.contains("alpha two"),
            "{w}:\n{text}"
        );
    }
}

#[test]
fn a_worktree_with_ignored_files_asks_again_and_a_yes_forces_it() {
    let (mut a, l) = app();
    four(&mut a);
    picker(&mut a);
    // A fake ripd: the first delete needs `force`, the forced one goes through.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let forced = m["params"]["force"] == json!(true);
            let _ = tx.send((
                m["method"].as_str().unwrap().to_string(),
                m["params"].clone(),
            ));
            let reply = if forced {
                json!({"jsonrpc": "2.0", "id": m["id"], "result": {"thread": "aaaa0001-1", "worktree": "removed", "branch": "kept"}})
            } else {
                json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": rip_proto::CODE_NEEDS_FORCE, "message": "812 ignored files (target/, node_modules/…) will be deleted"}})
            };
            let _ = writeln!(w, "{reply}");
        }
    });
    ctrl(&mut a, 'd');
    press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .1,
        json!({"thread": "aaaa0001-1", "force": false})
    );
    for w in SIZES {
        let text = render(&mut a, w, 24);
        assert!(
            text.contains("812 ignored files") && text.contains("y / N"),
            "{w}:\n{text}"
        );
    }
    assert!(a.threads.iter().any(|t| t.id == "aaaa0001-1"));
    // Anything but y keeps everything.
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(rx.try_recv().is_err());
    assert!(a.threads.iter().any(|t| t.id == "aaaa0001-1"));
    // Again, and this time the yes forces it.
    ctrl(&mut a, 'd');
    press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    let sent: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        sent.last().unwrap().1,
        json!({"thread": "aaaa0001-1", "force": true})
    );
    assert!(!a.threads.iter().any(|t| t.id == "aaaa0001-1"));
}

#[test]
fn a_thread_deleted_elsewhere_leaves_the_list_and_the_screen() {
    let (mut a, _l) = app();
    four(&mut a);
    a.sub = Some(Sub {
        thread: "aaaa0001-1".into(),
        epoch: 1,
        stream: Stream {
            stop: Arc::default(),
            open: Arc::default(),
        },
    });
    a.open_thread("aaaa0001-1".into());
    assert_eq!(a.screen, Screen::Thread);
    a.net(Msg::Removed("aaaa0001-1".into()));
    assert_eq!(a.screen, Screen::Home);
    assert!(a.threads.iter().all(|t| t.id != "aaaa0001-1"));
    assert_eq!(a.threads.len(), 3);
}

#[test]
fn a_thread_an_agent_made_says_who_made_it() {
    let (mut a, _l) = app();
    a.upsert(thread("pppp0001-1", "/w/alpha", "parent job"));
    a.upsert(Thread {
        created_by: Some("pppp0001-1".into()),
        ..thread("cccc0001-1", "/w/alpha", "child job")
    });
    picker(&mut a);
    // The arrow marks the row everywhere; the name of the creator needs a wide terminal.
    let narrow = render(&mut a, 45, 24);
    let row = narrow.lines().find(|l| l.contains("child job")).unwrap();
    assert!(row.contains('↳') && !row.contains("from"), "{narrow}");
    let wide = render(&mut a, 120, 24);
    assert!(wide.contains("from parent job"), "{wide}");

    // The open thread: the header is the design's (brand and counts), the creator is the picker's.
    a.sub = Some(Sub {
        thread: "cccc0001-1".into(),
        epoch: 1,
        stream: Stream {
            stop: Arc::default(),
            open: Arc::default(),
        },
    });
    a.open_thread("cccc0001-1".into());
    let text = render(&mut a, 120, 24);
    assert!(!text.contains("from parent job"), "{text}");
}
