//! The RIPPERDOC logo of the home screen and its glitch.
//!
//! The art is rasterised at first use from `logo-source.txt` (the 267x33 ASCII original; the
//! luminance of a character decides CORE, the face, and every other non-`#` character is SHADE, the
//! extrusion): crop to the bounding box (251 x 42 units, one source column is 1 unit wide and a
//! source row 2 units tall), box-filter onto N cols x 2R half-block sub-pixels, CORE when its mean
//! coverage is at least 0.50, else SHADE when the body's is at least 0.45. The ladder is 116x10 from
//! 120 columns, the same algorithm at width-4 from 46, the hand-hinted 44x4 up to 45, then one row.
//! Every cell is a sub-grid of the sampled mask: 2x3 sextants (U+1FB00..) in the terminals that draw
//! them themselves (Rex, Ghostty), 2x2 quadrants elsewhere (they are in every font): the same
//! footprint as half blocks with twice the columns of detail.
//! `logo-golden*.txt` are the designer's reference rasters; a test compares them cell by cell.
//!
//! The animation is a pure function of the clock: a boot once (a scan bar, a decode, the RGB split
//! settling) and, every 6-9 seconds, a burst of 9 frames at 30 fps (row slices, ghosts, a split
//! with noise, a scanline). At rest nothing changes, so nothing is redrawn.

use super::theme as th;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

/// The line under the logo. The final wording is the owner's: change it here only.
pub const TAGLINE: &str = "Many agents. One nervous system.";

const SOURCE: &str = include_str!("logo-source.txt");
const RAMP: &str = " .'`^\",:;Il!i><~+_-?][}{1)(|\\/tfjrxnuvczXYUJCLQ0OZmwqpdbkhao*#MW&8%B@$";
const SRC_W: usize = 267;
const SRC_H: usize = 26;

/// The inks of the logo: CORE the face, SHADE the extrusion, the glitch's accent, a bright scanline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ink {
    Core,
    Shade,
    Cyan,
    White,
    Dim,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub ch: char,
    pub fg: Option<Ink>,
    pub bg: Option<Ink>,
    pub bold: bool,
}

const BLANK: Cell = Cell {
    ch: ' ',
    fg: None,
    bg: None,
    bold: false,
};

fn cell(ch: char, fg: Ink) -> Cell {
    Cell {
        ch,
        fg: Some(fg),
        ..BLANK
    }
}

/// A rendition of the logo: `w` x `h` cells, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct Art {
    pub w: usize,
    pub h: usize,
    pub cells: Vec<Cell>,
}

impl Art {
    /// The glyphs only, one string per row.
    #[cfg(test)]
    pub fn text(&self) -> Vec<String> {
        self.cells
            .chunks(self.w)
            .map(|r| r.iter().map(|c| c.ch).collect())
            .collect()
    }
}

// ---- rasterisation ------------------------------------------------------------------------------

struct Source {
    core: Vec<[bool; SRC_W]>,
    body: Vec<[bool; SRC_W]>,
    x0: usize,
    y0: usize,
    /// Units: 1 per source column, 2 per source row.
    wu: usize,
    hu: usize,
}

fn lum(c: char) -> f64 {
    let i = RAMP.find(c).unwrap_or(RAMP.len() - 1);
    1.0 - i as f64 / (RAMP.len() - 1) as f64
}

fn source() -> &'static Source {
    static S: OnceLock<Source> = OnceLock::new();
    S.get_or_init(|| {
        let mut rows: Vec<Vec<char>> = SOURCE
            .lines()
            .filter(|l| !l.is_empty())
            .take(SRC_H)
            .map(|l| {
                let mut r: Vec<char> = l.chars().take(SRC_W).collect();
                r.resize(SRC_W, '#');
                r
            })
            .collect();
        rows.resize(SRC_H, vec!['#'; SRC_W]);
        let mask = |f: &dyn Fn(char) -> bool| -> Vec<[bool; SRC_W]> {
            rows.iter()
                .map(|r| std::array::from_fn(|x| f(r[x])))
                .collect()
        };
        let body = mask(&|c| c != '#');
        let core = mask(&|c| c != '#' && lum(c) >= 0.5);
        let ys: Vec<usize> = (0..SRC_H).filter(|y| body[*y].iter().any(|b| *b)).collect();
        let xs: Vec<usize> = (0..SRC_W).filter(|x| body.iter().any(|r| r[*x])).collect();
        let (x0, x1) = (xs[0], xs[xs.len() - 1] + 1);
        let (y0, y1) = (ys[0], ys[ys.len() - 1] + 1);
        Source {
            core,
            body,
            x0,
            y0,
            wu: x1 - x0,
            hu: (y1 - y0) * 2,
        }
    })
}

