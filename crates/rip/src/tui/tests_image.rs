//! Stage 2: inline images (kitty graphics), mermaid blocks and the usage charts, as far as a test
//! can see them: the lines and cells the frame is made of and what goes to the terminal.

use super::image::{self, testing};
use super::*;
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect};
use rip_proto::State;
use std::{os::unix::net::UnixListener, path::Path, sync::atomic::AtomicUsize};

fn app() -> (App, UnixListener) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("ti{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.cwd = "/usr/local/src/ripperdoc-tui".into();
    a.home = std::env::temp_dir().join(format!("ti-home-{}-{n}", std::process::id()));
    (a, l)
}

/// A directory of its own, to hold the images of a test (and stand for `attachments/`).
fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ti-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn png(path: &Path, w: u32, h: u32) {
    image_crate::RgbaImage::from_pixel(w, h, image_crate::Rgba([200, 30, 30, 255]))
        .save(path)
        .unwrap();
}
use ::image as image_crate;

fn ev(seq: u64, kind: EventKind, payload: Value) -> Event {
    Event {
        thread: "t1".into(),
        seq,
        ts: 0,
        kind,
        payload,
    }
}

fn thread(id: &str) -> Thread {
    Thread {
        id: id.into(),
        project: "/p".into(),
        provider: Provider::Claude {
            permission_mode: None,
            model: None,
            effort: None,
        },
        cwd: "/p".into(),
        state: State::Idle,
        provider_session: None,
        role: Role::Plain,
        worktree: None,
        imported_from: None,
        title: Some("shots".into()),
        model: None,
        updated_at: 0,
        archived_at: None,
        created_by: None,
        agents_running: 0,
    }
}

fn text(lines: &[ratatui::text::Line]) -> Vec<String> {
    lines.iter().map(|l| l.to_string()).collect()
}

#[test]
fn only_kitty_terminals_get_pictures() {
    let env = |pairs: &'static [(&str, &str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    };
    assert!(image::detect(env(&[("TERM_PROGRAM", "rex")])));
    assert!(image::detect(env(&[("TERM_PROGRAM", "ghostty")])));
    assert!(image::detect(env(&[("TERM", "xterm-kitty")])));
    assert!(image::detect(env(&[("TERM", "xterm-ghostty")])));
    assert!(!image::detect(env(&[("TERM_PROGRAM", "Apple_Terminal")])));
    // WezTerm has no placeholders, tmux needs a passthrough; the switch overrides.
    assert!(!image::detect(env(&[("TERM_PROGRAM", "WezTerm")])));
    assert!(!image::detect(env(&[
        ("TERM_PROGRAM", "rex"),
        ("TMUX", "/tmp/x")
    ])));
    assert!(!image::detect(env(&[
        ("TERM_PROGRAM", "rex"),
        ("RIPPERDOC_IMAGES", "0")
    ])));
    assert!(image::detect(env(&[("RIPPERDOC_IMAGES", "1")])));
}

#[test]
fn a_picture_fits_the_width_and_the_height_and_is_never_enlarged() {
    // 1280x720 in 41 columns of 10x20 pixels: 41 wide, the height follows the proportion.
    assert_eq!(image::fit((1280, 720), (10, 20), 41, 14), (41, 12));
    // A tall one is limited by the rows.
    assert_eq!(image::fit((400, 4000), (10, 20), 72, 14), (3, 14));
    // A small one stays small.
    assert_eq!(image::fit((40, 40), (10, 20), 72, 14), (4, 2));
}

#[test]
fn the_zoomed_picture_is_sent_once_at_its_own_size_and_placed_in_the_whole_box() {
    // Live bug: a 400x200 picture was sent as 400x200 pixels (`ratatui-image`'s `Fit` never
    // enlarges) and drawn in the top-left of the window, while the hint sat under the full box.
    let d = dir("zoom");
    let f = d.join("small.png");
    png(&f, 400, 200);
    testing::on(&d);
    let area = Rect::new(0, 0, 120, 40);
    let mut buf = Buffer::empty(area);
    image::view(&mut buf, area, &f);
    testing::settle();
    testing::sent();
    image::view(&mut buf, area, &f);
    let sent = testing::sent();
    // The picture is the largest that fits what the modal's frame leaves (its border, a title row).
    let room = Rect::new(1, 2, 118, 37);
    let (pic, _) = image::zoom(room, (400, 200), (10, 20), 9);
    assert!(pic.width >= 100 && pic.x > 0, "{pic:?}");
    let apc = &sent[0];
    // The terminal gets the source pixels and the cells of the whole box, and scales them itself.
    let cells = format!("s=400,v=200,c={},r={}", pic.width, pic.height);
    assert!(apc.contains(&cells), "{cells}: {apc}");
    // And its placeholders cover the picture's rect, centred.
    assert_ne!(buf[(pic.x, pic.y)].symbol(), " ");
    assert_ne!(buf[(pic.right() - 1, pic.bottom() - 1)].symbol(), " ");
    assert_eq!(buf[(0, 0)].symbol(), " ");
    // In a frame of the modals, with its title and the way out under it.
    assert_eq!(buf[(pic.x - 1, pic.y - 2)].symbol(), "╭");
}

