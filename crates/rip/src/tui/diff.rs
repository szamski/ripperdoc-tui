//! The diff view (`/diff` or F3 in a thread): what the thread changed in its working tree, from
//! ripd's snapshots (`snapshots.list`, `snapshots.diff`, `snapshots.restore`). It opens on
//! everything since the thread's first snapshot; ←/→ walk the turns one by one, `u` puts the files
//! back to how they were before the turn shown (after a yes). Added and removed lines are tinted
//! and signed, a file is a header that folds, long lines wrap (the `↳` marks a continuation), so
//! nothing is cut off at 45 columns.
//!
//! The rows are Grok Build's diff block (Apache-2.0; `xai-grok-pager/src/scrollback/blocks/tool/
//! edit.rs` `render_diff_hunks_core`, `gutter_layout`, `render_gutter`, `hunk_gap_lines`): a
//! line-number gutter (the new file's number, the old one on a removed line), the background of a
//! changed line from the content on, `… N unchanged lines` where hunks leave a gap. The `@@`
//! headers of git become those separators. Not ported: syntax colours (no highlighter here) and
//! Grok's per-hunk selection.

use super::{
    Hit, Overlay, Screen, theme as th,
    ui::{clip, wrap},
    viewer::{key_hints, margin},
};
use crate::find::restore_notes;
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};
use rip_proto::{SnapshotDiff, SnapshotEntry, SnapshotRestored};
use serde_json::json;
use std::{cell::RefCell, collections::HashSet};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What a click in the view does (the keys, see `App::diff_act`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Close,
    Prev,
    Next,
    Yes,
    No,
    /// The header of file `n`: selects it and folds or unfolds it.
    File(usize),
    /// `⋯ N more lines` under the first lines of file `n`: shows all of it.
    More(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Add,
    Del,
    Ctx,
    Hunk,
    Meta,
}

struct File {
    path: String,
    /// `A`, `M` or `D`.
    status: char,
    add: usize,
    del: usize,
    /// Past the header lines of git's diff: the first `@@` was seen.
    body: bool,
    lines: Vec<Row>,
    /// Where the next line of the new file is, and of the old one (the counters of the walk).
    next: (usize, usize),
}

/// A new file shows this many lines before `⋯ N more lines`.
const PREVIEW: usize = 5;

impl File {
    /// A new file with more lines than its preview shows.
    fn long(&self) -> bool {
        self.status == 'A' && self.lines.len() > PREVIEW + 1
    }
}

/// A line of a file's diff. `num` is the line number the gutter shows: the new file's, the old
/// one's on a removed line; on a `Hunk` it is the count of unchanged lines before it (the text is
/// the function git names).
struct Row {
    kind: Kind,
    text: String,
    num: usize,
}

/// One screen of diff: the files of the turn (or of all of them), as parsed.
#[derive(Default)]
struct Page {
    files: Vec<File>,
    /// ripd cut the diff (1 MiB); the files past the cut have a header and no lines.
    cut: bool,
    /// What replaces the files when there is nothing to show.
    empty: String,
}

/// A question waiting for a yes.
struct Ask {
    text: String,
    /// The yes overwrites files that were changed outside the agent.
    force: bool,
}

pub struct Diff {
    thread: String,
    /// The turns that have a snapshot, oldest first. The view shows all of them (`sel` 0) or turn
    /// `turns[sel - 1]`.
    turns: Vec<u64>,
    sel: usize,
    page: Page,
    /// First visible row; the draw keeps it within the rows.
    pub(super) scroll: usize,
    /// The selected file, and whether the next draw scrolls to its header.
    cursor: usize,
    jump: bool,
    folded: HashSet<usize>,
    /// The new files shown in full; the others show their first lines (`PREVIEW`).
    full: HashSet<usize>,
    ask: Option<Ask>,
    /// What the last restore said, below the diff.
    note: Vec<String>,
    /// Height of the body at the last draw, for paging.
    view_h: usize,
    /// The rows at one width, until a fold or a new page changes them.
    rows: Option<Built>,
}

/// The rows of a page at one width, the row of each file's header, and the `⋯ N more lines` rows
/// with their file.
type Built = (usize, Vec<Line<'static>>, Vec<usize>, Vec<(usize, usize)>);

impl Diff {
    fn new(thread: String, entries: &[SnapshotEntry]) -> Self {
        let mut turns: Vec<u64> = entries
            .iter()
            .filter(|e| e.kind == "turn")
            .filter_map(|e| e.turn)
            .collect();
        turns.sort_unstable();
        turns.dedup();
        Self {
            thread,
            turns,
            sel: 0,
            page: Page::default(),
            scroll: 0,
            cursor: 0,
            jump: false,
            folded: HashSet::new(),
            full: HashSet::new(),
            ask: None,
            note: vec![],
            view_h: 10,
            rows: None,
        }
    }

    /// The turn on screen; 0 for all of them.
    fn turn(&self) -> u64 {
        self.sel.checked_sub(1).map_or(0, |i| self.turns[i])
    }

    /// Moves the selection, all turns first, wrapping around.
    fn step(&mut self, dir: i64) {
        let n = self.turns.len() as i64 + 1;
        self.sel = (self.sel as i64 + dir).rem_euclid(n) as usize;
        self.note.clear();
    }

    /// The wheel and touch drags.
    pub(super) fn wheel(&mut self, up: bool, by: usize) {
        self.scroll = if up {
            self.scroll.saturating_sub(by)
        } else {
            self.scroll.saturating_add(by)
        };
    }
}

// ---- parsing ---------------------------------------------------------------------------------

/// Text that is safe to put in a terminal cell: tabs become spaces, other control characters (an
/// escape sequence in a file the agent wrote) a dot.
pub(crate) fn clean(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '\t' => vec![' '; 4],
            c if c.is_control() => vec!['·'],
            c => vec![c],
        })
        .collect()
}

