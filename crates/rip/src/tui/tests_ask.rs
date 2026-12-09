//! Stage 19C in the running TUI: the question card (render at 120 and 45 columns, keys, clicks,
//! what it sends), the Rex status of a thread that asks, and the decision to notify. Nothing here
//! shows a notification: the app only queues them (`notices`), the main loop delivers.

use super::ask::{Card, Out};
use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
};
use rip_proto::{Role, State, ask::parse, notify};
use std::{os::unix::net::UnixListener, sync::atomic::Ordering};

fn app() -> (App, UnixListener) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("ra{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    // A verification run may set RIPPERDOC_NO_NOTIFY; these tests are about the statuses.
    a.quiet = false;
    // Never the developer's own config (the notification settings are read from it).
    a.home = std::env::temp_dir().join(format!("ra-home-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&a.home).unwrap();
    (a, l)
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
        title: Some("fix the build".into()),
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

fn open(a: &mut App, id: &str, state: State) {
    a.upsert(thread(id, state));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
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

fn typed(a: &mut App, s: &str) {
    for c in s.chars() {
        a.key(key(KeyCode::Char(c)));
    }
}

fn click_on(a: &mut App, text: &str, needle: &str) {
    let (row, line) = text
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains(needle))
        .last()
        .unwrap_or_else(|| panic!("no {needle:?} on\n{text}"));
    let col = line[..line.find(needle).unwrap()].chars().count();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col as u16,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
}

/// A fake ripd that answers every call with `{}` and reports what it was asked.
fn answering(l: UnixListener) -> mpsc::Receiver<(String, Value)> {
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
                json!({"jsonrpc": "2.0", "id": m["id"], "result": {}})
            );
        }
    });
    rx
}

/// What the CLI's AskUserQuestion carries: a single choice with descriptions, then a multi-select.
fn questions() -> Value {
    json!([
        {"question": "How should I format the output of the report?", "header": "Format",
         "multiSelect": false, "options": [
            {"label": "Summary", "description": "Brief overview of the key points only"},
            {"label": "Detailed", "description": "Full explanation with examples and every edge case spelled out"},
            {"label": "Table", "description": "Rows and columns"}]},
        {"question": "Which sections?", "header": "Sections", "multiSelect": true, "options": [
            {"label": "Intro", "description": "Opening"},
            {"label": "Outro", "description": "Closing"}]}
    ])
}

fn one() -> Value {
    json!([questions()[0].clone()])
}

fn request(id: &str, seq: u64, qs: Value) -> Event {
    ev(
        id,
        seq,
        EventKind::ApprovalRequest,
        json!({"request_id": format!("r{seq}"),
               "tool_call": {"toolCallId": format!("tu{seq}"), "title": "AskUserQuestion",
                             "rawInput": {"questions": qs.clone()}},
               "options": [], "questions": qs}),
    )
}

/// An app with a thread waiting on `qs`.
fn asking(qs: Value) -> (App, mpsc::Receiver<(String, Value)>, String) {
    let (mut a, l) = app();
    let rx = answering(l);
    let id = "a5c0de01-1".to_string();
    open(&mut a, &id, State::AwaitingApproval);
    a.events.insert(id.clone(), vec![request(&id, 1, qs)]);
    (a, rx, id)
}

fn card(qs: Value) -> Card {
    Card::new("t".into(), 1, parse(&qs).unwrap())
}

fn press(c: &mut Card, codes: &[KeyCode]) -> Out {
    let mut out = Out::Stay;
    for k in codes {
        out = c.key(key(*k));
    }
    out
}

fn chars(s: &str) -> Vec<KeyCode> {
    s.chars().map(KeyCode::Char).collect()
}

#[test]
fn the_card_renders_at_120_and_45_columns() {
    let (mut a, _rx, _) = asking(questions());
    let text = render(&mut a, 120, 30);
    for want in [
        "Format",
        "1/2",
        "Esc Esc:skip",
        "How should I format the output of the report?",
        "1 ( ) Summary",
        "2 ( ) Detailed",
        "3 ( ) Table",
        "Brief overview of the key points only",
        "Other…",
        "Enter:next",
        "type your own answer",
    ] {
        assert!(text.contains(want), "lacks {want:?}\n{text}");
    }
    assert!(
        !text.contains("approvals") && !text.contains("✓ allow"),
        "{text}"
    );
    // The card is the surface in a rounded frame, a column of ▏ down its rows.
    assert!(
        text.lines().filter(|l| l.contains('▏')).count() >= 8,
        "{text}"
    );

    // A phone: the same card, narrower, and still in full on 24 rows.
    let text = render(&mut a, 45, 24);
    for want in [
        "Format",
        "1/2",
        "Summary",
        "Detailed",
        "Table",
        "Other",
        "Enter:next",
        "skip",
    ] {
        assert!(text.contains(want), "lacks {want:?}\n{text}");
    }
    // On 20 rows it makes room for itself by dropping descriptions (and shortening the question).
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("Summary") && text.contains("Other") && text.contains("Enter:next"),
        "{text}"
    );
    assert!(!text.contains("Brief overview"), "{text}");
    // Even 40x20 keeps the highlighted row and the button.
    let text = render(&mut a, 40, 20);
    assert!(
        text.contains("Summary") && text.contains("Enter:next"),
        "{text}"
    );
}

