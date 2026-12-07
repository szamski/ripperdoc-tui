//! The Settings layer (`/settings` or F2): a bordered panel over the screen below it, with rows
//! grouped in sections. This file holds the model (rows, values, keys) and the drawing; what a
//! value does to the running TUI is `App::set_field`, where it is saved is `App::apply_setting`.
//!
//! Each row is one key of `$RIPPERDOC_HOME/config`; a value is always its stored string.

use super::{
    Hit,
    icons::{Icon, icon},
    theme as th,
    ui::{clip, hints, wrap},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph},
};
use std::{cell::RefCell, path::Path};

#[derive(Clone, Copy)]
pub enum Kind {
    /// One of these, in this order (`on`/`off` is the toggle).
    Choice(&'static [&'static str]),
    /// A whole number from..=to.
    Num(i32, i32),
}

pub struct Row {
    pub section: &'static str,
    /// The key in the config file.
    pub key: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    pub tip: &'static str,
}

impl Row {
    pub fn valid(&self, v: &str) -> bool {
        match self.kind {
            Kind::Choice(o) => o.contains(&v),
            Kind::Num(lo, hi) => v.parse::<i32>().is_ok_and(|n| (lo..=hi).contains(&n)),
        }
    }
}

const ON_OFF: &[&str] = &["on", "off"];

