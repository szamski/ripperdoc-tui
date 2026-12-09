//! The thread sidebar: a column on the left of Home and the thread, laid out 1:1 after the user's
//! Figma design (node `4:28`, "thread sidebar"): a muted `THREADS` label, then every thread of this
//! client as one flat list, newest first with what works or waits for the user before the rest and a
//! child indented under its parent. A thread is a state glyph and two lines, the title and
//! `agent · state time`, with two blank lines between rows (a thread that is idle while its
//! background subagents run is not `done`: it spins and says `waiting · 2 agents`). Under the open thread its subagents are
//! listed the same way, indented like a child (a spinner, check or cross, the task, and under it
//! `running · 1m12s`; the same rows and data as the right card, `panel::agents`), running first, at
//! most `panel::SHOWN` and a muted `+ N more` for the rest (the card has them all). Subagents are
//! not threads: a click or Enter on one opens the agent's view, as the card does, and the card is
//! not needed for it (it only has room on a wide terminal). `Ctrl+b` opens it (and gives it the keys),
//! `Ctrl+b` again hides it.
//!
//! The row that is selected is a card, the shape of the one the design gives the thread that needs
//! you: a rounded box with its border in the colour of the thread's state (magenta when it needs
//! you, yellow while it works, green when it is done, the strong line colour when it is quiet) on a
//! faint tint of it. The open thread is that card; the keyboard cursor, while the sidebar has the
//! keys, is the card with a stronger tint; the row under the pointer has a faint raised ground and no
//! border. A thread that needs you and is not selected has only the magenta glyph and second line.
//! A card's edges take the blank line next to its own row (the first of the two below it, the
//! second above it), so the rows do not move when the selection does and one full blank line is
//! left between the card and its neighbours. A click or Enter opens the thread; the header row of an
//! orchestrate program opens its program view (`orch`). The wheel scrolls it.
//!
//! The data is the thread list the TUI already follows (`threads.subscribe`) and the activity ripd
//! sends for running threads: nothing is polled.
//!
//! It is hidden by default. It opens by itself, once per event, when a child thread appears under
//! the open thread, a subagent of the open thread starts (`side_news`) or an orchestrate program
//! starts; not on a terminal under `WIDE` columns (there only `Ctrl+b` shows it, down to `MIN`
//! columns), and not again for a thread it was closed on by hand.
//!
//! The overflow row ported from Grok Build (Apache-2.0) `xai-grok-pager/src/views/dashboard/
//! render.rs` (`render_idle_overflow`): the list shows `CAP` threads and folds the quiet ones beyond
//! them under `+ N more`; what works, waits for the user or is on the way to the open thread is
//! never folded. The tree and the toggle follow T3 Code's thread sidebar
//! (`apps/web/src/components/Sidebar.tsx`: threads grouped under their parent, a toggle that hides
//! the column).

use super::{
    App, Hit,
    chat::duration,
    icons::{self, Icon, icon},
    layout::{self, RowState},
    panel::SHOWN,
    theme as th,
    tools::Sub,
    ui::{clip, hints, provider_name},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Position, Rect},
    style::Style,
    text::{Line, Span},
};
use rip_proto::{Role, State, Thread};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

/// The widest the column is, and what the terminal must have for it to open by itself and, at
/// all, for `Ctrl+b` to show it.
const WIDTH: u16 = 32;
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
    /// A subagent of the open thread (its id): opens the agent's view.
    Agent(String),
    /// The `+ N more` row: lists the rest, or folds it again.
    More,
}