/// `p` of the `a/p b/p` that follows `diff --git `; the line itself when it is not that (git quotes
/// odd names).
fn path_of(rest: &str) -> String {
    let m = rest.len().saturating_sub(5) / 2;
    match (rest.get(2..2 + m), rest.get(2 + m..)) {
        (Some(p), Some(tail)) if rest.starts_with("a/") && tail == format!(" b/{p}") => clean(p),
        _ => clean(rest),
    }
}

/// `(old start, new start, section)` of a `@@ -a,b +c,d @@ section` line; zeros when it is not one.
fn hunk_start(line: &str) -> (usize, usize, &str) {
    let rest = line.trim_start_matches('@').trim_start();
    let (spans, section) = rest.split_once("@@").unwrap_or((rest, ""));
    let num = |sign: char| {
        spans
            .split_whitespace()
            .find_map(|t| t.strip_prefix(sign))
            .and_then(|t| t.split(',').next()?.parse().ok())
            .unwrap_or(0)
    };
    (num('-'), num('+'), section.trim())
}

fn parse(d: &SnapshotDiff) -> Page {
    let mut files: Vec<File> = vec![];
    for line in d.diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.push(File {
                path: path_of(rest),
                status: 'M',
                add: 0,
                del: 0,
                body: false,
                lines: vec![],
                next: (1, 1),
            });
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if !f.body {
            if line.starts_with("@@") {
                f.body = true;
            } else if line.starts_with("new file mode") {
                f.status = 'A';
                continue;
            } else if line.starts_with("deleted file mode") {
                f.status = 'D';
                continue;
            } else if line.starts_with("Binary files")
                || line.starts_with("old mode")
                || line.starts_with("new mode")
            {
                f.lines.push(Row {
                    kind: Kind::Meta,
                    text: clean(line),
                    num: 0,
                });
                continue;
            } else {
                // index, ---, +++, similarity: nothing the header does not say.
                continue;
            }
        }
        if line.starts_with("@@") {
            // `@@ -a,b +c,d @@ section`: where the hunk starts, and so how much it skips.
            let (old_at, new_at, section) = hunk_start(line);
            let gap = if new_at == 0 {
                0
            } else {
                new_at.saturating_sub(f.next.0)
            };
            f.next = (new_at.max(1), old_at.max(1));
            if gap > 0 {
                f.lines.push(Row {
                    kind: Kind::Hunk,
                    text: clean(section),
                    num: gap,
                });
            }
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (Kind::Add, &line[1..]),
            Some(b'-') => (Kind::Del, &line[1..]),
            Some(b'\\') => (Kind::Meta, line),
            Some(b' ') => (Kind::Ctx, &line[1..]),
            _ => (Kind::Ctx, line),
        };
        let num = match kind {
            Kind::Add => {
                f.add += 1;
                f.next.0 += 1;
                f.next.0 - 1
            }
            Kind::Del => {
                f.del += 1;
                f.next.1 += 1;
                f.next.1 - 1
            }
            Kind::Ctx => {
                f.next.0 += 1;
                f.next.1 += 1;
                f.next.0 - 1
            }
            _ => 0,
        };
        f.lines.push(Row {
            kind,
            text: clean(text),
            num,
        });
    }
    // A cut diff still lists every file.
    for sf in d.files.iter().filter(|_| d.truncated) {
        if !files.iter().any(|f| f.path == clean(&sf.path)) {
            files.push(File {
                path: clean(&sf.path),
                status: sf.status.chars().next().unwrap_or('M'),
                add: 0,
                del: 0,
                body: false,
                lines: vec![],
                next: (1, 1),
            });
        }
    }
    Page {
        files,
        cut: d.truncated,
        empty: "no changes".into(),
    }
}

