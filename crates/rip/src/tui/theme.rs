//! Colour roles of the TUI. Every colour on screen is one of these roles. The theme `terminal` (the
//! default) draws them with the terminal's own colours: the default foreground, the normal ANSI
//! colours, DIM and REVERSED, never an RGB value, so every emulator theme (light or dark) stays
//! readable. The theme `cyberpunk` draws them in RGB (dark `#111113` ground, cyan accent, yellow
//! brand, magenta glitches), turned into what the terminal can show only at the last moment: true
//! colour as it is, else the nearest of the 256 palette, else of the 16 ANSI colours. The Home
//! screen and the branding keep the cyberpunk look in every theme (`scoped`).

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use std::{
    cell::Cell,
    sync::atomic::{AtomicU8, Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

const fn hex(v: u32) -> Rgb {
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    /// The colours of the terminal emulator.
    Terminal,
    Cyberpunk,
}

/// 0 terminal, 1 cyberpunk.
static THEME: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// A theme forced for the code running in `scoped` (Home; tests).
    static FORCED: Cell<Option<Theme>> = const { Cell::new(None) };
}

pub fn theme() -> Theme {
    FORCED.get().unwrap_or(match THEME.load(Ordering::Relaxed) {
        1 => Theme::Cyberpunk,
        _ => Theme::Terminal,
    })
}

/// The setting `theme`: `terminal` or `cyberpunk` (anything else is the default).
pub fn set_theme(setting: &str) {
    THEME.store(u8::from(setting == "cyberpunk"), Ordering::Relaxed);
}

/// Runs `f` with `t` whatever the setting says.
pub fn scoped<R>(t: Theme, f: impl FnOnce() -> R) -> R {
    let before = FORCED.replace(Some(t));
    let out = f();
    FORCED.set(before);
    out
}

/// What a role is in the `terminal` theme.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A foreground colour (`Reset` is the terminal's own text colour).
    Fg(Color),
    /// A surface behind the text: the terminal's own background shows.
    Ground,
    /// The row under the cursor or the pointer: the colours swapped.
    Hilite,
}

/// A colour role: its RGB value for `cyberpunk` and what it is in `terminal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Role {
    rgb: Rgb,
    kind: Kind,
    /// Terminal: drawn dim (a role that fades into the ground).
    dim: bool,
}

const fn role(v: u32, kind: Kind, dim: bool) -> Role {
    Role {
        rgb: hex(v),
        kind,
        dim,
    }
}

/// The ground of the whole screen.
pub const BG: Role = role(0x111113, Kind::Ground, false);
/// A band lifted off the ground: a card. (The terminal has none.)
pub const BAND: Role = role(0x232327, Kind::Ground, false);
/// The row under the pointer or the cursor.
pub const HILITE: Role = role(0x2c2c31, Kind::Hilite, false);
/// Frames of what has no focus: decoration only, never text.
pub const BORDER: Role = role(0x323237, Kind::Fg(Color::DarkGray), false);
/// The frame of what has the keyboard.
pub const BORDER_FOCUS: Role = role(0x505058, Kind::Fg(Color::Reset), false);
pub const TEXT: Role = role(0xe2e2e7, Kind::Fg(Color::Reset), false);
pub const SECONDARY: Role = role(0xc3c3cb, Kind::Fg(Color::Reset), false);
/// Hints, metadata, placeholders.
pub const MUTED: Role = role(0x94949f, Kind::Fg(Color::Reset), true);
/// Separators and what should hardly be seen: decoration, never text (see `FAINT`).
pub const DIM: Role = role(0x5f5f6a, Kind::Fg(Color::DarkGray), false);
/// Text that should hardly be seen.
pub const FAINT: Role = role(0x5f5f6a, Kind::Fg(Color::Reset), true);
pub const ACCENT: Role = role(0x52bedc, Kind::Fg(Color::Cyan), false);
pub const BRAND: Role = role(0xfcee0a, Kind::Fg(Color::Yellow), false);
/// Errors and glitches.
pub const ERROR: Role = role(0xff3f86, Kind::Fg(Color::Red), false);
pub const OK: Role = role(0x6fd9a0, Kind::Fg(Color::Green), false);
/// Attention: approvals, queues, warnings.
pub const WARNING: Role = role(0xfcee0a, Kind::Fg(Color::Yellow), false);
pub const PATH: Role = role(0xe8a96b, Kind::Fg(Color::Magenta), false);

