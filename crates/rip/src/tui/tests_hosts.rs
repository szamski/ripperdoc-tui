//! Stage 20, many hosts in one TUI: one merged thread list, every call routed to the machine of
//! its thread, a host that goes away dimmed (never an error) and back on its own. The default
//! machine and the saved host are two fake ripd on unix sockets; the saved host's `Dial` is a
//! unix socket here instead of a WebSocket, which is the only thing that differs from a real one.

use super::{
    hosts::{Dial, Peer, key, scope_msg},
    tests_feel::{app, call, press, quiet, render, serving, typed},
    *,
};
use std::{
    os::unix::net::UnixListener,
    sync::atomic::{AtomicUsize, Ordering as AtomicOrdering},
};

/// A saved host named `name` that is reached through a fake ripd; it counts as up.
fn peer(a: &mut App, name: &str, f: impl Fn(&str, &Value) -> Value + Send + 'static) -> Receiver {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, AtomicOrdering::Relaxed);
    let path = std::env::temp_dir().join(format!("rh{}-{n}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let l = UnixListener::bind(&path).unwrap();
    let dial: Dial = Arc::new(move || Conn::open_at(&path));
    a.peers.push(Peer::new(name, dial));
    a.peers.last_mut().unwrap().up = true;
    serving(l, f)
}

type Receiver = mpsc::Receiver<(String, Value)>;

fn at(id: &str, project: &str, title: &str, updated: i64, state: State) -> Thread {
    Thread {
        project: project.into(),
        cwd: format!("{project}/src"),
        title: Some(title.into()),
        updated_at: updated,
        ..super::tests_feel::thread(id, state)
    }
}

/// What a saved host's stream delivers: its thread list, ids made keys.
fn list_of(a: &mut App, host: &str, list: Vec<Thread>) {
    let i = a.peers.iter().position(|p| p.name == host).unwrap();
    a.net(Msg::Host(i, Box::new(scope_msg(host, Msg::Snapshot(list)))));
}

fn ids(a: &App) -> Vec<&str> {
    a.threads.iter().map(|t| t.id.as_str()).collect()
}

/// Two machines: `local` has `l1` (older) and `l2`, `mini` has `m1` between them.
fn world() -> (App, Receiver, Receiver) {
    let (mut a, l) = app();
    let local = serving(l, |m, _| match m {
        "agents.installed" => json!({"claude": true, "grok": true}),
        "search" => json!([]),
        _ => json!({}),
    });
    let mini = peer(&mut a, "mini", |m, p| match m {
        "agents.installed" => json!({"claude": true, "grok": true}),
        "thread.create" => serde_json::to_value(at(
            "new1",
            p["cwd"].as_str().unwrap(),
            "fresh",
            900,
            State::Idle,
        ))
        .unwrap(),
        "thread.fork" => {
            serde_json::to_value(at("f1", "/srv/app", "forked", 950, State::Idle)).unwrap()
        }
        "search" => json!([{"thread_id": "m1", "title": "remote hit", "cwd": "/srv/app",
                            "snippet": "needle on mini", "ts": 1, "score": 9.0, "seq": 3,
                            "role": "user"}]),
        _ => json!({}),
    });
    a.net(Msg::Snapshot(vec![
        at("l1", "/w/alpha", "alpha old", 100, State::Idle),
        at("l2", "/w/alpha", "alpha new", 500, State::Idle),
    ]));
    list_of(
        &mut a,
        "mini",
        vec![at("m1", "/srv/app", "app on mini", 300, State::Idle)],
    );
    (a, local, mini)
}

fn row<'a>(text: &'a str, needle: &str) -> &'a str {
    text.lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?} in\n{text}"))
}

#[test]
fn one_list_newest_first_with_the_host_of_each_row() {
    let (mut a, _l, _m) = world();
    assert_eq!(ids(&a), ["l2", "mini/m1", "l1"]);
    a.open_picker();
    let wide = render(&mut a, 120, 30);
    let pos = |n: &str| {
        wide.find(n)
            .unwrap_or_else(|| panic!("{n} missing in\n{wide}"))
    };
    assert!(pos("alpha new") < pos("app on mini"), "{wide}");
    // One flat list: no project header rows, the host is not a group.
    assert!(!wide.contains('┄'), "{wide}");
    // Every row has a meta line at this width: project, agent, state, then the machine; only
    // the saved host's row carries the tag (` ◇ mini `).
    assert!(
        row(&wide, "app / claude / idle").contains(" ◇ mini "),
        "{wide}"
    );
    assert!(!wide.contains('@'), "{wide}");
    assert!(wide.contains("alpha / claude / idle · local"), "{wide}");

    // At 45 columns only the selected row has a meta line, and the host is in it.
    press(&mut a, KeyCode::Down);
    let narrow = render(&mut a, 45, 24);
    assert!(!row(&narrow, "app on mini").contains("◇ mini"), "{narrow}");
    assert!(
        row(&narrow, "app / claude / idle").contains(" ◇ mini "),
        "{narrow}"
    );
    assert!(!narrow.contains("· local"), "{narrow}");
    for l in narrow.lines() {
        assert!(l.chars().count() <= 45, "{l}");
    }
}

