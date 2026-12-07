//! `rip view diff --thread ID [--turn N]` and `rip view file PATH[:LINE]`: the diff view and a file
//! as panes of their own, live. They are what the TUI pops out into the Rex window (see
//! `tui/popout.rs`), and they run anywhere. The rows are the TUI's: `tui::diff::render` for a diff,
//! `tui::md::render` for markdown, a numbered gutter for the rest. A diff is read again when the
//! thread's snapshots change (a new turn landed) and every `OPEN_EVERY` seconds while the newest
//! turn is still open (ripd then compares it with the work tree as it is); a file when its
//! modification time or size changes. `q` closes, the scroll position stays through a refresh.

use crate::conn::Conn;
use crate::tui::{diff, md, theme as th};
use anyhow::{Result, bail};
use clap::Subcommand;
use ratatui::{
    DefaultTerminal,
    crossterm::{
        event::{
            self, DisableMouseCapture, EnableMouseCapture, Event as Term, KeyCode, KeyEventKind,
            KeyModifiers, MouseEventKind,
        },
        execute,
    },
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use rip_proto::{SnapshotDiff, SnapshotEntry};
use serde_json::json;
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use unicode_width::UnicodeWidthStr;

#[derive(Subcommand)]
pub enum ViewCmd {
    /// What a thread changed, live: all turns, or one with --turn; ←/→ walk the turns, q closes.
    Diff {
        /// The thread (an id or a unique prefix).
        #[arg(long)]
        thread: String,
        /// Start on this turn instead of on all of them.
        #[arg(long)]
        turn: Option<u64>,
    },
    /// A file, live (read again when it changes); PATH:LINE scrolls to a line. q closes.
    File {
        /// PATH or PATH:LINE.
        target: String,
    },
}

/// A file is read up to this much (a pane is for looking, not for editing).
const MAX_FILE: u64 = 1 << 20;
/// Seconds between looks at the snapshots of the thread, and between looks at the file.
const LIST_EVERY: Duration = Duration::from_secs(2);
const STAT_EVERY: Duration = Duration::from_millis(400);
/// While the newest turn is open its diff is read again this often.
const OPEN_EVERY: Duration = Duration::from_secs(5);

/// What tells that the snapshots of a thread changed: how many, the newest, and whether it is open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Sig {
    n: usize,
    last: u64,
    open: bool,
}

fn sig(entries: &[SnapshotEntry]) -> Sig {
    Sig {
        n: entries.len(),
        last: entries.last().map_or(0, |e| e.id),
        open: entries.last().is_some_and(|e| e.after.is_none()),
    }
}

/// Is it time to read the diff again?
fn stale(prev: Option<Sig>, now: Sig, since: Duration) -> bool {
    prev != Some(now) || (now.open && since >= OPEN_EVERY)
}

/// The turns that have a snapshot, oldest first.
fn turns_of(entries: &[SnapshotEntry]) -> Vec<u64> {
    let mut t: Vec<u64> = entries
        .iter()
        .filter(|e| e.kind == "turn")
        .filter_map(|e| e.turn)
        .collect();
    t.sort_unstable();
    t.dedup();
    t
}

/// `PATH` or `PATH:LINE`; a path that exists as given wins (a file may have a colon in its name).
pub(crate) fn split_target(t: &str) -> (String, Option<usize>) {
    if Path::new(t).exists() {
        return (t.to_string(), None);
    }
    match t.rsplit_once(':') {
        Some((p, n)) if !p.is_empty() => match n.parse::<usize>() {
            Ok(n) if n > 0 => (p.to_string(), Some(n)),
            _ => (t.to_string(), None),
        },
        _ => (t.to_string(), None),
    }
}

/// The rows of a file at width `w`, and the first row of every line (for `PATH:LINE`). Markdown
/// is rendered, everything else is numbered and folded.
fn file_rows(path: &str, text: &str, w: usize) -> (Vec<Line<'static>>, Vec<usize>) {
    let is_md = Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));
    if is_md {
        return (md::render(text, w.saturating_sub(1).max(1)), vec![]);
    }
    let n = text.lines().count().max(1);
    let gutter = n.to_string().len() + 1;
    let room = w.saturating_sub(gutter + 1).max(1);
    let (mut rows, mut first) = (vec![], vec![]);
    for (i, line) in text.lines().enumerate() {
        first.push(rows.len());
        for (k, part) in diff::fold(&diff::clean(line), room).into_iter().enumerate() {
            let num = if k == 0 {
                format!("{:>gutter$} ", i + 1)
            } else {
                format!("{:>gutter$} ", "↳")
            };
            rows.push(Line::from(vec![
                Span::styled(num, th::DIM.fg()),
                Span::styled(part, th::TEXT.fg()),
            ]));
        }
    }
    (rows, first)
}