impl Rgb {
    /// `t` of the way from `self` to `to` (0 = self, 1 = to).
    pub fn blend(self, to: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * t.clamp(0.0, 1.0)).round() as u8
        };
        Rgb(m(self.0, to.0), m(self.1, to.1), m(self.2, to.2))
    }
}

impl Role {
    /// `t` of the way from `self` to `to` (0 = self, 1 = to). In the terminal theme there is no
    /// in between: what is closer to `self` is `self` dimmed, else `to`.
    pub fn blend(self, to: Role, t: f32) -> Role {
        let near = t.clamp(0.0, 1.0) < 0.5;
        let kind = if near || to.kind == Kind::Ground {
            self.kind
        } else {
            to.kind
        };
        Role {
            rgb: self.rgb.blend(to.rgb, t),
            kind,
            dim: if near || to.kind == Kind::Ground {
                self.dim || t >= 0.25
            } else {
                to.dim
            },
        }
    }

    /// Faded into the ground by `t`: what has no focus.
    pub fn recede(self, t: f32) -> Role {
        self.blend(BG, t)
    }

    /// As a foreground colour (no DIM in it: prefer `fg`).
    pub fn color(self) -> Color {
        match theme() {
            Theme::Cyberpunk => paint(self.rgb, false),
            Theme::Terminal => match self.kind {
                Kind::Fg(c) => c,
                _ => Color::Reset,
            },
        }
    }

    /// As a background colour (the terminal's own for the roles that are none).
    pub fn bg_color(self) -> Color {
        match theme() {
            Theme::Cyberpunk => paint(self.rgb, true),
            Theme::Terminal => match self.kind {
                Kind::Fg(c) if c != Color::Reset => c,
                _ => Color::Reset,
            },
        }
    }

    /// As a foreground.
    pub fn fg(self) -> Style {
        match theme() {
            Theme::Cyberpunk => Style::new().fg(paint(self.rgb, false)),
            Theme::Terminal => {
                let st = match self.kind {
                    Kind::Fg(c) => Style::new().fg(c),
                    _ => Style::new(),
                };
                if self.dim {
                    st.add_modifier(Modifier::DIM)
                } else {
                    st
                }
            }
        }
    }

    /// As a surface: a background colour; the terminal has its own, only the cursor row is
    /// the colours swapped.
    pub fn bg_style(self) -> Style {
        match theme() {
            Theme::Cyberpunk => Style::new().bg(paint(self.rgb, true)),
            Theme::Terminal => match self.kind {
                Kind::Hilite => Style::new().add_modifier(Modifier::REVERSED),
                Kind::Fg(c) if c != Color::Reset => Style::new().bg(c),
                _ => Style::new(),
            },
        }
    }

