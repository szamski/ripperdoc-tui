//! Links in the transcript: `path:line` (opens in VS Code), `http(s)` URLs and thread ids. They are
//! found in the cells a frame has drawn (so tool calls, diffs and messages all count, whatever
//! drew them) and made clickable twice: as OSC 8 hyperlinks for the terminal, and as areas the TUI
//! itself opens on a click (the TUI has the mouse, and a terminal may not forward the click).
//!
//! OSC 8 goes through ratatui's buffer as the symbol of each linked cell: the escape sequences, the
//! character, the closing sequence, with `CellDiffOption::ForcedWidth` so the width the diff counts
//! is the one the cell really has. A cell that is not redrawn keeps its link, and one that is
//! redrawn brings its own.

use ratatui::{
    buffer::{Buffer, CellDiffOption},
    layout::Rect,
};
use std::{
    num::NonZeroU16,
    path::{Component, Path, PathBuf},
};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Target {
    /// `http(s)` URL, or the `vscode://file/…` URL of a path that exists.
    Url(String),
    /// A thread (its key), opened inside the TUI.
    Thread(String),
}

/// A link found on a row: its first column (relative to the row), its width and where it goes.
pub(super) type Found = (usize, usize, Target);

/// What `detect` needs to know about the world.
pub(super) struct Ctx<'a> {
    /// The folder relative paths are of; `None` for a thread on another machine (its files are not
    /// here).
    pub cwd: Option<&'a Path>,
    pub home: Option<&'a Path>,
    pub exists: &'a dyn Fn(&Path) -> bool,
    /// The key of the one thread an id (or a prefix of 8 characters or more) names.
    pub thread: &'a dyn Fn(&str) -> Option<String>,
}

/// Characters that end a word for the purposes of finding links.
fn is_sep(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '\u{2502}')
}

fn path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '@' | '%' | '+' | '=' | '.' | '~' | '/' | '-')
}

/// The links of one row of cells (one `char` per cell).
pub(super) fn detect(row: &[char], cx: &Ctx) -> Vec<Found> {
    let mut out = vec![];
    let mut i = 0;
    while i < row.len() {
        if is_sep(row[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < row.len() && !is_sep(row[i]) {
            i += 1;
        }
        let word: String = row[start..i].iter().collect();
        if let Some((from, len, t)) = word_link(&word, cx) {
            out.push((start + from, len, t));
        }
    }
    out
}

/// A link inside one word: where (in chars) it starts and how long it is.
fn word_link(word: &str, cx: &Ctx) -> Option<Found> {
    let chars: Vec<char> = word.chars().collect();
    // A URL anywhere in the word (`[text](https://…)` has one in the middle).
    let at = ["https://", "http://"]
        .iter()
        .filter_map(|s| word.find(s))
        .min()
        .map(|b| word[..b].chars().count());
    if let Some(from) = at {
        let mut end = chars.len();
        while end > from {
            let c = chars[end - 1];
            let open = match c {
                ')' => Some('('),
                ']' => Some('['),
                '}' => Some('{'),
                _ => None,
            };
            // A closing bracket belongs to the URL when it has its opener inside it.
            let balanced = open.is_some_and(|o| {
                chars[from..end].iter().filter(|x| **x == o).count()
                    >= chars[from..end].iter().filter(|x| **x == c).count()
            });
            if matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '*') || (open.is_some() && !balanced)
            {
                end -= 1;
            } else {
                break;
            }
        }
        let url: String = chars[from..end].iter().collect();
        let host = url.split_once("://")?.1;
        return host
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric)
            .then(|| {
                let w: usize = chars[from..end]
                    .iter()
                    .map(|c| UnicodeWidthStr::width(c.to_string().as_str()))
                    .sum();
                (from, w, Target::Url(clean_uri(&url)))
            });
    }
    // Brackets and emphasis around a path or an id are not part of it.
    let lead = chars
        .iter()
        .take_while(|c| matches!(c, '(' | '[' | '{' | '*'))
        .count();
    let mut end = chars.len();
    while end > lead
        && matches!(
            chars[end - 1],
            ')' | ']' | '}' | '*' | ',' | ';' | '.' | '!' | '?' | ':'
        )
    {
        end -= 1;
    }
    if end <= lead {
        return None;
    }
    let tok: String = chars[lead..end].iter().collect();
    let width = UnicodeWidthStr::width(tok.as_str());
    let t = path_target(&tok, cx).or_else(|| thread_target(&tok, cx))?;
    Some((lead, width, t))
}

