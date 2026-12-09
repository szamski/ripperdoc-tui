//! The one place where colours live. Every colour on screen is a `Role` (a semantic slot: text,
//! muted, accent, surface, border...); nothing outside this file names a `Color` (a test in
//! `tests_design.rs` enforces it). A theme is a `Palette`: one value per slot.
//!
//! The approach (one theme struct of roles, quantised to what the terminal can show at the last
//! moment, a terminal-native palette that is only `Reset` and ANSI names) is the one of Grok Build's
//! `xai-grok-pager-render/src/theme/{mod,tokyonight,groknight,terminal_default,color_support}.rs`
//! (Apache-2.0); the slot values of `groknight` and `tokyo-night` are the ones of its
//! `groknight.rs` / `tokyonight.rs`.
//!
//! Themes (`theme` setting): `ripperdoc` (the default: the palette of the Figma design of the
//! TUI window), `terminal` (the terminal's own foreground and ANSI
//! colours, DIM and BOLD; no RGB of its own, so every emulator palette, light or dark, stays
//! readable and Rex matches itself), then the RGB palettes below. The one RGB `terminal` may draw
//! is derived from the terminal itself: at startup the background is asked for (OSC 11, see
//! `detect_ground`), and the surfaces are that colour a little lighter (dark ground) or darker
//! (light ground). With no answer, or in 16 colours, it has no surfaces. In an RGB theme true colour is used
//! as it is, else the nearest of the 256 palette, else the 16 ANSI colours (`color` setting).
//!
//! Rules of the look (muted like Grok): a few greys and ONE accent; colour mostly lives in code, in
//! state (ok / warning / error) and in the dots that show it. `BRAND` is for the logo only.
//! Surfaces (`RAISED`, `BAND`, `HILITE`, `HOVER`) exist in the RGB themes; in `terminal` only when
//! the terminal reported its background, else they are its own ground (no fill) and a selected
//! row is told by its marker and BOLD, a message by its left bar.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
};
use std::{
    cell::Cell,
    sync::atomic::{AtomicU8, AtomicU32, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

const fn hex(v: u32) -> Rgb {
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const fn ch(a: u8, b: u8, pct: u32) -> u8 {
    ((a as u32 * (100 - pct) + b as u32 * pct + 50) / 100) as u8
}

/// `pct` percent of the way from `a` to `b`.
const fn mix(a: Rgb, b: Rgb, pct: u32) -> Rgb {
    Rgb(ch(a.0, b.0, pct), ch(a.1, b.1, pct), ch(a.2, b.2, pct))
}

/// The semantic slots of a palette.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
#[repr(u8)]
pub enum Slot {
    Bg,
    Raised,
    Band,
    Hilite,
    Hover,
    Border,
    BorderFocus,
    Bar,
    Text,
    Secondary,
    Muted,
    Dim,
    Faint,
    Accent,
    Brand,
    Ok,
    Warning,
    Error,
    Running,
    Code,
    Path,
    /// What needs the person: approvals, the thread that waits.
    Attention,
    /// The ground of what needs the person (a card): a tint of `Attention` in the themes that
    /// have one, else the band.
    Tint,
    /// The picked row on `Tint`: the tint lifted toward `Attention`; the selection elsewhere.
    TintHilite,
    /// The marker of the person's own words and of the keys: the accent unless a theme says other.
    Mark,
}

const SLOTS: usize = 25;

#[allow(dead_code)] // `label` and `source` are for Settings and the docs
/// A theme: a name, where its colours come from, and one colour per slot (not used by `terminal`).
pub struct Palette {
    pub id: &'static str,
    pub label: &'static str,
    pub dark: bool,
    /// Where the colours are from.
    pub source: &'static str,
    c: [Rgb; SLOTS],
}

/// A palette from the base colours of a theme; the surfaces, borders and the in-between greys are
/// mixes of ground and text, so every theme gets the same ladder. `hilite` 0 derives the selection.
#[allow(clippy::too_many_arguments)]
const fn pal(
    id: &'static str,
    label: &'static str,
    dark: bool,
    source: &'static str,
    base: [u32; 6],
    state: [u32; 3],
    extra: [u32; 4],
) -> Palette {
    let [bg, fg, muted, accent, code, path] = base;
    let [ok, warning, error] = state;
    let [brand, hilite, band, border] = extra;
    let (bg, fg, muted) = (hex(bg), hex(fg), hex(muted));
    let dim = mix(bg, muted, 60);
    let hilite = if hilite == 0 {
        mix(bg, fg, 14)
    } else {
        hex(hilite)
    };
    let band = if band == 0 { mix(bg, fg, 5) } else { hex(band) };
    let border = if border == 0 {
        mix(bg, fg, 15)
    } else {
        hex(border)
    };
    Palette {
        id,
        label,
        dark,
        source,
        c: [
            bg,
            mix(bg, fg, 3),
            band,
            hilite,
            mix(bg, fg, 6),
            border,
            mix(bg, fg, 30),
            mix(bg, fg, 22),
            fg,
            mix(fg, bg, 15),
            muted,
            dim,
            dim,
            hex(accent),
            hex(brand),
            hex(ok),
            hex(warning),
            hex(error),
            hex(accent),
            hex(code),
            hex(path),
            hex(warning),
            band,
            hilite,
            hex(accent),
        ],
    }
}

/// The theme of the Figma design of the landing page ("Ripperdoc - Landing & Docs", the TUI
/// window): the ground, raised, line and text variables are its own, the neons are the yellow
/// (brand, marker, running), cyan (accent, prompt), green (ok, eco) and magenta (needs you) of it.
/// The design has no red: an error is the magenta too.
const fn ripperdoc() -> Palette {
    let (bg, raised) = (hex(0x0d0b14), hex(0x15121f));
    let (subtle, strong) = (hex(0x2a2438), hex(0x3d3452));
    let (text, secondary, muted) = (hex(0xf2eef8), hex(0xa9a2bd), hex(0x6e6785));
    let (yellow, magenta, cyan, green) =
        (hex(0xfce80a), hex(0xff2e88), hex(0x19f0ff), hex(0x3dffa2));
    let dim = mix(bg, muted, 60);
    Palette {
        id: "ripperdoc",
        label: "Ripperdoc",
        dark: true,
        source: "ripperdoc: the Figma design of the TUI window (Landing & Docs)",
        c: [
            bg,
            raised,
            mix(raised, subtle, 30),
            subtle,
            mix(bg, subtle, 75),
            subtle,
            strong,
            strong,
            text,
            secondary,
            muted,
            dim,
            dim,
            cyan,
            yellow,
            green,
            yellow,
            magenta,
            yellow,
            cyan,
            cyan,
            magenta,
            mix(bg, magenta, 27),
            mix(mix(bg, magenta, 27), magenta, 18),
            yellow,
        ],
    }
}

const NONE: Palette = Palette {
    id: "terminal",
    label: "Terminal",
    dark: true,
    source: "your terminal's own colours (ANSI palette)",
    c: [Rgb(0, 0, 0); SLOTS],
};

/// The themes, in the order Settings steps through them. Index 0 is `terminal`.
static PALETTES: [Palette; 16] = [
    NONE,
    ripperdoc(),
    // Grok Build `groknight.rs`: neutral grey ground, TokyoNight accents.
    pal(
        "groknight",
        "Grok Night",
        true,
        "Grok Build groknight.rs (Apache-2.0)",
        [0x141414, 0xe1e1e1, 0x787878, 0x7aa2f7, 0x3a95ab, 0xff9e64],
        [0x9ece6a, 0xe0af68, 0xf7768e],
        [0x7aa2f7, 0x242424, 0, 0],
    ),
    // enkia / folke tokyonight "night"; Grok Build `tokyonight.rs`.
    pal(
        "tokyo-night",
        "Tokyo Night",
        true,
        "github.com/folke/tokyonight.nvim (night); Grok Build tokyonight.rs",
        [0x1a1b26, 0xc0caf5, 0x737aa2, 0x7aa2f7, 0x73daca, 0xff9e64],
        [0x9ece6a, 0xe0af68, 0xf7768e],
        [0xe0af68, 0x292e42, 0, 0],
    ),
    // morhetz/gruvbox, dark, medium contrast.
    pal(
        "gruvbox-dark",
        "Gruvbox Dark",
        true,
        "github.com/morhetz/gruvbox (bg0 #282828, fg1 #ebdbb2)",
        [0x282828, 0xebdbb2, 0x928374, 0x83a598, 0x8ec07c, 0xfe8019],
        [0xb8bb26, 0xfabd2f, 0xfb4934],
        [0xfabd2f, 0x3c3836, 0, 0],
    ),
    // catppuccin/catppuccin, flavour mocha.
    pal(
        "catppuccin-mocha",
        "Catppuccin Mocha",
        true,
        "catppuccin.com/palette (mocha: base, text, overlay1, blue)",
        [0x1e1e2e, 0xcdd6f4, 0x7f849c, 0x89b4fa, 0x94e2d5, 0xfab387],
        [0xa6e3a1, 0xf9e2af, 0xf38ba8],
        [0xcba6f7, 0x313244, 0, 0],
    ),
    // catppuccin/catppuccin, flavour latte (light).
    pal(
        "catppuccin-latte",
        "Catppuccin Latte",
        false,
        "catppuccin.com/palette (latte: base, text, subtext0, blue)",
        [0xeff1f5, 0x4c4f69, 0x6c6f85, 0x1e66f5, 0x179299, 0xfe640b],
        [0x40a02b, 0xdf8e1d, 0xd20f39],
        [0x8839ef, 0xccd0da, 0, 0],
    ),
    // nordtheme.com; the muted text is nord3 lifted for contrast (not an official value).
    pal(
        "nord",
        "Nord",
        true,
        "nordtheme.com/docs/colors-and-palettes (nord0, nord4, nord8, nord11-14)",
        [0x2e3440, 0xd8dee9, 0x7b88a1, 0x88c0d0, 0x8fbcbb, 0xd08770],
        [0xa3be8c, 0xebcb8b, 0xbf616a],
        [0xebcb8b, 0x434c5e, 0, 0],
    ),
    // draculatheme.com/contribute.
    pal(
        "dracula",
        "Dracula",
        true,
        "draculatheme.com/contribute (background, foreground, comment, purple...)",
        [0x282a36, 0xf8f8f2, 0x6c79ad, 0xbd93f9, 0x8be9fd, 0xffb86c],
        [0x50fa7b, 0xf1fa8c, 0xff5555],
        [0xff79c6, 0x44475a, 0, 0],
    ),
    // rosepinetheme.org/palette (main): there is no green, the foam stands for ok.
    pal(
        "rose-pine",
        "Rose Pine",
        true,
        "rosepinetheme.org/palette (main: base, text, subtle, iris, foam, gold, love)",
        [0x191724, 0xe0def4, 0x908caa, 0xc4a7e7, 0x9ccfd8, 0xebbcba],
        [0x9ccfd8, 0xf6c177, 0xeb6f92],
        [0xebbcba, 0x403d52, 0, 0],
    ),
    // Ethan Schoonover's Solarized, dark: base03 ground, base0 text.
    pal(
        "solarized-dark",
        "Solarized Dark",
        true,
        "ethanschoonover.com/solarized (base03, base0, base01, blue, cyan, orange)",
        [0x002b36, 0x839496, 0x586e75, 0x268bd2, 0x2aa198, 0xcb4b16],
        [0x859900, 0xb58900, 0xdc322f],
        [0xb58900, 0x073642, 0, 0],
    ),
    // Solarized, light: base3 ground, base00 text.
    pal(
        "solarized-light",
        "Solarized Light",
        false,
        "ethanschoonover.com/solarized (base3, base00, base1, blue, cyan, orange)",
        [0xfdf6e3, 0x657b83, 0x93a1a1, 0x268bd2, 0x2aa198, 0xcb4b16],
        [0x859900, 0xb58900, 0xdc322f],
        [0xb58900, 0xeee8d5, 0, 0],
    ),
    // Atom One Dark; the muted text is the one of its VS Code port.
    pal(
        "one-dark",
        "One Dark",
        true,
        "github.com/atom/one-dark-syntax; github.com/Binaryify/OneDark-Pro",
        [0x282c34, 0xabb2bf, 0x7f848e, 0x61afef, 0x56b6c2, 0xd19a66],
        [0x98c379, 0xe5c07b, 0xe06c75],
        [0xe5c07b, 0x3e4451, 0, 0],
    ),
    // rebelot/kanagawa.nvim, wave.
    pal(
        "kanagawa",
        "Kanagawa",
        true,
        "github.com/rebelot/kanagawa.nvim (wave: sumiInk3, fujiWhite, fujiGray, crystalBlue)",
        [0x1f1f28, 0xdcd7ba, 0x727169, 0x7e9cd8, 0x7aa89f, 0xffa066],
        [0x98bb6c, 0xe6c384, 0xe46876],
        [0xe6c384, 0x2d4f67, 0, 0],
    ),
    // sainnhe/everforest, dark, medium.
    pal(
        "everforest",
        "Everforest",
        true,
        "github.com/sainnhe/everforest (dark medium: bg0, fg, grey1, blue, aqua)",
        [0x2d353b, 0xd3c6aa, 0x859289, 0x7fbbb3, 0x83c092, 0xe69875],
        [0xa7c080, 0xdbbc7f, 0xe67e80],
        [0xdbbc7f, 0x475258, 0, 0],
    ),
    // The neon of the first Home: dark ground, cyan accent, yellow brand.
    pal(
        "cyberpunk",
        "Cyberpunk",
        true,
        "ripperdoc",
        [0x111113, 0xe2e2e7, 0x94949f, 0x52bedc, 0x6fd9a0, 0xe8a96b],
        [0x6fd9a0, 0xfcee0a, 0xff3f86],
        [0xfcee0a, 0x2c2c31, 0, 0],
    ),
];

/// The names of the themes, in the order of `PALETTES` (the choices of the `theme` setting).
pub const NAMES: &[&str] = &[
    "terminal",
    "ripperdoc",
    "groknight",
    "tokyo-night",
    "gruvbox-dark",
    "catppuccin-mocha",
    "catppuccin-latte",
    "nord",
    "dracula",
    "rose-pine",
    "solarized-dark",
    "solarized-light",
    "one-dark",
    "kanagawa",
    "everforest",
    "cyberpunk",
];

/// A theme: an index into `PALETTES`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Theme(u8);

#[allow(non_upper_case_globals)]
impl Theme {
    /// The colours of the terminal emulator.
    pub const Terminal: Theme = Theme(0);
    /// The theme of the design; the default.
    pub const Ripperdoc: Theme = Theme(1);
    pub const Cyberpunk: Theme = Theme(15);
    /// What the `theme` setting is until it says otherwise.
    pub const DEFAULT: Theme = Theme::Ripperdoc;

    /// The position in `NAMES`.
    pub fn index(self) -> u8 {
        self.0
    }

    pub fn palette(self) -> &'static Palette {
        &PALETTES[self.0 as usize]
    }

    /// Every theme but `terminal` has surfaces (fills); `terminal` has them only on a ground the
    /// terminal reported (and not in 16 colours), else it keeps the terminal's own.
    pub fn has_surfaces(self) -> bool {
        self != Theme::Terminal || terminal_surface(Slot::Raised).is_some()
    }

    pub fn by_name(name: &str) -> Option<Theme> {
        NAMES
            .iter()
            .position(|n| *n == name)
            .map(|i| Theme(i as u8))
    }
}

/// The unit tests that draw a screen were written for `terminal` and stay on it unless they scope
/// a theme; `the_default_theme_is_ripperdoc` checks what the setting falls back to.
static THEME: AtomicU8 = AtomicU8::new(if cfg!(test) { 0 } else { Theme::DEFAULT.0 });

thread_local! {
    /// A theme forced for the code running in `scoped` (tests, the `rx` pane).
    static FORCED: Cell<Option<Theme>> = const { Cell::new(None) };
}

pub fn theme() -> Theme {
    FORCED
        .get()
        .unwrap_or_else(|| Theme(THEME.load(Ordering::Relaxed).min(NAMES.len() as u8 - 1)))
}

/// The setting `theme`: one of `NAMES` (anything else is the default, `ripperdoc`).
pub fn set_theme(setting: &str) {
    // The tests run in parallel and every App they make loads its settings: a global the setting
    // writes would flip the theme under the ones that draw. They pick one with `scoped`.
    if cfg!(test) {
        return;
    }
    THEME.store(
        Theme::by_name(setting).unwrap_or(Theme::DEFAULT).0,
        Ordering::Relaxed,
    );
}

/// Runs `f` with `t` whatever the setting says (tests, the logo's brand colours).
pub fn scoped<R>(t: Theme, f: impl FnOnce() -> R) -> R {
    let before = FORCED.replace(Some(t));
    let out = f();
    FORCED.set(before);
    out
}

thread_local! {
    /// How lit the cards that wait for the person are right now (`pulse`); `None`: not pulsing.
    static PULSE: Cell<Option<f32>> = const { Cell::new(None) };
}

/// The phase of the pulse `t` seconds into the animation: a sine ease-in-out between 0 (dimmest)
/// and 1 (brightest), two seconds a cycle, like the landing page's `.pulse-approval`.
pub fn pulse_at(t: f32) -> f32 {
    0.5 + 0.5 * (std::f32::consts::PI * t).cos()
}

/// Sets the phase the cards that wait for the person (`card`) are drawn at, for the frame that is
/// drawn next; `None`: they keep their plain colours.
pub fn set_pulse(phase: Option<f32>) {
    PULSE.set(phase);
}

/// The phase of the pulse (see `pulse_at`); never in the `terminal` theme, which has no colours of
/// its own to fade.
pub fn pulse() -> Option<f32> {
    PULSE.get().filter(|_| theme() != Theme::Terminal)
}

/// The terminal's own background, as it reported it (`u32::MAX`: it did not).
static REPORTED: AtomicU32 = AtomicU32::new(u32::MAX);

thread_local! {
    /// A reported background forced for the code running in `with_reported_bg` (tests).
    static FORCED_BG: Cell<Option<Option<Rgb>>> = const { Cell::new(None) };
}

fn reported_bg() -> Option<Rgb> {
    FORCED_BG.get().unwrap_or_else(|| {
        let v = REPORTED.load(Ordering::Relaxed);
        (v <= 0xff_ffff).then(|| hex(v))
    })
}

/// Runs `f` as if the terminal had reported `bg` as its background (or nothing).
#[cfg(test)]
pub fn with_reported_bg<R>(bg: Option<Rgb>, f: impl FnOnce() -> R) -> R {
    let before = FORCED_BG.replace(Some(bg));
    let out = f();
    FORCED_BG.set(before);
    out
}

/// A surface of `terminal`: the reported background lightened (dark ground) or darkened (light
/// ground) by a few percent, in the order of the RGB themes (raised, band, hover, selection). The
/// first is about 10 levels of 255 on a dark ground, a little more than Grok Night's own step
/// (6 to 8). `None`: no fill (nothing reported, or 16 colours, which have none).
fn surface_in(mode: Mode, reported: Option<Rgb>, s: Slot) -> Option<Rgb> {
    let pct = match s {
        Slot::Raised => 4,
        Slot::Band => 6,
        Slot::Hover => 8,
        Slot::Hilite => 14,
        _ => return None,
    };
    let bg = reported.filter(|_| mode != Mode::Ansi16)?;
    let light = 299 * u32::from(bg.0) + 587 * u32::from(bg.1) + 114 * u32::from(bg.2) > 128_000;
    let to = if light {
        Rgb(0, 0, 0)
    } else {
        Rgb(255, 255, 255)
    };
    Some(mix(bg, to, pct))
}

fn terminal_surface(s: Slot) -> Option<Rgb> {
    surface_in(mode(), reported_bg(), s)
}

/// `Some(bg)` for the background an OSC 11 reply (`ESC ] 11 ; rgb:RRRR/GGGG/BBBB` and BEL or
/// `ESC \`, 1 to 4 hex digits a channel) tells.
fn parse_ground(reply: &str) -> Option<Rgb> {
    let rest = reply.split_once("]11;rgb:")?.1;
    let mut ch = rest.split(['/', '\x07', '\x1b']).map(|c| {
        let n = u32::from_str_radix(c, 16).ok()?;
        let max = (1u32 << (4 * c.len().clamp(1, 4))) - 1;
        (c.len() <= 4).then(|| (n * 255 / max) as u8)
    });
    Some(Rgb(ch.next()??, ch.next()??, ch.next()??))
}

/// Asks the terminal for its background (OSC 11) and keeps the answer for the surfaces of
/// `terminal`: the reply is waited for 100 ms at most, then there are none. DA1 goes right after, as
/// every terminal answers it, so one that ignores OSC 11 costs no wait. Call it with the terminal in
/// raw mode, before anything else reads the input.
pub fn detect_ground() {
    use std::io::{IsTerminal, Write};
    if cfg!(test) || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return;
    }
    let mut out = std::io::stdout();
    if out
        .write_all(b"\x1b]11;?\x07\x1b[c")
        .and_then(|()| out.flush())
        .is_err()
    {
        return;
    }
    let end = Instant::now() + Duration::from_millis(100);
    let mut buf = Vec::new();
    // DA1 answers `ESC [ ? ... c`, after the OSC reply: it ends the wait.
    while !(buf.ends_with(b"c") && buf.windows(3).any(|w| w == b"\x1b[?")) {
        let left = end.saturating_duration_since(Instant::now()).as_millis();
        let mut fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut chunk = [0u8; 256];
        // SAFETY: `fd` is one valid pollfd and `chunk` a valid buffer of the length given.
        let n = unsafe {
            if left == 0 || libc::poll(&mut fd, 1, left as i32) <= 0 {
                break;
            }
            libc::read(0, chunk.as_mut_ptr().cast(), chunk.len())
        };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
    }
    let bg = parse_ground(&String::from_utf8_lossy(&buf));
    REPORTED.store(
        bg.map_or(u32::MAX, |c| u32::from_be_bytes([0, c.0, c.1, c.2])),
        Ordering::Relaxed,
    );
}

/// What a slot is in the `terminal` theme.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A foreground colour (`Reset` is the terminal's own text colour).
    Fg(Color),
    /// A surface behind the text: the terminal's own background shows (`terminal_surface`: a little
    /// off it, when the terminal said what it is).
    Ground,
}

