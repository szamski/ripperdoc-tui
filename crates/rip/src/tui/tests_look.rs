//! Stage 20, the look: the `terminal` theme draws nothing but the terminal's own colours, the
//! cards and the picker at a phone's width and a laptop's, and the header drops whole chips.

use super::theme as th;
use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    style::{Color, Modifier},
};
use rip_proto::{Role, State};
use std::{os::unix::net::UnixListener, sync::atomic::Ordering};

pub(super) fn app() -> (App, UnixListener) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("rk{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.branch = Some("main".into());
    a.cwd = "/p/proj".into();
    // Never the developer's own config.
    a.home = std::env::temp_dir().join(format!("rk-home-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&a.home).unwrap();
    (a, l)
}

pub(super) fn thread(id: &str, state: State, title: &str, updated_at: i64) -> Thread {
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
        title: Some(title.into()),
        model: None,
        updated_at,
        archived_at: None,
        created_by: None,
    }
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

pub(super) fn open(a: &mut App, id: &str, state: State) {
    a.upsert(thread(id, state, "fix the build", 0));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
}

/// A turn with everything the transcript can show: markdown, code, a tool group.
fn conversation(id: &str) -> Vec<Event> {
    vec![
        ev(id, 1, EventKind::UserMsg, json!({"text": "fix the build"})),
        ev(
            id,
            2,
            EventKind::AgentText,
            json!({"text": "# Plan\n\nRun `cargo test`, see the [docs](https://x.io).\n\n- one\n- two\n\n> quoted\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n"}),
        ),
        ev(
            id,
            3,
            EventKind::ToolCall,
            json!({"id": "t3", "name": "Bash", "input": {"command": "cargo test"}}),
        ),
        ev(
            id,
            4,
            EventKind::ToolResult,
            json!({"id": "t3", "content": "ok", "is_error": false}),
        ),
    ]
}

fn questions() -> Value {
    json!([{"question": "How should I format the report?", "header": "Format",
            "multiSelect": false, "options": [
                {"label": "Summary", "description": "Brief overview"},
                {"label": "Detailed", "description": "Everything"}]}])
}

fn request(id: &str, seq: u64, tool: &str, input: Value, qs: Option<Value>) -> Event {
    let mut p = json!({"request_id": format!("r{seq}"),
        "tool_call": {"toolCallId": format!("tu{seq}"), "title": tool, "rawInput": input},
        "options": []});
    if let Some(q) = qs {
        p["questions"] = q;
    }
    ev(id, seq, EventKind::ApprovalRequest, p)
}

pub(super) fn limit(window: &str, pct: f64, status: &str) -> rip_proto::Limit {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    rip_proto::Limit {
        provider: "claude".into(),
        window: window.into(),
        used_pct: pct,
        resets_at: now + 4350,
        status: status.into(),
        overage: false,
    }
}

/// The main screens, by name.
pub(super) const SCENES: [&str; 11] = [
    "home", "thread", "approval", "ask", "settings", "picker", "agent", "limit", "help", "usage",
    "mode",
];

pub(super) fn scene(name: &str) -> (App, UnixListener) {
    let (mut a, l) = app();
    let id = "5c0de000-1";
    match name {
        "approval" | "ask" => open(&mut a, id, State::AwaitingApproval),
        _ => open(&mut a, id, State::Idle),
    }
    let mut evs = conversation(id);
    match name {
        "approval" => evs.push(request(
            id,
            5,
            "Bash",
            json!({"command": "rm -rf target"}),
            None,
        )),
        "ask" => evs.push(request(
            id,
            5,
            "AskUserQuestion",
            json!({"questions": questions()}),
            Some(questions()),
        )),
        _ => {}
    }
    a.events.insert(id.into(), evs);
    match name {
        "settings" => {
            // (`open_settings` asks ripd, which is not there.)
            let values = settings::ROWS.iter().map(|r| r.default.into()).collect();
            a.overlay = Some(Overlay::Settings(settings::Settings::new(values)));
        }
        "picker" => {
            a.upsert(thread("5c0de000-2", State::Running, "second job", 1));
            a.overlay = Some(Overlay::Picker(Picker::default()));
        }
        "agent" => {
            a.overlay = Some(Overlay::Model(model::Pick::for_new(
                (true, true),
                true,
                None,
                None,
                ("default", false),
                vec!["/p/x".into()],
                "/p/x",
            )));
        }
        "limit" => a.net(Msg::Limits(vec![limit("five_hour", 100.0, "rejected")])),
        "help" => a.open_help(),
        "mode" => a.open_mode(),
        "usage" => {
            a.limits = vec![
                limit("five_hour", 82.0, "allowed_warning"),
                limit("seven_day", 18.0, "allowed"),
            ];
            a.usage.insert(
                id.into(),
                rip_proto::Usage {
                    provider: "claude".into(),
                    model: Some("claude-opus-4-7".into()),
                    input_tokens: 12_400,
                    output_tokens: 3_400,
                    cache_read_tokens: 1_200_000,
                    cache_write_tokens: 40_000,
                    cost_usd: 0.42,
                    context_used: 46_000,
                    context_window: Some(256_000),
                    eco: None,
                },
            );
            a.open_usage();
        }
        "home" => a.screen = Screen::Home,
        _ => {}
    }
    (a, l)
}

pub(super) fn draw(a: &mut App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    term.backend().buffer().clone()
}

pub(super) fn text(buf: &Buffer) -> String {
    let a = buf.area;
    (0..a.height)
        .map(|y| {
            (0..a.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The logo is the one coloured thing on Home, in the brand's colours whatever the theme: its block
/// glyphs in the Cyberpunk inks (`logo::color`) are not counted.
fn brand_logo(c: &ratatui::buffer::Cell, col: Color) -> bool {
    let inks = th::scoped(th::Theme::Cyberpunk, || {
        [th::BRAND, th::ERROR, th::ACCENT, th::TEXT, th::DIM].map(|r| r.color())
    });
    let block =
        |g: char| "█▀▄▌▐ ▘▝▖▗▚▞▙▛▜▟".contains(g) || ('\u{1FB00}'..='\u{1FB3B}').contains(&g);
    c.symbol().chars().all(block) && inks.contains(&col)
}

/// The cells whose colour is an RGB or a palette index: the terminal theme has none.
fn fixed_colours(buf: &Buffer) -> Vec<(u16, u16, Color)> {
    let a = buf.area;
    let mut out = vec![];
    for y in 0..a.height {
        for x in 0..a.width {
            let c = &buf[(x, y)];
            for col in [c.fg, c.bg, c.underline_color] {
                if matches!(col, Color::Rgb(..) | Color::Indexed(_)) && !brand_logo(c, col) {
                    out.push((x, y, col));
                }
            }
        }
    }
    out
}

#[test]
fn the_terminal_theme_draws_no_rgb_and_no_palette_colour_on_any_main_screen() {
    // Unless the terminal told its background (below), it has no RGB of its own.
    for name in SCENES {
        for (w, h) in [(45, 30), (120, 40)] {
            let (mut a, _l) = scene(name);
            let buf = th::scoped(th::Theme::Terminal, || {
                th::with_reported_bg(None, || draw(&mut a, w, h))
            });
            let bad = fixed_colours(&buf);
            assert!(
                bad.is_empty(),
                "{name} {w}x{h}: {} fixed colours, the first {:?}\n{}",
                bad.len(),
                bad[0],
                text(&buf)
            );
        }
    }
}

#[test]
fn the_terminal_theme_draws_rgb_only_as_surfaces_derived_from_the_reported_background() {
    let reported = Some(th::Rgb(0x0d, 0x11, 0x17));
    let mut screens_with_fill = 0;
    for name in SCENES {
        for (w, h) in [(45, 30), (120, 40)] {
            let (mut a, _l) = scene(name);
            let (buf, surfaces) = th::scoped(th::Theme::Terminal, || {
                th::with_reported_bg(reported, || {
                    let s = [th::RAISED, th::BAND, th::HILITE, th::HOVER].map(|r| r.bg_color());
                    (draw(&mut a, w, h), s)
                })
            });
            let bad: Vec<_> = fixed_colours(&buf)
                .into_iter()
                .filter(|(x, y, col)| {
                    let c = &buf[(*x, *y)];
                    !(c.bg == *col && surfaces.contains(col))
                })
                .collect();
            assert!(
                bad.is_empty(),
                "{name} {w}x{h}: {:?}\n{}",
                bad[0],
                text(&buf)
            );
            screens_with_fill += usize::from(!fixed_colours(&buf).is_empty());
        }
    }
    assert!(screens_with_fill > 0, "some screen draws a surface");
}

#[test]
fn the_cyberpunk_theme_does_draw_them_so_the_check_above_means_something() {
    for name in SCENES {
        let (mut a, _l) = scene(name);
        let buf = th::scoped(th::Theme::Cyberpunk, || draw(&mut a, 120, 40));
        assert!(!fixed_colours(&buf).is_empty(), "{name}");
    }
}

/// The cell at the start of the first row with `needle`.
pub(super) fn cell_of<'a>(buf: &'a Buffer, needle: &str) -> &'a ratatui::buffer::Cell {
    let t = text(buf);
    let (y, line) = t
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?}\n{t}"));
    let x = line[..line.find(needle).unwrap()].chars().count();
    &buf[(x as u16, y as u16)]
}

#[test]
fn the_approval_card_at_45_and_120_columns_has_whole_row_options_and_one_picked_row() {
    for (w, h) in [(45u16, 30u16), (120, 40)] {
        let (mut a, _l) = scene("approval");
        let buf = th::scoped(th::Theme::Terminal, || draw(&mut a, w, h));
        let t = text(&buf);
        assert!(t.lines().all(|l| l.chars().count() <= w as usize), "{t}");
        for want in [
            "Bash wants to run  rm -rf target",
            "1 Yes",
            "2 Always in this project",
            "3 No",
            "4 Tell it what to do",
        ] {
            assert!(t.contains(want), "{w}: lacks {want:?}\n{t}");
        }
        // The card is in a frame of the attention colour, a column of │ down its rows.
        assert!(t.lines().filter(|l| l.contains('│')).count() >= 4, "{t}");
        // The first option is the picked one: bold (no fill in this theme, and never reversed),
        // and the others are not.
        let bold = |s: &str| cell_of(&buf, s).modifier.contains(Modifier::BOLD);
        assert!(bold("1 Yes") && !bold("Tell it what to do"), "{t}");
        assert!(!cell_of(&buf, "1 Yes").modifier.contains(Modifier::REVERSED));
        // Every option is a target of its own, as wide as its words (`1 Yes`), one row high.
        let hits = a.hits.borrow();
        for (name, want, label) in [
            ("Allow", Hit::Allow, "1 Yes"),
            ("Always", Hit::Always, "2 Always in this project"),
            ("Deny", Hit::Deny, "3 No"),
            ("Why", Hit::Why, "4 Tell it what to do"),
        ] {
            let (r, _) = hits
                .iter()
                .find(|(_, h)| *h == want)
                .unwrap_or_else(|| panic!("no {name} area"));
            assert!(
                r.width as usize >= label.chars().count() && r.height == 1 && r.width < w - 6,
                "{name} {w}: {r:?}"
            );
        }
    }
}

#[test]
fn the_question_card_at_45_and_120_columns_picks_a_row_and_taps_whole_rows() {
    for (w, h) in [(45u16, 30u16), (120, 40)] {
        let (mut a, _l) = scene("ask");
        let buf = th::scoped(th::Theme::Terminal, || draw(&mut a, w, h));
        let t = text(&buf);
        assert!(t.lines().all(|l| l.chars().count() <= w as usize), "{t}");
        for want in [
            "Format",
            "1 ( ) Summary",
            "2 ( ) Detailed",
            "Other",
            "Enter:next",
        ] {
            if want == "Enter:next" && w < 60 {
                // Only the one question: it says submit.
                assert!(t.contains("Enter:submit"), "{t}");
            } else if want != "Enter:next" {
                assert!(t.contains(want), "{w}: lacks {want:?}\n{t}");
            }
        }
        assert!(
            cell_of(&buf, "( ) Summary")
                .modifier
                .contains(Modifier::BOLD),
            "{t}"
        );
        let hits = a.hits.borrow();
        for i in 0..3 {
            assert!(
                hits.iter()
                    .any(|(r, h)| *h == Hit::AskOpt(i) && r.width >= w - 6),
                "option {i} at {w}"
            );
        }
    }
}

#[test]
fn the_picker_shows_four_lines_for_the_picked_thread_at_120_and_two_at_45() {
    for (w, h) in [(45u16, 24u16), (120, 30)] {
        let (mut a, _l) = scene("picker");
        // The newest thread is the picked one; its transcript is here: the last prompt and reply.
        a.events.insert(
            "5c0de000-2".into(),
            vec![
                ev(
                    "5c0de000-2",
                    1,
                    EventKind::UserMsg,
                    json!({"text": "please fix the flaky build"}),
                ),
                ev(
                    "5c0de000-2",
                    2,
                    EventKind::AgentText,
                    json!({"text": "done, the tests pass"}),
                ),
            ],
        );
        let buf = th::scoped(th::Theme::Terminal, || draw(&mut a, w, h));
        let t = text(&buf);
        assert!(t.lines().all(|l| l.chars().count() <= w as usize), "{t}");
        assert!(t.contains("Resume session") && t.contains("[x]"), "{t}");
        // The picked row is bold as a whole (no fill in this theme, never reversed), the other
        // one is not.
        assert!(
            cell_of(&buf, "second job")
                .modifier
                .contains(Modifier::BOLD)
                && !cell_of(&buf, "fix the build")
                    .modifier
                    .contains(Modifier::BOLD)
                && !cell_of(&buf, "second job")
                    .modifier
                    .contains(Modifier::REVERSED),
            "{t}"
        );
        let last = t.contains("please fix the flaky build") && t.contains("done, the tests pass");
        assert_eq!(last, w >= 100, "{w}:\n{t}");
        assert!(t.contains("claude / running"), "{t}");
    }
}

#[test]
fn the_header_drops_whole_chips_as_the_screen_narrows() {
    let (mut a, _l) = app();
    let id = "5c0de001-1";
    open(&mut a, id, State::Idle);
    a.net(Msg::Usage(
        id.into(),
        Box::new(rip_proto::Usage {
            provider: "claude".into(),
            cost_usd: 0.42,
            context_used: 58_300,
            context_window: Some(256_000),
            ..Default::default()
        }),
    ));
    a.net(Msg::Limits(vec![
        limit("five_hour", 75.0, "allowed"),
        limit("seven_day", 18.0, "allowed"),
    ]));
    let mut widest = 0;
    for w in 45..=140u16 {
        let t = text(&th::scoped(th::Theme::Terminal, || draw(&mut a, w, 24)));
        let head = t.lines().next().unwrap();
        assert!(head.chars().count() <= w as usize, "{w}: {head:?}");
        // A chip is there whole or not at all; of the windows only the most pressing one is, with
        // no reset time.
        assert!(
            !head.contains("week") && !head.contains('↻'),
            "{w}: {head:?}"
        );
        for (part, whole) in [("ctx", "23%"), ("5h", "5h 75%")] {
            assert!(
                !head.contains(part) || head.contains(whole),
                "{w}: {part} without {whole}: {head:?}"
            );
        }
        widest = widest.max(head.matches("·").count());
    }
    // At 45 columns the context and the 5-hour percentage are what is left; at 140 the same.
    let narrow = text(&th::scoped(th::Theme::Terminal, || draw(&mut a, 45, 24)));
    let head = narrow.lines().next().unwrap();
    assert!(
        head.contains("5h 75%") && !head.contains("week"),
        "{head:?}"
    );
    let wide = text(&th::scoped(th::Theme::Terminal, || draw(&mut a, 140, 24)));
    let head = wide.lines().next().unwrap();
    assert!(
        head.contains("ctx ▰▰▱▱▱▱▱▱▱▱ 23%") && head.contains("5h 75%") && !head.contains("week"),
        "{head:?}"
    );
    assert!(widest >= 1);
}

#[test]
fn settings_over_a_thread_name_the_theme_and_fit_both_widths() {
    for (w, h) in [(45u16, 30u16), (120, 44)] {
        let (mut a, _l) = scene("settings");
        let t = text(&th::scoped(th::Theme::Terminal, || draw(&mut a, w, h)));
        assert!(t.lines().all(|l| l.chars().count() <= w as usize), "{t}");
        for want in [
            "Settings",
            "[x]",
            "Appearance",
            "Theme",
            "‹ ripperdoc ›",
            "↑↓:move",
        ] {
            assert!(t.contains(want), "{w}: lacks {want:?}\n{t}");
        }
    }
}

/// The design's colours land where it puts them: the yellow bar and the magenta count in the
/// header (on the raised row), the magenta frame and tint of the approval card with yellow keys,
/// the cyan `❯`, the yellow bar of the person's message.
#[test]
fn the_ripperdoc_theme_paints_the_header_the_approval_card_and_the_prompt_like_the_design() {
    let (mut a, _l) = scene("approval");
    let (buf, [mark, attn, accent, tint, raised, secondary]) =
        th::scoped(th::Theme::Ripperdoc, || {
            (
                draw(&mut a, 120, 40),
                [
                    th::MARK.color(),
                    th::ATTENTION.color(),
                    th::ACCENT.color(),
                    th::TINT.bg_color(),
                    th::RAISED.bg_color(),
                    th::SECONDARY.color(),
                ],
            )
        });
    let t = text(&buf);
    let cell = |s: &str| cell_of(&buf, s);
    // Header: `▍rip · 1 thread · 1 needs you`, on the raised row.
    assert!(
        t.lines()
            .next()
            .unwrap()
            .contains("▍rip · 1 thread · 1 needs you"),
        "{t}"
    );
    assert_eq!((cell("▍rip").fg, cell("▍rip").bg), (mark, raised));
    assert_eq!(cell("1 needs you").fg, attn);
    // The card: the left rail in the attention colour on the tint (the edges above and below it are
    // the thin lines of the same colour on the ground), `◆` and the yellow keys.
    let row = t.lines().position(|l| l.contains("◆ Bash")).unwrap();
    let rail = t.lines().nth(row).unwrap().find('▏').unwrap();
    let rail = t.lines().nth(row).unwrap()[..rail].chars().count() as u16;
    let rail = &buf[(rail, row as u16)];
    assert_eq!((rail.fg, rail.bg), (attn, tint), "{t}");
    let top = t.lines().nth(row - 1).unwrap();
    assert!(top.contains("▁▁▁▁"), "{t}");
    assert!(t.lines().nth(row + 2).unwrap().contains("▔▔▔▔"), "{t}");
    assert_eq!(cell("◆ Bash").fg, attn);
    assert_eq!(cell("wants to run").fg, secondary);
    let key = cell("1 Yes");
    assert_eq!(
        (key.fg, key.modifier.contains(Modifier::BOLD)),
        (mark, true)
    );
    // The prompt's `❯` is the accent; the person's message has the yellow bar.
    assert_eq!(cell("❯").fg, accent);
    assert_eq!(cell("▍ ").fg, mark);
}

/// A theme that has no tint, no marker colour of its own or no attention colour gets the
/// look it had: the band, the accent and the warning.
#[test]
fn the_other_themes_keep_the_band_the_accent_and_the_warning_for_the_new_roles() {
    for n in ["groknight", "tokyo-night", "cyberpunk", "nord"] {
        let t = th::Theme::by_name(n).unwrap();
        th::scoped(t, || {
            assert_eq!(th::TINT.bg_color(), th::BAND.bg_color(), "{n}");
            assert_eq!(th::TINT_HILITE.bg_color(), th::HILITE.bg_color(), "{n}");
            assert_eq!(th::MARK.color(), th::ACCENT.color(), "{n}");
            assert_eq!(th::ATTENTION.color(), th::WARNING.color(), "{n}");
        });
    }
    // `terminal` keeps its own ground: no fill for the tint.
    th::scoped(th::Theme::Terminal, || {
        assert_eq!(th::TINT.bg_color(), Color::Reset);
        assert_eq!(th::TINT_HILITE.bg_color(), Color::Reset);
    });
}

/// The right of the header as the design has it: `ctx` muted, its bar and percentage in the accent
/// (the empty cells in the bar's own grey), `5h` muted with its percentage secondary, `eco` muted
/// and its figure green.
#[test]
fn the_ripperdoc_header_colours_the_context_the_window_and_the_estimate() {
    let (mut a, _l) = app();
    let id = "5c0de002-1";
    open(&mut a, id, State::Idle);
    a.eco = true;
    a.net(Msg::Usage(
        id.into(),
        Box::new(rip_proto::Usage {
            provider: "claude".into(),
            context_used: 105_000,
            context_window: Some(256_000),
            eco: Some(rip_proto::Eco {
                wh_min: 0.2,
                wh_max: 0.4,
                ..Default::default()
            }),
            ..Default::default()
        }),
    ));
    a.net(Msg::Limits(vec![limit("five_hour", 18.0, "allowed")]));
    let (buf, [muted, accent, bar, secondary, ok]) = th::scoped(th::Theme::Ripperdoc, || {
        (
            draw(&mut a, 120, 24),
            [
                th::MUTED.color(),
                th::ACCENT.color(),
                th::BAR.color(),
                th::SECONDARY.color(),
                th::OK.color(),
            ],
        )
    });
    let t = text(&buf);
    let head = t.lines().next().unwrap();
    assert!(
        head.contains("ctx ▰▰▰▰▱▱▱▱▱▱ 41%   5h 18%   eco 0.3 Wh") && !head.contains('↻'),
        "{head}"
    );
    let cell = |s: &str| cell_of(&buf, s);
    assert_eq!(cell("ctx").fg, muted);
    assert_eq!((cell("▰").fg, cell("▱").fg), (accent, bar));
    assert_eq!(cell("41%").fg, accent);
    assert_eq!((cell("5h").fg, cell("18%").fg), (muted, secondary));
    assert_eq!((cell("eco").fg, cell("0.3 Wh").fg), (muted, ok));
}
