//! The look every modal shares (`shell`, `frame_at`, `pane`, `hint`, `section`): the screen under it
//! dimmed (once, in `dim`), a rounded `line/strong` frame on the ground colour, the title in the
//! first row inside it (bold, then what it is for in muted) and a `[x]` at the right, one muted line
//! of keys at the bottom. On it, a modal list over the screen it was opened from: `/help` (grouped in
//! two columns where they fit, filtered by typing) and the permission-mode dropdown. One row style
//! (`layout::selectable`: `❯` and the lifted row), like the agent layer (`model.rs`).
//!
//! Ported from grok-build `xai-grok-pager/src/views/{shortcuts_help,modal_list,modal_window}.rs`
//! (Apache-2.0): the search row over a rule, section headers (`render_section_header`), the picked
//! row that opens its full text under it (`shortcuts_help` pattern A), the footer of keys.

use super::{
    App, Hit, Overlay, Screen,
    layout::{self, RowState, pad_x, selectable},
    state, theme as th,
    ui::fold,
};
use ratatui::{
    Frame,
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, BorderType, Clear},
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
    /// What the list is for, after the title.
    pub sub: &'static str,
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
        Self::new(Kind::Help, "Help", "keys and commands", entries, 0)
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
        Self::new(Kind::Mode, "Permission mode", "", entries, sel)
    }

    fn new(
        kind: Kind,
        title: &'static str,
        sub: &'static str,
        entries: Vec<Entry>,
        sel: usize,
    ) -> Self {
        let mut l = Self {
            kind,
            title,
            sub,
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

/// What the permission mode `name` means (Grok's `default` asks about everything).
pub fn mode_means(name: &str, claude: bool) -> &'static str {
    match name {
        "default" if !claude => "asks about everything",
        _ => mode_of(name).1,
    }
}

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

/// How much of the screen under a modal is taken away (the design draws it at 30% opacity).
const DIM: f32 = 0.70;
/// Columns between the two columns of a modal.
const GAP: usize = 4;

/// The screen under a modal, dimmed: the one place that does it.
pub fn dim(buf: &mut Buffer, area: Rect) {
    th::fade(buf, area, DIM);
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

/// The frame of every modal at `layer`, over the screen that is already drawn (dimmed here): a
/// rounded `line/strong` border on the ground colour, the title bold in the first row inside it,
/// `sub` after it in muted, and a `[x]` at the right that closes. `inner` is what is left under the
/// title row, padded at the sides.
pub fn frame_at(
    f: &mut Frame,
    hits: &RefCell<Vec<(Rect, Hit)>>,
    layer: Rect,
    title: &str,
    sub: &str,
) -> layout::Card {
    let screen = f.area();
    dim(f.buffer_mut(), screen);
    f.render_widget(Clear, layer);
    th::wash(f.buffer_mut(), layer);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th::BORDER_FOCUS.fg());
    let frame = block.inner(layer);
    f.render_widget(block, layer);
    let p = pad_x(frame.width);
    let inner = Rect::new(
        frame.x + p,
        frame.y + 1,
        frame.width.saturating_sub(2 * p),
        frame.height.saturating_sub(1),
    );
    let mut head = vec![Span::styled(title.to_string(), th::TEXT.fg().bold())];
    if !sub.is_empty() {
        head.push(Span::styled(format!("  {sub}"), th::MUTED.fg()));
    }
    f.render_widget(
        Line::from(head),
        Rect::new(inner.x, frame.y, inner.width.saturating_sub(4), 1),
    );
    let x = inner.right().saturating_sub(3);
    f.render_widget(
        Line::styled("[x]", th::SECONDARY.fg()),
        Rect::new(x, frame.y, 3.min(inner.width), 1),
    );
    hits.borrow_mut().push((
        Rect::new(x.saturating_sub(1), frame.y, 5, 1),
        Hit::SettingsClose,
    ));
    layout::Card { frame, inner }
}

/// The frame of a modal near the top of the screen, centred across: `want_w` columns at most, `want_h` rows at most.
pub fn shell(
    f: &mut Frame,
    hits: &RefCell<Vec<(Rect, Hit)>>,
    title: &str,
    sub: &str,
    want_w: u16,
    want_h: u16,
) -> layout::Card {
    let screen = f.area();
    let w = card_w(screen.width, want_w);
    let h = screen.height.saturating_sub(2).min(want_h).max(1);
    let layer = Rect::new(
        screen.x + (screen.width - w) / 2,
        // The design puts a modal near the top (3 rows down); a tall one is centred.
        screen.y + ((screen.height - h) / 2).min(3),
        w,
        h,
    );
    frame_at(f, hits, layer, title, sub)
}

/// A pane over a modal (a dropdown): raised, in the same border, no title. Returns the inside.
pub fn pane(f: &mut Frame, layer: Rect) -> Rect {
    f.render_widget(Clear, layer);
    layout::fill_inside(f.buffer_mut(), layer, th::RAISED);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th::BORDER_FOCUS.fg());
    let inside = block.inner(layer);
    f.render_widget(block, layer);
    inside
}