/// What a slot is in `terminal`, and whether it is drawn dim.
const fn term(s: Slot) -> (Kind, bool) {
    use Slot::*;
    match s {
        Bg | Raised | Band | Hilite | Hover => (Kind::Ground, false),
        Border | Bar | Dim => (Kind::Fg(Color::DarkGray), false),
        BorderFocus | Text | Secondary => (Kind::Fg(Color::Reset), false),
        Muted | Faint => (Kind::Fg(Color::Reset), true),
        Accent | Running | Code => (Kind::Fg(Color::Cyan), false),
        Brand | Warning | Attention => (Kind::Fg(Color::Yellow), false),
        Tint | TintHilite => (Kind::Ground, false),
        Mark => (Kind::Fg(Color::Cyan), false),
        Ok => (Kind::Fg(Color::Green), false),
        Error => (Kind::Fg(Color::Red), false),
        Path => (Kind::Fg(Color::Cyan), false),
    }
}

/// A colour role: a slot of the palette, or a mix of two (`blend`, `recede`); resolved against the
/// theme at the moment it is drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Role {
    a: Slot,
    b: Slot,
    /// Percent of the way from `a` to `b`.
    t: u8,
    /// The slot this is in `terminal`, and whether it is dim there.
    term: Slot,
    dim: bool,
}

