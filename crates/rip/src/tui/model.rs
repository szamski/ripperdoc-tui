//! The agent layer of a thread (ctrl+p, or a click on the agent and model in the prompt's caption):
//! which agent answers, with which model and effort, from the thread's next turn on. Three rows
//! of options, the chosen one in brackets; `App::apply_model` sends it to ripd (`thread.switch`).

use super::{
    Hit,
    layout::{RowState, selectable},
    modal, settings, theme as th,
    ui::{clip, short_path, wrap},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};
use rip_proto::{
    CLAUDE_EFFORTS, CLAUDE_MODELS, Provider, Thread, claude_model_label, orch::ProviderChoice,
};
use std::cell::RefCell;

const DEFAULT: &str = "default";
const OFF_ON: [&str; 2] = ["off", "on"];
const WIDE: u16 = 72;

/// What a row of the layer sets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Agent,
    Model,
    Effort,
    Mode,
    Worktree,
    Host,
    Dir,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Agent => "Agent",
            Kind::Model => "Model",
            Kind::Effort => "Effort",
            Kind::Mode => "Mode",
            Kind::Worktree => "Worktree",
            Kind::Host => "Host",
            Kind::Dir => "Dir",
        }
    }
}

/// The machines a new thread can start on (see `App::host_choices`): the first is the session's
/// own. A machine that does not answer is listed but cannot be picked.
pub struct Hosts {
    pub list: Vec<(String, bool)>,
    /// Index in `list` of the machine new threads go to now, and its folder when it is a saved host.
    pub at: usize,
    pub dir: Option<String>,
    /// The folders of each machine.
    pub dirs: Vec<Vec<String>>,
}

pub struct Pick {
    pub thread: String,
    agents: Vec<&'static str>,
    agent: usize,
    models: Vec<String>,
    model: usize,
    efforts: Vec<String>,
    effort: usize,
    row: usize,
    /// The layer of Home, for the next new thread: it has a Mode row, and `thread` is empty.
    next: bool,
    mode: String,
    /// The next new thread works in a git worktree of its own (Home's layer only).
    worktree: bool,
    /// Over `--remote` or on a saved host: the project folders ripd knows (the local cwd means
    /// nothing there).
    dirs: Vec<String>,
    dir: usize,
    /// More than one machine: the Host row, and the folders of each (`dirs` is the picked one's).
    hosts: Option<Hosts>,
    /// The options of the row, listed under it: the one the list is on.
    open: Option<usize>,
}

pub enum Act {
    Stay,
    Close,
    Apply,
}

impl Pick {
    /// `installed`: claude and grok are on ripd's PATH. The agent the thread has now is always
    /// offered, so the row never lies about it.
    pub fn new(t: &Thread, installed: (bool, bool)) -> Self {
        let mut agents = vec![];
        let now = match &t.provider {
            Provider::Claude { .. } => "claude",
            Provider::Acp { .. } => "grok",
        };
        if installed.0 || now == "claude" {
            agents.push("claude");
        }
        if installed.1 || now == "grok" {
            agents.push("grok");
        }
        let (model, effort) = match &t.provider {
            Provider::Claude { model, effort, .. } => (model.clone(), effort.clone()),
            Provider::Acp { .. } => (None, None),
        };
        let list = |items: &[&str], cur: Option<String>| {
            let mut v: Vec<String> = std::iter::once(DEFAULT.to_string())
                .chain(items.iter().map(|s| s.to_string()))
                .collect();
            let at = cur.map_or(0, |c| {
                v.iter().position(|x| *x == c).unwrap_or_else(|| {
                    v.push(c);
                    v.len() - 1
                })
            });
            (v, at)
        };
        let (models, model) = list(&CLAUDE_MODELS.map(|(id, _)| id), model);
        let (efforts, effort) = list(&CLAUDE_EFFORTS, effort);
        Self {
            thread: t.id.clone(),
            agent: agents.iter().position(|a| *a == now).unwrap_or(0),
            agents,
            models,
            model,
            efforts,
            effort,
            row: 0,
            next: false,
            mode: String::new(),
            worktree: false,
            dirs: vec![],
            dir: 0,
            hosts: None,
            open: None,
        }
    }

