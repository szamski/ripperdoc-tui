//! Every icon of the TUI in one table, in three sets: `nerd` (Nerd Font glyphs), `unicode` (the
//! default, plain Unicode symbols) and `ascii`. An icon always takes its declared width, in every
//! set, so a layout does not shift when the set changes (`icon` pads to it).

use std::sync::{
    OnceLock,
    atomic::{AtomicU8, Ordering},
};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Set {
    Nerd,
    Unicode,
    Ascii,
}

impl Set {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "nerd" => Some(Self::Nerd),
            "unicode" => Some(Self::Unicode),
            "ascii" => Some(Self::Ascii),
            _ => None,
        }
    }
}

/// The whole set of the design; an icon nothing draws yet costs nothing.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Prompt,
    Branch,
    Agent,
    Subagent,
    Tool,
    ToolGroup,
    Bullet,
    Rail,
    /// The bar at the left of the user's message: a thick left edge (`▍`).
    Mark,
    File,
    Dir,
    Check,
    Cross,
    Idle,
    Running,
    Approval,
    Failed,
    Tokens,
    Queue,
    Paused,
    Select,
    /// A collapsed summary line (Grok Build `glyphs::chevron`).
    Chevron,
    /// An expanded one (`glyphs::chevron_down`).
    ChevronDown,
    /// The energy estimate: a lightning bolt.
    Energy,
    /// A machine in the where-chips and the host tags: `◇`.
    Host,
    /// The folder of the where-chips: `▸`.
    Folder,
    /// The `▾` of a chip that opens a popover.
    Caret,
}

#[cfg(test)]
const ALL: [Icon; 27] = [
    Icon::Prompt,
    Icon::Branch,
    Icon::Agent,
    Icon::Subagent,
    Icon::Tool,
    Icon::ToolGroup,
    Icon::Bullet,
    Icon::Rail,
    Icon::Mark,
    Icon::File,
    Icon::Dir,
    Icon::Check,
    Icon::Cross,
    Icon::Idle,
    Icon::Running,
    Icon::Approval,
    Icon::Failed,
    Icon::Tokens,
    Icon::Queue,
    Icon::Paused,
    Icon::Select,
    Icon::Chevron,
    Icon::ChevronDown,
    Icon::Energy,
    Icon::Host,
    Icon::Folder,
    Icon::Caret,
];

/// `(nerd, unicode, ascii, width)`. Every variant must be at most `width` columns wide (a test
/// checks it); the rest is padded.
fn def(i: Icon) -> (&'static str, &'static str, &'static str, usize) {
    match i {
        Icon::Prompt => ("❯", "❯", ">", 1),
        Icon::Branch => ("\u{e0a0}", "⎇", "~", 1),
        Icon::Agent => ("\u{f2db}", "◉", "@", 1),
        Icon::Subagent => ("\u{f24d}", "⧉", "#", 1),
        Icon::Tool => ("\u{f0ad}", "⏺", "*", 1),
        Icon::ToolGroup => ("\u{f085}", "◈", "+", 1),
        Icon::Bullet => ("\u{f111}", "◆", "*", 1),
        Icon::Rail => ("┃", "┃", "|", 1),
        Icon::Mark => ("▍", "▍", "|", 1),
        Icon::File => ("\u{f15b}", "▤", "f", 1),
        Icon::Dir => ("\u{f07b}", "▣", "d", 1),
        Icon::Check => ("\u{f00c}", "✓", "v", 1),
        Icon::Cross => ("\u{f00d}", "✕", "x", 1),
        Icon::Idle => ("\u{f111}", "●", "o", 1),
        Icon::Running => ("\u{f192}", "◉", "*", 1),
        Icon::Approval => ("\u{f071}", "◆", "!", 1),
        Icon::Failed => ("\u{f00d}", "✕", "x", 1),
        Icon::Tokens => ("\u{f063}", "↓", "v", 1),
        Icon::Queue => ("\u{f0c9}", "≡", "=", 1),
        Icon::Paused => ("\u{f04c}", "‖", "=", 1),
        Icon::Select => ("❯", "❯", ">", 1),
        Icon::Chevron => ("\u{f054}", "›", ">", 1),
        Icon::ChevronDown => ("\u{f078}", "⌄", "v", 1),
        // `↯` is one column in every terminal font; `⚡` is an emoji that takes two in some.
        Icon::Energy => ("\u{f0e7}", "↯", "~", 1),
        Icon::Host => ("\u{f233}", "◇", "@", 1),
        Icon::Folder => ("\u{f07b}", "▸", ">", 1),
        Icon::Caret => ("\u{f0d7}", "▾", "v", 1),
    }
}

/// The set the config chose; 0 unset, then `Set` + 1.
static SET: AtomicU8 = AtomicU8::new(0);

/// `RIP_ICONS` beats the setting.
fn from_env() -> Option<Set> {
    static ENV: OnceLock<Option<Set>> = OnceLock::new();
    *ENV.get_or_init(|| std::env::var("RIP_ICONS").ok().and_then(|v| Set::parse(&v)))
}

pub fn set() -> Set {
    from_env().unwrap_or(match SET.load(Ordering::Relaxed) {
        1 => Set::Nerd,
        3 => Set::Ascii,
        _ => Set::Unicode,
    })
}

/// The setting `icons`: `nerd`, `unicode` or `ascii` (anything else leaves the default).
pub fn choose(v: &str) {
    SET.store(
        match Set::parse(v) {
            Some(Set::Nerd) => 1,
            Some(Set::Ascii) => 3,
            _ => 2,
        },
        Ordering::Relaxed,
    );
}

/// `i` in `set`, padded to the icon's width.
pub fn glyph(i: Icon, set: Set) -> String {
    let (n, u, a, w) = def(i);
    let g = match set {
        Set::Nerd => n,
        Set::Unicode => u,
        Set::Ascii => a,
    };
    format!("{g}{}", " ".repeat(w.saturating_sub(g.width())))
}

pub fn icon(i: Icon) -> String {
    glyph(i, set())
}

/// The frames of the work spinner; one column in every set.
pub fn spinner(tick: u64) -> &'static str {
    // Grok Build `glyphs::braille_spinner_frames`.
    const BRAILLE: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
    match set() {
        Set::Ascii => ASCII[tick as usize / 2 % ASCII.len()],
        _ => BRAILLE[tick as usize % BRAILLE.len()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_has_its_declared_width_in_every_set() {
        for i in ALL {
            let (n, u, a, w) = def(i);
            for (s, raw) in [(Set::Nerd, n), (Set::Unicode, u), (Set::Ascii, a)] {
                assert!(raw.width() <= w, "{i:?} {s:?} {raw:?} is wider than {w}");
                assert_eq!(glyph(i, s).width(), w, "{i:?} {s:?}");
            }
        }
    }

    #[test]
    fn the_sets_are_told_apart_and_the_default_is_unicode() {
        assert_eq!(glyph(Icon::Branch, Set::Unicode), "⎇");
        assert_eq!(glyph(Icon::Branch, Set::Ascii), "~");
        assert_ne!(
            glyph(Icon::Branch, Set::Nerd),
            glyph(Icon::Branch, Set::Unicode)
        );
        assert_eq!(Set::parse("nerd"), Some(Set::Nerd));
        assert_eq!(Set::parse("emoji"), None);
        assert!(spinner(0).width() == 1 && spinner(7).width() == 1);
    }
}
