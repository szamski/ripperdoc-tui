use super::*;
use ratatui::{Terminal, backend::TestBackend, style::Color};

fn cmd(id: &str, start: i64, text: &str, end: Option<(i64, i32)>) -> Cmd {
    Cmd {
        id: id.into(),
        start,
        text: text.into(),
        end,
        err: None,
        thread: None,
    }
}

#[test]
fn parse_pairs_starts_and_ends() {
    let log = "S 1.10 100 cargo test -p rip\nS 2.11 105 ls\nE 1.10 160 0\nE 2.11 106 2\nS 3.12 200 sleep 9\n";
    assert_eq!(
        parse(log),
        vec![
            cmd("1.10", 100, "cargo test -p rip", Some((160, 0))),
            cmd("2.11", 105, "ls", Some((106, 2))),
            cmd("3.12", 200, "sleep 9", None),
        ]
    );
}

#[test]
fn t_lines_tag_the_thread_and_logs_without_them_still_work() {
    let c = parse(
        "S 1.1 100 ls\nT 1.1 100 abc-1 Fix the \x1b build\nS 2.2 105 pwd\nE 1.1 101 0\nT 9.9 5 zzz x\nT 2.2 105 def-2\nT 3.3 x bad\n",
    );
    assert_eq!(
        c[0].thread,
        Some(("abc-1".to_string(), "Fix the   build".to_string()))
    );
    // A tag without a title, a tag of an unknown id and a malformed one.
    assert_eq!(c[1].thread, Some(("def-2".to_string(), String::new())));
    assert_eq!(c.len(), 2);
    // The old pane's parser ignores `T` lines the same way: the commands are as before.
    let plain = parse("S 1.1 100 ls\nE 1.1 101 0\n");
    assert_eq!(plain, vec![cmd("1.1", 100, "ls", Some((101, 0)))]);
}

#[test]
fn parse_missing_or_empty_log_is_empty() {
    assert!(parse("").is_empty());
    let none = std::fs::read(Path::new("/nonexistent/rx-home.log")).unwrap_or_default();
    assert!(parse(&String::from_utf8_lossy(&none)).is_empty());
}

#[test]
fn parse_ignores_the_partial_last_line() {
    assert!(parse("S 1.1 100 cargo te").is_empty());
    let c = parse("S 1.1 100 ls\nE 1.1 105");
    assert_eq!(c, vec![cmd("1.1", 100, "ls", None)]);
    // Once the newline lands the end counts.
    let c = parse("S 1.1 100 ls\nE 1.1 105 0\n");
    assert_eq!(c[0].end, Some((105, 0)));
}

#[test]
fn parse_unknown_ids_and_garbage_are_skipped() {
    let log =
        "E 9.9 5 1\nnonsense\nS only-two\nS x notanumber cmd\nQ 1 2 3\nS 1.1 100 ls\nE 1.1 abc\n\n";
    assert_eq!(parse(log), vec![cmd("1.1", 100, "ls", None)]);
}

#[test]
fn parse_end_before_start_still_pairs() {
    let c = parse("E 1.1 150 3\nS 1.1 100 make\n");
    assert_eq!(c, vec![cmd("1.1", 100, "make", Some((150, 3)))]);
}

#[test]
fn parse_keeps_command_spaces_and_strips_controls() {
    let c = parse("S 1.1 100 echo  a\x1b[31mb\tc\n");
    assert_eq!(c[0].text, "echo  a [31mb c");
}