impl Role {
    const fn pure(s: Slot) -> Role {
        Role {
            a: s,
            b: s,
            t: 0,
            term: s,
            dim: term(s).1,
        }
    }
}

/// The ground of the whole screen.
pub const BG: Role = Role::pure(Slot::Bg);
/// A block lifted off the ground: a message, a card, a popup.
pub const RAISED: Role = Role::pure(Slot::Raised);
/// A band lifted off the ground: a summary line (`›`).
pub const BAND: Role = Role::pure(Slot::Band);
/// The selected row.
pub const HILITE: Role = Role::pure(Slot::Hilite);
/// The row under the pointer: subtler than the selection.
pub const HOVER: Role = Role::pure(Slot::Hover);
/// Frames of what has no focus: decoration only, never text.
pub const BORDER: Role = Role::pure(Slot::Border);
/// The frame of what has the keyboard.
pub const BORDER_FOCUS: Role = Role::pure(Slot::BorderFocus);
/// The `┃` bar at the left of a block: decoration only.
pub const BAR: Role = Role::pure(Slot::Bar);
pub const TEXT: Role = Role::pure(Slot::Text);
pub const SECONDARY: Role = Role::pure(Slot::Secondary);
/// Hints, metadata, placeholders.
pub const MUTED: Role = Role::pure(Slot::Muted);
/// Separators and what should hardly be seen: decoration, never text (see `FAINT`).
pub const DIM: Role = Role::pure(Slot::Dim);
/// Text that should hardly be seen.
pub const FAINT: Role = Role::pure(Slot::Faint);
/// The one accent: the selection marker, keys, the focus, links (underlined).
pub const ACCENT: Role = Role::pure(Slot::Accent);
/// Links: the accent, underlined by the caller.
pub const LINK: Role = ACCENT;
/// The brand: the logo and nothing else.
#[allow(dead_code)] // no screen of the TUI draws the mark now; the role stays for the theme tests
pub const BRAND: Role = Role::pure(Slot::Brand);
pub const ERROR: Role = Role::pure(Slot::Error);
pub const OK: Role = Role::pure(Slot::Ok);
/// Attention: approvals, queues, warnings.
pub const WARNING: Role = Role::pure(Slot::Warning);
/// Work in progress: the spinner, running dots.
pub const RUNNING: Role = Role::pure(Slot::Running);
/// Inline code and what is code-like.
pub const CODE: Role = Role::pure(Slot::Code);
pub const PATH: Role = Role::pure(Slot::Path);
/// What needs the person: the thread that waits, an approval (its border and title).
pub const ATTENTION: Role = Role::pure(Slot::Attention);
/// The ground of a card that needs the person: a tint of `ATTENTION` (the band where a theme has
/// no tint, no fill in `terminal`). Fade it into `BG` for a quieter one.
pub const TINT: Role = Role::pure(Slot::Tint);
/// The picked row of a card on `TINT`: the tint lifted toward `ATTENTION` (the selection in the
/// themes that have no tint, no fill in `terminal`).
pub const TINT_HILITE: Role = Role::pure(Slot::TintHilite);
/// The marker of the person's own words (the bar of their message), of the keys of an option and of
/// the permission mode: the accent, yellow in `ripperdoc`.
pub const MARK: Role = Role::pure(Slot::Mark);