/// Mean coverage of the box `ux0..ux1` x `uy0..uy1` (units) by `m`.
fn coverage(s: &Source, m: &[[bool; SRC_W]], ux: (f64, f64), uy: (f64, f64)) -> f64 {
    let mut sum = 0.0;
    for cy in (uy.0 / 2.0).floor() as i64..(uy.1 / 2.0).ceil() as i64 {
        let oy = (uy.1.min((cy * 2 + 2) as f64) - uy.0.max((cy * 2) as f64)).max(0.0);
        if oy <= 0.0 {
            continue;
        }
        for cx in ux.0.floor() as i64..ux.1.ceil() as i64 {
            let ox = (ux.1.min((cx + 1) as f64) - ux.0.max(cx as f64)).max(0.0);
            if ox <= 0.0 {
                continue;
            }
            let (yy, xx) = (cy + s.y0 as i64, cx + s.x0 as i64);
            if (0..SRC_H as i64).contains(&yy)
                && (0..SRC_W as i64).contains(&xx)
                && m[yy as usize][xx as usize]
            {
                sum += ox * oy;
            }
        }
    }
    sum / ((ux.1 - ux.0) * (uy.1 - uy.0))
}

/// 0 empty, 1 SHADE, 2 CORE for each of `n` x `m` sub-pixels.
fn pixels(n: usize, m: usize) -> Vec<Vec<u8>> {
    let s = source();
    (0..m)
        .map(|j| {
            (0..n)
                .map(|i| {
                    let ux = (
                        (i * s.wu) as f64 / n as f64,
                        ((i + 1) * s.wu) as f64 / n as f64,
                    );
                    let uy = (
                        (j * s.hu) as f64 / m as f64,
                        ((j + 1) * s.hu) as f64 / m as f64,
                    );
                    if coverage(s, &s.core, ux, uy) >= 0.50 {
                        2
                    } else if coverage(s, &s.body, ux, uy) >= 0.45 {
                        1
                    } else {
                        0
                    }
                })
                .collect()
        })
        .collect()
}

fn ink(v: u8) -> Ink {
    if v == 2 { Ink::Core } else { Ink::Shade }
}

/// A (top, bottom) pair of sub-pixels as one cell; CORE over SHADE is the top glyph on the other
/// colour, and an empty half never gets a background.
fn half(t: u8, b: u8) -> Cell {
    match (t, b) {
        (0, 0) => BLANK,
        (t, 0) => cell('▀', ink(t)),
        (0, b) => cell('▄', ink(b)),
        (t, b) if t == b => cell('█', ink(t)),
        (t, b) => Cell {
            bg: Some(ink(b)),
            ..cell('▀', ink(t))
        },
    }
}

/// The designer's reference rendition (see the golden test): one column, two rows of sub-pixels.
#[cfg(test)]
fn halfblock(n: usize, rows: usize) -> Art {
    let g = pixels(n, rows * 2);
    let cells = (0..rows)
        .flat_map(|j| (0..n).map(move |i| (j, i)))
        .map(|(j, i)| half(g[2 * j][i], g[2 * j + 1][i]))
        .collect();
    Art {
        w: n,
        h: rows,
        cells,
    }
}

/// A cell of `sub` (row-major, `cw` wide): the face as the glyph over the extrusion when both are
/// in it. The extrusion is the background only where it fills at least as much of the cell as the
/// air does (an empty cell never gets one); otherwise it is left out.
fn fine_cell(sub: &[u8], cw: usize) -> Cell {
    let count = |v: u8| sub.iter().filter(|s| **s == v).count();
    let (air, shade, core) = (count(0), count(1), count(2));
    let (v, bg) = match (core > 0, shade > 0) {
        (true, true) => (2, (shade >= air).then_some(Ink::Shade)),
        (true, false) => (2, None),
        (false, true) => (1, None),
        _ => return BLANK,
    };
    let mask = sub
        .iter()
        .enumerate()
        .fold(0usize, |m, (k, s)| if *s == v { m | 1 << k } else { m });
    let full = (1 << sub.len()) - 1;
    let ch = if cw == 2 && sub.len() == 4 {
        [
            '\u{20}', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
        ][mask]
    } else {
        // U+1FB00.. are the patterns 1..=62 of six cells in order, less the two halves and the
        // block, which have their own characters.
        match mask {
            21 => '▌',
            42 => '▐',
            63 => '█',
            m => char::from_u32(0x1FB00 + m as u32 - 1 - u32::from(m > 21) - u32::from(m > 42))
                .unwrap_or('█'),
        }
    };
    Cell {
        bg: bg.filter(|_| mask != full),
        ..cell(ch, ink(v))
    }
}

/// `n` x `rows` cells of 2x3 sextants or 2x2 quadrants.
fn fine(n: usize, rows: usize, sextants: bool) -> Art {
    let ch = if sextants { 3 } else { 2 };
    let g = pixels(n * 2, rows * ch);
    let cells = (0..rows)
        .flat_map(|j| (0..n).map(move |i| (j, i)))
        .map(|(j, i)| {
            let sub: Vec<u8> = (0..ch)
                .flat_map(|y| (0..2).map(move |x| (y, x)))
                .map(|(y, x)| g[j * ch + y][i * 2 + x])
                .collect();
            fine_cell(&sub, 2)
        })
        .collect();
    Art {
        w: n,
        h: rows,
        cells,
    }
}

