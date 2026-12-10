//! Stage 20, how the TUI feels: approvals answered by digits and arrows, Esc and ctrl+c that never
//! lose work, drafts, history, the layers of `/undo` `/fork` `/search` `/queue` `/help`, the
//! clipboard, the prompt editor and the jumps between turns.

use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
};
use rip_proto::{Attached, Queued};
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    sync::atomic::AtomicUsize,
};

pub(super) fn app() -> (App, UnixListener) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("rf{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.cwd = "/usr/local/src/ripperdoc-tui".into();
    // Never the developer's own config, history or clipboard images.
    a.home = std::env::temp_dir().join(format!("rf-home-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&a.home);
    std::fs::create_dir_all(&a.home).unwrap();
    (a, l)
}

pub(super) use super::screens::titled as thread;

pub(super) fn open(a: &mut App, id: &str, state: State) {
    a.upsert(thread(id, state));
    a.open_thread(id.into());
}

pub(super) fn ev(thread: &str, seq: u64, kind: EventKind, payload: Value) -> Event {
    Event {
        thread: thread.into(),
        seq,
        ts: 0,
        kind,
        payload,
    }
}

/// `n` approval requests `r1..` for the thread.
pub(super) fn requests(a: &mut App, id: &str, cmds: &[&str]) {
    let evs = cmds
        .iter()
        .enumerate()
        .map(|(i, c)| {
            ev(
                id,
                i as u64 + 1,
                EventKind::ApprovalRequest,
                json!({"request_id": format!("r{}", i + 1),
                       "tool_call": {"title": "Bash", "rawInput": {"command": c}}}),
            )
        })
        .collect();
    a.events.insert(id.into(), evs);
}

/// The user's messages `q1..` of a thread, each answered.
fn turns(a: &mut App, id: &str, n: u64) {
    let mut evs = vec![];
    for i in 1..=n {
        let seq = 2 * i - 1;
        evs.push(ev(
            id,
            seq,
            EventKind::UserMsg,
            json!({"text": format!("q{i}")}),
        ));
        evs.push(ev(
            id,
            seq + 1,
            EventKind::AgentText,
            json!({"text": format!("answer {i}\n\nmore")}),
        ));
    }
    a.events.insert(id.into(), evs);
}

/// A fake ripd: every call is told to the receiver and answered by `f`.
pub(super) fn serving(
    l: UnixListener,
    f: impl Fn(&str, &Value) -> Value + Send + 'static,
) -> mpsc::Receiver<(String, Value)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let method = m["method"].as_str().unwrap().to_string();
            let result = f(&method, &m["params"]);
            let _ = tx.send((method, m["params"].clone()));
            let _ = writeln!(
                w,
                "{}",
                json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
            );
        }
    });
    rx
}

pub(super) fn call(rx: &mpsc::Receiver<(String, Value)>) -> (String, Value) {
    rx.recv_timeout(Duration::from_secs(2)).expect("no call")
}

pub(super) fn press(a: &mut App, code: KeyCode) {
    a.key(KeyEvent::new(code, KeyModifiers::NONE));
}

pub(super) fn ctrl(a: &mut App, c: char) {
    a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
}

fn ctrl_shift(a: &mut App, code: KeyCode) {
    a.key(KeyEvent::new(
        code,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
}

pub(super) fn typed(a: &mut App, s: &str) {
    for c in s.chars() {
        press(a, KeyCode::Char(c));
    }
}

pub(super) fn render(a: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn foot(a: &mut App, w: u16, h: u16) -> String {
    render(a, w, h).lines().last().unwrap().to_string()
}

pub(super) fn quiet(rx: &mpsc::Receiver<(String, Value)>) -> bool {
    rx.recv_timeout(Duration::from_millis(150)).is_err()
}

// ---- I1: approvals ----------------------------------------------------------------------

#[test]
fn digits_and_arrows_answer_an_approval_and_a_letter_never_does() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "f100aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    requests(&mut a, id, &["ls", "pwd"]);
    // Letters (the old answers) start the reason of a deny; nothing is sent.
    for c in ['a', 'd', 'y'] {
        typed(&mut a, &c.to_string());
        assert_eq!(
            (a.choice, a.input.as_str()),
            (Some(Choice::Reason), &*c.to_string())
        );
        press(&mut a, KeyCode::Esc);
        assert!(a.choice.is_none() && a.input.is_empty());
    }
    assert!(quiet(&rx));
    // The arrows move over the options (no wrap), Enter answers the one they are on.
    press(&mut a, KeyCode::Up);
    assert_eq!(a.opt, 0);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Down);
    assert_eq!(a.opt, 2);
    assert!(quiet(&rx), "moving answers nothing");
    press(&mut a, KeyCode::Enter);
    let (m, p) = call(&rx);
    assert_eq!(m, "approval.respond");
    assert_eq!(
        (p["request_id"].as_str(), p["decision"].as_str()),
        (Some("r1"), Some("deny"))
    );
    // The next request starts on the first option again; 1 allows at once.
    assert_eq!(a.opt, 0);
    typed(&mut a, "1");
    let (_, p) = call(&rx);
    assert_eq!(
        (p["request_id"].as_str(), p["decision"].as_str()),
        (Some("r2"), Some("allow"))
    );
    // 2 asks first (the rule is on screen), 4 starts the reason, 3 denies.
    a.answered.clear();
    typed(&mut a, "2");
    assert_eq!(a.choice, Some(Choice::Always));
    press(&mut a, KeyCode::Esc);
    typed(&mut a, "4");
    assert_eq!(a.choice, Some(Choice::Reason));
    press(&mut a, KeyCode::Esc);
    assert!(quiet(&rx));
    typed(&mut a, "3");
    assert_eq!(call(&rx).1["decision"], "deny");
}

#[test]
fn without_the_claude_adapter_there_are_two_options_and_other_keys_are_text() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "f100aa11-2";
    open(&mut a, id, State::AwaitingApproval);
    a.threads[0].provider = Provider::Acp {
        command: vec!["grok".into()],
    };
    requests(&mut a, id, &["ls"]);
    assert_eq!(a.opts(), [Opt::Allow, Opt::Deny]);
    typed(&mut a, "3");
    typed(&mut a, "x");
    assert_eq!((a.input.as_str(), a.choice), ("3x", None));
    assert!(quiet(&rx));
    a.input.clear();
    typed(&mut a, "2");
    assert_eq!(call(&rx).1["decision"], "deny");
}

