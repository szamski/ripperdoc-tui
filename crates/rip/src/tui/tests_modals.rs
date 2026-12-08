//! The modals share one look (`modal::frame_at`): the screen under them dimmed, a rounded frame, the
//! title and `[x]` in the first row, one line of keys at the bottom. A render test per screen holds
//! the words of the design; `RIP_DUMP_DIR` makes `dump_the_modals` write ANSI screens to look at.

use super::{
    image::testing,
    lists::{Kind as RowKind, Rows},
    modal::List,
    model::Pick,
    settings::{ROWS, Settings},
    tests_design::ansi,
    tests_look::{app, draw, ev, open, text, thread},
    theme as th,
    ui::unix_secs,
    *,
};
use rip_proto::{
    State,
    usage::{Bucket, History, LimitSample, ModelSpend, Spend},
};
use std::{os::unix::net::UnixListener, path::Path};

const NOW: i64 = 1_795_000_000_000;
const ID: &str = "d0000000-1";

/// The thread of the design: a user message, bands, an answer, the sidebar beside it.
fn base() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 2 * 3_600_000);
    open(&mut a, ID, State::AwaitingApproval);
    a.upsert(thread(
        ID,
        State::AwaitingApproval,
        "refactor acp map_update",
        NOW,
    ));
    let at = a.now_ms.unwrap();
    a.upsert(Thread {
        updated_at: at - 1_000,
        ..thread("d0000000-2", State::Running, "fix flaky snapshot test", NOW)
    });
    a.upsert(Thread {
        updated_at: at - 120_000,
        ..thread("d0000000-3", State::Idle, "docs: routines page", NOW)
    });
    a.upsert(thread(
        "d0000000-4",
        State::Idle,
        "bump ratatui to 0.30",
        NOW,
    ));
    let evs = vec![
        ev(
            ID,
            1,
            EventKind::UserMsg,
            json!({"text": "A thread's events load slowly on a big database. Find out why and fix it."}),
        ),
        ev(
            ID,
            2,
            EventKind::AgentText,
            json!({"text": "The table has an index on id only, so every read of a thread walks all events.\nA migration that adds the missing index fixes it."}),
        ),
    ];
    a.events.insert(ID.into(), evs);
    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

fn spend(input: u64, output: u64) -> Spend {
    Spend {
        input,
        output,
        turns: 1,
        ..Default::default()
    }
}

/// A history that ends now: a week of days, the hours of today and three models.
fn history() -> History {
    let now = unix_secs();
    let day = |ago: i64, s: Spend| Bucket {
        start: (now / 86400 - ago) * 86400,
        spend: s,
    };
    let hour = |ago: i64, s: Spend| Bucket {
        start: (now / 3600 - ago) * 3600,
        spend: s,
    };
    let model = |m: &str, s: Spend| ModelSpend {
        provider: "claude".into(),
        model: m.into(),
        spend: s,
    };
    History {
        now,
        days: [
            (13, 3),
            (12, 5),
            (10, 9),
            (9, 14),
            (8, 8),
            (7, 4),
            (6, 2),
            (4, 10),
            (3, 16),
            (2, 12),
            (1, 7),
            (0, 6),
        ]
        .iter()
        .map(|(ago, k)| day(*ago, spend(1000 * k, 400 * k)))
        .collect(),
        hours: (0..20)
            .map(|ago| {
                hour(
                    ago,
                    spend(300 * (1 + ago % 7) as u64, 100 * (1 + ago % 5) as u64),
                )
            })
            .collect(),
        models: vec![
            model("claude-opus-5-5", spend(60_000, 30_000)),
            model("claude-sonnet-5-5", spend(18_000, 8_000)),
            model("fable", spend(5_000, 2_000)),
        ],
        limits: vec![LimitSample {
            provider: "claude".into(),
            window: "five_hour".into(),
            ts: now - 3600,
            used_pct: 12.0,
            resets_at: now + 3 * 3600,
        }],
    }
}