/// The ground of an added (`add`) or removed line of a diff: its state colour faded into the
/// ground, so text stays readable on it in every theme (Grok Build's `diff_insert_bg` /
/// `diff_delete_bg`). `terminal` has no fill (see `diff_line`).
pub fn diff_bg(add: bool) -> Role {
    (if add { OK } else { ERROR }).blend(BG, 0.80)
}

/// The text of an added or removed line: plain text on `diff_bg` in the RGB themes; in `terminal`,
/// which keeps its own ground, the line's state colour itself (Grok Build `diff_uses_line_fg`).
pub fn diff_line(add: bool) -> Style {
    match theme() {
        Theme::Terminal => (if add { OK } else { ERROR }).fg(),
        _ => TEXT.on(diff_bg(add)),
    }
}

impl Rgb {
    /// `t` of the way from `self` to `to` (0 = self, 1 = to).
    pub fn blend(self, to: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * t.clamp(0.0, 1.0)).round() as u8
        };
        Rgb(m(self.0, to.0), m(self.1, to.1), m(self.2, to.2))
    }
}

fn slot_rgb(s: Slot) -> Rgb {
    theme().palette().c[s as usize]
}

fn kind_of(s: Slot) -> Kind {
    term(s).0
}

impl Role {
    fn rgb(self) -> Rgb {
        let a = slot_rgb(self.a);
        if self.t == 0 {
            a
        } else {
            a.blend(slot_rgb(self.b), f32::from(self.t) / 100.0)
        }
    }