    /// Foreground `self` on background `bg`. The terminal draws the surfaces `BG` and `BAND` as
    /// its own ground, the cursor row swapped, and `BG` on a colour as that colour swapped (a
    /// button).
    pub fn on(self, bg: Role) -> Style {
        match theme() {
            Theme::Cyberpunk => Style::new()
                .fg(paint(self.rgb, false))
                .bg(paint(bg.rgb, true)),
            Theme::Terminal => match (self.kind, bg.kind) {
                (Kind::Ground, Kind::Fg(_)) => bg.fg().add_modifier(Modifier::REVERSED),
                (_, Kind::Hilite) => self.fg().add_modifier(Modifier::REVERSED),
                _ => self.fg(),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    True,
    Palette256,
    Ansi16,
}

/// 0 true colour, 1 256 colours, 2 16 colours, 255 not decided yet.
static MODE: AtomicU8 = AtomicU8::new(255);

fn detect() -> Mode {
    if std::env::var("COLORTERM").is_ok_and(|v| v.contains("truecolor") || v.contains("24bit")) {
        Mode::True
    } else {
        Mode::Palette256
    }
}

pub fn mode() -> Mode {
    match MODE.load(Ordering::Relaxed) {
        0 => Mode::True,
        1 => Mode::Palette256,
        2 => Mode::Ansi16,
        _ => detect(),
    }
}

/// The setting `color` (of the theme `cyberpunk` and of Home): `auto`, `truecolor`, `256` or `16`.
pub fn set_mode(setting: &str) {
    let v = match setting {
        "truecolor" => 0,
        "256" => 1,
        "16" => 2,
        _ => 255,
    };
    MODE.store(v, Ordering::Relaxed);
}

/// The 16 ANSI colours as a terminal usually draws them.
const ANSI: [(Color, Rgb); 16] = [
    (Color::Black, Rgb(0, 0, 0)),
    (Color::Red, Rgb(205, 49, 49)),
    (Color::Green, Rgb(13, 188, 121)),
    (Color::Yellow, Rgb(229, 229, 16)),
    (Color::Blue, Rgb(36, 114, 200)),
    (Color::Magenta, Rgb(188, 63, 188)),
    (Color::Cyan, Rgb(17, 168, 205)),
    (Color::Gray, Rgb(229, 229, 229)),
    (Color::DarkGray, Rgb(102, 102, 102)),
    (Color::LightRed, Rgb(241, 76, 76)),
    (Color::LightGreen, Rgb(35, 209, 139)),
    (Color::LightYellow, Rgb(245, 245, 67)),
    (Color::LightBlue, Rgb(59, 142, 234)),
    (Color::LightMagenta, Rgb(214, 112, 214)),
    (Color::LightCyan, Rgb(41, 184, 219)),
    (Color::White, Rgb(255, 255, 255)),
];

fn dist(a: Rgb, b: Rgb) -> i32 {
    let d = |x: u8, y: u8| (i32::from(x) - i32::from(y)).pow(2);
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// The nearest cell of the 6x6x6 cube or of the grey ramp of the 256 palette.
fn indexed(c: Rgb) -> Color {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let q = |v: u8| {
        (0..6)
            .min_by_key(|i| (i32::from(STEPS[*i]) - i32::from(v)).abs())
            .unwrap_or(0)
    };
    let (r, g, b) = (q(c.0), q(c.1), q(c.2));
    let cube = Rgb(STEPS[r], STEPS[g], STEPS[b]);
    let avg = (u16::from(c.0) + u16::from(c.1) + u16::from(c.2)) / 3;
    let step = ((avg.saturating_sub(8) + 5) / 10).min(23) as u8;
    let level = 8 + 10 * step;
    let grey = Rgb(level, level, level);
    if dist(grey, c) < dist(cube, c) {
        Color::Indexed(232 + step)
    } else {
        Color::Indexed((16 + 36 * r + 6 * g + b) as u8)
    }
}

fn paint(c: Rgb, bg: bool) -> Color {
    match mode() {
        Mode::True => Color::Rgb(c.0, c.1, c.2),
        Mode::Palette256 => indexed(c),
        Mode::Ansi16 => {
            // The ground is the terminal's own; a band is the one grey that shows on it.
            if bg && c == BG.rgb {
                Color::Reset
            } else if bg && dist(c, BG.rgb) < 2 * dist(BORDER.rgb, BG.rgb) {
                Color::DarkGray
            } else {
                ANSI.iter()
                    .min_by_key(|(_, a)| dist(*a, c))
                    .map_or(Color::Reset, |(k, _)| *k)
            }
        }
    }
}

/// The style the whole screen starts from: the ground, and text colour for what has none (the
/// terminal's own in its theme).
pub fn ground() -> Style {
    match theme() {
        Theme::Cyberpunk => Style::new().fg(TEXT.color()).bg(BG.bg_color()),
        Theme::Terminal => Style::new(),
    }
}

/// Paints `area` with the ground (after a `Clear`, which would leave the terminal's own).
pub fn wash(buf: &mut Buffer, area: Rect) {
    buf.set_style(area, ground());
}

/// `line` as the row under the cursor, whatever colours it has: in the terminal theme the colours
/// swapped, and every span plain (a row of several colours swapped is a patchwork).
pub fn lift(mut line: ratatui::text::Line<'static>) -> ratatui::text::Line<'static> {
    if theme() == Theme::Terminal {
        for s in &mut line.spans {
            s.style.fg = None;
            s.style.bg = None;
            s.style.add_modifier.remove(Modifier::DIM);
        }
    }
    line.style(HILITE.bg_style())
}

/// What is behind a layer: faded toward the ground (true colour), else just dimmed.
pub fn fade(buf: &mut Buffer, area: Rect, t: f32) {
    if theme() == Theme::Terminal || mode() != Mode::True {
        buf.set_style(area, Style::new().add_modifier(Modifier::DIM));
        return;
    }
    let mix = |c: Color| match c {
        Color::Rgb(r, g, b) => {
            let m = Rgb(r, g, b).blend(BG.rgb, t);
            Color::Rgb(m.0, m.1, m.2)
        }
        c => c,
    };
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_fg(mix(cell.fg));
                cell.set_bg(mix(cell.bg));
            }
        }
    }
}

/// The colour of the context meter for `pct` percent used: plain text up to half, then the accent,
/// the warning from three quarters, the error from 95% (the terminal theme steps, the other blends).
pub fn context(pct: f32) -> Role {
    let stops = [
        (0.0, TEXT),
        (50.0, ACCENT),
        (65.0, ACCENT),
        (75.0, WARNING),
        (85.0, WARNING),
        (95.0, ERROR),
    ];
    for w in stops.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if pct < b {
            let mut r = ca.blend(cb, (pct - a) / (b - a));
            r.kind = ca.kind;
            r.dim = ca.dim;
            return r;
        }
    }
    ERROR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_goes_from_one_colour_to_the_other() {
        assert_eq!(TEXT.rgb.blend(BG.rgb, 0.0), TEXT.rgb);
        assert_eq!(TEXT.rgb.blend(BG.rgb, 1.0), BG.rgb);
        assert_eq!(
            Rgb(0, 100, 200).blend(Rgb(100, 200, 0), 0.5),
            Rgb(50, 150, 100)
        );
        assert_eq!(TEXT.rgb.blend(BG.rgb, 7.0), BG.rgb, "t is clamped");
    }

    #[test]
    fn colours_fall_back_to_the_palette_and_the_ansi_colours() {
        assert_eq!(indexed(Rgb(255, 255, 255)), Color::Indexed(231));
        assert_eq!(indexed(Rgb(255, 0, 0)), Color::Indexed(196));
        // Near grey takes the grey ramp, where the cube is coarse.
        assert!(matches!(indexed(BG.rgb), Color::Indexed(232..=255)));
        assert!(matches!(indexed(BAND.rgb), Color::Indexed(232..=255)));
        assert!(matches!(indexed(ACCENT.rgb), Color::Indexed(16..=231)));
    }

    #[test]
    fn the_context_colour_walks_from_text_to_error() {
        assert_eq!(context(0.0), TEXT);
        assert_eq!(context(55.0), ACCENT);
        assert_eq!(context(80.0), WARNING);
        assert_eq!(context(100.0), ERROR);
        assert_ne!(context(20.0), context(40.0));
    }

    #[test]
    fn the_terminal_theme_uses_ansi_colours_and_modifiers_only() {
        scoped(Theme::Terminal, || {
            for r in [
                BG,
                BAND,
                HILITE,
                BORDER,
                BORDER_FOCUS,
                TEXT,
                SECONDARY,
                MUTED,
                DIM,
                FAINT,
                ACCENT,
                BRAND,
                ERROR,
                OK,
                WARNING,
                PATH,
            ] {
                for st in [
                    r.fg(),
                    r.on(BAND),
                    r.on(HILITE),
                    r.on(ACCENT),
                    r.recede(0.4).fg(),
                    r.bg_style(),
                ] {
                    for c in [st.fg, st.bg].into_iter().flatten() {
                        assert!(
                            !matches!(c, Color::Rgb(..) | Color::Indexed(_)),
                            "{r:?} {st:?}"
                        );
                    }
                }
            }
            assert_eq!(ACCENT.fg().fg, Some(Color::Cyan));
            assert!(MUTED.fg().add_modifier.contains(Modifier::DIM));
            assert!(HILITE.on(HILITE).add_modifier.contains(Modifier::REVERSED));
            assert_eq!(TEXT.on(BAND), TEXT.fg(), "no band in the terminal");
            assert_eq!(context(60.0).fg().fg, Some(Color::Cyan));
            assert_eq!(context(90.0).fg().fg, Some(Color::Yellow));
        });
        scoped(Theme::Cyberpunk, || {
            assert!(matches!(
                ACCENT.fg().fg,
                Some(Color::Rgb(..) | Color::Indexed(_))
            ));
        });
    }
}