enum Row {
    /// The `THREADS` label.
    Head,
    More {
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
    /// A subagent of the open thread, as a child of it would be.
    Agent {
        id: String,
        sub: Box<Sub>,
        depth: usize,
    },
    /// `+ N more`: the subagents past `SHOWN` (a note, the card lists them all).
    AgentMore {
        n: usize,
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
    /// The list shows every thread; `reseat`: the cursor goes back to the `+ N more` row at the
    /// next draw (the list was folded again).
    pub(super) expanded: bool,
    reseat: bool,
}

fn parent_of(t: &Thread) -> Option<&str> {
    match &t.role {
        Role::Worker { parent, .. } => Some(parent),
        _ => t.created_by.as_deref(),
    }
}

/// An idle thread whose subagents still run in the background: not `done`, it waits for them.
pub(super) fn waits(t: &Thread) -> bool {
    t.state == State::Idle && t.agents_running > 0
}

/// `waiting · 2 agents`: what a thread that `waits` says it does.
pub(super) fn waiting_for(t: &Thread) -> String {
    let n = t.agents_running;
    format!("waiting · {n} agent{}", if n == 1 { "" } else { "s" })
}

fn working(t: &Thread) -> bool {
    matches!(t.state, State::Running | State::AwaitingApproval) || waits(t)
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

/// What the keys, the open thread and the pointer make of a row.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Look {
    Rest,
    /// The row under the pointer: a faint raised ground, no border.
    Hover,
    /// The open thread: the card.
    Open,
    /// The keyboard cursor: the card with a stronger tint.
    Cursor,
}

/// A thread row: its two lines, and for a card the edges above and below them (they are the blank
/// lines between rows, see `draw_side`).
struct Block {
    top: Option<Line<'static>>,
    body: Vec<Line<'static>>,
    bottom: Option<Line<'static>>,
}

/// A row that is not a thread (`+ N more`, a program): `left`, `right` flush against the end.
fn flat(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    w: usize,
    look: Look,
) -> Line<'static> {
    let (l, r): (usize, usize) = (
        left.iter().map(Span::width).sum(),
        right.iter().map(Span::width).sum(),
    );
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(w.saturating_sub(l + r + 1))));
    spans.extend(right);
    spans.push(Span::raw(" "));
    let line = Line::from(spans);
    match look {
        Look::Cursor | Look::Open => th::lift(line),
        Look::Hover => th::hover(line),
        Look::Rest => line,
    }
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

    /// The order of the list: what works or waits for the user (or has something under it that
    /// does) first, then the rest, each the newest first.
    fn rank(&self, t: &Thread) -> (bool, Reverse<i64>) {
        (
            !(working(t) || self.active_below(t, 0)),
            Reverse(t.updated_at),
        )
    }

    /// `t` and what is under it: its subagents when it is the open thread, then each child under
    /// its parent. `subs` are the agents of the open thread.
    fn walk(&self, t: &Thread, depth: usize, subs: &[(String, Sub)], rows: &mut Vec<Row>) {
        rows.push(Row::Thread {
            id: t.id.clone(),
            depth,
        });
        if depth >= DEPTH {
            return;
        }
        if self.current.as_deref() == Some(&t.id) {
            for (id, sub) in subs.iter().take(SHOWN) {
                rows.push(Row::Agent {
                    id: id.clone(),
                    sub: Box::new(sub.clone()),
                    depth: depth + 1,
                });
            }
            // ponytail: a note; the card lists them all. A toggle like the thread list's when the
            // sidebar is the only place to reach the rest.
            if subs.len() > SHOWN {
                rows.push(Row::AgentMore {
                    n: subs.len() - SHOWN,
                    depth: depth + 1,
                });
            }
        }
        let mut kids = self.kids_of(&t.id);
        kids.sort_by_key(|k| self.rank(k));
        for k in kids {
            self.walk(k, depth + 1, subs, rows);
        }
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

    /// `items` (thread rows in tree order), the quiet ones past `CAP` folded under `+ N more`
    /// unless the list was opened. Nothing is hidden that works, waits for the user or is on the
    /// way to the open thread.
    fn fold(&self, rows: &mut Vec<Row>, items: Vec<Row>) {
        let chain = self.chain();
        let quiet = |id: &str| {
            self.threads
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| !(working(t) || chain.contains(id) || self.active_below(t, 0)))
        };
        // The rows that fold when the list is not opened: the quiet ones past the cap.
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
        let open = self.side.expanded;
        let fold = !open && hidden >= MIN_FOLD;
        for (row, hide) in items.into_iter().zip(folds) {
            if !(fold && hide) {
                rows.push(row);
            }
        }
        if fold || (open && hidden >= MIN_FOLD) {
            rows.push(Row::More { hidden, open });
        }
    }

    /// Every thread of this client, flat: the tops of the families in `rank` order, children
    /// nested under their parent, the open thread's subagents (`subs`) under it.
    fn side_rows(&self, subs: &[(String, Sub)]) -> Vec<Row> {
        let live: Vec<&Thread> = self
            .threads
            .iter()
            .filter(|t| t.archived_at.is_none())
            .collect();
        let known = |id: &str| live.iter().any(|t| t.id == id);
        let mut tops: Vec<&Thread> = live
            .iter()
            .copied()
            .filter(|t| parent_of(t).is_none_or(|p| !known(p)))
            .collect();
        tops.sort_by_key(|t| self.rank(t));
        let mut items = vec![];
        for t in tops {
            if let Role::Coordinator { program } = &t.role {
                let ws = self.workers_of(program);
                items.push(Row::Prog {
                    slug: program.clone(),
                    working: ws.iter().filter(|w| w.state == State::Running).count(),
                    total: ws.len(),
                });
            }
            self.walk(t, 0, subs, &mut items);
        }
        let mut rows = vec![Row::Head];
        if !items.iter().any(|r| matches!(r, Row::Thread { .. })) {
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
        self.fold(&mut rows, items);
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
        let agents = self.panel.running_agents(self.current.as_deref());
        self.side.rect.width > 0
            && (agents
                || self
                    .threads
                    .iter()
                    .any(|t| t.state == State::Running || waits(t)))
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

    /// A subagent of the open thread has started: opens the sidebar, where it is listed under the
    /// thread, by the rules a new child thread has (not for a thread it was closed on by hand).
    pub(super) fn side_news(&mut self) {
        let here = self.current.clone().unwrap_or_default();
        if self.side.seeded && !self.side.declined.contains(&here) {
            self.side.shown = true;
        }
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
        // `+ N more` lists the rest or folds it again: the cursor stays in the column.
        let s = &mut self.side;
        if t == Target::More {
            s.expanded = !s.expanded;
            s.reseat = !s.expanded;
            return;
        }
        s.focus = false;
        s.free = false;
        match t {
            Target::Thread(id) => {
                if self.current.as_deref() != Some(&id) {
                    self.open_thread(id);
                }
            }
            Target::Program(slug) => self.open_program(&slug),
            Target::Agent(id) => self.open_agent_id(&id),
            Target::More => {}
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
    /// `claude · idle 2h`, `claude · on vps`, `claude · waiting · 2 agents`). The selected row (`look`) is a card in the colour
    /// of its state, the pointer's row has a faint ground; a thread that needs you has its second
    /// line in the attention colour whatever the look.
    fn thread_lines(&self, t: &Thread, depth: usize, w: usize, look: Look) -> Block {
        let here = self.current.as_deref() == Some(&t.id);
        let host = self.host_of(&t.id).map(|i| self.peers[i].name.as_str());
        let since = self.ripd_now() - t.updated_at;
        let idle_for = if t.updated_at > 0 {
            format!("idle {}", age(since))
        } else {
            "idle".into()
        };
        let (glyph, what, tone) = match t.state {
            State::Running => {
                let time = self.act.get(&t.id).map(|a| duration(a.start.elapsed()));
                (
                    self.dot(t.state),
                    format!("running {}", time.unwrap_or_default()),
                    Some(th::RUNNING),
                )
            }
            State::AwaitingApproval => (
                self.dot(t.state),
                "needs you".to_string(),
                Some(th::ATTENTION),
            ),
            State::Failed => (self.dot(t.state), "failed".to_string(), Some(th::ERROR)),
            State::Idle if waits(t) => {
                (self.dot(State::Running), waiting_for(t), Some(th::RUNNING))
            }
            State::Idle => match host {
                Some(h) => (
                    Span::styled(remote(), th::ACCENT.fg()),
                    format!("on {h}"),
                    None,
                ),
                None if t.updated_at > 0 && since < DONE_MS => (
                    Span::styled(icon(Icon::Check), th::OK.fg()),
                    "done".into(),
                    Some(th::OK),
                ),
                None => (Span::styled(hollow(), th::MUTED.fg()), idle_for, None),
            },
        };
        // A remote thread that is not quiet names its machine after the agent.
        let at = match host {
            Some(h) if t.state != State::Idle || waits(t) => format!("@{h}"),
            _ => String::new(),
        };
        let sub = format!("{}{at} · {}", provider_name(&t.provider), what.trim_end());
        // The pointer's row gets the card's edge rows too (plain ground), so its box is the card's.
        let edges = look != Look::Rest;
        let (edge, fill) = match look {
            Look::Open | Look::Cursor => {
                let (e, f) = layout::card_tones(tone, look == Look::Cursor);
                (Some(e), f)
            }
            Look::Hover => (None, th::HOVER.bg_style()),
            Look::Rest => (None, Style::new()),
        };
        let cell = layout::Cell::new(depth, w, edge, fill);
        // The glyph, its gap and a column that stays free.
        let room = cell.inner.saturating_sub(4);
        // `claude · waiting · 2 agents` does not fit a column of 24: without the agent's name.
        let sub = if waits(t) && sub.chars().count() > room {
            what.clone()
        } else {
            sub
        };
        // The open thread is bold while the cursor is elsewhere; its card says it otherwise.
        let title = if here && look != Look::Open {
            th::TEXT.fg().bold()
        } else {
            th::TEXT.fg()
        };
        let sub_color = if t.state == State::AwaitingApproval {
            th::ATTENTION.fg()
        } else {
            th::MUTED.fg()
        };
        Block {
            top: edges.then(|| cell.rule(true)),
            body: vec![
                cell.row(vec![
                    Span::raw(" "),
                    glyph,
                    Span::raw(" "),
                    Span::styled(clip(&self.label(t), room), title),
                ]),
                cell.row(vec![
                    Span::raw("   "),
                    Span::styled(clip(&sub, room), sub_color),
                ]),
            ],
            bottom: edges.then(|| cell.rule(false)),
        }
    }

    /// The row's look: the cursor while the sidebar has the keys, else the open thread; the
    /// pointer's row under both.
    fn side_look(&self, i: usize, here: bool, pointer: Hit) -> Look {
        let s = &self.side;
        if s.focus && s.sel == i {
            Look::Cursor
        } else if !s.focus && here {
            Look::Open
        } else if self.hover == Some(pointer) {
            Look::Hover
        } else {
            Look::Rest
        }
    }

    pub(super) fn draw_side(&mut self, f: &mut Frame, rect: Rect) {
        let subs = self.agents();
        let rows = self.side_rows(&subs);
        let w = rect.width.saturating_sub(1) as usize;
        let room = rect.height.saturating_sub(1) as usize;
        let mut drawn = Vec::with_capacity(rows.len());
        // Each line with the row it belongs to (`FILL`: none, a gap between rows).
        const FILL: usize = usize::MAX;
        let mut lines: Vec<(usize, Line<'static>)> = vec![];
        let mut here = None;
        // The bottom edge of the card above: it is drawn on the first of the two blank lines
        // between the rows, a card's top edge on the second, so a card does not move what is around
        // it and keeps one blank line from its neighbours.
        let mut closing: Option<(usize, Line<'static>)> = None;
        // The two lines between two rows: the card's closing edge (else a blank), then the top
        // edge of the card below (else a blank).
        let gap = |lines: &mut Vec<(usize, Line<'static>)>,
                   closing: &mut Option<(usize, Line<'static>)>,
                   top: Option<(usize, Line<'static>)>| {
            lines.push(closing.take().unwrap_or_else(|| (FILL, Line::default())));
            lines.push(top.unwrap_or_else(|| (FILL, Line::default())));
        };
        for (i, row) in rows.iter().enumerate() {
            if !matches!(
                row,
                Row::Head
                    | Row::Thread { .. }
                    | Row::Agent { .. }
                    | Row::AgentMore { .. }
                    | Row::Note(_)
            ) {
                gap(&mut lines, &mut closing, None);
            }
            match row {
                Row::Head => {
                    // The label of the Figma design: capitals, muted.
                    lines.push((
                        i,
                        Line::from(vec![
                            Span::raw(" "),
                            Span::styled("THREADS", th::MUTED.fg()),
                        ]),
                    ));
                    drawn.push(None);
                }
                Row::More { hidden, open } => {
                    let look = self.side_look(i, false, Hit::SideHead(i));
                    let text = if *open {
                        "show fewer".to_string()
                    } else {
                        format!("{hidden} more")
                    };
                    let left = vec![
                        Span::raw(" "),
                        Span::styled(if *open { "-" } else { "+" }, th::FAINT.fg()),
                        Span::raw(" "),
                        Span::styled(text, th::MUTED.fg()),
                    ];
                    lines.push((i, flat(left, vec![], w, look)));
                    drawn.push(Some(Target::More));
                }
                Row::Note(n) => {
                    // The first note leaves a line under the label.
                    if i == 1 {
                        lines.push((FILL, Line::default()));
                    }
                    let text = format!(" {n}");
                    lines.push((i, Line::styled(clip(&text, w), th::MUTED.fg())));
                    drawn.push(None);
                }
                Row::Prog {
                    slug,
                    working,
                    total,
                } => {
                    let look = self.side_look(i, false, Hit::SideProg(i));
                    let left = vec![
                        Span::raw(" "),
                        Span::styled(icon(Icon::Subagent), th::ACCENT.fg()),
                        Span::raw(" "),
                        Span::styled(clip(slug, w.saturating_sub(9)), th::TEXT.fg().bold()),
                    ];
                    let right = Span::styled(format!("{working}/{total}"), th::MUTED.fg());
                    lines.push((i, flat(left, vec![right], w, look)));
                    drawn.push(Some(Target::Program(slug.clone())));
                }
                Row::Agent { id, sub, depth } => {
                    // Drawn like a thread row, indented under its thread: the cursor's card, or
                    // the pointer's ground, is a box of the card's size, edges included.
                    let look = self.side_look(i, false, Hit::Side(i));
                    let (edge, fill) = match look {
                        Look::Cursor | Look::Open => {
                            let (e, f) = layout::card_tones(None, true);
                            (Some(e), f)
                        }
                        Look::Hover => (None, th::HOVER.bg_style()),
                        Look::Rest => (None, Style::new()),
                    };
                    let cell = layout::Cell::new(*depth, w, edge, fill);
                    let edges = look != Look::Rest;
                    gap(
                        &mut lines,
                        &mut closing,
                        edges.then(|| (i, cell.rule(true))),
                    );
                    for l in self.agent_row(sub, self.ripd_now(), cell.inner, RowState::Rest) {
                        lines.push((i, cell.row(l.spans)));
                    }
                    closing = edges.then(|| (i, cell.rule(false)));
                    drawn.push(Some(Target::Agent(id.clone())));
                }
                Row::AgentMore { n, depth } => {
                    gap(&mut lines, &mut closing, None);
                    let text = format!("{}+ {n} more", " ".repeat(2 + 2 * depth + 3));
                    lines.push((i, Line::styled(clip(&text, w), th::MUTED.fg())));
                    drawn.push(None);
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
                    let look = self.side_look(i, is_here, Hit::Side(i));
                    let block = self.thread_lines(t, *depth, w, look);
                    gap(&mut lines, &mut closing, block.top.map(|t| (i, t)));
                    lines.extend(block.body.into_iter().map(|l| (i, l)));
                    closing = block.bottom.map(|b| (i, b));
                    drawn.push(Some(Target::Thread(id.clone())));
                }
            }
        }
        lines.extend(closing.take());
        // The list folded again: the cursor goes with its `+ N more` row.
        if std::mem::take(&mut self.side.reseat)
            && let Some(at) = drawn.iter().position(|t| *t == Some(Target::More))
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
                Some(Some(Target::Agent(_))) => self.hit(at, Hit::Side(row)),
                Some(Some(Target::More)) => self.hit(at, Hit::SideHead(row)),
                _ => {}
            }
        }
        // The design has nothing under the list; only while the column has the keys does it say which.
        if self.side.focus {
            let mut foot = hints(
                &[("Enter", "open"), ("Esc", "back"), ("↑↓", "move")],
                w.saturating_sub(2),
            );
            foot.spans.insert(0, Span::raw(" "));
            f.render_widget(foot, Rect::new(x, rect.bottom() - 1, w as u16, 1));
        }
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
