//! The agent layer of a thread (ctrl+p, or a click on the agent and model in the prompt's caption):
//! which agent answers, with which model and effort, from the thread's next turn on. Three rows
//! of options, the chosen one in brackets; `App::apply_model` sends it to ripd (`thread.switch`).

use super::{
    Hit,
    theme::{self as th},
    ui::{clip, hints, short_path, wrap},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph},
};
use rip_proto::{CLAUDE_EFFORTS, CLAUDE_MODELS, Provider, Thread, orch::ProviderChoice};
use std::cell::RefCell;
use unicode_width::UnicodeWidthStr;

const DEFAULT: &str = "default";
const LABELS: [&str; 6] = ["Agent", "Model", "Effort", "Mode", "Worktree", "Dir"];
const OFF_ON: [&str; 2] = ["off", "on"];
const WIDE: u16 = 60;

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
    /// Over `--remote`: the project folders ripd knows (the local cwd means nothing there).
    dirs: Vec<String>,
    dir: usize,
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
        }
    }

    /// The layer of Home (see `for_new`), not of a thread.
    pub fn for_next(&self) -> bool {
        self.next
    }

    /// Rows of the layer: the thread's has no Mode (shift+tab does that).
    fn rows(&self) -> usize {
        match (self.next, self.dirs.is_empty()) {
            (false, _) => 3,
            (true, true) => 5,
            (true, false) => 6,
        }
    }

    /// Whether the next new thread gets a worktree of its own.
    pub fn worktree(&self) -> bool {
        self.worktree
    }

    /// The folder the next new thread starts in (only over `--remote`).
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
        match row {
            0 => self.agents.iter().map(|a| a.to_string()).collect(),
            5 => self.dirs.clone(),
            4 => OFF_ON.map(String::from).to_vec(),
            3 if self.claude() => super::state::MODES.iter().map(|m| m.to_string()).collect(),
            3 => vec![DEFAULT.into(), rip_proto::FULL_ACCESS.into()],
            _ if !self.claude() => vec![DEFAULT.into()],
            1 => self.models.clone(),
            _ => self.efforts.clone(),
        }
    }

    fn at(&self, row: usize) -> usize {
        match row {
            0 => self.agent,
            5 => self.dir,
            4 => usize::from(self.worktree),
            3 => self
                .options(3)
                .iter()
                .position(|m| *m == self.mode)
                .unwrap_or(0),
            _ if !self.claude() => 0,
            1 => self.model,
            _ => self.effort,
        }
    }

    pub fn set(&mut self, row: usize, i: usize) {
        self.row = row;
        if i >= self.options(row).len() {
            return;
        }
        match row {
            0 => self.agent = i,
            5 => self.dir = i,
            4 => self.worktree = i == 1,
            3 => self.mode = self.options(3)[i].clone(),
            _ if !self.claude() => {}
            1 => self.model = i,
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
                let n = self.options(self.row).len();
                self.set(self.row, step(self.at(self.row), n, d));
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
            return (text.into(), th::MUTED.fg().add_modifier(Modifier::ITALIC));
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
    // Border, a gap, the rows, the button, two lines of note, a gap, the hint.
    let n = p.rows();
    let w = screen.width.min(WIDE);
    let iw = w.saturating_sub(2) as usize;
    // Columns before the options of a row: the marker and the label (Home's has a longer one).
    let lead = if p.next { 10 } else { 8 };
    // The options of a row flow onto further lines when they are wider than the layer: all of
    // them stay in view, whatever is chosen.
    let flow: Vec<Vec<Vec<(usize, String)>>> = (0..n)
        .map(|row| {
            let (opts, cur) = (p.options(row), p.at(row));
            let mut lines: Vec<Vec<(usize, String)>> = vec![vec![]];
            let mut x = lead;
            for (i, o) in opts.iter().enumerate() {
                let o = if row == 5 {
                    short_path(o, 28)
                } else {
                    o.clone()
                };
                let text = if i == cur { format!("[{o}]") } else { o };
                let text = clip(&text, iw.saturating_sub(lead));
                let wd = text.width();
                if x > lead && x + wd > iw {
                    lines.push(vec![]);
                    x = lead;
                }
                lines.last_mut().expect("a line").push((i, text));
                x += wd + 1;
            }
            lines
        })
        .collect();
    let extra: usize = flow.iter().map(|l| l.len() - 1).sum();
    let h = screen.height.min(8 + (n + extra) as u16);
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
        .title(Line::styled(" [×] ", th::MUTED.fg()).right_aligned());
    let inner = block.inner(layer);
    f.render_widget(block, layer);
    let mut hit = hits.borrow_mut();
    hit.push((
        Rect::new(layer.right().saturating_sub(6), layer.y, 5, 1),
        Hit::SettingsClose,
    ));

    let mut y = inner.y + 1;
    for (row, label) in LABELS.iter().enumerate().take(n) {
        let focus = p.row == row;
        let dim = matches!(row, 1 | 2) && !p.claude();
        let cur = p.at(row);
        for (li, line) in flow[row].iter().enumerate() {
            if y >= inner.bottom() {
                break;
            }
            let mut spans = vec![if li > 0 {
                Span::raw(" ".repeat(lead))
            } else {
                Span::styled(
                    format!("{}{label:<w$}", if focus { "▸" } else { " " }, w = lead - 1),
                    if focus {
                        th::ACCENT.fg().bold()
                    } else {
                        th::MUTED.fg()
                    },
                )
            }];
            let mut x = lead;
            for (i, text) in line {
                let wd = text.width();
                let st = match (*i == cur, dim) {
                    (true, _) => th::TEXT.fg().bold(),
                    (_, true) => th::MUTED.fg(),
                    _ => th::SECONDARY.fg(),
                };
                spans.push(Span::styled(text.clone(), st));
                hit.push((
                    Rect::new(inner.x + x as u16, y, wd as u16, 1),
                    Hit::ModelOpt(row, *i),
                ));
                x += wd + 1;
                spans.push(Span::raw(" "));
            }
            f.render_widget(Line::from(spans), Rect::new(inner.x, y, inner.width, 1));
            y += 1;
        }
    }
    // The button for those who do not press Enter.
    let (btn, by) = (if p.next { "[ Save ]" } else { "[ Switch ]" }, y);
    if by < inner.bottom() && iw > btn.len() + 1 {
        let r = Rect::new(inner.x + 1, by, btn.len() as u16, 1);
        f.render_widget(Line::styled(btn, th::ACCENT.fg().bold()), r);
        hit.push((r, Hit::ModelApply));
    }
    drop(hit);

    let (text, style) = p.note(t, busy);
    let mut note = vec![];
    wrap(&mut note, &text, iw.saturating_sub(1), style, " ");
    note.truncate(2);
    let note_a = Rect::new(inner.x, by + 1, inner.width, 2);
    f.render_widget(Paragraph::new(note), note_a.intersection(inner));

    let foot = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    f.render_widget(
        if status.is_empty() {
            Line::from(
                [Span::raw(" ")]
                    .into_iter()
                    .chain(
                        hints(
                            &[
                                ("←→", "change"),
                                ("↑↓", "row"),
                                ("Enter", if p.next { "save" } else { "switch" }),
                                ("Esc", "close"),
                            ],
                            iw.saturating_sub(1),
                        )
                        .spans,
                    )
                    .collect::<Vec<_>>(),
            )
        } else {
            Line::styled(
                format!(" {}", clip(status, iw.saturating_sub(1))),
                th::ERROR.fg(),
            )
        },
        foot,
    );
}