/// Rows of a scaled rendition: the aspect of the source (2R sub-pixels for N x 42/251), rounded up
/// with a little tolerance.
fn scaled_rows(n: usize) -> usize {
    let s = source();
    ((n as f64 * s.hu as f64 / s.wu as f64 / 2.0 - 0.1).ceil() as usize).max(1)
}

/// The hand-hinted 44x4: letters 4 columns wide (I: 2), one column apart, the slant a row shift of
/// 2/1/1/0 columns. CORE only.
fn phone() -> Art {
    const G: [(char, [&str; 8]); 7] = [
        (
            'R',
            [
                "X...", "XXX.", "X..X", "XXX.", "X.X.", "X..X", "X..X", "X...",
            ],
        ),
        ('I', [".X", "XX", "XX", "XX", "XX", "XX", "XX", "X."]),
        (
            'P',
            [
                "X...", "XXX.", "X..X", "X..X", "XXX.", "X...", "X...", "X...",
            ],
        ),
        (
            'E',
            [
                "....", "XXXX", "X...", "XXX.", "X...", "X...", "XXXX", ".X..",
            ],
        ),
        (
            'D',
            [
                "X...", "XXX.", "X..X", "X..X", "X..X", "X..X", "XXX.", "X...",
            ],
        ),
        (
            'O',
            [
                "...X", "XXXX", "X..X", "X..X", "X..X", "X..X", "XXXX", "....",
            ],
        ),
        (
            'C',
            [
                "....", "XXXX", "X...", "X...", "X...", "X...", "XXXX", "...X",
            ],
        ),
    ];
    let glyph = |c: char| &G.iter().find(|(k, _)| *k == c).expect("glyph").1;
    let mut bm = vec![String::new(); 8];
    for (k, ch) in "RIPPERDOC".chars().enumerate() {
        for (r, row) in bm.iter_mut().enumerate() {
            row.push_str(glyph(ch)[r]);
            if k < 8 {
                row.push('.');
            }
        }
    }
    let shift = |r: usize| (7 - r) / 3;
    let w = bm[0].len() + shift(0);
    let px: Vec<Vec<u8>> = (0..8)
        .map(|r| {
            let mut row = vec![0u8; shift(r)];
            row.extend(bm[r].chars().map(|c| if c == 'X' { 2 } else { 0 }));
            row.resize(w, 0);
            row
        })
        .collect();
    let cells = (0..4)
        .flat_map(|j| (0..w).map(move |i| (j, i)))
        .map(|(j, i)| half(px[2 * j][i], px[2 * j + 1][i]))
        .collect();
    Art { w, h: 4, cells }
}

/// `▞ RIPPERDOC //`, or `// RIPPERDOC` where U+259E may not draw.
fn one_row(ascii: bool) -> Art {
    let mut cells = vec![];
    if ascii {
        cells.extend([cell('/', Ink::Shade), cell('/', Ink::Shade), BLANK]);
    } else {
        cells.extend([cell('▞', Ink::Shade), BLANK]);
    }
    cells.extend("RIPPERDOC".chars().map(|c| Cell {
        bold: true,
        ..cell(c, Ink::Core)
    }));
    if !ascii {
        cells.extend([BLANK, cell('/', Ink::Cyan), cell('/', Ink::Cyan)]);
    }
    Art {
        w: cells.len(),
        h: 1,
        cells,
    }
}

/// Bold `RIPPERDOC` without any colour (NO_COLOR, dumb terminals).
fn word() -> Art {
    let cells: Vec<Cell> = "RIPPERDOC"
        .chars()
        .map(|c| Cell {
            ch: c,
            bold: true,
            ..BLANK
        })
        .collect();
    Art {
        w: cells.len(),
        h: 1,
        cells,
    }
}

/// What the environment asks of the logo.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Env {
    pub no_color: bool,
    pub dumb: bool,
    pub ascii: bool,
    /// The terminal draws sextants (U+1FB00..) itself: Rex, Ghostty; `RIPPERDOC_SEXTANTS=0|1`
    /// decides when the guess is wrong.
    pub sextants: bool,
}

/// Whether this terminal is known to draw sextants, from its environment.
pub fn sextants(get: impl Fn(&str) -> Option<String>) -> bool {
    match get("RIPPERDOC_SEXTANTS").as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => {
            matches!(get("TERM_PROGRAM").as_deref(), Some("rex" | "ghostty"))
                || get("TERM").is_some_and(|t| t.contains("ghostty"))
        }
    }
}

impl Env {
    pub fn read() -> Self {
        Self {
            no_color: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            dumb: std::env::var("TERM").is_ok_and(|v| v == "dumb"),
            ascii: super::icons::set() == super::icons::Set::Ascii,
            sextants: sextants(|k| std::env::var(k).ok()),
        }
    }
}

type Key = (u8, usize);

fn cached(key: Key, make: impl FnOnce() -> Art) -> Arc<Art> {
    static C: OnceLock<Mutex<HashMap<Key, Arc<Art>>>> = OnceLock::new();
    let mut map = C
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.entry(key).or_insert_with(|| Arc::new(make())).clone()
}