pub const ROWS: [Row; 24] = [
    Row {
        section: "Appearance",
        key: "tools",
        name: "Tool call density",
        kind: Kind::Choice(&["collapsed", "open"]),
        default: "collapsed",
        tip: "Tool calls and subagents: one line each, or in full. Also ctrl+t in a thread.",
    },
    Row {
        section: "Appearance",
        key: "anim",
        name: "Animated logo",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "The glitch of the Home logo. RIPPERDOC_NO_ANIM=1 overrides.",
    },
    Row {
        section: "Appearance",
        key: "color",
        name: "Color mode",
        kind: Kind::Choice(&["auto", "truecolor", "256", "16"]),
        default: "auto",
        tip: "Cyberpunk and Home: auto reads COLORTERM; 256 or 16 if colours are off.",
    },
    Row {
        section: "Appearance",
        key: "theme",
        name: "Theme",
        kind: Kind::Choice(&["terminal", "cyberpunk"]),
        default: "terminal",
        tip: "terminal: your terminal's own colours. cyberpunk: neon. Home stays neon.",
    },
    Row {
        section: "Appearance",
        key: "icons",
        name: "Icons",
        kind: Kind::Choice(&["unicode", "nerd", "ascii"]),
        default: "unicode",
        tip: "nerd needs a Nerd Font; ascii for plain terminals. RIP_ICONS overrides.",
    },
    Row {
        section: "Mouse",
        key: "mouse",
        name: "Capture mouse",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "Wheel scrolls the transcript. Off lets you select text freely. Also ctrl+g.",
    },
    Row {
        section: "Mouse",
        key: "scroll_lines",
        name: "Scroll lines",
        kind: Kind::Num(1, 10),
        default: "3",
        tip: "Lines per wheel notch and per arrow press in a thread.",
    },
    Row {
        section: "Editor & Input",
        key: "follow_up",
        name: "Follow-up while working",
        kind: Kind::Choice(&["steer", "queue"]),
        default: "steer",
        tip: "Enter while working: steer (cut the turn short), or queue. ctrl+s does the other.",
    },
    Row {
        section: "Editor & Input",
        key: "permission_mode",
        name: "Permission mode (new)",
        kind: Kind::Choice(&["default", "acceptEdits", "auto", "plan", "full-access"]),
        default: super::state::DEFAULT_MODE,
        tip: "Mode of new threads; full-access never asks. shift+tab on Home too.",
    },
    Row {
        section: "Editor & Input",
        key: "agent",
        name: "Agent (new threads)",
        kind: Kind::Choice(&["claude", "grok"]),
        default: "claude",
        tip: "Who answers in a new thread. ctrl+p on Home picks one for this session only.",
    },
    Row {
        section: "Threads",
        key: "auto_title",
        name: "Auto title",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "ripd titles a new thread from its first message (a short claude call).",
    },
    Row {
        section: "Threads",
        key: "auto_resume",
        name: "Resume after limit",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "A turn that a usage limit stopped is continued by ripd when the limit resets.",
    },
    Row {
        section: "Threads",
        key: "snapshots",
        name: "Snapshots",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "ripd snapshots the working tree around each turn, so a turn can be undone.",
    },
    Row {
        section: "Threads",
        key: "auto_archive_days",
        name: "Auto-archive (days)",
        kind: Kind::Choice(&["0", "1", "3", "7", "14", "30", "90"]),
        default: "7",
        tip: "Finished threads idle this many days leave the resume list (0 = never).",
    },
    Row {
        section: "Threads",
        key: "worktree_ttl_days",
        name: "Worktree cleanup (days)",
        kind: Kind::Choice(&["0", "3", "8", "14", "30"]),
        default: "8",
        tip: "Worktrees go once merged or idle this long; dirty ones stay (0 = never).",
    },
    Row {
        section: "Threads",
        key: "rx_close_idle_mins",
        name: "Close agent windows after",
        kind: Kind::Choice(&["0", "5", "10", "15", "30", "60"]),
        default: "10",
        tip: "Idle minutes before an agent's Rex window closes (0 = never).",
    },
    Row {
        section: "Threads",
        key: "rx_wrap",
        name: "Run commands in Rex",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "Agents run shell commands in Rex panes, via rx. Applies to agents started later.",
    },
    Row {
        section: "Notifications",
        key: "notify",
        name: "Notifications",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "Notify when a thread needs you or ends a turn and the window is unfocused.",
    },
    Row {
        section: "Notifications",
        key: "notify_sound",
        name: "Sound",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "The Glass sound. Not in Rex: it notifies itself.",
    },
    Row {
        section: "Notifications",
        key: "notify_needs",
        name: "When it needs you",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "An approval or a question is waiting for an answer.",
    },
    Row {
        section: "Notifications",
        key: "notify_done",
        name: "When a turn ends",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "The agent finished its turn.",
    },
    Row {
        section: "Notifications",
        key: "notify_error",
        name: "When it fails",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "The turn ended with an error.",
    },
    Row {
        section: "Usage",
        key: "eco",
        name: "Eco estimate",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "Energy estimate (~3 Wh) in the header, where the model is known.",
    },
    Row {
        section: "Usage",
        key: "eco_mix",
        name: "Electricity mix",
        kind: Kind::Choice(&["auto", "USA", "WOR", "POL"]),
        default: "auto",
        tip: "Grid the estimate assumes: the provider's own, USA, world average or Poland.",
    },
];

/// The key lives in ripd's config (`config.get` / `config.set`), not in this machine's file.
pub fn remote(key: &str) -> bool {
    rip_proto::CONFIG_KEYS.iter().any(|(k, ..)| *k == key)
}

/// What the local config file says for `row`; the default when it is unset or invalid.
pub fn read(home: &Path, row: &Row) -> String {
    rip_proto::config_value(home, row.key)
        .filter(|v| row.valid(v))
        .unwrap_or_else(|| row.default.into())
}

pub enum Outcome {
    Stay,
    Close,
    /// This row now has this value: apply and save it.
    Set(&'static str, String),
}

pub struct Settings {
    pub filter: String,
    /// Keys go into `filter` (after `/`).
    pub typing: bool,
    /// Position among the visible rows.
    pub sel: usize,
    /// Current value of each of `ROWS`.
    pub values: Vec<String>,
    /// What the last key did that the row itself does not show (the hint line says it).
    pub note: String,
}

impl Settings {
    pub fn new(values: Vec<String>) -> Self {
        Self {
            filter: String::new(),
            typing: false,
            sel: 0,
            values,
            note: String::new(),
        }
    }