// ---- rows ------------------------------------------------------------------------------------

/// `text` in rows of at most `w` columns.
pub(crate) fn fold(text: &str, w: usize) -> Vec<String> {
    let (mut rows, mut cur, mut used) = (vec![], String::new(), 0);
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w && used > 0 {
            rows.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push(c);
        used += cw;
    }
    rows.push(cur);
    rows
}

/// The end of `s` in `w` columns, `…` in front when it had to give way.
pub(crate) fn clip_left(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let mut tail: Vec<char> = vec![];
    let mut n = 1;
    for c in s.chars().rev() {
        let cw = c.width().unwrap_or(0);
        if n + cw > w {
            break;
        }
        tail.push(c);
        n += cw;
    }
    format!("…{}", tail.into_iter().rev().collect::<String>())
}

fn status_color(s: char) -> th::Role {
    match s {
        'A' => th::OK,
        'D' => th::ERROR,
        _ => th::WARNING,
    }
}

fn header(f: &File, i: usize, d: &Diff, w: usize) -> Line<'static> {
    let on = d.cursor == i;
    let counts = if f.add + f.del == 0 {
        String::new()
    } else {
        format!(" +{} -{}", f.add, f.del)
    };
    let room = w.saturating_sub(6 + counts.width());
    let mut spans = vec![
        Span::styled(
            format!(" {} ", if d.folded.contains(&i) { "▸" } else { "▾" }),
            th::MUTED.fg(),
        ),
        Span::styled(format!("{} ", f.status), status_color(f.status).fg().bold()),
        Span::styled(
            clip_left(&f.path, room.max(1)),
            if on {
                th::ACCENT.fg().bold()
            } else {
                th::TEXT.fg()
            },
        ),
    ];
    let used: usize = spans.iter().map(Span::width).sum();
    spans.push(Span::raw(
        " ".repeat(w.saturating_sub(used + counts.width() + 1)),
    ));
    // A count of nothing is quiet.
    if !counts.is_empty() {
        let quiet = |n: usize, hot: th::Role| if n == 0 { th::MUTED } else { hot };
        spans.push(Span::styled(
            format!(" +{}", f.add),
            quiet(f.add, th::OK).fg(),
        ));
        spans.push(Span::styled(
            format!(" -{}", f.del),
            quiet(f.del, th::ERROR).fg(),
        ));
    }
    spans.push(Span::raw(" "));
    // A strip across the width, a notch lighter under the cursor.
    let line = Line::from(spans).style(th::RAISED.bg_style());
    if on { th::lift(line) } else { line }
}

/// The rows of one file's lines at width `w`: the gutter (the line number, then the sign; `↳` on a
/// continuation) and the text, a changed line tinted from the sign to the edge. No number where the
/// file has none (a diff built from a tool call that does not know where it is).
fn body_rows(f: &File, w: usize, rows: &mut Vec<Line<'static>>) {
    body_rows_n(f, w, rows, usize::MAX);
}