fn usage_screen() -> (App, UnixListener) {
    let (mut a, l) = base();
    let now = unix_secs();
    let lim = |w: &str, pct: f64, ends: i64| rip_proto::Limit {
        provider: "claude".into(),
        window: w.into(),
        used_pct: pct,
        resets_at: now + ends,
        status: "allowed".into(),
        overage: false,
    };
    a.limits = vec![
        lim("five_hour", 18.0, 3 * 3600),
        lim("seven_day_overage_included", 44.0, 3 * 86400),
    ];
    a.usage.insert(
        ID.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            input_tokens: 18_000,
            output_tokens: 1_200,
            cache_read_tokens: 43_000,
            cache_write_tokens: 0,
            cost_usd: 0.07,
            context_used: 61_000,
            context_window: Some(200_000),
            eco: None,
        },
    );
    a.open_usage();
    if let Some(Overlay::Usage(u)) = &mut a.overlay {
        u.set_history(Some(history()), 0);
    }
    (a, l)
}

fn defaults_screen(open_list: bool) -> (App, UnixListener) {
    let (mut a, l) = base();
    let mut p = Pick::for_new(
        (true, true),
        true,
        Some("claude-opus-5-5"),
        Some("high"),
        ("auto", false),
        vec![],
        "/p/proj",
    );
    p.set(1, 2);
    if open_list {
        p.key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    }
    a.overlay = Some(Overlay::Model(p));
    (a, l)
}

fn settings_screen() -> (App, UnixListener) {
    let (mut a, l) = base();
    let values = ROWS.iter().map(|r| r.default.into()).collect();
    let mut s = Settings::new(values);
    s.sel = ROWS
        .iter()
        .position(|r| r.key == "permission_mode")
        .unwrap();
    a.overlay = Some(Overlay::Settings(s));
    (a, l)
}

fn help_screen() -> (App, UnixListener) {
    let (mut a, l) = base();
    a.overlay = Some(Overlay::List(List::help()));
    (a, l)
}

fn history_screen() -> (App, UnixListener) {
    let (mut a, l) = base();
    a.events.get_mut(ID).unwrap().push(ev(
        ID,
        3,
        EventKind::UserMsg,
        json!({"text": "Make the config loader validate what it reads"}),
    ));
    let mut r = Rows::finder(vec![
        (
            "Make the missing config file give the defaults, not an error".into(),
            "this thread · 10:39".into(),
        ),
        (
            "Make the config loader validate what it reads".into(),
            "this thread · 10:31".into(),
        ),
        (
            "Read the config from $XDG_CONFIG_HOME before ~/.config".into(),
            String::new(),
        ),
        (
            "Explain how the config reload handler works".into(),
            String::new(),
        ),
        ("Fix the flaky snapshot test".into(), String::new()),
        ("Bump ratatui to 0.30".into(), String::new()),
    ]);
    r.query = "config".into();
    r.refilter();
    a.overlay = Some(Overlay::Rows(r));
    (a, l)
}

