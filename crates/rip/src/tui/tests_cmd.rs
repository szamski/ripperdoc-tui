//! Command cards and the drawer: the job state `rx` writes, which tool call belongs to which job,
//! what a card shows in each state, how it turns, and what `[open]` / Alt+t ask of Rex (a recording
//! stand-in, never the real `rex`).

use super::cards::{self, Card, Run};
use super::drawer::fake::Fake;
use super::jobs::{self, Call, Job, Jobs};
use super::tests_look::{app, draw, ev, open, text};
use super::theme as th;
use super::*;
use ratatui::style::Color;
use rip_proto::{Event, State};
use serde_json::json;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

/// The pid of a process that is there.
fn me() -> u32 {
    std::process::id()
}

/// One `S` line.
fn s(id: &str, start: i64, pid: u32, block: &str, call: &str, thread: &str, cmd: &str) -> String {
    format!("S\t{id}\t{start}\t{pid}\twork\t{block}\t{call}\t{thread}\t/p\trx · {cmd}\t{cmd}\n")
}

fn job(id: &str, call: &str, thread: &str, cmd: &str, start: i64) -> Job {
    Job {
        id: id.into(),
        call: call.into(),
        thread: thread.into(),
        cmd: cmd.into(),
        start,
        block: format!("block:{id}"),
        ..Job::default()
    }
}

#[test]
fn the_state_file_is_read_line_by_line() {
    let text = [
        s("1.10", 100, 7, "block:aa", "toolu_1", "t-1", "cargo test"),
        "this is not an event\n".into(),
        // A torn write, a number that is none, a newer format with an extra field.
        "S\t2.11\t1\n".into(),
        "S\t3.12\tx\t7\twork\tblock:bb\t\tt-1\t/p\tl\tc\n".into(),
        "E\t1.10\t160\t2\n".into(),
        "E\tgone\t1\t0\n".into(),
        s("4.13", 200, 8, "block:cc", "", "", "ls"),
        "P\t1.10\n".into(),
        "E\t4.13\t201\n".into(),
    ]
    .concat();
    let list = jobs::parse(&text);
    assert_eq!(list.len(), 2, "{list:?}");
    let a = &list[0];
    assert_eq!(
        (
            a.id.as_str(),
            a.start,
            a.pid,
            a.session.as_str(),
            a.block.as_str()
        ),
        ("1.10", 100, 7, "work", "block:aa")
    );
    assert_eq!((a.call.as_str(), a.thread.as_str()), ("toolu_1", "t-1"));
    assert_eq!(
        (a.cmd.as_str(), a.end, a.rc, a.pruned),
        ("cargo test", Some(160), Some(2), true)
    );
    // No call, no thread; its `E` line was cut short: it has not ended.
    let b = &list[1];
    assert_eq!((b.call.as_str(), b.thread.as_str(), b.end), ("", "", None));
    // Running is "no end and its rx is there".
    assert!(!b.running(|_| false) && b.running(|_| true));
    assert!(!a.running(|_| true));
}

#[test]
fn the_state_file_of_a_tui_is_named_by_its_block() {
    let home = std::env::var("HOME").unwrap();
    assert_eq!(
        jobs::state_file("block:ab-12"),
        Some(PathBuf::from(format!("{home}/.cache/rx/jobs-ab-12")))
    );
    // The id becomes a file name: nothing that could leave the folder.
    for bad in ["ab-12", "block:", "block:../x", "block:a/b", "block:a b"] {
        assert_eq!(jobs::state_file(bad), None, "{bad}");
    }
}

fn call(id: &str, cmd: &str, ts: i64) -> Call {
    Call {
        id: id.into(),
        cmd: cmd.into(),
        ts,
    }
}

