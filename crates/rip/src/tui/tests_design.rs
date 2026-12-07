//! The design system: colours come only from `theme`, every theme draws the same screens in other
//! colours, a selected row keeps the colours of what is on it, and the primitives of `layout` keep
//! their widths. `RIP_DUMP_DIR` makes `dump_the_themes` write ANSI-coloured screens to look at.

use super::{
    layout::{self, RowState},
    tests_look::{SCENES, cell_of, draw, scene, text, thread},
    theme as th, *,
};
use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier},
    text::{Line, Span},
};
use rip_proto::State;
use std::path::Path;

/// Files that may name a colour: the logo turns its inks into the colour of a role, and needs the
/// type for it; review mode writes the cells it drew as ANSI (`--dump`), which maps every colour.
const ALLOWED: [&str; 2] = ["tui/logo.rs", "tui/auto.rs"];

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if p.is_dir() {
            if name != "tests" {
                sources(&p, out);
            }
        } else if name.ends_with(".rs") && !name.starts_with("tests") && name != "theme.rs" {
            out.push(p);
        }
    }
}

#[test]
fn no_colour_is_named_outside_theme_rs() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    sources(&src, &mut files);
    assert!(files.len() > 30, "the scan found {} files", files.len());
    let mut bad = vec![];
    for f in files {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().to_string();
        if ALLOWED.contains(&rel.as_str()) {
            continue;
        }
        let code = std::fs::read_to_string(&f).unwrap();
        // The unit tests at the end of a file may name colours to check them.
        let code = code.split("\n#[cfg(test)]").next().unwrap_or("");
        for (i, l) in code.lines().enumerate() {
            let t = l.trim_start();
            if t.starts_with("//") {
                continue;
            }
            for pat in [
                "Color::",
                "Rgb(",
                "Indexed(",
                "REVERSED",
                "highlight_style",
                "ratatui::style::Color",
            ] {
                if t.contains(pat)
                    || (pat == "ratatui::style::Color" && t.contains("style::{Color"))
                {
                    bad.push(format!("{rel}:{}: {t}", i + 1));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "use a role of `theme` (see docs/tui.md, Theme & layout):\n{}",
        bad.join("\n")
    );
}

#[test]
fn every_theme_draws_the_same_screens_in_other_colours() {
    for name in SCENES {
        let (mut a, _l) = scene(name);
        // (`terminal` has no band behind code: a gutter instead; the others agree to the cell.)
        let base = text(&th::scoped(
            th::Theme::by_name("groknight").unwrap(),
            || draw(&mut a, 100, 30),
        ));
        for n in &th::NAMES[1..] {
            let t = th::Theme::by_name(n).unwrap();
            let got = text(&th::scoped(t, || draw(&mut a, 100, 30)));
            assert_eq!(got, base, "{name} in {n}");
        }
    }
}

/// The picker with a green dot on its picked row.
fn green_dot_picker() -> (App, std::os::unix::net::UnixListener) {
    let (mut a, l) = scene("picker");
    a.upsert(thread(
        "5c0de000-3",
        State::Idle,
        "green dot job",
        1_795_000_000,
    ));
    (a, l)
}

#[test]
fn a_selected_row_keeps_its_dot_and_is_never_inverted() {
    for n in th::NAMES {
        let t = th::Theme::by_name(n).unwrap();
        let (mut a, _l) = green_dot_picker();
        let (buf, ok, hi) = th::scoped(t, || {
            (draw(&mut a, 100, 30), th::OK.color(), th::HILITE.bg_color())
        });
        let title = cell_of(&buf, "green dot job");
        let at = title.symbol().to_string();
        assert_eq!(at, "g", "{n}");
        // The dot is two columns left of the title, on the same row.
        let tt = text(&buf);
        let (y, line) = tt
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains("green dot job"))
            .unwrap();
        let x = line[..line.find("green dot job").unwrap()].chars().count();
        let dot = &buf[((x - 2) as u16, y as u16)];
        assert_eq!(dot.symbol(), "●", "{n}: {line}");
        assert_eq!(dot.fg, ok, "{n}: the dot keeps its colour");
        assert!(!dot.modifier.contains(Modifier::REVERSED), "{n}");
        assert!(!title.modifier.contains(Modifier::REVERSED), "{n}");
        if t.has_surfaces() {
            assert_eq!(dot.bg, hi, "{n}: on the highlight surface");
            assert_eq!(title.bg, hi, "{n}");
            // Full width: the last column of the dialog's inside is on the surface too.
            let border = line[..line.rfind('│').unwrap()].chars().count();
            let last = &buf[((border - 1) as u16, y as u16)];
            assert_eq!(last.bg, hi, "{n}: the row is full width");
            assert_ne!(hi, Color::Reset);
        } else {
            assert!(title.modifier.contains(Modifier::BOLD), "{n}");
        }
    }
}

#[test]
fn hover_is_subtler_than_the_selection() {
    for n in &th::NAMES[1..] {
        let t = th::Theme::by_name(n).unwrap();
        th::scoped(t, || {
            assert_ne!(th::HOVER.bg_color(), th::HILITE.bg_color(), "{n}");
            assert_ne!(th::HOVER.bg_color(), th::BG.bg_color(), "{n}");
        });
    }
}

#[test]
fn selectable_rows_are_exactly_as_wide_as_asked_with_padding_both_sides() {
    for w in [20usize, 40, 45, 60, 100] {
        for state in [RowState::Rest, RowState::Hover, RowState::Selected] {
            let pad = layout::pad_x(w as u16) as usize;
            let line = layout::selectable(
                vec![Span::raw(
                    "a long label that has to be cut somewhere for sure",
                )],
                vec![Span::raw("ctrl+n")],
                w,
                pad,
                state,
            );
            assert_eq!(line.width(), w, "{w} {state:?}");
            let s: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(
                s.starts_with(&" ".repeat(pad)) && s.ends_with(&" ".repeat(pad)),
                "{s:?}"
            );
            assert_eq!(s.contains('❯'), state == RowState::Selected, "{s:?}");
        }
    }
    assert_eq!((layout::pad_x(45), layout::pad_x(60)), (1, 2));
}

#[test]
fn blocks_keep_their_width_and_say_what_they_are_in_every_theme() {
    for t in [th::Theme::Terminal, th::Theme::Cyberpunk] {
        th::scoped(t, || {
            let body = vec![Line::from("hello"), Line::from("second row")];
            let rows = layout::raised_block(body.clone(), 40, 2, Some("12:30"));
            assert_eq!(rows.len(), 4, "a blank row above and below");
            for r in &rows {
                assert_eq!(r.width(), 40, "{t:?}");
            }
            let flat: Vec<String> = rows
                .iter()
                .map(|r| r.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            assert!(flat[1].trim_end().ends_with("12:30") && flat[1].contains("hello"));
            // Without surfaces the block is told by a `┃`; with them by the fill.
            assert_eq!(flat[1].starts_with('┃'), !t.has_surfaces(), "{t:?}");
            let bar = layout::left_bar_block(body, None, 40);
            assert!(bar.iter().all(|l| l.spans[0].content.starts_with('┃')));
            let band = layout::band_line(vec![Span::raw("Read 3 files")], 40, 2, false);
            let open = layout::band_line(vec![Span::raw("Read 3 files")], 40, 2, true);
            assert_eq!((band.width(), open.width()), (40, 40));
            assert_ne!(band.spans[1].content, open.spans[1].content, "› and ⌄");
        });
    }
}

// ---- evidence ---------------------------------------------------------------------------------

fn sgr(c: Color, bg: bool) -> String {
    let base = if bg { 40 } else { 30 };
    match c {
        Color::Reset => format!("{}", base + 9),
        Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", base + 8),
        Color::Indexed(i) => format!("{};5;{i}", base + 8),
        Color::Black => format!("{base}"),
        Color::Red => format!("{}", base + 1),
        Color::Green => format!("{}", base + 2),
        Color::Yellow => format!("{}", base + 3),
        Color::Blue => format!("{}", base + 4),
        Color::Magenta => format!("{}", base + 5),
        Color::Cyan => format!("{}", base + 6),
        Color::Gray => format!("{}", base + 7),
        Color::DarkGray => format!("{}", base + 60),
        Color::LightRed => format!("{}", base + 61),
        Color::LightGreen => format!("{}", base + 62),
        Color::LightYellow => format!("{}", base + 63),
        Color::LightBlue => format!("{}", base + 64),
        Color::LightMagenta => format!("{}", base + 65),
        Color::LightCyan => format!("{}", base + 66),
        Color::White => format!("{}", base + 67),
    }
}

/// `buf` as text with ANSI colours (`cat` it in a terminal).
pub(super) fn ansi(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = String::new();
    for y in 0..a.height {
        for x in 0..a.width {
            let c = &buf[(x, y)];
            let m = c.modifier;
            let mut codes = vec!["0".to_string(), sgr(c.fg, false), sgr(c.bg, true)];
            for (f, code) in [
                (Modifier::BOLD, "1"),
                (Modifier::DIM, "2"),
                (Modifier::ITALIC, "3"),
                (Modifier::UNDERLINED, "4"),
                (Modifier::REVERSED, "7"),
            ] {
                if m.contains(f) {
                    codes.push(code.into());
                }
            }
            out.push_str(&format!("\x1b[{}m{}", codes.join(";"), c.symbol()));
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

/// Writes Home, a thread list with the picked row on a green dot and the model picker in five
/// themes to `$RIP_DUMP_DIR` (run with `COLORTERM=truecolor`); nothing without the variable.
#[test]
fn dump_the_themes() {
    let Ok(dir) = std::env::var("RIP_DUMP_DIR") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for n in [
        "terminal",
        "tokyo-night",
        "gruvbox-dark",
        "catppuccin-latte",
        "nord",
    ] {
        let t = th::Theme::by_name(n).unwrap();
        let mut all = String::new();
        for (title, scene_name, size) in [
            ("home", "home", (100, 30)),
            ("threads (picked row, green dot)", "picker", (100, 30)),
            ("model picker", "agent", (100, 30)),
        ] {
            let (mut a, _l) = if scene_name == "picker" {
                green_dot_picker()
            } else {
                scene(scene_name)
            };
            let buf = th::scoped(t, || draw(&mut a, size.0, size.1));
            all.push_str(&format!("\x1b[0m=== {n}: {title} ===\n"));
            all.push_str(&ansi(&buf));
            all.push('\n');
        }
        std::fs::write(Path::new(&dir).join(format!("{n}.ansi.txt")), all).unwrap();
    }
}
