//! The thread sidebar: a column on the left of Home and the thread, the threads of this client the
//! way a GUI app lists them (laid out after the user's Figma design: a `THREADS` label, each thread
//! a glyph, its title and `agent · state time` under it, a thread that needs you as a card).
//! `Ctrl+b` opens it (and gives it the keys), `Ctrl+b` again hides it.
//!
//! What it lists: the family of the open thread (its parent, siblings and children, each child
//! under its parent) and the other threads that are working or wait for the user. A thread shows its
//! state (the spinner while it works), title, the agent and the time it has been at it (or since it
//! last did anything). A click or Enter opens the thread; the header row of an
//! orchestrate program opens its program view (`orch`). The wheel scrolls it.
//!
//! The data is the thread list the TUI already follows (`threads.subscribe`) and the activity ripd
//! sends for running threads: nothing is polled.
//!
//! It is hidden by default. It opens by itself, once per event, when a child thread appears under
//! the open thread or an orchestrate program starts; not on a terminal under `WIDE` columns (there
//! only `Ctrl+b` shows it, down to `MIN` columns), and not again for a thread it was closed on by
//! hand.
//!
//! Ported from Grok Build (Apache-2.0) `xai-grok-pager/src/views/dashboard/{row.rs, row_title.rs,
//! row_activity.rs, render.rs}`: a header with the count, sections that fold (`▾ Active 3 ───`, a
//! click or Enter on one folds it), rows that are a state glyph, the title, the muted age at the
//! right and, under the title, one dim line of what the agent is doing (only for a row that has
//! something to say); the selected row is lifted across the width with a bar down its side, the one
//! under the pointer is lifted less. A section lists `CAP` threads and folds the quiet ones beyond
//! them under `N more` (Grok's idle overflow row, `render_idle_overflow`); what works, waits for
//! the user or is on the way to the open thread is never folded. The tree and the toggle follow
//! T3 Code's thread sidebar (`apps/web/src/components/Sidebar.tsx`: threads grouped under their
//! parent, a toggle that hides the column).

use super::{
    App, Hit,
    chat::duration,
    icons::{self, Icon, icon},
    layout::{self, RowState},
    theme as th,
    ui::{clip, hints, provider_name},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Position, Rect},
    text::{Line, Span},
};
use rip_proto::{Role, State, Thread};
use std::collections::{HashMap, HashSet};
use unicode_width::UnicodeWidthStr;

/// The widest the column is, and what the terminal must have for it to open by itself and, at
/// all, for `Ctrl+b` to show it.
const WIDTH: u16 = 30;
pub(super) const WIDE: u16 = 100;
pub(super) const MIN: u16 = 60;
/// Longest parent chain followed (ripd allows 3 deep; this only stops a cycle).
const DEPTH: usize = 8;
/// Rows a wheel notch moves.
const STEP: usize = 3;
/// Threads a section lists before the quiet ones fold, and the fewest worth a `N more` row (one
/// folded row costs the line of the row that folds it).
const CAP: usize = 8;
const MIN_FOLD: usize = 2;
/// A thread idle for less than this since its last event has just finished its turn: `done`.
// ponytail: ripd has no "finished" flag, only the state and `updated_at`; a flag per thread when it has one.
const DONE_MS: i64 = 10 * 60_000;

