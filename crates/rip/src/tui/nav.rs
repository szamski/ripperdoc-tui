//! What a key or a click does to the blocks of the transcript: `[` / `]` walk the messages and
//! bands, Enter or a double click turns a band (a tool group, a thought) or opens a tool call, a
//! single click selects the block under the pointer, `Esc` lets go of it, `[Copy]` copies a code
//! block, and a queued message opens the queue layer on it.
//!
//! The selected block is `block_at`, framed by `block_paint`. Ported from Grok Build (Apache-2.0)
//! `xai-grok-pager`: a block is the unit of the selection (`scrollback/state/selection.rs`), a click
//! selects it and a double click folds or opens it (`app/agent_view/selection.rs`
//! `handle_scrollback_click`, `MULTI_CLICK_TIMEOUT_MS` = 300), and the frame is `SelectionBox`
//! (`scrollback/selection.rs`: `┌┐` above, `│` down both sides, `└┘` below, `┆` where the block runs
//! off the view, in the colour of `theme.selection_border`).

use super::{App, Hit, Msg, Overlay, Screen, theme as th};
use ratatui::{buffer::Buffer, text::Line};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// Two clicks on one block within this make a double click.
const DOUBLE: Duration = Duration::from_millis(300);

/// The column of the span `label` on `line`: where a button drawn into a row starts.
pub(super) fn button_x(line: &Line, label: &str) -> Option<u16> {
    let mut x = 0;
    for s in &line.spans {
        if s.content == label {
            return Some(x as u16);
        }
        x += s.content.width();
    }
    None
}

impl App {
    /// The conversation has the keys, not the prompt: a block is selected (↑↓ walk the blocks), or
    /// the view left the end while the prompt is empty. Typing, a click on the prompt, Esc or ↓ past
    /// the last block give the prompt the keys back. An approval or question that waits never
    /// counts: its hints are in the prompt.
    pub(super) fn browsing(&self) -> bool {
        self.screen == Screen::Thread
            && self.pending().is_empty()
            && (self.block_at.is_some()
                || (self.scroll > 0 && self.input.is_empty() && self.attached.is_empty()))
    }

    /// ↑ / ↓ of the conversation (Grok's select previous / next entry). From the prompt (nothing
    /// selected, the view at the end) ↑ picks the last block, the one nearest the prompt; after that
    /// it is `jump_block`.
    pub(super) fn browse(&mut self, up: bool) {
        if up
            && self.block_at.is_none()
            && self.scroll == 0
            && let Some(r) = self.blocks.last()
        {
            self.block_at = Some(*r);
        } else {
            self.jump_block(up);
        }
    }

    /// `[` / `]` (ctrl+up / down): the view goes to the previous / next block: a message (yours or
    /// the agent's) or a band (a tool group, a thought). That block is the one Enter turns. The
    /// jump goes on from the block it landed on while that is in view, else from the top row; a
    /// short conversation, all in view, starts at its last block.
    pub(super) fn jump_block(&mut self, prev: bool) {
        let (total, h) = (self.anchor.1, self.view_h);
        let top = total.saturating_sub(self.scroll + h);
        let from = self.block_at.filter(|r| (top..top + h).contains(r));
        let r0 = from.unwrap_or(top);
        let to = if prev {
            self.blocks
                .iter()
                .rev()
                .find(|r| **r < r0)
                .or_else(|| self.blocks.last().filter(|_| from.is_none()))
        } else if from.is_none() && self.scroll == 0 {
            // At the bottom with no block picked there is nothing further down.
            None
        } else {
            self.blocks.iter().find(|r| **r > r0)
        };
        // Off the bottom a row of the view goes to the "↓ ctrl+e bottom" hint.
        let shown = if self.scroll > 0 {
            h
        } else {
            h.saturating_sub(1)
        };
        match to {
            Some(r) => {
                self.scroll = total.saturating_sub(r + shown);
                self.block_at = Some(*r);
            }
            None if !prev => {
                self.scroll = 0;
                self.block_at = None;
            }
            None => {}
        }
    }

    /// The extent (first row, rows) of the block that holds `row`.
    fn ext_at(&self, row: usize) -> Option<(usize, usize)> {
        self.exts
            .iter()
            .filter(|(s, n)| (*s..s + n).contains(&row))
            .max_by_key(|(s, _)| *s)
            .copied()
    }

    /// A click on `row`: its block is the selected one. True when this is the second click on it
    /// (the one that opens it).
    pub(super) fn pick(&mut self, row: usize) -> bool {
        let start = self.ext_at(row).map_or(row, |e| e.0);
        // The keys follow the click: Enter turns this block, not an agent of the card.
        self.panel.focus = false;
        let now = Instant::now();
        let twice = self
            .last_click
            .is_some_and(|(t, r)| r == start && now.duration_since(t) < DOUBLE);
        self.block_at = Some(start);
        self.last_click = (!twice).then_some((now, start));
        twice
    }

    /// A click on text or on nothing: the block under it is selected, or nothing is.
    pub(super) fn select_row(&mut self, row: usize) {
        self.panel.focus = false;
        self.block_at = self.ext_at(row).map(|e| e.0);
        self.last_click = None;
    }

    /// The selected block is a tool call or subagent line.
    pub(super) fn tool_at_cursor(&self) -> bool {
        self.block_at
            .is_some_and(|r| self.hits.borrow().iter().any(|(_, h)| *h == Hit::Tool(r)))
    }

