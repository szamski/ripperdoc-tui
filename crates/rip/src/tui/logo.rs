//! The RIPPERDOC logo of the home screen: a neon gradient that drifts with time plus a periodic
//! glitch. Colour and glitch are pure functions of (position, time), so tests can pin them down.
//!
//! The face is the 10-row `ART` (RIPPER and DOC side by side). Smaller variants cut it at fixed
//! columns: RIPPER over DOC, or RIP / PER / DOC on a phone using only the solid top rows. To
//! swap the art, replace `ART` and the split columns.

use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

/// The face, verbatim (row 0 starts with a space on purpose).
const ART: [&str; 10] = [
    " ██▀███   ██▓ ██▓███   ██▓███  ▓█████  ██▀███  ▓█████▄  ▒█████   ▄████▄",
    "▓██ ▒ ██▒▓██▒▓██░  ██▒▓██░  ██▒▓█   ▀ ▓██ ▒ ██▒▒██▀ ██▌▒██▒  ██▒▒██▀ ▀█",
    "▓██ ░▄█ ▒▒██▒▓██░ ██▓▒▓██░ ██▓▒▒███   ▓██ ░▄█ ▒░██   █▌▒██░  ██▒▒▓█    ▄",
    "▒██▀▀█▄  ░██░▒██▄█▓▒ ▒▒██▄█▓▒ ▒▒▓█  ▄ ▒██▀▀█▄  ░▓█▄   ▌▒██   ██░▒▓▓▄ ▄██▒",
    "░██▓ ▒██▒░██░▒██▒ ░  ░▒██▒ ░  ░░▒████▒░██▓ ▒██▒░▒████▓ ░ ████▓▒░▒ ▓███▀ ░",
    "░ ▒▓ ░▒▓░░▓  ▒▓▒░ ░  ░▒▓▒░ ░  ░░░ ▒░ ░░ ▒▓ ░▒▓░ ▒▒▓  ▒ ░ ▒░▒░▒░ ░ ░▒ ▒  ░",
    "  ░▒ ░ ▒░ ▒ ░░▒ ░     ░▒ ░      ░ ░  ░  ░▒ ░ ▒░ ░ ▒  ▒   ░ ▒ ▒░   ░  ▒",
    "  ░░   ░  ▒ ░░░       ░░          ░     ░░   ░  ░ ░  ░ ░ ░ ░ ▒  ░",
    "   ░      ░                       ░  ░   ░        ░        ░ ░  ░ ░",
    "                                                ░               ░",
];
/// Column where DOC starts (its D). Everything before it is RIPPER.
const SPLIT_DOC: usize = 47;
/// Column where PER starts (RIP is before it). Used by the phone variant only.
const SPLIT_PER: usize = 21;
/// Solid rows of each word on the phone; the drip below them is dropped.
const PHONE_ROWS: usize = 5;

/// Columns each variant needs: the art width (or its widest part) plus one margin column.
pub const WIDE_W: u16 = 74;
pub const STACK_W: u16 = 48;
pub const PHONE_W: u16 = 27;
pub const MINI_W: u16 = 23;
const NOISE: [char; 4] = ['█', '▓', '▒', '░'];

fn width(s: &str) -> usize {
    s.chars().count()
}

/// A circuit trace of exactly `w` columns (at least 10).
fn circuit(w: usize) -> String {
    format!("╶─┤·├{}┤·├─╴", "─".repeat(w - 10))
}

