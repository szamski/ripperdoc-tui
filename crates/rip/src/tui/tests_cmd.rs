//! Command cards and the drawer: the job state `rx` writes, which tool call belongs to which job,
//! what a card shows in each state, how it turns, and what `[open]` / Ctrl+Shift+t ask of Rex (a recording
//! stand-in, never the real `rex`).

use super::cards::{self, Card, Run};
use super::drawer::fake::Fake;
use super::jobs::{self, Call, Job, Jobs, Live};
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
    cards::build(
        evs,
        list,
        &tails,
        &HashMap::new(),
        "t-1",
        20_000,
        move |_| alive,
    )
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
fn a_running_card_offers_the_port_rex_names_else_the_one_its_output_says() {
    let call = bash("t-1", 2, 10_000, "npm run dev");
    let mut j = job("j1", "t2", "t-1", "npm run dev", 10);
    j.pid = me();
    let tails: HashMap<String, Vec<String>> = [(
        "block:j1".to_string(),
        vec!["Local: http://localhost:3000/".to_string()],
    )]
    .into();
    let url = |ports: &[(&str, &[&str])], list: &[Job]| {
        let ports = ports
            .iter()
            .map(|(b, u)| (b.to_string(), u.iter().map(|u| u.to_string()).collect()))
            .collect();
        cards::build(
            std::slice::from_ref(&call),
            list,
            &tails,
            &ports,
            "t-1",
            20_000,
            |_| true,
        )
        .remove("t2")
        .unwrap()
        .url
    };
    let list = [j.clone()];
    // Rex knows the sockets: its word counts, not the output's.
    let rex = [("block:j1", &["http://localhost:5173"][..])];
    assert_eq!(url(&rex, &list).as_deref(), Some("http://localhost:5173"));
    // Rex has not said (no events, no scan yet): the output does.
    assert_eq!(url(&[], &list).as_deref(), Some("http://localhost:3000/"));
    // Rex says nothing listens: no button, whatever the output says.
    assert_eq!(url(&[("block:j1", &[])], &list), None);
    // Only a command that runs has one.
    j.end = Some(14);
    j.rc = Some(0);
    assert_eq!(url(&rex, &[j]), None);

    // The button sits left of `[open]`, and the right edge stays where the others end.
    let mut card = card(Run::Running, &[]);
    card.url = Some("http://localhost:5173".into());
    assert_eq!(cards::url_button("http://[::1]:5173/app"), "[open :5173]");
    for w in [50usize, 70, 110] {
        let t = line_text(&cards::render(&card, false, Some(false), w, 0)[0]);
        assert!(t.trim_end().ends_with("[open :5173]  [open]"), "{t:?}");
        assert_eq!(
            t.trim_end().chars().count(),
            w - crate::tui::layout::PAD_RIGHT as usize
        );
    }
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
        gone: false,
        url: None,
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
        // A double click: the first one selects the block, the second opens it.
        for _ in 0..2 {
            a.mouse_event(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: line.find(needle).unwrap() as u16,
                row: row as u16,
                modifiers: KeyModifiers::NONE,
            });
        }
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
fn open_shows_the_window_of_a_running_job_and_the_file_of_one_that_ended() {
    let (mut a, _l) = app();
    let file = state_file("open", &thread_state());
    let f = thread_with_jobs(&mut a, &file);
    // The output of `ls` (job j2, ended) is kept by `rx`.
    let out = file.with_file_name("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("2.2.log"), "a.rs\nb.rs\n").unwrap();
    a.jobs.out = Some(out);
    a.jobs.stamp_reset();
    assert!(a.jobs.reload());
    shown(&mut a);

    // Click `[open]` on the running card: a pane under the TUI that reads its window (a Rex block
    // cannot move from the session of the jobs to ours), a third of the window.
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
    let run = f
        .calls()
        .into_iter()
        .find(|c| c.starts_with("run "))
        .unwrap();
    assert!(
        run.contains("-b block:abc-1 --split=below --ratio 35")
            && run.contains("rex capture")
            && run.contains("'block:j1'"),
        "{run}"
    );
    assert_eq!(f.blocks("main").len(), 2, "{:?}", f.blocks("main"));
    // The card says so, and its button now closes.
    let screen = shown(&mut a);
    assert!(screen.contains("[close]"), "{screen}");

    // The ended one shows its file, in a pane that replaces the first: one split at most.
    a.open_job("block:j2".into());
    settle(&mut a);
    assert_eq!(a.jobs.shown.as_deref(), Some("block:j2"));
    let run = f
        .calls()
        .into_iter()
        .rfind(|c| c.starts_with("run "))
        .unwrap();
    assert!(
        run.contains("view") && run.contains("2.2.log") && !run.contains("rex capture"),
        "{run}"
    );
    assert_eq!(f.blocks("main").len(), 2, "{:?}", f.blocks("main"));

    // The one that is shown, asked for again, goes away: nothing open, no drawer.
    a.open_job("block:j2".into());
    settle(&mut a);
    assert_eq!(a.jobs.shown, None);
    assert_eq!(f.blocks("main"), ["block:abc-1"]);
}

#[test]
fn open_focuses_the_split_of_a_running_job_that_sits_beside_the_tui() {
    let (mut a, _l) = app();
    let file = state_file("split", &thread_state());
    let f = thread_with_jobs(&mut a, &file);
    // `rx` made the split in the TUI's own window: no drawer, nothing to mirror.
    f.windows.lock().unwrap()[0]
        .1
        .push(("block:j1".into(), "cargo test · t".into()));
    a.open_job("block:j1".into());
    settle(&mut a);
    let calls = f.calls();
    assert!(
        calls.iter().any(|c| c == "focus -s session:1 block:j1"),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|c| c.starts_with("run ")), "{calls:?}");
    assert_eq!(a.jobs.shown, None);
    assert_eq!(f.blocks("main").len(), 2, "{:?}", f.blocks("main"));
}