#[test]
fn a_cell_size_comes_from_the_report_or_falls_back_to_10_by_20() {
    assert_eq!(image::cell_px(Some((100, 50, 1800, 1800))), (18, 36));
    // No report, zeros (Rex before it knows its pixels, ssh, tmux) or less than a pixel per cell.
    assert_eq!(image::cell_px(None), (10, 20));
    assert_eq!(image::cell_px(Some((100, 50, 0, 0))), (10, 20));
    assert_eq!(image::cell_px(Some((0, 0, 800, 600))), (10, 20));
}

#[test]
fn the_zoomed_picture_is_as_large_as_fits_centred_with_its_hint_right_under_it() {
    let font = (10, 20);
    let hint = 9; // `Esc:close`
    // 120x40, a 640x320 picture: it takes the whole width (120x30 cells) and, with the hint row,
    // the block of 31 rows sits in the middle.
    let (pic, h) = image::zoom(Rect::new(0, 0, 120, 40), (640, 320), font, hint);
    assert_eq!(pic, Rect::new(0, 4, 120, 30));
    assert_eq!(h, Rect::new(56, 34, 9, 1));
    // A small picture is enlarged to the box, not left at its own size, and the box may be offset.
    let area = Rect::new(3, 2, 80, 24);
    let (pic, h) = image::zoom(area, (100, 100), font, hint);
    assert_eq!((pic.width, pic.height), (46, 23));
    assert!(pic.width * 10 > 100, "enlarged");
    // Both ways centred (within a cell), the hint on the row below the picture, on its middle.
    let side = (pic.x - area.x).abs_diff(area.right() - pic.right());
    let block = (pic.y - area.y).abs_diff(area.bottom() - h.bottom());
    assert!(side <= 1 && block <= 1, "{pic:?} {h:?}");
    assert_eq!(h.y, pic.bottom());
    assert!((pic.x + pic.width / 2).abs_diff(h.x + h.width / 2) <= 1);
    // A tall picture is held by the rows; the hint stays in the area.
    let (pic, h) = image::zoom(area, (400, 4000), font, hint);
    assert_eq!(pic.height, 23);
    assert!(pic.width < 10 && h.right() <= area.right() && h.bottom() <= area.bottom());
    assert!((pic.x + pic.width / 2).abs_diff(h.x + h.width / 2) <= 1);
    // A window narrower than the hint clips it to the window.
    let (_, h) = image::zoom(Rect::new(0, 0, 6, 10), (100, 100), font, hint);
    assert_eq!((h.x, h.width), (0, 6));
}

#[test]
fn without_graphics_an_image_is_one_line_of_text() {
    let d = dir("fallback");
    let f = d.join("shot.png");
    png(&f, 64, 32);
    // Graphics are off in a test: the size is read from the file, nothing more.
    testing::off(&d);
    assert_eq!(
        text(&image::block(&f, "shot.png", 60)),
        ["[image 64×32 shot.png]"]
    );
    // A file that is not there (a remote machine's path) has no size.
    let gone = d.join("gone.png");
    assert_eq!(
        text(&image::block(&gone, "gone.png", 60)),
        ["[image gone.png]"]
    );
    // Narrow: clipped, not wrapped.
    assert!(image::block(&f, "shot.png", 12)[0].width() <= 12);
}

#[test]
fn only_the_transcript_files_are_read() {
    let d = dir("root");
    let inside = d.join("a.png");
    png(&inside, 8, 8);
    let outside = dir("elsewhere").join("b.png");
    png(&outside, 8, 8);
    testing::on(&d);
    assert!(image::block(&inside, "a.png", 60).len() > 1);
    assert_eq!(
        text(&image::block(&outside, "b.png", 60)),
        ["[image b.png]"]
    );
    // `..` out of the root is no way in, and a link is not followed.
    let sneaky = d
        .join("..")
        .join(outside.parent().unwrap().file_name().unwrap())
        .join("b.png");
    assert_eq!(text(&image::block(&sneaky, "b.png", 60)), ["[image b.png]"]);
    let link = d.join("link.png");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    assert_eq!(
        text(&image::block(&link, "link.png", 60)),
        ["[image link.png]"]
    );
}

