use super::super::*;
use super::*;
use ratatui::{Terminal, backend::TestBackend};
use rip_proto::Rpc;
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    sync::atomic::AtomicUsize,
};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// An App on a fake ripd that records every call and answers `config.get` with
/// `auto_title=off`; its home is a fresh empty directory.
fn app() -> (App, Seen) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("rs{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let seen = Seen::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut w = s.try_clone().unwrap();
        for line in BufReader::new(s).lines().map_while(Result::ok) {
            let r: Rpc = serde_json::from_str(&line).unwrap();
            let method = r.method.unwrap();
            let result = match method.as_str() {
                "config.get" => json!({"auto_title": "off"}),
                _ => json!({}),
            };
            log.lock()
                .unwrap()
                .push((method, r.params.unwrap_or(Value::Null)));
            let ok = Rpc::ok(r.id.unwrap(), result);
            writeln!(w, "{}", serde_json::to_string(&ok).unwrap()).unwrap();
        }
    });
    let mut a = App::new(conn);
    a.anim = false;
    a.cwd = "/usr/local/src/ripperdoc-tui".into();
    a.home = std::env::temp_dir().join(format!("rs-home-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&a.home);
    (a, seen)
}

fn render(a: &mut App, w: u16, h: u16) -> Vec<String> {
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
        .collect()
}

fn press(a: &mut App, c: KeyCode) {
    a.key(KeyEvent::new(c, KeyModifiers::NONE));
}

fn type_text(a: &mut App, s: &str) {
    s.chars().for_each(|c| press(a, KeyCode::Char(c)));
}

fn index(key: &str) -> usize {
    ROWS.iter().position(|r| r.key == key).unwrap()
}

/// Open Settings and move to the row of `key`.
fn goto(a: &mut App, key: &str) {
    a.open_settings();
    for _ in 0..index(key) {
        press(a, KeyCode::Down);
    }
}

fn value(a: &App, key: &str) -> String {
    let Some(Overlay::Settings(s)) = &a.overlay else {
        panic!("settings is not open")
    };
    s.values[index(key)].clone()
}

fn saved(a: &App, key: &str) -> Option<String> {
    rip_proto::config_value(&a.home, key)
}

fn model() -> Settings {
    Settings::new(ROWS.iter().map(|r| r.default.into()).collect())
}

fn k(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn thread(state: State, title: Option<&str>) -> Thread {
    Thread {
        id: "thread-0001".into(),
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
        title: title.map(String::from),
        model: None,
        updated_at: 0,
        archived_at: None,
        created_by: None,
    }
}

#[test]
fn rows_have_valid_defaults_and_unique_keys() {
    for (i, r) in ROWS.iter().enumerate() {
        assert!(r.valid(r.default), "{}", r.key);
        assert!(ROWS[..i].iter().all(|o| o.key != r.key), "{}", r.key);
    }
    // Every key ripd lets a client write is a row here, with the same default and values.
    for (key, default, ok) in rip_proto::CONFIG_KEYS {
        let r = &ROWS[index(key)];
        assert_eq!(r.default, default);
        assert!(ok.iter().all(|v| r.valid(v)));
    }
    // The pane that closes agent windows reads this key and agrees on its default.
    let close = &ROWS[index(crate::rxhome::CLOSE_KEY)];
    assert_eq!(close.default, crate::rxhome::DEFAULT_CLOSE_MINS.to_string());
    assert!(!remote(close.key) && close.valid("0") && close.valid("60") && !close.valid("7"));
}

#[test]
fn choices_wrap_and_numbers_stop_at_their_ends() {
    let mut s = model();
    let mode = index("permission_mode");
    let seq: Vec<String> = (0..5)
        .map(|_| {
            s.step(mode, 1);
            s.values[mode].clone()
        })
        .collect();
    assert_eq!(
        seq,
        ["plan", "full-access", "default", "acceptEdits", "auto"]
    );
    assert!(matches!(s.step(mode, -1), Outcome::Set("permission_mode", v) if v == "acceptEdits"));
    assert!(matches!(s.step(mode, -1), Outcome::Set(_, v) if v == "default"));

    let n = index("scroll_lines");
    for _ in 0..20 {
        s.step(n, 1);
    }
    assert_eq!(s.values[n], "10");
    assert!(matches!(s.step(n, 1), Outcome::Stay));
    for _ in 0..20 {
        s.step(n, -1);
    }
    assert_eq!(s.values[n], "1");
    assert!(matches!(s.step(n, -1), Outcome::Stay));
}

#[test]
fn keys_on_the_model() {
    let mut s = model();
    // Down twice: Color mode; Space, Enter and right go forward, left back.
    s.key(k(KeyCode::Down));
    s.key(k(KeyCode::Char('j')));
    assert!(matches!(s.key(k(KeyCode::Char(' '))), Outcome::Set("color", v) if v == "truecolor"));
    assert!(matches!(s.key(k(KeyCode::Enter)), Outcome::Set(_, v) if v == "256"));
    assert!(matches!(s.key(k(KeyCode::Right)), Outcome::Set(_, v) if v == "16"));
    assert!(matches!(s.key(k(KeyCode::Left)), Outcome::Set(_, v) if v == "256"));
    // d puts the default back, and says nothing when it already is.
    assert!(matches!(s.key(k(KeyCode::Char('d'))), Outcome::Set("color", v) if v == "auto"));
    assert!(matches!(s.key(k(KeyCode::Char('d'))), Outcome::Stay));
    // k goes up, and stops at the first row.
    s.key(k(KeyCode::Char('k')));
    s.key(k(KeyCode::Up));
    s.key(k(KeyCode::Up));
    assert_eq!(s.sel, 0);
    assert!(matches!(s.key(k(KeyCode::Esc)), Outcome::Close));
}

#[test]
fn slash_filters_rows_by_section_and_name() {
    let mut s = model();
    let keys = |s: &Settings| -> Vec<&str> { s.visible().iter().map(|&i| ROWS[i].key).collect() };
    let typed = |s: &mut Settings, t: &str| t.chars().for_each(|c| _ = s.key(k(KeyCode::Char(c))));
    s.key(k(KeyCode::Char('/')));
    assert!(s.typing);
    typed(&mut s, "MOUSE");
    assert_eq!(keys(&s), ["mouse", "scroll_lines"]);
    (0..5).for_each(|_| _ = s.key(k(KeyCode::Backspace)));
    typed(&mut s, "title");
    assert_eq!(keys(&s), ["auto_title"]);
    // While typing, z and space are text, not keys.
    typed(&mut s, " zz");
    assert!(keys(&s).is_empty());
    // Enter leaves the field and keeps the filter; Esc in the field clears it.
    s.key(k(KeyCode::Enter));
    assert!(!s.typing && s.filter == "title zz");
    s.key(k(KeyCode::Char('/')));
    s.key(k(KeyCode::Esc));
    assert!(!s.typing && s.filter.is_empty() && s.visible().len() == ROWS.len());
    // Acting on a filtered list changes the selected row of the list.
    s.key(k(KeyCode::Char('/')));
    typed(&mut s, "scroll");
    s.key(k(KeyCode::Enter));
    assert!(matches!(s.key(k(KeyCode::Right)), Outcome::Set("scroll_lines", v) if v == "4"));
}

#[test]
fn the_theme_row_starts_on_terminal_and_steps_through_every_theme_and_back() {
    let mut s = model();
    let t = index("theme");
    assert_eq!(s.values[t], "terminal");
    for name in theme::NAMES.iter().skip(1).chain(theme::NAMES.first()) {
        assert!(
            matches!(s.step(t, 1), Outcome::Set("theme", v) if v == *name),
            "{name}"
        );
    }
    assert!(ROWS[t].valid("terminal") && ROWS[t].valid("nord") && !ROWS[t].valid("neon"));
}

#[test]
fn settings_open_from_the_prompt_and_f2_and_close_with_esc() {
    let (mut a, _) = app();
    type_text(&mut a, "/settings");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.overlay, Some(Overlay::Settings(_))));
    assert!(a.input.is_empty());
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    press(&mut a, KeyCode::F(2));
    assert!(matches!(a.overlay, Some(Overlay::Settings(_))));
    // Nothing but the keys of the list reach the prompt.
    type_text(&mut a, "x");
    assert!(a.input.is_empty());
    press(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    // Other words after the slash are an ordinary prompt.
    a.input.clear();
    type_text(&mut a, "/settingsx");
    assert_eq!(a.input, "/settingsx");
}

/// The colour mode is global: the tests that set it and read it back take turns.
static THEME: Mutex<()> = Mutex::new(());

#[test]
fn each_setting_acts_and_is_kept_in_the_config() {
    let _theme = THEME.lock().unwrap_or_else(|e| e.into_inner());
    let (mut a, _) = app();
    a.screen = Screen::Thread;
    a.anim = true;

    goto(&mut a, "tools");
    press(&mut a, KeyCode::Enter);
    assert!(a.tools_open);
    assert_eq!(saved(&a, "tools").as_deref(), Some("open"));

    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Char(' '));
    assert!(!a.anim && saved(&a, "anim").as_deref() == Some("off"));

    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Right);
    assert!(
        theme::mode() == theme::Mode::True && saved(&a, "color").as_deref() == Some("truecolor")
    );
    press(&mut a, KeyCode::Right);
    assert!(
        theme::mode() == theme::Mode::Palette256 && saved(&a, "color").as_deref() == Some("256")
    );
    theme::set_mode("auto");

    // The theme and icons rows set global state the other tests draw with, so only the rows'
    // models are pressed here (`Outcome::Set` is checked on the model).
    press(&mut a, KeyCode::Down);
    assert!(saved(&a, "theme").is_none());
    press(&mut a, KeyCode::Down);
    assert!(saved(&a, "icons").is_none());

    press(&mut a, KeyCode::Down);
    a.mouse_sync = false;
    press(&mut a, KeyCode::Enter);
    assert!(!a.mouse && a.mouse_sync && saved(&a, "mouse").as_deref() == Some("off"));

    press(&mut a, KeyCode::Down);
    for _ in 0..4 {
        press(&mut a, KeyCode::Right);
    }
    assert_eq!(a.scroll_lines, 7);
    assert_eq!(saved(&a, "scroll_lines").as_deref(), Some("7"));
    a.scroll = 0;
    a.scroll_by(true);
    assert_eq!(a.scroll, 7);

    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(!a.steer && saved(&a, "follow_up").as_deref() == Some("queue"));

    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Left);
    assert_eq!(a.mode, "acceptEdits");
    assert_eq!(saved(&a, "permission_mode").as_deref(), Some("acceptEdits"));

    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(!a.claude && saved(&a, "agent").as_deref() == Some("grok"));

    // d: back to the default, which is also what the file now says.
    press(&mut a, KeyCode::Char('d'));
    assert!(a.claude && saved(&a, "agent").as_deref() == Some("claude"));
    // The other keys of the file stay when one changes.
    assert_eq!(saved(&a, "tools").as_deref(), Some("open"));
}

