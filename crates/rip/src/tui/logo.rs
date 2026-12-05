//! The RIPPERDOC logo of the home screen: the italic `#`-grid wordmark in the brand yellow, in
//! three sizes (block 7 rows, half-block 4 rows, plain text) and a glitch that every 6 seconds
//! shifts two rows and shows a cyan and a magenta ghost for a fifth of a second, twice. Colours and
//! glitch are pure functions of time, so tests can pin them down.
//!
//! `neon_rgb`, `paint` and `truecolor` are the gradient of the rx-home panel, which keeps it.

use super::theme::{self as th, Rgb};
use ratatui::{
    style::Color,
    text::{Line, Span},
};

/// The block wordmark, 7 rows.
const BLOCK: [&str; 7] = [
    "    ████  █████ ████  ████  █████ ████  ████   ███   ████",
    "   ██ ██   █   ██ ██ ██ ██ ██    ██ ██ ██ ██ ██ ██ ██    ",
    "   ██ ██   █   ██ ██ ██ ██ ██    ██ ██ ██ ██ ██ ██ ██    ",
    "  ████    █   ████  ████  ████  ████  ██ ██ ██ ██ ██     ",
    "  ███     █   ██    ██    ██    ███   ██ ██ ██ ██ ██     ",
    " ██ █    █   ██    ██    ██    ██ █  ██ ██ ██ ██ ██      ",
    " ██  █ █████ ██    ██    █████ ██  █ ████   ███   ████   ",
];
/// The same in half blocks, 4 rows.
const HALF: [&str; 4] = [
    "  ▄█▀██  ▀█▀▀▀▄█▀██ ▄█▀██ ▄█▀▀▀▀▄█▀██ ▄█▀██ ▄▄▀██ ▄▄▀▀▀▀",
    " ▄██▄▀▀  ▄▀  ▄██▄▀▀▄██▄▀▀▄██▄  ▄██▄▀▀▄█▀▄█▀▄█▀▄█▀▄█▀    ",
    "▄█▀█    ▄▀  ▄█▀   ▄█▀   ▄█▀   ▄█▀█  ▄█▀▄█▀▄█▀▄█▀▄█▀     ",
    "▀▀  ▀ ▀▀▀▀▀ ▀▀    ▀▀    ▀▀▀▀▀ ▀▀  ▀ ▀▀▀▀   ▀▀▀   ▀▀▀▀   ",
];
/// Columns of the art (57) plus one of margin.
pub const ART_W: u16 = 58;
/// The heights (of the screen) from which the block and the half-block variants are used.
const BLOCK_H: u16 = 28;
const HALF_H: u16 = 22;

/// The largest variant that fits `w` columns and `h` rows: block, half blocks, plain text. Every
/// row of a variant has the same width.
pub fn rows(w: u16, h: u16) -> Vec<String> {
    let art: &[&str] = if w >= ART_W && h >= BLOCK_H {
        &BLOCK
    } else if w >= ART_W && h >= HALF_H {
        &HALF
    } else {
        return vec!["RIPPERDOC".into()];
    };
    let width = art.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    art.iter().map(|r| format!("{r:<width$}")).collect()
}

/// Seconds in a glitch cycle, and the two bursts in it: `(start, length)`.
const CYCLE: f32 = 6.0;
const BURSTS: [(f32, f32); 2] = [(1.80, 0.23), (4.70, 0.13)];
/// A burst is 4 frames: the logo only moves, at 17 to 30 frames per second, while it glitches.
const FRAMES: usize = 4;
/// How far the two shifted rows move, per burst and frame.
const SHIFT_A: [[i32; FRAMES]; 2] = [[2, -1, 1, 0], [-2, 1, 0, 0]];
const SHIFT_B: [[i32; FRAMES]; 2] = [[-1, 2, 0, 0], [1, 0, 0, 0]];
/// How far the ghosts are from the letters, per frame (0: none).
const GHOST: [i32; FRAMES] = [1, 2, 1, 0];

/// `(burst, frame)` while a burst is on at second `t`.
fn burst(t: f32) -> Option<(usize, usize)> {
    let c = t.rem_euclid(CYCLE);
    BURSTS.iter().enumerate().find_map(|(i, (s, d))| {
        (c >= *s && c < s + d).then(|| (i, (((c - s) / d) * FRAMES as f32) as usize % FRAMES))
    })
}

/// What the logo looks like at second `t`, as a number: 0 at rest, else one per burst frame. The
/// screen only needs a new frame when it changes.
pub fn frame(t: f32) -> u32 {
    burst(t).map_or(0, |(b, f)| (b * FRAMES + f + 1) as u32)
}

/// Magenta -> cyan, moving diagonally with time like a shader.
pub fn neon_rgb(x: usize, y: usize, t: f32) -> (u8, u8, u8) {
    let u = 0.5 + 0.5 * (x as f32 * 0.13 + y as f32 * 0.35 - t * 1.8).sin();
    let mix = |a: f32, b: f32| (a + (b - a) * u) as u8;
    (mix(255.0, 0.0), mix(30.0, 235.0), mix(200.0, 255.0))
}