#[test]
fn a_block_is_a_caption_and_rows_that_scan_finds_again() {
    let d = dir("block");
    let f = d.join("shot.png");
    png(&f, 800, 400);
    testing::on(&d);
    let lines = image::block(&f, "shot.png", 41);
    let (cols, rows) = image::fit((800, 400), image::font(), 41, 14);
    assert_eq!(lines.len(), 1 + rows as usize);
    assert!(lines[0].to_string().starts_with("shot.png  800×400"));
    // The rows are blank to a selection, and the whole picture is found when all rows show.
    assert!(
        lines[1..]
            .iter()
            .all(|l| crate::tui::select::row_text(l).is_empty())
    );
    let found = image::scan(&lines);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, 1);
    // Scrolled so that the caption and the first rows are off the top: a picture that starts
    // mid-way is still one picture.
    let cut = image::scan(&lines[3..]);
    assert_eq!((cut.len(), cut[0].line), (1, 0));
    let _ = cols;
}

#[test]
fn the_picture_is_sent_once_and_the_frame_holds_only_placeholders() {
    let d = dir("paint");
    let f = d.join("shot.png");
    png(&f, 200, 100);
    testing::on(&d);
    let lines = image::block(&f, "shot.png", 40);
    let area = Rect::new(2, 1, 40, 20);
    let places = image::scan(&lines[1..]);
    let frame = |places: &[image::Place]| {
        let mut buf = Buffer::empty(Rect::new(0, 0, 50, 24));
        image::paint(&mut buf, area, places);
        buf
    };
    // The first frame: still decoding, a note where the picture goes.
    let buf = frame(&places);
    assert!(buf.content().iter().any(|c| c.symbol().starts_with('l')));
    testing::settle();
    let buf = frame(&places);
    let sent = testing::sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("\x1b_G") && sent[0].contains("a=T,U=1"));
    // Cells of the picture carry the placeholder character; none carries the data.
    let holders = buf
        .content()
        .iter()
        .filter(|c| c.symbol().contains('\u{10EEEE}'))
        .count();
    assert!(holders > 0);
    assert!(buf.content().iter().all(|c| !c.symbol().contains('\x1b')));
    // Later frames (a scroll, a popup closing) send nothing more.
    frame(&places);
    assert!(testing::sent().is_empty());
}

#[test]
fn images_of_a_thread_are_found_in_messages_and_tool_results() {
    let evs = [
        ev(
            1,
            EventKind::UserMsg,
            json!({"text": "look", "attachments": [
                {"path": "/h/attachments/t1/1-a.png", "name": "a.png", "mime": "image/png"},
                {"path": "/h/attachments/t1/2-n.txt", "name": "n.txt", "mime": "application/octet-stream"}]}),
        ),
        ev(
            2,
            EventKind::ToolResult,
            json!({"id": "x", "content": [{"type": "text", "text": "ok"},
                {"type": "image", "path": "/h/attachments/t1/tool-1.png", "mime": "image/png"}]}),
        ),
        // A subagent's result is not shown in the main transcript, nor is data without a file.
        ev(
            3,
            EventKind::ToolResult,
            json!({"id": "y", "parent": "p", "content": [{"type": "image", "path": "/h/x.png"}]}),
        ),
        ev(
            4,
            EventKind::ToolResult,
            json!({"id": "z", "content": [{"type": "image", "mime": "image/png"}]}),
        ),
    ];
    let names: Vec<_> = evs.iter().flat_map(image::files).map(|(_, n)| n).collect();
    assert_eq!(names, ["a.png", "tool-1.png"]);
    assert_eq!(
        image::latest(&evs),
        Some(PathBuf::from("/h/attachments/t1/tool-1.png"))
    );
    // The line of a result that holds a picture does not print its JSON.
    assert_eq!(ui::flat(&evs[1].payload["content"]), "ok [image]");
}

