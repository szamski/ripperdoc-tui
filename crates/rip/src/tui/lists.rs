//! The layers that list things to act on: the queue of the open thread (`/queue`), the hits of
//! `/search` and the earlier messages of Ctrl+Shift+h (`/history`, filtered as you type with the matcher
//! of the completion popup). Each is a column of one-line rows; what a key does depends on `Kind`. (`/undo` is the
//! diff view, which puts a turn back.)

use super::{
    App, Hit, Overlay,
    layout::{RowState, selectable},
    modal, theme as th,
    ui::clip,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType},
};
use rip_proto::Queued;
use serde_json::json;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// ↑↓ select, `e` takes the message back into the prompt, `x` removes it, Enter steers with it.
    Queue,
    /// Enter opens the thread.
    Search,
    /// Typing filters your earlier messages, Enter puts the picked one in the prompt.
    History,
}

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub label: String,
    /// The queue id of the message, or the number of the turn.
    pub id: u64,
    pub thread: String,
    /// Where it comes from, at the right of the row.
    pub meta: String,
}

pub(super) struct Rows {
    pub kind: Kind,
    pub title: String,
    pub items: Vec<Item>,
    pub sel: usize,
    /// `History`: what is typed, and every message it filters (newest first; an item's `id` is
    /// its index here).
    pub query: String,
    pub pool: Vec<(String, String)>,
}

impl Rows {
    fn new(kind: Kind, title: &str, items: Vec<Item>) -> Self {
        Self {
            kind,
            title: title.into(),
            items,
            sel: 0,
            query: String::new(),
            pool: vec![],
        }
    }

    /// The finder over `pool` (newest first), nothing typed yet.
    pub(super) fn finder(pool: Vec<(String, String)>) -> Self {
        let mut r = Self::new(Kind::History, "History", vec![]);
        r.pool = pool;
        r.refilter();
        r
    }

    /// `History`: the messages that match the query, the best first (the newest first among equals).
    pub(super) fn refilter(&mut self) {
        let mut hits: Vec<(i32, usize)> = self
            .pool
            .iter()
            .enumerate()
            .filter_map(|(i, (t, _))| Some((super::complete::score(&self.query, t)?, i)))
            .collect();
        hits.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        self.items = hits
            .into_iter()
            .map(|(_, i)| Item {
                label: one_line(&self.pool[i].0),
                id: i as u64,
                thread: String::new(),
                meta: self.pool[i].1.clone(),
            })
            .collect();
        self.sel = 0;
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl App {
    fn queue_items(&self) -> Vec<Item> {
        let Some(id) = self.current.as_ref() else {
            return vec![];
        };
        self.queue.get(id).map_or(vec![], |q| {
            q.items
                .iter()
                .enumerate()
                .map(|(i, m)| Item {
                    label: format!("{}  {}", i + 1, one_line(&m.text)),
                    id: m.id,
                    thread: id.clone(),
                    meta: String::new(),
                })
                .collect()
        })
    }

    pub(super) fn open_queue(&mut self) {
        let items = self.queue_items();
        if items.is_empty() {
            self.status = "nothing is queued".into();
            return;
        }
        self.overlay = Some(Overlay::Rows(Rows::new(Kind::Queue, "Queue", items)));
    }

    /// `/search TEXT`: ripd's full-text search over every thread.
    pub(super) fn open_search(&mut self, query: &str) {
        if query.is_empty() {
            self.status = "usage: /search TEXT".into();
            return;
        }
        let Some(hits) = self.search_all(query) else {
            return;
        };
        if hits.is_empty() {
            self.status = format!("no message matches \"{query}\"");
            return;
        }
        let items = hits
            .into_iter()
            .map(|h| Item {
                label: format!(
                    "{}  {}",
                    h.title
                        .as_deref()
                        .map_or_else(|| super::hosts::short(&h.thread_id), one_line),
                    one_line(&h.snippet.replace(['«', '»'], ""))
                ),
                id: h.seq,
                thread: h.thread_id,
                meta: String::new(),
            })
            .collect();
        self.overlay = Some(Overlay::Rows(Rows::new(
            Kind::Search,
            &format!("Search · {query}"),
            items,
        )));
    }

    /// Ctrl+Shift+h (`/history`): a finder over the messages you sent before (this thread's first, then
    /// the rest). Typing filters, Enter puts the picked one in the prompt.
    pub(super) fn open_history(&mut self) {
        let pool = self.history_list();
        if pool.is_empty() {
            self.status = "no earlier messages yet".into();
            return;
        }
        self.overlay = Some(Overlay::Rows(Rows::finder(pool)));
    }

    /// A key of the history finder: letters go to the query, the arrows move.
    fn history_key(&mut self, mut r: Rows, k: KeyEvent) -> Option<Rows> {
        let n = r.items.len().saturating_sub(1);
        let page = self.view_h.max(1);
        let mods = k.modifiers;
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => return None,
            KeyCode::Enter => {
                if let Some(text) = r
                    .items
                    .get(r.sel)
                    .map(|it| r.pool[it.id as usize].0.clone())
                {
                    self.checkpoint();
                    self.set_input(text);
                    self.block_at = None;
                    return None;
                }
            }
            KeyCode::Up => r.sel = r.sel.saturating_sub(1),
            KeyCode::Down => r.sel = (r.sel + 1).min(n),
            KeyCode::Char('p') if ctrl => r.sel = r.sel.saturating_sub(1),
            KeyCode::Char('n') if ctrl => r.sel = (r.sel + 1).min(n),
            KeyCode::PageUp => r.sel = r.sel.saturating_sub(page),
            KeyCode::PageDown => r.sel = (r.sel + page).min(n),
            KeyCode::Backspace => {
                r.query.pop();
                r.refilter();
            }
            KeyCode::Char('u') if ctrl => {
                r.query.clear();
                r.refilter();
            }
            KeyCode::Char(c) if !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                r.query.push(c);
                r.refilter();
            }
            _ => {}
        }
        Some(r)
    }