#[test]
fn an_id_from_the_hook_beats_the_text_of_the_command() {
    // Two identical commands, the jobs began in the other order: the ids decide.
    let list = [
        job("j1", "toolu_b", "t-1", "make", 100),
        job("j2", "toolu_a", "t-1", "make", 101),
    ];
    let calls = [
        call("toolu_a", "make", 99_000),
        call("toolu_b", "make", 99_500),
    ];
    let hit = jobs::assign(&calls, &list, "t-1");
    assert_eq!(hit["toolu_a"], 1);
    assert_eq!(hit["toolu_b"], 0);
    // Even a command text that differs (the agent rewrote it): the id is what counts.
    let hit = jobs::assign(&[call("toolu_a", "something else", 0)], &list, "t-1");
    assert_eq!(hit["toolu_a"], 1);
}

#[test]
fn without_an_id_text_thread_and_time_decide() {
    let list = [
        job("j1", "", "t-1", "make", 100),
        job("j2", "", "t-2", "make", 100),
        job("j3", "", "t-1", "make", 105),
        job("j4", "", "t-1", "ls", 110),
    ];
    let hit = jobs::assign(
        &[
            call("a", "make", 99_000),
            call("b", "make", 99_000),
            call("c", "make", 99_000),
            call("d", "pwd", 99_000),
        ],
        &list,
        "t-1",
    );
    // Identical commands go in order, each job once; another thread's job is not ours.
    assert_eq!((hit["a"], hit["b"]), (0, 2));
    assert!(!hit.contains_key("c") && !hit.contains_key("d"), "{hit:?}");
    // A job from before the call is not its job (five seconds of slack for two clocks).
    let old = [job("j", "", "t-1", "make", 90)];
    assert!(jobs::assign(&[call("a", "make", 100_000)], &old, "t-1").is_empty());
    let near = [job("j", "", "t-1", "make", 96)];
    assert_eq!(
        jobs::assign(&[call("a", "make", 100_000)], &near, "t-1").len(),
        1
    );
    // A job with a call of its own is not given to another call.
    let owned = [job("j", "toolu_x", "t-1", "make", 100)];
    assert!(jobs::assign(&[call("a", "make", 99_000)], &owned, "t-1").is_empty());
    // An agent that wrote the wrapper itself: what is inside is the command.
    assert_eq!(
        jobs::key("RX_WINDOW=x RX_CALL=toolu_1 ~/.agents/bin/rx 'git status'"),
        "git status"
    );
    assert_eq!(jobs::key("  ls\t-l \n"), "ls -l");
}

fn bash(id: &str, seq: u64, ts: i64, cmd: &str) -> Event {
    Event {
        ts,
        ..ev(
            id,
            seq,
            EventKind::ToolCall,
            json!({"id": format!("t{seq}"), "name": "Bash", "input": {"command": cmd}}),
        )
    }
}

fn result(id: &str, seq: u64, ts: i64, of: u64, text: &str, err: bool) -> Event {
    Event {
        ts,
        ..ev(
            id,
            seq,
            EventKind::ToolResult,
            json!({"id": format!("t{of}"), "content": text, "is_error": err}),
        )
    }
}

/// The card of the call `t2` of `evs` against `list`.
fn card_of(evs: &[Event], list: &[Job], tails: &[(&str, &[&str])], alive: bool) -> Card {
    let tails: HashMap<String, Vec<String>> = tails
        .iter()
        .map(|(b, rows)| (b.to_string(), rows.iter().map(|r| r.to_string()).collect()))
        .collect();
    cards::build(evs, list, &tails, "t-1", 20_000, move |_| alive)
        .remove("t2")
        .expect("a card for t2")
}