enum Body {
    Diff(Box<SnapshotDiff>),
    File {
        text: String,
        cut: bool,
    },
    /// Nothing to show: why.
    Note(String),
}

enum Src {
    Diff {
        conn: Option<Conn>,
        thread: String,
        /// The turn on screen, 0 for all of them.
        turn: u64,
        turns: Vec<u64>,
        sig: Option<Sig>,
        loaded: Instant,
        listed: Instant,
    },
    File {
        path: String,
        line: Option<usize>,
        stamp: Option<(SystemTime, u64)>,
        looked: Instant,
    },
}

struct View {
    src: Src,
    body: Body,
    /// What went wrong the last time, for the footer.
    err: String,
    scroll: usize,
    /// Rows at one width, until the body changes.
    rows: Option<(usize, Vec<Line<'static>>, Vec<usize>)>,
    /// Files, added and removed lines of the diff on screen, for the bar.
    totals: (usize, usize, usize),
    /// The first draw puts the line asked for at the top.
    jump: bool,
    view_h: usize,
    dirty: bool,
    quit: bool,
}

/// The text of a file and whether it was cut; `None` for a binary file.
fn read_file(path: &str) -> std::io::Result<Option<(String, bool)>> {
    let mut buf = vec![];
    let f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    f.take(MAX_FILE).read_to_end(&mut buf)?;
    if buf.iter().take(8192).any(|b| *b == 0) {
        return Ok(None);
    }
    Ok(Some((
        String::from_utf8_lossy(&buf).into_owned(),
        len > MAX_FILE,
    )))
}

fn stamp(path: &str) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl View {
    fn open(cmd: ViewCmd) -> Result<Self> {
        let now = Instant::now();
        let (src, jump) = match cmd {
            ViewCmd::Diff { thread, turn } => {
                let mut conn = Conn::open()?;
                let thread = conn.resolve(&thread)?;
                (
                    Src::Diff {
                        conn: Some(conn),
                        thread,
                        turn: turn.unwrap_or(0),
                        turns: vec![],
                        sig: None,
                        loaded: now,
                        listed: now,
                    },
                    false,
                )
            }
            ViewCmd::File { target } => {
                let (path, line) = split_target(&target);
                if path.is_empty() {
                    bail!("rip view file PATH[:LINE]");
                }
                (
                    Src::File {
                        path,
                        line,
                        stamp: None,
                        looked: now,
                    },
                    line.is_some(),
                )
            }
        };
        Ok(Self::new(src, jump))
    }

    fn new(src: Src, jump: bool) -> Self {
        let mut v = Self {
            src,
            body: Body::Note("reading…".into()),
            err: String::new(),
            scroll: 0,
            rows: None,
            totals: (0, 0, 0),
            jump,
            view_h: 10,
            dirty: true,
            quit: false,
        };
        v.refresh(true);
        v
    }

    fn set_body(&mut self, b: Body) {
        self.body = b;
        self.rows = None;
        self.dirty = true;
    }

    /// Looks at the source; reads it again when it changed (or `force`).
    fn refresh(&mut self, force: bool) {
        let now = Instant::now();
        match &mut self.src {
            Src::File {
                path,
                stamp: st,
                looked,
                ..
            } => {
                if !force && looked.elapsed() < STAT_EVERY {
                    return;
                }
                *looked = now;
                let cur = stamp(path);
                if !force && cur == *st {
                    return;
                }
                *st = cur;
                let body = match read_file(path) {
                    Ok(Some((text, cut))) => Body::File { text, cut },
                    Ok(None) => Body::Note(format!("{path}: binary file")),
                    Err(e) => Body::Note(format!("{path}: {e}")),
                };
                self.set_body(body);
            }
            Src::Diff {
                conn,
                thread,
                turn,
                turns,
                sig: prev,
                loaded,
                listed,
            } => {
                if !force && listed.elapsed() < LIST_EVERY {
                    return;
                }
                *listed = now;
                if conn.is_none() {
                    *conn = Conn::attach().ok();
                }
                let Some(c) = conn.as_mut() else {
                    self.err = "ripd is not reachable".into();
                    self.dirty = true;
                    return;
                };
                let listing = c
                    .call("snapshots.list", json!({"thread": thread}))
                    .and_then(|v| Ok(serde_json::from_value::<Vec<SnapshotEntry>>(v)?));
                let entries = match listing {
                    Ok(e) => e,
                    Err(e) => {
                        *conn = None;
                        self.err = format!("{e:#}");
                        self.dirty = true;
                        return;
                    }
                };
                let now_sig = sig(&entries);
                if !force && !stale(*prev, now_sig, loaded.elapsed()) {
                    return;
                }
                *turns = turns_of(&entries);
                *prev = Some(now_sig);
                *loaded = now;
                let got = c
                    .call("snapshots.diff", json!({"thread": thread, "turn": *turn}))
                    .and_then(|v| Ok(serde_json::from_value::<SnapshotDiff>(v)?));
                self.err.clear();
                let body = match got {
                    Ok(d) => Body::Diff(Box::new(d)),
                    Err(e) if turns.is_empty() => Body::Note(format!(
                        "no snapshots yet: ripd takes one around each turn ({e:#})"
                    )),
                    Err(e) => Body::Note(format!("{e:#}")),
                };
                self.set_body(body);
            }
        }
    }

    /// ←/→ in a diff: all turns, then each one.
    fn step(&mut self, dir: i64) {
        let Src::Diff { turn, turns, .. } = &self.src else {
            return;
        };
        let order: Vec<u64> = std::iter::once(0).chain(turns.iter().copied()).collect();
        let at = order.iter().position(|t| t == turn).unwrap_or(0) as i64;
        let next = order[(at + dir).rem_euclid(order.len() as i64) as usize];
        if let Src::Diff { turn, .. } = &mut self.src {
            *turn = next;
        }
        self.scroll = 0;
        self.refresh(true);
    }

    fn key(&mut self, code: KeyCode, ctrl: bool) {
        let page = self.view_h.saturating_sub(1).max(1);
        let by = |v: &mut Self, up: bool, n: usize| {
            v.scroll = if up {
                v.scroll.saturating_sub(n)
            } else {
                v.scroll.saturating_add(n)
            };
        };
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Up | KeyCode::Char('k') => by(self, true, 1),
            KeyCode::Down | KeyCode::Char('j') => by(self, false, 1),
            KeyCode::PageUp | KeyCode::Char('b') => by(self, true, page),
            KeyCode::PageDown | KeyCode::Char(' ' | 'd') => by(self, false, page),
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll = usize::MAX,
            KeyCode::Left | KeyCode::Char('[' | 'h') => self.step(-1),
            KeyCode::Right | KeyCode::Char(']' | 'l') => self.step(1),
            _ => return,
        }
        self.dirty = true;
    }