#[test]
fn a_tap_on_an_option_answers_like_its_digit() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "f100aa11-3";
    open(&mut a, id, State::AwaitingApproval);
    requests(&mut a, id, &["ls"]);
    let text = render(&mut a, 80, 24);
    assert!(text.contains("1 Yes") && text.contains("3 No"), "{text}");
    // Each option is a target of its own: the tap on `3 No` answers it.
    let row = text.lines().position(|l| l.contains("3 No")).unwrap();
    let col = text.lines().nth(row).unwrap().find("3 No").unwrap();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col as u16 + 1,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(call(&rx).1["decision"], "deny");
}

// ---- I2, I3: Esc and ctrl+c ---------------------------------------------------------------

#[test]
fn esc_stops_nothing_while_an_approval_waits() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "f200aa11-1";
    open(&mut a, id, State::AwaitingApproval);
    requests(&mut a, id, &["ls"]);
    press(&mut a, KeyCode::Esc);
    press(&mut a, KeyCode::Esc);
    assert!(a.armed.is_none() && a.screen == Screen::Thread);
    assert!(quiet(&rx), "nothing was sent or denied");
}

#[test]
fn the_first_esc_expires_and_the_row_under_the_prompt_says_esc_again() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "f200aa11-2";
    open(&mut a, id, State::Running);
    // The stop control is in the status row; no hint row under the prompt.
    let text = render(&mut a, 45, 20);
    assert!(text.contains("[esc] stop"), "{text}");
    assert!(foot(&mut a, 45, 20).trim_start().starts_with('╰'));
    press(&mut a, KeyCode::Esc);
    assert!(foot(&mut a, 45, 20).contains("esc again to stop"));
    // Too late: it is as if it had not been pressed, and the row goes away.
    a.armed = Some(Instant::now() - Duration::from_secs(2));
    assert!(a.expire() && a.armed.is_none());
    assert!(foot(&mut a, 45, 20).trim_start().starts_with('╰'));
    a.armed = Some(Instant::now() - Duration::from_secs(2));
    press(&mut a, KeyCode::Esc);
    assert!(
        a.armed.is_some() && quiet(&rx),
        "a late second Esc only arms again"
    );
    press(&mut a, KeyCode::Esc);
    assert_eq!(call(&rx).0, "thread.interrupt");
}