#[test]
fn what_was_kept_is_loaded_at_the_next_start() {
    let _theme = THEME.lock().unwrap_or_else(|e| e.into_inner());
    let (mut a, _) = app();
    std::fs::create_dir_all(&a.home).unwrap();
    std::fs::write(
        a.home.join("config"),
        "tools=open\nanim=off\ncolor=256\nmouse=off\nscroll_lines=9\nfollow_up=steer\n\
         permission_mode=auto\nagent=grok\nauto_title=off\n",
    )
    .unwrap();
    a.load_settings();
    assert!(a.tools_open && !a.anim && theme::mode() == theme::Mode::Palette256 && !a.mouse);
    theme::set_mode("auto");
    assert_eq!(
        (a.scroll_lines, a.steer, a.mode.as_str(), a.claude),
        (9, true, "auto", false)
    );
    // An invalid value is the default, not a crash.
    std::fs::write(
        a.home.join("config"),
        "scroll_lines=99\nfollow_up=maybe\ncolor=\n",
    )
    .unwrap();
    a.load_settings();
    assert_eq!((a.scroll_lines, a.steer), (STEP, true));
}

#[test]
fn follow_up_sets_what_enter_sends_to_a_working_thread() {
    let (mut a, _) = app();
    a.current = Some("thread-0001".into());
    a.screen = Screen::Thread;
    a.threads = vec![thread(State::Running, None)];
    a.input = "one more thing".into();
    a.send_with(false);
    assert_eq!(a.job.take().unwrap().mode, "steer");
    a.set_field("follow_up", "queue");
    a.input = "one more thing".into();
    a.send_with(false);
    assert_eq!(a.job.take().unwrap().mode, "queue");
}

