//! Home v2 and the resume list: the empty Home, the where-chips and their popovers (machine, folder,
//! branch), the branch of a thread, and the days, the host tags and the machine filter of the list.

use super::{
    chips::{self, Chip, Pop},
    screens::{self, NOW, peer},
    tests_feel::{app, ctrl, press, render, typed},
    *,
};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use rip_proto::State;

fn click(a: &mut App, column: u16, row: u16) {
    a.mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

/// Where `needle` starts on the screen (column, row).
fn at(screen: &str, needle: &str) -> (u16, u16) {
    screen
        .lines()
        .enumerate()
        .find_map(|(y, l)| {
            l.find(needle)
                .map(|b| (l[..b].chars().count() as u16, y as u16))
        })
        .unwrap_or_else(|| panic!("no {needle:?}\n{screen}"))
}

/// A Home whose folder is a git repo (`main`, `feature`).
fn in_repo(name: &str) -> (App, std::os::unix::net::UnixListener, String) {
    let (mut a, l) = app();
    let dir = chips::tests::repo(name);
    a.cwd = dir.clone();
    a.branch = super::git_branch(&dir);
    a.t3 = vec![];
    (a, l, dir)
}

fn popover(a: &App) -> &Pop {
    a.chips.pop.as_ref().expect("a popover is open")
}

/// The open branch popover's (list, current, selected row), copied.
fn branches(a: &App) -> (Vec<String>, Option<String>, usize) {
    let Pop::Branch {
        list, current, sel, ..
    } = popover(a)
    else {
        panic!("branches")
    };
    (list.clone(), current.clone(), *sel)
}

/// Moves the cursor of the open branch popover to `name`.
fn go_to(a: &mut App, name: &str) {
    let (list, _, sel) = branches(a);
    let to = list.iter().position(|b| b == name).unwrap();
    for _ in 0..to.abs_diff(sel) {
        press(a, if to > sel { KeyCode::Down } else { KeyCode::Up });
    }
}

#[test]
fn a_home_with_no_thread_says_how_to_start_and_lists_the_machines() {
    let (mut a, _l) = screens::home_empty();
    let t = render(&mut a, 120, 40);
    for want in [
        "NO THREADS YET",
        "1  Tab picks where: machine · folder · branch",
        "2  type the task below, Enter starts it",
        "3  Ctrl+r finds it later, on every machine",
        "MACHINES",
        "this machine",
        "◇ mikrus  online",
        "◇ lab  offline",
    ] {
        assert!(t.contains(want), "lacks {want:?}\n{t}");
    }
    assert!(!t.contains("RECENT THREADS"), "{t}");
    // The header of the how-to is level with START.
    let (y, line) = (
        at(&t, "START").1,
        t.lines().nth(at(&t, "START").1 as usize).unwrap(),
    );
    assert!(line.contains("NO THREADS YET"), "{t}");
    assert!(
        t.lines()
            .nth(y as usize + 1)
            .unwrap()
            .contains("1  Tab picks"),
        "{t}"
    );
}

#[test]
fn the_menu_has_settings_and_help_after_orchestrate() {
    let (mut a, _l) = app();
    a.t3 = vec![];
    let items = a.items();
    assert_eq!(items[3], Item::Settings);
    assert_eq!(items[4], Item::Help);
    // (Settings is the layer F2 opens: `activate` calls the same function.)
    a.menu = 4;
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.overlay, Some(Overlay::List(_))));
}

#[test]
fn the_where_row_fits_a_phone_and_a_wide_terminal() {
    let (mut a, _l) = screens::home();
    for w in [45u16, 80, 140] {
        let t = render(&mut a, w, 30);
        let line = t
            .lines()
            .find(|l| l.contains('◇') && l.contains('▸') && l.contains('⎇'))
            .unwrap_or_else(|| panic!("{w}: no chips\n{t}"));
        assert!(line.chars().count() <= w as usize, "{w}: {line}");
    }
    let wide = render(&mut a, 140, 30);
    assert!(
        wide.contains("new thread in") && wide.contains("Tab  change where"),
        "{wide}"
    );
}