#[test]
fn esc_walks_the_ladder_prompt_then_conversation_then_home() {
    let (mut a, _l) = app();
    let id = "f200aa11-3";
    open(&mut a, id, State::Idle);
    turns(&mut a, id, 2);
    let text = render(&mut a, 80, 16);
    // The prompt has the keys: Esc goes to Home from here only once the conversation had them.
    assert!(!a.browsing() && text.contains("❯"), "{text}");
    press(&mut a, KeyCode::Esc);
    assert!(a.screen == Screen::Thread && a.browsing());
    assert_eq!(a.block_at, a.blocks.last().copied());
    let text = render(&mut a, 80, 16);
    assert!(text.contains("❯ message"), "{text}");
    // The conversation has the keys: Esc is Home.
    press(&mut a, KeyCode::Esc);
    assert!(a.screen == Screen::Home && a.block_at.is_none());

    // Text in the prompt: Esc is Home at once (the draft is kept).
    a.open_thread(id.into());
    typed(&mut a, "half");
    press(&mut a, KeyCode::Esc);
    assert!(a.screen == Screen::Home);

    // A conversation scrolled off its end counts as having the keys.
    a.open_thread(id.into());
    a.input.clear();
    a.scroll = 3;
    assert!(a.browsing());
    press(&mut a, KeyCode::Esc);
    assert!(a.screen == Screen::Home);

    // An open popup takes the Esc first; nothing is selected or left.
    a.open_thread(id.into());
    a.input.clear();
    typed(&mut a, "/he");
    assert!(a.popup().is_some());
    press(&mut a, KeyCode::Esc);
    assert!(a.screen == Screen::Thread && a.popup().is_none() && a.block_at.is_none());

    // While a turn runs Esc keeps the stop chord: the prompt never gives its keys away.
    let (mut b, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let run = "f200aa11-4";
    open(&mut b, run, State::Running);
    turns(&mut b, run, 2);
    render(&mut b, 80, 16);
    press(&mut b, KeyCode::Esc);
    assert!(b.armed.is_some() && !b.browsing() && b.screen == Screen::Thread);
    press(&mut b, KeyCode::Esc);
    assert_eq!(call(&rx).0, "thread.interrupt");
}

#[test]
fn ctrl_c_clears_the_draft_then_stops_the_turn_and_ctrl_z_brings_the_text_back() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| json!({}));
    let id = "f300aa11-1";
    open(&mut a, id, State::Running);
    typed(&mut a, "half a thought");
    ctrl(&mut a, 'c');
    assert!(
        a.input.is_empty() && !a.quit && quiet(&rx),
        "the draft goes first"
    );
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "half a thought");
    ctrl(&mut a, 'c');
    ctrl(&mut a, 'c');
    assert_eq!(call(&rx).0, "thread.interrupt");
    assert!(!a.quit);
}

#[test]
fn a_second_ctrl_c_within_a_second_leaves_and_a_late_one_does_not() {
    let (mut a, _l) = app();
    open(&mut a, "f300aa11-2", State::Idle);
    ctrl(&mut a, 'c');
    assert!(!a.quit);
    assert!(foot(&mut a, 45, 20).contains("press Ctrl+c again to quit"));
    ctrl(&mut a, 'c');
    assert!(a.quit);
    // A late one asks again.
    a.quit = false;
    a.quit_at = Some(Instant::now() - Duration::from_secs(2));
    assert!(a.expire() && a.quit_at.is_none());
    ctrl(&mut a, 'c');
    assert!(!a.quit && a.quit_at.is_some());
    // Any other key forgets the first.
    typed(&mut a, "x");
    assert!(a.quit_at.is_none());
    // Home asks the same way, and the footer says it.
    a.go_home();
    a.input.clear();
    ctrl(&mut a, 'c');
    assert!(foot(&mut a, 45, 24).contains("press Ctrl+c again to quit"));
    ctrl(&mut a, 'c');
    assert!(a.quit);
    // ctrl+q leaves at once.
    a.quit = false;
    ctrl(&mut a, 'q');
    assert!(a.quit);
}

// ---- I4: drafts ---------------------------------------------------------------------------

#[test]
fn every_thread_and_home_keeps_its_own_draft() {
    let (mut a, _l) = app();
    open(&mut a, "f400aa11-1", State::Idle);
    open(&mut a, "f400aa11-2", State::Idle);
    a.open_thread("f400aa11-1".into());
    typed(&mut a, "draft one");
    a.attached = vec![PathBuf::from("/tmp/pic.png")];
    a.open_thread("f400aa11-2".into());
    assert!(a.input.is_empty() && a.attached.is_empty());
    typed(&mut a, "draft two");
    a.go_home();
    assert!(a.input.is_empty());
    typed(&mut a, "home text");
    a.open_thread("f400aa11-1".into());
    assert_eq!(a.input, "draft one");
    assert_eq!(a.attached, [PathBuf::from("/tmp/pic.png")]);
    a.open_thread("f400aa11-2".into());
    assert_eq!(a.input, "draft two");
    a.go_home();
    assert_eq!(a.input, "home text");
    // Esc on Home clears the prompt, ctrl+z brings it back.
    press(&mut a, KeyCode::Esc);
    assert!(a.input.is_empty());
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "home text");
    // A deleted thread takes its draft along.
    a.open_thread("f400aa11-1".into());
    a.go_home();
    a.forget("f400aa11-1");
    assert!(!a.drafts.contains_key("f400aa11-1"));
}

// ---- I5: history --------------------------------------------------------------------------