#[test]
fn a_long_list_scrolls_with_the_highlight_when_rows_run_out() {
    let opts: Vec<Value> = (1..=9)
        .map(|i| json!({"label": format!("choice {i}"), "description": "d"}))
        .collect();
    let qs =
        json!([{"question": "Pick one", "header": "Pick", "multiSelect": false, "options": opts}]);
    let (mut a, _rx, _) = asking(qs);
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("choice 1") && !text.contains("choice 9"),
        "{text}"
    );
    for _ in 0..9 {
        a.key(key(KeyCode::Down));
    }
    let text = render(&mut a, 45, 20);
    assert!(
        text.contains("choice 9") && text.contains("Other") && !text.contains("choice 1 "),
        "{text}"
    );
    // The only question: the button submits.
    assert!(text.contains("Enter:submit"), "{text}");
}

#[test]
fn a_single_choice_by_number_and_a_multi_select_by_space_then_enter_submit_everything() {
    let (mut a, rx, id) = asking(questions());
    render(&mut a, 120, 30);
    // `2` is the answer to the first question and moves on to the second.
    a.key(key(KeyCode::Char('2')));
    let text = render(&mut a, 120, 30);
    assert!(
        text.contains("2/2") && text.contains("Which sections?") && text.contains("Enter:submit"),
        "{text}"
    );
    assert!(
        text.contains("[ ] Intro") && text.contains("[ ] Outro"),
        "{text}"
    );
    // Enter with nothing ticked says why and sends nothing.
    a.key(key(KeyCode::Enter));
    assert!(render(&mut a, 120, 30).contains("pick at least one"));
    assert!(rx.try_recv().is_err());
    // A digit ticks, space ticks the highlighted row, text is "Other".
    a.key(key(KeyCode::Char('1')));
    a.key(key(KeyCode::Down));
    a.key(key(KeyCode::Char(' ')));
    let text = render(&mut a, 120, 30);
    assert!(
        text.contains("[x] Intro") && text.contains("[x] Outro"),
        "{text}"
    );
    typed(&mut a, "zz");
    a.key(key(KeyCode::Backspace));
    let text = render(&mut a, 120, 30);
    assert!(text.contains("[x] Other: z"), "{text}");
    a.key(key(KeyCode::Enter));
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "approval.answer");
    assert_eq!(params["thread"], id);
    assert_eq!(params["request_id"], "r1");
    assert_eq!(
        params["answers"],
        json!([["Detailed"], ["Intro", "Outro", "z"]])
    );
    // Answered: the card is gone and so is the request.
    assert!(a.pending().is_empty());
    assert!(!render(&mut a, 120, 30).contains("Which sections?") && a.ask.is_none());
}

#[test]
fn clicks_pick_tick_focus_other_and_skip() {
    let (mut a, rx, _) = asking(questions());
    // A click on a single-choice row answers it (and moves on).
    let text = render(&mut a, 100, 30);
    click_on(&mut a, &text, "Table");
    let text = render(&mut a, 100, 30);
    assert!(text.contains("2/2"), "{text}");
    // A multi-select row is ticked, and clicking the button goes on: the last one submits.
    click_on(&mut a, &text, "Outro");
    let text = render(&mut a, 100, 30);
    assert!(
        text.contains("[x] Outro") && text.contains("[ ] Intro"),
        "{text}"
    );
    click_on(&mut a, &text, "Other…");
    assert!(render(&mut a, 100, 30).contains("Other: ▏"));
    let text = render(&mut a, 100, 30);
    click_on(&mut a, &text, "Enter:submit");
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "approval.answer");
    assert_eq!(params["answers"], json!([["Table"], ["Outro"]]));

    // `[skip]` declines: a deny with a reason, like esc esc.
    let (mut a, rx, _) = asking(one());
    let text = render(&mut a, 45, 24);
    click_on(&mut a, &text, "Esc Esc:skip");
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(method, "approval.respond");
    assert_eq!(params["decision"], "deny");
    assert_eq!(params["reason"], "skipped the question");
}

