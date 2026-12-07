//! A modal list over the screen it was opened from: `/help` (grouped, filtered by typing) and the
//! permission-mode dropdown. One card, one row style (`layout::selectable`: `❯` and bold on the
//! picked row, the accent under the pointer), like the agent layer (`model.rs`).
//!
//! Ported from grok-build `xai-grok-pager/src/views/{shortcuts_help,modal_list,modal_window}.rs`
//! (Apache-2.0): the search row over a rule, section headers (`render_section_header`), the picked
//! row that opens its full text under it (`shortcuts_help` pattern A), the footer of keys.

use super::{
    App, Hit, Overlay, Screen,
    layout::{self, RowState, pad_x, section_title, selectable},
    state, theme as th,
    ui::{fold, hints},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    text::{Line, Span},
};
use rip_proto::Provider;
use serde_json::json;
use std::cell::RefCell;
use unicode_width::UnicodeWidthStr;

/// What the list is for: it decides what Enter does and which parts are drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Help,
    Mode,
}

pub enum Entry {
    /// A group title; not selectable.
    Head(&'static str),
    /// `key` and what it does; `mark` says it is the current one (the mode now); `tone` colours the
    /// key (the mode that never asks is red).
    Row {
        key: String,
        what: String,
        mark: bool,
        tone: Option<th::Role>,
    },
}

pub enum Act {
    Stay,
    Close,
    /// Enter on a row: its index in `entries`.
    Pick(usize),
}

pub struct List {
    pub kind: Kind,
    pub title: &'static str,
    pub entries: Vec<Entry>,
    /// What was typed (help only).
    pub query: String,
    /// The picked row: an index in `entries`.
    pub sel: usize,
    /// First line shown, kept so that the picked row is in view.
    top: usize,
}

impl List {
    pub fn help() -> Self {
        let mut entries = vec![];
        let mut at = "";
        for (group, key, what) in super::keys::help_rows() {
            if group != at {
                entries.push(Entry::Head(group));
                at = group;
            }
            entries.push(Entry::Row {
                key,
                what,
                mark: false,
                tone: None,
            });
        }
        Self::new(Kind::Help, "Keys and commands", entries, 0)
    }

    /// `modes`: (name, what it means, tone); `now` is the current one.
    pub fn modes(modes: &[(&str, &str, Option<th::Role>)], now: &str) -> Self {
        let entries: Vec<Entry> = modes
            .iter()
            .map(|(name, what, tone)| Entry::Row {
                key: (*name).into(),
                what: (*what).into(),
                mark: *name == now,
                tone: *tone,
            })
            .collect();
        let sel = modes.iter().position(|(n, ..)| *n == now).unwrap_or(0);
        Self::new(Kind::Mode, "Permission mode", entries, sel)
    }

    fn new(kind: Kind, title: &'static str, entries: Vec<Entry>, sel: usize) -> Self {
        let mut l = Self {
            kind,
            title,
            entries,
            query: String::new(),
            sel,
            top: 0,
        };
        l.settle();
        l
    }

    fn find(&self) -> bool {
        self.kind == Kind::Help
    }

    /// The entries that match what was typed: every word of it is in the key, the text or the group
    /// of a row; a group stays while one of its rows does.
    pub fn visible(&self) -> Vec<usize> {
        let q = self.query.to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut out: Vec<usize> = vec![];
        let (mut head, mut group) = (None, "");
        for (i, e) in self.entries.iter().enumerate() {
            match e {
                Entry::Head(g) => (head, group) = (Some(i), *g),
                Entry::Row { key, what, .. } => {
                    let hay = format!("{key} {what} {group}").to_lowercase();
                    if words.iter().all(|w| hay.contains(w)) {
                        out.extend(head.take());
                        out.push(i);
                    }
                }
            }
        }
        out
    }

    fn rows(&self) -> Vec<usize> {
        self.visible()
            .into_iter()
            .filter(|i| matches!(self.entries[*i], Entry::Row { .. }))
            .collect()
    }

    /// The picked row is one that is shown (the first one when it is not).
    fn settle(&mut self) {
        let rows = self.rows();
        if !rows.contains(&self.sel) {
            self.sel = rows.first().copied().unwrap_or(0);
        }
    }