/// The keys line of a modal: `Enter:open │ ←→:change`, the keys in the accent of keys, the rest
/// muted, as many leading items as fit in `w`.
pub fn hint(items: &[(&str, &str)], w: usize) -> Line<'static> {
    let (mut spans, mut used) = (vec![], 0);
    for (i, (k, d)) in items.iter().enumerate() {
        let sep = if i > 0 { " │ " } else { "" };
        let need = sep.width() + k.width() + 1 + d.width();
        if used + need > w {
            break;
        }
        if i > 0 {
            spans.push(Span::styled(sep, th::MUTED.fg()));
        }
        spans.push(Span::styled(k.to_string(), th::MARK.fg()));
        spans.push(Span::styled(format!(":{d}"), th::MUTED.fg()));
        used += need;
    }
    Line::from(spans)
}

/// `Tokens ─────────` in `w` columns: the title bold, a rule to the end.
pub fn section(title: &str, w: usize) -> Line<'static> {
    let rule = w.saturating_sub(title.width() + 1);
    Line::from(vec![
        Span::styled(title.to_string(), th::SECONDARY.fg().bold()),
        Span::styled(format!(" {}", "─".repeat(rule)), th::BORDER.fg()),
    ])
}

/// Width of the key column: the longest key, up to what a column can spare.
fn key_w(l: &List) -> usize {
    l.entries
        .iter()
        .filter_map(|e| match e {
            Entry::Row { key, .. } => Some(key.width()),
            Entry::Head(_) => None,
        })
        .max()
        .unwrap_or(0)
        .min(if l.kind == Kind::Help { 14 } else { 20 })
}

/// `vis` cut at a group boundary into two columns as even as the order allows.
fn halves(l: &List, vis: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let starts = vis
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(l.entries[**i], Entry::Head(_)))
        .map(|(n, _)| n)
        .skip(1);
    let cut = starts
        .min_by_key(|n| (*n).max(vis.len() - *n))
        .unwrap_or(vis.len());
    (vis[..cut].to_vec(), vis[cut..].to_vec())
}