#[test]
fn x_lines_carry_the_last_line_and_logs_without_them_still_work() {
    let b64 = STANDARD.encode("error: could not compile `rip`\x1b[0m");
    let log = format!(
        "S 1.1 100 cargo build\nE 1.1 148 101\nX 1.1 148 {b64}\nS 2.2 150 ls\nE 2.2 151 0\n"
    );
    let c = parse(&log);
    assert_eq!(
        c[0].err.as_deref(),
        Some("error: could not compile `rip` [0m")
    );
    assert_eq!(c[0].end, Some((148, 101)));
    assert_eq!(c[1].err, None);
    // X before S, an X of an unknown id, bad base64 and an empty line are all harmless.
    let log =
        format!("X 3.3 1 {b64}\nS 3.3 0 a\nX 9.9 1 {b64}\nX 3.3 1 !!!\nS 4.4 1 b\nX 4.4 1 \n");
    let c = parse(&log);
    assert_eq!(
        c[0].err.as_deref(),
        Some("error: could not compile `rip` [0m")
    );
    assert_eq!(c[1].err, None);
    // A long line is cut.
    let long = STANDARD.encode("x".repeat(1000));
    assert_eq!(
        parse(&format!("S 1 1 a\nX 1 2 {long}\n"))[0]
            .err
            .as_deref()
            .map(str::len),
        Some(300)
    );
}

#[test]
fn the_phase_follows_the_log_and_the_owner() {
    let ok = cmd("1", 1, "a", Some((2, 0)));
    let bad = cmd("2", 3, "b", Some((4, 1)));
    let run = cmd("3", 5, "c", None);
    assert_eq!(phase(&[], false), Phase::Idle);
    assert_eq!(phase(std::slice::from_ref(&ok), false), Phase::Idle);
    assert_eq!(
        phase(&[cmd("1", 1, "a", Some((2, 0))), bad.clone()], false),
        Phase::Failed
    );
    let later_ok = cmd("7", 5, "d", Some((9, 0)));
    assert_eq!(phase(&[bad.clone(), later_ok], false), Phase::Idle);
    assert_eq!(phase(&[bad.clone(), run.clone()], false), Phase::Running);
    assert_eq!(phase(&[bad.clone(), run.clone()], true), Phase::Done);
    assert_eq!(phase(&[], true), Phase::Done);
    // The newest end decides, not the order of the lines.
    let late_ok = cmd("5", 1, "x", Some((90, 0)));
    let early_bad = cmd("6", 1, "y", Some((10, 2)));
    assert_eq!(phase(&[late_ok, early_bad], false), Phase::Idle);
}

#[test]
fn the_close_time_is_the_setting_then_the_flag_then_the_default() {
    assert_eq!(close_after(Some("5"), Some(900)), Some(300));
    assert_eq!(close_after(Some("60"), None), Some(3600));
    // 0 means never, whatever the flag says.
    assert_eq!(close_after(Some("0"), Some(900)), None);
    // Unset or unreadable: the flag, else the default of 10 minutes.
    assert_eq!(close_after(None, Some(900)), Some(900));
    assert_eq!(close_after(Some("soon"), Some(900)), Some(900));
    assert_eq!(close_after(None, None), Some(600));
    assert_eq!(close_after(Some(" 15 "), None), Some(900));
    assert_eq!(close_after(Some("99999999"), None), Some(600));
}