fn image_screen() -> (App, UnixListener, PathBuf) {
    let (mut a, l) = base();
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("tm-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("architecture.png");
    ::image::RgbaImage::from_pixel(1280, 720, ::image::Rgba([40, 30, 80, 255]))
        .save(&f)
        .unwrap();
    testing::on(&d);
    a.imgview = Some(f);
    (a, l, d)
}

const W: u16 = 140;
const H: u16 = 36;

fn shot(a: &mut App) -> ratatui::buffer::Buffer {
    th::scoped(th::Theme::Ripperdoc, || draw(a, W, H))
}

#[test]
fn usage_is_a_modal_with_the_design_s_sections() {
    let (mut a, _l) = usage_screen();
    let t = text(&shot(&mut a));
    for want in [
        "Usage",
        "[x]",
        "This thread",
        "opus-5.5",
        "61K / 200K  30%",
        "Tokens",
        "cache read",
        "Limits",
        "Session (5h)",
        "used",
        "elapsed",
        "resets",
        "History",
        "Last 14 days",
        "Last 24 hours",
        "by model",
        "y:copy │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn the_defaults_dialog_lists_the_options_of_the_row_under_it() {
    let (mut a, _l) = defaults_screen(false);
    let t = text(&shot(&mut a));
    for want in [
        "New threads  defaults",
        "Who answers, how hard it thinks",
        "Agent",
        "‹ claude ›",
        "‹ Opus 5.5 ›",
        "claude-opus-5-5",
        "[ Save ]",
        "Enter:save │ Space:list │ ←→:change │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    let (mut a, _l) = defaults_screen(true);
    let t = text(&shot(&mut a));
    for want in [
        "Opus (latest)",
        "Opus 5.5",
        "claude-opus-5-5",
        "Sonnet (latest)",
        "the agent decides",
        "✓",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn settings_are_two_columns_with_the_tip_of_the_row_on_a_band() {
    let (mut a, _l) = settings_screen();
    let t = text(&shot(&mut a));
    for want in [
        "Settings  /settings · F2",
        "Appearance",
        "Threads",
        "Notifications",
        "‹ collapsed ›",
        "Permission mode (new)",
        "Mode of new threads",
        "↑↓:move │ ←→:change",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    // Two columns: a left and a right section share a row.
    assert!(
        t.lines()
            .any(|l| l.contains("Appearance") && l.contains("Threads")),
        "{t}"
    );
}

#[test]
fn help_is_grouped_in_two_columns_and_filtered_by_typing() {
    let (mut a, _l) = help_screen();
    let t = text(&shot(&mut a));
    for want in [
        "Help  keys and commands",
        "type to filter: a key, a word, a /command",
        "Conversation",
        "↑↓:scroll │ type:filter │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    if let Some(Overlay::List(l)) = &mut a.overlay {
        l.query = "steer".into();
    }
    let t = text(&shot(&mut a));
    assert!(t.contains("steer") && t.contains("Esc:clear"), "{t}");
}

#[test]
fn the_history_finder_sits_over_the_prompt_with_the_matches_marked() {
    let (mut a, _l) = history_screen();
    let buf = shot(&mut a);
    let t = text(&buf);
    for want in [
        "History  6 messages · this thread first",
        "4 of 6",
        "Make the missing config file",
        "this thread · 10:39",
        "Enter:put it in the prompt │ ↑↓:select │ Esc:close",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    // The matched word is in the accent of keys.
    let row = t
        .lines()
        .position(|l| l.contains("Make the missing config"))
        .unwrap();
    let col = t.lines().nth(row).unwrap().find("config").unwrap();
    let c = &buf[(col as u16, row as u16)];
    assert_eq!(c.fg, th::scoped(th::Theme::Ripperdoc, || th::MARK.color()));
    // The finder ends where the prompt begins.
    let prompt = t
        .lines()
        .position(|l| l.contains('❯') && l.contains("auto"))
        .unwrap_or(H as usize);
    let end = t.lines().position(|l| l.contains("Enter:put it")).unwrap();
    assert!(end < prompt, "{t}");
    let _ = RowKind::History;
}

#[test]
fn a_picture_is_in_a_frame_with_its_name_and_the_way_out_under_it() {
    let (mut a, _l, _d) = image_screen();
    shot(&mut a);
    testing::settle();
    let t = text(&shot(&mut a));
    for want in ["image · architecture.png  1280×720", "Esc:close", "╭", "╯"] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

/// Writes the six screens as ANSI (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_modals() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let put = |name: &str, a: &mut App| {
        let buf = shot(a);
        std::fs::write(Path::new(&dir).join(format!("{name}.ansi.txt")), ansi(&buf)).unwrap();
        std::fs::write(Path::new(&dir).join(format!("{name}.txt")), text(&buf)).unwrap();
    };
    put("09-usage", &mut usage_screen().0);
    put("10-defaults", &mut defaults_screen(true).0);
    put("11-settings", &mut settings_screen().0);
    put("12-help", &mut help_screen().0);
    put("13-history", &mut history_screen().0);
    let (mut a, _l, _d) = image_screen();
    shot(&mut a);
    testing::settle();
    put("14-image", &mut a);
}