#[test]
fn a_card_is_running_ok_or_failed() {
    let call = bash("t-1", 2, 10_000, "cargo test");
    let mut j = job("j1", "t2", "t-1", "cargo test", 10);
    j.pid = me();

    // Running: no result, its rx is there; its screen is the tail; ten seconds so far (ripd's clock).
    let c = card_of(
        std::slice::from_ref(&call),
        std::slice::from_ref(&j),
        &[("block:j1", &["Compiling a", "Compiling b"])],
        true,
    );
    assert_eq!(
        (c.run, c.secs, c.block.as_deref()),
        (Run::Running, 10, Some("block:j1"))
    );
    assert_eq!(c.tail, ["Compiling a", "Compiling b"]);

    // The job ended with status 0 and the result is not here yet: it is done.
    let mut ended = j.clone();
    ended.end = Some(14);
    ended.rc = Some(0);
    let c = card_of(std::slice::from_ref(&call), &[ended.clone()], &[], true);
    assert_eq!((c.run, c.secs, c.rc), (Run::Ok, 4, Some(0)));
    // ... and status 2: failed, with the code.
    ended.rc = Some(2);
    let c = card_of(std::slice::from_ref(&call), &[ended], &[], true);
    assert_eq!((c.run, c.rc), (Run::Failed, Some(2)));

    // The rx of the job is gone and left no end: cut short, not running forever.
    let c = card_of(
        std::slice::from_ref(&call),
        std::slice::from_ref(&j),
        &[],
        false,
    );
    assert_eq!(c.run, Run::Failed);

    // The result is the verdict, and its last rows are the output (the `Exit code` row is not one).
    let evs = [
        call.clone(),
        result("t-1", 3, 12_000, 2, "Exit code 101\nline 1\n\nline 2", true),
    ];
    let c = card_of(&evs, &[], &[], true);
    assert_eq!((c.run, c.rc, c.secs), (Run::Failed, Some(101), 2));
    assert_eq!(c.tail, ["line 1", "line 2"]);
    let evs = [call.clone(), result("t-1", 3, 12_000, 2, "all good", false)];
    let c = card_of(&evs, &[], &[], true);
    assert_eq!((c.run, c.block), (Run::Ok, None));

    // No job at all (no Rex): it runs until the result comes, and has no terminal to open.
    let c = card_of(&[call], &[], &[], true);
    assert_eq!((c.run, c.block), (Run::Running, None));
}

#[test]
fn a_pruned_job_has_no_terminal_left() {
    let call = bash("t-1", 2, 10_000, "ls");
    let mut j = job("j1", "t2", "t-1", "ls", 10);
    j.end = Some(11);
    j.rc = Some(0);
    j.pruned = true;
    assert_eq!(card_of(&[call], &[j], &[], true).block, None);
}