/// `body_rows` of the first `limit` lines of the file, and under them `⋯ N more lines` when there
/// are more (`true`: the last row is that one).
fn body_rows_n(f: &File, w: usize, rows: &mut Vec<Line<'static>>, limit: usize) -> bool {
    let most = f.lines.iter().map(|r| r.num).max().unwrap_or(0);
    let nw = if most == 0 { 0 } else { most.to_string().len() };
    // ` 12 + `: the number, the sign and a space; the text takes the rest.
    let room = w.saturating_sub(nw + 4).max(1);
    for r in f.lines.iter().take(limit) {
        if r.kind == Kind::Hunk {
            let n = r.num;
            // Without a count (a diff of a tool call: where the hunks lie is not known).
            let skip = match n {
                0 => "⋯".to_string(),
                n => format!("⋯ {n} unchanged line{}", if n == 1 { "" } else { "s" }),
            };
            let text = if r.text.is_empty() {
                skip
            } else {
                format!("{skip} · {}", r.text)
            };
            rows.push(Line::from(vec![
                Span::raw(" ".repeat(nw + 2)),
                Span::styled(clip(&text, w.saturating_sub(nw + 3)), th::MUTED.fg()),
            ]));
            continue;
        }
        // The design: grey numbers, the sign in the colour of the change, the text in the text
        // colour (context too), and the tint across the whole row of a change.
        let (sign, sign_style, line_style) = match r.kind {
            Kind::Add => ("+", th::OK.fg(), th::diff_line(true)),
            Kind::Del => ("-", th::ERROR.fg(), th::diff_line(false)),
            Kind::Meta => (" ", th::MUTED.fg(), th::MUTED.fg().italic()),
            _ => (" ", th::MUTED.fg(), th::TEXT.fg()),
        };
        let num_style = line_style.patch(th::MUTED.fg());
        let num = if r.num > 0 {
            format!(" {:>nw$} ", r.num)
        } else {
            " ".repeat(nw + 2)
        };
        for (n, part) in fold(&r.text, room).into_iter().enumerate() {
            let pad = room.saturating_sub(part.width());
            let (num, mark) = if n == 0 {
                (num.clone(), sign)
            } else {
                (" ".repeat(nw + 2), "↳")
            };
            rows.push(Line::from(vec![
                Span::styled(num, num_style),
                Span::styled(
                    mark,
                    if n == 0 {
                        line_style.patch(sign_style)
                    } else {
                        line_style.fg(th::DIM.color())
                    },
                ),
                Span::styled(format!(" {part}{}", " ".repeat(pad)), line_style),
            ]));
        }
    }
    let more = f.lines.len().saturating_sub(limit);
    if more > 0 {
        rows.push(Line::from(vec![
            Span::raw(" ".repeat(nw + 2)),
            Span::styled(
                format!("⋯ {more} more line{}", if more == 1 { "" } else { "s" }),
                th::MUTED.fg(),
            ),
        ]));
    }
    more > 0
}

/// Every row of the page at width `w`, and the row of each file's header. A row is the gutter (the
/// line number, then the sign; `↳` on a continuation) and the text; a changed line is tinted from
/// the sign to the edge. The last column stays free for the scroll arrows.
fn build(d: &Diff, w: usize) -> (Vec<Line<'static>>, Vec<usize>, Vec<(usize, usize)>) {
    let (mut rows, mut heads, mut mores) = (vec![], vec![], vec![]);
    for (i, f) in d.page.files.iter().enumerate() {
        heads.push(rows.len());
        rows.push(header(f, i, d, w));
        if d.folded.contains(&i) {
            continue;
        }
        let limit = if f.long() && !d.full.contains(&i) {
            PREVIEW
        } else {
            usize::MAX
        };
        if body_rows_n(f, w, &mut rows, limit) {
            mores.push((rows.len() - 1, i));
        }
    }
    (rows, heads, mores)
}

/// What `rip view diff` shows: the rows of a diff at width `w`, every file open, no cursor, and
/// the totals for its bar.
pub(crate) struct Shown {
    pub rows: Vec<Line<'static>>,
    pub files: usize,
    pub add: usize,
    pub del: usize,
}

pub(crate) fn render(d: &SnapshotDiff, w: usize) -> Shown {
    let mut view = Diff::new(String::new(), &[]);
    view.page = parse(d);
    view.cursor = usize::MAX;
    view.full = (0..view.page.files.len()).collect();
    let (rows, ..) = build(&view, w);
    let (add, del) = view
        .page
        .files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.add, r + f.del));
    Shown {
        rows,
        files: view.page.files.len(),
        add,
        del,
    }
}