    /// The layer of Home: what the next new thread starts with (`model`, `effort`: `None` is the
    /// agent's own default).
    pub fn for_new(
        installed: (bool, bool),
        claude: bool,
        model: Option<&str>,
        effort: Option<&str>,
        (mode, worktree): (&str, bool),
        dirs: Vec<String>,
        cwd: &str,
    ) -> Self {
        let dir = dirs.iter().position(|d| d == cwd).unwrap_or(0);
        let mut agents = vec![];
        if installed.0 || claude {
            agents.push("claude");
        }
        if installed.1 || !claude {
            agents.push("grok");
        }
        let list = |items: &[&str], cur: Option<&str>| {
            let mut v: Vec<String> = std::iter::once(DEFAULT.to_string())
                .chain(items.iter().map(|s| s.to_string()))
                .collect();
            let at = cur.map_or(0, |c| {
                v.iter().position(|x| x == c).unwrap_or_else(|| {
                    v.push(c.into());
                    v.len() - 1
                })
            });
            (v, at)
        };
        let (models, model) = list(&CLAUDE_MODELS.map(|(id, _)| id), model);
        let (efforts, effort) = list(&CLAUDE_EFFORTS, effort);
        Self {
            thread: String::new(),
            agent: agents
                .iter()
                .position(|a| (*a == "claude") == claude)
                .unwrap_or(0),
            agents,
            models,
            model,
            efforts,
            effort,
            row: 0,
            next: true,
            mode: mode.into(),
            worktree,
            dirs,
            dir,
            hosts: None,
            open: None,
        }
    }

    /// Offer the machines of `h` (`None`: there is only this one).
    pub fn with_hosts(mut self, h: Option<Hosts>) -> Self {
        if let Some(h) = h {
            self.dirs = h.dirs[h.at].clone();
            self.dir = h
                .dir
                .as_ref()
                .and_then(|d| self.dirs.iter().position(|x| x == d))
                .unwrap_or(0);
            self.hosts = Some(h);
        }
        self
    }

    /// The saved host new threads go to: its index among them (`None`: the session's machine).
    pub fn host(&self) -> Option<usize> {
        self.hosts.as_ref().and_then(|h| h.at.checked_sub(1))
    }
    /// The layer of Home (see `for_new`), not of a thread.
    pub fn for_next(&self) -> bool {
        self.next
    }

    /// The rows of the layer: the thread's has no Mode (shift+tab does that).
    fn kinds(&self) -> Vec<Kind> {
        use Kind::*;
        if !self.next {
            return vec![Agent, Model, Effort];
        }
        let mut v = vec![Agent, Model, Effort, Mode, Worktree];
        if self.hosts.is_some() {
            v.push(Host);
        }
        if !self.dirs.is_empty() {
            v.push(Dir);
        }
        v
    }

    fn rows(&self) -> usize {
        self.kinds().len()
    }

    fn kind(&self, row: usize) -> Kind {
        self.kinds().get(row).copied().unwrap_or(Kind::Agent)
    }

    /// Whether the next new thread gets a worktree of its own.
    pub fn worktree(&self) -> bool {
        self.worktree
    }

    /// The folder the next new thread starts in (only over `--remote` or on a saved host).
    pub fn dir(&self) -> Option<&str> {
        self.dirs.get(self.dir).map(String::as_str)
    }

    /// The permission mode the next thread gets: claude's own, or grok's two.
    pub fn mode(&self) -> String {
        if self.claude() || self.mode == rip_proto::FULL_ACCESS {
            self.mode.clone()
        } else {
            DEFAULT.into()
        }
    }

    fn claude(&self) -> bool {
        self.agents[self.agent] == "claude"
    }

    /// The options of a row; grok has its own default model and no effort to choose.
    fn options(&self, row: usize) -> Vec<String> {
        match self.kind(row) {
            Kind::Agent => self.agents.iter().map(|a| a.to_string()).collect(),
            Kind::Dir => self.dirs.clone(),
            Kind::Host => self
                .hosts
                .iter()
                .flat_map(|h| &h.list)
                .map(|(n, up)| {
                    if *up {
                        n.clone()
                    } else {
                        format!("{n} (offline)")
                    }
                })
                .collect(),
            Kind::Worktree => OFF_ON.map(String::from).to_vec(),
            Kind::Mode if self.claude() => {
                super::state::MODES.iter().map(|m| m.to_string()).collect()
            }
            Kind::Mode => vec![DEFAULT.into(), rip_proto::FULL_ACCESS.into()],
            _ if !self.claude() => vec![DEFAULT.into()],
            Kind::Model => self.models.clone(),
            _ => self.efforts.clone(),
        }
    }

