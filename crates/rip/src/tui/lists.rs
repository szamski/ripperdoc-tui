//! The layers that list things to act on: the queue of the open thread (`/queue`) and the hits of
//! `/search`. Each is a column of one-line rows; what a key does depends on `Kind`. (`/undo` is the
//! diff view, which puts a turn back.)

use super::{
    App, Hit, Overlay,
    layout::{RowState, pad_x, selectable},
    theme as th,
    ui::{clip, fit},
    viewer::head_row,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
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
}

impl Rows {
    fn new(kind: Kind, title: &str, items: Vec<Item>) -> Self {
        Self {
            kind,
            title: title.into(),
            items,
            sel: 0,
        }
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
        }
    );
    head_row(f, app, head, &r.title, &count);
    r.sel = r.sel.min(r.items.len().saturating_sub(1));
    if r.items.is_empty() {
        f.render_widget(Line::styled(" nothing left", th::MUTED.fg()), body);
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
        let opts: &[&str] = match r.kind {
            Kind::Queue => &[
                "↑↓ select · e edit · x remove · enter steer now · esc close",
                "e edit · x remove · enter steer · esc",
                "e · x · enter · esc",
            ],
            Kind::Search => &["↑↓ select · enter open · esc close", "enter open · esc"],
        };
        Line::styled(
            format!(" {}", fit(opts, w.saturating_sub(1))),
            th::MUTED.fg(),
        )
    };
    f.render_widget(line, foot);
    r
}