    fn kind(self) -> Kind {
        kind_of(self.term)
    }

    /// The fill of a surface role in `terminal`, derived from the terminal's own background.
    fn terminal_fill(self) -> Option<Color> {
        terminal_surface(self.term)
            .filter(|_| self.kind() == Kind::Ground)
            .map(|c| paint(c, true))
    }

    /// `t` of the way from `self` (a plain role) to `to` (0 = self, 1 = to). In the terminal theme
    /// there is no in between: what is closer to `self` is `self` dimmed, else `to`.
    pub fn blend(self, to: Role, t: f32) -> Role {
        let t = t.clamp(0.0, 1.0);
        let pct = (t * 100.0).round() as u8;
        let near = t < 0.5;
        let to_ground = to.kind() == Kind::Ground;
        let keep = near || to_ground;
        Role {
            a: self.a,
            b: if pct == 0 || self.a == to.a {
                self.a
            } else {
                to.a
            },
            t: if self.a == to.a { 0 } else { pct },
            term: if keep { self.term } else { to.term },
            dim: if keep { self.dim || t >= 0.25 } else { to.dim },
        }
    }

    /// Faded into the ground by `t`: what has no focus.
    pub fn recede(self, t: f32) -> Role {
        self.blend(BG, t)
    }

    /// As a foreground colour (no DIM in it: prefer `fg`).
    pub fn color(self) -> Color {
        match theme() {
            Theme::Terminal => match self.kind() {
                Kind::Fg(c) => c,
                Kind::Ground => Color::Reset,
            },
            _ => paint(self.rgb(), false),
        }
    }