#[test]
fn the_arrows_walk_the_conversation_and_alt_h_finds_an_earlier_message() {
    let (mut a, _l) = app();
    a.remember("global one");
    a.remember("q1");
    a.remember("global two");
    a.remember("/help is not a message");
    let id = "f500aa11-1";
    open(&mut a, id, State::Idle);
    turns(&mut a, id, 2);
    render(&mut a, 45, 16);
    // An empty prompt: ↑ goes into the conversation (the last block, framed) and does not recall.
    assert!(!a.browsing());
    press(&mut a, KeyCode::Up);
    assert_eq!(a.block_at, a.blocks.last().copied());
    assert!(a.browsing());
    assert_eq!(a.input, "");
    // The prompt is dim and has no cursor, and says so with its placeholder.
    let text = render(&mut a, 45, 16);
    assert!(text.contains("❯"), "{text}");
    let at = a.block_at;
    press(&mut a, KeyCode::Up);
    assert_ne!(a.block_at, at);
    // ↓ walks back, and past the last block the prompt has the keys again.
    for _ in 0..8 {
        press(&mut a, KeyCode::Down);
        render(&mut a, 45, 16);
    }
    assert!(a.block_at.is_none() && !a.browsing() && a.scroll == 0);
    // With the keys the prompt shows no placeholder.
    assert!(!render(&mut a, 45, 16).contains("❯ message"));
    // Typing while a block is selected writes in the prompt.
    press(&mut a, KeyCode::Up);
    typed(&mut a, "x");
    assert!(!a.browsing());
    assert_eq!(a.input, "x");
    a.input.clear();
    // Ctrl+Shift+h: this thread's messages first, then the rest; typing filters; Enter uses the one.
    a.key(KeyEvent::new(
        KeyCode::Char('h'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    let Some(Overlay::Rows(r)) = &a.overlay else {
        panic!("no finder")
    };
    let labels: Vec<_> = r.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["q2", "q1", "global two", "global one"]);
    typed(&mut a, "glob");
    press(&mut a, KeyCode::Down);
    let text = render(&mut a, 60, 16);
    assert!(
        text.contains("/ glob") && text.contains("global one"),
        "{text}"
    );
    assert!(!text.contains("q2"), "{text}");
    press(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none());
    assert_eq!(a.input, "global one");
    // Esc leaves the finder without touching the prompt.
    a.input.clear();
    a.key(KeyEvent::new(
        KeyCode::Char('h'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none() && a.input.is_empty());
    // With text on several rows the arrows move in it; ↑ on the first row stays in the prompt.
    a.input = "one\ntwo".into();
    press(&mut a, KeyCode::Up);
    assert!(a.block_at.is_none());
    assert_eq!(a.cursor(), 3);
    // A thread without messages has no history.
    let (mut b, _l) = app();
    open(&mut b, id, State::Idle);
    b.key(KeyEvent::new(
        KeyCode::Char('h'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert!(b.overlay.is_none() && b.status.contains("no earlier"));
}

#[test]
fn sent_messages_reach_the_history_file_for_the_next_session() {
    let (mut a, l) = app();
    let _rx = serving(l, |_, _| json!({}));
    let id = "f500aa11-2";
    open(&mut a, id, State::Idle);
    typed(&mut a, "ship it");
    press(&mut a, KeyCode::Enter);
    a.run_job();
    let file = std::fs::read_to_string(a.home.join("history")).unwrap();
    assert_eq!(file, "\"ship it\"\n");
}

// ---- I6: fork, search, undo ---------------------------------------------------------------

#[test]
fn fork_opens_the_new_thread() {
    let (mut a, l) = app();
    let rx = serving(l, |m, _| {
        assert_eq!(m, "thread.fork");
        serde_json::to_value(thread("f600bb22-9", State::Idle)).unwrap()
    });
    let id = "f600aa11-1";
    open(&mut a, id, State::Idle);
    a.input = "/fork 2".into();
    press(&mut a, KeyCode::Enter);
    let (_, p) = call(&rx);
    assert_eq!(
        (
            p["thread"].as_str(),
            p["turn"].as_u64(),
            p["worktree"].as_bool()
        ),
        (Some(id), Some(2), Some(false))
    );
    assert_eq!(a.current.as_deref(), Some("f600bb22-9"));
    // A turn that is not a number is a mistake, not a message.
    a.input = "/fork two".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.status, "usage: /fork [TURN]");
    assert_eq!(a.input, "/fork two");
}

#[test]
fn search_lists_the_hits_and_enter_opens_the_thread() {
    let (mut a, l) = app();
    let rx = serving(l, |_, _| {
        json!([{"thread_id": "f600cc33-1", "title": "Other work", "cwd": "/p", "snippet": "find «needle»\nhere",
                "ts": 0, "score": 1.0, "seq": 3, "role": "user"}])
    });
    open(&mut a, "f600aa11-2", State::Idle);
    a.input = "/search needle".into();
    press(&mut a, KeyCode::Enter);
    let (m, p) = call(&rx);
    assert_eq!(
        (m.as_str(), p["query"].as_str()),
        ("search", Some("needle"))
    );
    for w in [40, 45, 100] {
        let text = render(&mut a, w, 20);
        assert!(
            text.contains("Search · needle") && text.contains("Other work  find needle here"),
            "{w}\n{text}"
        );
    }
    press(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none());
    assert_eq!(a.current.as_deref(), Some("f600cc33-1"));
    a.input = "/search".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.status, "usage: /search TEXT");
}

#[test]
fn undo_is_the_diff_view_on_the_newest_turn() {
    let (mut a, l) = app();
    let rx = serving(l, |m, _| match m {
        "snapshots.list" => json!([
            {"id": 1, "kind": "turn", "turn": 1, "before": "a", "after": "b", "ts": 1},
            {"id": 2, "kind": "turn", "turn": 2, "before": "b", "after": "c", "ts": 2},
        ]),
        "snapshots.diff" => json!({"turn": 2, "files": [], "diff": "", "truncated": false}),
        m => panic!("{m}"),
    });
    let id = "f600aa11-3";
    open(&mut a, id, State::Idle);
    turns(&mut a, id, 2);
    a.input = "/undo".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(call(&rx).0, "snapshots.list");
    let (m, p) = call(&rx);
    assert_eq!(
        (m.as_str(), p["turn"].as_u64()),
        ("snapshots.diff", Some(2))
    );
    assert!(matches!(a.overlay, Some(Overlay::Diff(_))));
    // `u` asks first, naming the turn; the restore itself is the diff view's (tests_diff).
    typed(&mut a, "u");
    let text = render(&mut a, 45, 20);
    assert!(
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("before turn 2? That undoes turn 2"),
        "{text}"
    );
    assert!(quiet(&rx));
}

// ---- I7: help, one table, commands --------------------------------------------------------

#[test]
fn the_footer_and_help_come_from_one_table() {
    use keys::{Ctx, Flags};
    let help = keys::help_text();
    let ctxs = [
        Ctx::Home,
        Ctx::Idle,
        Ctx::Busy,
        Ctx::Approval,
        Ctx::Ask,
        Ctx::Popup,
        Ctx::Always,
        Ctx::Reason,
    ];
    for ctx in ctxs {
        for bits in 0..32u8 {
            let f = Flags {
                claude: bits & 1 != 0,
                tools: bits & 2 != 0,
                steer: bits & 4 != 0,
                many: bits & 8 != 0,
                browse: bits & 16 != 0,
            };
            let items = keys::footer(ctx, f);
            assert!(!items.is_empty());
            for (key, _) in items {
                assert!(help.contains(key), "{ctx:?}: /help lacks {key}");
            }
        }
    }
    // Every command is in the help and in the popup of a thread.
    let (mut a, _l) = app();
    open(&mut a, "f700aa11-1", State::Idle);
    typed(&mut a, "/");
    let rows = a.popup().unwrap().rows;
    for c in keys::CMDS {
        assert!(help.contains(&format!("/{}", c.0)), "{}", c.0);
        assert!(
            rows.iter().any(|r| r.label == format!("/{}", c.0)),
            "{}",
            c.0
        );
    }
    let mut names: Vec<_> = keys::CMDS.iter().map(|c| c.0).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), keys::CMDS.len());
}

#[test]
fn a_question_mark_on_an_empty_prompt_and_slash_help_open_the_keys() {
    let (mut a, _l) = app();
    open(&mut a, "f700aa11-2", State::Idle);
    typed(&mut a, "?");
    let Some(Overlay::List(l)) = &a.overlay else {
        panic!("no help")
    };
    let keys = l.visible().len();
    for (w, h) in [(40, 20), (45, 24), (100, 30)] {
        let text = render(&mut a, w, h);
        assert!(
            text.contains("keys and commands")
                && text.contains("[x]")
                && text.contains("Conversation"),
            "{w}\n{text}"
        );
    }
    // The arrows move the picked row, typing filters, Esc clears the filter and then closes.
    press(&mut a, KeyCode::PageDown);
    let Some(Overlay::List(l)) = &a.overlay else {
        panic!()
    };
    assert!(l.sel > 1 && keys > 50);
    typed(&mut a, "undo");
    assert!(render(&mut a, 100, 30).contains("Ctrl+z"));
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_some());
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    // The close box works with a finger.
    a.input = "/help".into();
    press(&mut a, KeyCode::Enter);
    let text = render(&mut a, 45, 20);
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("[x]"))
        .unwrap();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: line[..line.find("[x]").unwrap()].chars().count() as u16 + 1,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
    assert!(a.overlay.is_none());
    // A message that starts with "?" and Home both work: text is text, `?` on Home is help.
    typed(&mut a, "x?");
    assert_eq!(a.input, "x?");
    a.input.clear();
    a.go_home();
    typed(&mut a, "?");
    assert!(matches!(a.overlay, Some(Overlay::List(_))));
    // With an approval waiting a letter is the start of a reason, `?` too.
    a.overlay = None;
    let id = "f700aa11-3";
    open(&mut a, id, State::AwaitingApproval);
    requests(&mut a, id, &["ls"]);
    typed(&mut a, "?");
    assert!(a.overlay.is_none() && a.choice == Some(Choice::Reason));
}

#[test]
fn the_commands_do_what_their_keys_do() {
    let (mut a, l) = app();
    let _rx = serving(l, |_, _| json!({}));
    let id = "f700aa11-4";
    open(&mut a, id, State::Idle);
    let run = |a: &mut App, line: &str| {
        a.input = line.into();
        press(a, KeyCode::Enter);
    };
    run(&mut a, "/tools");
    assert!(a.tools_open && a.input.is_empty());
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "/tools", "ctrl+z brings the command line back");
    a.input.clear();
    let before = a.mouse;
    run(&mut a, "/mouse");
    assert_ne!(a.mouse, before);
    run(&mut a, "/usage");
    let Some(Overlay::Usage(u)) = &a.overlay else {
        panic!("no usage")
    };
    assert!(u.text().contains("Limits"));
    a.overlay = None;
    // A word after a command without arguments is a message that starts with a slash.
    a.input = "/new feature in the parser".into();
    assert!(!a.slash());
    run(&mut a, "/home");
    assert_eq!(a.screen, Screen::Home);
    // The commands of a thread say so on Home, and keep the line.
    run(&mut a, "/undo");
    assert_eq!(
        (a.status.as_str(), a.input.as_str()),
        ("/undo works in a thread", "/undo")
    );
    a.input.clear();
    run(&mut a, "/quit");
    assert!(a.quit);
}