    /// The picked row `d` rows on, stopping at the ends.
    pub fn step(&mut self, d: isize) {
        let rows = self.rows();
        let last = rows.len() as isize - 1;
        let at = rows.iter().position(|i| *i == self.sel).unwrap_or(0) as isize;
        if last >= 0 {
            self.sel = rows[(at + d).clamp(0, last) as usize];
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Act {
        let plain = !k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc if self.find() && !self.query.is_empty() => {
                self.query.clear();
                self.settle();
            }
            KeyCode::Esc => return Act::Close,
            KeyCode::Up | KeyCode::BackTab => self.step(-1),
            KeyCode::Down | KeyCode::Tab => self.step(1),
            KeyCode::Char('p') if ctrl => self.step(-1),
            KeyCode::Char('n') if ctrl => self.step(1),
            KeyCode::PageUp => self.step(-8),
            KeyCode::PageDown => self.step(8),
            KeyCode::Home => self.step(isize::MIN / 2),
            KeyCode::End => self.step(isize::MAX / 2),
            KeyCode::Enter if self.kind == Kind::Mode => return Act::Pick(self.sel),
            KeyCode::Enter => return Act::Close,
            KeyCode::Backspace if self.find() => {
                self.query.pop();
                self.settle();
            }
            KeyCode::Char('u') if ctrl && self.find() => {
                self.query.clear();
                self.settle();
            }
            KeyCode::Char(c) if plain && self.find() => {
                self.query.push(c);
                self.settle();
            }
            KeyCode::Char('j') if plain => self.step(1),
            KeyCode::Char('k') if plain => self.step(-1),
            // A digit picks the n-th row of a short list.
            KeyCode::Char(d @ '1'..='9') if plain => {
                let n = d as usize - '1' as usize;
                if let Some(i) = self.rows().get(n) {
                    return Act::Pick(*i);
                }
            }
            _ => {}
        }
        Act::Stay
    }
}

/// What each permission mode means, for the dropdown.
const MEANS: [(&str, &str); 5] = [
    ("default", "asks before anything that changes things"),
    ("acceptEdits", "file edits go through, the rest asks"),
    ("auto", "Claude Code's auto mode"),
    ("plan", "plans, changes nothing"),
    (rip_proto::FULL_ACCESS, "never asks"),
];

/// A mode the list offers: its name, what it means, and its colour (the one that never asks is red).
type Mode = (&'static str, &'static str, Option<th::Role>);

fn mode_of(name: &str) -> Mode {
    let (name, what) = MEANS
        .iter()
        .find(|(n, _)| *n == name)
        .copied()
        .unwrap_or(MEANS[0]);
    let tone = (name == rip_proto::FULL_ACCESS).then_some(th::ERROR);
    (name, what, tone)
}

impl App {
    /// The permission modes this screen can switch among and the one it has now: Claude has five,
    /// Grok two (asking about everything, and full access); Home sets those of the next thread, a
    /// thread's from its next turn. `None` where there is nothing to switch (Home, Grok).
    pub(super) fn mode_state(&self) -> Option<(Vec<Mode>, String)> {
        match self.screen {
            Screen::Home if self.claude => Some((
                state::MODES.iter().map(|m| mode_of(m)).collect(),
                self.mode.clone(),
            )),
            Screen::Home => None,
            Screen::Thread => {
                let t = self.cur()?;
                Some(match &t.provider {
                    Provider::Claude {
                        permission_mode, ..
                    } => (
                        state::MODES.iter().map(|m| mode_of(m)).collect(),
                        match permission_mode.as_deref() {
                            Some("bypassPermissions") => rip_proto::FULL_ACCESS.into(),
                            m => m.unwrap_or("default").into(),
                        },
                    ),
                    p => (
                        ["default", rip_proto::FULL_ACCESS]
                            .map(mode_of)
                            .into_iter()
                            .map(|(n, w, t)| {
                                let w = if n == "default" {
                                    "asks about everything"
                                } else {
                                    w
                                };
                                (n, w, t)
                            })
                            .collect(),
                        if p.full_access() {
                            rip_proto::FULL_ACCESS.into()
                        } else {
                            "default".into()
                        },
                    ),
                })
            }
        }
    }

    /// A click on the mode in the prompt, `/mode`: the list of modes, the current one picked.
    pub(super) fn open_mode(&mut self) {
        if let Some((modes, now)) = self.mode_state() {
            self.status.clear();
            self.overlay = Some(Overlay::List(List::modes(&modes, &now)));
        }
    }

    /// Switch to `next`: for the next new thread (Home, saved), or the open thread's next turn.
    pub(super) fn set_mode(&mut self, next: &str) {
        match self.screen {
            Screen::Home => {
                self.mode = next.into();
                if let Err(e) = state::write_mode(&self.home, &self.mode) {
                    self.status = format!("cannot save the mode: {e}");
                }
            }
            Screen::Thread => {
                let Some(id) = self.cur().map(|t| t.id.clone()) else {
                    return;
                };
                self.call(
                    "thread.configure",
                    json!({"thread": id, "permission_mode": next}),
                );
            }
        }
    }