/// What a row of the sidebar opens (or folds).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    Thread(String),
    Program(String),
    /// A section's header: folds it.
    Section(&'static str),
    /// A section's `N more` row: lists the rest, or folds it again.
    More(&'static str),
}

enum Row {
    /// The header of the column, with the number of threads in it.
    Head(usize),
    Section {
        key: &'static str,
        label: &'static str,
        count: usize,
    },
    More {
        key: &'static str,
        hidden: usize,
        open: bool,
    },
    /// The header of an orchestrate program: workers working, workers in all.
    Prog {
        slug: String,
        working: usize,
        total: usize,
    },
    Thread {
        id: String,
        depth: usize,
    },
    Note(&'static str),
}

#[derive(Default)]
pub(super) struct Side {
    /// The user wants it (or an event opened it); whether the terminal has room is `side_area`.
    pub(super) shown: bool,
    /// Shown by hand: it then stays on a terminal narrower than `WIDE`.
    pub(super) manual: bool,
    /// The keys of the sidebar: arrows move, Enter opens, Esc gives them back to the prompt.
    pub(super) focus: bool,
    /// The row with the cursor (`focus`), and the first line of the view.
    pub(super) sel: usize,
    pub(super) snap: bool,
    pub(super) top: usize,
    /// The wheel moved the view: it no longer follows the open thread.
    pub(super) free: bool,
    /// The width of the frame at the last draw.
    pub(super) last_w: u16,
    /// Where it was drawn (empty while hidden), and the target of each row (`None`: a title).
    pub(super) rect: Rect,
    pub(super) drawn: Vec<Option<Target>>,
    /// What the automatic opening compares with: it starts from the first thread list.
    pub(super) seeded: bool,
    pub(super) kids: HashMap<String, usize>,
    pub(super) progs: HashSet<String>,
    /// The threads (`""`: Home) it was hidden on by hand: no automatic opening there.
    pub(super) declined: HashSet<String>,
    /// Sections folded by hand, and sections that list every thread; the section whose `N more`
    /// row the cursor goes back to at the next draw (it was folded again).
    pub(super) collapsed: HashSet<&'static str>,
    pub(super) expanded: HashSet<&'static str>,
    reseat: Option<&'static str>,
}

fn parent_of(t: &Thread) -> Option<&str> {
    match &t.role {
        Role::Worker { parent, .. } => Some(parent),
        _ => t.created_by.as_deref(),
    }
}

fn working(t: &Thread) -> bool {
    matches!(t.state, State::Running | State::AwaitingApproval)
}

/// `now`, `12m`, `3h`, `2d`: the age of a quiet thread.
fn age(ms: i64) -> String {
    match (ms / 1000).max(0) {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// `⇄`: a thread on another machine, quiet.
fn remote() -> &'static str {
    match icons::set() {
        icons::Set::Ascii => "=",
        _ => "⇄",
    }
}

/// `○`: a thread that has been idle a while.
fn hollow() -> &'static str {
    match icons::set() {
        icons::Set::Ascii => "o",
        _ => "○",
    }
}

/// A thread that waits for the user, drawn as a card: a box in the attention colour on its tint
/// (`TINT`, no fill in the terminal theme), the glyph and the title in it, and under it `sub` in the
/// colour of the box. The cursor makes the box heavy (`┏━┓`), the pointer lifts the tint
/// (`TINT_HILITE`).
fn card(
    depth: usize,
    w: usize,
    state: RowState,
    glyph: Span<'static>,
    title: Span<'static>,
    sub: String,
) -> Vec<Line<'static>> {
    let color = th::ATTENTION;
    // `TINT` is a tint of the colour (the band in the themes with none, no fill in `terminal`);
    // the pointer lifts it.
    let tint = if state == RowState::Rest {
        th::TINT.bg_style()
    } else {
        th::TINT_HILITE.bg_style()
    };
    let (tl, h, tr, v, bl, br) = if state == RowState::Selected {
        ('┏', '━', '┓', '┃', '┗', '┛')
    } else {
        ('╭', '─', '╮', '│', '╰', '╯')
    };
    let inner = w.saturating_sub(2 + depth * 2).max(6) - 2;
    let edge = color.fg().patch(tint);
    let lead = || Span::raw(" ".repeat(1 + depth * 2));
    let rule = |l: char, r: char| {
        Line::from(vec![
            lead(),
            Span::styled(format!("{l}{}{r}", h.to_string().repeat(inner)), edge),
        ])
    };
    let row = |body: Vec<Span<'static>>| {
        let used: usize = body.iter().map(Span::width).sum();
        let mut spans = vec![lead(), Span::styled(v.to_string(), edge)];
        spans.extend(body.into_iter().map(|mut s| {
            s.style = s.style.patch(tint);
            s
        }));
        spans.push(Span::styled(" ".repeat(inner.saturating_sub(used)), tint));
        spans.push(Span::styled(v.to_string(), edge));
        Line::from(spans)
    };
    // The glyph and its gap come first; one column stays free before the right edge.
    let room = inner.saturating_sub(3);
    let title = Span::styled(clip(&title.content, room), title.style);
    vec![
        rule(tl, tr),
        row(vec![glyph, Span::raw(" "), title]),
        row(vec![
            Span::raw("  "),
            Span::styled(clip(&sub, room), color.fg()),
        ]),
        rule(bl, br),
    ]
}