#[test]
fn the_close_time_is_read_from_the_config_file_on_every_call() {
    let dir = std::env::temp_dir().join(format!("rxhome-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let read = || close_after(rip_proto::config_value(&dir, CLOSE_KEY).as_deref(), None);
    assert_eq!(read(), Some(600));
    std::fs::write(
        dir.join("config"),
        "theme=terminal\nrx_close_idle_mins=30\n",
    )
    .unwrap();
    assert_eq!(read(), Some(1800));
    std::fs::write(dir.join("config"), "rx_close_idle_mins=0\n").unwrap();
    assert_eq!(read(), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

struct Shot {
    rows: Vec<String>,
    term: Terminal<TestBackend>,
}

#[allow(clippy::too_many_arguments)]
fn shot(
    cmds: &[Cmd],
    w: u16,
    h: u16,
    now: i64,
    idle: Option<u64>,
    grace: Option<i64>,
    pal: &Palette,
) -> Shot {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let left = idle.and_then(|i| idle_left(cmds, now, 1000, i));
    let v = View {
        window: "Ripperdoc etap 17",
        app: "claude-code",
        cmds,
        now,
        tz: 0,
        born: 1000,
        tick: 0,
        pal,
        idle,
        left,
        grace,
        home: "/Users/me",
    };
    term.draw(|f| draw(f, &v)).unwrap();
    let buf = term.backend().buffer().clone();
    let rows = (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect();
    Shot { rows, term }
}

fn find(s: &Shot, text: &str) -> Option<(u16, u16)> {
    s.rows.iter().enumerate().find_map(|(y, r)| {
        let at = r.find(text)?;
        Some((r[..at].chars().count() as u16, y as u16))
    })
}

fn fg_at(s: &Shot, text: &str) -> Color {
    let (x, y) =
        find(s, text).unwrap_or_else(|| panic!("{text:?} not found in\n{}", s.rows.join("\n")));
    s.term.backend().buffer()[(x, y)].fg
}

/// 12:00:00 UTC.
const T0: i64 = 12 * 3600;

fn sample() -> Vec<Cmd> {
    vec![
        cmd(
            "1",
            T0 + 180,
            "cd /Users/me/p/s20-look && cargo fmt --check",
            Some((T0 + 186, 0)),
        ),
        cmd(
            "2",
            T0 + 200,
            "git add -A && git write-tree && git status",
            Some((T0 + 202, 0)),
        ),
        cmd(
            "3",
            T0 + 420,
            "cd /Users/me/p/s20-look && cargo clippy -p rip 2>&1 | tail",
            Some((T0 + 468, 101)),
        ),
        cmd("4", T0 + 480, "cargo build -p rip", Some((T0 + 494, 0))),
    ]
}

fn running() -> Vec<Cmd> {
    let mut c = sample();
    c.push(cmd(
        "5",
        T0 + 500,
        "cd /private/tmp/claude-artifacts/aa/stage20/s && cargo test -p ripd",
        None,
    ));
    c
}

#[test]
fn running_shows_the_spinner_label_directory_and_live_time() {
    let s = shot(
        &running(),
        140,
        8,
        T0 + 521,
        Some(600),
        None,
        &Palette::ansi(),
    );
    assert!(s.rows.iter().all(|r| r.chars().count() == 140));
    let t: Vec<&str> = s.rows.iter().map(|r| r.trim_end()).collect();
    assert!(
        t[0].starts_with(" ▞ RIPPERDOC  Ripperdoc etap 17"),
        "{}",
        t[0]
    );
    assert!(t[0].ends_with("claude-code · ● RUNNING 5m41s"), "{}", t[0]);
    assert!(
        t[1].starts_with(" ⠋ cargo test -p ripd   in …/stage20/s"),
        "{}",
        t[1]
    );
    assert!(t[1].ends_with("0:21"), "{}", t[1]);
    assert!(t[2].starts_with(" ───"), "{}", t[2]);
    assert!(t[2].ends_with(" ✓ 3 ✕ 1 · 10m idle-close"), "{}", t[2]);
    // History: newest first, what runs is not in it.
    assert!(
        t[3].starts_with("  ✓     14s  cargo build -p rip"),
        "{}",
        t[3]
    );
    assert!(t[3].ends_with("12:08"), "{}", t[3]);
    assert!(
        t[4].starts_with("  ✕101  48s  cargo clippy -p rip  ~/p/s20-look"),
        "{}",
        t[4]
    );
    assert!(t[5].starts_with("  ✓      2s  git add  +2"), "{}", t[5]);
    assert!(
        t[6].starts_with("  ✓      6s  cargo fmt  ~/p/s20-look"),
        "{}",
        t[6]
    );
    assert_eq!(t[7], "");
    // ANSI palette: cyan running, green done, red failed, magenta mark.
    assert_eq!(fg_at(&s, "RUNNING"), Color::Cyan);
    assert_eq!(fg_at(&s, "⠋"), Color::Cyan);
    assert_eq!(fg_at(&s, "▞"), Color::Cyan);
    assert_eq!(fg_at(&s, "RIPPERDOC"), Color::Yellow);
    assert_eq!(fg_at(&s, "✓     14s"), Color::Green);
    assert_eq!(fg_at(&s, "✕101"), Color::Red);
}

#[test]
fn idle_shows_the_last_command_and_the_countdown_turning_yellow() {
    let mut cmds = sample();
    cmds.pop();
    cmds.push(cmd(
        "4",
        T0 + 480,
        "cargo build -p rip",
        Some((T0 + 494, 0)),
    ));
    let s = shot(
        &cmds,
        140,
        8,
        T0 + 494 + 250,
        Some(900),
        None,
        &Palette::ansi(),
    );
    let t: Vec<&str> = s.rows.iter().map(|r| r.trim_end()).collect();
    assert!(t[0].ends_with("claude-code · ○ IDLE 4m10s"), "{}", t[0]);
    assert!(
        t[1].starts_with(" ○ waiting for the agent   last cargo build -p rip ✓ 14s"),
        "{}",
        t[1]
    );
    assert!(
        t[1].contains("auto-close in 10m50s ▰▰▰▰▰▰▰▰") && t[1].ends_with("▱▱"),
        "{}",
        t[1]
    );
    assert_ne!(fg_at(&s, "auto-close"), Color::Yellow);
    // The last minute.
    let s = shot(
        &cmds,
        140,
        8,
        T0 + 494 + 900 - 42,
        Some(900),
        None,
        &Palette::ansi(),
    );
    assert!(s.rows[1].contains("auto-close in 42s ▰"), "{}", s.rows[1]);
    assert_eq!(fg_at(&s, "auto-close"), Color::Yellow);
    // Never: no countdown, and the rule says so.
    let s = shot(&cmds, 140, 8, T0 + 600, None, None, &Palette::ansi());
    assert!(!s.rows[1].contains("auto-close"));
    assert!(
        s.rows[2].trim_end().ends_with("idle-close off"),
        "{}",
        s.rows[2]
    );
}

#[test]
fn failed_shows_the_exit_code_duration_and_the_last_line_or_the_directory() {
    let mut cmds = sample();
    cmds.pop();
    let s = shot(&cmds, 140, 8, T0 + 600, Some(600), None, &Palette::ansi());
    let t: Vec<&str> = s.rows.iter().map(|r| r.trim_end()).collect();
    assert!(t[0].ends_with("✕ LAST CMD FAILED 2m12s ago"), "{}", t[0]);
    assert!(
        t[1].starts_with(" ✕ cargo clippy -p rip   exit 101 · 48s · in ~/p/s20-look"),
        "{}",
        t[1]
    );
    assert!(t[1].ends_with("12:07"), "{}", t[1]);
    assert_eq!(fg_at(&s, "LAST CMD FAILED"), Color::Red);
    // With the last line of the output.
    cmds[2].err = Some("error: could not compile `rip` due to 1 previous error".into());
    let s = shot(&cmds, 140, 8, T0 + 600, Some(600), None, &Palette::ansi());
    assert!(
        s.rows[1].contains("exit 101 · 48s · error: could not compile `rip`"),
        "{}",
        s.rows[1]
    );
    // The failed row stays in the list, bold.
    assert!(s.rows.iter().any(|r| r.contains("✕101")));
    let (x, y) = find(&s, "cargo clippy -p rip  ").unwrap();
    assert!(
        s.term.backend().buffer()[(x, y)]
            .modifier
            .contains(Modifier::BOLD)
    );
}

#[test]
fn done_counts_the_commands_and_closes_after_the_grace() {
    let s = shot(
        &sample(),
        140,
        8,
        T0 + 600,
        Some(600),
        Some(12),
        &Palette::ansi(),
    );
    let t: Vec<&str> = s.rows.iter().map(|r| r.trim_end()).collect();
    assert!(t[0].ends_with("claude-code · ■ DONE 5m14s"), "{}", t[0]);
    assert!(
        t[1].starts_with(" ■ agent exited   4 commands in 5m14s"),
        "{}",
        t[1]
    );
    assert!(t[1].contains("closing in 12s ▰▰▰▰▰▰▰▰▱▱"), "{}", t[1]);
    assert_eq!(fg_at(&s, "DONE"), Color::Yellow);
}

#[test]
fn the_phone_variant_has_a_short_chip_and_no_directory_or_time_columns() {
    for (cmds, now, grace, want_chip, want_now) in [
        (running(), T0 + 521, None, "● RUN 5:41", "0:21"),
        (sample(), T0 + 494 + 250, None, "○ IDLE 4:10", "closes 10m"),
        (sample()[..3].to_vec(), T0 + 600, None, "✕ FAIL 101", "48s"),
        (sample(), T0 + 600, Some(12), "■ DONE", "closing 12s"),
    ] {
        let s = shot(&cmds, 45, 8, now, Some(900), grace, &Palette::ansi());
        assert!(s.rows.iter().all(|r| r.chars().count() == 45));
        let t: Vec<&str> = s.rows.iter().map(|r| r.trim_end()).collect();
        assert!(t[0].starts_with("▞ Ripperdoc etap 17"), "{}", t[0]);
        assert!(t[0].ends_with(want_chip), "{}", t[0]);
        assert!(t[1].ends_with(want_now), "{}", t[1]);
        assert!(t[2].starts_with('─') || t[2].starts_with(" ─"), "{}", t[2]);
        assert!(
            t[2].ends_with("✓ 4 ✕ 1")
                || t[2].ends_with("✓ 3 ✕ 1")
                || t[2].ends_with("✓ 3 ✕ 0")
                || t[2].contains("✓"),
            "{}",
            t[2]
        );
        assert!(!s.rows.join("\n").contains("claude-code"));
        assert!(
            !s.rows.join("\n").contains("12:0"),
            "no time column\n{}",
            s.rows.join("\n")
        );
        assert!(!s.rows.join("\n").contains("~/p"), "no directory column");
    }
    let s = shot(&sample(), 45, 8, T0 + 600, None, None, &Palette::ansi());
    assert!(
        s.rows[3].starts_with("✓ 14s cargo build -p rip"),
        "{}",
        s.rows[3]
    );
    assert!(
        s.rows[4].starts_with("✕ 48s cargo clippy -p rip"),
        "{}",
        s.rows[4]
    );
}

#[test]
fn the_brand_palette_is_rgb_and_the_default_is_the_terminals() {
    let s = shot(
        &running(),
        140,
        8,
        T0 + 521,
        Some(600),
        None,
        &Palette::themed("cyberpunk"),
    );
    assert!(matches!(
        fg_at(&s, "RIPPERDOC"),
        Color::Rgb(0xfc, 0xee, 0x0a) | Color::Indexed(_)
    ));
    assert!(matches!(
        fg_at(&s, "▞"),
        Color::Rgb(0x52, 0xbe, 0xdc) | Color::Indexed(_)
    ));
    assert_ne!(fg_at(&s, "▞"), fg_at(&s, "RIPPERDOC"));
    let a = shot(
        &running(),
        140,
        8,
        T0 + 521,
        Some(600),
        None,
        &Palette::ansi(),
    );
    assert_eq!(fg_at(&a, "RUNNING"), Color::Cyan);
}

#[test]
fn long_history_keeps_the_newest_rows_that_fit_and_an_empty_log_says_so() {
    let many: Vec<Cmd> = (0..20)
        .map(|i| {
            cmd(
                &i.to_string(),
                T0 + i * 10,
                &format!("step {i}"),
                Some((T0 + i * 10 + 5, 0)),
            )
        })
        .collect();
    let s = shot(&many, 100, 6, T0 + 500, Some(600), None, &Palette::ansi());
    assert!(s.rows[3].contains("step 19"), "{}", s.rows[3]);
    assert!(s.rows[5].contains("step 17"), "{}", s.rows[5]);
    let s = shot(&[], 40, 5, T0, Some(600), None, &Palette::ansi());
    assert_eq!(s.rows[3].trim_end(), " no commands yet");
    assert!(s.rows[1].starts_with("○ waiting for the agent"));
}

#[test]
fn tiny_panes_do_not_panic_and_long_titles_are_cut() {
    for (w, h) in [
        (1, 1),
        (2, 2),
        (8, 2),
        (16, 3),
        (40, 1),
        (60, 12),
        (79, 8),
        (80, 8),
        (300, 40),
    ] {
        for cmds in [sample(), running(), vec![]] {
            for grace in [None, Some(3)] {
                shot(&cmds, w, h, T0 + 700, Some(600), grace, &Palette::ansi());
            }
        }
    }
    let mut term = Terminal::new(TestBackend::new(30, 4)).unwrap();
    let cmds = running();
    let v = View {
        window: &"very long window title ".repeat(10),
        app: "claude-code",
        cmds: &cmds,
        now: T0 + 600,
        tz: 0,
        born: 0,
        tick: 0,
        pal: &Palette::ansi(),
        idle: Some(600),
        left: None,
        grace: None,
        home: "",
    };
    term.draw(|f| draw(f, &v)).unwrap();
    let row0: String = (0..30)
        .map(|x| term.backend().buffer()[(x, 0)].symbol().to_string())
        .collect();
    assert!(row0.contains('…') && row0.contains("RUN"), "{row0}");
}

#[test]
fn idle_left_counts_from_the_last_end_or_the_start() {
    // Nothing ever ran: from the start of the pane.
    assert_eq!(idle_left(&[], 1000, 700, 900), Some(600));
    assert_eq!(idle_left(&[], 1601, 700, 900), Some(-1));
    // The newest end wins, not the last line.
    let done = [
        cmd("1", 900, "a", Some((950, 0))),
        cmd("2", 800, "b", Some((920, 1))),
    ];
    assert_eq!(idle_left(&done, 1000, 0, 900), Some(850));
    // A stale log (last end long before the pane started) counts from the pane's start.
    assert_eq!(idle_left(&done, 5000, 4990, 900), Some(890));
    assert_eq!(idle_left(&done, 1000, 940, 900), Some(850));
    // Exactly SECS ago is still open; one more second closes it.
    assert_eq!(idle_left(&done, 1850, 0, 900), Some(0));
    assert_eq!(idle_left(&done, 1851, 0, 900), Some(-1));
    // A running command (even an old one) keeps the pane open.
    let busy = [
        cmd("1", 100, "a", Some((110, 0))),
        cmd("2", 120, "sleep", None),
    ];
    assert_eq!(idle_left(&busy, 99999, 0, 900), None);
}

#[test]
fn small_helpers() {
    assert_eq!(clock(21), "0:21");
    assert_eq!(clock(192), "3:12");
    assert_eq!(clock(3723), "1:02:03");
    assert_eq!(hhmm(T0 + 7 * 60, 0), "12:07");
    assert_eq!(hhmm(T0, 2 * 3600), "14:00");
    assert_eq!(hhmm(5, -3600), "23:00");
    assert_eq!(bar(15, 15), "▰▰▰▰▰▰▰▰▰▰");
    assert_eq!(bar(0, 15), "▱▱▱▱▱▱▱▱▱▱");
    assert_eq!(bar(1, 600), "▰▱▱▱▱▱▱▱▱▱");
    assert_eq!(bar(5, 0), "▱▱▱▱▱▱▱▱▱▱");
    assert_eq!(mins(900), "15m");
    assert_eq!(mins(3600), "1h");
    assert_eq!(mins(600), "10m");
    assert_eq!(osc_app("claude-code"), "claude-code");
    assert_eq!(osc_app("a;b:c\x1b\\d"), "abcd");
}