/// The entries `vis` as lines of `w` columns, each with the entry it belongs to, and the lines the
/// picked row takes, its group title included when it is the first of the group (a picked row whose
/// text does not fit opens under itself).
fn lines(
    l: &List,
    vis: &[usize],
    w: usize,
    keys: usize,
    hover: Option<usize>,
) -> (Vec<(Line<'static>, usize)>, (usize, usize)) {
    // The marker and a blank in front of the left spans.
    let room = w.saturating_sub(2);
    let help = l.kind == Kind::Help;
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
                out.push((section(g, w), *i));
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
                let key_style = match (tone, on, help) {
                    (Some(t), true, _) => t.fg().bold(),
                    (Some(t), false, _) => t.fg(),
                    (None, true, true) => th::MARK.fg().bold(),
                    (None, false, true) => th::MARK.fg(),
                    (None, true, false) => th::TEXT.fg().bold(),
                    (None, false, false) => th::SECONDARY.fg(),
                };
                let what_style = match (on, help) {
                    (true, _) => th::TEXT.fg(),
                    (false, true) => th::SECONDARY.fg(),
                    (false, false) => th::MUTED.fg(),
                };
                let mut left = vec![Span::styled(
                    format!("{key:<keys$}", key = clip_to(key, keys)),
                    key_style,
                )];
                // The text after the key; the picked row of the help opens its whole text under it.
                let desc = room.saturating_sub(keys + 2).max(8);
                let rows = if on && help && what.width() > desc {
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
                out.push((selectable(left, right, w, 0, state), *i));
                for more in rows.iter().skip(1) {
                    let used = 2 + keys + 2 + more.width();
                    let line = Line::from(vec![
                        Span::raw(" ".repeat(2 + keys + 2)),
                        Span::styled(more.clone(), what_style),
                        Span::raw(" ".repeat(w.saturating_sub(used))),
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

/// The filter box of the help: `/ ▌ type to filter…` in a rounded frame, how many rows match at
/// the right.
fn search(f: &mut Frame, at: Rect, l: &List) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th::BORDER_FOCUS.fg());
    let inside = block.inner(at);
    f.render_widget(block, at);
    let iw = inside.width as usize;
    let mut spans = vec![Span::styled(" / ", th::MARK.fg())];
    if l.query.is_empty() {
        spans.push(Span::styled("▌", th::ACCENT.fg()));
        spans.push(Span::styled(
            " type to filter: a key, a word, a /command",
            th::MUTED.fg(),
        ));
    } else {
        spans.push(Span::styled(l.query.clone(), th::TEXT.fg()));
        spans.push(Span::styled("▌", th::ACCENT.fg()));
    }
    let shown = l.rows().len();
    let total = l
        .entries
        .iter()
        .filter(|e| matches!(e, Entry::Row { .. }))
        .count();
    let count = format!("{shown}/{total} ");
    let used = spans.iter().map(Span::width).sum::<usize>();
    spans.push(Span::raw(
        " ".repeat(iw.saturating_sub(used + count.width())),
    ));
    spans.push(Span::styled(count, th::MUTED.fg()));
    f.render_widget(Line::from(spans), inside);
}

/// Draws the list in its modal and records the clickable parts. The help is two columns of groups
/// where the modal is wide enough, one column (scrolling) where it is not.
pub fn draw(
    f: &mut Frame,
    l: &mut List,
    hover: Option<Hit>,
    status: &str,
    hits: &RefCell<Vec<(Rect, Hit)>>,
) {
    let help = l.kind == Kind::Help;
    let want_w = if help { 120 } else { 64 };
    let iw = inner_w(f.area().width, want_w);
    let two = help && iw >= 100;
    let colw = if two { (iw - GAP) / 2 } else { iw };
    let kw = key_w(l);
    let cols = |vis: Vec<usize>| -> Vec<Vec<usize>> {
        if two {
            let (a, b) = halves(l, &vis);
            vec![a, b]
        } else {
            vec![vis]
        }
    };
    // As tall as the whole list needs, so it does not jump while filtering.
    let body = cols((0..l.entries.len()).collect())
        .iter()
        .map(|c| lines(l, c, colw, kw, None).0.len())
        .max()
        .unwrap_or(0);
    // Title, the filter box and a blank (help), the list, a blank, the keys; the border around.
    let want_h = body + if help { 4 } else { 0 } + 3 + 2;
    let card = shell(f, hits, l.title, l.sub, want_w, want_h as u16);
    let inner = card.inner;
    let mut y = inner.y;
    if help {
        search(f, Rect::new(inner.x, y, inner.width, 3), l);
        y += 4;
    }
    let foot_y = inner.bottom().saturating_sub(1);
    let h = usize::from(foot_y.saturating_sub(y + 1));
    let hov = match hover {
        Some(Hit::ModalRow(i)) => Some(i),
        _ => None,
    };
    let shown: Vec<_> = cols(l.visible())
        .iter()
        .map(|c| lines(l, c, colw, kw, hov))
        .collect();
    if shown.iter().all(|(all, _)| all.is_empty()) {
        f.render_widget(
            Line::styled("no key matches", th::MUTED.fg()),
            Rect::new(inner.x, y, inner.width, 1),
        );
    }
    // The picked row stays in view, with its group title above it when it is the first of the group.
    let picked = shown
        .iter()
        .find(|(all, _)| all.iter().any(|(_, e)| *e == l.sel))
        .map_or((0, 0), |(_, p)| *p);
    if picked.0 < l.top {
        l.top = picked.0;
    }
    if picked.1 > l.top + h {
        l.top = picked.1.saturating_sub(h);
    }
    let tallest = shown.iter().map(|(all, _)| all.len()).max().unwrap_or(0);
    l.top = l.top.min(tallest.saturating_sub(h));
    for (c, (all, _)) in shown.into_iter().enumerate() {
        let x = inner.x + (c * (colw + GAP)) as u16;
        for (row, (line, entry)) in all.into_iter().skip(l.top).take(h).enumerate() {
            let r = Rect::new(x, y + row as u16, colw as u16, 1);
            f.render_widget(line, r);
            if matches!(l.entries[entry], Entry::Row { .. }) {
                hits.borrow_mut().push((r, Hit::ModalRow(entry)));
            }
        }
    }
    let keys: &[(&str, &str)] = match (l.kind, l.query.is_empty()) {
        (Kind::Help, true) => &[("↑↓", "scroll"), ("type", "filter"), ("Esc", "close")],
        (Kind::Help, false) => &[("↑↓", "scroll"), ("Esc", "clear"), ("Enter", "close")],
        (Kind::Mode, _) => &[("↑↓", "move"), ("Enter", "select"), ("Esc", "close")],
    };
    f.render_widget(
        if status.is_empty() {
            hint(keys, inner.width as usize)
        } else {
            Line::styled(
                super::ui::clip(status, inner.width as usize),
                th::ERROR.fg(),
            )
        },
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}