#[test]
fn tab_on_an_empty_prompt_focuses_the_chips_and_with_text_it_does_not() {
    let (mut a, _l) = app();
    a.t3 = vec![];
    a.input = "x".into();
    press(&mut a, KeyCode::Tab);
    assert_eq!(a.chips.focus, None);
    a.input.clear();
    press(&mut a, KeyCode::Tab);
    assert_eq!(a.chips.focus, Some(Chip::Machine));
    press(&mut a, KeyCode::Right);
    press(&mut a, KeyCode::Right);
    press(&mut a, KeyCode::Right);
    assert_eq!(a.chips.focus, Some(Chip::Branch));
    press(&mut a, KeyCode::Left);
    assert_eq!(a.chips.focus, Some(Chip::Folder));
    // Esc goes back to the prompt; a letter goes back and is typed.
    press(&mut a, KeyCode::Esc);
    assert_eq!(a.chips.focus, None);
    press(&mut a, KeyCode::Tab);
    typed(&mut a, "hi");
    assert_eq!((a.chips.focus, a.input.as_str()), (None, "hi"));
}

#[test]
fn the_machine_popover_picks_a_host_and_goes_on_to_its_folders() {
    let (mut a, _l) = app();
    a.t3 = vec![];
    peer(&mut a, "mikrus", true);
    peer(&mut a, "lab", false);
    let mut t = screens::thread("mikrus/m1", State::Idle, "api work", 5);
    t.cwd = "/srv/api".into();
    a.upsert(t);
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Enter);
    assert!(matches!(popover(&a), Pop::Machine { sel: 0 }));
    let screen = render(&mut a, 120, 40);
    for want in [
        "MACHINE",
        "this machine",
        "◇ mikrus",
        "online · 0 running",
        "◇ lab",
        "offline",
        "+ link a machine…",
    ] {
        assert!(screen.contains(want), "lacks {want:?}\n{screen}");
    }
    // An offline host is refused with the reason, and the popover stays.
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(a.chips.note.contains("lab is offline") && a.new_at.is_none());
    // The row to link one is a hint, not a flow.
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(a.chips.note.contains("rip host link"));
    assert!(render(&mut a, 120, 40).contains("rip host link"));
    // A host that answers: the next thread goes there, and its folders open.
    press(&mut a, KeyCode::Up);
    press(&mut a, KeyCode::Up);
    press(&mut a, KeyCode::Up);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.new_at, Some((0, "/srv/api".to_string())));
    let Pop::Folder { host, dirs, .. } = popover(&a) else {
        panic!("the folders of the host")
    };
    assert_eq!(*host, Some(0));
    assert_eq!(dirs[0], "/srv/api");
    let screen = render(&mut a, 120, 40);
    assert!(
        screen.contains("FOLDER ON MIKRUS") && screen.contains("› type a path…"),
        "{screen}"
    );
    // The chips show it: the host's name, its folder, no branch to switch there.
    let row = screen
        .lines()
        .find(|l| l.contains("new thread in"))
        .unwrap();
    assert!(
        row.contains("◇ mikrus ▾") && row.contains("/srv/api") && row.contains("⎇ default"),
        "{row}"
    );
    assert_eq!(a.new_place(), (Some(0), "/srv/api".to_string()));
}

#[test]
fn a_typed_folder_must_exist_here_and_be_absolute_on_a_host() {
    let (mut a, _l) = app();
    a.t3 = vec![];
    peer(&mut a, "mikrus", true);
    a.open_chip(Chip::Folder);
    let Pop::Folder { dirs, .. } = popover(&a) else {
        panic!("folders")
    };
    // Down to `› type a path…`, the last row.
    for _ in 0..=dirs.len() {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Enter);
    typed(&mut a, "/definitely/not/here");
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.chips.note, "no such folder");
    // Esc leaves the typing, the popover stays; the temp dir exists.
    press(&mut a, KeyCode::Esc);
    assert!(a.chips.pop.is_some());
    press(&mut a, KeyCode::Enter);
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    let tmp = tmp.to_str().unwrap();
    typed(&mut a, tmp);
    press(&mut a, KeyCode::Enter);
    assert!(a.chips.pop.is_none() && a.cwd == tmp && a.new_at.is_none());
    // On a host any absolute path goes; a relative one does not.
    a.open_chip(Chip::Machine);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    let Some(Pop::Folder { dirs, .. }) = &a.chips.pop else {
        panic!("folders of the host")
    };
    for _ in 0..=dirs.len() {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Enter);
    typed(&mut a, "srv/api");
    press(&mut a, KeyCode::Enter);
    assert!(a.chips.note.contains("absolute"));
    for _ in 0.."srv/api".len() {
        press(&mut a, KeyCode::Backspace);
    }
    typed(&mut a, "/srv/api");
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.new_at, Some((0, "/srv/api".to_string())));
}