    /// `/fork [turn]`: a new thread that starts from this conversation (up to the end of `turn`).
    pub(super) fn fork_thread(&mut self, turn: Option<u64>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let forked = self.call_thread(
            "thread.fork",
            json!({"thread": id, "turn": turn, "worktree": false}),
        );
        if let Some(t) = forked {
            let id = t.id.clone();
            self.upsert(t);
            self.open_thread(id);
        }
    }

    /// The queued message `id` out of the queue (ripd confirms), as it was.
    fn queue_take(&mut self, thread: &str, id: u64) -> Option<Queued> {
        let item = self
            .queue
            .get(thread)?
            .items
            .iter()
            .find(|m| m.id == id)?
            .clone();
        let q = self
            .call(
                "queue.remove",
                json!({"thread": thread, "all": false, "id": id}),
            )
            .and_then(|v| serde_json::from_value(v).ok())?;
        self.queue.insert(thread.into(), q);
        Some(item)
    }

    /// The text and chips of `m` in the prompt (what was there stays a ctrl+z away).
    fn load_prompt(&mut self, m: Queued) {
        self.checkpoint();
        self.set_input(m.text);
        self.attached
            .extend(m.attachments.iter().map(|a| PathBuf::from(&a.path)));
    }

    pub(super) fn rows_key(&mut self, mut r: Rows, k: KeyEvent) -> Option<Rows> {
        if r.kind == Kind::History {
            return self.history_key(r, k);
        }
        if r.kind == Kind::Queue {
            r.items = self.queue_items();
        }
        let n = r.items.len();
        r.sel = r.sel.min(n.saturating_sub(1));
        let page = self.view_h.max(1);
        let at = r.items.get(r.sel).cloned();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return None,
            KeyCode::Up | KeyCode::Char('k') => r.sel = r.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => r.sel = (r.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => r.sel = r.sel.saturating_sub(page),
            KeyCode::PageDown => r.sel = (r.sel + page).min(n.saturating_sub(1)),
            KeyCode::Home => r.sel = 0,
            KeyCode::End => r.sel = n.saturating_sub(1),
            _ => return self.row_action(r, at, k),
        }
        Some(r)
    }