#[test]
fn esc_has_to_be_pressed_twice_to_skip_and_other_keys_disarm_it() {
    let (mut a, rx, _) = asking(one());
    a.key(key(KeyCode::Esc));
    assert!(render(&mut a, 45, 24).contains("Esc again to skip"));
    assert!(rx.try_recv().is_err());
    a.key(key(KeyCode::Down));
    assert!(!render(&mut a, 45, 24).contains("Esc again"));
    a.key(key(KeyCode::Esc));
    assert!(rx.try_recv().is_err());
    a.key(key(KeyCode::Esc));
    let (method, params) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        (method.as_str(), &params["decision"]),
        ("approval.respond", &json!("deny"))
    );
    // A stray `a` or `d` is text for "Other", never an approval.
    let (mut a, rx, _) = asking(one());
    typed(&mut a, "ad");
    assert!(rx.try_recv().is_err());
    assert!(render(&mut a, 60, 24).contains("Other: ad"));
}

#[test]
fn card_keys_follow_the_questions() {
    // Single choice: a number answers, Enter takes the highlighted row, text replaces the choice.
    let mut c = card(one());
    assert_eq!(
        press(&mut c, &[KeyCode::Char('3')]),
        Out::Submit(vec![vec!["Table".into()]])
    );
    let mut c = card(one());
    assert_eq!(
        press(&mut c, &[KeyCode::Down, KeyCode::Enter]),
        Out::Submit(vec![vec!["Detailed".into()]])
    );
    let mut c = card(one());
    let mut keys = chars("own words");
    keys.extend([KeyCode::Backspace, KeyCode::Enter]);
    assert_eq!(
        press(&mut c, &keys),
        Out::Submit(vec![vec!["own word".into()]])
    );
    // The text of Other is not an answer when it is blank, and a digit there is text.
    let mut c = card(one());
    let down = [KeyCode::Down; 3];
    assert_eq!(press(&mut c, &down), Out::Stay);
    assert_eq!(press(&mut c, &chars("  ")), Out::Stay);
    assert_eq!(press(&mut c, &[KeyCode::Enter]), Out::Stay);
    let mut keys = chars("v2");
    keys.push(KeyCode::Enter);
    assert_eq!(press(&mut c, &keys), Out::Submit(vec![vec!["v2".into()]]));
    // A digit past the options does nothing; up from the top stays on top.
    let mut c = card(one());
    assert_eq!(press(&mut c, &[KeyCode::Char('9'), KeyCode::Up]), Out::Stay);
    assert_eq!(
        press(&mut c, &[KeyCode::Enter]),
        Out::Submit(vec![vec!["Summary".into()]])
    );

    // Two questions: back (shift+tab) keeps what was chosen; the second needs a tick.
    let mut c = card(questions());
    assert_eq!(press(&mut c, &[KeyCode::Char('1')]), Out::Stay);
    press(&mut c, &[KeyCode::BackTab]);
    assert!(
        // (The edge, the header, then the question.)
        c.view(100, 30).lines[2]
            .spans
            .iter()
            .any(|s| s.content.contains("How should"))
    );
    assert_eq!(
        press(&mut c, &[KeyCode::Enter]),
        Out::Stay,
        "Enter on the first question, which has Summary, goes on"
    );
    assert_eq!(press(&mut c, &[KeyCode::Char('2')]), Out::Stay);
    assert_eq!(
        press(&mut c, &[KeyCode::Enter]),
        Out::Submit(vec![vec!["Summary".into()], vec!["Outro".into()]])
    );
    // A tick can be taken back.
    let mut c = card(json!([questions()[1].clone()]));
    assert_eq!(
        press(
            &mut c,
            &[KeyCode::Char('1'), KeyCode::Char('1'), KeyCode::Enter]
        ),
        Out::Stay
    );
    // Pasted text is Other, control characters become spaces.
    let mut c = card(one());
    c.paste("a\nb");
    assert_eq!(
        press(&mut c, &[KeyCode::Enter]),
        Out::Submit(vec![vec!["a b".into()]])
    );
    // Modified keys are not text.
    let mut c = card(one());
    assert_eq!(
        c.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)),
        Out::Stay
    );
    assert_eq!(
        press(&mut c, &[KeyCode::Enter]),
        Out::Submit(vec![vec!["Summary".into()]])
    );
}