impl App {
    // ---- what it lists -------------------------------------------------------------------

    fn kids_of(&self, id: &str) -> Vec<&Thread> {
        self.raw
            .iter()
            .filter(|t| t.archived_at.is_none() && parent_of(t) == Some(id))
            .collect()
    }

    /// Something under `t` works or waits.
    fn active_below(&self, t: &Thread, depth: usize) -> bool {
        depth < DEPTH
            && self
                .kids_of(&t.id)
                .into_iter()
                .any(|k| working(k) || self.active_below(k, depth + 1))
    }

    /// `t` and what is under it; `all`: the quiet ones too, else only those that work and the
    /// parents of those.
    fn walk(&self, t: &Thread, depth: usize, all: bool, rows: &mut Vec<Row>) {
        rows.push(Row::Thread {
            id: t.id.clone(),
            depth,
        });
        if depth >= DEPTH {
            return;
        }
        for k in self.kids_of(&t.id) {
            if all || working(k) || self.active_below(k, depth + 1) {
                self.walk(k, depth + 1, all, rows);
            }
        }
    }

    fn tree_rows(&self, root: &Thread, all: bool, rows: &mut Vec<Row>) {
        if let Role::Coordinator { program } = &root.role {
            let ws = self.workers_of(program);
            rows.push(Row::Prog {
                slug: program.clone(),
                working: ws.iter().filter(|w| w.state == State::Running).count(),
                total: ws.len(),
            });
        }
        self.walk(root, 0, all, rows);
    }

    /// The threads between the open one and the top of its family (the open one included).
    fn chain(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut at = self
            .current
            .as_deref()
            .and_then(|id| self.threads.iter().find(|t| t.id == id));
        for _ in 0..DEPTH {
            let Some(t) = at else { break };
            out.insert(t.id.clone());
            at = parent_of(t).and_then(|p| self.threads.iter().find(|t| t.id == p));
        }
        out
    }

