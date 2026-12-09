//! Pop-outs: when they open and when the TUI shows the thing itself, the commands the panes run,
//! the file of the last tool call, and what the drawer is asked against a recording Rex.

use super::*;
use crate::tui::{App, Conn, Overlay, Screen, drawer::fake::Fake};
use rip_proto::{Provider, Role, State, Thread};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

fn tmp(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "pop-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

/// A ripd that has no snapshots (the diff overlay opens all the same).
fn app(cwd: &Path) -> App {
    let dir = tmp("sock");
    let path = dir.join("s.sock");
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let reply = json!({"jsonrpc": "2.0", "id": m["id"], "result": []});
            let _ = writeln!(w, "{reply}");
        }
    });
    let mut a = App::new(conn);
    a.anim = false;
    a.cwd = cwd.to_string_lossy().into_owned();
    a.home = tmp("home");
    a
}

fn thread(id: &str, cwd: &Path) -> Thread {
    Thread {
        id: id.into(),
        project: "/p".into(),
        provider: Provider::Claude {
            permission_mode: None,
            model: None,
            effort: None,
        },
        cwd: cwd.to_string_lossy().into_owned(),
        state: State::Idle,
        provider_session: None,
        role: Role::Plain,
        worktree: None,
        imported_from: None,
        title: Some("fix the parser".into()),
        model: None,
        updated_at: 0,
        archived_at: None,
        created_by: None,
        agents_running: 0,
    }
}

fn open(a: &mut App, id: &str, cwd: &Path) {
    a.upsert(thread(id, cwd));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
}

fn call(seq: u64, name: &str, input: Value) -> Event {
    Event {
        thread: "t-1".into(),
        seq,
        ts: 0,
        kind: EventKind::ToolCall,
        payload: json!({"id": format!("c{seq}"), "name": name, "input": input}),
    }
}

fn env(width: u16) -> Env {
    Env {
        block: Some("block:abc-1".into()),
        width,
    }
}

#[test]
fn a_pop_out_opens_only_in_rex_wide_enough_and_local() {
    let ok = |block: Option<&str>, width, adhoc| {
        let e = Env {
            block: block.map(Into::into),
            width,
        };
        decide(&e, adhoc).map(str::to_string)
    };
    assert_eq!(ok(Some("block:a1"), 120, false), Ok("block:a1".to_string()));
    assert_eq!(ok(None, 120, false), Err(Why::NoRex));
    // Anything but a block id is not Rex.
    assert_eq!(ok(Some("a1"), 120, false), Err(Why::NoRex));
    // A phone is about 45 columns; 60 is the edge.
    assert_eq!(ok(Some("block:a1"), 45, false), Err(Why::Narrow));
    assert_eq!(ok(Some("block:a1"), 59, false), Err(Why::Narrow));
    assert!(ok(Some("block:a1"), 60, false).is_ok());
    assert_eq!(ok(Some("block:a1"), 120, true), Err(Why::Remote));
    // Outside Rex wins over everything else.
    assert_eq!(ok(None, 45, true), Err(Why::NoRex));
    // One line each, and none of them is empty.
    for w in [Why::NoRex, Why::Narrow, Why::Remote, Why::Elsewhere] {
        assert!(!w.say().is_empty() && !w.say().contains('\n'));
    }
}

/// A script with the marker, or without it.
fn fake_rx(dir: &Path, marker: bool) -> PathBuf {
    let rx = dir.join("rx");
    std::fs::write(
        &rx,
        format!(
            "#!/bin/sh\n{}exit 0\n",
            if marker { "# rx-jobs-v1\n" } else { "" }
        ),
    )
    .unwrap();
    std::fs::set_permissions(&rx, std::fs::Permissions::from_mode(0o755)).unwrap();
    rx
}

#[test]
fn an_rx_of_an_older_version_is_not_used() {
    let d = tmp("rx");
    assert!(is_current(&fake_rx(&d, true)));
    let old = tmp("rx-old");
    assert!(!is_current(&fake_rx(&old, false)));
    assert!(!is_current(&d.join("missing")));
    // The marker is in the script that ships.
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contrib/rex/rx");
    assert!(is_current(&shipped), "contrib/rex/rx lacks {MARK}");
}