fn thread_target(tok: &str, cx: &Ctx) -> Option<Target> {
    (tok.len() >= 8 && tok.len() <= 36 && tok.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        .then(|| (cx.thread)(&tok.to_ascii_lowercase()))
        .flatten()
        .map(Target::Thread)
}

/// `path`, `path:12` or `path:12:5` for a file or folder that exists: its VS Code URL.
fn path_target(tok: &str, cx: &Ctx) -> Option<Target> {
    let cwd = cx.cwd?;
    let (path, pos) = split_pos(tok);
    if path.is_empty() || !path.chars().all(path_char) || path.contains("//") {
        return None;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').filter(|(n, e)| {
        !n.is_empty() && (1..=8).contains(&e.len()) && e.chars().all(char::is_alphanumeric)
    });
    // Something that is not clearly a path (`and/or`, `1.5`) has to be a file that exists.
    if !path.contains('/') && ext.is_none() {
        return None;
    }
    if !path.chars().any(char::is_alphabetic) {
        return None;
    }
    // `a/` and `b/` are the sides of a diff header.
    let tries = [Some(path), path.strip_prefix("a/"), path.strip_prefix("b/")];
    for p in tries.into_iter().flatten() {
        let full = resolve(p, cwd, cx.home)?;
        if (cx.exists)(&full) {
            let abs = full.to_str()?;
            let mut url = format!("vscode://file{}", encode_path(abs));
            if let Some((l, c)) = pos
                && !full.is_dir()
            {
                url.push_str(&format!(":{l}"));
                if let Some(c) = c {
                    url.push_str(&format!(":{c}"));
                }
            }
            return Some(Target::Url(url));
        }
    }
    None
}