    /// Rows (indexes into `ROWS`) whose section or name contain every word of the filter.
    pub fn visible(&self) -> Vec<usize> {
        let words: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        (0..ROWS.len())
            .filter(|&i| {
                let hay = format!("{} {}", ROWS[i].section, ROWS[i].name).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect()
    }

    /// The selected row.
    fn at(&self) -> Option<usize> {
        let v = self.visible();
        v.get(self.sel.min(v.len().saturating_sub(1))).copied()
    }

    fn set(&mut self, i: usize, new: String) -> Outcome {
        if self.values[i] == new {
            return Outcome::Stay;
        }
        self.values[i].clone_from(&new);
        Outcome::Set(ROWS[i].key, new)
    }

    /// One step forward (`dir` 1) or back (-1): a choice wraps around, a number stops at its ends.
    fn step(&mut self, i: usize, dir: i32) -> Outcome {
        let new = match ROWS[i].kind {
            Kind::Choice(o) => {
                let at = o.iter().position(|v| *v == self.values[i]).unwrap_or(0) as i32;
                o[(at + dir).rem_euclid(o.len() as i32) as usize].to_string()
            }
            Kind::Num(lo, hi) => (self.values[i].parse::<i32>().unwrap_or(lo) + dir)
                .clamp(lo, hi)
                .to_string(),
        };
        self.set(i, new)
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        self.note.clear();
        let out = self.press(k);
        // A change of the agent decides what the next prompt on Home launches: say it.
        if let Outcome::Set("agent", v) = &out {
            self.note = format!("new threads now start {v}");
        }
        out
    }

    fn press(&mut self, k: KeyEvent) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.typing {
            match k.code {
                KeyCode::Esc => {
                    self.typing = false;
                    self.filter.clear();
                }
                KeyCode::Enter | KeyCode::Up | KeyCode::Down => self.typing = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char('u') if ctrl => self.filter.clear(),
                KeyCode::Char(c) if !ctrl => self.filter.push(c),
                _ => {}
            }
            self.sel = 0;
            return Outcome::Stay;
        }
        let n = self.visible().len();
        let row = self.at();
        match k.code {
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Char('/') => self.typing = true,
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.min(n).saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.sel = (self.sel + 1).min(n.saturating_sub(1))
            }
            // Space flips the toggles; the agent decides which program the next prompt starts, so
            // it takes a deliberate Enter or arrow, never a stray Space.
            KeyCode::Char(' ') if row.is_some_and(|i| ROWS[i].key == "agent") => {
                self.note = "Enter or ←/→ to change the agent".into();
            }
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right => {
                return row.map_or(Outcome::Stay, |i| self.step(i, 1));
            }
            KeyCode::Left => return row.map_or(Outcome::Stay, |i| self.step(i, -1)),
            KeyCode::Char('d') => {
                return row.map_or(Outcome::Stay, |i| self.set(i, ROWS[i].default.into()));
            }
            _ => {}
        }
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests;

/// The widest the layer gets; on a narrower terminal it takes the whole width.
const WIDE: u16 = 76;
/// Columns of padding inside the frame, left and right.
const PAD: u16 = 2;

/// `› Name            value ›` in `w` columns; the name gives way when the line is too short. The
/// picked row is lifted off the list (the colours swapped in the terminal theme); only there the
/// marker and the value are in the accent. `arrows` close the row (` ›`, ` ‹ ›`).
pub fn line(
    name: &str,
    value: &str,
    (on, dim): (bool, bool),
    w: usize,
    arrows: &str,
) -> Line<'static> {
    let tail = value.chars().count() + arrows.chars().count();
    let name = clip(name, w.saturating_sub(2 + tail + 1).max(1));
    let gap = w.saturating_sub(2 + name.chars().count() + tail);
    let mark = if on {
        th::ACCENT.fg().bold()
    } else {
        th::MUTED.fg()
    };
    let text = if dim { th::MUTED } else { th::TEXT };
    let line = Line::from(vec![
        Span::styled(
            format!("{} ", if on { icon(Icon::Select) } else { " ".into() }),
            mark,
        ),
        Span::styled(name, if on { text.fg().bold() } else { text.fg() }),
        Span::raw(" ".repeat(gap)),
        Span::styled(
            value.to_string(),
            match (on, dim) {
                (true, _) => th::ACCENT.fg().bold(),
                (_, true) => th::MUTED.fg(),
                _ => th::TEXT.fg(),
            },
        ),
        Span::styled(arrows.to_string(), th::MUTED.fg()),
    ]);
    if on { th::lift(line) } else { line }
}

fn row_line(r: &Row, value: &str, state: (bool, bool), w: usize) -> Line<'static> {
    line(r.name, value, state, w, " ›")
}

/// `Appearance ──────────`: the section's name, then a rule to the edge.
fn heading(name: &str, w: usize) -> Line<'static> {
    let rule = w.saturating_sub(name.chars().count() + 1);
    Line::from(vec![
        Span::styled(name.to_string(), th::MUTED.fg().bold()),
        Span::styled(format!(" {}", "─".repeat(rule)), th::BORDER.fg()),
    ])
}