/// Lines of `old` and `new` told apart: what both have at the start and the end is unchanged, the
/// middle is compared by longest common subsequence.
// ponytail: O(n*m) in the changed middle, capped at 250k cells (past it the middle is all removed,
// then all added); a Myers diff if edits of thousands of lines matter.
fn line_diff<'a>(old: &'a str, new: &'a str) -> Vec<(Kind, &'a str)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut out: Vec<(Kind, &str)> = a[..pre].iter().map(|l| (Kind::Ctx, *l)).collect();
    if ma.len() * mb.len() <= 250_000 {
        let w = mb.len() + 1;
        // `t[i * w + j]`: the length of the common run of `ma[i..]` and `mb[j..]`.
        let mut t = vec![0u32; (ma.len() + 1) * w];
        for i in (0..ma.len()).rev() {
            for j in (0..mb.len()).rev() {
                t[i * w + j] = if ma[i] == mb[j] {
                    t[(i + 1) * w + j + 1] + 1
                } else {
                    t[(i + 1) * w + j].max(t[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < ma.len() || j < mb.len() {
            if i < ma.len() && j < mb.len() && ma[i] == mb[j] {
                out.push((Kind::Ctx, ma[i]));
                i += 1;
                j += 1;
            } else if i < ma.len() && (j == mb.len() || t[(i + 1) * w + j] >= t[i * w + j + 1]) {
                out.push((Kind::Del, ma[i]));
                i += 1;
            } else {
                out.push((Kind::Add, mb[j]));
                j += 1;
            }
        }
    } else {
        out.extend(ma.iter().map(|l| (Kind::Del, *l)));
        out.extend(mb.iter().map(|l| (Kind::Add, *l)));
    }
    out.extend(a[a.len() - suf..].iter().map(|l| (Kind::Ctx, *l)));
    out
}

/// Unchanged lines kept around a change.
const CONTEXT: usize = 3;

/// The rows of what a tool call changed, at width `w`, the way `/diff` shows a file: one `(old,
/// new)` text per hunk (the `Edit` of Claude is one, `MultiEdit` several), `⋯` between hunks.
/// `start` is the line the first hunk begins at, when something told (the result of the tool);
/// without it the gutter has no numbers rather than wrong ones.
pub(super) fn inline(hunks: &[(String, String)], start: Option<usize>, w: usize) -> Shown {
    let mut f = File {
        path: String::new(),
        status: 'M',
        add: 0,
        del: 0,
        body: true,
        lines: vec![],
        next: (0, 0),
    };
    for (i, (old, new)) in hunks.iter().enumerate() {
        if i > 0 {
            f.lines.push(Row {
                kind: Kind::Hunk,
                text: String::new(),
                num: 0,
            });
        }
        let at = start.filter(|_| i == 0);
        let step = usize::from(at.is_some());
        let (mut n, mut o) = (at.unwrap_or(0), at.unwrap_or(0));
        let d = line_diff(old, new);
        // Unchanged lines more than `CONTEXT` from a change are a gap (`⋯ N unchanged lines`); at
        // the ends of a hunk of many only when it is the only one.
        let near = |i: usize| {
            d[i.saturating_sub(CONTEXT)..(i + CONTEXT + 1).min(d.len())]
                .iter()
                .any(|(k, _)| *k != Kind::Ctx)
        };
        let (mut gap, mut kept) = (0, false);
        for (j, (kind, text)) in d.iter().enumerate() {
            if *kind == Kind::Ctx && !near(j) {
                gap += 1;
                continue;
            }
            if gap > 0 {
                if hunks.len() == 1 || kept {
                    f.lines.push(Row {
                        kind: Kind::Hunk,
                        text: String::new(),
                        num: gap,
                    });
                }
                (n, o, gap) = (n + gap * step, o + gap * step, 0);
            }
            kept = true;
            let num = match kind {
                Kind::Add => {
                    f.add += 1;
                    n += step;
                    n - step
                }
                Kind::Del => {
                    f.del += 1;
                    o += step;
                    o - step
                }
                _ => {
                    n += step;
                    o += step;
                    n - step
                }
            };
            f.lines.push(Row {
                kind: *kind,
                text: clean(text),
                num,
            });
        }
        if gap > 0 && hunks.len() == 1 {
            f.lines.push(Row {
                kind: Kind::Hunk,
                text: String::new(),
                num: gap,
            });
        }
    }
    let mut rows = vec![];
    body_rows(&f, w, &mut rows);
    Shown {
        rows,
        files: 1,
        add: f.add,
        del: f.del,
    }
}

// ---- drawing ---------------------------------------------------------------------------------

pub(super) fn draw(
    f: &mut Frame,
    d: &mut Diff,
    full: Rect,
    status: &str,
    hits: &RefCell<Vec<(Rect, Hit)>>,
) {
    // The margin of the design on both sides; the header of the thread (if any) is above `full`.
    let m = margin(full.width);
    let area = Rect::new(
        full.x + m,
        full.y,
        full.width.saturating_sub(2 * m),
        full.height,
    );
    let w = area.width as usize;
    let mut hit = hits.borrow_mut();
    hit.clear();

    // The footer: what the last restore said or the question, then the keys (or the buttons).
    let mut foot: Vec<Line<'static>> = vec![];
    let say = |foot: &mut Vec<Line<'static>>, text: &str, style: Style| {
        wrap(foot, &clean(text), w.max(1), style, "");
    };
    if let Some(ask) = &d.ask {
        for n in &d.note {
            say(&mut foot, n, th::MUTED.fg());
        }
        say(&mut foot, &ask.text, th::WARNING.fg().bold());
    } else if !status.is_empty() {
        say(&mut foot, status, th::ERROR.fg());
    } else {
        for n in &d.note {
            say(&mut foot, n, th::SECONDARY.fg());
        }
    }
    if d.page.cut && d.ask.is_none() {
        say(&mut foot, "diff cut at 1 MiB", th::MUTED.fg().italic());
    }
    let keys: &[(&str, &str)] = &[
        ("Esc", "close"),
        ("←→", "turn"),
        ("↑↓", "scroll"),
        ("u", "undo"),
        ("⇥", "file"),
        ("⏎", "fold"),
    ];
    let last = if d.ask.is_some() {
        let yes = if d.ask.as_ref().is_some_and(|a| a.force) {
            "[ y  Overwrite ] "
        } else {
            "[ y  Restore ] "
        };
        let no = " [ n  Cancel ]";
        let y = area.bottom().saturating_sub(1);
        hit.push((
            Rect::new(area.x, y, yes.width() as u16, 1),
            Hit::Diff(Act::Yes),
        ));
        hit.push((
            Rect::new(area.x + yes.width() as u16, y, no.width() as u16, 1),
            Hit::Diff(Act::No),
        ));
        Line::from(vec![
            Span::styled(yes, th::WARNING.fg().bold()),
            Span::styled(no, th::MUTED.fg()),
        ])
    } else {
        key_hints(keys, w)
    };
    foot.push(last);
    let foot_h = (foot.len() as u16).min(area.height.saturating_sub(3));
    let skip = foot.len() - foot_h as usize;
    let [bar, rule, body, foot_a] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(foot_h),
    ])
    .areas(area);
    // A footer that does not fit loses its first rows, never the keys.
    f.render_widget(Paragraph::new(foot.split_off(skip)), foot_a);

    // The title row: `Diff  ‹ all turns ›` on the left, the totals and the close on the right.
    let (adds, dels): (usize, usize) = d
        .page
        .files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.add, r + f.del));
    let label = match d.turns.last() {
        _ if d.sel == 0 => "all turns".to_string(),
        Some(last) => format!("turn {}/{last}", d.turn()),
        None => String::new(),
    };
    let nfiles = d.page.files.len();
    let files = format!("{nfiles} file{} ", if nfiles == 1 { "" } else { "s" });
    let (plus, minus) = (format!("+{adds}"), format!(" -{dels}"));
    let close = "   [×]";
    let lead = "Diff  ";
    let left = lead.width() + 2 + label.width() + 2;
    let stats = files.width() + plus.width() + minus.width();
    let mut spans = vec![
        Span::styled("Diff", th::MARK.fg().bold()),
        Span::raw("  "),
        Span::styled(format!("‹ {label} ›"), th::SECONDARY.fg()),
    ];
    let both = left + stats + close.width() <= w;
    let right = if both {
        stats + close.width()
    } else {
        close.width()
    };
    spans.push(Span::raw(" ".repeat(w.saturating_sub(left + right))));
    if both {
        spans.push(Span::styled(files, th::MUTED.fg()));
        spans.push(Span::styled(plus, th::OK.fg()));
        spans.push(Span::styled(minus, th::ERROR.fg()));
    }
    spans.push(Span::styled("   ", th::MUTED.fg()));
    spans.push(Span::styled("[×]", th::SECONDARY.fg()));
    f.render_widget(Paragraph::new(Line::from(spans)), bar);
    f.render_widget(
        Line::styled("─".repeat(rule.width as usize), th::BORDER.fg()),
        rule,
    );
    hit.push((
        Rect::new(bar.x + lead.width() as u16, bar.y, 2, 1),
        Hit::Diff(Act::Prev),
    ));
    hit.push((
        Rect::new(bar.x + (left - 2) as u16, bar.y, 2, 1),
        Hit::Diff(Act::Next),
    ));
    hit.push((
        Rect::new(bar.right().saturating_sub(3), bar.y, 3, 1),
        Hit::Diff(Act::Close),
    ));

    // The body.
    if d.rows
        .as_ref()
        .is_none_or(|(rw, ..)| *rw != body.width as usize)
    {
        let (rows, heads, mores) = build(d, body.width as usize);
        d.rows = Some((body.width as usize, rows, heads, mores));
    }
    let Some((_, rows, heads, mores)) = &d.rows else {
        return;
    };
    let h = body.height as usize;
    d.view_h = h;
    if d.jump {
        d.scroll = heads.get(d.cursor).copied().unwrap_or(0);
        d.jump = false;
    }
    d.scroll = d.scroll.min(rows.len().saturating_sub(h));
    if rows.is_empty() {
        let mut msg = vec![];
        wrap(
            &mut msg,
            &d.page.empty,
            body.width.max(1) as usize,
            th::MUTED.fg(),
            "",
        );
        f.render_widget(Paragraph::new(msg), body);
        return;
    }
    f.render_widget(
        Paragraph::new(
            rows.iter()
                .skip(d.scroll)
                .take(h)
                .cloned()
                .collect::<Vec<_>>(),
        ),
        body,
    );
    for (i, &row) in heads.iter().enumerate() {
        if (d.scroll..d.scroll + h).contains(&row) {
            hit.push((
                Rect::new(body.x, body.y + (row - d.scroll) as u16, body.width, 1),
                Hit::Diff(Act::File(i)),
            ));
        }
    }
    for &(row, i) in mores {
        if (d.scroll..d.scroll + h).contains(&row) {
            hit.push((
                Rect::new(body.x, body.y + (row - d.scroll) as u16, body.width, 1),
                Hit::Diff(Act::More(i)),
            ));
        }
    }
    // More above or below than fits: an arrow in the last cell of the first / last row.
    let edge = body.right().saturating_sub(1);
    if d.scroll > 0 && h > 0 {
        f.render_widget(
            Line::styled("▲", th::ACCENT.fg()),
            Rect::new(edge, body.y, 1, 1),
        );
    }
    if d.scroll + h < rows.len() && h > 0 {
        f.render_widget(
            Line::styled("▼", th::ACCENT.fg()),
            Rect::new(edge, body.bottom() - 1, 1, 1),
        );
    }
}

