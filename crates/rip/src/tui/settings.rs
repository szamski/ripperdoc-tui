//! The Settings layer (`/settings` or F2): a bordered panel over the screen below it, with rows
//! grouped in sections. This file holds the model (rows, values, keys) and the drawing; what a
//! value does to the running TUI is `App::set_field`, where it is saved is `App::apply_setting`.
//!
//! Each row is one key of `$RIPPERDOC_HOME/config`; a value is always its stored string.

use super::{
    Hit,
    layout::{RowState, selectable},
    modal, theme as th,
    ui::{clip, wrap},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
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

pub const ROWS: [Row; 25] = [
    Row {
        section: "Appearance",
        key: "tools",
        name: "Tool call density",
        kind: Kind::Choice(&["collapsed", "open"]),
        default: "collapsed",
        tip: "Tool calls and subagents: one line each, or in full. Also Ctrl+t in a thread.",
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
        tip: "Fixed themes: auto reads COLORTERM; 256 or 16 if colours are off.",
    },
    Row {
        section: "Appearance",
        key: "theme",
        name: "Theme",
        kind: Kind::Choice(th::NAMES),
        default: "ripperdoc",
        tip: "Default ripperdoc; terminal uses your terminal's colours.",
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
        section: "Appearance",
        key: "agent_card",
        name: "Agent card",
        kind: Kind::Choice(&["shown", "hidden"]),
        default: "shown",
        tip: "Card with the agents at the right of a thread. Ctrl+Shift+a, or × on it.",
    },
    Row {
        section: "Mouse",
        key: "mouse",
        name: "Capture mouse",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "Wheel scrolls the transcript. Off lets you select text freely. Also Ctrl+g.",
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
        tip: "Enter in a turn steers (after the current step) or queues; Ctrl+s does the other.",
    },
    Row {
        section: "Editor & Input",
        key: "permission_mode",
        name: "Permission mode (new)",
        kind: Kind::Choice(&["default", "acceptEdits", "auto", "plan", "full-access"]),
        default: super::state::DEFAULT_MODE,
        tip: "Mode of new threads; full-access never asks. Shift+Tab on Home too.",
    },
    Row {
        section: "Editor & Input",
        key: "agent",
        name: "Agent (new threads)",
        kind: Kind::Choice(&["claude", "grok"]),
        default: "claude",
        tip: "Who answers in a new thread. Ctrl+p on Home picks one for this session only.",
    },
    Row {
        section: "Usage",
        key: "eco",
        name: "Eco estimate",
        kind: Kind::Choice(ON_OFF),
        default: "on",
        tip: "Energy estimate (↯ 3 Wh) in the header, where the model is known.",
    },
    Row {
        section: "Usage",
        key: "eco_mix",
        name: "Electricity mix",
        kind: Kind::Choice(&["auto", "USA", "WOR", "POL"]),
        default: "auto",
        tip: "Grid the estimate assumes: the provider's own, USA, world average or Poland.",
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

/// The widest the layer gets in one column; on a narrower terminal it takes the whole width.
const WIDE: u16 = 76;
/// With this many columns of text the settings are in two columns (the design's).
const TWO_AT: usize = 100;
/// Columns between the two.
const GAP: usize = 4;

/// `❯ Name         ‹ value ›    hint`: the name in a column of `nw`, the value between its arrows
/// (the picked row's in the accent of keys, bold), `hint` flush right in muted. `name` is the
/// colour of the name; a row that does nothing (`dim`) recedes.
pub fn field(
    name: (&str, th::Role),
    nw: usize,
    value: &str,
    (on, dim): (bool, bool),
    w: usize,
    hint: &str,
) -> Line<'static> {
    let (label, role) = name;
    let role = if dim { th::MUTED } else { role };
    let left = vec![
        Span::styled(
            format!("{:<nw$}", clip(label, nw.saturating_sub(1))),
            if on { th::TEXT.fg().bold() } else { role.fg() },
        ),
        Span::styled("‹ ", th::MUTED.fg()),
        Span::styled(
            value.to_string(),
            match (on, dim) {
                (true, _) => th::MARK.fg().bold(),
                (_, true) => th::MUTED.fg(),
                _ => th::TEXT.fg(),
            },
        ),
        Span::styled(" ›", th::MUTED.fg()),
    ];
    let right = vec![Span::styled(hint.to_string(), th::MUTED.fg())];
    let state = if on {
        RowState::Selected
    } else {
        RowState::Rest
    };
    selectable(
        left,
        if hint.is_empty() { vec![] } else { right },
        w,
        0,
        state,
    )
}

/// Whether a section is in the right column of two.
fn right(section: &str) -> bool {
    matches!(section, "Threads" | "Notifications")
}

/// Draws the layer over what the frame already shows (dimmed): two columns of sections where the
/// terminal is wide, one (scrolling) where it is not. Tall enough for every row, so it does not
/// jump while filtering.
pub fn draw(f: &mut Frame, s: &Settings, status: &str, hits: &RefCell<Vec<(Rect, Hit)>>) {
    let screen = f.area();
    let two = modal::inner_w(screen.width, 120) >= TWO_AT;
    let want_w = if two { 120 } else { WIDE };
    let iw = modal::inner_w(screen.width, want_w);
    let colw = if two { (iw - GAP) / 2 } else { iw };
    let col_of = |section: &str| usize::from(two && right(section));
    // The name column of each column of rows: the longest name and three blanks, no wider than
    // leaves room for the longest value (the marker takes two columns, the arrows four).
    let name_w = [0, 1].map(|c| {
        let rows = || ROWS.iter().filter(|r| col_of(r.section) == c);
        let names = rows().map(|r| r.name.chars().count()).max().unwrap_or(0) + 3;
        let value = ROWS
            .iter()
            .enumerate()
            .filter(|(_, r)| col_of(r.section) == c)
            .map(|(i, _)| s.values[i].chars().count())
            .max()
            .unwrap_or(0);
        names.min(colw.saturating_sub(2 + 4 + value))
    });
    // Lines of each column with every row and a title per section, a blank between sections.
    let size = [0, 1].map(|c| {
        let (mut n, mut last) = (0, "");
        for r in ROWS.iter().filter(|r| col_of(r.section) == c) {
            if r.section != last {
                n += if n > 0 { 2 } else { 1 };
                last = r.section;
            }
            n += 1;
        }
        n
    });
    // The tip of the row is whole: one row, more where the longest one needs them at this width
    // (the same for every row, so the layer does not jump while moving). On a narrow layer the
    // name takes a row of its own above the text.
    let stack = iw < 60;
    let lead = |name: &str| if stack { 1 } else { name.chars().count() + 4 };
    let tip_rows = ROWS
        .iter()
        .map(|r| {
            let mut rows = vec![];
            wrap(
                &mut rows,
                r.tip,
                iw.saturating_sub(lead(r.name)).max(8),
                Style::new(),
                "",
            );
            rows.len() + usize::from(stack)
        })
        .max()
        .unwrap_or(1)
        .clamp(1, 4);
    // The title, the search row, the lists, a blank, the tip, a blank, the keys; the border around.
    let want = size[0].max(size[1]) + tip_rows + 7;
    let card = modal::shell(f, hits, "Settings", "/settings · F2", want_w, want as u16);
    let inner = card.inner;
    let mut hit = hits.borrow_mut();
    // On a short terminal the band gives way (the list keeps a few rows).
    let tip_n = tip_rows.min(usize::from(inner.height.saturating_sub(7)).max(1));
    let hint_a = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    let tip_a = Rect::new(
        inner.x,
        hint_a.y.saturating_sub(1 + tip_n as u16),
        inner.width,
        tip_n as u16,
    );
    let search_a = Rect::new(inner.x, inner.y, inner.width, 1);
    let list_y = inner.y + 1;
    let list_h = tip_a.y.saturating_sub(1 + list_y);

    let vis = s.visible();
    let sel = s.sel.min(vis.len().saturating_sub(1));
    // Search line, there while typing or filtered: the filter and how far down the list the row is.
    if s.typing || !s.filter.is_empty() {
        let count = if vis.is_empty() {
            String::new()
        } else {
            format!("{}/{}", sel + 1, vis.len())
        };
        let room = iw.saturating_sub(4 + count.chars().count());
        let n = s.filter.chars().count();
        let shown: String = s.filter.chars().skip(n.saturating_sub(room)).collect();
        let used = 2 + shown.chars().count() + 1;
        f.render_widget(
            Line::from(vec![
                Span::styled("/ ", th::MARK.fg()),
                Span::styled(shown.clone(), th::TEXT.fg()),
                Span::styled(if s.typing { "▌" } else { " " }, th::ACCENT.fg()),
                Span::raw(" ".repeat(iw.saturating_sub(used + count.chars().count()))),
                Span::styled(count, th::MUTED.fg()),
            ]),
            search_a,
        );
    }

    // The columns: a title before the first row of each section, a blank row between sections.
    let (mut lines, mut last) = ([vec![], vec![]], ["", ""]);
    let (mut at, mut head_before) = ((0, 0), false);
    let mut row_at = vec![];
    let notify_off = ROWS
        .iter()
        .position(|r| r.key == "notify")
        .is_some_and(|i| s.values[i] == "off");
    for (pos, &i) in vis.iter().enumerate() {
        let r = &ROWS[i];
        let c = col_of(r.section);
        let new = r.section != last[c];
        if new {
            if !lines[c].is_empty() {
                lines[c].push(Line::default());
            }
            lines[c].push(modal::section(r.section, colw));
            last[c] = r.section;
        }
        if pos == sel {
            (at, head_before) = ((c, lines[c].len()), new);
        }
        row_at.push((c, lines[c].len()));
        // With notifications off their details do nothing: they recede.
        let dim = r.section == "Notifications" && r.key != "notify" && notify_off;
        lines[c].push(field(
            (r.name, th::SECONDARY),
            name_w[c],
            &s.values[i],
            (pos == sel, dim),
            colw,
            "",
        ));
    }
    if vis.is_empty() {
        lines[0].push(Line::styled("no matching settings", th::MUTED.fg()));
    }
    let rows = list_h as usize;
    let mut first = (at.1 + 1).saturating_sub(rows);
    if head_before && first == at.1 && first > 0 && rows > 1 {
        first -= 1;
    }
    let total = lines[0].len().max(lines[1].len());
    for (c, col) in lines.into_iter().enumerate() {
        let x = inner.x + (c * (colw + GAP)) as u16;
        f.render_widget(
            Paragraph::new(col.into_iter().skip(first).take(rows).collect::<Vec<_>>()),
            Rect::new(x, list_y, colw as u16, list_h),
        );
    }
    // More rows above or below than fit: an arrow in the last cell of the first / last row.
    let edge = inner.right().saturating_sub(1);
    if first > 0 && list_h > 0 {
        f.render_widget(
            Line::styled("▲", th::MUTED.fg()),
            Rect::new(edge, list_y, 1, 1),
        );
    }
    if first + rows < total && list_h > 0 {
        f.render_widget(
            Line::styled("▼", th::MUTED.fg()),
            Rect::new(edge, list_y + list_h - 1, 1, 1),
        );
    }
    for (pos, &(c, line)) in row_at.iter().enumerate() {
        if (first..first + rows).contains(&line) {
            let x = inner.x + (c * (colw + GAP)) as u16;
            let y = list_y + (line - first) as u16;
            hit.push((Rect::new(x, y, colw as u16, 1), Hit::SettingsRow(pos)));
        }
    }
    drop(hit);

    // The tip of the picked row, on a band across the layer: its name bold, then what it does.
    if let Some(&i) = vis.get(sel) {
        let r = &ROWS[i];
        let lead = lead(r.name);
        let mut tip = vec![];
        wrap(
            &mut tip,
            r.tip,
            iw.saturating_sub(lead).max(8),
            th::SECONDARY.fg(),
            "",
        );
        let name = Span::styled(format!(" {}  ", r.name), th::TEXT.fg().bold());
        let mut band: Vec<Line> = vec![];
        if stack && tip_n == tip_rows {
            band.push(Line::from(name.clone()).style(th::BAND.bg_style()));
        }
        band.extend(tip.into_iter().enumerate().map(|(n, mut l)| {
            let head = if n == 0 && !stack {
                name.clone()
            } else {
                Span::raw(" ".repeat(lead.max(1)))
            };
            l.spans.insert(0, head);
            l.style(th::BAND.bg_style())
        }));
        band.truncate(tip_n);
        f.render_widget(Paragraph::new(band).style(th::BAND.bg_style()), tip_a);
    }
    let keys: &[(&str, &str)] = if s.typing {
        &[("type", "filter"), ("Enter", "done"), ("Esc", "clear")]
    } else {
        &[
            ("↑↓", "move"),
            ("←→", "change"),
            ("Space", "toggle"),
            ("/", "search"),
            ("d", "reset"),
            ("Esc", "close"),
        ]
    };
    f.render_widget(
        if status.is_empty() && !s.note.is_empty() {
            Line::styled(clip(&s.note, iw), th::WARNING.fg().bold())
        } else if status.is_empty() {
            modal::hint(keys, iw)
        } else {
            Line::styled(clip(status, iw), th::ERROR.fg())
        },
        hint_a,
    );
}