    /// As a background colour (the terminal's own for the roles that are none).
    pub fn bg_color(self) -> Color {
        match theme() {
            Theme::Terminal => self.terminal_fill().unwrap_or(match self.kind() {
                Kind::Fg(c) if c != Color::Reset => c,
                _ => Color::Reset,
            }),
            _ => paint(self.rgb(), true),
        }
    }

    /// As a foreground.
    pub fn fg(self) -> Style {
        match theme() {
            Theme::Terminal => {
                let st = match self.kind() {
                    Kind::Fg(c) => Style::new().fg(c),
                    Kind::Ground => Style::new(),
                };
                if self.dim {
                    st.add_modifier(Modifier::DIM)
                } else {
                    st
                }
            }
            _ => Style::new().fg(paint(self.rgb(), false)),
        }
    }

    /// As a surface: a background colour; the terminal has its own, and no fill but the one derived
    /// from the background it reported.
    pub fn bg_style(self) -> Style {
        match theme() {
            Theme::Terminal => match (self.terminal_fill(), self.kind()) {
                (Some(c), _) => Style::new().bg(c),
                (None, Kind::Fg(c)) if c != Color::Reset => Style::new().bg(c),
                _ => Style::new(),
            },
            _ => Style::new().bg(paint(self.rgb(), true)),
        }
    }

    /// Foreground `self` on background `bg`. The terminal draws the surfaces as its own ground (no
    /// fill), and `BG` on a colour as that colour swapped (a chip).
    pub fn on(self, bg: Role) -> Style {
        match theme() {
            Theme::Terminal => match (self.kind(), bg.kind()) {
                (Kind::Ground, Kind::Fg(_)) => bg.fg().add_modifier(Modifier::REVERSED),
                _ => match bg.terminal_fill() {
                    Some(c) => self.fg().bg(c),
                    None => self.fg(),
                },
            },
            _ => Style::new()
                .fg(paint(self.rgb(), false))
                .bg(paint(bg.rgb(), true)),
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
    // Tests draw in true colour whatever terminal runs them (CI, ssh without COLORTERM); the ones
    // about 256 or 16 colours set the mode themselves.
    if cfg!(test) {
        return Mode::True;
    }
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

/// The setting `color` (of the RGB themes): `auto`, `truecolor`, `256` or `16`.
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
            // The ground and the surfaces on it are the terminal's own: 16 colours have no fills.
            let ground = slot_rgb(Slot::Bg);
            if bg && dist(c, ground) <= dist(slot_rgb(Slot::Hilite), ground) {
                Color::Reset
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
        Theme::Terminal => Style::new(),
        _ => Style::new().fg(TEXT.color()).bg(BG.bg_color()),
    }
}

/// Paints `area` with the ground (after a `Clear`, which would leave the terminal's own).
pub fn wash(buf: &mut Buffer, area: Rect) {
    buf.set_style(area, ground());
}

/// `line` as the selected row: the `HILITE` surface behind it, every span keeping its own colour (a
/// status dot stays green on it, never inverted). Without surfaces (`terminal`) the row is BOLD, and
/// its marker (see `layout::selectable`) tells the rest.
pub fn lift(line: Line<'static>) -> Line<'static> {
    if theme().has_surfaces() {
        line.style(HILITE.bg_style())
    } else {
        line.style(Style::new().add_modifier(Modifier::BOLD))
    }
}

/// `line` as the row under the pointer: the `HOVER` surface (nothing without surfaces).
pub fn hover(line: Line<'static>) -> Line<'static> {
    if theme().has_surfaces() {
        line.style(HOVER.bg_style())
    } else {
        line
    }
}

// The pointer over a target looks different by what the target is, as in Grok Build
// (`xai-grok-pager/src/views/{dock/mod.rs, dashboard/{chrome,render}.rs, turn_status.rs}`, Apache-2.0):
// a row of a list is lifted across its width (`hover`, `hover_row`); a text button or a link
// brightens and is underlined (`hover_text`); a chip of the header gets a pill, a space wider than
// the chip on each side (`hover_pill`); `[stop]` turns red by itself (`status`). Which one a hit
// area gets is `feel::hover_look`.

/// A pass over the cells the pointer is on, painted into the frame once it is drawn.
pub type Look = fn(&mut Buffer, Rect);

/// A list row under the pointer: the `HOVER` surface across `area`, except where the selection
/// already is (it stays the stronger). Without surfaces (`terminal`) the plain text under it turns
/// the accent (a status colour stays what it is).
pub fn hover_row(buf: &mut Buffer, area: Rect) {
    if !theme().has_surfaces() {
        let accent = ACCENT.color();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(cell) = buf.cell_mut((x, y)).filter(|c| c.fg == Color::Reset) {
                    cell.set_fg(accent);
                }
            }
        }
        return;
    }
    let (sel, hov) = (HILITE.bg_color(), HOVER.bg_color());
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)).filter(|c| c.bg != sel) {
                cell.set_bg(hov);
            }
        }
    }
}