// ---- the app's side --------------------------------------------------------------------------

impl super::App {
    /// `/diff`, F3: the changes of the open thread.
    pub(super) fn open_diff(&mut self) {
        self.show_diff(false);
    }

    /// `/undo`: the same view, on the newest turn, where `u` puts it back.
    pub(super) fn open_undo(&mut self) {
        self.show_diff(true);
    }

    fn show_diff(&mut self, newest: bool) {
        self.status.clear();
        let Some(id) = self
            .current
            .clone()
            .filter(|_| self.screen == Screen::Thread)
        else {
            self.status = "open a thread to see what it changed".into();
            return;
        };
        let Some(list) = self.call("snapshots.list", json!({"thread": id})) else {
            return;
        };
        let entries: Vec<SnapshotEntry> = serde_json::from_value(list).unwrap_or_default();
        let mut d = Diff::new(id, &entries);
        if newest {
            d.sel = d.turns.len();
        }
        self.diff_load(&mut d);
        self.overlay = Some(Overlay::Diff(d));
    }

    /// Reads the diff of what is selected; the view goes back to the top.
    fn diff_load(&mut self, d: &mut Diff) {
        d.page = if d.turns.is_empty() {
            Page {
                empty: "no snapshots yet: ripd takes one around each turn (setting Snapshots)"
                    .into(),
                ..Page::default()
            }
        } else {
            let got = self
                .call(
                    "snapshots.diff",
                    json!({"thread": d.thread, "turn": d.turn()}),
                )
                .and_then(|v| serde_json::from_value::<SnapshotDiff>(v).ok());
            got.map_or_else(
                || Page {
                    empty: "could not read the diff".into(),
                    ..Page::default()
                },
                |g| parse(&g),
            )
        };
        (d.scroll, d.cursor, d.jump, d.rows) = (0, 0, false, None);
        d.folded.clear();
        d.full.clear();
    }

