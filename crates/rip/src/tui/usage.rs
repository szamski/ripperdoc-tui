//! `/usage` as a modal: what this thread used and the limit windows of the account, in sections
//! (`layout::section_title`), the limits as bars of their use and of the time gone by
//! (`chart`). It scrolls where the screen is short and reads at 40 columns.
//!
//! Ported from grok-build `xai-grok-pager/src/views/usage_modal.rs` (Apache-2.0): the modal over
//! the screen, a bold header per block, the `█░` allowance bar with its percentage, `Resets:` in the
//! muted colour, the footer of keys.

use super::{
    App, Hit, chart,
    layout::section_title,
    modal, theme as th,
    ui::{clip, fmt_tokens, fmt_wh, hints, reset_in, unix_secs},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    text::{Line, Span},
};
use rip_proto::Limit;
use std::cell::RefCell;
use unicode_width::UnicodeWidthStr;

/// The widest the card gets.
const WIDE: u16 = 84;
/// Width of the label column of a `label  value` row.
const LABEL: usize = 9;

pub enum Out {
    Stay,
    Close,
    Copy,
}

pub struct Usage {
    thread: Option<rip_proto::Usage>,
    limits: Vec<Limit>,
    /// The energy estimate is on (Settings).
    eco: bool,
    /// First line shown, clamped at each draw.
    top: usize,
    /// Lines and height of the last draw, for the page keys.
    total: usize,
    h: usize,
    pub note: String,
}

fn kv(label: &str, mut value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("  {label:<LABEL$}"), th::MUTED.fg())];
    spans.append(&mut value);
    Line::from(spans)
}

fn plain(s: impl Into<String>) -> Vec<Span<'static>> {
    vec![Span::styled(s.into(), th::TEXT.fg())]
}

impl Usage {
    /// The usage of the open thread, if there is one, and the limit windows, as they are now.
    pub fn new(thread: Option<rip_proto::Usage>, limits: Vec<Limit>, eco: bool) -> Self {
        Self {
            thread,
            limits,
            eco,
            top: 0,
            total: 0,
            h: 10,
            note: String::new(),
        }
    }