#[test]
fn panes_run_one_quoted_command() {
    assert_eq!(
        pane_cmd("/bin/rip", None, &["view", "diff", "--thread", "t-1"]),
        "'/bin/rip' 'view' 'diff' '--thread' 't-1'"
    );
    assert_eq!(
        pane_cmd("/bin/rip", Some("mac mini"), &["tail", "a"]),
        "'/bin/rip' --host 'mac mini' 'tail' 'a'"
    );
    // A quote in a file name stays inside its word.
    assert_eq!(q("it's"), "'it'\\''s'");
    let out = std::process::Command::new("sh")
        .args(["-c", &format!("printf %s {}", q("it's a 'file'; $(x)"))])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "it's a 'file'; $(x)");
}

#[test]
fn the_slash_command_has_four_forms() {
    assert_eq!(parse(""), Some(Pop::Diff));
    assert_eq!(parse("diff"), Some(Pop::Diff));
    assert_eq!(parse("file"), Some(Pop::File(None)));
    assert_eq!(
        parse("file  src/a b.rs:7 "),
        Some(Pop::File(Some("src/a b.rs:7".into())))
    );
    assert_eq!(parse("thread"), Some(Pop::Thread));
    assert_eq!(parse("log"), Some(Pop::Tail));
    assert_eq!(parse("tail"), Some(Pop::Tail));
    assert_eq!(parse("diff now"), None);
    assert_eq!(parse("nope"), None);
}

#[test]
fn the_file_of_a_pop_out_is_the_newest_tool_call_that_names_a_file() {
    let d = tmp("files");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("src/a.rs"), "a").unwrap();
    std::fs::write(d.join("b.rs"), "b").unwrap();
    let evs = vec![
        call(1, "Edit", json!({"file_path": "src/a.rs"})),
        call(2, "Bash", json!({"command": "ls"})),
        call(3, "Read", json!({"file_path": "b.rs"})),
        // A directory (Grep) and a file that is gone are skipped.
        call(4, "Grep", json!({"pattern": "x", "path": "src"})),
        call(5, "Write", json!({"file_path": "gone.rs"})),
    ];
    assert_eq!(last_file(&evs, &d), Some(d.join("b.rs")));
    assert_eq!(last_file(&evs[..1], &d), Some(d.join("src/a.rs")));
    assert_eq!(last_file(&evs[1..2], &d), None);
    assert_eq!(last_file(&[], &d), None);
    // Absolute paths stay as they are.
    let abs = d.join("src/a.rs");
    let evs = [call(1, "Edit", json!({"file_path": abs.to_str().unwrap()}))];
    assert_eq!(last_file(&evs, Path::new("/elsewhere")), Some(abs));
}

#[test]
fn without_rex_the_tui_shows_the_diff_and_the_file_itself() {
    let d = tmp("fallback");
    std::fs::write(d.join("a.rs"), "fn a() {}\n").unwrap();
    let mut a = app(&d);
    let no_rex = Env {
        block: None,
        width: 120,
    };
    // Not in a thread: a line, nothing else.
    a.pop_with(Pop::Diff, &no_rex);
    assert!(
        a.overlay.is_none() && a.status.contains("open a thread"),
        "{}",
        a.status
    );

    open(&mut a, "t-1", &d);
    a.pop_with(Pop::Diff, &no_rex);
    assert!(matches!(a.overlay, Some(Overlay::Diff(_))));
    assert_eq!(a.status, Why::NoRex.say());
    a.overlay = None;

    // The same for a file named by the user, and for the one of the last tool call.
    a.pop_with(Pop::File(Some("a.rs:1".into())), &no_rex);
    assert!(matches!(&a.overlay, Some(Overlay::Viewer(v)) if v.text.contains("fn a()")));
    assert_eq!(a.status, Why::NoRex.say());
    a.overlay = None;
    a.events.insert(
        "t-1".into(),
        vec![call(1, "Edit", json!({"file_path": "a.rs"}))],
    );
    a.pop_with(Pop::File(None), &no_rex);
    assert!(matches!(&a.overlay, Some(Overlay::Viewer(v)) if v.title.ends_with("a.rs")));
    a.overlay = None;

    // No file to show, or one that does not exist: said, and nothing opens.
    a.events.clear();
    a.pop_with(Pop::File(None), &no_rex);
    assert!(
        a.overlay.is_none() && a.status.contains("no file"),
        "{}",
        a.status
    );
    a.pop_with(Pop::File(Some("missing.rs".into())), &no_rex);
    assert!(
        a.overlay.is_none() && a.status.contains("missing.rs"),
        "{}",
        a.status
    );

    // A thread has no other view than the one it is in.
    a.pop_with(Pop::Thread, &no_rex);
    assert!(a.overlay.is_none());
    assert_eq!(a.status, Why::NoRex.say());

    // A phone falls back the same way.
    a.overlay = None;
    a.pop_with(Pop::Diff, &env(45));
    assert!(matches!(a.overlay, Some(Overlay::Diff(_))));
    assert_eq!(a.status, Why::Narrow.say());
}