    /// `items` (thread rows in tree order) as a section: its header, then the rows, the quiet ones
    /// past `CAP` folded under `N more` unless the section was opened. Nothing is hidden that works,
    /// waits for the user or is on the way to the open thread.
    fn section(
        &self,
        rows: &mut Vec<Row>,
        key: &'static str,
        label: &'static str,
        items: Vec<Row>,
    ) {
        let threads = items
            .iter()
            .filter(|r| matches!(r, Row::Thread { .. }))
            .count();
        rows.push(Row::Section {
            key,
            label,
            count: threads,
        });
        if self.side.collapsed.contains(key) {
            return;
        }
        let chain = self.chain();
        let quiet = |id: &str| {
            self.threads
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| !(working(t) || chain.contains(id) || self.active_below(t, 0)))
        };
        // The rows that fold when the section is not opened: the quiet ones past the cap.
        let mut at = 0;
        let folds: Vec<bool> = items
            .iter()
            .map(|r| match r {
                Row::Thread { id, .. } => {
                    at += 1;
                    at > CAP && quiet(id)
                }
                _ => false,
            })
            .collect();
        let hidden = folds.iter().filter(|f| **f).count();
        let open = self.side.expanded.contains(key);
        let fold = !open && hidden >= MIN_FOLD;
        for (row, hide) in items.into_iter().zip(folds) {
            if !(fold && hide) {
                rows.push(row);
            }
        }
        if fold || (open && hidden >= MIN_FOLD) {
            rows.push(Row::More { key, hidden, open });
        }
    }

    fn side_rows(&self) -> Vec<Row> {
        let live: Vec<&Thread> = self
            .threads
            .iter()
            .filter(|t| t.archived_at.is_none())
            .collect();
        let known = |id: &str| live.iter().any(|t| t.id == id);
        // The top of the open thread's family.
        let mut root = self
            .current
            .as_deref()
            .and_then(|id| live.iter().copied().find(|t| t.id == id));
        for _ in 0..DEPTH {
            let up = root
                .and_then(parent_of)
                .and_then(|p| live.iter().copied().find(|t| t.id == p));
            match up {
                Some(p) => root = Some(p),
                None => break,
            }
        }
        let mut family = vec![];
        if let Some(r) = root {
            self.tree_rows(r, true, &mut family);
        }
        let mut others = vec![];
        for t in &live {
            let top = parent_of(t).is_none_or(|p| !known(p));
            if top && root.is_none_or(|r| r.id != t.id) && (working(t) || self.active_below(t, 0)) {
                self.tree_rows(t, false, &mut others);
            }
        }
        let count = |rows: &[Row]| {
            rows.iter()
                .filter(|r| matches!(r, Row::Thread { .. }))
                .count()
        };
        let (nf, no) = (count(&family), count(&others));
        let mut rows = vec![Row::Head(nf + no)];
        if nf + no == 0 {
            rows.extend(
                [
                    "No threads yet.",
                    "Start one from the prompt;",
                    "its children and subagents",
                    "are listed here.",
                ]
                .map(Row::Note),
            );
            return rows;
        }
        if nf > 0 {
            self.section(&mut rows, "family", "Current", family);
        }
        if no > 0 {
            self.section(&mut rows, "active", "Active", others);
        } else if nf <= 2 {
            rows.push(Row::Note("Nothing else is running."));
        }
        rows
    }

    // ---- when it is there ------------------------------------------------------------------

    /// Where the sidebar goes in `all`, if it is shown and the terminal has room.
    pub(super) fn side_area(&mut self, all: Rect) -> Option<Rect> {
        self.side.last_w = all.width;
        let s = &self.side;
        let on = s.shown && all.width >= MIN && (s.manual || all.width >= WIDE) && all.height >= 8;
        on.then(|| Rect::new(all.x, all.y, (all.width / 3).clamp(24, WIDTH), all.height))
    }

    /// Nothing was drawn: no hit areas, no keys.
    pub(super) fn side_hide(&mut self) {
        self.side.rect = Rect::default();
        self.side.drawn.clear();
        self.side.focus = false;
    }

    /// The clock must tick for the spinners and the elapsed times in the column.
    pub(super) fn side_spins(&self) -> bool {
        self.side.rect.width > 0 && self.threads.iter().any(|t| t.state == State::Running)
    }

    /// Ctrl+b: show it (the keys go to it), or hide it. Hiding it by hand is final for the thread
    /// it was hidden on: nothing opens it again there.
    pub(super) fn side_toggle(&mut self) {
        let here = self.current.clone().unwrap_or_default();
        let s = &mut self.side;
        if s.rect.width > 0 {
            (s.shown, s.manual, s.focus) = (false, false, false);
            (s.rect, s.drawn) = (Rect::default(), vec![]);
            s.declined.insert(here);
        } else if s.last_w < MIN {
            self.status = format!("the sidebar needs {MIN} columns");
        } else {
            (s.shown, s.manual, s.focus, s.snap, s.free) = (true, true, true, true, false);
            s.declined.remove(&here);
        }
    }

    /// Remembers what the thread list holds; with `may_open`, opens the sidebar when something the
    /// user would want to see has appeared since: a child under the open thread, a program.
    pub(super) fn side_track(&mut self, may_open: bool) {
        let here = self.current.clone().unwrap_or_default();
        let kids = self.current.as_deref().map(|id| self.kids_of(id).len());
        let progs: HashSet<String> = self
            .threads
            .iter()
            .filter(|t| t.archived_at.is_none() && self.host_of(&t.id).is_none())
            .filter_map(|t| match &t.role {
                Role::Coordinator { program } => Some(program.clone()),
                _ => None,
            })
            .collect();
        let s = &mut self.side;
        let child = kids.zip(s.kids.get(&here)).is_some_and(|(n, was)| n > *was);
        let started = progs.iter().any(|p| !s.progs.contains(p));
        if s.seeded && may_open && (child || started) && !s.declined.contains(&here) {
            s.shown = true;
        }
        if let Some(n) = kids {
            s.kids.insert(here, n);
        }
        (s.progs, s.seeded) = (progs, true);
    }

    // ---- keys, mouse -------------------------------------------------------------------------

    /// A key for the sidebar; `false`: it is not for it.
    pub(super) fn side_key(&mut self, k: KeyEvent) -> bool {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('b') {
            self.side_toggle();
            return true;
        }
        if !self.side.focus {
            return false;
        }
        if self.side.rect.width == 0 {
            self.side.focus = false;
            return false;
        }
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            self.side.focus = false;
            return false;
        }
        match k.code {
            KeyCode::Up => self.side_step(false, 1),
            KeyCode::Down => self.side_step(true, 1),
            KeyCode::PageUp => self.side_step(false, 5),
            KeyCode::PageDown => self.side_step(true, 5),
            KeyCode::Home => self.side_step(false, usize::MAX),
            KeyCode::End => self.side_step(true, usize::MAX),
            KeyCode::Enter => {
                if let Some(t) = self.side.drawn.get(self.side.sel).cloned().flatten() {
                    self.side_go(t);
                }
            }
            KeyCode::Esc => self.side.focus = false,
            // What is typed goes to the prompt.
            _ => {
                self.side.focus = false;
                return false;
            }
        }
        true
    }

    /// The cursor `n` rows of targets down (or up); the view follows it.
    fn side_step(&mut self, down: bool, n: usize) {
        let s = &mut self.side;
        let targets: Vec<usize> = (0..s.drawn.len())
            .filter(|i| s.drawn[*i].is_some())
            .collect();
        let at = targets.iter().position(|i| *i == s.sel).unwrap_or(0);
        let to = if down {
            at.saturating_add(n).min(targets.len().saturating_sub(1))
        } else {
            at.saturating_sub(n)
        };
        if let Some(i) = targets.get(to) {
            s.sel = *i;
        }
    }

    fn side_go(&mut self, t: Target) {
        // A section folds, a `N more` row opens or closes: the cursor stays in the column.
        match t {
            Target::Section(key) => {
                let s = &mut self.side;
                if !s.collapsed.remove(key) {
                    s.collapsed.insert(key);
                }
                return;
            }
            Target::More(key) => {
                let s = &mut self.side;
                if !s.expanded.remove(key) {
                    s.expanded.insert(key);
                } else {
                    s.reseat = Some(key);
                }
                return;
            }
            _ => {}
        }
        self.side.focus = false;
        self.side.free = false;
        match t {
            Target::Thread(id) => {
                if self.current.as_deref() != Some(&id) {
                    self.open_thread(id);
                }
            }
            Target::Program(slug) => self.open_program(&slug),
            Target::Section(_) | Target::More(_) => {}
        }
    }

    /// A click on row `i` of what was drawn.
    pub(super) fn side_click(&mut self, i: usize) {
        if let Some(t) = self.side.drawn.get(i).cloned().flatten() {
            self.side_go(t);
        }
    }

    /// The wheel over the sidebar scrolls it; `false`: the pointer is elsewhere.
    pub(super) fn side_wheel(&mut self, at: Position, up: bool) -> bool {
        if !self.side.rect.contains(at) {
            return false;
        }
        let s = &mut self.side;
        s.top = if up {
            s.top.saturating_sub(STEP)
        } else {
            s.top + STEP
        };
        s.free = true;
        true
    }

    // ---- drawing ---------------------------------------------------------------------------------

    /// The lines of a thread row, after the Figma design: a state glyph, the title, and under it
    /// `agent · state time` (`claude · running 1m12s`, `grok · needs you`, `claude · done`,
    /// `claude · idle 2h`, `claude · on mikrus`). A thread that waits for the user is a card (see
    /// `card`), the rest are two lines; a selected row has its bar on both.
    fn thread_lines(
        &self,
        t: &Thread,
        depth: usize,
        w: usize,
        state: RowState,
    ) -> Vec<Line<'static>> {
        let here = self.current.as_deref() == Some(&t.id);
        let host = self.host_of(&t.id).map(|i| self.peers[i].name.as_str());
        let since = self.ripd_now() - t.updated_at;
        let idle_for = if t.updated_at > 0 {
            format!("idle {}", age(since))
        } else {
            "idle".into()
        };
        let (glyph, what) = match t.state {
            State::Running => {
                let time = self.act.get(&t.id).map(|a| duration(a.start.elapsed()));
                (
                    self.dot(t.state),
                    format!("running {}", time.unwrap_or_default()),
                )
            }
            State::AwaitingApproval => (self.dot(t.state), "needs you".to_string()),
            State::Failed => (self.dot(t.state), "failed".to_string()),
            State::Idle => match host {
                Some(h) => (Span::styled(remote(), th::ACCENT.fg()), format!("on {h}")),
                None if t.updated_at > 0 && since < DONE_MS => {
                    (Span::styled(icon(Icon::Check), th::OK.fg()), "done".into())
                }
                None => (Span::styled(hollow(), th::MUTED.fg()), idle_for),
            },
        };
        // A remote thread that is not quiet names its machine after the agent.
        let at = match host {
            Some(h) if t.state != State::Idle => format!("@{h}"),
            _ => String::new(),
        };
        let sub = format!("{}{at} · {}", provider_name(&t.provider), what.trim_end());
        let title = Span::styled(
            self.label(t),
            if here {
                th::TEXT.fg().bold()
            } else {
                th::TEXT.fg()
            },
        );
        if t.state == State::AwaitingApproval {
            return card(depth, w, state, glyph, title, sub);
        }
        let indent = || Span::raw("  ".repeat(depth));
        vec![
            layout::barred(
                vec![indent(), glyph, Span::raw(" "), title],
                vec![],
                w,
                1,
                state,
            ),
            layout::barred(
                vec![indent(), Span::raw("  "), Span::styled(sub, th::MUTED.fg())],
                vec![],
                w,
                1,
                state,
            ),
        ]
    }

    /// The row's look: the cursor while the sidebar has the keys, else the open thread; the
    /// pointer's row under both.
    fn side_state(&self, i: usize, here: bool, pointer: Hit) -> RowState {
        let s = &self.side;
        if s.focus && s.sel == i || !s.focus && here {
            RowState::Selected
        } else if self.hover == Some(pointer) {
            RowState::Hover
        } else {
            RowState::Rest
        }
    }

    /// `▾ Active 3 ───────`: the chevron and the label muted and bold, the count fainter, a rule to
    /// the end. The cursor makes the label the accent, the pointer the text colour.
    fn section_head(
        &self,
        i: usize,
        key: &str,
        label: &str,
        count: usize,
        w: usize,
    ) -> Line<'static> {
        let chevron = if self.side.collapsed.contains(key) {
            Icon::Chevron
        } else {
            Icon::ChevronDown
        };
        let on = self.side.focus && self.side.sel == i;
        let name = if on {
            th::ACCENT.fg().bold()
        } else if self.hover == Some(Hit::SideHead(i)) {
            th::TEXT.fg().bold()
        } else {
            th::MUTED.fg().bold()
        };
        let used = 3 + label.width() + 1 + count.to_string().width() + 1;
        Line::from(vec![
            Span::raw(" "),
            Span::styled(icon(chevron), th::MUTED.fg()),
            Span::raw(" "),
            Span::styled(label.to_string(), name),
            Span::styled(format!(" {count}"), th::FAINT.fg()),
            Span::styled(
                format!(" {}", "─".repeat(w.saturating_sub(used + 1))),
                th::BORDER.fg(),
            ),
        ])
    }

    pub(super) fn draw_side(&mut self, f: &mut Frame, rect: Rect) {
        let rows = self.side_rows();
        let w = rect.width.saturating_sub(1) as usize;
        let room = rect.height.saturating_sub(1) as usize;
        let mut drawn = Vec::with_capacity(rows.len());
        // Each line with the row it belongs to (`FILL`: none, a gap between sections).
        const FILL: usize = usize::MAX;
        let mut lines: Vec<(usize, Line<'static>)> = vec![];
        let mut here = None;
        for (i, row) in rows.iter().enumerate() {
            match row {
                Row::Head(n) => {
                    // The label of the Figma design: capitals, muted; the count stays quiet.
                    let right = n.to_string();
                    let gap = w.saturating_sub(1 + "THREADS".len() + right.len() + 1);
                    lines.push((
                        i,
                        Line::from(vec![
                            Span::raw(" "),
                            Span::styled("THREADS", th::MUTED.fg()),
                            Span::raw(" ".repeat(gap)),
                            Span::styled(right, th::FAINT.fg()),
                            Span::raw(" "),
                        ]),
                    ));
                    lines.push((FILL, Line::default()));
                    drawn.push(None);
                }
                Row::Section { key, label, count } => {
                    if lines.last().is_some_and(|(r, _)| *r != FILL) {
                        lines.push((FILL, Line::default()));
                    }
                    lines.push((i, self.section_head(i, key, label, *count, w)));
                    drawn.push(Some(Target::Section(key)));
                }
                Row::More { key, hidden, open } => {
                    let state = self.side_state(i, false, Hit::SideHead(i));
                    let (sign, text) = if *open {
                        ("-", "show fewer".to_string())
                    } else {
                        ("+", format!("{hidden} more"))
                    };
                    let left = vec![
                        Span::raw(" "),
                        Span::styled(sign, th::FAINT.fg()),
                        Span::raw(" "),
                        Span::styled(text, th::MUTED.fg()),
                    ];
                    lines.push((i, layout::barred(left, vec![], w, 1, state)));
                    drawn.push(Some(Target::More(key)));
                }
                Row::Note(n) => {
                    let text = format!(" {n}");
                    lines.push((i, Line::styled(super::ui::clip(&text, w), th::MUTED.fg())));
                    drawn.push(None);
                }
                Row::Prog {
                    slug,
                    working,
                    total,
                } => {
                    let state = self.side_state(i, false, Hit::SideProg(i));
                    let left = vec![
                        Span::raw(" "),
                        Span::styled(icon(Icon::Subagent), th::ACCENT.fg()),
                        Span::raw(" "),
                        Span::styled(slug.clone(), th::TEXT.fg().bold()),
                    ];
                    let right = Span::styled(format!("{working}/{total}"), th::MUTED.fg());
                    lines.push((i, layout::barred(left, vec![right], w, 1, state)));
                    drawn.push(Some(Target::Program(slug.clone())));
                }
                Row::Thread { id, depth } => {
                    let Some(t) = self.threads.iter().find(|t| &t.id == id) else {
                        drawn.push(None);
                        continue;
                    };
                    let is_here = self.current.as_deref() == Some(id.as_str());
                    if is_here {
                        here = Some(i);
                    }
                    let state = self.side_state(i, is_here, Hit::Side(i));
                    for l in self.thread_lines(t, *depth, w, state) {
                        lines.push((i, l));
                    }
                    // One blank line between rows.
                    lines.push((FILL, Line::default()));
                    drawn.push(Some(Target::Thread(id.clone())));
                }
            }
        }
        // A section folded again: the cursor goes with its `N more` row.
        if let Some(key) = self.side.reseat.take()
            && let Some(at) = drawn.iter().position(|t| *t == Some(Target::More(key)))
        {
            self.side.sel = at;
        }
        // The cursor starts on the open thread (else the first row that opens something).
        if self.side.snap {
            self.side.snap = false;
            self.side.sel = here
                .or_else(|| drawn.iter().position(Option::is_some))
                .unwrap_or(0);
        }
        // The view follows the cursor, or the open thread until the wheel took it away.
        let follow = if self.side.focus {
            Some(self.side.sel)
        } else if self.side.free {
            None
        } else {
            here
        };
        let mut top = self.side.top;
        if let Some(row) = follow {
            let first = lines.iter().position(|(r, _)| *r == row);
            let last = lines.iter().rposition(|(r, _)| *r == row);
            if let (Some(first), Some(last)) = (first, last) {
                if first < top {
                    top = first;
                } else if last >= top + room {
                    top = last + 1 - room.min(last + 1);
                }
            }
        }
        top = top.min(lines.len().saturating_sub(room));
        self.side.top = top;

        // No fill: the column is the terminal's own background.
        let x = rect.x;
        // A row is one hit area, over the lines of it that are in view.
        let mut spans: Vec<(usize, u16, u16)> = vec![];
        for (k, (row, line)) in lines.into_iter().enumerate().skip(top).take(room) {
            let y = rect.y + (k - top) as u16;
            match spans.last_mut() {
                Some((r, _, n)) if *r == row => *n += 1,
                _ => spans.push((row, y, 1)),
            }
            f.render_widget(line, Rect::new(x, y, w as u16, 1));
        }
        for (row, y, n) in spans {
            let at = Rect::new(x, y, w as u16, n);
            match drawn.get(row) {
                Some(Some(Target::Thread(_))) => self.hit(at, Hit::Side(row)),
                Some(Some(Target::Program(_))) => self.hit(at, Hit::SideProg(row)),
                Some(Some(Target::Section(_) | Target::More(_))) => {
                    self.hit(at, Hit::SideHead(row))
                }
                _ => {}
            }
        }
        // The footer grammar of the rest of the screen; the arrows go first when the column is narrow.
        let items: &[(&str, &str)] = if self.side.focus {
            &[("Enter", "open"), ("Esc", "back"), ("↑↓", "move")]
        } else {
            &[("Ctrl+b", "hide")]
        };
        let mut foot = hints(items, w.saturating_sub(2));
        foot.spans.insert(0, Span::raw(" "));
        f.render_widget(foot, Rect::new(x, rect.bottom() - 1, w as u16, 1));
        for y in rect.top()..rect.bottom() {
            f.render_widget(
                Line::styled("│", th::BORDER.fg()),
                Rect::new(rect.right() - 1, y, 1, 1),
            );
        }
        self.side.rect = rect;
        self.side.drawn = drawn;
    }

    /// The thread sidebar is shown for the screen that is drawn (and not hidden by a test).
    #[cfg(test)]
    pub(super) fn side_open(&self) -> bool {
        self.side.shown
    }
}