/// `file.rs:12:5` as (`file.rs`, line, column).
fn split_pos(tok: &str) -> (&str, Option<(u32, Option<u32>)>) {
    let num = |s: &str| {
        (!s.is_empty() && s.len() <= 7)
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    if let Some((rest, last)) = tok.rsplit_once(':')
        && let Some(n) = num(last)
    {
        if let Some((path, line)) = rest.rsplit_once(':')
            && let Some(l) = num(line)
        {
            return (path, Some((l, Some(n))));
        }
        return (rest, Some((n, None)));
    }
    (tok, None)
}

/// An absolute, tidy path for `p` (relative to `cwd`, or `~` the home).
fn resolve(p: &str, cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let joined = if let Some(rest) = p.strip_prefix("~/") {
        home?.join(rest)
    } else if p == "~" {
        home?.to_path_buf()
    } else if p.starts_with('/') {
        PathBuf::from(p)
    } else {
        cwd.join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out.is_absolute().then_some(out)
}

/// A path as the path part of a URL: everything but the unreserved characters and `/` encoded.
fn encode_path(p: &str) -> String {
    let mut s = String::new();
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// A URI that can sit in an OSC 8 sequence: printable ASCII only (anything else, a control
/// character that would end the sequence included, is percent-encoded), and no `;`.
pub(super) fn clean_uri(u: &str) -> String {
    let mut s = String::new();
    for b in u.bytes() {
        if (0x21..0x7f).contains(&b) && b != b';' {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// Only these are ever opened or linked: a transcript is written by an agent.
pub(super) fn allowed(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("vscode://file/")
}

/// The symbol of a linked cell: `symbol` between the opening and the closing OSC 8.
pub(super) fn wrap(symbol: &str, url: &str, id: &str) -> String {
    format!("\x1b]8;id={id};{url}\x1b\\{symbol}\x1b]8;;\x1b\\")
}

/// Links `w` cells from (`x`, `y`) to `url`. The same `id` joins separate rows into one link.
pub(super) fn apply(buf: &mut Buffer, x: u16, y: u16, w: u16, url: &str) {
    if !allowed(url) {
        return;
    }
    let area = buf.area;
    let id = id_of(url, y);
    let mut skip = 0;
    for cx in x..x.saturating_add(w).min(area.right()) {
        if y < area.y || y >= area.bottom() || cx < area.x {
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let cell = &mut buf[(cx, y)];
        let width = cell.symbol().width().max(1);
        skip = width - 1;
        let sym = wrap(cell.symbol(), url, &id);
        cell.set_symbol(&sym);
        cell.set_diff_option(CellDiffOption::ForcedWidth(
            NonZeroU16::new(width as u16).unwrap_or(NonZeroU16::MIN),
        ));
    }
}

/// A stable id for a link on a row: the same cells give the same symbols, so an unchanged link is
/// not sent again.
fn id_of(url: &str, y: u16) -> String {
    let h = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{h:x}{y}")
}

/// The cells of `area` that a link covers, as screen rectangles (for hit-testing), with their
/// targets.
pub(super) fn scan(buf: &Buffer, area: Rect, cx: &Ctx, max: usize) -> Vec<(Rect, Target)> {
    let area = area.intersection(buf.area);
    let mut out = vec![];
    for y in area.y..area.bottom() {
        let row: Vec<char> = (area.x..area.right())
            .map(|x| buf[(x, y)].symbol().chars().next().unwrap_or(' '))
            .collect();
        for (from, w, t) in detect(&row, cx) {
            out.push((Rect::new(area.x + from as u16, y, w as u16, 1), t));
            if out.len() >= max {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx<'a>(
        exists: &'a dyn Fn(&Path) -> bool,
        thread: &'a dyn Fn(&str) -> Option<String>,
    ) -> Ctx<'a> {
        Ctx {
            cwd: Some(Path::new("/w/proj")),
            home: Some(Path::new("/home/me")),
            exists,
            thread,
        }
    }

    fn find(s: &str) -> Vec<(String, Target)> {
        let row: Vec<char> = s.chars().collect();
        let exists = |p: &Path| {
            matches!(
                p.to_str().unwrap(),
                "/w/proj/src/main.rs" | "/home/me/a b.txt" | "/w/proj/Cargo.toml" | "/w/proj/src"
            )
        };
        let thread = |t: &str| {
            "3f2a1b9c-aaaa-bbbb-cccc-000000000000"
                .starts_with(t)
                .then(|| "3f2a1b9c-aaaa-bbbb-cccc-000000000000".to_string())
        };
        detect(&row, &cx(&exists, &thread))
            .into_iter()
            .map(|(a, w, t)| (row[a..a + w].iter().collect(), t))
            .collect()
    }

    fn url(s: &str) -> Target {
        Target::Url(s.into())
    }

    #[test]
    fn paths_with_a_line_open_in_vs_code() {
        assert_eq!(
            find("edited src/main.rs:42:7 just now"),
            [(
                "src/main.rs:42:7".into(),
                url("vscode://file/w/proj/src/main.rs:42:7")
            )]
        );
        assert_eq!(
            find("see (src/main.rs:9)."),
            [(
                "src/main.rs:9".into(),
                url("vscode://file/w/proj/src/main.rs:9")
            )]
        );
        // A bare file name that exists; a folder takes no line.
        assert_eq!(
            find("Cargo.toml src"),
            [("Cargo.toml".into(), url("vscode://file/w/proj/Cargo.toml"))]
        );
        assert_eq!(
            find("src/"),
            [("src/".into(), url("vscode://file/w/proj/src"))]
        );
        // `~` and diff sides.
        assert_eq!(
            find("~/a b.txt"),
            [] as [(String, Target); 0],
            "a space ends a word"
        );
        assert_eq!(
            find("b/src/main.rs"),
            [(
                "b/src/main.rs".into(),
                url("vscode://file/w/proj/src/main.rs")
            )]
        );
        assert_eq!(
            find("../proj/src/main.rs:3"),
            [(
                "../proj/src/main.rs:3".into(),
                url("vscode://file/w/proj/src/main.rs:3")
            )]
        );
    }

    #[test]
    fn what_is_not_a_file_is_not_linked() {
        for s in [
            "and/or",
            "1.5",
            "nothing.rs",
            "v1.2.3",
            "a:b",
            "12:30",
            "//",
            "src/missing.rs:3",
        ] {
            assert!(find(s).is_empty(), "{s}: {:?}", find(s));
        }
    }

    #[test]
    fn a_thread_on_another_machine_has_no_file_links() {
        let row: Vec<char> = "src/main.rs".chars().collect();
        let t = |_: &str| None;
        let e = |_: &Path| true;
        let c = Ctx {
            cwd: None,
            home: None,
            exists: &e,
            thread: &t,
        };
        assert!(detect(&row, &c).is_empty());
    }

    #[test]
    fn urls_lose_their_trailing_punctuation_and_keep_balanced_brackets() {
        assert_eq!(
            find("PR https://github.com/o/r/pull/12, merged"),
            [(
                "https://github.com/o/r/pull/12".into(),
                url("https://github.com/o/r/pull/12")
            )]
        );
        assert_eq!(
            find("[docs](https://x.org/a_(b)) ok"),
            [("https://x.org/a_(b)".into(), url("https://x.org/a_(b)"))]
        );
        assert_eq!(
            find("(see https://x.org/y)."),
            [("https://x.org/y".into(), url("https://x.org/y"))]
        );
        assert!(find("https://").is_empty());
    }

    #[test]
    fn a_unique_thread_id_is_a_link() {
        let want = Target::Thread("3f2a1b9c-aaaa-bbbb-cccc-000000000000".into());
        assert_eq!(
            find("thread 3f2a1b9c finished"),
            [("3f2a1b9c".into(), want.clone())]
        );
        assert_eq!(
            find("3f2a1b9c-aaaa-bbbb-cccc-000000000000"),
            [("3f2a1b9c-aaaa-bbbb-cccc-000000000000".into(), want)]
        );
        // Too short, or not a thread.
        assert!(find("3f2a1b9").is_empty() && find("deadbeef").is_empty());
    }

    #[test]
    fn a_uri_cannot_end_the_sequence_it_sits_in() {
        let u = clean_uri("https://x.org/a\x1b\\b\x07c d;e\u{e9}");
        assert!(
            u.is_ascii() && !u.contains(['\x1b', '\x07', ' ', ';']),
            "{u}"
        );
        assert_eq!(u, "https://x.org/a%1B\\b%07c%20d%3Be%C3%A9");
        assert!(allowed("https://x.org") && allowed("vscode://file/a:1"));
        assert!(!allowed("file:///etc/passwd") && !allowed("ssh://h") && !allowed("javascript:1"));
        assert_eq!(encode_path("/a b/é.rs"), "/a%20b/%C3%A9.rs");
    }

    #[test]
    fn osc_8_is_in_the_symbol_and_the_width_stays() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, 1));
        buf.set_string(0, 0, "ab\u{3042}d", ratatui::style::Style::new());
        apply(&mut buf, 1, 0, 3, "https://x.org/");
        let plain: String = (0..8).map(|x| buf[(x, 0)].symbol().to_string()).collect();
        assert!(plain.contains("\x1b]8;id="), "{plain:?}");
        // The first cell is untouched; the linked ones carry the sequences around themselves.
        assert_eq!(buf[(0, 0)].symbol(), "a");
        let b = buf[(1, 0)].symbol();
        assert!(
            b.starts_with("\x1b]8;id=") && b.contains(";https://x.org/\x1b\\b\x1b]8;;\x1b\\"),
            "{b:?}"
        );
        // The double-width char counts two, and its hidden second cell is left alone.
        let wide = &buf[(2, 0)];
        assert!(matches!(
            wide.diff_option,
            CellDiffOption::ForcedWidth(w) if w.get() == 2
        ));
        assert_eq!(buf[(3, 0)].symbol(), " ");
        // A forbidden scheme links nothing.
        let mut buf = Buffer::with_lines(["ab"]);
        apply(&mut buf, 0, 0, 2, "file:///etc/passwd");
        assert_eq!(buf[(0, 0)].symbol(), "a");
    }
}