/// A text button or a link under the pointer: what is written there is underlined, and the quiet
/// greys turn to the text colour (a status colour stays what it is). Blanks are left alone, so the
/// underline does not run over the gaps of a label.
pub fn hover_text(buf: &mut Buffer, area: Rect) {
    let quiet = [MUTED.color(), FAINT.color(), SECONDARY.color(), DIM.color()];
    let (text, accent) = (TEXT.color(), ACCENT.color());
    let surfaces = theme().has_surfaces();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let Some(cell) = buf
                .cell_mut((x, y))
                .filter(|c| !c.symbol().trim().is_empty())
            else {
                continue;
            };
            if cell.fg != Color::Reset && quiet.contains(&cell.fg) {
                cell.set_fg(text);
            } else if cell.fg == Color::Reset && !surfaces {
                cell.set_fg(accent);
            }
            cell.modifier.remove(Modifier::DIM);
            cell.modifier.insert(Modifier::UNDERLINED);
        }
    }
}

/// A chip of the header under the pointer: the `HOVER` surface behind it, a space wider than the
/// chip on each side (a pill). Without surfaces (`terminal`) it is a link.
pub fn hover_pill(buf: &mut Buffer, area: Rect) {
    if !theme().has_surfaces() {
        return hover_text(buf, area);
    }
    let wide = Rect::new(
        area.x.saturating_sub(1),
        area.y,
        area.width + 2,
        area.height,
    );
    hover_row(buf, wide.intersection(buf.area));
}

/// Text selected with the pointer: the `HILITE` surface behind it; without surfaces (`terminal`)
/// the colours swapped, the one way left to show a selection there (the only REVERSED of the TUI).
pub fn select_cells(buf: &mut Buffer, area: Rect) {
    if theme().has_surfaces() {
        buf.set_style(area, HILITE.bg_style());
    } else {
        buf.set_style(area, Style::new().add_modifier(Modifier::REVERSED));
    }
}