/// Draws the layer over what the frame already shows (dimmed). Tall enough for every row, so it
/// does not jump while filtering; on a short terminal the list scrolls.
pub fn draw(f: &mut Frame, s: &Settings, status: &str, hits: &RefCell<Vec<(Rect, Hit)>>) {
    let screen = f.area();
    th::fade(f.buffer_mut(), screen, 0.55);
    let sections = ROWS.iter().fold((0, ""), |(n, last), r| {
        (n + usize::from(r.section != last), r.section)
    });
    // The tip of the row is whole: two rows, three where the longest one needs them at this width
    // (the same for every row, so the layer does not jump while moving).
    let w = screen.width.min(WIDE);
    let tip_rows = ROWS
        .iter()
        .map(|r| {
            let mut rows = vec![];
            wrap(
                &mut rows,
                r.tip,
                (w as usize).saturating_sub(2 + 2 * PAD as usize + 1),
                Style::new(),
                "",
            );
            rows.len()
        })
        .max()
        .unwrap_or(2)
        .clamp(2, 3);
    // Border, a blank row, search and its rule, a heading and a row for each setting with a blank
    // between sections, a gap, the tip and the hint.
    let list_h = ROWS.len() + 2 * sections.0 - 1;
    let want = (2 + 1 + 2 + list_h + 1 + tip_rows + 1) as u16;
    let h = screen.height.min(want);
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
        .title(Line::styled(" Settings ", th::TEXT.fg().bold()))
        .title(Line::styled(" [x] ", th::MUTED.fg()).right_aligned());
    let frame = block.inner(layer);
    f.render_widget(block, layer);
    // The ` [x] ` in the top border (right-aligned inside the corner).
    let mut hit = hits.borrow_mut();
    hit.push((
        Rect::new(layer.right().saturating_sub(6), layer.y, 5, 1),
        Hit::SettingsClose,
    ));
    // Padding: two columns each side, a blank row on top.
    let inner = Rect::new(
        frame.x + PAD,
        frame.y + 1,
        frame.width.saturating_sub(2 * PAD),
        frame.height.saturating_sub(1),
    );
    let iw = inner.width as usize;
    let [search_a, rule_a, list_a, tip_a, hint_a] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1 + tip_rows as u16),
        Constraint::Length(1),
    ])
    .areas(inner);

    let vis = s.visible();
    let sel = s.sel.min(vis.len().saturating_sub(1));
    // Search line: the hint to type, or the filter and how far down the list the row is.
    let count = if vis.is_empty() {
        String::new()
    } else {
        format!("{}/{}", sel + 1, vis.len())
    };
    let room = iw.saturating_sub(2 + count.chars().count());
    let n = s.filter.chars().count();
    let shown: String = s.filter.chars().skip(n.saturating_sub(room)).collect();
    let field = if s.filter.is_empty() && !s.typing {
        Span::styled(" to search", th::MUTED.fg())
    } else {
        Span::raw(format!(" {shown}"))
    };
    let used = 1 + field.width();
    f.render_widget(
        Line::from(vec![
            Span::styled(
                "/",
                if s.typing {
                    th::ACCENT.fg().bold()
                } else {
                    th::MUTED.fg()
                },
            ),
            field,
            Span::raw(" ".repeat(iw.saturating_sub(used + count.chars().count()))),
            Span::styled(count, th::MUTED.fg()),
        ]),
        search_a,
    );
    f.render_widget(Line::styled("─".repeat(iw), th::BORDER.fg()), rule_a);
    if s.typing {
        f.set_cursor_position((search_a.x + 2 + shown.chars().count() as u16, search_a.y));
    }

    // The list: a heading before the first row of each section, a blank row between sections.
    let (mut lines, mut at, mut head_before, mut last) = (vec![], 0, false, "");
    let mut row_at = vec![];
    let notify_off = ROWS
        .iter()
        .position(|r| r.key == "notify")
        .is_some_and(|i| s.values[i] == "off");
    for (pos, &i) in vis.iter().enumerate() {
        let r = &ROWS[i];
        let new = r.section != last;
        if new {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(heading(r.section, iw));
            last = r.section;
        }
        if pos == sel {
            (at, head_before) = (lines.len(), new);
        }
        row_at.push(lines.len());
        // With notifications off their details do nothing: they recede.
        let dim = r.section == "Notifications" && r.key != "notify" && notify_off;
        lines.push(row_line(r, &s.values[i], (pos == sel, dim), iw));
    }
    if lines.is_empty() {
        lines.push(Line::styled("no matching settings", th::MUTED.fg()));
    }
    let rows = list_a.height as usize;
    let mut first = (at + 1).saturating_sub(rows);
    if head_before && first == at && first > 0 && rows > 1 {
        first -= 1;
    }
    let total = lines.len();
    f.render_widget(
        Paragraph::new(lines.into_iter().skip(first).take(rows).collect::<Vec<_>>()),
        list_a,
    );
    // More rows above or below than fit: an arrow in the last cell of the first / last row.
    let edge = list_a.right().saturating_sub(1);
    if first > 0 && list_a.height > 0 {
        f.render_widget(
            Line::styled("▲", th::MUTED.fg()),
            Rect::new(edge, list_a.y, 1, 1),
        );
    }
    if first + rows < total && list_a.height > 0 {
        f.render_widget(
            Line::styled("▼", th::MUTED.fg()),
            Rect::new(edge, list_a.bottom() - 1, 1, 1),
        );
    }
    // A row is tapped across the whole width of the frame, padding included.
    for (pos, &line) in row_at.iter().enumerate() {
        if (first..first + rows).contains(&line) {
            let y = list_a.y + (line - first) as u16;
            hit.push((Rect::new(frame.x, y, frame.width, 1), Hit::SettingsRow(pos)));
        }
    }
    drop(hit);

    if let Some(&i) = vis.get(sel) {
        let mut tip = vec![];
        let style = th::MUTED.fg().add_modifier(Modifier::ITALIC);
        wrap(&mut tip, ROWS[i].tip, iw.saturating_sub(1), style, "");
        tip.truncate(tip_rows);
        f.render_widget(
            Paragraph::new(tip),
            Rect {
                y: tip_a.y + 1,
                height: tip_a.height.saturating_sub(1),
                ..tip_a
            },
        );
    }
    let keys: &[(&str, &str)] = if s.typing {
        &[("type", "filter"), ("Enter", "done"), ("Esc", "clear")]
    } else {
        &[
            ("↑↓", "nav"),
            ("Esc", "close"),
            ("Space", "toggle"),
            ("Enter", "edit"),
            ("/", "search"),
            ("d", "reset"),
        ]
    };
    f.render_widget(
        if status.is_empty() && !s.note.is_empty() {
            Line::styled(clip(&s.note, iw), th::WARNING.fg().bold())
        } else if status.is_empty() {
            hints(keys, iw)
        } else {
            Line::styled(clip(status, iw), th::ERROR.fg())
        },
        hint_a,
    );
}