/// True colour, or the nearest cell of the 6x6x6 cube of the 256-colour palette.
pub fn paint((r, g, b): (u8, u8, u8), truecolor: bool) -> Color {
    if truecolor {
        Color::Rgb(r, g, b)
    } else {
        let q = |v: u8| (u16::from(v) * 5 + 127) / 255;
        Color::Indexed((16 + 36 * q(r) + 6 * q(g) + q(b)) as u8)
    }
}

pub fn truecolor() -> bool {
    std::env::var("COLORTERM").is_ok_and(|v| v.contains("truecolor") || v.contains("24bit"))
}

/// The logo centred in `width` columns, painted for second `t`. `anim` off gives the static logo.
pub fn lines(rows: &[String], width: u16, t: f32, anim: bool) -> Vec<Line<'static>> {
    let logo_w = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    let base = (width as usize).saturating_sub(logo_w) / 2;
    let g = burst(t).filter(|_| anim);
    let n = rows.len();
    let main = if n == 1 {
        th::BRAND.fg().bold()
    } else {
        th::BRAND.fg()
    };
    rows.iter()
        .enumerate()
        .map(|(y, row)| {
            let Some((b, f)) = g else {
                return Line::from(vec![
                    Span::raw(" ".repeat(base)),
                    Span::styled(row.clone(), main),
                ]);
            };
            let shift = if y == (2 * n + 3) / 7 {
                SHIFT_A[b][f]
            } else if y == (4 * n + 3) / 7 {
                SHIFT_B[b][f]
            } else {
                0
            };
            // The first burst throws cyan to the left and magenta to the right, the second the
            // other way round.
            let d = if b == 0 { GHOST[f] } else { -GHOST[f] };
            let chars: Vec<char> = row.chars().collect();
            let at = |x: i32| {
                usize::try_from(x)
                    .ok()
                    .and_then(|i| chars.get(i))
                    .copied()
                    .filter(|c| *c != ' ')
            };
            let lead = base.min(4);
            let mut spans = vec![Span::raw(" ".repeat(base - lead))];
            for x in -(lead as i32)..(logo_w as i32 + 4) {
                if base as i32 + x >= i32::from(width) {
                    break;
                }
                let c = x - shift;
                let (ch, color): (char, Rgb) = if let Some(ch) = at(c) {
                    (ch, th::BRAND)
                } else if let (true, Some(ch)) = (d != 0, at(c + d)) {
                    (ch, th::ACCENT)
                } else if let (true, Some(ch)) = (d != 0, at(c - d)) {
                    (ch, th::ERROR)
                } else {
                    (' ', th::BRAND)
                };
                spans.push(Span::styled(ch.to_string(), color.fg()));
            }
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_have_one_width_and_pick_by_size() {
        for (w, h, n) in [(120, 40, 7), (80, 24, 4), (45, 30, 1), (30, 12, 1)] {
            let r = rows(w, h);
            assert_eq!(r.len(), n, "{w}x{h}");
            let width = r[0].chars().count();
            assert!(r.iter().all(|x| x.chars().count() == width), "{w}x{h}");
            assert!(width <= w as usize, "{w}x{h}: {width} columns");
        }
        assert_eq!(BLOCK.iter().map(|r| r.chars().count()).max(), Some(57));
        assert_eq!(HALF.iter().map(|r| r.chars().count()).max(), Some(56));
    }

    #[test]
    fn the_glitch_bursts_twice_per_cycle_and_is_quiet_between() {
        assert_eq!(frame(0.0), 0);
        assert_eq!(frame(1.0), 0);
        assert!(frame(1.85) > 0 && frame(4.75) > 0);
        assert_eq!(frame(3.0), 0);
        assert_eq!(frame(6.0 + 1.85), frame(1.85), "the cycle repeats");
        let busy = (0..600).filter(|i| frame(*i as f32 * 0.01) > 0).count();
        assert!((30..40).contains(&busy), "{busy} of 600 hundredths");
    }

    #[test]
    fn at_rest_the_logo_is_plain_brand_yellow_and_a_burst_shows_the_ghosts() {
        let r = rows(120, 40);
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        let rest = lines(&r, 120, 0.5, true);
        assert!(rest.iter().all(|l| l.spans.len() == 2));
        let burst = lines(&r, 120, 1.85, true);
        // Yellow letters, a cyan ghost and a magenta one: three colours (whatever the terminal's
        // palette, so the global mode of the settings tests cannot matter).
        let mut colours: Vec<_> = burst
            .iter()
            .flat_map(|l| l.spans.iter().filter_map(|s| s.style.fg))
            .collect();
        colours.sort_by_key(|c| format!("{c:?}"));
        colours.dedup();
        assert!(colours.len() >= 3, "{colours:?}");
        assert_ne!(text(&burst[2]), text(&rest[2]));
        // Animations off: the same logo whatever the time.
        assert_eq!(
            format!("{:?}", lines(&r, 120, 1.85, false)),
            format!("{:?}", lines(&r, 120, 0.5, false))
        );
    }
}