fn line_text(l: &ratatui::text::Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn card(run: Run, tail: &[&str]) -> Card {
    Card {
        cmd: "cargo test --workspace".into(),
        run,
        secs: 75,
        rc: (run == Run::Failed).then_some(101),
        tail: tail.iter().map(|t| t.to_string()).collect(),
        block: Some("block:j1".into()),
    }
}

#[test]
fn a_card_shows_its_state_in_one_line_and_opens_onto_its_output() {
    th::scoped(th::Theme::by_name("groknight").unwrap(), || {
        let ok = card(Run::Ok, &["test result: ok"]);
        // One line while closed: a mark, the command, how long, the button; nothing under it.
        let l = cards::render(&ok, false, Some(false), 60, 0);
        assert_eq!(l.len(), 1);
        let t = line_text(&l[0]);
        assert!(
            t.contains("cargo test --workspace")
                && t.contains("1m15s")
                && t.trim_end().ends_with("[open]"),
            "{t:?}"
        );
        // Open: its output behind a bar, the button says what a click does next.
        let l = cards::render(&ok, true, Some(true), 60, 0);
        assert_eq!(l.len(), 2);
        assert!(line_text(&l[0]).trim_end().ends_with("[close]"));
        assert!(line_text(&l[1]).contains("test result: ok"));

        // Failed: the exit code, and the tail in the error colour's bar.
        let bad = card(Run::Failed, &["error[E0308]", "  mismatched types"]);
        let l = cards::render(&bad, true, None, 60, 0);
        assert_eq!(l.len(), 3);
        let t = line_text(&l[0]);
        assert!(t.contains("exit 101") && !t.contains('['), "{t:?}");
        assert!(line_text(&l[2]).contains("mismatched types"));

        // Running: a spinner and the last rows of the screen (one fewer than the cap).
        let rows: Vec<String> = (1..=9).map(|i| format!("row {i}")).collect();
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let l = cards::render(&card(Run::Running, &rows), true, Some(false), 60, 3);
        assert_eq!(l.len(), 1 + jobs::TAIL_ROWS - 1);
        assert!(line_text(&l[4]).contains("row 9"), "{}", line_text(&l[4]));
        // No terminal: no button.
        let none = Card {
            block: None,
            ..card(Run::Ok, &[])
        };
        assert!(!line_text(&cards::render(&none, false, None, 60, 0)[0]).contains('['));
        // A narrow row clips the command and keeps the button.
        let t = line_text(&cards::render(&ok, false, Some(false), 30, 0)[0]);
        assert!(t.contains('…') && t.trim_end().ends_with("[open]"), "{t:?}");

        // A card has no fill: the person's message is the only surface.
        for l in cards::render(&bad, true, Some(false), 60, 0) {
            for s in &l.spans {
                assert!(
                    matches!(s.style.bg, None | Some(Color::Reset)),
                    "{:?} has a background",
                    s.content
                );
            }
        }
    });
}

/// A Rex that has this TUI's block in the window `main`, and the quiet window of the session.
fn rex(a: &mut App, file: &std::path::Path) -> Arc<Fake> {
    let f = Arc::new(Fake::new(&[
        ("main", &[("block:abc-1", "rip")]),
        (
            "rip-jobs",
            &[
                ("block:k0", "shell"),
                ("block:j1", "rx · a"),
                ("block:j2", "rx · b"),
            ],
        ),
    ]));
    a.jobs = Jobs::with(Some("block:abc-1".into()), f.clone());
    a.jobs.at(file.to_path_buf());
    f
}

fn state_file(tag: &str, body: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cmd-{tag}-{}", me()));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("jobs");
    std::fs::write(&p, body).unwrap();
    p
}

const ID: &str = "b2000001-1";

/// A thread with `cargo test` running (job `j1`) and `ls` done (job `j2`), and the failing `false`.
fn thread_with_jobs(a: &mut App, file: &std::path::Path) -> Arc<Fake> {
    open(a, ID, State::Running);
    let f = rex(a, file);
    a.events.insert(
        ID.into(),
        vec![
            ev(ID, 1, EventKind::UserMsg, json!({"text": "run the tests"})),
            bash(ID, 2, 0, "cargo test"),
            bash(ID, 4, 0, "ls"),
            result(ID, 5, 0, 4, "a.rs\nb.rs", false),
            bash(ID, 6, 0, "false"),
            result(ID, 7, 0, 6, "Exit code 1\nboom", true),
        ],
    );
    assert!(a.jobs.reload());
    f
}

fn thread_state() -> String {
    [
        s("1.1", 1, me(), "block:j1", "t2", ID, "cargo test"),
        s("2.2", 1, me(), "block:j2", "t4", ID, "ls"),
        "E\t2.2\t2\t0\n".to_string(),
    ]
    .concat()
}

fn shown(a: &mut App) -> String {
    text(&draw(a, 100, 24))
}

#[test]
fn the_running_card_sits_under_its_band_with_the_tail_and_a_failed_one_stays_open() {
    let (mut a, _l) = app();
    let file = state_file("view", &thread_state());
    thread_with_jobs(&mut a, &file);
    a.job_tail(
        "block:j1".into(),
        Some(vec!["Compiling a".into(), "Compiling b".into()]),
    );
    let screen = shown(&mut a);
    // Running: command, button, the screen of the job.
    assert!(
        screen.contains("cargo test") && screen.contains("[open]"),
        "{screen}"
    );
    assert!(screen.contains("Compiling b"), "{screen}");
    // Failed: open, with its output; the one that went well is one line away (in the count).
    assert!(
        screen.contains("false") && screen.contains("boom") && screen.contains("exit 1"),
        "{screen}"
    );
    assert!(!screen.contains("a.rs"), "{screen}");
}

#[test]
fn a_card_turns_with_the_jump_and_enter_and_with_a_click() {
    let (mut a, _l) = app();
    let file = state_file("turn", &thread_state());
    thread_with_jobs(&mut a, &file);
    let click_at = |a: &mut App, needle: &str| {
        let screen = shown(a);
        let (row, line) = screen
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(needle))
            .unwrap_or_else(|| panic!("no {needle:?} on\n{screen}"));
        a.mouse_event(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: line.find(needle).unwrap() as u16,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        });
    };
    // A finished command is in the count of its band; a click on the band lists the commands, each
    // a single line.
    let screen = shown(&mut a);
    assert!(!screen.contains("ls ·"), "{screen}");
    click_at(&mut a, "commands");
    let screen = shown(&mut a);
    assert!(
        screen.contains("ls ·") && !screen.contains("a.rs"),
        "{screen}"
    );
    // Ctrl+t unfolds everything: the output of the finished ones as well, and back.
    a.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    let screen = shown(&mut a);
    assert!(
        screen.contains("a.rs") && screen.contains("boom"),
        "{screen}"
    );
    a.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    // Ctrl+t resets the folds: the band is closed again.
    assert!(!shown(&mut a).contains("ls ·"));
    click_at(&mut a, "commands");
    assert!(!shown(&mut a).contains("a.rs"));

    // Enter on the `ls` card (the jump went to it) opens it, Enter again closes it.
    let ls_row = a
        .card_rows
        .iter()
        .find(|c| c.block.as_deref() == Some("block:j2"))
        .unwrap()
        .row;
    a.block_at = Some(ls_row);
    assert!(a.fold_at_cursor());
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let screen = shown(&mut a);
    assert!(
        screen.contains("a.rs") && screen.contains("b.rs"),
        "{screen}"
    );
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!shown(&mut a).contains("a.rs"));
    // A click on the card's band does the same.
    click_at(&mut a, "ls ·");
    assert!(shown(&mut a).contains("a.rs"));
}