#[test]
fn a_tool_screenshot_shows_in_the_transcript_and_f4_opens_it() {
    let d = dir("shot");
    let f = d.join("tool-1.png");
    png(&f, 300, 200);
    testing::on(&d);
    let (mut a, _l) = app();
    a.upsert(Thread {
        state: State::Idle,
        ..thread("t1")
    });
    a.screen = Screen::Thread;
    a.current = Some("t1".into());
    a.events.insert(
        "t1".into(),
        vec![
            ev(1, EventKind::UserMsg, json!({"text": "screenshot it"})),
            ev(
                2,
                EventKind::ToolCall,
                json!({"id": "x", "name": "mcp__pw__screenshot", "input": {}}),
            ),
            ev(
                3,
                EventKind::ToolResult,
                json!({"id": "x", "content": [{"type": "image", "path": f, "mime": "image/png"}]}),
            ),
        ],
    );
    let mut term = Terminal::new(TestBackend::new(60, 30)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let screen = |t: &Terminal<TestBackend>| {
        let b = t.backend().buffer();
        (0..30)
            .map(|y| (0..60).map(|x| b[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(
        screen(&term).contains("tool-1.png  300×200"),
        "{}",
        screen(&term)
    );
    // A click on the picture opens it full screen, any key puts it away.
    let hit = a
        .hits
        .borrow()
        .iter()
        .find(|(_, h)| matches!(h, Hit::Image(_)))
        .map(|(r, _)| *r)
        .unwrap();
    a.click(ratatui::layout::Position::new(hit.x, hit.y));
    assert_eq!(a.imgview.as_deref(), Some(f.as_path()));
    testing::settle();
    term.draw(|f| a.draw(f)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let shown = screen(&term);
    assert!(shown.contains("Esc:close"));
    // The hint is centred in the window (60 columns, `Esc:close` is 9), a little under the middle.
    let (y, row) = shown
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("Esc:close"))
        .unwrap();
    let x = row.find("Esc:close").unwrap();
    assert!((25..=26).contains(&x), "row {y}: {row:?}");
    assert!((13..=27).contains(&y), "row {y}\n{shown}");
    a.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(a.imgview.is_none());
    a.key(KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE));
    assert_eq!(a.imgview.as_deref(), Some(f.as_path()));
}

#[test]
fn a_pending_image_has_a_thumbnail_above_its_chip() {
    let d = dir("thumb");
    let f = d.join("pending.png");
    png(&f, 300, 200);
    testing::on(&d);
    let (mut a, _l) = app();
    a.upsert(thread("t1"));
    a.screen = Screen::Thread;
    a.current = Some("t1".into());
    a.attached = vec![f];
    let mut term = Terminal::new(TestBackend::new(60, 30)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    testing::settle();
    term.draw(|f| a.draw(f)).unwrap();
    let b = term.backend().buffer();
    let rows: Vec<String> = (0..30)
        .map(|y| (0..60).map(|x| b[(x, y)].symbol()).collect::<String>())
        .collect();
    let chip = rows
        .iter()
        .position(|r| r.contains("[img: pending.png]"))
        .unwrap();
    assert!(
        rows[chip - 3..chip]
            .iter()
            .any(|r| r.contains('\u{10EEEE}')),
        "{rows:#?}"
    );
    // On a short screen there is no room for it.
    let mut small = Terminal::new(TestBackend::new(60, 20)).unwrap();
    small.draw(|f| a.draw(f)).unwrap();
    let b = small.backend().buffer();
    assert!(
        b.content()
            .iter()
            .all(|c| !c.symbol().contains('\u{10EEEE}'))
    );
}

#[test]
fn a_mermaid_block_stays_code_where_it_cannot_be_drawn() {
    let src = "text\n\n```mermaid\ngraph TD\n  A-->B\n```\n";
    let lines = md::render(src, 40);
    let rows = text(&lines);
    assert!(rows.iter().any(|r| r.contains("mermaid")));
    assert!(rows.iter().any(|r| r.contains("A-->B")));
    assert!(
        !rows.iter().any(|r| r.contains("mermaid ·")),
        "no hint without graphics: {rows:?}"
    );
}

#[test]
fn mmdc_renders_into_the_cache_and_a_failure_is_remembered() {
    let d = dir("mmdc");
    let fixture = d.join("fixture.png");
    png(&fixture, 20, 10);
    // A program that does what mmdc does with `-o`: puts a picture there.
    let ok = d.join("ok.sh");
    std::fs::write(&ok, format!("#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=\"$2\"; shift; done\ncp {} \"$out\"\n", fixture.display())).unwrap();
    let bad = d.join("bad.sh");
    std::fs::write(&bad, "#!/bin/sh\nexit 3\n").unwrap();
    for p in [&ok, &bad] {
        std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let cache = d.join("cache");
    let k = mermaid::key("graph TD; A-->B");
    assert!(mermaid::render(&cache, &ok, "graph TD; A-->B", &k));
    assert!(cache.join(format!("{k}.png")).is_file());
    // Neither the input nor a half-written file stays.
    assert!(
        !cache.join(format!("{k}.mmd")).exists() && !cache.join(format!("{k}.tmp.png")).exists()
    );
    let k2 = mermaid::key("graph TD; A-->C");
    assert!(!mermaid::render(&cache, &bad, "graph TD; A-->C", &k2));
    assert!(!cache.join(format!("{k2}.png")).exists());
}

#[test]
fn usage_shows_the_bars_and_scrolls_when_the_screen_is_short() {
    let (mut a, _l) = app();
    a.upsert(thread("t1"));
    a.screen = Screen::Thread;
    a.current = Some("t1".into());
    let now = ui::unix_secs();
    a.limits = vec![rip_proto::Limit {
        provider: "claude".into(),
        window: "five_hour".into(),
        used_pct: 42.0,
        resets_at: now + 3600,
        status: "allowed".into(),
        overage: false,
    }];
    a.open_usage();
    let draw = |a: &mut App, h: u16| {
        let mut term = Terminal::new(TestBackend::new(44, h)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        let b = term.backend().buffer();
        (0..h)
            .map(|y| (0..44).map(|x| b[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let tall = draw(&mut a, 40);
    assert!(
        tall.contains("used")
            && tall.contains("42%")
            && tall.contains("elapsed")
            && tall.contains('▆'),
        "{tall}"
    );
    assert!(tall.contains("resets in"), "{tall}");
    // A short screen shows the top; the rest is a scroll away.
    let short = draw(&mut a, 9);
    assert!(
        short.contains("Session (5h)") && !short.contains("elapsed"),
        "{short}"
    );
    a.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    // The end is the history, still asked for.
    assert!(draw(&mut a, 9).contains("loading…"));
}

/// Stage 1 x stage 2: the link and hover pass leaves the cells of a picture alone (a link there
/// would wrap the placeholder cells in OSC 8 and the hover would repaint their colours), and
/// Enter still steers with a thumbnail pending.
#[test]
fn links_and_hover_skip_pictures_and_enter_steers_with_a_thumbnail() {
    let d = dir("fx");
    let f = d.join("tool-1.png");
    let pending = d.join("pending.png");
    png(&f, 300, 200);
    png(&pending, 300, 200);
    testing::on(&d);
    let (mut a, _l) = app();
    a.upsert(Thread {
        state: State::Running,
        ..thread("t1")
    });
    a.screen = Screen::Thread;
    a.current = Some("t1".into());
    a.mouse = true;
    a.fx.caps.links = true;
    a.events.insert(
        "t1".into(),
        vec![
            ev(1, EventKind::UserMsg, json!({"text": "screenshot it"})),
            ev(
                2,
                EventKind::ToolCall,
                json!({"id": "x", "name": "mcp__pw__screenshot", "input": {}}),
            ),
            ev(
                3,
                EventKind::ToolResult,
                json!({"id": "x", "content": [{"type": "image", "path": f, "mime": "image/png"}]}),
            ),
        ],
    );
    let mut term = Terminal::new(TestBackend::new(60, 30)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    testing::settle();
    term.draw(|f| a.draw(f)).unwrap();
    let pic = a
        .hits
        .borrow()
        .iter()
        .find(|(_, h)| matches!(h, Hit::Image(_)))
        .map(|(r, _)| *r)
        .unwrap();
    // A URL written over the picture's rows, then the pass: no link, no highlight on it.
    let url = "https://example.com/x";
    a.fx.at = Some(ratatui::layout::Position::new(pic.x + 1, pic.y + 1));
    term.draw(|f| {
        a.draw_screen(f);
        for (i, ch) in url.chars().enumerate() {
            f.buffer_mut()[(pic.x + i as u16, pic.y + 1)].set_char(ch);
        }
        let before = f.buffer_mut()[(pic.x + 1, pic.y + 1)].clone();
        a.fx_pass(f);
        let after = f.buffer_mut()[(pic.x + 1, pic.y + 1)].clone();
        assert_eq!(before, after, "the pass touched a picture cell");
    })
    .unwrap();
    assert!(
        a.fx.links.iter().all(|(r, _)| !r.intersects(pic)),
        "{:?}",
        a.fx.links
    );
    // Enter with a thumbnail pending steers the running turn.
    a.attached = vec![pending.clone()];
    a.input = "this instead".into();
    term.draw(|f| a.draw(f)).unwrap();
    a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let j = a.job.take().expect("a job");
    assert_eq!((j.mode, j.text.as_str()), ("steer", "this instead"));
    assert!(a.attached.is_empty());
}