#[test]
fn with_no_saved_hosts_nothing_shows() {
    let (mut a, _l) = app();
    a.net(Msg::Snapshot(vec![at(
        "l1",
        "/w/alpha",
        "solo",
        1,
        State::Idle,
    )]));
    a.open_picker();
    let text = render(&mut a, 120, 24);
    assert!(!text.contains('@') && !text.contains("local") && !text.contains("offline"));
    assert!(a.badge("l1").is_none() && a.down_hosts().is_empty());
}

#[test]
fn a_host_that_goes_away_is_dimmed_and_comes_back_without_a_popup() {
    let (mut a, _l, _m) = world();
    a.net(Msg::Thread(Box::new(at(
        "l3",
        "/w/beta",
        "needs me",
        50,
        State::AwaitingApproval,
    ))));
    a.net(Msg::Host(
        0,
        Box::new(scope_msg(
            "mini",
            Msg::Thread(Box::new(at(
                "m2",
                "/srv/app",
                "mini asks",
                400,
                State::AwaitingApproval,
            ))),
        )),
    ));
    assert_eq!(a.needing().len(), 2, "the chip spans hosts");
    assert!(render(&mut a, 120, 24).contains("2 need you"));

    a.net(Msg::Host(0, Box::new(Msg::Down)));
    assert!(a.status.is_empty() && a.overlay.is_none(), "{}", a.status);
    assert!(a.offline("mini/m1") && !a.offline("l1"));
    // Its rows stay, with an `offline` meta; what it asked cannot be answered, so it is not counted.
    assert_eq!(ids(&a).len(), 5);
    assert_eq!(a.needing().len(), 1);
    let home = render(&mut a, 120, 24);
    assert!(
        home.contains("○ mini offline") && home.contains("1 needs you"),
        "{home}"
    );
    // The chip also fits the flat card of a phone (45 columns) and the 44-column one.
    for w in [44, 45] {
        let small = render(&mut a, w, 30);
        assert!(small.contains("○ mini offline"), "{w}: {small}");
    }
    a.open_picker();
    let wide = render(&mut a, 120, 30);
    assert!(
        row(&wide, "app / claude / idle / offline").contains(" ◇ mini "),
        "{wide}"
    );
    assert!(wide.contains("alpha new"), "the other host is untouched");
    // A call for its thread says so in the status line and goes nowhere.
    a.overlay = None;
    a.open_thread("mini/m1".into());
    a.input = "hello".into();
    a.send_with(false);
    a.run_job();
    assert!(a.status.contains("mini is offline"), "{}", a.status);
    assert!(render(&mut a, 120, 24).contains("reconnecting"));

    // It is back: its stream lists its threads again (one is new) and the row is whole.
    list_of(
        &mut a,
        "mini",
        vec![
            at("m1", "/srv/app", "app on mini", 300, State::Idle),
            at("m3", "/srv/app", "came later", 700, State::Idle),
        ],
    );
    assert!(!a.offline("mini/m1") && a.down_hosts().is_empty());
    assert_eq!(ids(&a), ["mini/m3", "l2", "mini/m1", "l1", "l3"].map(|s| s));
    a.go_home();
    a.open_picker();
    let back = render(&mut a, 120, 30);
    assert!(
        !back.contains("offline") && back.contains("came later"),
        "{back}"
    );
}