#[test]
fn next_opens_the_thread_that_needs_you() {
    let (mut a, _l) = app();
    open(&mut a, "f800aa11-1", State::Idle);
    open(&mut a, "f800aa11-2", State::AwaitingApproval);
    a.open_thread("f800aa11-1".into());
    ctrl_shift(&mut a, KeyCode::Char('n'));
    assert_eq!(a.current.as_deref(), Some("f800aa11-2"));
    a.input = "/next".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.status, "nothing needs you");
}

// ---- I8, I9: tool output, clipboard -------------------------------------------------------

#[test]
fn the_tool_output_of_a_turn_is_the_one_that_opens() {
    let (mut a, _l) = app();
    let id = "f900aa11-1";
    open(&mut a, id, State::Idle);
    let call = |seq, cmd: &str| {
        ev(
            id,
            seq,
            EventKind::ToolCall,
            json!({"id": format!("t{seq}"), "name": "Bash", "input": {"command": cmd}}),
        )
    };
    let res = |seq, of: u64, text: &str| {
        ev(
            id,
            seq,
            EventKind::ToolResult,
            json!({"id": format!("t{of}"), "content": text, "is_error": false}),
        )
    };
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "first"})),
            call(2, "echo one"),
            res(3, 2, "one\nuno"),
            ev(id, 4, EventKind::UserMsg, json!({"text": "second"})),
            call(5, "echo two"),
            res(6, 5, "two"),
        ],
    );
    a.open_output(None);
    let Some(Overlay::Viewer(v)) = &a.overlay else {
        panic!("no output")
    };
    assert_eq!(v.title, "Tools · turn 2");
    assert!(
        v.text.contains("echo two") && !v.text.contains("echo one"),
        "{}",
        v.text
    );
    // A click's line picks its turn by where the user's messages start in the transcript.
    a.overlay = None;
    render(&mut a, 60, 24);
    assert_eq!(a.turns.len(), 2);
    a.open_output(Some(a.turns[0] + 1));
    let Some(Overlay::Viewer(v)) = &a.overlay else {
        panic!()
    };
    assert!(
        v.text.contains("echo one") && v.text.contains("  uno") && !v.text.contains("echo two")
    );
    a.overlay = None;
    // A turn without tools says so.
    a.events.get_mut(id).unwrap().truncate(1);
    a.open_output(None);
    assert!(a.overlay.is_none() && a.status == "no tool output in this turn");
}

