//! The agent layer of a thread (ctrl+p, or a click on the agent and model in the prompt's caption):
//! which agent answers, with which model and effort, from the thread's next turn on. Three rows
//! of options, the chosen one in brackets; `App::apply_model` sends it to ripd (`thread.switch`).

use super::{
    Hit, settings, theme as th,
    ui::{clip, hints, short_path, wrap},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, BorderType, Clear, Paragraph},
};
use rip_proto::{CLAUDE_EFFORTS, CLAUDE_MODELS, Provider, Thread, orch::ProviderChoice};
use std::cell::RefCell;

const DEFAULT: &str = "default";
const OFF_ON: [&str; 2] = ["off", "on"];
const WIDE: u16 = 60;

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
        let (models, model) = list(&CLAUDE_MODELS, model);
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
        let (models, model) = list(&CLAUDE_MODELS, model);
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
        match k.code {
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
            return (
                format!("{text}{on}"),
                th::MUTED.fg().add_modifier(Modifier::ITALIC),
            );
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
        (text.into(), th::MUTED.fg().add_modifier(Modifier::ITALIC))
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
    th::fade(f.buffer_mut(), screen, 0.55);
    // Border, a blank row, the rows, a gap, the button, two lines of note, the hint.
    let n = p.rows();
    let w = screen.width.min(WIDE);
    let h = screen.height.min(8 + n as u16);
    let layer = Rect::new(
        screen.x + (screen.width - w) / 2,
        screen.y + (screen.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, layer);
    th::wash(f.buffer_mut(), layer);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th::BORDER_FOCUS.fg())
        .title(Line::styled(
            if p.next {
                " New threads "
            } else {
                " Agent & model "
            },
            th::TEXT.fg().bold(),
        ))
        .title(Line::styled(" [x] ", th::MUTED.fg()).right_aligned());
    let frame = block.inner(layer);
    f.render_widget(block, layer);
    let mut hit = hits.borrow_mut();
    hit.push((
        Rect::new(layer.right().saturating_sub(6), layer.y, 5, 1),
        Hit::SettingsClose,
    ));
    // Padding, like Settings: two columns each side, a blank row on top.
    let inner = Rect::new(
        frame.x + 2,
        frame.y + 1,
        frame.width.saturating_sub(4),
        frame.height.saturating_sub(1),
    );
    let iw = inner.width as usize;

    // `Label ········ value ‹ ›`: ←→ changes it, a tap on the arrow does, a tap on the rest goes on.
    let mut y = inner.y;
    for row in 0..n {
        let kind = p.kind(row);
        let label = kind.label();
        let dim = matches!(kind, Kind::Model | Kind::Effort) && !p.claude();
        let (opts, cur) = (p.options(row), p.at(row));
        let value = opts.get(cur).map_or(String::new(), |o| {
            if kind == Kind::Dir {
                short_path(o, 28)
            } else {
                o.clone()
            }
        });
        let at = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(
            settings::line(label, &value, (p.row == row, dim), iw, " ‹ ›"),
            at,
        );
        let (prev, next) = (p.step_to(row, -1), p.step_to(row, 1));
        // The row is tapped across the frame's width: `‹` goes back, anywhere else forward.
        hit.push((
            Rect::new(frame.x, y, frame.width, 1),
            Hit::ModelOpt(row, next),
        ));
        let back = Rect::new(inner.right().saturating_sub(4), y, 2, 1);
        hit.push((back, Hit::ModelOpt(row, prev)));
        y += 1;
    }
    // The button for those who do not press Enter.
    let (btn, by) = (if p.next { "[ Save ]" } else { "[ Switch ]" }, y + 1);
    if by < inner.bottom() && iw > btn.len() + 1 {
        let r = Rect::new(inner.x + 2, by, btn.len() as u16, 1);
        f.render_widget(Line::styled(btn, th::ACCENT.fg().bold()), r);
        hit.push((r, Hit::ModelApply));
    }
    drop(hit);

    let (text, style) = p.note(t, busy);
    let mut note = vec![];
    wrap(&mut note, &text, iw.saturating_sub(1), style, "");
    note.truncate(2);
    let note_a = Rect::new(inner.x, by + 1, inner.width, 2);
    f.render_widget(Paragraph::new(note), note_a.intersection(inner));

    let foot = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    f.render_widget(
        if status.is_empty() {
            hints(
                &[
                    ("←→", "change"),
                    ("↑↓", "row"),
                    ("Enter", if p.next { "save" } else { "switch" }),
                    ("Esc", "close"),
                ],
                iw,
            )
        } else {
            Line::styled(clip(status, iw), th::ERROR.fg())
        },
        foot,
    );
}