#[test]
fn auto_title_lives_in_ripd_not_in_our_file() {
    let (mut a, seen) = app();
    goto(&mut a, "auto_title");
    // The value shown is what ripd said, not the default.
    assert_eq!(value(&a, "auto_title"), "off");
    press(&mut a, KeyCode::Enter);
    // Already the default now, so d says nothing to ripd.
    press(&mut a, KeyCode::Char('d'));
    let calls = seen.lock().unwrap().clone();
    assert_eq!(
        calls,
        [
            ("config.get".to_string(), Value::Null),
            (
                "config.set".into(),
                json!({"key": "auto_title", "value": "on"})
            ),
        ]
    );
    assert_eq!(saved(&a, "auto_title"), None);
}

#[test]
fn a_failed_save_says_so_and_the_value_still_applies() {
    let (mut a, _) = app();
    // The home is a file, so the config cannot be written there.
    std::fs::write(&a.home, "x").unwrap();
    goto(&mut a, "scroll_lines");
    press(&mut a, KeyCode::Right);
    assert_eq!(a.scroll_lines, 4);
    assert!(
        a.status.starts_with("cannot save the setting"),
        "{}",
        a.status
    );
    std::fs::remove_file(&a.home).unwrap();
}

#[test]
fn every_tip_fits_two_lines_at_45_columns() {
    for r in &ROWS {
        let mut out = vec![];
        wrap(&mut out, r.tip, 42, Style::new(), " ");
        assert!(out.len() <= 2, "{}: {}", r.key, r.tip);
    }
}