    /// The frame of the selected block, drawn into the margins of the rows it covers. `blank`: for
    /// each row of the view, whether it holds no text (a corner goes only on such a row, and no
    /// cell with something in it is touched).
    pub(super) fn block_paint(&self, buf: &mut Buffer, blank: &[bool]) {
        let Some((start, n)) = self.block_at.and_then(|r| self.ext_at(r)) else {
            return;
        };
        let (area, first) = self.chat_at;
        let h = area.height as usize;
        if area.width < 8 || h == 0 {
            return;
        }
        let style = th::BORDER.fg();
        // The margin columns beside the transcript, as Grok draws its box into its padding.
        let (lx, rx) = (area.x.saturating_sub(1), area.right());
        let mut put = |y: usize, glyph: &str, xs: [u16; 2]| {
            for x in xs {
                if let Some(c) = buf
                    .cell_mut((x, area.y + y as u16))
                    .filter(|c| c.symbol() == " ")
                {
                    c.set_symbol(glyph).set_style(style);
                }
            }
        };
        let (top, end) = (
            start.saturating_sub(first),
            (start + n).saturating_sub(first),
        );
        let (cut_top, cut_end) = (start < first, end > h);
        // Grok draws the corners in the padding rows around a block; here blocks of one kind sit
        // together with no row between them. The corners go on the rows above and below only when
        // both are empty (a complete box); else on the first and last row of the block itself, and
        // a block of one row is bracketed. Either way the frame is whole, whatever is next to it.
        // A row past the last of the transcript is empty too.
        let free = |y: usize| blank.get(y).copied().unwrap_or(true);
        let outer = !cut_top && !cut_end && top > 0 && end < h && free(top - 1) && free(end);
        for y in top..end.min(h) {
            let (first_row, last_row) = (y == top && !cut_top, y + 1 == end && !cut_end);
            let dashed = (y == top && cut_top) || (y + 1 == end && cut_end);
            let (l, r) = match (dashed, outer, first_row, last_row) {
                (true, ..) => ("┆", "┆"),
                (_, false, true, true) => ("[", "]"),
                (_, false, true, false) => ("┌", "┐"),
                (_, false, false, true) => ("└", "┘"),
                _ => ("│", "│"),
            };
            put(y, l, [lx, lx]);
            put(y, r, [rx, rx]);
        }
        if outer {
            put(top - 1, "┌", [lx, lx]);
            put(top - 1, "┐", [rx, rx]);
            put(end, "└", [lx, lx]);
            put(end, "┘", [rx, rx]);
        }
    }

    /// The block the last jump went to is a band.
    pub(super) fn fold_at_cursor(&self) -> bool {
        self.block_at
            .is_some_and(|r| self.group_rows.iter().any(|(l, _)| *l == r))
    }

    /// Open the band on `row` (a tool group, a thought), or close it again.
    pub(super) fn toggle_fold(&mut self, row: usize) {
        let (Some((_, key)), Some(id)) = (
            self.group_rows.iter().find(|(l, _)| *l == row).copied(),
            self.current.clone(),
        ) else {
            return;
        };
        let set = self.groups_open.entry(id).or_default();
        if !set.remove(&key) {
            set.insert(key);
        }
    }

    /// `[open]` / `[close]` on the card whose band is on `row`: its terminal in the drawer, or away.
    pub(super) fn open_card(&mut self, row: usize) {
        if let Some(block) = self
            .card_rows
            .iter()
            .find(|c| c.row == row)
            .and_then(|c| c.block.clone())
        {
            self.open_job(block);
        }
    }

    /// `[open]` on the report of a finished thread (on `row`): that thread, if this ripd lists it.
    pub(super) fn open_report_thread(&mut self, row: usize) {
        let Some(id) = self
            .thread_rows
            .iter()
            .find(|(r, _)| *r == row)
            .map(|(_, id)| id.clone())
        else {
            return;
        };
        if self.threads.iter().any(|t| t.id == id) {
            self.open_thread(id);
        } else {
            self.status = format!("thread {id} is not in the list (deleted?)");
        }
    }

    /// `[open :PORT]` on the card whose band is on `row`: its address in the browser of the Rex
    /// client (`rex` takes a moment: on a helper thread, the outcome is a toast).
    pub(super) fn open_url(&mut self, row: usize) {
        let Some(url) = self
            .card_rows
            .iter()
            .find(|c| c.row == row)
            .and_then(|c| c.url.clone())
        else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let note = match super::ports::open(&url, None) {
                Ok(()) => format!("Opened {url}"),
                Err(e) => format!("{e:#}"),
            };
            let _ = tx.send(Msg::Note(note));
        });
    }

    /// `[Copy]` on the header row `row` of a code block.
    pub(super) fn copy_code(&mut self, row: usize) {
        let Some((_, code)) = self.code_rows.iter().find(|(r, _)| *r == row).cloned() else {
            return;
        };
        let n = self.copy_out(&code);
        self.toast(format!("Copied {n} line{}", if n == 1 { "" } else { "s" }));
    }

    /// A click on the `i`th message of the queue: the queue layer, with that message chosen (Enter
    /// steers with it, `e` takes it back into the prompt, `x` removes it).
    pub(super) fn open_queued(&mut self, i: usize) {
        self.open_queue();
        if let Some(Overlay::Rows(r)) = &mut self.overlay {
            r.sel = i.min(r.items.len().saturating_sub(1));
        }
    }
}
