use super::*;
use ratatui::{Terminal, backend::TestBackend};

const NOW: i64 = 100_000;

fn c(id: &str, thread: &str, title: &str, start: i64, end: Option<(i64, i32)>) -> Cmd {
    Cmd {
        id: id.into(),
        start,
        text: format!("echo {id}"),
        end,
        err: None,
        thread: (!thread.is_empty()).then(|| (thread.into(), title.into())),
    }
}

fn thr(id: &str, title: &str, state: State, parent: Option<&str>) -> Thr {
    Thr {
        id: id.into(),
        title: title.into(),
        state,
        parent: parent.map(Into::into),
    }
}

fn shape(n: &[Node]) -> Vec<(&str, usize, St)> {
    n.iter()
        .map(|n| (n.id.as_str(), n.depth, n.state))
        .collect()
}

#[test]
fn children_stand_under_their_parent_in_order_of_first_command() {
    let cmds = [
        c("1", "kid2", "k2", NOW - 50, Some((NOW - 49, 0))),
        c("2", "root", "r", NOW - 40, Some((NOW - 39, 0))),
        c("3", "kid1", "k1", NOW - 30, None),
        c("4", "other", "o", NOW - 20, Some((NOW - 19, 1))),
        c("5", "grand", "g", NOW - 10, None),
    ];
    let info = [
        thr("root", "Root job", State::Running, None),
        thr("kid1", "Child one", State::Running, Some("root")),
        thr("kid2", "Child two", State::Idle, Some("root")),
        thr("grand", "", State::AwaitingApproval, Some("kid1")),
        thr("other", "Other", State::Failed, None),
    ];
    let n = tree(&cmds, &info, NOW);
    // `kid2` ran first, but its parent `root` comes before it; `kid1` after `kid2`.
    assert_eq!(
        shape(&n),
        vec![
            ("root", 0, St::Running),
            ("kid2", 1, St::Idle),
            ("kid1", 1, St::Running),
            ("grand", 2, St::Approval),
            ("other", 0, St::Failed),
        ]
    );
    // Title: ripd's, else the log's.
    assert_eq!(n[0].title, "Root job");
    assert_eq!(n[3].title, "g");
    // The running command wins over the newest one.
    assert_eq!(n[2].cmd, Some(2));
}

#[test]
fn a_parent_that_ran_nothing_is_shown_for_its_child() {
    let cmds = [c("1", "kid", "k", NOW - 5, None)];
    let info = [
        thr("boss", "Boss", State::Idle, None),
        thr("kid", "Kid", State::Running, Some("boss")),
    ];
    let n = tree(&cmds, &info, NOW);
    assert_eq!(
        shape(&n),
        vec![("boss", 0, St::Idle), ("kid", 1, St::Running)]
    );
    assert_eq!(n[0].cmd, None);
}

#[test]
fn without_ripd_every_thread_is_a_root_and_the_state_comes_from_the_log() {
    let cmds = [
        c("1", "a", "Alpha", NOW - 30, Some((NOW - 20, 0))),
        c("2", "b", "Beta", NOW - 25, None),
        c("3", "c", "Gamma", NOW - 24, Some((NOW - 22, 2))),
    ];
    let n = tree(&cmds, &[], NOW);
    assert_eq!(
        shape(&n),
        vec![
            ("a", 0, St::Idle),
            ("b", 0, St::Running),
            ("c", 0, St::Failed)
        ]
    );
    assert_eq!(n[1].title, "Beta");
}

#[test]
fn a_log_from_before_the_tags_is_one_agent_row() {
    let cmds = [c("1", "", "", NOW - 5, Some((NOW - 4, 0)))];
    let n = tree(&cmds, &[], NOW);
    assert_eq!(shape(&n), vec![("", 0, St::Idle)]);
    assert_eq!(n[0].title, "agent");
}

#[test]
fn quiet_threads_leave_unless_something_below_them_stays() {
    let old = NOW - STALE - 100;
    let cmds = [
        c("1", "old", "Old", old, Some((old + 1, 0))),
        c("2", "boss", "Boss", old, Some((old + 1, 0))),
        c("3", "kid", "Kid", NOW - 5, None),
    ];
    let info = [thr("kid", "Kid", State::Running, Some("boss"))];
    let n = tree(&cmds, &info, NOW);
    // `old` is quiet and goes; `boss` is quiet but its child runs.
    assert_eq!(
        shape(&n),
        vec![("boss", 0, St::Idle), ("kid", 1, St::Running)]
    );
}

#[test]
fn a_parent_cycle_ends_and_nothing_loops() {
    let cmds = [c("1", "a", "A", NOW - 5, None)];
    let info = [
        thr("a", "A", State::Running, Some("b")),
        thr("b", "B", State::Running, Some("a")),
    ];
    // Both are in a cycle, neither is a root: nothing is shown, and it returns.
    assert!(tree(&cmds, &info, NOW).is_empty());
}

fn shot(cmds: &[Cmd], nodes: &[Node], w: u16, h: u16, linked: bool) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let pal = Palette::ansi();
    let v = LView {
        cmds,
        nodes,
        now: NOW,
        tick: 0,
        pal: &pal,
        home: "/Users/me",
        linked,
    };
    term.draw(|f| draw(f, &v)).unwrap();
    let buf = term.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect()
}

#[test]
fn the_pane_lists_threads_with_state_command_and_children_indented() {
    let cmds = [
        c("1", "root", "r", NOW - 90, Some((NOW - 80, 0))),
        c("2", "kid", "k", NOW - 12, None),
    ];
    let info = [
        thr("root", "Root job", State::Idle, None),
        thr("kid", "Child one", State::Running, Some("root")),
    ];
    let nodes = tree(&cmds, &info, NOW);
    let rows = shot(&cmds, &nodes, 60, 8, true);
    let all = rows.join("\n");
    assert!(
        rows[0].contains("Lineage") && rows[0].contains("2 threads"),
        "{all}"
    );
    assert!(rows[0].contains("● 1"), "{all}");
    assert!(
        rows[2].contains("Root job") && rows[2].contains("idle 1m20s"),
        "{all}"
    );
    assert!(rows[3].contains("✓") && rows[3].contains("echo"), "{all}");
    assert!(
        rows[4].contains("└ ") && rows[4].contains("Child one"),
        "{all}"
    );
    assert!(rows[4].contains("running 0:12"), "{all}");
    assert!(rows[5].contains("▶"), "{all}");
    assert!(!all.contains("offline"), "{all}");
    assert!(shot(&cmds, &nodes, 60, 8, false)[1].contains("ripd offline"));
}

#[test]
fn tiny_panes_and_an_empty_log_do_not_panic() {
    assert!(shot(&[], &[], 40, 4, true)[2].contains("no commands yet"));
    let cmds = [c("1", "a", "A very long title indeed", NOW - 1, None)];
    let nodes = tree(&cmds, &[], NOW);
    for (w, h) in [(1, 1), (5, 2), (12, 3), (30, 10)] {
        shot(&cmds, &nodes, w, h, true);
    }
}