    /// The content in `w` columns, the windows that have not ended at `now` (unix seconds).
    pub fn lines(&self, w: usize, now: i64) -> Vec<Line<'static>> {
        let mut out: Vec<Line<'static>> = vec![];
        if let Some(u) = &self.thread {
            out.push(section_title("This thread", w));
            if let Some(m) = &u.model {
                out.push(kv("model", plain(m.clone())));
            }
            if let Some(max) = u.context_window.filter(|m| *m > 0) {
                let pct = u.context_used as f64 * 100.0 / max as f64;
                let text = format!(
                    " {} / {}  {pct:.0}%",
                    fmt_tokens(u.context_used),
                    fmt_tokens(max)
                );
                let bar = w.saturating_sub(2 + LABEL + text.width()).clamp(4, 30);
                let mut v = chart::meter(pct, bar, th::context(pct as f32));
                v.push(Span::styled(text, th::TEXT.fg()));
                out.push(kv("context", v));
            }
            if u.cost_usd > 0.0 {
                let mut v = plain(format!("${:.2}", u.cost_usd));
                // As much of the note as fits.
                let room = w.saturating_sub(2 + LABEL + v[0].width());
                let note = [
                    "  at list prices, not a bill on a subscription",
                    "  at list prices, not a bill",
                    "  list price",
                ]
                .into_iter()
                .find(|n| n.width() <= room);
                v.extend(note.map(|n| Span::styled(n, th::MUTED.fg())));
                out.push(kv("cost", v));
            }
            if let Some(e) = u.eco.filter(|_| self.eco) {
                let mut v = plain(format!("~{} Wh", fmt_wh((e.wh_min + e.wh_max) / 2.0)));
                v.push(Span::styled("  estimate", th::MUTED.fg()));
                out.push(kv("energy", v));
            }
            out.push(Line::default());
            out.push(section_title("Tokens", w));
            let tokens = chart::token_rows(u);
            if tokens.is_empty() {
                out.push(Line::styled("  not reported by this agent", th::MUTED.fg()));
            } else {
                out.extend(indent(chart::rows(&tokens, w.saturating_sub(2), None)));
            }
            out.push(Line::default());
        }
        out.push(section_title("Limits", w));
        let live: Vec<&Limit> = self.limits.iter().filter(|l| l.resets_at > now).collect();
        if live.is_empty() {
            out.push(Line::styled("  none reported", th::MUTED.fg()));
        }
        for (n, l) in live.iter().enumerate() {
            if n > 0 {
                out.push(Line::default());
            }
            let name = format!("{} {}", l.provider, chart::short(&l.window));
            let resets = format!("resets in {}", reset_in(l.resets_at - now));
            let gap = w.saturating_sub(2 + name.width() + resets.width()).max(1);
            out.push(Line::from(vec![
                Span::styled(format!("  {name}"), th::TEXT.fg().bold()),
                Span::raw(" ".repeat(gap)),
                Span::styled(resets, th::MUTED.fg()),
            ]));
            out.extend(indent(chart::rows(
                &chart::window_rows(l, now),
                w.saturating_sub(2),
                Some(100),
            )));
            let tone = match l.status.as_str() {
                "rejected" => th::ERROR,
                "allowed" => th::MUTED,
                _ => th::WARNING,
            };
            let mut status = l.status.replace('_', " ");
            if l.overage {
                status.push_str(" · overage");
            }
            out.push(Line::styled(format!("  {status}"), tone.fg()));
        }
        out
    }

    /// The content as plain text (what `y` copies).
    pub fn text(&self) -> String {
        self.lines(80, unix_secs())
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn max(&self) -> usize {
        self.total.saturating_sub(self.h)
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        self.note.clear();
        let page = self.h.saturating_sub(1).max(1);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return Out::Close,
            KeyCode::Up | KeyCode::Char('k') => self.top = self.top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.top = (self.top + 1).min(self.max()),
            KeyCode::PageUp => self.top = self.top.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.top = (self.top + page).min(self.max()),
            KeyCode::Home | KeyCode::Char('g') => self.top = 0,
            KeyCode::End | KeyCode::Char('G') => self.top = self.max(),
            KeyCode::Char('y') => return Out::Copy,
            _ => {}
        }
        Out::Stay
    }

    pub fn wheel(&mut self, up: bool, step: usize) {
        self.top = if up {
            self.top.saturating_sub(step)
        } else {
            (self.top + step).min(self.max())
        };
    }
}

impl App {
    pub(super) fn usage_key(&mut self, mut u: Usage, k: KeyEvent) -> Option<Usage> {
        match u.key(k) {
            Out::Close => return None,
            Out::Copy => {
                let n = self.copy_out(&u.text());
                u.note = format!("copied {n} lines");
            }
            Out::Stay => {}
        }
        Some(u)
    }
}

fn indent(lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|mut l| {
            l.spans.insert(0, Span::raw("  "));
            l
        })
        .collect()
}

/// Draws the modal over the screen that is already drawn.
pub fn draw(f: &mut Frame, u: &mut Usage, hits: &RefCell<Vec<(Rect, Hit)>>) {
    let iw = modal::inner_w(f.area().width, WIDE);
    let lines = u.lines(iw, unix_secs());
    // Border, padding, the lines, a blank row, the keys, the border.
    let card = modal::shell(f, hits, "Usage", WIDE, lines.len() as u16 + 5);
    let inner = card.inner;
    let list = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(2),
    );
    (u.total, u.h) = (lines.len(), usize::from(list.height));
    u.top = u.top.min(u.max());
    for (row, line) in lines.into_iter().skip(u.top).take(u.h).enumerate() {
        f.render_widget(line, Rect::new(list.x, list.y + row as u16, list.width, 1));
    }
    let foot = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    let w = usize::from(inner.width);
    f.render_widget(
        if u.note.is_empty() {
            let scroll = u.total > u.h;
            let keys: &[(&str, &str)] = if scroll {
                &[("↑↓", "scroll"), ("y", "copy"), ("Esc", "close")]
            } else {
                &[("y", "copy"), ("Esc", "close")]
            };
            hints(keys, w)
        } else {
            Line::styled(clip(&u.note, w), th::OK.fg())
        },
        foot,
    );
}