    /// The keys that are not for moving: what the layer is for.
    fn row_action(&mut self, r: Rows, at: Option<Item>, k: KeyEvent) -> Option<Rows> {
        let it = at?;
        match (r.kind, k.code) {
            (Kind::Queue, KeyCode::Char('x')) => {
                self.queue_take(&it.thread, it.id);
            }
            (Kind::Queue, KeyCode::Char('e')) => {
                let m = self.queue_take(&it.thread, it.id)?;
                self.load_prompt(m);
                return None;
            }
            // Steer with this one now: it leaves the queue and cuts the turn short.
            (Kind::Queue, KeyCode::Enter) => {
                let m = self.queue_take(&it.thread, it.id)?;
                let files: Vec<PathBuf> = m
                    .attachments
                    .iter()
                    .map(|a| PathBuf::from(&a.path))
                    .collect();
                if !self.send_to(&it.thread, &m.text, &files, "steer") {
                    self.load_prompt(m);
                }
                return None;
            }
            (Kind::Search, KeyCode::Enter) => {
                self.open_thread(it.thread);
                return None;
            }
            _ => {}
        }
        Some(r)
    }

    /// A click on a row selects it; a list whose Enter is harmless acts on it too.
    pub(super) fn rows_click(&mut self, mut r: Rows, i: usize) -> Option<Rows> {
        r.sel = i;
        if r.kind == Kind::Queue {
            return Some(r);
        }
        self.rows_key(
            r,
            KeyEvent::new(
                KeyCode::Enter,
                ratatui::crossterm::event::KeyModifiers::NONE,
            ),
        )
    }
}

/// `text` as spans with what `query` matches in the accent of keys, bold: the whole of it where it
/// is a substring, else the letters the fuzzy match took, in order.
fn marked(text: &str, query: &str, base: Style) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let (t, q): (Vec<char>, Vec<char>) = (
        chars.iter().map(|c| low(*c)).collect(),
        query.chars().map(low).collect(),
    );
    let mut on = vec![false; chars.len()];
    if !q.is_empty() {
        if let Some(i) = t.windows(q.len()).position(|w| w == q.as_slice()) {
            on[i..i + q.len()].fill(true);
        } else {
            let mut at = 0;
            for qc in &q {
                if let Some(p) = t[at..].iter().position(|c| c == qc) {
                    on[at + p] = true;
                    at += p + 1;
                }
            }
        }
    }
    let mut out: Vec<Span<'static>> = vec![];
    for (c, m) in chars.into_iter().zip(on) {
        let style = if m { th::MARK.fg().bold() } else { base };
        match out.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push(c),
            _ => out.push(Span::styled(c.to_string(), style)),
        }
    }
    out
}