/// The Rex of a TUI that has its block `block:abc-1` in the window `main`, and the quiet window.
fn rex(a: &mut App) -> Arc<Fake> {
    let f = Arc::new(Fake::new(&[
        ("main", &[("block:abc-1", "rip")]),
        ("rip-jobs", &[("block:k0", "shell")]),
    ]));
    a.jobs.rex = f.clone();
    f
}

#[test]
fn the_drawer_is_asked_to_open_each_kind_beside_this_client() {
    let d = tmp("spawn");
    let mut a = app(&d);
    let f = rex(&mut a);
    open(&mut a, "t-1", &d);
    a.events.insert(
        "t-1".into(),
        vec![call(1, "Edit", json!({"file_path": "a.rs"}))],
    );
    std::fs::write(d.join("a.rs"), "x").unwrap();
    let e = env(120);
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_string_lossy();

    // The `rex run` of the last call: its label and its command (the words after `sh -c`).
    let run = |a: &mut App, p: Pop| {
        let before = f.calls().len();
        a.pop_with(p, &e);
        // Nothing is shown in the TUI when it goes to Rex.
        assert!(a.overlay.is_none() && a.status.is_empty(), "{}", a.status);
        let m = a.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        a.net(m);
        assert!(a.status.is_empty(), "{}", a.status);
        let call = f.calls()[before..]
            .iter()
            .find(|c| c.starts_with("run "))
            .cloned()
            .expect("rex run");
        // Beside the TUI's block, below it, a third of the window, in the thread's folder.
        for part in [
            "-b block:abc-1",
            "--split=below",
            "--ratio 35",
            &format!("-c {}", d.display()),
        ] {
            assert!(call.contains(part), "{part} in {call}");
        }
        let label = call
            .split("--label ")
            .nth(1)
            .unwrap()
            .split(" --json")
            .next()
            .unwrap()
            .to_string();
        let cmd = call.split(" -- sh -c ").nth(1).unwrap().to_string();
        (label, cmd)
    };
    let (label, cmd) = run(&mut a, Pop::Diff);
    assert_eq!(label, "drawer · diff");
    assert_eq!(cmd, format!("'{exe}' 'view' 'diff' '--thread' 't-1'"));

    let (label, cmd) = run(&mut a, Pop::File(Some("a.rs:3".into())));
    assert_eq!(label, "drawer · file · a.rs");
    assert_eq!(
        cmd,
        format!("'{exe}' 'view' 'file' '{}:3'", d.join("a.rs").display())
    );

    let (_, cmd) = run(&mut a, Pop::File(None));
    assert!(
        cmd.contains(&format!("'view' 'file' '{}'", d.join("a.rs").display())),
        "{cmd}"
    );

    // The popped thread reports this client's block, so its agent's commands land in this window.
    let (label, cmd) = run(&mut a, Pop::Thread);
    assert_eq!(label, "drawer · thread · fix the parser");
    assert_eq!(
        cmd,
        format!("env REX_BLOCK='block:abc-1' '{exe}' 'tui' '--thread' 't-1'")
    );

    let (label, cmd) = run(&mut a, Pop::Tail);
    assert_eq!(label, "drawer · log · fix the parser");
    assert_eq!(cmd, format!("'{exe}' 'tail' 't-1'"));

    // Five pop-outs, one split: each replaced the one before it.
    assert_eq!(f.blocks("main").len(), 2, "{:?}", f.blocks("main"));
    assert!(a.jobs.shown.is_some());
}

#[test]
fn a_drawer_that_fails_says_so_in_the_status_line() {
    let d = tmp("fail");
    let mut a = app(&d);
    // This TUI's block is in no window of the session.
    a.jobs.rex = Arc::new(Fake::new(&[("main", &[("block:other", "x")])]));
    open(&mut a, "t-1", &d);
    a.pop_with(Pop::Diff, &env(120));
    let m = a.rx.recv_timeout(Duration::from_secs(5)).unwrap();
    a.net(m);
    assert!(a.status.starts_with("drawer: "), "{}", a.status);
    assert_eq!(a.jobs.shown, None);
}