#[test]
fn a_question_in_the_transcript_is_answered_or_skipped() {
    let (mut a, _rx, id) = asking(questions());
    // Pending, the question is the card's alone: the transcript does not say it a second time.
    let text = render(&mut a, 100, 30);
    assert_eq!(
        text.matches("How should I format the output of the report?")
            .count(),
        1,
        "{text}"
    );
    assert!(!text.contains("◆ Question"), "{text}");
    // The turn goes on after the answer: the tool's result closes the request.
    a.threads.clear();
    a.raw.clear();
    open(&mut a, &id, State::Running);
    let result = |seq, content: &str, bad| {
        ev(
            &id,
            seq,
            EventKind::ToolResult,
            json!({"id": "tu1", "content": content, "is_error": bad}),
        )
    };
    a.events.insert(
        id.clone(),
        vec![
            request(&id, 1, questions()),
            result(2, "User has answered", false),
        ],
    );
    let text = render(&mut a, 100, 30);
    assert!(
        text.contains("✓ Answered  How should I format the output of the report? (+1)"),
        "{text}"
    );
    a.events.insert(
        id.clone(),
        vec![
            request(&id, 1, questions()),
            result(2, "Denied by the user: skipped the question", true),
        ],
    );
    a.chat.clear();
    assert!(render(&mut a, 100, 30).contains("✕ Skipped"));
}

#[test]
fn a_thread_that_asks_is_blocked_on_a_question_for_rex() {
    let (mut a, _rx, id) = asking(questions());
    let osc = a.osc();
    assert!(
        osc.contains("state=blocked:kind=question:app=claude-code"),
        "{osc:?}"
    );
    // The message is what is asked, base64 in the sequence (decoded by Rex).
    let msg = osc
        .split(":msg=")
        .nth(1)
        .unwrap()
        .trim_end_matches("\x1b\\");
    assert!(msg.len() > 20 && !msg.contains(' '), "{msg}");
    // An ordinary approval is still a permission.
    let mut a2 = app().0;
    open(&mut a2, &id, State::AwaitingApproval);
    a2.events.insert(
        id.clone(),
        vec![ev(&id, 1, EventKind::ApprovalRequest, json!({"request_id": "r", "tool_call": {"title": "Bash", "rawInput": {"command": "ls"}}}))],
    );
    assert!(a2.osc().contains("state=blocked:kind=permission"));
}

fn change(a: &mut App, id: &str, state: State) {
    a.net(Msg::Thread(Box::new(thread(id, state))));
}

#[test]
fn notices_follow_focus_event_and_settings() {
    let (mut a, _l) = app();
    // System notices are for a machine without Rex; with it, Rex tells.
    (a.in_rex, a.quiet, a.rex_up) = (false, false, || false);
    let id = "b0b0b0b0-1";
    a.net(Msg::Snapshot(vec![thread(id, State::Idle)]));
    assert!(a.notices.is_empty(), "a snapshot is not news");

    // Looking at the window: never.
    a.focus = true;
    change(&mut a, id, State::Running);
    change(&mut a, id, State::AwaitingApproval);
    change(&mut a, id, State::Running);
    change(&mut a, id, State::Idle);
    assert!(a.notices.is_empty());

    // Away: a wait, the end of a turn and a failure each say so, once.
    a.focus = false;
    change(&mut a, id, State::Running);
    assert!(a.notices.is_empty(), "starting is not news");
    change(&mut a, id, State::AwaitingApproval);
    change(&mut a, id, State::AwaitingApproval);
    change(&mut a, id, State::Running);
    change(&mut a, id, State::Idle);
    change(&mut a, id, State::Running);
    change(&mut a, id, State::Failed);
    let said: Vec<&str> = a.notices.iter().map(|n| n.body.as_str()).collect();
    assert_eq!(
        said,
        ["needs your approval or answer", "finished", "failed"]
    );
    assert!(
        a.notices[0].title.contains("fix the build"),
        "{:?}",
        a.notices[0]
    );
    assert!(a.notices.iter().all(|n| n.sound));

    // The settings, read from the config file at the moment of the change.
    a.notices.clear();
    std::fs::write(a.home.join("config"), "notify_done=off\nnotify_sound=off\n").unwrap();
    change(&mut a, id, State::Idle);
    change(&mut a, id, State::Running);
    change(&mut a, id, State::AwaitingApproval);
    change(&mut a, id, State::Idle);
    assert_eq!(a.notices.len(), 1, "{:?}", a.notices);
    assert_eq!(a.notices[0].body, "needs your approval or answer");
    assert!(!a.notices[0].sound);
    a.notices.clear();
    std::fs::write(a.home.join("config"), "notify=off\n").unwrap();
    change(&mut a, id, State::Running);
    change(&mut a, id, State::Failed);
    assert!(a.notices.is_empty());
    let _ = notify::Cfg::default();
}

