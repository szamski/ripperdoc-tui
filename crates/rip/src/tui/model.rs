//! The agent layer of a thread (ctrl+p, or a click on the agent and model in the prompt's caption):
//! which agent answers, with which model and effort, from the thread's next turn on. Three rows
//! of options, the chosen one in brackets; `App::apply_model` sends it to ripd (`thread.switch`).

use super::{
    Hit,
    theme::{self as th},
    ui::{clip, hints, wrap},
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
const LABELS: [&str; 3] = ["Agent", "Model", "Effort"];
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
        }
    }

    fn claude(&self) -> bool {
        self.agents[self.agent] == "claude"
    }

    /// The options of a row; grok has its own default model and no effort to choose.
    fn options(&self, row: usize) -> Vec<String> {
        match row {
            0 => self.agents.iter().map(|a| a.to_string()).collect(),
            _ if !self.claude() => vec![DEFAULT.into()],
            1 => self.models.clone(),
            _ => self.efforts.clone(),
        }
    }

    fn at(&self, row: usize) -> usize {
        match row {
            0 => self.agent,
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
            _ if !self.claude() => {}
            1 => self.model = i,
            _ => self.effort = i,
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Act {
        let step = |i: usize, n: usize, d: isize| (i as isize + d).rem_euclid(n as isize) as usize;
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Enter => return Act::Apply,
            KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => self.row = step(self.row, 3, -1),
            KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => self.row = step(self.row, 3, 1),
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
    // Border, a gap, three rows, a gap, two lines of note, a gap, the hint.
    let (w, h) = (screen.width.min(WIDE), screen.height.min(11));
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
        .title(Line::styled(" Agent & model ", th::TEXT.fg().bold()))
        .title(Line::styled(" [×] ", th::MUTED.fg()).right_aligned());
    let inner = block.inner(layer);
    f.render_widget(block, layer);
    let mut hit = hits.borrow_mut();
    hit.push((
        Rect::new(layer.right().saturating_sub(6), layer.y, 5, 1),
        Hit::SettingsClose,
    ));
    let iw = inner.width as usize;

    for (row, label) in LABELS.iter().enumerate() {
        let y = inner.y + 1 + row as u16;
        if y >= inner.bottom() {
            break;
        }
        let focus = p.row == row;
        let marker = if focus { "▸" } else { " " };
        let mut spans = vec![Span::styled(
            format!("{marker}{label:<7}"),
            if focus {
                th::ACCENT.fg().bold()
            } else {
                th::MUTED.fg()
            },
        )];
        let mut x = 8;
        let dim = row > 0 && !p.claude();
        let (opts, cur) = (p.options(row), p.at(row));
        let items: Vec<String> = opts
            .iter()
            .enumerate()
            .map(|(i, o)| {
                if i == cur {
                    format!("[{o}]")
                } else {
                    o.clone()
                }
            })
            .collect();
        // A row wider than the screen starts late enough for the chosen option to show.
        let room = iw.saturating_sub(x);
        let need = |first: usize| {
            let w: usize = items[first..=cur].iter().map(|s| s.width() + 1).sum();
            w + if first > 0 { 1 } else { 0 }
        };
        let first = (0..cur).find(|&f| need(f) <= room).unwrap_or(cur);
        if first > 0 {
            spans.push(Span::styled("‹ ", th::MUTED.fg()));
            x += 2;
        }
        for (i, text) in items.iter().enumerate().skip(first) {
            let on = i == cur;
            let room = iw.saturating_sub(x);
            let shown = clip(text, room);
            let wd = shown.width();
            if wd == 0 {
                break;
            }
            let st = match (on, dim) {
                (true, _) => th::TEXT.fg().bold(),
                (_, true) => th::MUTED.fg(),
                _ => th::SECONDARY.fg(),
            };
            spans.push(Span::styled(shown, st));
            hit.push((
                Rect::new(inner.x + x as u16, y, wd as u16, 1),
                Hit::ModelOpt(row, i),
            ));
            x += wd + 1;
            spans.push(Span::raw(" "));
        }
        f.render_widget(Line::from(spans), Rect::new(inner.x, y, inner.width, 1));
    }
    // The button for those who do not press Enter.
    let (btn, by) = ("[ Switch ]", inner.y + 4);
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
    let note_a = Rect::new(inner.x, inner.y + 5, inner.width, 2);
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
                                ("Enter", "switch"),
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