/// Columns `from..to` of each row, right-trimmed, all padded to the widest of them.
fn cut(rows: &[Vec<char>], from: usize, to: usize) -> Vec<String> {
    let parts: Vec<String> = rows
        .iter()
        .map(|r| {
            let n = r.len();
            r[from.min(n)..to.min(n)]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect();
    let w = parts.iter().map(|p| width(p)).max().unwrap_or(0);
    parts.iter().map(|p| format!("{p:<w$}")).collect()
}

/// A block of equal-width rows centred in `w` columns.
fn centre(block: Vec<String>, w: usize) -> Vec<String> {
    let bw = block.first().map_or(0, |r| width(r));
    let pad = w.saturating_sub(bw) / 2;
    block
        .iter()
        .map(|r| format!("{:pad$}{r:<rest$}", "", rest = w - pad))
        .collect()
}

/// The largest variant that fits, in order: the whole art, RIPPER over DOC, RIP / PER / DOC,
/// a spaced one-line title, or plain text. Every row of a variant has the same width.
pub fn rows(w: u16, h: u16) -> Vec<String> {
    let art: Vec<Vec<char>> = ART.iter().map(|r| r.chars().collect()).collect();
    if w >= WIDE_W && h >= 23 {
        let mut r = cut(&art, 0, usize::MAX);
        r.push(circuit(width(&r[0])));
        r
    } else if w >= STACK_W && h >= 26 {
        let top = cut(&art, 0, SPLIT_DOC);
        let tw = width(&top[0]);
        let mut r = top;
        r.extend(centre(cut(&art, SPLIT_DOC, usize::MAX), tw));
        r.push(circuit(tw));
        r
    } else if w >= PHONE_W && h >= 25 {
        let solid = &art[..PHONE_ROWS];
        let words = [
            cut(solid, 0, SPLIT_PER),
            cut(solid, SPLIT_PER, SPLIT_DOC),
            cut(solid, SPLIT_DOC, usize::MAX),
        ];
        let pw = words.iter().map(|b| width(&b[0])).max().unwrap_or(0);
        words.into_iter().flat_map(|b| centre(b, pw)).collect()
    } else if w >= MINI_W && h >= 12 {
        vec!["╶┤ R I P P E R D O C ├╴".into()]
    } else {
        vec!["RIPPERDOC".into()]
    }
}

/// xorshift64*: deterministic, no dependency.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        // Odd, spread over all bits: nearby seeds must not give nearby streams, and 0 is a fixed point.
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 32) % n
    }
}

/// What the glitch does at one animation tick (20 per second). Quiet most of the time; every
/// 3.5 s a burst of 3 to 6 ticks shifts some lines sideways, swaps some cells for `█▓▒░` and
/// flickers the colours.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Glitch {
    shifts: Vec<i32>,
    noise: u64,
    pub dim: bool,
}

impl Glitch {
    pub fn at(tick: u64, rows: usize) -> Self {
        const PERIOD: u64 = 70;
        // Offset so that the first burst comes a moment after start, not on the first frame.
        let (burst, off) = ((tick + 30) / PERIOD, (tick + 30) % PERIOD);
        let len = 3 + Rng::new(burst).below(4);
        if off >= len {
            return Self::default();
        }
        let mut r = Rng::new(burst * PERIOD + off + 1);
        let shifts = (0..rows)
            .map(|_| {
                if r.below(3) == 0 {
                    r.below(7) as i32 - 3
                } else {
                    0
                }
            })
            .collect();
        Self {
            shifts,
            noise: r.next() | 1,
            dim: off == len - 1 || r.below(6) == 0,
        }
    }

    pub fn active(&self) -> bool {
        self.noise != 0
    }

    fn shift(&self, y: usize) -> i32 {
        self.shifts.get(y).copied().unwrap_or(0)
    }

    fn noisy(&self, x: usize, y: usize) -> Option<char> {
        if !self.active() {
            return None;
        }
        let mut r = Rng::new(self.noise ^ ((y as u64) << 32 | x as u64));
        (r.below(100) < 7).then(|| NOISE[r.below(4) as usize])
    }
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

/// The logo centred in `width` columns, painted for time `t` (seconds). `anim` off gives the
/// static gradient without glitch.
pub fn lines(
    rows: &[String],
    width: u16,
    t: f32,
    anim: bool,
    truecolor: bool,
) -> Vec<Line<'static>> {
    let logo_w = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    let g = if anim {
        Glitch::at((t * 20.0) as u64, rows.len())
    } else {
        Glitch::default()
    };
    let base = (width as usize).saturating_sub(logo_w) / 2;
    rows.iter()
        .enumerate()
        .map(|(y, row)| {
            let pad = (base as i32 + g.shift(y)).max(0) as usize;
            let mut spans = vec![Span::raw(" ".repeat(pad))];
            for (x, c) in row.chars().enumerate() {
                if c == ' ' {
                    spans.push(Span::raw(" "));
                    continue;
                }
                let (r, gr, b) = neon_rgb(x, y, t);
                let rgb = if g.dim {
                    (r / 3, gr / 3, b / 3)
                } else {
                    (r, gr, b)
                };
                let c = g.noisy(x, y).unwrap_or(c);
                spans.push(Span::styled(
                    c.to_string(),
                    Style::new().fg(paint(rgb, truecolor)),
                ));
            }
            Line::from(spans)
        })
        .collect()
}