    pub(super) fn diff_key(&mut self, mut d: Diff, k: KeyEvent) -> Option<Diff> {
        self.status.clear();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(ask) = d.ask.take() {
            // Only a y says yes; anything else is a no.
            if k.code == KeyCode::Char('y') && !ctrl {
                self.diff_restore(&mut d, ask.force);
            }
            return Some(d);
        }
        if ctrl {
            return Some(d);
        }
        let h = d.view_h.saturating_sub(1).max(1);
        let files = d.page.files.len();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.status.clear();
                return None;
            }
            KeyCode::Left | KeyCode::Char('[' | 'h') => {
                d.step(-1);
                self.diff_load(&mut d);
            }
            KeyCode::Right | KeyCode::Char(']' | 'l') => {
                d.step(1);
                self.diff_load(&mut d);
            }
            KeyCode::Up | KeyCode::Char('k') => d.wheel(true, self.scroll_lines),
            KeyCode::Down | KeyCode::Char('j') => d.wheel(false, self.scroll_lines),
            KeyCode::PageUp => d.wheel(true, h),
            KeyCode::PageDown | KeyCode::Char('d') => d.wheel(false, h),
            KeyCode::Home | KeyCode::Char('g') => d.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => d.scroll = usize::MAX,
            KeyCode::Tab | KeyCode::Char('n') if files > 0 => {
                d.cursor = (d.cursor + 1) % files;
                (d.jump, d.rows) = (true, None);
            }
            KeyCode::BackTab | KeyCode::Char('p') if files > 0 => {
                d.cursor = (d.cursor + files - 1) % files;
                (d.jump, d.rows) = (true, None);
            }
            KeyCode::Enter | KeyCode::Char(' ') if files > 0 => {
                let c = d.cursor.min(files - 1);
                // A new file shows its first lines: the first press shows the rest, the next fold it.
                if d.page.files[c].long() && !d.folded.contains(&c) && !d.full.contains(&c) {
                    d.full.insert(c);
                } else if !d.folded.remove(&c) {
                    d.folded.insert(c);
                }
                (d.cursor, d.rows) = (c, None);
            }
            KeyCode::Char('u') => {
                self.status.clear();
                d.note.clear();
                if d.sel == 0 {
                    d.note.push("pick a turn with ←/→ to undo it".into());
                } else {
                    let n = d.turn();
                    d.ask = Some(Ask {
                        text: format!(
                            "Put the files back to how they were before turn {n}? That undoes turn {n} and every later one."
                        ),
                        force: false,
                    });
                }
            }
            _ => {}
        }
        Some(d)
    }

    /// Restores the files to before the turn on screen. Whatever ripd says (changed outside the
    /// agent, nested repositories skipped, files it does not cover) is shown as the CLI prints it;
    /// a refusal for files changed outside the agent asks again, and a yes then overwrites them.
    fn diff_restore(&mut self, d: &mut Diff, force: bool) {
        d.note.clear();
        let turn = d.turn();
        let Some(v) = self.call(
            "snapshots.restore",
            json!({"thread": d.thread, "turn": turn, "force": force}),
        ) else {
            return;
        };
        let Ok(r) = serde_json::from_value::<SnapshotRestored>(v) else {
            self.status = "unreadable answer to the restore".into();
            return;
        };
        d.note = restore_notes(&r);
        if r.restored {
            d.note
                .insert(0, format!("restored {} file(s)", r.files.len()));
            let id = super::hosts::short(&d.thread);
            let host = self
                .host_of(&d.thread)
                .map_or(String::new(), |i| format!("--host {} ", self.peers[i].name));
            let tree: String = r.safety.chars().take(12).collect();
            d.note.push(format!(
                "undo with: rip {host}snapshots restore {id} --tree {tree}"
            ));
            self.diff_load(d);
        } else {
            d.note.insert(0, "nothing was changed".into());
            d.ask = Some(Ask {
                text: "Overwrite those files anyway?".into(),
                force: true,
            });
        }
    }

    /// A click in the view does what its key does.
    pub(super) fn diff_act(&mut self, a: Act) {
        let Some(Overlay::Diff(mut d)) = self.overlay.take() else {
            return;
        };
        let code = match a {
            Act::Close => KeyCode::Esc,
            Act::Prev => KeyCode::Left,
            Act::Next => KeyCode::Right,
            Act::Yes => KeyCode::Char('y'),
            Act::No => KeyCode::Char('n'),
            Act::File(i) => {
                d.cursor = i;
                KeyCode::Enter
            }
            // The preview's `⋯ N more lines`: the rest of the file, never a fold.
            Act::More(i) => {
                d.cursor = i;
                KeyCode::Enter
            }
        };
        self.overlay = self.diff_key(d, super::key_of(code)).map(Overlay::Diff);
    }
}