/// The largest rendition that fits `w` columns and `h` rows (and leaves 2 columns of margin).
/// Computed once per width.
pub fn pick_with(w: u16, h: u16, env: Env) -> Arc<Art> {
    let (w, h) = (usize::from(w), usize::from(h));
    if env.dumb || w < 44 || h < 4 {
        return if env.no_color || env.dumb {
            cached((4, 0), word)
        } else {
            cached((2 + u8::from(env.ascii), 0), || one_row(env.ascii))
        };
    }
    let n = if w >= 120 {
        Some(116)
    } else {
        (w >= 46).then(|| w - 4)
    };
    if let Some(n) = n {
        let r = scaled_rows(n);
        if r <= h {
            return cached((5 + u8::from(env.sextants), n), || fine(n, r, env.sextants));
        }
    }
    cached((1, 0), phone)
}

pub fn pick(w: u16, h: u16) -> Arc<Art> {
    pick_with(w, h, Env::read())
}

/// Reduced motion: the setting is off, or the environment says no animation.
pub fn reduced(get: impl Fn(&str) -> Option<String>) -> bool {
    let set = |k: &str| get(k).is_some_and(|v| !v.is_empty() && v != "0");
    set("RIPPERDOC_NO_ANIM")
        || set("RIPPERDOC_REDUCED_MOTION")
        || set("NO_COLOR")
        || get("TERM").is_some_and(|v| v == "dumb")
}

pub fn reduced_motion() -> bool {
    reduced(|k| std::env::var(k).ok())
}

// ---- painting -----------------------------------------------------------------------------------

/// The ink as a colour, the brand's whatever the theme (the logo is the one coloured thing on Home);
/// 16 colours are the bright yellow and magenta of the palette.
fn color(i: Ink) -> Color {
    if th::mode() == th::Mode::Ansi16 {
        return match i {
            Ink::Core => Color::LightYellow,
            Ink::Shade => Color::LightMagenta,
            Ink::Cyan => Color::Cyan,
            Ink::White => Color::White,
            Ink::Dim => Color::DarkGray,
        };
    }
    th::scoped(th::Theme::Cyberpunk, || {
        match i {
            Ink::Core => th::BRAND,
            Ink::Shade => th::ERROR,
            Ink::Cyan => th::ACCENT,
            Ink::White => th::TEXT,
            Ink::Dim => th::DIM,
        }
        .color()
    })
}

fn style(c: &Cell, env: Env) -> Style {
    let mut s = Style::new();
    if c.bold {
        s = s.add_modifier(Modifier::BOLD);
    }
    if env.no_color {
        return s;
    }
    if let Some(i) = c.fg {
        s = s.fg(color(i));
    }
    if let Some(i) = c.bg {
        s = s.bg(color(i));
    }
    s
}

// ---- the animation ------------------------------------------------------------------------------

/// The boot, in milliseconds: the scan bar, the decode and the settling of the RGB split.
const BOOT_MS: u32 = 880;
/// A burst is 9 frames of 33 ms: 297 ms.
const FRAME_MS: u32 = 33;
const BURST_FRAMES: u32 = 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Rest,
    /// Milliseconds since the start.
    Boot(u32),
    /// Which burst, and its frame.
    Burst(u32, u32),
}

fn xorshift(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    x
}

/// Seconds from the start of a burst to the start of the next: 6 to 9.
fn gap(i: u32) -> u32 {
    6000 + xorshift(i.wrapping_mul(0x9E37_79B1) | 1) % 3001
}

/// What the logo is doing at second `t` since the start of the program.
pub fn state(t: f32) -> State {
    let ms = (t.max(0.0) * 1000.0) as u32;
    if ms < BOOT_MS {
        return State::Boot(ms);
    }
    let mut at = BOOT_MS;
    for i in 0.. {
        at += gap(i);
        if ms < at {
            return State::Rest;
        }
        if ms < at + BURST_FRAMES * FRAME_MS {
            return State::Burst(i, (ms - at) / FRAME_MS);
        }
    }
    State::Rest
}

/// What the logo looks like at second `t`, as a number: 0 at rest, else one per animation frame.
/// The screen only needs a new frame when it changes.
pub fn frame(t: f32) -> u32 {
    match state(t) {
        State::Rest => 0,
        State::Boot(ms) => 1 + ms / FRAME_MS,
        State::Burst(i, k) => 1000 + i * 16 + k + 1,
    }
}

/// The tagline at second `t`: the boot prints its own lines first.
pub fn tagline(t: f32, anim: bool) -> &'static str {
    match state(t) {
        State::Boot(ms) if anim && ms < 520 => "> jacking in_",
        State::Boot(ms) if anim && ms < 720 => "> neural link_",
        _ => TAGLINE,
    }
}

struct Rng(u32);

impl Rng {
    fn new(frame: u32) -> Self {
        Self(frame.wrapping_mul(0x9E37_79B1) | 1)
    }
    fn next(&mut self) -> u32 {
        self.0 = xorshift(self.0);
        self.0
    }
    fn chance(&mut self, permille: u32) -> bool {
        self.next() % 1000 < permille
    }
}