    fn draw(&mut self, f: &mut ratatui::Frame) {
        let area = f.area();
        let w = area.width as usize;
        let [bar, body, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);

        if self.rows.as_ref().is_none_or(|(rw, ..)| *rw != w) {
            let (rows, first) = match (&self.body, &self.src) {
                (Body::Diff(d), _) => {
                    let s = diff::render(d, w);
                    self.totals = (s.files, s.add, s.del);
                    (s.rows, vec![])
                }
                (Body::File { text, .. }, Src::File { path, .. }) => file_rows(path, text, w),
                _ => (vec![], vec![]),
            };
            self.rows = Some((w, rows, first));
        }
        let Some((_, rows, first)) = &self.rows else {
            return;
        };
        let h = body.height as usize;
        self.view_h = h;
        if let (true, Src::File { line: Some(n), .. }) = (self.jump, &self.src) {
            self.scroll = first
                .get(n - 1)
                .or(first.last())
                .map_or(0, |r| r.saturating_sub(2));
            self.jump = false;
        }
        self.scroll = self.scroll.min(rows.len().saturating_sub(h));

        // The bar: what is shown on the left, its size on the right.
        let (left, right) = match (&self.src, &self.body) {
            (Src::Diff { turn, turns, .. }, b) => {
                let label = match (turn, turns.last()) {
                    (0, _) | (_, None) => "all turns".to_string(),
                    (t, Some(last)) => format!("turn {t}/{last}"),
                };
                let (files, add, del) = self.totals;
                let stats = match b {
                    Body::Diff(_) => format!(
                        "{files} file{} +{add} -{del} ",
                        if files == 1 { "" } else { "s" }
                    ),
                    _ => String::new(),
                };
                (format!(" ‹ {label} › "), stats)
            }
            (Src::File { path, line, .. }, _) => (
                format!(
                    " {}{} ",
                    path,
                    line.map_or(String::new(), |n| format!(":{n}"))
                ),
                format!("{} rows ", rows.len()),
            ),
        };
        let room = w.saturating_sub(right.width());
        // The end of a path is what tells files apart.
        let left = diff::clip_left(&left, room.max(1));
        let pad = w.saturating_sub(left.width() + right.width());
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(left, th::TEXT.fg().bold()),
                Span::raw(" ".repeat(pad)),
                Span::styled(right, th::MUTED.fg()),
            ]))
            .style(Style::new().bg(th::BAND.bg_color())),
            bar,
        );

        // The body.
        if let Body::Note(n) = &self.body {
            let mut msg = vec![];
            for l in n.lines() {
                msg.push(Line::styled(format!(" {l}"), th::MUTED.fg()));
            }
            f.render_widget(Paragraph::new(msg).wrap(Wrap { trim: false }), body);
        } else if rows.is_empty() {
            let what = if matches!(self.body, Body::Diff(_)) {
                " no changes"
            } else {
                " empty file"
            };
            f.render_widget(Paragraph::new(Line::styled(what, th::MUTED.fg())), body);
        } else {
            f.render_widget(
                Paragraph::new(
                    rows.iter()
                        .skip(self.scroll)
                        .take(h)
                        .cloned()
                        .collect::<Vec<_>>(),
                ),
                body,
            );
            let edge = body.right().saturating_sub(1);
            if self.scroll > 0 && h > 0 {
                f.render_widget(
                    Line::styled("▲", th::ACCENT.fg()),
                    Rect::new(edge, body.y, 1, 1),
                );
            }
            if self.scroll + h < rows.len() && h > 0 {
                f.render_widget(
                    Line::styled("▼", th::ACCENT.fg()),
                    Rect::new(edge, body.bottom() - 1, 1, 1),
                );
            }
        }

        // The footer: a problem if there is one (and what was cut), else the keys.
        let cut = match &self.body {
            Body::Diff(d) if d.truncated => "diff cut at 1 MiB",
            Body::File { cut: true, .. } => "file cut at 1 MiB",
            _ => "",
        };
        let line = if !self.err.is_empty() {
            Line::styled(format!(" {}", self.err), th::ERROR.fg())
        } else if !cut.is_empty() {
            Line::styled(format!(" {cut}"), th::MUTED.fg().italic())
        } else {
            let turn = if matches!(self.src, Src::Diff { .. }) {
                "  ←→ turn"
            } else {
                ""
            };
            Line::styled(format!(" q close  ↑↓ scroll{turn}"), th::MUTED.fg())
        };
        f.render_widget(Paragraph::new(line), foot);
    }

    fn run(&mut self, term: &mut DefaultTerminal) -> Result<()> {
        while !self.quit {
            self.refresh(false);
            if std::mem::take(&mut self.dirty) {
                term.draw(|f| self.draw(f))?;
            }
            if !event::poll(Duration::from_millis(200))? {
                continue;
            }
            match event::read()? {
                Term::Key(k) if k.kind == KeyEventKind::Press => {
                    self.key(k.code, k.modifiers.contains(KeyModifiers::CONTROL));
                }
                Term::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollUp => {
                        self.scroll = self.scroll.saturating_sub(3);
                        self.dirty = true;
                    }
                    MouseEventKind::ScrollDown => {
                        self.scroll = self.scroll.saturating_add(3);
                        self.dirty = true;
                    }
                    _ => {}
                },
                Term::Resize(..) => {
                    self.rows = None;
                    self.dirty = true;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub fn run(cmd: ViewCmd) -> Result<()> {
    let mut v = View::open(cmd)?;
    let mut term = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let res = v.run(&mut term);
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    res
}

/// A path as the pane needs it: absolute, so the view does not depend on where the pane starts.
pub(crate) fn absolute(path: &str, cwd: &Path) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

#[cfg(test)]
mod tests;
