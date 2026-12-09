//! Selecting text of the transcript with the mouse: press, drag, release copies what is under the
//! highlight. The selection is kept in rows of the whole transcript (as wrapped for the width of
//! the frame) and cells, not in screen cells, so it stays on its text when the view scrolls.

use super::{App, Screen, theme as th};
use ratatui::{
    buffer::Buffer,
    crossterm::event::MouseEvent,
    layout::{Position, Rect},
    text::Line,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// `(row of the whole transcript, cell in that row)`.
pub(super) type Pt = (usize, usize);

/// A selection of the open thread, made for the transcript width `w`: lines wrap differently at
/// another width, so a resize drops it. `a` is where the drag began, `b` where it is now.
pub(super) struct Sel {
    thread: String,
    w: usize,
    a: Pt,
    b: Pt,
}

/// The plain text of a transcript row.
pub(super) fn row_text(l: &Line) -> String {
    // The rows of a picture and the half rows of padding have no text to copy.
    if super::image::is_row(l) || super::layout::is_half_row(l) {
        return String::new();
    }
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn order(a: Pt, b: Pt) -> (Pt, Pt) {
    if a <= b { (a, b) } else { (b, a) }
}

/// The cells `[from, to)` of `row` that the selection `a..=b` (cells under both ends included)
/// covers, `to` unbounded where it goes on to the end of the row.
fn cells(a: Pt, b: Pt, row: usize) -> Option<(usize, usize)> {
    let ((r0, c0), (r1, c1)) = order(a, b);
    if row < r0 || row > r1 {
        return None;
    }
    let from = if row == r0 { c0 } else { 0 };
    let to = if row == r1 { c1 + 1 } else { usize::MAX };
    Some((from, to))
}

/// What a row carries on its left besides the content, in cells: the indent of the transcript
/// (none: the margin is outside the rows), or a gutter mark (`❯ ┃ │`) and the space after it. After the bar of a message (`┃`) the
/// whole padding of the block goes (as far as the indent); the `│` of a code block takes one space,
/// the rest is the code's own indentation.
fn gutter(row: &str) -> usize {
    let lead = row.len() - row.trim_start_matches(' ').len();
    let rest = &row[lead..];
    let mark = rest.chars().next().is_some_and(|c| "❯┃▍│".contains(c));
    if mark && rest.chars().nth(1) == Some(' ') {
        let blanks = rest.chars().skip(1).take_while(|c| *c == ' ').count();
        let pad = if rest.starts_with(['┃', '▍']) {
            blanks.min(1)
        } else {
            1
        };
        lead + 1 + pad
    } else {
        0
    }
}

/// The cells of a row that hold content: after its gutter, up to its last character.
pub(super) fn extent(l: &Line) -> (usize, usize) {
    let t = row_text(l);
    (gutter(&t), t.trim_end().width())
}

/// The cells `[from, to)` of `row` as text.
fn cut(row: &str, from: usize, to: usize) -> String {
    let mut col = 0;
    let mut out = String::new();
    for c in row.chars() {
        if col >= from && col < to {
            out.push(c);
        }
        col += c.width().unwrap_or(0);
    }
    out
}

/// The text of the selection `a..=b` given its rows (`rows[0]` is row `a.0`): the first and last
/// row partly, the ones between whole, each without its gutter and trailing spaces, joined by
/// newlines.
pub(super) fn text(rows: &[String], a: Pt, b: Pt) -> String {
    let (a, b) = order(a, b);
    rows.iter()
        .enumerate()
        .filter_map(|(i, row)| {
            let (from, to) = cells(a, b, a.0 + i)?;
            Some(cut(row, from.max(gutter(row)), to).trim_end().to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl App {
    /// A press on text of the transcript: the start of a selection, once it moves. (A press on
    /// something that was drawn as a target is a plain click.)
    pub(super) fn sel_press(&mut self, at: Position) {
        self.sel = None;
        let area = self.chat_at.0;
        self.press = (self.screen == Screen::Thread
            && self.overlay.is_none()
            && area.contains(at)
            && self.hit_at(at).is_none())
        .then(|| (at, self.pt_at(at)));
    }

    /// Transcript row and cell under a screen cell of the transcript area.
    fn pt_at(&self, at: Position) -> Pt {
        let (area, first) = self.chat_at;
        (first + (at.y - area.y) as usize, (at.x - area.x) as usize)
    }

    /// The pointer moved with the button down: select from the press to here. Above or below the
    /// transcript the view scrolls a step per event, and the selection goes with it.
    pub(super) fn sel_drag(&mut self, m: MouseEvent) {
        let Some((from, a)) = self.press else { return };
        let at = Position::new(m.column, m.row);
        if self.screen != Screen::Thread
            || self.overlay.is_some()
            || (self.sel.is_none() && at == from)
        {
            return;
        }
        let (area, first) = self.chat_at;
        let (w, h) = (area.width as usize, area.height as usize);
        let step = self.scroll_lines.max(1);
        let b = if at.y < area.y {
            self.scroll_by(true);
            (first.saturating_sub(step), 0)
        } else if at.y >= area.bottom() {
            self.scroll_by(false);
            (first + h.saturating_sub(1) + step, w)
        } else {
            self.pt_at(Position::new(
                at.x.clamp(area.x, area.right().saturating_sub(1)),
                at.y,
            ))
        };
        let b = (
            b.0.min(self.anchor.1.saturating_sub(1)),
            b.1.min(w.saturating_sub(1)),
        );
        match (&mut self.sel, self.current.clone()) {
            (Some(s), _) => s.b = b,
            (None, Some(thread)) => self.sel = Some(Sel { thread, w, a, b }),
            _ => {}
        }
    }

    /// The button went up: a selection that was dragged is copied (and stays lit).
    pub(super) fn sel_release(&mut self) {
        let Some((_, (row, _))) = self.press.take() else {
            return;
        };
        // A press that did not drag is a click on text: it selects the block.
        let Some(s) = &self.sel else {
            return self.select_row(row);
        };
        let ((a, b), w) = (order(s.a, s.b), s.w);
        let h = self.chat_at.0.height as usize;
        let (_, rows) = self.chat_rows(w, h, Some((a.0, b.0)));
        let text = text(&rows, a, b);
        if !text.trim().is_empty() {
            let n = self.copy_out(&text);
            self.toast(format!("Copied {n} line{}", if n == 1 { "" } else { "s" }));
        }
    }

    /// Before each frame of the thread: a selection of another thread or width is gone.
    pub(super) fn sel_keep(&mut self, w: usize) {
        if self
            .sel
            .as_ref()
            .is_some_and(|s| s.w != w || self.current.as_ref() != Some(&s.thread))
        {
            (self.sel, self.press) = (None, None);
        }
    }

    /// Reverse the cells of the selection among the rows on screen (`extents`: the cells of each
    /// that hold content, so the gutter and the blank rest of a row stay plain, as in the copy).
    pub(super) fn sel_paint(&self, buf: &mut Buffer, extents: &[(usize, usize)]) {
        let Some(s) = &self.sel else { return };
        let (area, first) = self.chat_at;
        for (i, &(gut, len)) in extents.iter().enumerate() {
            let Some((from, to)) = cells(s.a, s.b, first + i) else {
                continue;
            };
            let (from, to) = (from.max(gut), to.min(len).min(area.width as usize));
            if from < to {
                th::select_cells(
                    buf,
                    Rect::new(
                        area.x + from as u16,
                        area.y + i as u16,
                        (to - from) as u16,
                        1,
                    ),
                );
            }
        }
    }
}