#[test]
fn alt_t_opens_the_drawer_on_the_newest_command_and_closes_it() {
    let (mut a, _l) = app();
    let file = state_file("alt", &thread_state());
    let f = thread_with_jobs(&mut a, &file);
    shown(&mut a);
    a.key(KeyEvent::new(
        KeyCode::Char('t'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    settle(&mut a);
    // The newest job of this thread that has anything to show.
    assert_eq!(a.jobs.shown.as_deref(), Some("block:j2"));
    a.key(KeyEvent::new(
        KeyCode::Char('t'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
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
    b.key(KeyEvent::new(
        KeyCode::Char('t'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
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
    a.key(KeyEvent::new(
        KeyCode::Char('t'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert!(a.status.contains("no command"), "{}", a.status);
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

/// The pid of a process that is not there (any more).
fn dead() -> u32 {
    let mut c = std::process::Command::new("true").spawn().unwrap();
    let pid = c.id();
    c.wait().unwrap();
    pid
}

#[test]
fn a_job_that_outlived_its_rx_is_what_rex_says_of_its_block() {
    let call = bash("t-1", 2, 10_000, "npm run dev");
    let told = result("t-1", 3, 610_000, 2, "Exit code 124\nstarted", true);
    let mut j = job("j1", "t2", "t-1", "npm run dev", 10);
    // `rx` gave up waiting after ten minutes (124): the file says failed, Rex has not been asked.
    j.end = Some(610);
    j.rc = Some(124);
    let build = |j: &Job| {
        card_of(
            &[call.clone(), told.clone()],
            std::slice::from_ref(j),
            &[("block:j1", &["ready on :3000"])],
            true,
        )
    };
    let c = build(&j);
    assert_eq!((c.run, c.rc, c.gone), (Run::Failed, Some(124), false));
    // It still runs: a running card with its screen and its terminal, clocked from the start.
    j.live = Some(Live::Running);
    let c = build(&j);
    assert_eq!((c.run, c.secs, c.rc), (Run::Running, 10, None));
    assert_eq!(c.block.as_deref(), Some("block:j1"));
    assert_eq!(c.tail, ["ready on :3000"]);
    // It ended since: its status, its last screen (the agent was told what was before).
    j.live = Some(Live::Ended(0));
    let c = build(&j);
    assert_eq!((c.run, c.rc), (Run::Ok, Some(0)));
    assert_eq!(c.tail, ["ready on :3000"]);
    j.live = Some(Live::Ended(3));
    assert_eq!((build(&j).run, build(&j).rc), (Run::Failed, Some(3)));
    // The window is gone: what the agent was told, no terminal, and it says so.
    j.live = Some(Live::Gone);
    let c = build(&j);
    assert_eq!((c.run, c.block.clone(), c.gone), (Run::Failed, None, true));
    assert_eq!(c.tail, ["started"]);
    let line = line_text(&cards::render(&c, true, None, 60, 0)[0]);
    assert!(
        line.contains("window closed") && !line.contains("exit"),
        "{line}"
    );
    // A job that has an end line and was waited for is not asked about.
    let mut plain = job("j1", "t2", "t-1", "npm run dev", 10);
    plain.end = Some(14);
    plain.rc = Some(0);
    plain.live = Some(Live::Gone);
    assert!(!build(&plain).gone);
}

#[test]
fn after_a_restart_the_jobs_in_the_file_are_asked_about_and_follow_the_events() {
    let (mut a, _l) = app();
    let gone = dead();
    let file = state_file(
        "revive",
        &[
            // `rx` gave up after 600 s, the program runs.
            s("1.1", 1, me(), "block:j1", "t2", "t-1", "npm run dev"),
            "E\t1.1\t601\t124\n".into(),
            // `rx` was killed with its agent: its window is gone / its program ended with 3.
            s("2.2", 1, gone, "block:j2", "t4", "t-1", "sleep 9"),
            s("3.3", 1, gone, "block:j3", "t6", "t-1", "make"),
        ]
        .concat(),
    );
    open(&mut a, ID, State::Running);
    let f = rex(&mut a, &file);
    let wait = |b: &str, r: &str| {
        f.waits.lock().unwrap().insert(b.into(), Err(r.to_string()));
    };
    wait(
        "block:j1",
        "Error: wait timed out after 300ms: context deadline exceeded",
    );
    wait(
        "block:j2",
        "Error: block or window target \"block:j2\" not found",
    );
    wait("block:j3", "Error: exit status 3");
    // The program of j1 exits a moment later (the stream says; a late `Running` does not undo it).
    let exit = r#"{"type":"session_event","payload":{"session_id":"session:1","event":{"type":"block_event","payload":{"block_id":"block:j1","name":"child_exited","payload":{"exit_code":0}}}}}"#;
    *f.stream.lock().unwrap() = Some(Box::new(std::io::Cursor::new(format!("{exit}\n"))));
    let evs = [
        bash(ID, 2, 0, "npm run dev"),
        bash(ID, 4, 0, "sleep 9"),
        bash(ID, 6, 0, "make"),
    ];
    let cards = |a: &App| {
        cards::build(
            &evs,
            &a.jobs.list,
            &a.jobs.tails,
            &a.jobs.ports,
            "t-1",
            20_000,
            jobs::alive,
        )
    };
    let t = std::time::Instant::now();
    loop {
        a.jobs_poll();
        while let Ok(m) = a.rx.try_recv() {
            a.net(m);
        }
        let c = cards(&a);
        if (c["t2"].run, c["t4"].gone, c["t6"].rc) == (Run::Ok, true, Some(3))
            && a.jobs.tails.contains_key("block:j1")
        {
            break;
        }
        assert!(t.elapsed().as_secs() < 5, "{:?}", a.jobs.list);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let c = cards(&a);
    assert_eq!(
        (c["t2"].rc, c["t2"].tail.len()),
        (Some(0), 3),
        "ended: last screen"
    );
    assert_eq!(
        (c["t4"].run, c["t4"].block.clone()),
        (Run::Failed, None),
        "gone"
    );
    assert_eq!(c["t6"].run, Run::Failed, "ended with 3");
    // The last screen of the two programs that ended was read once each; the window that is gone,
    // and what nobody looks at, was not.
    let mut reads: Vec<String> = f
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("capture "))
        .map(|c| c.split(" ").nth(4).unwrap().to_string())
        .collect();
    reads.sort();
    assert_eq!(reads, ["block:j1", "block:j3"]);
}

#[test]
fn a_command_run_in_rx_itself_has_its_output_file_for_a_screen_and_for_the_drawer() {
    let (mut a, _l) = app();
    open(&mut a, ID, State::Running);
    let dir = std::env::temp_dir().join(format!("cmd-local-{}", me()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("jobs");
    // No session, no block: `rx` ran it itself, and it runs (its `rx` is this process).
    std::fs::write(
        &file,
        format!(
            "S\tL1\t1\t{}\t\t\tt2\tt-1\t/p\trx · cargo test\tcargo test\n",
            me()
        ),
    )
    .unwrap();
    std::fs::write(dir.join("L1.log"), "Compiling a\n\nCompiling b\n").unwrap();
    let f = rex(&mut a, &file);
    a.jobs.out = Some(dir.clone());
    assert!(a.jobs.reload());
    a.events.insert(
        ID.into(),
        vec![
            ev(ID, 1, EventKind::UserMsg, json!({"text": "go"})),
            bash(ID, 2, 0, "cargo test"),
        ],
    );
    let screen = shown(&mut a);
    // A card with a button (the file is what it opens) and nothing in Rex to read.
    assert!(
        screen.contains("cargo test") && screen.contains("[open]"),
        "{screen}"
    );
    assert_eq!(a.jobs.watch, ["log:L1"]);
    a.jobs_poll();
    let m =
        a.rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    assert!(
        matches!(&m, Msg::Tail(h, Some(rows)) if h == "log:L1" && rows == &["Compiling a", "Compiling b"]),
        "{:?}",
        matches!(m, Msg::Tail(..))
    );
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    // `[open]` puts the file in the drawer.
    a.open_job("log:L1".into());
    settle(&mut a);
    assert_eq!(a.jobs.shown.as_deref(), Some("log:L1"));
    let run = f
        .calls()
        .into_iter()
        .find(|c| c.starts_with("run "))
        .unwrap();
    assert!(run.contains("L1.log"), "{run}");
}

#[test]
fn a_job_that_ended_after_rx_gave_up_shows_the_last_rows_of_its_log() {
    let call = bash("t-1", 2, 10_000, "npm run dev");
    let told = result("t-1", 3, 610_000, 2, "Exit code 124\nstarted", true);
    // rx gave up (124); the window ended it later with the real status and closed.
    let mut j = job("j1", "t2", "t-1", "npm run dev", 10);
    j.end = Some(900);
    j.rc = Some(2);
    j.waited_out = true;
    j.pruned = true;
    j.log = true;
    let c = card_of(
        &[call.clone(), told.clone()],
        std::slice::from_ref(&j),
        &[("log:j1", &["Error: port in use"])],
        true,
    );
    assert_eq!((c.run, c.rc), (Run::Failed, Some(2)));
    assert_eq!(c.tail, ["Error: port in use"]);
    // The window is closed: the card opens the file, and there is no "window closed" to say.
    assert_eq!((c.block.as_deref(), c.gone), (Some("log:j1"), false));
    // Without the file there is nothing to open and nothing but the result to show.
    j.log = false;
    let c = card_of(&[call, told], &[j], &[], true);
    assert_eq!((c.block, c.tail), (None, vec!["started".to_string()]));
}

#[test]
fn a_job_run_in_rx_itself_is_never_asked_about_and_a_broken_stream_is_noticed() {
    use std::io::Write;
    let (mut a, _l) = app();
    let file = state_file("evfile", &s("1.1", 1, me(), "", "t2", "t-1", "cargo test"));
    open(&mut a, ID, State::Running);
    let f = rex(&mut a, &file);
    let (r, w) = std::io::pipe().unwrap();
    *f.stream.lock().unwrap() = Some(Box::new(std::io::BufReader::new(r)));
    // The first turn reads the file. No job has a window: Rex has nothing to say, no stream.
    a.jobs_poll();
    assert!(a.jobs.stream.is_none());
    assert_eq!(a.jobs.list.len(), 1);
    // A command `rx` runs itself makes no Rex event: its end is seen all the same.
    let mut body = std::fs::read_to_string(&file).unwrap();
    body.push_str("E\t1.1\t9\t0\n");
    std::fs::write(&file, body).unwrap();
    a.jobs_poll();
    assert_eq!(a.jobs.list[0].end, Some(9));
    // Rex is not asked about it either.
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    // A job that has a window: the events of its session (`work`) are listened to.
    let mut body = std::fs::read_to_string(&file).unwrap();
    body.push_str(&s("2.2", 2, me(), "block:b2", "t4", "t-1", "make"));
    body.push_str("E\t2.2\t9\t0\n");
    std::fs::write(&file, body).unwrap();
    a.jobs_poll();
    assert!(a.jobs.stream.is_some());
    // The session the job lives in (the `work` of `s`), not the TUI's own.
    assert_eq!(*f.listened.lock().unwrap(), ["work"]);
    (&w).write_all(b"{}\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    a.jobs_poll();
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    // The stream breaks: it is let go of.
    drop(w);
    let t = std::time::Instant::now();
    while a.jobs.stream.is_some() {
        a.jobs_poll();
        assert!(
            t.elapsed().as_secs() < 5,
            "the end of the stream was not noticed"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
