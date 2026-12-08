//! The layers that list things to act on: the queue of the open thread (`/queue`), the hits of
//! `/search` and the earlier messages of Alt+h (`/history`, filtered as you type with the matcher
//! of the completion popup). Each is a column of one-line rows; what a key does depends on `Kind`. (`/undo` is the
//! diff view, which puts a turn back.)

use super::{
    App, Hit, Overlay,
    layout::{RowState, pad_x, selectable},
    theme as th,
    ui::{clip, foot_hints},
    viewer::head_row,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    text::{Line, Span},
    widgets::Paragraph,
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
}

pub(super) struct Rows {
    pub kind: Kind,
    pub title: String,
    pub items: Vec<Item>,
    pub sel: usize,
    /// `History`: what is typed, and every message it filters (newest first; an item's `id` is
    /// its index here).
    pub query: String,
    pub pool: Vec<String>,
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

    /// `History`: the messages that match the query, the best first (the newest first among equals).
    fn refilter(&mut self) {
        let mut hits: Vec<(i32, usize)> = self
            .pool
            .iter()
            .enumerate()
            .filter_map(|(i, t)| Some((super::complete::score(&self.query, t)?, i)))
            .collect();
        hits.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        self.items = hits
            .into_iter()
            .map(|(_, i)| Item {
                label: one_line(&self.pool[i]),
                id: i as u64,
                thread: String::new(),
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
            })
            .collect();
        self.overlay = Some(Overlay::Rows(Rows::new(
            Kind::Search,
            &format!("Search · {query}"),
            items,
        )));
    }

    /// Alt+h (`/history`): a finder over the messages you sent before (this thread's first, then
    /// the rest). Typing filters, Enter puts the picked one in the prompt.
    pub(super) fn open_history(&mut self) {
        let pool = self.history_list();
        if pool.is_empty() {
            self.status = "no earlier messages yet".into();
            return;
        }
        let mut r = Rows::new(Kind::History, "History", vec![]);
        r.pool = pool;
        r.refilter();
        self.overlay = Some(Overlay::Rows(r));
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
                if let Some(text) = r.items.get(r.sel).map(|it| r.pool[it.id as usize].clone()) {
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

/// Draws the layer; the queue is read again (a message may have gone out meanwhile).
pub(super) fn draw(
    app: &mut App,
    f: &mut Frame,
    mut r: Rows,
    head: Rect,
    body: Rect,
    foot: Rect,
) -> Rows {
    if r.kind == Kind::Queue {
        r.items = app.queue_items();
    }
    let w = body.width as usize;
    let count = format!(
        "{} {}",
        r.items.len(),
        match r.kind {
            Kind::Queue => "queued",
            Kind::Search => "threads",
            Kind::History if r.items.len() == 1 => "message",
            Kind::History => "messages",
        }
    );
    head_row(f, app, head, &r.title, &count);
    r.sel = r.sel.min(r.items.len().saturating_sub(1));
    // The finder: a search row and its rule above the list, the cursor in the query.
    let body = if r.kind == Kind::History {
        let [filter, rule, list] = ratatui::layout::Layout::vertical([
            ratatui::layout::Constraint::Length(1),
            ratatui::layout::Constraint::Length(1),
            ratatui::layout::Constraint::Fill(1),
        ])
        .areas(body);
        let field = if r.query.is_empty() {
            Span::styled(" type to filter", th::MUTED.fg())
        } else {
            Span::raw(format!(" {}", r.query))
        };
        f.render_widget(
            Line::from(vec![Span::styled(" /", th::MUTED.fg()), field]),
            filter,
        );
        f.render_widget(Line::styled("─".repeat(w), th::BORDER.fg()), rule);
        let at = 3 + r.query.chars().count() as u16;
        f.set_cursor_position((filter.x + at.min(filter.width.saturating_sub(1)), filter.y));
        list
    } else {
        body
    };
    if r.items.is_empty() {
        let none = if r.kind == Kind::History {
            " no matching message"
        } else {
            " nothing left"
        };
        f.render_widget(Line::styled(none, th::MUTED.fg()), body);
    }
    let h = body.height as usize;
    let first = (r.sel + 1).saturating_sub(h);
    let lines: Vec<Line> = r
        .items
        .iter()
        .enumerate()
        .skip(first)
        .take(h)
        .map(|(i, it)| {
            let on = i == r.sel;
            let y = body.y + (i - first) as u16;
            app.hits
                .borrow_mut()
                .push((Rect::new(body.x, y, body.width, 1), Hit::Row(i)));
            let pad = pad_x(body.width) as usize;
            let state = match (on, app.hover == Some(Hit::Row(i))) {
                (true, _) => RowState::Selected,
                (_, true) => RowState::Hover,
                _ => RowState::Rest,
            };
            selectable(
                vec![Span::styled(
                    clip(&it.label, w.saturating_sub(2 * pad + 2)),
                    th::TEXT.fg(),
                )],
                vec![],
                w,
                pad,
                state,
            )
        })
        .collect();
    f.render_widget(Paragraph::new(lines), body);
    let line = if !app.status.is_empty() {
        Line::styled(
            format!(" {}", clip(&app.status, w.saturating_sub(1))),
            th::ERROR.fg(),
        )
    } else {
        let items: &[(&str, &str)] = match r.kind {
            Kind::Queue => &[
                ("Enter", "steer now"),
                ("Esc", "close"),
                ("↑↓", "select"),
                ("e", "edit"),
                ("x", "remove"),
            ],
            Kind::Search => &[("Enter", "open"), ("Esc", "close"), ("↑↓", "select")],
            Kind::History => &[("Enter", "use"), ("Esc", "close"), ("↑↓", "select")],
        };
        foot_hints(items, w)
    };
    f.render_widget(line, foot);
    r
}