#[derive(Clone)]
struct Grid {
    w: usize,
    h: usize,
    c: Vec<Cell>,
}

impl Grid {
    fn blank(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            c: vec![BLANK; w * h],
        }
    }

    fn of(a: &Art) -> Self {
        Self {
            w: a.w,
            h: a.h,
            c: a.cells.clone(),
        }
    }

    fn row(&mut self, r: usize) -> &mut [Cell] {
        &mut self.c[r * self.w..(r + 1) * self.w]
    }

    /// Row `r` moved right by `d` columns (left when negative), the gap blank.
    fn shift(&mut self, r: usize, d: i32) {
        let row = self.row(r);
        if d > 0 {
            row.rotate_right(d as usize % row.len());
            row[..d as usize].fill(BLANK);
        } else if d < 0 {
            row.rotate_left((-d) as usize % row.len());
            let n = row.len();
            row[n - (-d) as usize..].fill(BLANK);
        }
    }

    /// `src` moved right by `d` in `ink`, only into empty cells of the rows.
    fn ghost(&mut self, src: &Grid, d: i32, ink: Ink, rows: &[usize]) {
        for &r in rows {
            for i in 0..self.w {
                let Some(j) = i.checked_add_signed(-(d as isize)).filter(|j| *j < self.w) else {
                    continue;
                };
                let s = src.c[r * self.w + j];
                if s.ch != ' ' && self.c[r * self.w + i].ch == ' ' {
                    self.c[r * self.w + i] = cell(s.ch, ink);
                }
            }
        }
    }

    fn noise(&mut self, rng: &mut Rng, permille: u32, set: &[char], ink: Ink) {
        for c in &mut self.c {
            if c.ch == ' ' && rng.chance(permille) {
                *c = cell(set[rng.next() as usize % set.len()], ink);
            }
        }
    }

    fn all_rows(&self) -> Vec<usize> {
        (0..self.h).collect()
    }
}

fn boot(base: &Grid, ms: u32, rng: &mut Rng) -> Grid {
    let (w, h) = (base.w, base.h);
    if ms < 120 {
        let mut g = Grid::blank(w, h);
        g.c[(h / 2) * w + 2.min(w - 1)] = cell('▌', Ink::Cyan);
        return g;
    }
    if ms < 520 {
        // The scan bar moves down and reveals the logo above it.
        let s = ((ms - 120) as usize * h / 400).min(h - 1);
        let mut g = base.clone();
        for r in s..h {
            g.row(r).fill(BLANK);
        }
        for i in 2..w.saturating_sub(2) {
            g.row(s)[i] = cell('▀', Ink::Cyan);
        }
        let mut rest = Grid::blank(w, h);
        rest.noise(rng, 50, &['░', '▒'], Ink::Dim);
        for r in s + 1..h {
            g.row(r).copy_from_slice(rest.row(r));
        }
        return g;
    }
    if ms < 720 {
        // Decoding: fewer and fewer cells are still noise.
        let p = 350 * (720 - ms) / 200;
        let mut g = base.clone();
        for c in &mut g.c {
            if c.ch != ' ' && rng.chance(p) {
                *c = cell(['░', '▒', '▓'][rng.next() as usize % 3], Ink::Cyan);
            }
        }
        return g;
    }
    // The RGB split settles: cyan to the left, magenta to the right, closing in.
    let d = if ms < 800 { 2 } else { 1 };
    let mut g = base.clone();
    let rows = g.all_rows();
    g.ghost(base, -d, Ink::Cyan, &rows);
    g.ghost(base, d, Ink::Shade, &rows);
    g
}

fn burst(base: &Grid, k: u32, rng: &mut Rng) -> Grid {
    let h = base.h;
    let mut g = base.clone();
    match k {
        0..=2 => {
            // Row slices slip sideways and leave a magenta ghost one column on.
            let mut moves: Vec<(usize, i32)> = vec![];
            for (r, d) in [
                (h * 3 / 10, 3 - (rng.next() % 2) as i32),
                (h * 4 / 10, 3 - (rng.next() % 2) as i32),
                (h * 6 / 10, -(2 - (rng.next() % 2) as i32)),
            ] {
                if !moves.iter().any(|m| m.0 == r) {
                    moves.push((r, d));
                }
            }
            let mut moved = base.clone();
            for &(r, d) in &moves {
                g.shift(r, d);
                moved.shift(r, d);
            }
            let rows: Vec<usize> = moves.iter().map(|m| m.0).collect();
            g.ghost(&moved, 1, Ink::Shade, &rows);
        }
        3..=5 => {
            // The peak: a cyan and a magenta copy either side, and a little noise.
            g.shift(h * 4 / 10, 1);
            let rows = g.all_rows();
            g.ghost(base, -1, Ink::Cyan, &rows);
            g.ghost(base, 1, Ink::Shade, &rows);
            g.noise(rng, 30, &['░'], Ink::Shade);
        }
        _ => {}
    }
    // One row of white per frame.
    let r = k as usize % h;
    for c in g.row(r) {
        if c.ch != ' ' {
            c.fg = Some(Ink::White);
            c.bg = c.bg.map(|_| Ink::White);
        }
    }
    g
}

