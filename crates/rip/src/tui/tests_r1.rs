//! Fix round 1: display-width layout, the prompt as a line editor, header chips (connection,
//! "N need you"), notifications of threads that are not open, and no panic at any size.

use super::*;
use ratatui::{Terminal, backend::TestBackend, style::Style};
use rip_proto::State;
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    sync::{atomic::AtomicUsize, mpsc},
};
use unicode_width::UnicodeWidthStr;

fn app() -> (App, UnixListener) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("r1{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.branch = Some("main".into());
    a.cwd = "/usr/local/src/ripperdoc-tui".into();
    a.home = std::env::temp_dir().join(format!("r1-home-{}-{n}", std::process::id()));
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
    // A wide symbol owns the cell after it.
    (0..h)
        .map(|y| {
            let (mut row, mut x) = (String::new(), 0);
            while x < w {
                let s = buf[(x, y)].symbol();
                row.push_str(s);
                x += s.width().max(1) as u16;
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(a: &mut App, code: KeyCode, mods: KeyModifiers) {
    a.key(KeyEvent::new(code, mods));
}

fn ch(a: &mut App, c: char) {
    press(a, KeyCode::Char(c), KeyModifiers::NONE);
}

fn type_str(a: &mut App, s: &str) {
    for c in s.chars() {
        ch(a, c);
    }
}

/// The cursor the frame asked for (x, y), as `set_cursor_position` left it.
fn cursor_of(a: &mut App, w: u16, h: u16) -> (u16, u16) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let p = term.get_cursor_position().unwrap();
    (p.x, p.y)
}

fn request(id: &str, seq: u64, qs: Option<Value>) -> Event {
    let mut p = json!({"request_id": format!("r{seq}"),
        "tool_call": {"toolCallId": format!("tu{seq}"), "title": "Bash",
                      "rawInput": {"command": "ls -la"}}, "options": []});
    if let Some(q) = qs {
        p["questions"] = q;
        p["tool_call"]["title"] = json!("AskUserQuestion");
    }
    ev(id, seq, EventKind::ApprovalRequest, p)
}

/// Answers every call on the app's connection; the receiver sees (method, params).
fn answering(l: UnixListener) -> mpsc::Receiver<(String, Value)> {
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
                json!({"jsonrpc": "2.0", "id": m["id"], "result": null})
            );
        }
    });
    rx
}

// ---- I1: width -------------------------------------------------------------------------------

const MIXED: &str =
    "linia 2 🦀🦀🦀 日本語日本語日本語日本語日本語日本語日本語日本語\nostatnia zażółć gęślą jaźń";

#[test]
fn wide_text_never_overflows_a_row_in_the_prompt_or_the_chat() {
    for w in [45u16, 120] {
        let room = (w as usize).saturating_sub(5);
        let (rows, _) = ui::layout(MIXED, room, MIXED.len());
        assert!(rows.len() >= 2, "{rows:?}");
        for r in &rows {
            assert!(r.width() <= room, "{w}: {r:?} is {} columns", r.width());
        }
        // Nothing is lost: every character is in some row.
        let joined: String = rows.concat();
        for c in MIXED.chars().filter(|c| !c.is_whitespace()) {
            assert!(joined.contains(c), "{c} lost at {w}");
        }
        let mut out = vec![];
        ui::wrap(&mut out, MIXED, w as usize - 2, Style::new(), "❯ ");
        for l in &out {
            assert!(l.width() <= w as usize - 2, "{l}");
        }
    }
}

#[test]
fn the_prompt_box_shows_wide_text_whole_and_grows_by_display_rows() {
    let (mut a, _l) = app();
    let id = "11111111-1";
    open(&mut a, id, State::Idle);
    a.set_input("日本語".repeat(13));
    for w in [45u16, 120] {
        let text = render(&mut a, w, 30);
        // 39 wide characters: 78 columns, so two rows at 45 (room 40) and one at 120.
        let seen = text.matches('日').count();
        assert_eq!(seen, 13, "{w}: every character is drawn\n{text}");
        assert!(text.lines().all(|l| l.width() <= w as usize), "{text}");
    }
    // In a thread the model and the mode take the end of the first row: the text wraps sooner,
    // 10 wide characters to a row at 45 columns.
    assert_eq!(a.input_h(45), 6, "four rows of text plus the border");
    assert_eq!(a.input_h(120), 3);
}