/// The drawer's helper thread answers on the channel; hand it to the app.
fn settle(a: &mut App) {
    let m =
        a.rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    a.net(m);
}

#[test]
fn open_moves_the_job_to_the_drawer_and_another_replaces_it() {
    let (mut a, _l) = app();
    let file = state_file("open", &thread_state());
    let f = thread_with_jobs(&mut a, &file);
    shown(&mut a);

    // Click `[open]` on the running card: its block goes under the TUI, a third of the window.
    let screen = shown(&mut a);
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("cargo test") && l.contains("[open]"))
        .unwrap();
    let col = line.find("[open]").unwrap();
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col as u16,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    });
    settle(&mut a);
    assert_eq!(a.jobs.shown.as_deref(), Some("block:j1"));
    assert_eq!(f.blocks("main"), ["block:abc-1", "block:j1"]);
    assert!(
        f.calls()
            .iter()
            .any(|c| c.starts_with("move block:j1 below block:abc-1 --ratio 35")),
        "{:?}",
        f.calls()
    );
    // The card says so, and its button now closes.
    let screen = shown(&mut a);
    assert!(screen.contains("[close]"), "{screen}");

    // Another job replaces it: one split at most; the first goes back to the quiet window.
    a.open_job("block:j2".into());
    settle(&mut a);
    assert_eq!(a.jobs.shown.as_deref(), Some("block:j2"));
    assert_eq!(f.blocks("main"), ["block:abc-1", "block:j2"]);
    assert!(f.blocks("rip-jobs").contains(&"block:j1".to_string()));

    // The one that is shown, asked for again, goes away: nothing open, no drawer.
    a.open_job("block:j2".into());
    settle(&mut a);
    assert_eq!(a.jobs.shown, None);
    assert_eq!(f.blocks("main"), ["block:abc-1"]);
}

#[test]
fn alt_t_opens_the_drawer_on_the_newest_command_and_closes_it() {
    let (mut a, _l) = app();
    let file = state_file("alt", &thread_state());
    let f = thread_with_jobs(&mut a, &file);
    shown(&mut a);
    a.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
    settle(&mut a);
    // The newest job of this thread that still has its terminal.
    assert_eq!(a.jobs.shown.as_deref(), Some("block:j2"));
    a.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
    settle(&mut a);
    assert_eq!(a.jobs.shown, None);
    assert_eq!(f.blocks("main"), ["block:abc-1"]);

    // A job of another thread is not this one's.
    let other = state_file(
        "alt2",
        &s("9.9", 1, me(), "block:j1", "", "t-other", "make"),
    );
    let (mut b, _l2) = app();
    open(&mut b, ID, State::Idle);
    let f = rex(&mut b, &other);
    assert!(b.jobs.reload());
    b.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
    assert!(b.status.contains("no command"), "{}", b.status);
    assert!(f.calls().is_empty());
}