/// What a layer without a window around it calls for: the layer of rows as a modal. Where the
/// prompt is known (`prompt`) it sits right above it, as wide, else it is centred.
pub(super) fn modal(app: &mut App, f: &mut Frame, mut r: Rows, prompt: Option<Rect>) -> Rows {
    if r.kind == Kind::Queue {
        r.items = app.queue_items();
    }
    let finder = r.kind == Kind::History;
    r.sel = r.sel.min(r.items.len().saturating_sub(1));
    let sub = match r.kind {
        Kind::Queue => format!("{} queued", r.items.len()),
        Kind::Search => format!("{} threads", r.items.len()),
        Kind::History => format!(
            "{} message{} · this thread first",
            r.pool.len(),
            if r.pool.len() == 1 { "" } else { "s" }
        ),
    };
    let screen = f.area();
    // The title, the filter box (the finder), the rows, a blank, the keys; the border around.
    let fixed: usize = if finder { 4 } else { 1 } + 3;
    let above = prompt.map_or(screen.height, |p| p.y).saturating_sub(2) as usize;
    let h = r
        .items
        .len()
        .clamp(1, 10)
        .min(above.saturating_sub(fixed).max(1));
    let want_h = (h + fixed + 2) as u16;
    let (x, w) = prompt.map_or(
        (screen.x + 1, screen.width.saturating_sub(2).min(100)),
        |p| (p.x, p.width),
    );
    let layer = match prompt {
        Some(p) => Rect::new(x, p.y.saturating_sub(want_h), w, want_h.min(p.y)),
        None => Rect::new(
            screen.x + screen.width.saturating_sub(w) / 2,
            screen.y + screen.height.saturating_sub(want_h) / 2,
            w,
            want_h,
        ),
    };
    let card = modal::frame_at(f, &app.hits, layer, &r.title, &sub);
    let inner = card.inner;
    let mut y = inner.y;
    if finder {
        let b = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(th::BORDER_FOCUS.fg());
        let at = Rect::new(inner.x, y, inner.width, 3);
        let inside = b.inner(at);
        f.render_widget(b, at);
        let count = format!("{} of {} ", r.items.len(), r.pool.len());
        let mut spans = vec![Span::styled(" / ", th::MARK.fg())];
        if r.query.is_empty() {
            spans.push(Span::styled("▌", th::ACCENT.fg()));
            spans.push(Span::styled(" type to filter", th::MUTED.fg()));
        } else {
            spans.push(Span::styled(r.query.clone(), th::TEXT.fg()));
            spans.push(Span::styled("▌", th::ACCENT.fg()));
        }
        let used = spans.iter().map(Span::width).sum::<usize>();
        spans.push(Span::raw(" ".repeat(
            (inside.width as usize).saturating_sub(used + count.len()),
        )));
        spans.push(Span::styled(count, th::MUTED.fg()));
        f.render_widget(Line::from(spans), inside);
        y += 3;
    }
    let foot_y = inner.bottom().saturating_sub(1);
    let rows = usize::from(foot_y.saturating_sub(y + 1)).max(1);
    app.view_h = rows;
    if r.items.is_empty() {
        let none = if finder {
            "no matching message"
        } else {
            "nothing left"
        };
        f.render_widget(
            Line::styled(none, th::MUTED.fg()),
            Rect::new(inner.x, y, inner.width, 1),
        );
    }
    let first = (r.sel + 1).saturating_sub(rows);
    let w = inner.width as usize;
    for (i, it) in r.items.iter().enumerate().skip(first).take(rows) {
        let on = i == r.sel;
        let at = Rect::new(inner.x, y + (i - first) as u16, inner.width, 1);
        app.hits.borrow_mut().push((at, Hit::Row(i)));
        let state = match (on, app.hover == Some(Hit::Row(i))) {
            (true, _) => RowState::Selected,
            (_, true) => RowState::Hover,
            _ => RowState::Rest,
        };
        let meta = clip(&it.meta, w / 3);
        let label = clip(&it.label, w.saturating_sub(2 + meta.chars().count() + 3));
        let base = if on {
            th::TEXT.fg().bold()
        } else {
            th::TEXT.fg()
        };
        let left = if finder {
            marked(&label, &r.query, base)
        } else {
            vec![Span::styled(label, base)]
        };
        let right = vec![Span::styled(meta, th::MUTED.fg())];
        f.render_widget(selectable(left, right, w, 0, state), at);
    }
    let line = if !app.status.is_empty() {
        Line::styled(clip(&app.status, w), th::ERROR.fg())
    } else {
        let items: &[(&str, &str)] = match r.kind {
            Kind::Queue => &[
                ("Enter", "steer now"),
                ("↑↓", "select"),
                ("e", "edit"),
                ("x", "remove"),
                ("Esc", "close"),
            ],
            Kind::Search => &[("Enter", "open"), ("↑↓", "select"), ("Esc", "close")],
            Kind::History => &[
                ("Enter", "put it in the prompt"),
                ("↑↓", "select"),
                ("Esc", "close"),
            ],
        };
        modal::hint(items, w)
    };
    f.render_widget(line, Rect::new(inner.x, foot_y, inner.width, 1));
    r
}

/// The layer drawn as the pane of a window (nothing reaches it: `draw_screen` draws rows as a
/// modal); kept for the one call that names it.
pub(super) fn draw(app: &mut App, f: &mut Frame, r: Rows, _: Rect, _: Rect, _: Rect) -> Rows {
    modal(app, f, r, None)
}