#[test]
fn the_cursor_column_counts_display_width() {
    let (mut a, _l) = app();
    open(&mut a, "22222222-1", State::Idle);
    a.set_input("🦀🦀a".into());
    // Prompt box at x=1 (margin 0 at 45 cols): border, " ❯ " = 4 columns, then 2+2+1 of text.
    let (x0, y0) = cursor_of(&mut a, 45, 24);
    press(&mut a, KeyCode::Left, KeyModifiers::NONE);
    let (x1, y1) = cursor_of(&mut a, 45, 24);
    press(&mut a, KeyCode::Left, KeyModifiers::NONE);
    let (x2, _) = cursor_of(&mut a, 45, 24);
    assert_eq!((x0 - x1, y0 == y1), (1, true), "over the `a`");
    assert_eq!(x1 - x2, 2, "over a crab: two columns");
}

// ---- the prompt as a line editor ---------------------------------------------------------------

#[test]
fn typing_in_the_middle_of_the_prompt_works_in_a_thread_and_on_home() {
    for thread_view in [true, false] {
        let (mut a, _l) = app();
        if thread_view {
            open(&mut a, "33333333-1", State::Idle);
        }
        type_str(&mut a, "zażółć gęślą");
        // Home, then right over "zażółć ", type, end.
        press(&mut a, KeyCode::Home, KeyModifiers::NONE);
        for _ in 0..7 {
            press(&mut a, KeyCode::Right, KeyModifiers::NONE);
        }
        type_str(&mut a, "wielką ");
        assert_eq!(a.input, "zażółć wielką gęślą", "thread: {thread_view}");
        // Backspace and delete work around the cursor, on whole characters.
        press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
        press(&mut a, KeyCode::Delete, KeyModifiers::NONE);
        assert_eq!(a.input, "zażółć wielkąęślą");
        press(&mut a, KeyCode::End, KeyModifiers::NONE);
        ch(&mut a, '!');
        assert_eq!(a.input, "zażółć wielkąęślą!");
        // Option+left / right (as alt+arrows) jump words.
        press(&mut a, KeyCode::Left, KeyModifiers::ALT);
        assert_eq!(a.cursor(), "zażółć ".len());
        press(&mut a, KeyCode::Left, KeyModifiers::ALT);
        assert_eq!(a.cursor(), 0);
        press(&mut a, KeyCode::Right, KeyModifiers::ALT);
        assert_eq!(a.cursor(), "zażółć".len());
    }
}