#[test]
fn outside_rex_there_is_no_drawer_and_a_card_waits_for_its_result() {
    let (mut a, _l) = app();
    open(&mut a, ID, State::Running);
    a.jobs = Jobs::with(None, Arc::new(Fake::new(&[])));
    a.events.insert(
        ID.into(),
        vec![
            ev(ID, 1, EventKind::UserMsg, json!({"text": "go"})),
            bash(ID, 2, 0, "sleep 5"),
        ],
    );
    let screen = shown(&mut a);
    assert!(
        screen.contains("sleep 5") && !screen.contains("[open]"),
        "{screen}"
    );
    a.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
    assert!(a.status.contains("not in Rex"), "{}", a.status);
    // The result arrives: the card is done and shows it.
    a.events
        .get_mut(ID)
        .unwrap()
        .push(result(ID, 3, 5_000, 2, "Exit code 3\nnope", true));
    let screen = shown(&mut a);
    assert!(
        screen.contains("exit 3") && screen.contains("nope"),
        "{screen}"
    );
}

#[test]
fn only_running_cards_in_view_are_read_and_a_screen_is_kept_when_it_changes() {
    let (mut a, _l) = app();
    let file = state_file("watch", &thread_state());
    let f = thread_with_jobs(&mut a, &file);
    // Not drawn yet: nothing to read.
    assert!(a.jobs.watch.is_empty());
    shown(&mut a);
    // The running `cargo test` is in view; the ones that ended are not read.
    assert_eq!(a.jobs.watch, ["block:j1"]);
    a.jobs_poll();
    let m =
        a.rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    assert!(
        matches!(&m, Msg::Tail(b, Some(rows)) if b == "block:j1" && rows == &["line 1", "line 2", "line 3"]),
        "{:?}",
        matches!(m, Msg::Tail(..))
    );
    a.net(m);
    assert_eq!(a.jobs.tails["block:j1"], ["line 1", "line 2", "line 3"]);
    assert!(a.jobs_poll(), "a new screen draws again");
    assert!(
        f.calls()
            .iter()
            .filter(|c| c.starts_with("capture "))
            .all(|c| c.contains("-b block:j1"))
    );
    // Half a second between reads, not one per frame.
    a.jobs_poll();
    assert!(
        a.rx.recv_timeout(std::time::Duration::from_millis(100))
            .is_err()
    );
    // The same screen again changes nothing.
    a.job_tail(
        "block:j1".into(),
        Some(vec!["line 1".into(), "line 2".into(), "line 3".into()]),
    );
    assert!(!a.jobs_poll());
    // Leaving the transcript stops the reading.
    a.screen = Screen::Home;
    a.jobs_poll();
    assert!(a.jobs.watch.is_empty());
}

#[test]
fn a_file_that_grows_is_read_again_and_one_that_is_gone_is_an_empty_list() {
    let (mut a, _l) = app();
    let file = state_file("grow", &thread_state());
    thread_with_jobs(&mut a, &file);
    assert_eq!(a.jobs.list.len(), 2);
    assert!(!a.jobs.reload(), "unchanged");
    let rev = a.jobs.rev;
    let mut body = thread_state();
    body.push_str("E\t1.1\t9\t0\n");
    std::fs::write(&file, body).unwrap();
    assert!(a.jobs.reload());
    assert_eq!(a.jobs.list[0].rc, Some(0));
    assert!(a.jobs.rev > rev);
    std::fs::remove_file(&file).unwrap();
    // A missing file is not an error: no jobs.
    assert!(a.jobs.reload());
    assert!(a.jobs.list.is_empty());
}