#[test]
fn the_branch_popover_lists_the_branches_and_a_pick_is_a_worktree_of_it() {
    let (mut a, _l, dir) = in_repo("pick");
    a.open_chip(Chip::Branch);
    let (list, current, sel) = branches(&a);
    assert_eq!(current.as_deref(), Some("main"));
    assert!(list.contains(&"feature".to_string()) && list[sel] == "main");
    let screen = render(&mut a, 120, 40);
    for want in [
        format!("BRANCH · {}", ui::short_path(&dir, 40)),
        "● main  current".into(),
        "feature".into(),
        "+ new branch from main…".into(),
        "Enter  new thread in a worktree of it".into(),
        "c  checkout here (only with a clean tree)".into(),
    ] as [String; 6]
    {
        assert!(screen.contains(&want), "lacks {want:?}\n{screen}");
    }
    // Enter on the other branch: the next thread is created in a worktree based on it.
    go_to(&mut a, "feature");
    press(&mut a, KeyCode::Enter);
    assert!(a.chips.pop.is_none());
    assert_eq!(a.new_base, Some(("feature".to_string(), None)));
    assert_eq!(
        a.create_params(&None)["worktree"],
        json!({"base": "feature", "name": null})
    );
    assert!(render(&mut a, 120, 30).contains("⎇ feature · worktree"));
    // A new branch from the current one is a worktree named for it (ripd makes `rip/<name>`).
    a.open_chip(Chip::Branch);
    for _ in 0..=branches(&a).0.len() {
        press(&mut a, KeyCode::Down);
    }
    press(&mut a, KeyCode::Enter);
    typed(&mut a, "-bad");
    press(&mut a, KeyCode::Enter);
    assert!(a.chips.note.contains("a name"), "{}", a.chips.note);
    for _ in 0..4 {
        press(&mut a, KeyCode::Backspace);
    }
    typed(&mut a, "fix-login");
    press(&mut a, KeyCode::Enter);
    assert_eq!(
        a.new_base,
        Some(("main".to_string(), Some("fix-login".to_string())))
    );
    assert_eq!(
        a.create_params(&None)["worktree"],
        json!({"base": "main", "name": "fix-login"})
    );
    // Without a base, the agent layer's own switch decides, as it did.
    a.new_base = None;
    assert!(a.create_params(&None)["worktree"].is_null());
    a.new_worktree = true;
    assert_eq!(a.create_params(&None)["worktree"], json!({}));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn c_checks_a_branch_out_only_in_a_clean_folder_nobody_is_running_in() {
    let (mut a, _l, dir) = in_repo("checkout");
    // Another thread of this machine is in a turn in the folder: refused.
    let mut busy = screens::thread("c1", State::Running, "busy", 1);
    busy.cwd = dir.clone();
    a.upsert(busy);
    a.open_chip(Chip::Branch);
    go_to(&mut a, "feature");
    typed(&mut a, "c");
    assert!(a.chips.note.contains("running"), "{}", a.chips.note);
    assert_eq!(a.branch.as_deref(), Some("main"));
    assert!(render(&mut a, 120, 40).contains("a thread is running in this folder"));
    // Idle again; an untracked file is still a change.
    a.upsert(screens::thread("c1", State::Idle, "busy", 2));
    a.sent.clear();
    std::fs::write(format!("{dir}/wip.txt"), "x").unwrap();
    typed(&mut a, "c");
    assert!(a.chips.note.contains("changed path"), "{}", a.chips.note);
    assert_eq!(a.branch.as_deref(), Some("main"));
    // Clean: the branch is checked out, the popover closes, the chip shows the new branch.
    std::fs::remove_file(format!("{dir}/wip.txt")).unwrap();
    typed(&mut a, "c");
    assert!(a.chips.pop.is_none(), "{}", a.chips.note);
    assert_eq!(a.branch.as_deref(), Some("feature"));
    assert!(render(&mut a, 120, 30).contains("⎇ feature ▾"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_branch_of_a_thread_opens_from_its_slash_command_and_its_own_turn_blocks_a_checkout() {
    let (mut a, _l, dir) = in_repo("thread");
    let mut t = screens::thread("c1", State::Running, "busy", 1);
    t.cwd = dir.clone();
    a.upsert(t);
    a.open_thread("c1".into());
    a.input = "/branch".into();
    press(&mut a, KeyCode::Enter);
    assert!(matches!(popover(&a), Pop::Branch { thread: Some(id), .. } if id == "c1"));
    let screen = render(&mut a, 120, 40);
    assert!(
        screen.contains("● main  current")
            && screen.contains("Enter  new thread in a worktree of it"),
        "{screen}"
    );
    // `c` on the other branch: the thread's own running turn counts.
    go_to(&mut a, "feature");
    typed(&mut a, "c");
    assert!(a.chips.note.contains("running"), "{}", a.chips.note);
    assert!(git_main(&dir));
    // Esc closes it; so does leaving the thread.
    press(&mut a, KeyCode::Esc);
    assert!(a.chips.pop.is_none());
    // A thread of another machine has no branch to list here.
    peer(&mut a, "mikrus", true);
    a.upsert(screens::thread("mikrus/m1", State::Idle, "far", 3));
    a.open_thread("mikrus/m1".into());
    a.input = "/branch".into();
    press(&mut a, KeyCode::Enter);
    assert!(
        a.chips.pop.is_none() && a.status.contains("another machine"),
        "{}",
        a.status
    );
    std::fs::remove_dir_all(dir).unwrap();
}

fn git_main(dir: &str) -> bool {
    super::git_branch(dir).as_deref() == Some("main")
}

#[test]
fn the_branch_row_of_a_threads_card_opens_the_popover_for_a_local_thread() {
    let (mut a, _l, dir) = in_repo("card");
    let mut t = screens::thread("c1", State::Idle, "work", 1);
    t.cwd = dir.clone();
    a.upsert(t);
    a.open_thread("c1".into());
    a.panel.hidden = false;
    a.events.insert(
        "c1".into(),
        vec![screens::ev(
            "c1",
            1,
            rip_proto::EventKind::UserMsg,
            json!({"text": "hi"}),
        )],
    );
    a.panel.git.insert(
        "c1".into(),
        rip_proto::panel::GitInfo {
            branch: Some("main".into()),
            ..Default::default()
        },
    );
    render(&mut a, 140, 40);
    let (_, hit) = a
        .hits
        .borrow()
        .iter()
        .find(|(_, h)| *h == Hit::Panel(panel::Act::Branch))
        .copied()
        .expect("the branch row is a hit area");
    a.panel_act(panel::Act::Branch);
    assert_eq!(hit, Hit::Panel(panel::Act::Branch));
    assert!(matches!(
        popover(&a),
        Pop::Branch {
            thread: Some(_),
            ..
        }
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_click_on_a_chip_opens_its_popover_a_click_on_a_row_picks_and_one_outside_closes() {
    let (mut a, _l, dir) = in_repo("click");
    peer(&mut a, "mikrus", true);
    let t = render(&mut a, 120, 40);
    let (x, y) = at(&t, "◇ This");
    click(&mut a, x + 2, y);
    assert!(matches!(popover(&a), Pop::Machine { .. }));
    // A row of the popover: the host; it picks it and opens its folders.
    let t = render(&mut a, 120, 40);
    let (x, y) = at(&t, "online · 0 running");
    click(&mut a, x, y);
    assert!(a.new_at.is_some() && matches!(popover(&a), Pop::Folder { .. }));
    // A click anywhere else closes it and does nothing else (the menu row below is not taken).
    let t = render(&mut a, 120, 40);
    let (x, y) = at(&t, "Quit");
    click(&mut a, x, y);
    assert!(a.chips.pop.is_none() && !a.quit);
    // The branch chip of a host is not interactive.
    let t = render(&mut a, 120, 40);
    let (x, y) = at(&t, "⎇ default");
    click(&mut a, x, y);
    assert!(a.chips.pop.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

// ---- the resume list ---------------------------------------------------------------------------

/// Today, yesterday and a few days ago, with `mini` a saved host; `app()` has no clock of its own,
/// so `now_ms` is set.
fn days() -> (App, std::os::unix::net::UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW);
    a.t3 = vec![];
    peer(&mut a, "mini", true);
    let day = 86_400_000;
    for (id, title, ago) in [
        ("c1", "today one", 60_000),
        ("mini/m1", "today far", 120_000),
        ("c2", "yesterday one", day + 60_000),
        ("c3", "older one", 5 * day),
    ] {
        a.upsert(screens::thread(id, State::Idle, title, NOW - ago));
    }
    a.open_picker();
    (a, l)
}

#[test]
fn the_list_has_day_rows_that_are_never_selected_and_a_tag_for_another_machine() {
    let (mut a, _l) = days();
    let t = render(&mut a, 120, 40);
    let (today, yday, earlier) = (
        at(&t, "TODAY").1,
        at(&t, "YESTERDAY").1,
        at(&t, "EARLIER").1,
    );
    assert!(today < at(&t, "today one").1 && at(&t, "today far").1 < yday);
    assert!(yday < at(&t, "yesterday one").1 && at(&t, "yesterday one").1 < earlier);
    assert!(at(&t, "older one").1 > earlier);
    // The tag of the other machine is the chip of Home, not `@mini`.
    assert!(t.contains(" ◇ mini ") && !t.contains("@mini"), "{t}");
    // Keys go over the four threads, never a separator: the third is `yesterday one`.
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Down);
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("closed")
    };
    assert_eq!(a.picked_in(p)[p.sel].id, "c2");
    // And a click on a thread's row is that thread, whatever the rows above it.
    let t = render(&mut a, 120, 40);
    let (x, y) = at(&t, "older one");
    click(&mut a, x, y);
    assert_eq!(a.current.as_deref(), Some("c3"));
}

#[test]
fn tab_walks_the_machines_all_this_one_each_host_and_the_chip_does_too() {
    let (mut a, _l) = days();
    let shown = |a: &mut App| {
        let t = render(a, 120, 40);
        ["today one", "today far", "yesterday one", "older one"]
            .map(|s| t.contains(s))
            .to_vec()
    };
    let machine = |a: &App| match &a.overlay {
        Some(Overlay::Picker(p)) => p.machine,
        _ => panic!("closed"),
    };
    assert!(render(&mut a, 120, 40).contains("◇ all machines ▾"));
    assert_eq!(shown(&mut a), [true; 4]);
    press(&mut a, KeyCode::Tab);
    assert_eq!(machine(&a), 1);
    assert_eq!(shown(&mut a), [true, false, true, true]);
    assert!(render(&mut a, 120, 40).contains(&format!("◇ {} ▾", a.this_name())));
    press(&mut a, KeyCode::Tab);
    assert_eq!(shown(&mut a), [false, true, false, false]);
    assert!(render(&mut a, 120, 40).contains("◇ mini ▾"));
    // A click on the chip is the same as Tab: all again.
    let t = render(&mut a, 120, 40);
    let (x, y) = at(&t, "◇ mini");
    click(&mut a, x, y);
    assert_eq!(machine(&a), 0);
    assert_eq!(shown(&mut a), [true; 4]);
    // Archived threads moved to Ctrl+l (Tab is the machines now).
    ctrl(&mut a, 'l');
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("closed")
    };
    assert!(p.archived);
}

#[test]
fn with_one_machine_the_list_has_no_machine_chip_and_tab_does_nothing() {
    let (mut a, _l) = app();
    a.t3 = vec![];
    a.upsert(screens::thread("c1", State::Idle, "only", NOW));
    a.now_ms = Some(NOW);
    a.open_picker();
    assert!(!render(&mut a, 120, 30).contains("all machines"));
    press(&mut a, KeyCode::Tab);
    let Some(Overlay::Picker(p)) = &a.overlay else {
        panic!("closed")
    };
    assert_eq!(p.machine, 0);
}

#[test]
fn branch_is_a_command_and_the_chips_are_in_the_help() {
    assert!(keys::command("branch").is_some());
    let help = keys::help_text();
    assert!(help.contains("/branch"), "{help}");
    assert!(
        help.contains("  Tab  empty prompt: the chips above it"),
        "{help}"
    );
    assert!(
        help.contains("  Ctrl+l  show or hide archived threads"),
        "{help}"
    );
}