#[test]
fn ctrl_keys_edit_and_a_paste_lands_at_the_cursor() {
    let (mut a, _l) = app();
    open(&mut a, "44444444-1", State::Idle);
    type_str(&mut a, "one two three");
    press(&mut a, KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(a.cursor(), 0);
    press(&mut a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert_eq!(a.cursor(), a.input.len());
    press(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(a.input, "one two ");
    press(&mut a, KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(a.input, "");
    // A paste goes where the cursor is, multi-line included.
    type_str(&mut a, "ab");
    press(&mut a, KeyCode::Left, KeyModifiers::NONE);
    a.paste("X\nY");
    assert_eq!(a.input, "aX\nYb");
    press(&mut a, KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert_eq!(a.input, "aX\nY");
    // On an empty prompt ctrl+e / ctrl+u still scroll the thread.
    a.input.clear();
    a.scroll = 5;
    press(&mut a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert_eq!(a.scroll, 0);
}

#[test]
fn up_and_down_move_between_lines_before_they_scroll_or_pick() {
    let (mut a, _l) = app();
    open(&mut a, "55555555-1", State::Idle);
    a.set_input("first\nsecond line\nthird".into());
    press(&mut a, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(a.cursor(), "first\nsecon".len(), "same column, line above");
    press(&mut a, KeyCode::Up, KeyModifiers::NONE);
    assert!(a.cursor() <= "first".len());
    assert_eq!(a.scroll, 0, "the transcript did not move");
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(a.cursor(), a.input.len(), "past the last line: the end");
    // The prompt of Home keeps the menu for an empty prompt only.
    let (mut h, _l2) = app();
    press(&mut h, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.menu, 1);
    type_str(&mut h, "a\nb");
    press(&mut h, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.menu, 1);
    assert_eq!(h.cursor(), 3);
}

#[test]
fn the_cursor_is_drawn_where_the_text_is_and_the_box_follows_it() {
    let (mut a, _l) = app();
    open(&mut a, "66666666-1", State::Idle);
    type_str(&mut a, "abc");
    let (x, y) = cursor_of(&mut a, 45, 24);
    press(&mut a, KeyCode::Left, KeyModifiers::NONE);
    let (x1, y1) = cursor_of(&mut a, 45, 24);
    assert_eq!((x - x1, y), (1, y1));
    // Ten rows: only six show; moving up to the first brings it into view.
    a.set_input(
        (1..=10)
            .map(|n| format!("row{n}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    assert!(render(&mut a, 45, 30).contains("row10"));
    press(&mut a, KeyCode::Char('a'), KeyModifiers::CONTROL);
    for _ in 0..9 {
        press(&mut a, KeyCode::Up, KeyModifiers::NONE);
    }
    let text = render(&mut a, 45, 30);
    assert!(
        text.contains("row1 ") || text.contains("row1\n") || text.contains("row1  "),
        "{text}"
    );
    assert!(!text.contains("row10"), "the window moved with the cursor");
}

// ---- phone: connection chip, "N need you", notices -------------------------------------------

fn hit_rect(a: &App, want: Hit) -> Rect {
    a.hits
        .borrow()
        .iter()
        .find(|(_, h)| *h == want)
        .map(|(r, _)| *r)
        .unwrap_or_else(|| panic!("no {want:?} area"))
}

#[test]
fn the_thread_header_tells_the_link_and_the_draft_survives_a_reconnect() {
    let (mut a, _l) = app();
    let id = "aaaa1111-1";
    open(&mut a, id, State::Idle);
    a.set_input("unsent text".into());
    assert!(
        !render(&mut a, 80, 24)
            .lines()
            .next()
            .unwrap()
            .contains("reconnecting")
    );
    a.connected = false;
    for w in [45u16, 120] {
        let head = render(&mut a, w, 24);
        let head = head.lines().next().unwrap();
        assert!(head.contains("reconnecting"), "{w}: {head:?}");
    }
    // ripd is back: a snapshot ends the state, the prompt is as it was.
    a.net(Msg::Snapshot(vec![thread(id, State::Idle)]));
    assert!(a.connected);
    assert_eq!(a.input, "unsent text");
}

#[test]
fn the_need_chip_counts_other_threads_and_opens_the_picker_on_them() {
    let (mut a, _l) = app();
    a.upsert(thread("bbbb2222-1", State::AwaitingApproval));
    a.upsert(thread("bbbb2222-2", State::AwaitingApproval));
    a.upsert(thread("bbbb2222-3", State::Idle));
    for w in [45u16, 120] {
        let text = render(&mut a, w, 24);
        assert!(text.contains("2 need you"), "{w}:\n{text}");
    }
    let r = hit_rect(&a, Hit::Need);
    a.click(Position::new(r.x, r.y));
    match &a.overlay {
        Some(Overlay::Picker(p)) => assert!(p.need),
        _ => panic!("no picker"),
    }
    assert_eq!(
        a.picked_in(&Picker {
            need: true,
            ..Picker::default()
        })
        .len(),
        2
    );
    // The open thread is not counted: you are looking at it.
    a.overlay = None;
    open(&mut a, "bbbb2222-1", State::AwaitingApproval);
    assert_eq!(a.needing().len(), 1);
}

#[test]
fn the_important_chips_survive_at_45_columns() {
    let (mut a, _l) = app();
    let id = "cccc3333-1";
    open(&mut a, id, State::Idle);
    a.upsert(thread("cccc3333-2", State::AwaitingApproval));
    a.connected = false;
    let text = render(&mut a, 45, 24);
    let head = text.lines().next().unwrap();
    assert!(head.width() <= 45);
    assert!(head.contains("reconnecting"), "link first: {head:?}");
    // With the link fine, "connected" is the first to go when there is no room.
    a.connected = true;
    let head = render(&mut a, 45, 24);
    let head = head.lines().next().unwrap();
    assert!(
        head.contains("needs you") || head.contains("connected"),
        "{head:?}"
    );
    assert!(head.width() <= 45);
}

#[test]
fn one_sender_tells_the_user_and_the_tui_is_not_it_inside_rex() {
    let (mut a, _l) = app();
    (a.in_rex, a.quiet, a.focus) = (true, false, false);
    let (open_id, other) = ("dddd4444-1", "dddd4444-2");
    a.net(Msg::Snapshot(vec![
        thread(open_id, State::Running),
        thread(other, State::Running),
    ]));
    a.screen = Screen::Thread;
    a.current = Some(open_id.into());
    // Inside Rex the open thread is the terminal's status (OSC 7501) and every other thread is
    // `rip watch`'s record: the TUI adds neither a notice nor a record of its own.
    for id in [open_id, other] {
        a.net(Msg::Thread(Box::new(thread(id, State::AwaitingApproval))));
        a.net(Msg::Thread(Box::new(thread(id, State::Idle))));
    }
    assert!(a.notices.is_empty(), "{:?}", a.notices);
    assert!(a.emit.is_empty(), "{:?}", a.emit);
    // It tells `rip watch` which thread it shows, so that one is not announced twice, and takes
    // the mark back when it leaves.
    a.mark_open();
    assert!(watch::shown(&a.home, open_id));
    assert!(!watch::shown(&a.home, other));
    a.go_home();
    a.mark_open();
    assert!(!watch::shown(&a.home, open_id));
}

#[test]
fn outside_rex_the_tui_only_speaks_when_there_is_no_rex_and_it_is_not_quiet() {
    let (mut a, _l) = app();
    a.focus = false;
    let id = "eeee5555-1";
    a.net(Msg::Snapshot(vec![thread(id, State::Running)]));
    let ends = |a: &mut App| {
        a.net(Msg::Thread(Box::new(thread(id, State::Idle))));
        a.net(Msg::Thread(Box::new(thread(id, State::Running))));
        std::mem::take(&mut a.notices).len()
    };
    // (in_rex, quiet, rex running) -> notices
    for (flags, said) in [
        ((false, false, false), 1),
        // A Rex server tells through its hidden watch; the TUI does not say it as well.
        ((false, false, true), 0),
        ((false, true, false), 0),
        ((true, false, false), 0),
    ] {
        a.in_rex = flags.0;
        a.quiet = flags.1;
        a.rex_up = if flags.2 { || true } else { || false };
        assert_eq!(ends(&mut a), said, "{flags:?}");
    }
    // Quiet also keeps the status for Rex idle, whatever the thread does.
    a.quiet = true;
    a.open_thread(id.into());
    a.net(Msg::Thread(Box::new(thread(id, State::AwaitingApproval))));
    assert!(a.osc().contains("state=idle"), "{}", a.osc());
}

// ---- smaller things --------------------------------------------------------------------------

#[test]
fn plural_and_a_dangling_colon() {
    assert_eq!(ui::plural(1, "thread"), "1 thread");
    assert_eq!(ui::plural(0, "thread"), "0 threads");
    assert_eq!(ui::plural(2, "thread"), "2 threads");
    assert_eq!(
        ui::error_text(&json!("claude exited (1):\n")),
        "claude exited (1)"
    );
    assert_eq!(ui::error_text(&json!("boom: why")), "boom: why");
}

#[test]
fn the_delete_confirm_is_two_rows_at_45_columns() {
    let (mut a, _l) = app();
    let id = "eeee5555-1";
    let mut t = thread(id, State::Idle);
    t.title = Some("a rather long thread title that cannot fit in one row".into());
    a.upsert(t);
    a.overlay = Some(Overlay::Picker(Picker {
        confirm: Some(id.into()),
        ..Picker::default()
    }));
    let text = render(&mut a, 45, 20);
    let rows: Vec<&str> = text.lines().collect();
    let at = rows
        .iter()
        .position(|r| r.contains("delete \""))
        .expect(&text);
    assert!(rows[at + 1].contains("y / N"), "{rows:?}");
    assert!(rows.iter().all(|r| r.width() <= 45));
}

#[test]
fn the_ask_tool_line_is_hidden_but_other_tools_stay() {
    let (mut a, _l) = app();
    let id = "ffff6666-1";
    open(&mut a, id, State::Idle);
    let call = |seq: u64, name: &str| {
        ev(
            id,
            seq,
            EventKind::ToolCall,
            json!({"id": format!("t{seq}"), "name": name, "input": {"command": "x"}}),
        )
    };
    let result = |seq: u64, of: u64| {
        ev(
            id,
            seq,
            EventKind::ToolResult,
            json!({"id": format!("t{of}"), "content": "answered", "is_error": false}),
        )
    };
    a.tools_open = true;
    a.events.insert(
        id.into(),
        vec![
            call(1, "AskUserQuestion"),
            result(2, 1),
            call(3, "Bash"),
            result(4, 3),
        ],
    );
    let text = render(&mut a, 80, 24);
    assert!(!text.contains("AskUserQuestion"), "{text}");
    // The Bash call is a command card now: its band counts it.
    assert!(text.contains("Ran 1 command"), "{text}");
}

#[test]
fn home_and_end_jump_and_the_scrollbar_click_goes_to_that_place() {
    let (mut a, _l) = app();
    let id = "99991111-1";
    open(&mut a, id, State::Idle);
    let evs: Vec<Event> = (1..=120)
        .map(|n| {
            ev(
                id,
                n,
                EventKind::AgentText,
                json!({"text": format!("line {n}")}),
            )
        })
        .collect();
    a.events.insert(id.into(), evs);
    render(&mut a, 45, 20);
    press(&mut a, KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(a.scroll, TOP);
    press(&mut a, KeyCode::End, KeyModifiers::NONE);
    assert_eq!(a.scroll, 0);
    // The scrollbar's top row is the beginning, its last row the end.
    render(&mut a, 45, 20);
    let bars: Vec<Rect> = a
        .hits
        .borrow()
        .iter()
        .filter(|(_, h)| matches!(h, Hit::Bar(_)))
        .map(|(r, _)| *r)
        .collect();
    assert!(bars.len() > 3);
    let (first, last) = (bars[0], *bars.last().unwrap());
    a.click(Position::new(first.x, first.y));
    let top = a.scroll;
    assert!(top > 0);
    let mid = bars[bars.len() / 2];
    a.click(Position::new(mid.x, mid.y));
    assert!(a.scroll > 0 && a.scroll < top, "{} of {top}", a.scroll);
    a.click(Position::new(last.x, last.y));
    assert_eq!(a.scroll, 0);
}

#[test]
fn space_does_not_change_the_agent_but_enter_does() {
    let mut s = settings::Settings::new(
        settings::ROWS
            .iter()
            .map(|r| r.default.to_string())
            .collect(),
    );
    s.sel = s
        .visible()
        .iter()
        .position(|&i| settings::ROWS[i].key == "agent")
        .unwrap();
    let before = s.values.clone();
    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    assert!(matches!(
        s.key(k(KeyCode::Char(' '))),
        settings::Outcome::Stay
    ));
    assert_eq!(s.values, before);
    assert!(s.note.contains("Enter"), "{}", s.note);
    match s.key(k(KeyCode::Enter)) {
        settings::Outcome::Set("agent", v) => assert!(s.note.contains(&v), "{}", s.note),
        _ => panic!("Enter did not set the agent"),
    }
}

#[test]
fn ctrl_p_on_home_picks_for_the_next_thread_and_create_sends_it() {
    let (mut a, l) = app();
    let calls = answering(l);
    press(&mut a, KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert_eq!(calls.recv().unwrap().0, "agents.installed");
    let Some(Overlay::Model(p)) = a.overlay.take() else {
        panic!("no layer")
    };
    assert!(p.for_next());
    a.overlay = Some(Overlay::Model(p));
    // Row 1 is the model: right once picks the first named one.
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    press(&mut a, KeyCode::Right, KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.overlay.is_none());
    assert!(a.new_model.is_some(), "{:?}", a.new_model);
    type_str(&mut a, "do it");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let (method, params) = calls.recv().unwrap();
    assert_eq!(method, "thread.create");
    // What ripd's `CreateParams` takes: the choices are in the provider, not beside it.
    let p: rip_proto::CreateParams = serde_json::from_value(params.clone()).unwrap();
    assert_eq!(
        p.provider,
        Provider::Claude {
            permission_mode: Some(a.mode.clone()),
            model: a.new_model.clone(),
            effort: None,
        }
    );
    assert!(params.get("model").is_none() && params.get("permission_mode").is_none());
}

/// The Home layer's model and full access, as the TUI sends them, reach a real ripd and from it
/// the argv of `claude`.
#[test]
fn home_create_params_reach_claude_as_model_and_mode() {
    use std::os::unix::fs::PermissionsExt;
    // Next to the test binary in the usual layout; a separate build dir has it further up.
    let ripd = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|d| d.join("ripd"))
        .find(|p| p.is_file())
        .expect("build the workspace first (cargo build builds ripd)");
    let root = std::env::temp_dir().join(format!("r1-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bin, home, proj) = (root.join("bin"), root.join("home"), root.join("proj"));
    for d in [&bin, &home, &proj] {
        std::fs::create_dir_all(d).unwrap();
    }
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        "#!/bin/sh\necho \"$*\" >> \"$(dirname \"$0\")/argv\"\necho '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"c1\"}'\nwhile read -r l; do :; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _d = Kill(
        std::process::Command::new(&ripd)
            .env("RIPPERDOC_HOME", &home)
            .env("RIPPERDOC_NO_NOTIFY", "1")
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .spawn()
            .unwrap(),
    );
    let sock = home.join("ripd.sock");
    let t = Instant::now();
    let conn = loop {
        match Conn::open_at(&sock) {
            Ok(c) => break c,
            Err(e) => assert!(t.elapsed().as_secs() < 10, "ripd did not start: {e}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut a = App::new(conn);
    a.cwd = proj.display().to_string();
    a.mode = rip_proto::FULL_ACCESS.into();
    a.new_model = Some("sonnet".into());
    a.new_effort = Some("high".into());
    let created = a
        .conn
        .call("thread.create", a.create_params(&Some("go".into())))
        .unwrap();
    assert_eq!(created["provider"]["claude"]["model"], "sonnet");
    let t = Instant::now();
    let argv = loop {
        if let Ok(s) = std::fs::read_to_string(bin.join("argv")) {
            break s;
        }
        assert!(t.elapsed().as_secs() < 10, "claude was not started");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        argv.contains("--permission-mode bypassPermissions")
            && argv.contains("--model sonnet")
            && argv.contains("--effort high"),
        "{argv}"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_signal_is_remembered_for_the_main_loop() {
    SIGNAL.store(0, Ordering::Relaxed);
    catch_signals();
    // SAFETY: raises SIGTERM in this process, which `catch_signals` just took over.
    unsafe { libc::raise(libc::SIGTERM) };
    assert_eq!(SIGNAL.load(Ordering::Relaxed), libc::SIGTERM);
    SIGNAL.store(0, Ordering::Relaxed);
}

// ---- no panic at any size ------------------------------------------------------------------

const SWEEP: [(u16, u16); 12] = [
    (1, 1),
    (2, 2),
    (3, 3),
    (5, 3),
    (12, 6),
    (20, 8),
    (24, 12),
    (30, 16),
    (36, 24),
    (45, 30),
    (80, 24),
    (120, 40),
];

/// Every screen and layer, filled with something that has to be laid out.
fn scenes() -> Vec<(&'static str, App, UnixListener)> {
    let mut v = vec![];
    let mut add = |name, f: &dyn Fn(&mut App)| {
        let (mut a, l) = app();
        f(&mut a);
        v.push((name, a, l));
    };
    let busy = "7a7a7a7a-1";
    let ask = "8b8b8b8b-1";
    let qs = json!([{"question": "How should I format the output?", "header": "Format",
        "multiSelect": false, "options": [
            {"label": "Summary", "description": "Brief overview"},
            {"label": "Detailed", "description": "Full explanation"}]}]);
    add("home", &|a| {
        a.t3 = vec![];
    });
    add("home typing", &|a| a.set_input(MIXED.into()));
    add("home need chip", &|a| {
        a.upsert(thread(busy, State::AwaitingApproval));
    });
    add("home disconnected", &|a| a.connected = false);
    add("thread", &|a| {
        open(a, busy, State::Running);
        a.events.insert(
            busy.into(),
            vec![
                ev(busy, 1, EventKind::UserMsg, json!({"text": MIXED})),
                ev(
                    busy,
                    2,
                    EventKind::AgentText,
                    json!({"text": format!("## h\n\n- {MIXED}\n\n```\ncode\n```")}),
                ),
            ],
        );
        a.set_input(MIXED.into());
        a.attached = vec!["/tmp/x.png".into()];
    });
    add("thread approval", &|a| {
        open(a, busy, State::AwaitingApproval);
        a.events.insert(busy.into(), vec![request(busy, 1, None)]);
        a.upsert(thread("9c9c9c9c-1", State::AwaitingApproval));
    });
    add("thread approval choice", &|a| {
        open(a, busy, State::AwaitingApproval);
        a.events.insert(busy.into(), vec![request(busy, 1, None)]);
        a.choice = Some(Choice::Always);
    });
    add("thread question", &|a| {
        open(a, ask, State::AwaitingApproval);
        a.events
            .insert(ask.into(), vec![request(ask, 1, Some(qs.clone()))]);
    });
    add("thread disconnected", &|a| {
        open(a, busy, State::Idle);
        a.connected = false;
    });
    add("picker", &|a| {
        a.upsert(thread(busy, State::Idle));
        a.upsert(thread("9c9c9c9c-1", State::AwaitingApproval));
        a.overlay = Some(Overlay::Picker(Picker::default()));
    });
    add("picker need", &|a| {
        a.upsert(thread("9c9c9c9c-1", State::AwaitingApproval));
        a.overlay = Some(Overlay::Picker(Picker {
            need: true,
            confirm: Some("9c9c9c9c-1".into()),
            ..Picker::default()
        }));
    });
    add("import", &|a| {
        a.t3 = vec![rip_proto::T3Thread {
            t3_thread_id: "t".into(),
            title: "T3 conversation with a rather long title".into(),
            provider: "claudeAgent".into(),
            updated_at: "2026-12-04T10:20:30.000Z".into(),
            message_count: 42,
            archived: false,
            imported_thread: None,
            resumable: true,
        }];
        a.overlay = Some(Overlay::Import(Import::default()));
    });
    add("orch", &|a| {
        a.overlay = Some(Overlay::Orch(orch::Orch::Form(orch::Form {
            slug: MIXED.into(),
            prompt: MIXED.into(),
            field: 2,
            ..orch::Form::new(true)
        })));
    });
    add("settings", &|a| {
        let values = settings::ROWS
            .iter()
            .map(|r| r.default.to_string())
            .collect();
        let mut s = settings::Settings::new(values);
        s.sel = 19;
        a.overlay = Some(Overlay::Settings(s));
    });
    add("settings typing", &|a| {
        let values = settings::ROWS
            .iter()
            .map(|r| r.default.to_string())
            .collect();
        let mut s = settings::Settings::new(values);
        (s.typing, s.filter) = (true, "日本語🦀".into());
        a.overlay = Some(Overlay::Settings(s));
    });
    add("model", &|a| {
        open(a, busy, State::Idle);
        let t = a.cur().cloned().unwrap();
        a.overlay = Some(Overlay::Model(model::Pick::new(&t, (true, true))));
    });
    add("model home", &|a| {
        let dirs = vec![
            "/srv/a/very/long/project/directory/name".into(),
            "/p/x".into(),
        ];
        a.overlay = Some(Overlay::Model(model::Pick::for_new(
            (true, true),
            true,
            Some("opus"),
            None,
            ("default", false),
            dirs,
            "/p/x",
        )));
    });
    v
}

#[test]
fn no_screen_panics_at_any_size_down_to_one_cell() {
    let mut bad = vec![];
    for (name, mut a, _l) in scenes() {
        for (w, h) in SWEEP {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render(&mut a, w, h);
            }));
            if r.is_err() {
                bad.push(format!("{name} {w}x{h}"));
            }
        }
    }
    assert!(bad.is_empty(), "panicked: {bad:?}");
}

#[test]
fn the_screens_fit_in_45_and_120_columns() {
    let mut bad = vec![];
    for (name, mut a, _l) in scenes() {
        for (w, h) in [(45u16, 30u16), (120, 40)] {
            let text = render(&mut a, w, h);
            bad.extend(
                text.lines()
                    .filter(|l| l.width() > w as usize)
                    .map(|l| format!("{name} {w}: {l:?}")),
            );
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