#[test]
fn copy_sends_the_last_reply_as_an_osc_52_sequence() {
    let (mut a, _l) = app();
    let id = "f900aa11-2";
    open(&mut a, id, State::Idle);
    a.input = "/copy".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.status, "no reply to copy yet");
    a.events.insert(
        id.into(),
        vec![
            ev(id, 1, EventKind::UserMsg, json!({"text": "q"})),
            ev(
                id,
                2,
                EventKind::AgentText,
                json!({"text": "early note", "whole": true}),
            ),
            ev(
                id,
                3,
                EventKind::ToolCall,
                json!({"name": "Bash", "input": {}}),
            ),
            ev(
                id,
                4,
                EventKind::AgentText,
                json!({"text": "final", "whole": true}),
            ),
            ev(
                id,
                5,
                EventKind::AgentText,
                json!({"text": "answer", "whole": true}),
            ),
            ev(id, 6, EventKind::StateChanged, json!({"state": "idle"})),
        ],
    );
    a.input = "/copy".into();
    press(&mut a, KeyCode::Enter);
    let want = format!("\x1b]52;c;{}\x07", STANDARD.encode("final\n\nanswer"));
    assert_eq!(a.emit, [want]);
    assert_eq!(
        a.toast.as_ref().map(|t| t.0.as_str()),
        Some("Copied 3 lines")
    );
    // `y` in a text layer copies all of it.
    a.emit.clear();
    a.open_usage();
    let Some(Overlay::Usage(u)) = &a.overlay else {
        panic!()
    };
    let want = viewer::osc52(&u.text());
    press(&mut a, KeyCode::Char('y'));
    assert_eq!(a.emit, [want]);
    assert!(render(&mut a, 60, 20).contains("copied"));
    // Big texts are cut on a char boundary, whatever the terminal accepts.
    let big = "ł".repeat(100_000);
    let seq = viewer::osc52(&big);
    let b64 = seq
        .trim_start_matches("\x1b]52;c;")
        .trim_end_matches('\x07');
    let bytes = STANDARD.decode(b64).unwrap();
    assert!(bytes.len() <= 70_000 && String::from_utf8(bytes).is_ok());
}

