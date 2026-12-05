//! Colour roles of the TUI. Every colour on screen is one of these (RGB), turned into what the
//! terminal can show only at the last moment: true colour as it is, else the nearest of the 256
//! palette, else of the 16 ANSI colours. The palette is the one of the design (dark `#111113`
//! ground, cyan accent, yellow brand, magenta for glitches and errors).

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

const fn hex(v: u32) -> Rgb {
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// The ground of the whole screen.
pub const BG: Rgb = hex(0x111113);
/// A band lifted off the ground: the user's message, a card.
pub const BAND: Rgb = hex(0x232327);
/// The row under the pointer or the cursor.
pub const HILITE: Rgb = hex(0x2c2c31);
/// Frames of what has no focus.
pub const BORDER: Rgb = hex(0x38383f);
/// The frame of what has the keyboard.
pub const BORDER_FOCUS: Rgb = hex(0x457b8d);
pub const TEXT: Rgb = hex(0xe2e2e7);
pub const SECONDARY: Rgb = hex(0xc3c3cb);
/// Hints, metadata, placeholders.
pub const MUTED: Rgb = hex(0x94949f);
/// Separators and what should hardly be seen.
pub const DIM: Rgb = hex(0x5f5f6a);
pub const ACCENT: Rgb = hex(0x52bedc);
pub const BRAND: Rgb = hex(0xfcee0a);
/// Errors and glitches.
pub const ERROR: Rgb = hex(0xff3f86);
pub const OK: Rgb = hex(0x6fd9a0);
/// Attention: approvals, queues, warnings.
pub const WARNING: Rgb = BRAND;
pub const PATH: Rgb = hex(0xe8a96b);
pub const MODEL: Rgb = hex(0x8fd6ea);

impl Rgb {
    /// `t` of the way from `self` to `to` (0 = self, 1 = to).
    pub fn blend(self, to: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * t.clamp(0.0, 1.0)).round() as u8
        };
        Rgb(m(self.0, to.0), m(self.1, to.1), m(self.2, to.2))
    }

    /// Faded into the ground by `t`: what has no focus.
    pub fn recede(self, t: f32) -> Rgb {
        self.blend(BG, t)
    }

    /// As a foreground.
    pub fn color(self) -> Color {
        paint(self, false)
    }

    /// As a background.
    pub fn bg_color(self) -> Color {
        paint(self, true)
    }

    pub fn fg(self) -> Style {
        Style::new().fg(self.color())
    }

    /// Foreground `self` on background `bg`.
    pub fn on(self, bg: Rgb) -> Style {
        Style::new().fg(self.color()).bg(bg.bg_color())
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

/// The setting `color`: `auto`, `truecolor`, `256` or `16`.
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
            if bg && c == BG {
                Color::Reset
            } else if bg && dist(c, BG) < 2 * dist(BORDER, BG) {
                Color::DarkGray
            } else {
                ANSI.iter()
                    .min_by_key(|(_, a)| dist(*a, c))
                    .map_or(Color::Reset, |(k, _)| *k)
            }
        }
    }
}

/// The style the whole screen starts from: the ground, and text colour for what has none.
pub fn ground() -> Style {
    Style::new().fg(TEXT.color()).bg(BG.bg_color())
}

/// Paints `area` with the ground (after a `Clear`, which would leave the terminal's own).
pub fn wash(buf: &mut Buffer, area: Rect) {
    buf.set_style(area, ground());
}

/// What is behind a layer: faded toward the ground (true colour), else just dimmed.
pub fn fade(buf: &mut Buffer, area: Rect, t: f32) {
    if mode() != Mode::True {
        buf.set_style(area, Style::new().add_modifier(Modifier::DIM));
        return;
    }
    let mix = |c: Color| match c {
        Color::Rgb(r, g, b) => Rgb(r, g, b).recede(t).bg_color(),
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
/// the warning from three quarters, the error from 95%.
pub fn context(pct: f32) -> Rgb {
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
            return ca.blend(cb, (pct - a) / (b - a));
        }
    }
    ERROR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_goes_from_one_colour_to_the_other() {
        assert_eq!(TEXT.blend(BG, 0.0), TEXT);
        assert_eq!(TEXT.blend(BG, 1.0), BG);
        assert_eq!(
            Rgb(0, 100, 200).blend(Rgb(100, 200, 0), 0.5),
            Rgb(50, 150, 100)
        );
        assert_eq!(TEXT.blend(BG, 7.0), BG, "t is clamped");
    }

    #[test]
    fn colours_fall_back_to_the_palette_and_the_ansi_colours() {
        assert_eq!(indexed(Rgb(255, 255, 255)), Color::Indexed(231));
        assert_eq!(indexed(Rgb(255, 0, 0)), Color::Indexed(196));
        // Near grey takes the grey ramp, where the cube is coarse.
        assert!(matches!(indexed(BG), Color::Indexed(232..=255)));
        assert!(matches!(indexed(BAND), Color::Indexed(232..=255)));
        assert!(matches!(indexed(ACCENT), Color::Indexed(16..=231)));
    }

    #[test]
    fn the_context_colour_walks_from_text_to_error() {
        assert_eq!(context(0.0), TEXT);
        assert_eq!(context(55.0), ACCENT);
        assert_eq!(context(80.0), WARNING);
        assert_eq!(context(100.0), ERROR);
        assert_ne!(context(20.0), context(40.0));
    }
}