    /// What Enter or a digit does on the list: the mode, or nothing for the help.
    fn list_pick(&mut self, l: &List, i: usize) -> Option<()> {
        if let (Kind::Mode, Entry::Row { key, .. }) = (l.kind, l.entries.get(i)?) {
            self.set_mode(&key.clone());
        }
        Some(())
    }

    pub(super) fn list_key(&mut self, mut l: List, k: KeyEvent) -> Option<List> {
        match l.key(k) {
            Act::Stay => Some(l),
            Act::Close => None,
            Act::Pick(i) => {
                self.list_pick(&l, i);
                None
            }
        }
    }

    /// A click on a row: the mode is taken, a key of the help is picked.
    pub(super) fn list_click(&mut self, mut l: List, i: usize) -> Option<List> {
        if l.kind == Kind::Mode {
            self.list_pick(&l, i);
            return None;
        }
        l.sel = i;
        Some(l)
    }
}

/// Columns of a card on a screen `screen` wide: `want` at most, a column free each side.
fn card_w(screen: u16, want: u16) -> u16 {
    screen.saturating_sub(2).min(want).max(1)
}

/// Columns of text inside such a card (its frame, then its padding).
pub fn inner_w(screen: u16, want: u16) -> usize {
    let frame = card_w(screen, want).saturating_sub(2);
    usize::from(frame.saturating_sub(2 * pad_x(frame)))
}

/// The card of a modal: `want_w` columns at most, `want_h` rows at most, centred, over the screen
/// that is already drawn (faded); the `[x]` closes it. Returns the card.
pub fn shell(
    f: &mut Frame,
    hits: &RefCell<Vec<(Rect, Hit)>>,
    title: &str,
    want_w: u16,
    want_h: u16,
) -> layout::Card {
    let screen = f.area();
    th::fade(f.buffer_mut(), screen, 0.55);
    let w = card_w(screen.width, want_w);
    let h = screen.height.saturating_sub(2).min(want_h).max(1);
    let layer = Rect::new(
        screen.x + (screen.width - w) / 2,
        screen.y + (screen.height - h) / 2,
        w,
        h,
    );
    let card = layout::card(f, layer, title, true);
    hits.borrow_mut().push((
        Rect::new(layer.right().saturating_sub(6), layer.y, 5.min(w), 1),
        Hit::SettingsClose,
    ));
    card
}

/// The rows of `l` as lines of `w` columns, each with the entry it belongs to, and the lines the
/// picked row takes, its group title included when it is the first of the group (a picked row whose
/// text does not fit opens under itself).
fn lines(
    l: &List,
    w: usize,
    pad: usize,
    hover: Option<usize>,
) -> (Vec<(Line<'static>, usize)>, (usize, usize)) {
    let vis = l.visible();
    let keys = l
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Row { key, .. } => Some(key.width()),
            Entry::Head(_) => None,
        })
        .max()
        .unwrap_or(0)
        .min(if l.kind == Kind::Help { 14 } else { 20 });
    // Padding, the marker and a blank in front of the left spans; the padding after the right ones.
    let room = w.saturating_sub(2 * pad + 2);
    let mut out: Vec<(Line<'static>, usize)> = vec![];
    let mut picked = (0, 0);
    // The line of the group title, until its first row has been drawn.
    let mut head: Option<usize> = None;
    for (n, i) in vis.iter().enumerate() {
        match &l.entries[*i] {
            Entry::Head(g) => {
                if n > 0 {
                    out.push((Line::default(), *i));
                }
                head = Some(out.len());
                let mut title = section_title(g, w.saturating_sub(2 * pad));
                title.spans.insert(0, Span::raw(" ".repeat(pad)));
                out.push((title, *i));
            }
            Entry::Row {
                key,
                what,
                mark,
                tone,
            } => {
                let on = *i == l.sel;
                let above = head.take();
                let state = if on {
                    RowState::Selected
                } else if hover == Some(*i) {
                    RowState::Hover
                } else {
                    RowState::Rest
                };
                let key_style = match (tone, on) {
                    (Some(t), true) => t.fg().bold(),
                    (Some(t), false) => t.fg(),
                    (None, true) => th::TEXT.fg().bold(),
                    (None, false) => th::SECONDARY.fg(),
                };
                let what_style = if on { th::TEXT.fg() } else { th::MUTED.fg() };
                let mut left = vec![Span::styled(
                    format!("{key:<keys$}", key = clip_to(key, keys)),
                    key_style,
                )];
                // The text after the key; the picked row of the help opens its whole text under it.
                let desc = room.saturating_sub(keys + 2).max(8);
                let rows = if on && l.kind == Kind::Help && what.width() > desc {
                    fold(what, desc)
                } else {
                    vec![what.clone()]
                };
                left.push(Span::styled(format!("  {}", rows[0]), what_style));
                let right = if *mark {
                    vec![Span::styled(
                        super::icons::icon(super::icons::Icon::Check),
                        th::OK.fg(),
                    )]
                } else {
                    vec![]
                };
                let start = out.len();
                out.push((selectable(left, right, w, pad, state), *i));
                for more in rows.iter().skip(1) {
                    let used = 2 * pad + 2 + keys + 2 + more.width();
                    let line = Line::from(vec![
                        Span::raw(" ".repeat(pad + 2 + keys + 2)),
                        Span::styled(more.clone(), what_style),
                        Span::raw(" ".repeat(w.saturating_sub(used) + pad)),
                    ]);
                    out.push((th::lift(line), *i));
                }
                if on {
                    picked = (above.unwrap_or(start), out.len());
                }
            }
        }
    }
    (out, picked)
}

fn clip_to(s: &str, w: usize) -> String {
    super::ui::clip(s, w)
}

/// Draws the list in its card and records the clickable parts.
pub fn draw(
    f: &mut Frame,
    l: &mut List,
    hover: Option<Hit>,
    status: &str,
    hits: &RefCell<Vec<(Rect, Hit)>>,
) {
    let help = l.kind == Kind::Help;
    let want_h = if help { 40 } else { l.entries.len() as u16 + 5 };
    let card = shell(f, hits, l.title, if help { 84 } else { 64 }, want_h);
    let (frame, inner) = (card.frame, card.inner);
    let iw = inner.width as usize;
    let mut y = inner.y;
    if help {
        let shown = l.rows().len();
        let total = l
            .entries
            .iter()
            .filter(|e| matches!(e, Entry::Row { .. }))
            .count();
        let mut spans = vec![Span::styled("/ ", th::ACCENT.fg())];
        if l.query.is_empty() {
            spans.push(Span::styled("type to filter", th::MUTED.fg()));
        } else {
            spans.push(Span::styled(l.query.clone(), th::TEXT.fg()));
            spans.push(Span::styled("▏", th::ACCENT.fg()));
        }
        let count = format!("{shown}/{total}");
        let used = spans.iter().map(Span::width).sum::<usize>();
        spans.push(Span::raw(
            " ".repeat(iw.saturating_sub(used + count.width())),
        ));
        spans.push(Span::styled(count, th::MUTED.fg()));
        f.render_widget(Line::from(spans), Rect::new(inner.x, y, inner.width, 1));
        y += 2;
    }
    let foot_y = inner.bottom().saturating_sub(1);
    let list = Rect::new(frame.x, y, frame.width, foot_y.saturating_sub(y + 1));
    let hov = match hover {
        Some(Hit::ModalRow(i)) => Some(i),
        _ => None,
    };
    let (all, picked) = lines(l, frame.width as usize, pad_x(frame.width) as usize, hov);
    if all.is_empty() {
        f.render_widget(
            Line::styled("no key matches", th::MUTED.fg()),
            Rect::new(inner.x, y, inner.width, 1),
        );
    }
    // The picked row stays in view, with its group title above it when it is the first of the group.
    let h = list.height as usize;
    if picked.0 < l.top {
        l.top = picked.0;
    }
    if picked.1 > l.top + h {
        l.top = picked.1.saturating_sub(h);
    }
    l.top = l.top.min(all.len().saturating_sub(h));
    for (row, (line, entry)) in all.into_iter().skip(l.top).take(h).enumerate() {
        let r = Rect::new(list.x, list.y + row as u16, list.width, 1);
        f.render_widget(line, r);
        if matches!(l.entries[entry], Entry::Row { .. }) {
            hits.borrow_mut().push((r, Hit::ModalRow(entry)));
        }
    }
    let foot = Rect::new(inner.x, foot_y, inner.width, 1);
    let keys: &[(&str, &str)] = match (l.kind, l.query.is_empty()) {
        (Kind::Help, true) => &[("↑↓", "move"), ("type", "filter"), ("Esc", "close")],
        (Kind::Help, false) => &[("↑↓", "move"), ("Esc", "clear"), ("Enter", "close")],
        (Kind::Mode, _) => &[("↑↓", "move"), ("Enter", "select"), ("Esc", "close")],
    };
    f.render_widget(
        if status.is_empty() {
            hints(keys, iw)
        } else {
            Line::styled(super::ui::clip(status, iw), th::ERROR.fg())
        },
        foot,
    );
}