#[test]
fn messages_approvals_and_the_rest_go_to_the_machine_of_their_thread() {
    let (mut a, local, mini) = world();
    // The open thread's stream is not under test: mark it as running so none is started.
    let sub = |a: &mut App, id: &str| {
        a.sub = Some(Sub {
            thread: id.into(),
            epoch: 1,
            stream: Stream {
                stop: Arc::default(),
                open: Arc::default(),
            },
        });
        a.open_thread(id.into());
    };
    sub(&mut a, "mini/m1");
    a.input = "hello mini".into();
    a.send_with(false);
    a.run_job();
    let (m, p) = call(&mini);
    assert_eq!(
        (m.as_str(), p["thread"].as_str(), p["text"].as_str()),
        ("thread.send", Some("m1"), Some("hello mini"))
    );
    assert!(quiet(&local), "nothing for the other machine");

    // Steering, the stop and the queue are the same route.
    a.input = "now this".into();
    a.send_with(true);
    a.run_job();
    let (m, p) = call(&mini);
    assert_eq!(
        (m.as_str(), p["mode"].as_str()),
        ("thread.send", Some("steer"))
    );
    a.interrupt();
    assert_eq!(call(&mini).0, "thread.interrupt");

    // An approval of the saved host's thread is answered there, with the id it knows.
    a.events.insert(
        "mini/m1".into(),
        vec![super::tests_feel::ev(
            "mini/m1",
            1,
            EventKind::ApprovalRequest,
            json!({"request_id": "r1", "tool_call": {"title": "Bash", "rawInput": {"command": "ls"}}}),
        )],
    );
    press(&mut a, KeyCode::Char('1'));
    let (m, p) = call(&mini);
    assert_eq!(m, "approval.respond");
    assert_eq!(
        (p["thread"].as_str(), p["request_id"].as_str()),
        (Some("m1"), Some("r1"))
    );
    assert!(a.answered.contains_key(&("mini/m1".to_string(), 1)));
    assert!(quiet(&local));

    // /fork makes a thread on that machine: its key says where.
    a.fork_thread(None);
    assert_eq!(call(&mini).0, "thread.fork");
    assert_eq!(a.current.as_deref(), Some("mini/f1"));
    // ctrl+a / delete in the picker: the same.
    a.upsert(at("mini/f1", "/srv/app", "forked", 950, State::Idle));
    assert!(a.delete_thread("mini/f1", false).is_none());
    let (m, p) = call(&mini);
    assert_eq!(
        (m.as_str(), p["thread"].as_str()),
        ("thread.delete", Some("f1"))
    );
    assert!(a.threads.iter().all(|t| t.id != "mini/f1"));

    // The local one is still the local one: its id goes bare, to the local socket.
    sub(&mut a, "l2");
    a.input = "hello local".into();
    a.send_with(false);
    a.run_job();
    let (m, p) = call(&local);
    assert_eq!(
        (m.as_str(), p["thread"].as_str()),
        ("thread.send", Some("l2"))
    );
    assert!(quiet(&mini));

    // /search asks everyone and merges: the best hit first, with a key to open.
    a.open_search("needle");
    assert_eq!(call(&local).0, "search");
    assert_eq!(call(&mini).0, "search");
    match &a.overlay {
        Some(Overlay::Rows(r)) => assert_eq!(r.items[0].thread, "mini/m1"),
        _ => panic!("no search list: {}", a.status),
    }
}

#[test]
fn the_host_row_sends_thread_create_to_the_chosen_machine() {
    let (mut a, local, mini) = world();
    assert_eq!(a.new_place().0, None);
    a.open_model();
    assert_eq!(call(&local).0, "agents.installed");
    let layer = render(&mut a, 100, 30);
    assert!(layer.contains("Host") && layer.contains("local"), "{layer}");
    // Agent, Model, Effort, Mode, Worktree, then Host: → picks `mini`, and Dir appears.
    for _ in 0..5 {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Right);
    let layer = render(&mut a, 100, 30);
    assert!(
        layer.contains("mini") && layer.contains("Dir") && layer.contains("mini."),
        "{layer}"
    );
    press(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none());
    // The folder is a saved host's own: this machine's cwd is not canonicalized or used.
    assert_eq!(a.new_place().0, Some(0));
    assert_eq!(a.new_place().1, "/srv/app/src");
    assert_ne!(a.cwd, "/srv/app/src");
    let home = render(&mut a, 100, 30);
    assert!(
        home.contains("@mini") && home.contains("/srv/app/src"),
        "{home}"
    );

    typed(&mut a, "build it");
    press(&mut a, KeyCode::Enter);
    let (m, p) = call(&mini);
    assert_eq!(m, "thread.create");
    assert_eq!(
        (p["cwd"].as_str(), p["prompt"].as_str()),
        (Some("/srv/app/src"), Some("build it"))
    );
    assert!(quiet(&local));
    assert_eq!(
        (a.screen, a.current.as_deref()),
        (Screen::Thread, Some("mini/new1"))
    );
    assert!(a.threads.iter().any(|t| t.id == "mini/new1"));

    // Back to this machine: the Host row again, and the next one is local.
    a.go_home();
    a.open_model();
    let _ = call(&mini); // agents.installed asks the machine new threads go to
    for _ in 0..5 {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Left);
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.new_place(), (None, a.cwd.clone()));
}

#[test]
fn an_offline_host_cannot_be_picked_for_a_new_thread() {
    let (mut a, _l, mini) = world();
    a.net(Msg::Host(0, Box::new(Msg::Down)));
    a.open_model();
    for _ in 0..5 {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Right);
    let layer = render(&mut a, 100, 30);
    assert!(layer.contains("local") && !layer.contains("Dir"), "{layer}");
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.new_place(), (None, a.cwd.clone()));
    assert!(quiet(&mini));
}