#[test]
fn claude_copies_the_command_that_continues_the_thread_in_claude_code() {
    let (mut a, _l) = app();
    let id = "f900bb22-3";
    open(&mut a, id, State::Idle);
    a.input = "/claude".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(
        a.status,
        "/claude: no Claude session yet (send a message first)"
    );
    assert!(a.emit.is_empty());
    a.threads[0].provider_session = Some("0b7e3c52-9a41".into());
    a.threads[0].state = State::Running;
    a.input = "/claude".into();
    press(&mut a, KeyCode::Enter);
    let cmd = "cd '/p/proj' && claude --resume 0b7e3c52-9a41";
    assert_eq!(a.emit, [viewer::osc52(cmd)]);
    assert_eq!(
        a.status,
        format!("{cmd} - copied (it is working: Claude Code will open a copy)")
    );
    // Another agent has no Claude session to resume.
    a.emit.clear();
    a.threads[0].provider = Provider::Acp {
        command: vec!["grok".into()],
    };
    a.input = "/claude".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.status, "/claude: not a Claude thread");
    assert!(a.emit.is_empty());
    // On Home it only says where it works.
    a.go_home();
    a.input = "/claude".into();
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.status, "/claude works in a thread");
}

// ---- I10: queue ---------------------------------------------------------------------------

fn queued(items: &[(u64, &str)]) -> QueueState {
    QueueState {
        items: items
            .iter()
            .map(|(id, t)| Queued {
                id: *id,
                text: (*t).into(),
                attachments: vec![Attached {
                    path: "/tmp/p.png".into(),
                    name: "p.png".into(),
                    mime: "image/png".into(),
                }]
                .into_iter()
                .filter(|_| *id == 12)
                .collect(),
            })
            .collect(),
        paused: false,
    }
}

#[test]
fn the_queue_layer_removes_edits_and_steers_one_entry() {
    let (mut a, l) = app();
    let gone = std::sync::Mutex::new(Vec::<u64>::new());
    let rx = serving(l, move |m, p| match m {
        "queue.remove" => {
            let mut gone = gone.lock().unwrap();
            gone.push(p["id"].as_u64().unwrap());
            let all = [(11, "one"), (12, "two"), (13, "three")];
            serde_json::to_value(queued(
                &all.iter()
                    .copied()
                    .filter(|(i, _)| !gone.contains(i))
                    .collect::<Vec<_>>(),
            ))
            .unwrap()
        }
        _ => json!({}),
    });
    let id = "fa00aa11-1";
    open(&mut a, id, State::Running);
    a.queue.insert(
        id.into(),
        queued(&[(11, "one"), (12, "two"), (13, "three")]),
    );
    a.input = "/queue".into();
    press(&mut a, KeyCode::Enter);
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Queue") && text.contains("3 queued") && text.contains("2  two"),
        "{text}"
    );
    // x removes the selected one.
    press(&mut a, KeyCode::Char('x'));
    let (m, p) = call(&rx);
    assert_eq!(
        (m.as_str(), p["id"].as_u64(), p["all"].as_bool()),
        ("queue.remove", Some(11), Some(false))
    );
    assert_eq!(a.queue[id].items.len(), 2);
    // Enter steers with it: it leaves the queue and goes out as a steer, attachments along.
    press(&mut a, KeyCode::Enter);
    assert_eq!(call(&rx).0, "queue.remove");
    let (m, p) = call(&rx);
    assert_eq!(
        (m.as_str(), p["mode"].as_str(), p["text"].as_str()),
        ("thread.send", Some("steer"), Some("two"))
    );
    assert_eq!(p["attachments"][0]["path"], "/tmp/p.png");
    assert!(a.overlay.is_none());
    // e takes it back into the prompt, replacing it (ctrl+z has the old text).
    a.input = "/queue".into();
    typed(&mut a, "");
    press(&mut a, KeyCode::Enter);
    a.input = "draft".into();
    press(&mut a, KeyCode::Char('e'));
    assert!(a.overlay.is_none());
    assert_eq!(a.input, "three");
}

// ---- I11: the prompt editor ---------------------------------------------------------------

#[test]
fn ctrl_z_undoes_by_words_and_ctrl_y_yanks_the_last_kill() {
    let (mut a, _l) = app();
    open(&mut a, "fb00aa11-1", State::Idle);
    typed(&mut a, "hello world");
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "hello");
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "");
    ctrl(&mut a, 'z');
    assert_eq!(a.status, "nothing to undo");
    // A kill is one step, and what it cut can be yanked at the cursor.
    typed(&mut a, "one two three");
    ctrl(&mut a, 'w');
    assert_eq!(a.input, "one two ");
    ctrl(&mut a, 'a');
    ctrl(&mut a, 'y');
    assert_eq!(a.input, "threeone two ");
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "one two ");
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "one two three");
    // A paste is a step too.
    a.paste("pasted\nlines");
    ctrl(&mut a, 'z');
    assert_eq!(a.input, "one two three");
}