/// What is behind a layer: faded toward the ground (true colour), else just dimmed.
pub fn fade(buf: &mut Buffer, area: Rect, t: f32) {
    if theme() == Theme::Terminal || mode() != Mode::True {
        buf.set_style(area, Style::new().add_modifier(Modifier::DIM));
        return;
    }
    let ground = slot_rgb(Slot::Bg);
    let mix = |c: Color| match c {
        Color::Rgb(r, g, b) => {
            let m = Rgb(r, g, b).blend(ground, t);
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
            r.term = ca.term;
            r.dim = ca.dim;
            return r;
        }
    }
    ERROR
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Role; 21] = [
        BG,
        RAISED,
        BAND,
        HILITE,
        HOVER,
        BORDER,
        BORDER_FOCUS,
        BAR,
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
        RUNNING,
        CODE,
        PATH,
    ];

    #[test]
    fn blend_goes_from_one_colour_to_the_other() {
        let (t, bg) = (slot_rgb(Slot::Text), slot_rgb(Slot::Bg));
        assert_eq!(t.blend(bg, 0.0), t);
        assert_eq!(t.blend(bg, 1.0), bg);
        assert_eq!(
            Rgb(0, 100, 200).blend(Rgb(100, 200, 0), 0.5),
            Rgb(50, 150, 100)
        );
        assert_eq!(t.blend(bg, 7.0), bg, "t is clamped");
    }

    #[test]
    fn colours_fall_back_to_the_palette_and_the_ansi_colours() {
        assert_eq!(indexed(Rgb(255, 255, 255)), Color::Indexed(231));
        assert_eq!(indexed(Rgb(255, 0, 0)), Color::Indexed(196));
        // Near grey takes the grey ramp, where the cube is coarse.
        scoped(Theme::Cyberpunk, || {
            assert!(matches!(indexed(BG.rgb()), Color::Indexed(232..=255)));
            assert!(matches!(indexed(BAND.rgb()), Color::Indexed(232..=255)));
            assert!(matches!(indexed(ACCENT.rgb()), Color::Indexed(16..=231)));
        });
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
    fn the_names_match_the_palettes_and_every_name_parses() {
        assert_eq!(NAMES.len(), PALETTES.len());
        for (i, n) in NAMES.iter().enumerate() {
            assert_eq!(PALETTES[i].id, *n);
            assert_eq!(Theme::by_name(n).map(|t| t.palette().id), Some(*n));
        }
        assert_eq!(Theme::Terminal.palette().id, "terminal");
        assert_eq!(Theme::Cyberpunk.palette().id, "cyberpunk");
        assert!(Theme::by_name("neon").is_none());
    }

    #[test]
    fn ripperdoc_is_the_default_and_the_setting_falls_back_to_it() {
        assert_eq!(Theme::DEFAULT, Theme::Ripperdoc);
        assert_eq!(Theme::DEFAULT.palette().id, "ripperdoc");
        assert_eq!(
            Theme::by_name("neon").unwrap_or(Theme::DEFAULT),
            Theme::Ripperdoc
        );
        // The row of Settings starts on it.
        let row = crate::tui::settings::ROWS
            .iter()
            .find(|r| r.key == "theme")
            .unwrap();
        assert_eq!(row.default, Theme::DEFAULT.palette().id);
        // The design's own values.
        let p = Theme::Ripperdoc.palette();
        for (slot, v) in [
            (Slot::Bg, hex(0x0d0b14)),
            (Slot::Raised, hex(0x15121f)),
            (Slot::Text, hex(0xf2eef8)),
            (Slot::Secondary, hex(0xa9a2bd)),
            (Slot::Muted, hex(0x6e6785)),
            (Slot::Mark, hex(0xfce80a)),
            (Slot::Attention, hex(0xff2e88)),
            (Slot::Accent, hex(0x19f0ff)),
            (Slot::Ok, hex(0x3dffa2)),
        ] {
            assert_eq!(p.c[slot as usize], v, "{slot:?}");
        }
    }

    #[test]
    fn the_surfaces_are_a_ladder_in_every_theme() {
        for p in &PALETTES[1..] {
            let bg = p.c[Slot::Bg as usize];
            let d = |s: Slot| dist(p.c[s as usize], bg);
            assert!(d(Slot::Raised) < d(Slot::Band), "{}", p.id);
            assert!(d(Slot::Band) <= d(Slot::Hover), "{}", p.id);
            assert!(
                d(Slot::Hover) < d(Slot::Hilite),
                "{}: hover under selection",
                p.id
            );
            // Text reads on the ground and on the selection.
            let t = p.c[Slot::Text as usize];
            assert!(dist(t, bg) > 3 * d(Slot::Hilite), "{}", p.id);
            assert!(
                dist(p.c[Slot::Muted as usize], p.c[Slot::Hilite as usize]) > 1500,
                "{}",
                p.id
            );
            // Light themes have a light ground.
            let lum = |c: Rgb| u32::from(c.0) + u32::from(c.1) + u32::from(c.2);
            assert_eq!(lum(bg) > 384, !p.dark, "{}", p.id);
        }
    }

    #[test]
    fn the_terminal_theme_uses_ansi_colours_and_modifiers_only() {
        scoped(Theme::Terminal, || {
            for r in ALL {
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
                    assert!(
                        !st.add_modifier.contains(Modifier::REVERSED)
                            || [BG, RAISED, BAND, HILITE, HOVER].contains(&r),
                        "{r:?}"
                    );
                }
            }
            assert_eq!(ACCENT.fg().fg, Some(Color::Cyan));
            assert!(MUTED.fg().add_modifier.contains(Modifier::DIM));
            assert_eq!(HILITE.bg_style(), Style::new(), "no fill, no white block");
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

    const DARK: Rgb = Rgb(0x0d, 0x11, 0x17);
    const LIGHT: Rgb = Rgb(0xfa, 0xf8, 0xf5);

    #[test]
    fn the_reply_of_osc_11_is_read_in_every_form_terminals_send_it() {
        let want = Some(Rgb(0x0d, 0x11, 0x17));
        assert_eq!(parse_ground("\x1b]11;rgb:0d0d/1111/1717\x07"), want);
        assert_eq!(parse_ground("\x1b]11;rgb:0d/11/17\x1b\\"), want);
        // Behind the reply the answer to DA1 may come in the same read.
        assert_eq!(
            parse_ground("\x1b]11;rgb:0d0d/1111/1717\x07\x1b[?62;4c"),
            want
        );
        assert_eq!(
            parse_ground("\x1b]11;rgb:ffff/ffff/ffff\x07"),
            Some(Rgb(255, 255, 255))
        );
        assert_eq!(
            parse_ground("\x1b[?62;4c"),
            None,
            "DA1 alone: no OSC 11 support"
        );
        assert_eq!(parse_ground("\x1b]11;rgb:zz/00/00\x07"), None);
        assert_eq!(parse_ground("\x1b]11;rgb:00/00\x07"), None);
        assert_eq!(parse_ground(""), None);
    }

    #[test]
    fn terminal_surfaces_are_the_reported_ground_lifted_in_the_order_of_the_rgb_themes() {
        for (bg, light) in [(DARK, false), (LIGHT, true)] {
            let at = |s| surface_in(Mode::True, Some(bg), s).unwrap();
            let d = |s| dist(at(s), bg);
            assert!(d(Slot::Raised) < d(Slot::Band), "{bg:?}");
            assert!(d(Slot::Band) <= d(Slot::Hover), "{bg:?}");
            assert!(d(Slot::Hover) < d(Slot::Hilite), "{bg:?}");
            // Clearly there (at least 8 levels a channel), and only a step: lighter on a dark
            // ground, darker on a light one.
            for s in [Slot::Raised, Slot::Band, Slot::Hover, Slot::Hilite] {
                let c = at(s);
                for (a, b) in [(c.0, bg.0), (c.1, bg.1), (c.2, bg.2)] {
                    assert!(a.abs_diff(b) >= 8 && a.abs_diff(b) < 50, "{s:?} {c:?}");
                    assert_eq!(a > b, !light, "{s:?} {c:?}");
                }
            }
        }
        for s in [Slot::Bg, Slot::Text, Slot::Accent] {
            assert_eq!(surface_in(Mode::True, Some(DARK), s), None, "{s:?}");
        }
    }

    #[test]
    fn terminal_has_no_fill_without_a_reported_ground_and_none_in_16_colours() {
        assert_eq!(surface_in(Mode::True, None, Slot::Raised), None);
        assert_eq!(surface_in(Mode::Palette256, None, Slot::Raised), None);
        assert_eq!(surface_in(Mode::Ansi16, Some(DARK), Slot::Raised), None);
        scoped(Theme::Terminal, || {
            with_reported_bg(None, || {
                assert!(!Theme::Terminal.has_surfaces());
                assert_eq!(RAISED.bg_style(), Style::new());
                assert_eq!(RAISED.bg_color(), Color::Reset);
            });
            with_reported_bg(Some(DARK), || {
                assert!(Theme::Terminal.has_surfaces());
                assert_ne!(RAISED.bg_color(), Color::Reset);
                assert_ne!(RAISED.bg_style().bg, BG.bg_style().bg);
                assert_eq!(
                    BG.bg_style(),
                    Style::new(),
                    "the ground stays the terminal's"
                );
                assert_eq!(TEXT.on(RAISED).bg, RAISED.bg_style().bg);
            });
        });
    }

    #[test]
    fn a_selected_row_keeps_the_colours_of_its_spans() {
        use ratatui::text::Span;
        for t in [Theme::Terminal, Theme::Cyberpunk] {
            scoped(t, || {
                let line = lift(Line::from(vec![
                    Span::styled("●", OK.fg()),
                    Span::raw(" x"),
                ]));
                assert_eq!(
                    line.spans[0].style,
                    OK.fg(),
                    "{t:?}: the dot keeps its colour"
                );
                assert!(!line.style.add_modifier.contains(Modifier::REVERSED));
            });
        }
    }
}