#[test]
fn layer_over_a_thread_at_100x32() {
    let (mut a, _) = app();
    a.screen = Screen::Thread;
    a.current = Some("thread-0001".into());
    a.threads = vec![thread(State::Idle, Some("Fix the build"))];
    goto(&mut a, "mouse");
    let out = render(&mut a, 100, 42);
    // The thread stays visible above and below the layer, which is centred and 76 wide.
    assert!(out[0].starts_with("  /p/proj"), "{out:#?}");
    assert!(out.iter().any(|r| r.contains("│ ❯ messag")), "{out:#?}");
    let top = out.iter().position(|r| r.contains("╭ Settings")).unwrap();
    let pad = " ".repeat(12);
    let want = [
        "╭ Settings ─────────────────────────────────────────────────────────── [x] ╮",
        "│                                                                          │",
        "│  / to search                                                       6/24  │",
        "│  ──────────────────────────────────────────────────────────────────────  │",
        "│  Appearance ───────────────────────────────────────────────────────────  │",
        "│    Tool call density                                        collapsed ›  │",
        "│    Animated logo                                                   on ›  │",
        "│    Color mode                                                    auto ›  │",
        "│    Theme                                                     terminal ›  │",
        "│    Icons                                                      unicode ›  │",
        "│                                                                          │",
        "│  Mouse ────────────────────────────────────────────────────────────────  │",
        "│  ❯ Capture mouse                                                   on ›  │",
        "│    Scroll lines                                                     3 ›  │",
        "│                                                                          │",
        "│  Editor & Input ───────────────────────────────────────────────────────  │",
        "│    Follow-up while working                                      steer ›  │",
        "│    Permission mode (new)                                         auto ›  │",
        "│    Agent (new threads)                                         claude ›  │",
        "│                                                                          │",
        "│  Threads ──────────────────────────────────────────────────────────────  │",
        "│    Auto title                                                     off ›  │",
        "│    Resume after limit                                              on ›  │",
        "│    Snapshots                                                       on ›  │",
        "│    Auto-archive (days)                                              7 ›  │",
        "│    Worktree cleanup (days)                                          8 ›  │",
        "│    Close agent windows after                                       10 ›  │",
        "│    Run commands in Rex                                             on ›  │",
        "│                                                                          │",
        "│  Notifications ────────────────────────────────────────────────────────  │",
        "│    Notifications                                                   on ›  │",
        "│    Sound                                                           on ›  │",
        "│    When it needs you                                               on ›  │",
        "│    When a turn ends                                                on ›  │",
        "│    When it fails                                                   on ›  │",
        "│                                                                          │",
        "│  Usage ───────────────────────────────────────────────────────────────▼  │",
        "│                                                                          │",
        "│  Wheel scrolls the transcript. Off lets you select text freely. Also     │",
        "│  ctrl+g.                                                                 │",
        "│  ↑↓:nav │ Esc:close │ Space:toggle │ Enter:edit │ /:search │ d:reset     │",
        "╰──────────────────────────────────────────────────────────────────────────╯",
    ];
    for (i, line) in want.iter().enumerate() {
        // (The thread's own text may show beside the layer, the prompt below its last row.)
        let got: String = out[top + i].chars().skip(pad.len()).collect();
        assert!(got.starts_with(line), "row {i}: {got:?}");
    }
}