#[test]
fn edit_runs_the_editor_on_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        edit::run_editor("printf ' world\\n' >>", "hello").unwrap(),
        "hello world"
    );
    // The file is the user's alone, and gone afterwards.
    let seen = std::env::temp_dir().join(format!("rf-mode-{}", std::process::id()));
    let cmd = format!(
        "{{ stat -c %a \"$1\" 2>/dev/null || stat -f %Lp \"$1\"; }} > {} ;: ",
        seen.display()
    );
    // `stat` prints the mode of the file the editor got as its argument.
    edit::run_editor(&format!("sh -c '{}' sh", cmd.replace('\'', "'\\''")), "x").unwrap();
    assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), "600");
    let _ = std::fs::remove_file(&seen);
    let _ = std::fs::Permissions::from_mode(0o600);
    // An editor that fails leaves the prompt alone.
    assert!(edit::run_editor("false", "keep").is_err());
    let (mut a, _l) = app();
    open(&mut a, "fb00aa11-2", State::Idle);
    a.input = "/edit".into();
    press(&mut a, KeyCode::Enter);
    assert!(a.edit_req && a.input.is_empty());
    a.edit_req = false;
    typed(&mut a, "text");
    ctrl_shift(&mut a, KeyCode::Char('e'));
    assert!(a.edit_req && a.input == "text");
}

// ---- I12: turns ---------------------------------------------------------------------------

#[test]
fn brackets_jump_between_the_users_messages() {
    let (mut a, _l) = app();
    let id = "fc00aa11-1";
    open(&mut a, id, State::Idle);
    turns(&mut a, id, 12);
    let text = render(&mut a, 45, 16);
    assert!(text.contains("answer 12"), "{text}");
    assert_eq!(a.turns.len(), 12);
    // `[` puts the previous block (a message of the user or of the agent) on the first row of the
    // view, again and again; `]` goes forward.
    // (The selected block is framed: the frame is not part of the row.)
    let first_row = |a: &mut App| {
        let row = render(a, 45, 16).lines().nth(2).unwrap().to_string();
        row.trim_matches(|c: char| c.is_whitespace() || "│┆┌┐└┘[]".contains(c))
            .to_string()
    };
    let mut seen = vec![];
    for _ in 0..4 {
        typed(&mut a, "[");
        seen.push(first_row(&mut a));
    }
    assert_eq!(seen, ["answer 10", "▍ q10", "answer 9", "▍ q9"]);
    typed(&mut a, "]");
    assert_eq!(first_row(&mut a), seen[2]);
    // Past the last block it ends at the bottom.
    for _ in 0..8 {
        typed(&mut a, "]");
        render(&mut a, 45, 16);
    }
    assert_eq!(a.scroll, 0);
    // ctrl+up does the same; text in the prompt keeps the brackets as text.
    a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
    assert!(a.scroll > 0);
    a.scroll = 0;
    a.input = "x".into();
    typed(&mut a, "[");
    assert_eq!((a.scroll, a.input.as_str()), (0, "x["));
}

#[test]
fn with_several_approvals_the_brackets_pick_the_request_not_the_turn() {
    let (mut a, _l) = app();
    let id = "fc00aa11-2";
    open(&mut a, id, State::AwaitingApproval);
    requests(&mut a, id, &["ls", "pwd"]);
    render(&mut a, 45, 24);
    typed(&mut a, "]");
    assert_eq!((a.req, a.scroll), (1, 0));
    typed(&mut a, "[");
    assert_eq!(a.req, 0);
}

// ---- I15: footer follows the key handler --------------------------------------------------

#[test]
fn the_row_under_the_prompt_shows_the_keys_of_an_open_list_and_nothing_else() {
    let (mut a, _l) = app();
    let id = "fd00aa11-1";
    open(&mut a, id, State::Idle);
    typed(&mut a, "/he");
    assert!(a.popup().is_some());
    let text = foot(&mut a, 45, 20);
    assert!(
        text.contains("Tab:accept") && text.contains("Esc:close"),
        "{text}"
    );
    press(&mut a, KeyCode::Esc);
    // The list closed with its hints; the row under the prompt goes with them.
    assert!(foot(&mut a, 45, 20).trim_start().starts_with('╰'));
    a.input.clear();
    // An approval: the answers are in its card, no hint row under the prompt.
    requests(&mut a, id, &["ls", "pwd"]);
    a.threads[0].state = State::AwaitingApproval;
    let text = render(&mut a, 80, 24);
    assert!(text.contains("1 Yes") && !text.contains("Esc:"), "{text}");
    assert!(
        text.lines().last().unwrap().trim_start().starts_with('╰'),
        "{text}"
    );
    // Home with the popup.
    a.go_home();
    typed(&mut a, "/");
    assert!(foot(&mut a, 45, 24).contains("Esc:close"));
}