/// The grid of `art` in state `st`; `frame_id` seeds the noise, so one frame is always the same.
pub fn compose(art: &Art, st: State, frame_id: u32) -> Vec<Cell> {
    if art.h < 4 || st == State::Rest {
        return art.cells.clone();
    }
    let base = Grid::of(art);
    let mut rng = Rng::new(frame_id);
    match st {
        State::Rest => base.c,
        State::Boot(ms) => boot(&base, ms, &mut rng).c,
        State::Burst(_, k) => burst(&base, k, &mut rng).c,
    }
}

/// `art` centred in `width` columns, painted for second `t`. `anim` off is the still logo (the
/// resting frame).
pub fn lines(art: &Art, width: u16, t: f32, anim: bool) -> Vec<Line<'static>> {
    let st = if anim { state(t) } else { State::Rest };
    let grid = compose(art, st, frame(t));
    let env = Env::read();
    let pad = usize::from(width).saturating_sub(art.w) / 2;
    grid.chunks(art.w)
        .map(|row| {
            let mut spans = vec![Span::raw(" ".repeat(pad))];
            let mut run = String::new();
            let mut at: Option<Style> = None;
            for c in row {
                let s = style(c, env);
                if at.is_some_and(|a| a != s) {
                    spans.push(Span::styled(
                        std::mem::take(&mut run),
                        at.unwrap_or_default(),
                    ));
                }
                at = Some(s);
                run.push(c.ch);
            }
            spans.push(Span::styled(run, at.unwrap_or_default()));
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digits(a: &Art) -> Vec<String> {
        a.cells
            .chunks(a.w)
            .map(|r| {
                r.iter()
                    .map(|c| {
                        // (top, bottom) as t*3+b, from the glyph and the colours.
                        let v = |i: Option<Ink>| {
                            u8::from(i == Some(Ink::Shade)) + 2 * u8::from(i == Some(Ink::Core))
                        };
                        let (t, b) = match c.ch {
                            ' ' => (0, 0),
                            '█' => (v(c.fg), v(c.fg)),
                            '▀' => (v(c.fg), if c.bg.is_some() { v(c.bg) } else { 0 }),
                            '▄' => (0, v(c.fg)),
                            _ => unreachable!("{c:?}"),
                        };
                        char::from(b'0' + t * 3 + b)
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_raster_matches_the_designers_reference() {
        let golden = include_str!("logo-golden.txt");
        let mut lines = golden.lines().peekable();
        let mut seen = 0;
        while let Some(head) = lines.next() {
            let (n, r) = head.split_once('x').expect("header");
            let (n, r): (usize, usize) = (n.parse().unwrap(), r.parse().unwrap());
            let want: Vec<&str> = (0..r).map(|_| lines.next().unwrap()).collect();
            let got = digits(&halfblock(n, r));
            assert_eq!(got, want, "{n}x{r}");
            seen += 1;
        }
        assert_eq!(seen, 3);
        assert_eq!(source().wu, 251);
        assert_eq!(source().hu, 42);
        assert_eq!(scaled_rows(116), 10);
        assert_eq!(scaled_rows(41), 4);
        assert_eq!(scaled_rows(72), 6);
    }

    #[test]
    fn cells_are_sextants_or_quadrants_with_the_face_over_the_extrusion() {
        let g = |sub: &[u8]| fine_cell(sub, 2).ch;
        // The six single sextants, the two halves and the block have the codepoints Unicode gives.
        for (k, want) in [
            (0, '\u{1FB00}'),
            (1, '\u{1FB01}'),
            (2, '\u{1FB03}'),
            (3, '\u{1FB07}'),
            (4, '\u{1FB0F}'),
            (5, '\u{1FB1E}'),
        ] {
            let mut sub = [0u8; 6];
            sub[k] = 2;
            assert_eq!(g(&sub), want, "cell {k}");
        }
        assert_eq!(g(&[2, 0, 2, 0, 2, 0]), '▌');
        assert_eq!(g(&[0, 2, 0, 2, 0, 2]), '▐');
        assert_eq!(g(&[2; 6]), '█');
        assert_eq!(g(&[0; 6]), ' ');
        assert_eq!(g(&[2, 0, 0, 2]), '▚');
        assert_eq!(g(&[0, 0, 2, 2]), '▄');
        // The face is the glyph; the extrusion is the background when it fills the rest.
        let c = fine_cell(&[2, 2, 1, 1], 2);
        assert_eq!((c.ch, c.fg, c.bg), ('▀', Some(Ink::Core), Some(Ink::Shade)));
        // Mostly air: no background, the extrusion left out.
        let c = fine_cell(&[2, 0, 0, 1, 0, 0], 2);
        assert_eq!((c.ch, c.bg), ('\u{1FB00}', None));
        // Only the extrusion: it is the glyph, in its own ink.
        assert_eq!(fine_cell(&[1, 1, 0, 0], 2).fg, Some(Ink::Shade));
    }

    #[test]
    fn sextants_where_the_terminal_draws_them_and_quadrants_elsewhere() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(sextants(env(&[("TERM_PROGRAM", "rex")])));
        assert!(sextants(env(&[("TERM_PROGRAM", "ghostty")])));
        assert!(!sextants(env(&[("TERM_PROGRAM", "Apple_Terminal")])));
        assert!(!sextants(env(&[
            ("TERM_PROGRAM", "rex"),
            ("RIPPERDOC_SEXTANTS", "0")
        ])));
        assert!(sextants(env(&[("RIPPERDOC_SEXTANTS", "1")])));
        // The same footprint either way; only the sextants use the legacy-computing block.
        let (q, s) = (
            pick_with(120, 40, Env::default()),
            pick_with(
                120,
                40,
                Env {
                    sextants: true,
                    ..Env::default()
                },
            ),
        );
        assert_eq!((q.w, q.h), (s.w, s.h));
        let legacy = |a: &Art| {
            a.cells
                .iter()
                .any(|c| ('\u{1FB00}'..='\u{1FB3B}').contains(&c.ch))
        };
        assert!(legacy(&s) && !legacy(&q));
    }

    #[test]
    fn the_hand_hinted_phone_logo_is_the_designers() {
        let want: Vec<&str> = include_str!("logo-golden-phone.txt").lines().collect();
        assert_eq!(phone().text(), want);
        assert_eq!((phone().w, phone().h), (44, 4));
    }

    #[test]
    fn the_ladder_picks_by_width() {
        let e = Env::default();
        for (w, h, cols, rows) in [
            (200, 40, 116, 10),
            (120, 40, 116, 10),
            (119, 40, 115, 10),
            (80, 40, 76, 7),
            (46, 40, 42, 4),
            (45, 40, 44, 4),
            (44, 40, 44, 4),
            (40, 40, 14, 1),
        ] {
            let a = pick_with(w, h, e);
            assert_eq!((a.w, a.h), (cols, rows), "{w}x{h}");
            assert!(a.w <= w as usize, "{w}x{h}");
        }
        // Too low for the art: the hinted one, then one row.
        assert_eq!(pick_with(120, 6, e).h, 4);
        assert_eq!(pick_with(120, 3, e).h, 1);
        assert_eq!(pick_with(120, 3, e).text(), ["▞ RIPPERDOC //"]);
        assert_eq!(
            pick_with(30, 30, Env { ascii: true, ..e }).text(),
            ["// RIPPERDOC"]
        );
        for env in [
            Env {
                no_color: true,
                ..e
            },
            Env { dumb: true, ..e },
        ] {
            let a = pick_with(30, 30, env);
            assert_eq!(a.text(), ["RIPPERDOC"]);
            assert!(a.cells.iter().all(|c| c.bold && c.fg.is_none()));
        }
        // Dumb terminals do not get half blocks at any size.
        assert_eq!(pick_with(200, 40, Env { dumb: true, ..e }).h, 1);
        // The art is one allocation per width.
        assert!(Arc::ptr_eq(&pick_with(200, 40, e), &pick_with(130, 40, e)));
    }

    #[test]
    fn core_and_shade_are_theme_colours_and_never_a_background_on_empty() {
        let a = pick_with(120, 40, Env::default());
        let core = a.cells.iter().filter(|c| c.fg == Some(Ink::Core)).count();
        let shade = a.cells.iter().filter(|c| c.fg == Some(Ink::Shade)).count();
        assert!(core > 100 && shade > 20, "{core} {shade}");
        assert!(a.cells.iter().all(|c| c.ch != ' ' || c.bg.is_none()));
        assert!(
            a.cells
                .iter()
                .any(|c| c.bg == Some(Ink::Shade) && c.ch != ' ')
        );
        // An RGB theme draws it in RGB; `terminal` in the terminal's own colours.
        let l = th::scoped(th::Theme::Cyberpunk, || lines(&a, 120, 5.0, false));
        let fg = |l: &Line| {
            l.spans
                .iter()
                .filter_map(|s| s.style.fg)
                .collect::<Vec<_>>()
        };
        assert!(
            fg(&l[0])
                .iter()
                .all(|c| matches!(c, Color::Rgb(..) | Color::Indexed(_)))
        );
    }

    #[test]
    fn frames_are_deterministic_and_the_still_frame_is_the_base() {
        let a = pick_with(120, 40, Env::default());
        for st in [
            State::Boot(300),
            State::Boot(600),
            State::Boot(850),
            State::Burst(0, 1),
            State::Burst(3, 4),
            State::Burst(2, 8),
        ] {
            assert_eq!(compose(&a, st, 77), compose(&a, st, 77), "{st:?}");
        }
        assert_eq!(compose(&a, State::Rest, 0), a.cells);
        assert_ne!(compose(&a, State::Burst(0, 1), 5), a.cells);
        assert_ne!(compose(&a, State::Boot(100), 5), a.cells);
        // `anim` off at any time is the same still frame.
        assert_eq!(
            format!("{:?}", lines(&a, 120, 1.0, false)),
            format!("{:?}", lines(&a, 120, 20.0, false))
        );
        // The end of the boot has settled to the base.
        assert_eq!(compose(&a, state(3.0), 0), a.cells);
    }

    #[test]
    fn glitch_ghosts_only_fill_empty_cells_and_slices_move_whole_rows() {
        let a = pick_with(120, 40, Env::default());
        let base = Grid::of(&a);
        let w = base.w;
        let mut g = base.clone();
        g.shift(3, 3);
        assert!(g.row(3)[..3].iter().all(|c| c.ch == ' '));
        assert_eq!(g.row(3)[3..], base.c[3 * w..4 * w - 3]);
        let mut g = base.clone();
        g.shift(3, -2);
        assert_eq!(g.row(3)[..w - 2], base.c[3 * w + 2..4 * w]);
        assert!(g.row(3)[w - 2..].iter().all(|c| c.ch == ' '));
        assert_eq!(g.row(2), &base.c[2 * w..3 * w], "other rows stay");
        let mut gh = base.clone();
        gh.ghost(&base, 1, Ink::Shade, &[3]);
        for (x, y) in gh.c.iter().zip(&base.c) {
            if y.ch != ' ' {
                assert_eq!(x, y, "a ghost never overwrites the letters");
            }
        }
    }

    #[test]
    fn bursts_last_at_most_300ms_at_30fps_and_come_every_6_to_9_seconds() {
        let mut starts = vec![];
        let mut prev = None;
        for ms in 0..120_000u32 {
            let s = state(ms as f32 / 1000.0);
            if let State::Burst(i, k) = s {
                assert!(k < BURST_FRAMES);
                if k == 0 && prev != Some(i) {
                    starts.push(ms);
                    prev = Some(i);
                }
            }
        }
        assert!(starts.len() >= 12, "{starts:?}");
        assert!(starts[0] >= BOOT_MS + 6000 - 40 && starts[0] <= BOOT_MS + 9000 + 40);
        for w in starts.windows(2) {
            assert!((5990..=9040).contains(&(w[1] - w[0])), "{w:?}");
        }
        const { assert!(BURST_FRAMES * FRAME_MS <= 300) };
        // Quiet before the first burst, and frame ids only change with a step of the animation.
        assert_eq!(frame(2.0), 0);
        assert_eq!(frame(6.0), 0);
        assert_eq!(state(0.3), State::Boot(300));
        assert_eq!(frame(0.0), 1);
        let busy = (0..120_000u32)
            .filter(|ms| frame(*ms as f32 / 1000.0) > 0)
            .count();
        assert!(busy < 120_000 / 20, "{busy} ms of animation in 2 minutes");
        // The schedule has jitter.
        let gaps: std::collections::HashSet<u32> = (0..20).map(gap).collect();
        assert!(gaps.len() > 10 && gaps.iter().all(|g| (6000..=9000).contains(g)));
    }

    #[test]
    fn the_boot_prints_its_lines_under_the_logo_once() {
        assert_eq!(tagline(0.05, true), "> jacking in_");
        assert_eq!(tagline(0.6, true), "> neural link_");
        assert_eq!(tagline(0.8, true), TAGLINE);
        assert_eq!(tagline(0.05, false), TAGLINE);
        assert_eq!(tagline(30.0, true), TAGLINE);
    }

    #[test]
    fn the_readme_says_the_tagline_of_the_constant() {
        assert!(include_str!("../../../../README.md").contains(&format!("<b>{TAGLINE}</b>")));
        assert!(include_str!("../../../../scripts/readme_header.py").contains("TAGLINE: &str"));
    }

    #[test]
    fn reduced_motion_paths() {
        let with =
            |k: &'static str, v: &'static str| move |q: &str| (q == k).then(|| v.to_string());
        assert!(!reduced(|_| None));
        assert!(reduced(with("RIPPERDOC_REDUCED_MOTION", "1")));
        assert!(reduced(with("RIPPERDOC_NO_ANIM", "1")));
        assert!(reduced(with("TERM", "dumb")));
        assert!(reduced(with("NO_COLOR", "1")));
        assert!(!reduced(with("RIPPERDOC_REDUCED_MOTION", "0")));
        assert!(!reduced(with("NO_COLOR", "")));
        assert!(!reduced(with("TERM", "xterm-256color")));
    }

    #[test]
    fn small_art_does_not_animate_and_tiny_widths_do_not_panic() {
        let one = pick_with(30, 30, Env::default());
        for st in [State::Boot(300), State::Burst(0, 4)] {
            assert_eq!(compose(&one, st, 3), one.cells);
        }
        for w in [1u16, 2, 10, 44] {
            let a = pick_with(w, 30, Env::default());
            for st in [
                State::Boot(100),
                State::Boot(300),
                State::Boot(600),
                State::Boot(850),
                State::Burst(0, 0),
                State::Burst(0, 4),
                State::Burst(0, 8),
            ] {
                assert_eq!(compose(&a, st, 9).len(), a.w * a.h);
            }
        }
    }
}