    fn at(&self, row: usize) -> usize {
        match self.kind(row) {
            Kind::Agent => self.agent,
            Kind::Dir => self.dir,
            Kind::Host => self.hosts.as_ref().map_or(0, |h| h.at),
            Kind::Worktree => usize::from(self.worktree),
            Kind::Mode => self
                .options(row)
                .iter()
                .position(|m| *m == self.mode)
                .unwrap_or(0),
            _ if !self.claude() => 0,
            Kind::Model => self.model,
            _ => self.effort,
        }
    }

    /// The option `d` steps from the one picked in `row`; a machine that does not answer is
    /// stepped over (and stays where it is when none does).
    fn step_to(&self, row: usize, d: isize) -> usize {
        let n = self.options(row).len().max(1);
        let cur = self.at(row);
        let mut i = cur;
        for _ in 0..n {
            i = (i as isize + d).rem_euclid(n as isize) as usize;
            if self.kind(row) != Kind::Host || self.up(i) {
                return i;
            }
        }
        cur
    }

    fn up(&self, host: usize) -> bool {
        self.hosts
            .as_ref()
            .and_then(|h| h.list.get(host))
            .is_some_and(|(_, up)| *up)
    }

    pub fn set(&mut self, row: usize, i: usize) {
        self.row = row;
        self.open = None;
        if i >= self.options(row).len() {
            return;
        }
        match self.kind(row) {
            Kind::Agent => self.agent = i,
            Kind::Dir => self.dir = i,
            Kind::Host if self.up(i) => {
                if let Some(h) = &mut self.hosts {
                    h.at = i;
                    self.dirs = h.dirs[i].clone();
                    self.dir = 0;
                }
                // The Dir row may have come or gone.
                self.row = self.row.min(self.rows() - 1);
            }
            Kind::Host => {}
            Kind::Worktree => self.worktree = i == 1,
            Kind::Mode => self.mode = self.options(row)[i].clone(),
            _ if !self.claude() => {}
            Kind::Model => self.model = i,
            _ => self.effort = i,
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Act {
        let step = |i: usize, n: usize, d: isize| (i as isize + d).rem_euclid(n as isize) as usize;
        let rows = self.rows();
        // The list of options is open: it takes the keys, Esc only closes it.
        if let Some(at) = self.open {
            let n = self.options(self.row).len();
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.open = None,
                KeyCode::Enter | KeyCode::Char(' ') => self.set(self.row, at),
                KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => {
                    self.open = Some(at.saturating_sub(1))
                }
                KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => {
                    self.open = Some((at + 1).min(n.saturating_sub(1)))
                }
                KeyCode::Home => self.open = Some(0),
                KeyCode::End => self.open = Some(n.saturating_sub(1)),
                _ => {}
            }
            return Act::Stay;
        }
        match k.code {
            // Space lists the options of a row (a choice of two just flips).
            KeyCode::Char(' ') if self.options(self.row).len() > 2 => {
                self.open = Some(self.at(self.row));
            }
            KeyCode::Char(' ') => self.set(self.row, self.step_to(self.row, 1)),
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Enter => return Act::Apply,
            KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => {
                self.row = step(self.row, rows, -1)
            }
            KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => self.row = step(self.row, rows, 1),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Right | KeyCode::Char('l') => {
                let d = if matches!(k.code, KeyCode::Left | KeyCode::Char('h')) {
                    -1
                } else {
                    1
                };
                self.set(self.row, self.step_to(self.row, d));
            }
            _ => {}
        }
        Act::Stay
    }

    /// What the thread would get: agent, model and effort (`None` = the agent's own default).
    pub fn choice(&self) -> (ProviderChoice, Option<String>, Option<String>) {
        let pick = |v: &[String], i: usize| (i > 0 && self.claude()).then(|| v[i].clone());
        let agent = if self.claude() {
            ProviderChoice::Claude
        } else {
            ProviderChoice::Grok
        };
        (
            agent,
            pick(&self.models, self.model),
            pick(&self.efforts, self.effort),
        )
    }

    /// The pick is what the thread already has.
    pub fn same_as(&self, t: &Thread) -> bool {
        let (agent, model, effort) = self.choice();
        match (&t.provider, agent) {
            (
                Provider::Claude {
                    model: m,
                    effort: e,
                    ..
                },
                ProviderChoice::Claude,
            ) => *m == model && *e == effort,
            (Provider::Acp { .. }, ProviderChoice::Grok) => true,
            _ => false,
        }
    }

    fn note(&self, t: Option<&Thread>, busy: bool) -> (String, Style) {
        if self.next {
            let text = match (self.claude(), self.mode().as_str()) {
                _ if self.worktree => "The next new thread works in a git worktree of its own.",
                (_, rip_proto::FULL_ACCESS) => {
                    "The next new thread starts like this and never asks."
                }
                (false, _) => "The next new thread starts grok, with its own default model.",
                _ => "The next new thread starts like this (this session; the mode is kept).",
            };
            let on = self
                .hosts
                .as_ref()
                .filter(|h| h.at > 0)
                .map_or(String::new(), |h| format!(" On {}.", h.list[h.at].0));
            return (format!("{text}{on}"), th::SECONDARY.fg());
        }
        if busy {
            return (
                "A turn is running: stop it (ctrl+c) first.".into(),
                th::WARNING.fg(),
            );
        }
        let now_claude = t.is_none_or(|t| matches!(t.provider, Provider::Claude { .. }));
        let text = match (now_claude, self.claude()) {
            (true, true) => "Same session continues with the new settings.",
            (false, false) => "grok uses its own default model.",
            _ => "New session; the conversation goes along as context.",
        };
        (text.into(), th::SECONDARY.fg())
    }
}

/// What a row says at its right: what the value is, or what the choices are.
fn hint(p: &Pick, row: usize) -> String {
    let (opts, cur) = (p.options(row), p.at(row));
    match p.kind(row) {
        Kind::Agent => match opts.get(cur).map(String::as_str) {
            Some("claude") => "Claude Code".into(),
            Some("grok") => "Grok Build".into(),
            _ => String::new(),
        },
        Kind::Model if p.claude() && cur > 0 => opts[cur].clone(),
        Kind::Model => "the agent decides".into(),
        Kind::Effort if p.claude() => opts[1..].join(" · "),
        Kind::Effort => "the agent decides".into(),
        Kind::Mode => opts
            .get(cur)
            .map_or("", |m| modal::mode_means(m, p.claude()))
            .into(),
        Kind::Worktree => "each thread in its own worktree".into(),
        Kind::Host => "where new threads run".into(),
        Kind::Dir => "the project folder".into(),
    }
}

/// What an option of `row` is called in the list, and what it says at its right.
fn choice(p: &Pick, row: usize, o: &str) -> (String, String) {
    match p.kind(row) {
        Kind::Model if o == DEFAULT => (DEFAULT.into(), "the agent decides".into()),
        Kind::Model => (claude_model_label(o).into(), o.into()),
        Kind::Dir => (short_path(o, 28), String::new()),
        Kind::Mode => (o.into(), modal::mode_means(o, p.claude()).into()),
        _ => (o.into(), String::new()),
    }
}

/// The list of the options of the picked row, under it: the one it is on lifted, the one the row
/// has now ticked.
fn dropdown(f: &mut Frame, p: &Pick, at: usize, (x, y): (u16, u16), hits: &mut Vec<(Rect, Hit)>) {
    let screen = f.area();
    let opts: Vec<(String, String)> = p
        .options(p.row)
        .iter()
        .map(|o| choice(p, p.row, o))
        .collect();
    let want = opts
        .iter()
        .map(|(a, b)| 3 + a.chars().count() + 2 + b.chars().count() + 4)
        .max()
        .unwrap_or(20)
        .max(36);
    let w = (want as u16)
        .min(screen.right().saturating_sub(x + 1))
        .max(10);
    let room = screen.bottom().saturating_sub(y + 3) as usize;
    let shown = opts.len().min(room.max(1));
    let first = (at + 1).saturating_sub(shown);
    let layer = Rect::new(x, y, w, shown as u16 + 2);
    let inside = modal::pane(f, layer);
    let now = p.at(p.row);
    for (i, (label, what)) in opts.iter().enumerate().skip(first).take(shown) {
        let on = i == at;
        let row = Rect::new(inside.x, inside.y + (i - first) as u16, inside.width, 1);
        let left = vec![Span::styled(
            label.clone(),
            if on {
                th::MARK.fg().bold()
            } else {
                th::TEXT.fg()
            },
        )];
        let mut right = vec![Span::styled(what.clone(), th::MUTED.fg())];
        if i == now {
            right.push(Span::styled("  ✓", th::TEXT.fg()));
        }
        let state = if on {
            RowState::Selected
        } else {
            RowState::Rest
        };
        f.render_widget(
            selectable(left, right, inside.width as usize, 0, state),
            row,
        );
        hits.push((row, Hit::ModelOpt(p.row, i)));
    }
}

/// Draws the layer over what the frame already shows (dimmed); records its clickable parts.
pub fn draw(
    f: &mut Frame,
    p: &Pick,
    t: Option<&Thread>,
    busy: bool,
    status: &str,
    hits: &RefCell<Vec<(Rect, Hit)>>,
) {
    let screen = f.area();
    let n = p.rows();
    let iw = modal::inner_w(screen.width, WIDE);
    // What the layer is for: the design's words for the next thread, what a switch does for one.
    let (text, style) = if p.next {
        (
            format!(
                "Who answers, how hard it thinks and what it may do, for threads you start from \
                 Home. A thread can change its own with Ctrl+p.{}",
                // A thread on another machine says so.
                p.hosts
                    .as_ref()
                    .filter(|h| h.at > 0)
                    .map_or(String::new(), |h| format!(" On {}.", h.list[h.at].0)),
            ),
            th::SECONDARY.fg(),
        )
    } else {
        p.note(t, busy)
    };
    let mut note = vec![];
    wrap(&mut note, &text, iw.saturating_sub(1), style, "");
    note.truncate(3);
    // The title, the note and a blank, the rows, a blank, the keys; the border around.
    let want = note.len() + n + 6;
    let (title, sub) = if p.next {
        ("New threads", "defaults")
    } else {
        ("Agent & model", "")
    };
    let card = modal::shell(f, hits, title, sub, WIDE, want as u16);
    let inner = card.inner;
    let mut hit = hits.borrow_mut();
    let nw = 10;
    f.render_widget(
        Paragraph::new(note.clone()),
        Rect::new(inner.x, inner.y, inner.width, note.len() as u16),
    );
    let top = inner.y + note.len() as u16 + 1;

    // `Label   ‹ value ›    what it is`: ←→ changes it, a tap on the arrow does, a tap on the rest
    // goes on.
    let mut open_at = None;
    for row in 0..n {
        let y = top + row as u16;
        let kind = p.kind(row);
        let dim = matches!(kind, Kind::Model | Kind::Effort) && !p.claude();
        let (opts, cur) = (p.options(row), p.at(row));
        let value = opts.get(cur).map_or(String::new(), |o| match kind {
            Kind::Dir => short_path(o, 28),
            Kind::Model => claude_model_label(o).to_string(),
            _ => o.clone(),
        });
        let at = Rect::new(inner.x, y, inner.width, 1);
        // What the row is comes after the value, as far as there is room; the label is never cut.
        let room = (inner.width as usize).saturating_sub(2 + nw + 4 + value.chars().count() + 2);
        let what = hint(p, row);
        let what = if room >= 8 {
            clip(&what, room)
        } else {
            String::new()
        };
        f.render_widget(
            settings::field(
                (kind.label(), th::MUTED),
                nw,
                &value,
                (p.row == row, dim),
                inner.width as usize,
                &what,
            ),
            at,
        );
        let (prev, next) = (p.step_to(row, -1), p.step_to(row, 1));
        hit.push((at, Hit::ModelOpt(row, next)));
        hit.push((
            Rect::new(inner.x + 2 + nw as u16, y, 2, 1),
            Hit::ModelOpt(row, prev),
        ));
        if row == p.row {
            // The list opens under the value.
            open_at = Some((inner.x + 2 + nw as u16 + 2, y + 1));
        }
    }
    let foot = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    // The button for those who do not press Enter.
    let btn = if p.next { "[ Save ]" } else { "[ Switch ]" };
    let bw = btn.chars().count() as u16;
    if inner.width > bw + 1 {
        let r = Rect::new(inner.right() - bw, foot.y, bw, 1);
        f.render_widget(Line::styled(btn, th::MARK.fg().bold()), r);
        hit.push((r, Hit::ModelApply));
    }
    let keys_w = inner.width.saturating_sub(bw + 2) as usize;
    f.render_widget(
        if status.is_empty() {
            modal::hint(
                &[
                    ("Enter", if p.next { "save" } else { "switch" }),
                    ("Space", "list"),
                    ("←→", "change"),
                    ("Esc", "close"),
                ],
                keys_w,
            )
        } else {
            Line::styled(clip(status, keys_w), th::ERROR.fg())
        },
        foot,
    );
    if let (Some(at), Some(xy)) = (p.open, open_at) {
        dropdown(f, p, at, xy, &mut hit);
    }
}
