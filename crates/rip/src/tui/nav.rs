//! What a key or a click does to the blocks of the transcript: `[` / `]` walk the messages and
//! bands, Enter or a click turns a band (a tool group, a thought), `[Copy]` copies a code block, and
//! a queued message opens the queue layer on it.

use super::{App, Overlay};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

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

    /// `[Copy]` on the header row `row` of a code block.
    pub(super) fn copy_code(&mut self, row: usize) {
        let Some((_, code)) = self.code_rows.iter().find(|(r, _)| *r == row).cloned() else {
            return;
        };
        let n = self.copy_out(&code);
        self.status = format!("copied {n} line{}", if n == 1 { "" } else { "s" });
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