#[test]
fn layer_on_home_at_45x24_and_scrolls_at_45x12() {
    let (mut a, _) = app();
    goto(&mut a, "agent");
    // 45 columns: the layer takes the whole width, the long names and values still fit.
    let out = render(&mut a, 45, 38);
    let top = out.iter().position(|r| r.contains("╭ Settings")).unwrap();
    let want = [
        "╭ Settings ──────────────────────────── [x] ╮",
        "│                                           │",
        "│ / to search                         10/24 │",
        "│ ───────────────────────────────────────── │",
        "│ Appearance ────────────────────────────── │",
        "│   Tool call density           collapsed › │",
        "│   Animated logo                      on › │",
        "│   Color mode                       auto › │",
        "│   Theme                        terminal › │",
        "│   Icons                         unicode › │",
        "│                                           │",
        "│ Mouse ─────────────────────────────────── │",
        "│   Capture mouse                      on › │",
        "│   Scroll lines                        3 › │",
        "│                                           │",
        "│ Editor & Input ────────────────────────── │",
        "│   Follow-up while working         steer › │",
        "│   Permission mode (new)            auto › │",
        "│ ❯ Agent (new threads)            claude › │",
        "│                                           │",
        "│ Threads ───────────────────────────────── │",
        "│   Auto title                        off › │",
        "│   Resume after limit                 on › │",
        "│   Snapshots                          on › │",
        "│   Auto-archive (days)                 7 › │",
        "│   Worktree cleanup (days)             8 › │",
        "│   Close agent windows after          10 › │",
        "│   Run commands in Rex                on › │",
        "│                                           │",
        "│ Notifications ─────────────────────────── │",
        "│   Notifications                      on › │",
        "│   Sound                              on ▼ │",
        "│                                           │",
        "│ Who answers in a new thread. ctrl+p on    │",
        "│ Home picks one for this session only.     │",
        "│                                           │",
        "│ ↑↓:nav │ Esc:close │ Space:toggle         │",
        "╰───────────────────────────────────────────╯",
    ];
    for (i, line) in want.iter().enumerate() {
        assert_eq!(out[top + i], *line, "row {i}");
    }
    // Twelve rows: the list scrolls to keep the selected row, and the search line shows where.
    let want = [
        "╭ Settings ──────────────────────────── [x] ╮",
        "│                                           │",
        "│ / to search                         10/24 │",
        "│ ───────────────────────────────────────── │",
        "│   Permission mode (new)            auto ▲ │",
        "│ ❯ Agent (new threads)            claude ▼ │",
        "│                                           │",
        "│ Who answers in a new thread. ctrl+p on    │",
        "│ Home picks one for this session only.     │",
        "│                                           │",
        "│ ↑↓:nav │ Esc:close │ Space:toggle         │",
        "╰───────────────────────────────────────────╯",
    ];
    assert_eq!(render(&mut a, 45, 12), want);
}