#[test]
fn a_worker_and_an_unknown_thread_stay_quiet() {
    let (mut a, _l) = app();
    a.focus = false;
    let mut worker = thread("c0c0c0c0-1", State::Idle);
    worker.role = Role::Worker {
        program: "p".into(),
        parent: "x".into(),
        unit: "u".into(),
    };
    a.net(Msg::Snapshot(vec![worker.clone()]));
    for s in [State::Running, State::AwaitingApproval, State::Idle] {
        worker.state = s;
        a.net(Msg::Thread(Box::new(worker.clone())));
    }
    assert!(a.notices.is_empty());
    // A thread this TUI has not seen yet has no "was".
    a.net(Msg::Thread(Box::new(thread(
        "c0c0c0c0-2",
        State::AwaitingApproval,
    ))));
    assert!(a.notices.is_empty());
}

#[test]
fn the_settings_layer_has_the_notification_rows() {
    let keys: Vec<&str> = settings::ROWS
        .iter()
        .filter(|r| r.section == "Notifications")
        .map(|r| r.key)
        .collect();
    assert_eq!(
        keys,
        [
            "notify",
            "notify_sound",
            "notify_needs",
            "notify_done",
            "notify_error"
        ]
    );
    // They are this machine's keys (the file the TUI and a local ripd both read), all on by default.
    assert!(keys.iter().all(|k| !settings::remote(k)));
    assert!(
        settings::ROWS
            .iter()
            .filter(|r| keys.contains(&r.key))
            .all(|r| r.default == "on" && r.valid("off"))
    );
    let (mut a, _l) = app();
    a.apply_setting("notify_done", "off");
    assert!(!notify::Cfg::read(&a.home).done);
}

/// The design's approval screen, drawn `t` seconds into the animation.
fn pulse_frame(anim: bool, theme: super::theme::Theme, t: f32) -> ratatui::buffer::Buffer {
    super::theme::scoped(theme, || {
        let mut a = super::screens::design().0;
        a.anim = anim;
        a.t = t;
        super::tests_look::draw(&mut a, 120, 40)
    })
}

#[test]
fn the_approval_card_pulses_on_a_two_second_cycle_and_only_when_animated() {
    let find = |b: &ratatui::buffer::Buffer, sym: &str| {
        let a = b.area;
        (0..a.height)
            .flat_map(|y| (0..a.width).map(move |x| (x, y)))
            .find(|p| p.0 > 32 && b[*p].symbol() == sym)
            .unwrap()
    };
    let rd = super::theme::Theme::Ripperdoc;
    let peak = pulse_frame(true, rd, 0.0);
    let corner = find(&peak, "🭽");
    let inside = (corner.0 + 1, corner.1 + 1);
    let trough = pulse_frame(true, rd, 1.0);
    // The frame is the full colour at the peak and faded half into the ground at the trough; the
    // tint is a little brighter at the peak.
    assert_ne!(peak[corner].fg, trough[corner].fg);
    assert_ne!(peak[inside].bg, trough[inside].bg);
    // Two seconds a cycle.
    assert_eq!(peak, pulse_frame(true, rd, 2.0));
    let half = pulse_frame(true, rd, 0.5);
    assert_ne!(half[corner].fg, peak[corner].fg);
    assert_ne!(half[corner].fg, trough[corner].fg);
    // Animations off, or the terminal theme: the clock does not matter.
    assert_eq!(pulse_frame(false, rd, 0.0), pulse_frame(false, rd, 1.0));
    assert_eq!(
        pulse_frame(true, super::theme::Theme::Terminal, 0.0),
        pulse_frame(true, super::theme::Theme::Terminal, 1.0)
    );
}

#[test]
fn the_clock_ticks_for_the_pulse_only_while_a_card_is_shown() {
    super::theme::scoped(super::theme::Theme::Ripperdoc, || {
        let mut a = super::screens::design().0;
        a.anim = true;
        assert!(a.pulsing());
        a.anim = false;
        assert!(!a.pulsing());
        // No approval waiting (and Home): nothing to pulse.
        let mut b = super::screens::design().0;
        b.anim = true;
        b.screen = Screen::Home;
        assert!(!b.pulsing());
        let mut c = app().0;
        c.anim = true;
        assert!(!c.pulsing());
    });
}