#[test]
fn a_thread_flag_names_the_host_it_is_on() {
    let (mut a, _l) = app();
    let listed = vec![
        at("abc111", "/p", "one", 1, State::Idle),
        at("abd222", "/p", "two", 2, State::Idle),
    ];
    let answers = listed.clone();
    let _m = peer(&mut a, "mini", move |m, _| match m {
        "thread.list" => serde_json::to_value(&answers).unwrap(),
        _ => json!({}),
    });
    a.sub = Some(Sub {
        thread: "mini/abd222".into(),
        epoch: 1,
        stream: Stream {
            stop: Arc::default(),
            open: Arc::default(),
        },
    });
    a.open_flag("mini/abd");
    assert_eq!(a.current.as_deref(), Some("mini/abd222"));
    a.open_flag("mini/ab");
    assert!(a.status.contains("matches several"), "{}", a.status);
    a.open_flag("mini/zzz");
    assert!(a.status.contains("no thread matches"), "{}", a.status);
}

#[test]
fn the_host_of_a_key_is_told_apart_from_a_path_like_id() {
    let (a, _l, _m) = world();
    assert_eq!(a.unscope("mini/abc"), (Some(0), "abc"));
    assert_eq!(a.unscope("abc"), (None, "abc"));
    // A prefix that is no saved host is just part of an id.
    assert_eq!(a.unscope("other/abc"), (None, "other/abc"));
    assert_eq!(key("", "abc"), "abc");
    assert_eq!(hosts::short("mini/0123456789"), "01234567");
    let mut p = json!({"thread": "mini/abc", "x": 1});
    assert_eq!(a.unscope_params(&mut p), Some(0));
    assert_eq!(p["thread"], "abc");
}

#[test]
fn a_peer_stream_keys_its_threads_and_reconnects_on_its_own() {
    use std::io::{BufRead, BufReader, Write};
    let path = std::env::temp_dir().join(format!("rh-stream-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let l = UnixListener::bind(&path).unwrap();
    // Two lives of the same ripd: the first dies after one list, the second has another.
    std::thread::spawn(move || {
        for round in 0..2 {
            let (s, _) = l.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            let m: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(m["method"], "threads.subscribe");
            let list = if round == 0 {
                vec![at("m1", "/srv/app", "one", 1, State::Idle)]
            } else {
                vec![
                    at("m1", "/srv/app", "one", 1, State::Idle),
                    at("m9", "/srv/app", "later", 9, State::Idle),
                ]
            };
            let reply = json!({"jsonrpc": "2.0", "id": m["id"], "result": list});
            writeln!(w, "{reply}").unwrap();
        }
    });
    let (tx, rx) = mpsc::channel();
    let dial: Dial = Arc::new(move || Conn::open_at(&path));
    let stream = threads_stream(tx, dial, Some((4, "mini".into())));
    let mut seen = vec![];
    while seen.len() < 4 {
        let Ok(Msg::Host(4, m)) = rx.recv_timeout(Duration::from_secs(5)) else {
            panic!("no message from the stream: {seen:?}");
        };
        seen.push(match *m {
            Msg::Snapshot(l) => format!(
                "list {}",
                l.iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Msg::Down => "down".into(),
            _ => "other".into(),
        });
        if seen.last().is_some_and(|s| s.contains("m9")) {
            break;
        }
    }
    stream.stop();
    assert_eq!(seen.first().unwrap(), "list mini/m1");
    assert!(seen.contains(&"down".to_string()), "{seen:?}");
    assert_eq!(seen.last().unwrap(), "list mini/m1,mini/m9");
}

#[test]
fn claude_names_the_machine_the_command_has_to_run_on() {
    let (mut a, _local, _mini) = world();
    for (id, session) in [("l2", "aaaa"), ("mini/m1", "bbbb")] {
        a.threads
            .iter_mut()
            .find(|t| t.id == id)
            .unwrap()
            .provider_session = Some(session.into());
    }
    a.open_thread("mini/m1".into());
    typed(&mut a, "/claude");
    press(&mut a, KeyCode::Enter);
    assert_eq!(
        a.status,
        "on mini: cd '/srv/app/src' && claude --resume bbbb - copied"
    );
    // A thread of this machine needs no prefix.
    a.open_thread("l2".into());
    typed(&mut a, "/claude");
    press(&mut a, KeyCode::Enter);
    assert_eq!(
        a.status,
        "cd '/w/alpha/src' && claude --resume aaaa - copied"
    );
}