#[test]
fn clicks_select_a_row_and_the_cross_closes_the_layer() {
    let (mut a, _) = app();
    a.open_settings();
    let at = |out: &[String], text: &str| {
        let y = out.iter().position(|r| r.contains(text)).unwrap();
        let x = out[y].find(text).unwrap();
        Position::new(out[y][..x].chars().count() as u16, y as u16)
    };
    let out = render(&mut a, 100, 32);
    a.click(at(&out, "Scroll lines"));
    let Some(Overlay::Settings(s)) = &a.overlay else {
        panic!("closed by a row click")
    };
    assert_eq!(s.visible()[s.sel], index("scroll_lines"));
    // Nothing of the screen below answers while the layer is up.
    a.click(Position::new(0, 29));
    assert!(a.overlay.is_some());
    let out = render(&mut a, 100, 32);
    a.click(at(&out, "[x]"));
    assert!(a.overlay.is_none());
}

fn plain(rows: &[String]) -> String {
    rows.join(" ")
        .replace('│', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn the_tip_of_every_row_is_whole_on_a_phone() {
    let (mut a, _s) = app();
    for w in [40, 45] {
        for r in &ROWS {
            goto(&mut a, r.key);
            let text = plain(&render(&mut a, w, 36));
            let tip = r.tip.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(text.contains(&tip), "{w} cols, {}: {tip}\n{text}", r.key);
        }
    }
}

#[test]
fn the_notification_details_recede_while_notifications_are_off() {
    let (mut a, _s) = app();
    let fg_of = |a: &mut App, word: &str| {
        let mut term = Terminal::new(TestBackend::new(45, 48)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        let buf = term.backend().buffer();
        (0..48)
            .find_map(|y| {
                let row: Vec<&str> = (0..45).map(|x| buf[(x, y)].symbol()).collect();
                let at = row.join("").find(word)?;
                let c = &buf[(row.join("")[..at].chars().count() as u16, y)];
                Some((c.fg, c.modifier))
            })
            .unwrap_or_else(|| panic!("no {word:?} on screen"))
    };
    a.open_settings();
    let muted = (th::MUTED.fg().fg.unwrap(), th::MUTED.fg().add_modifier);
    assert_ne!(fg_of(&mut a, "When it fails"), muted);
    let Some(Overlay::Settings(s)) = &mut a.overlay else {
        panic!("closed")
    };
    s.values[index("notify")] = "off".into();
    assert_eq!(fg_of(&mut a, "When it fails"), muted);
    // The master switch itself stays as it is.
    assert_ne!(fg_of(&mut a, "Notifications  "), muted);
}

/// The setup skill ships a table of every key (`rip setup skill` embeds it): a new, renamed or
/// re-defaulted row must reach it.
#[test]
fn the_setup_skills_key_table_matches_the_settings_rows() {
    let doc =
        include_str!("../../../../../contrib/skills/ripperdoc-setup/references/config-keys.md");
    for row in &ROWS {
        let cell = |c: &str| format!("| `{}` |", c);
        let line = doc
            .lines()
            .find(|l| l.starts_with(&cell(row.key)))
            .unwrap_or_else(|| panic!("config-keys.md has no row for `{}`", row.key));
        assert!(
            line.contains(&format!("| `{}` |", row.default)),
            "default of `{}` is not `{}` in: {line}",
            row.key,
            row.default
        );
        let side = if remote(row.key) {
            "| ripd |"
        } else {
            "| TUI |"
        };
        assert!(line.contains(side), "{line}");
        let values: Vec<&str> = match row.kind {
            Kind::Choice(o) => o.to_vec(),
            Kind::Num(..) => vec![],
        };
        for v in values {
            assert!(
                line.contains(v),
                "`{}`: value {v} missing in {line}",
                row.key
            );
        }
    }
    for (key, ..) in rip_proto::CONFIG_KEYS {
        assert!(doc.contains(&format!("| `{key}` |")), "{key}");
    }
    assert!(doc.contains("| `routine_tz` |"));
}
