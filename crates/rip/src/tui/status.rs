//! The row above the prompt while a turn runs, and what a turn leaves behind for the line under its
//! answer (model, tokens).
//!
//! The row: spinner, what the agent does, how long on the left; the time, `⇣` the tokens the turn
//! has added and a clickable `[stop]` on the right.
//! Ported from grok-build `xai-grok-pager/src/views/turn_status.rs` (Apache-2.0): the spinner row
//! with the turn timer and `⇣Nk`.

use super::{
    App, Hit,
    chat::{clock, duration},
    icons::{Icon, icon},
    layout::spinner_span,
    local_ms, theme as th,
    ui::{clip, fmt_tokens_short, unix_secs},
};
use ratatui::text::{Line, Span};
use rip_proto::{EventKind, State};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use unicode_width::UnicodeWidthStr;

/// What a finished turn used, for its summary line.
pub(super) struct TurnStat {
    pub model: Option<String>,
    /// Output tokens the turn added to the thread's total; `None` when the thread's total before
    /// the turn was not known (the whole thread's output would pass for the turn's).
    pub tokens: Option<u64>,
}

/// What the TUI saw of the turns of each thread: ripd stores no per-turn usage, so a turn that ran
/// while the thread was open is the only one with tokens.
#[derive(Default)]
pub(super) struct Tally {
    /// Output tokens of the thread when its running turn began (`None`: not known).
    base: HashMap<String, Option<u64>>,
    /// The turn that just ended: the `seq` of its message and the `base` it had. ripd's usage for
    /// the turn can come after the state, so the stat is settled again when it does.
    ended: HashMap<String, (u64, Option<u64>)>,
    /// Per thread, per message that started a turn.
    pub stats: HashMap<String, HashMap<u64, TurnStat>>,
    /// Threads this TUI created with a message: their first turn starts from no usage at all, even
    /// when its events are not here yet to say so.
    pub fresh: HashSet<String>,
}

impl Tally {
    pub(super) fn forget(&mut self, id: &str) {
        self.base.remove(id);
        self.ended.remove(id);
        self.stats.remove(id);
        self.fresh.remove(id);
    }
}

impl App {
    /// A turn of `id` began.
    pub(super) fn turn_begin(&mut self, id: &str) {
        // Without the thread's usage the base is 0 only for its very first turn; anywhere else the
        // usage just has not come yet, and 0 would count every earlier turn as this one.
        let first = || {
            self.events.get(id).is_some_and(|evs| {
                let human = |e: &&rip_proto::Event| {
                    e.kind == EventKind::UserMsg && e.payload["steer"] != true
                };
                evs.iter().filter(human).count() <= 1
            })
        };
        let base = match self.usage.get(id) {
            Some(u) => Some(u.output_tokens),
            None => (self.tally.fresh.remove(id) || first()).then_some(0),
        };
        self.tally.ended.remove(id);
        self.tally.base.entry(id.into()).or_insert(base);
    }

    /// The thread left its turn: remember what it cost, against the message that began it.
    pub(super) fn turn_end(&mut self, id: &str) {
        let Some(base) = self.tally.base.remove(id) else {
            return;
        };
        let key = self.events.get(id).and_then(|evs| {
            evs.iter()
                .rev()
                .find(|e| e.kind == EventKind::UserMsg && e.payload["steer"] != true)
                .map(|e| e.seq)
        });
        if let Some(key) = key {
            self.tally.ended.insert(id.into(), (key, base));
            self.turn_usage(id);
        }
    }

    /// ripd's usage of `id` changed: settle the turn that just ended.
    pub(super) fn turn_usage(&mut self, id: &str) {
        let (Some(&(key, base)), Some(u)) = (self.tally.ended.get(id), self.usage.get(id)) else {
            return;
        };
        let model = u
            .model
            .clone()
            .or_else(|| self.threads.iter().find(|t| t.id == id)?.model.clone());
        let tokens = base.map(|b| u.output_tokens.saturating_sub(b));
        self.tally
            .stats
            .entry(id.into())
            .or_default()
            .insert(key, TurnStat { model, tokens });
    }

    /// The tokens the turn has added to the context so far (ripd reports the context per message
    /// of the agent, the sums only when a turn ends): `None` until there is something to show.
    fn turn_tokens(&self, id: &str) -> Option<u64> {
        let base = (*self.turn_base.get(id)?)?;
        let now = self.usage.get(id)?.context_used;
        Some(now.saturating_sub(base)).filter(|n| *n > 0)
    }

    /// `⠸ Running cargo test… 1m20s` (or `⠸ Waiting for approval · 14s`) left, `15:42 ⇣12.3k [stop]` right: the row above the prompt
    /// while a turn runs. The second value says the row ends in a `[stop]` button (`Hit::Stop`).
    pub(super) fn activity_line(&self, w: usize) -> Option<(Line<'static>, bool)> {
        let id = self.current.as_ref()?;
        let waiting = self
            .cur()
            .is_some_and(|t| t.state == State::AwaitingApproval)
            && !self.sent.contains_key(id);
        if !waiting && !self.working(id) {
            return None;
        }
        let act = self.act.get(id);
        // While the agent waits for the person the row says so, and for how long (the oldest
        // request); the card above it is what to answer.
        let since = if waiting {
            self.pending()
                .iter()
                .map(|e| e.ts)
                .filter(|t| *t > 0)
                .min()
                .map(|t| Duration::from_secs((unix_secs() - t / 1000).max(0) as u64))
        } else {
            act.map(|a| a.start.elapsed())
                .or_else(|| self.sent.get(id).map(|s| s.at.elapsed()))
        };
        let elapsed = since.map_or(String::new(), |d| {
            format!("{}{}", if waiting { " · " } else { " " }, duration(d))
        });
        let tokens = self.turn_tokens(id).map_or(String::new(), |n| {
            format!("{} {} ", icon(Icon::Tokens), fmt_tokens_short(n))
        });
        let time = clock(local_ms()).map_or(String::new(), |c| format!("{c} "));
        let stop = "[stop]";
        // The time goes first when the row is short, then the tokens.
        let label = if waiting {
            if self
                .pending()
                .first()
                .is_some_and(|e| rip_proto::ask::parse(&e.payload["questions"]).is_some())
            {
                "Waiting for your answer".to_string()
            } else {
                "Waiting for approval".to_string()
            }
        } else {
            format!("{}…", self.doing_now(id))
        };
        let mut right = format!("{time}{tokens}");
        let fits =
            |right: &str| 2 + label.width() + elapsed.width() + 2 + right.width() + stop.len() <= w;
        for shorter in [&tokens, &String::new()] {
            if fits(&right) {
                break;
            }
            right.clone_from(shorter);
        }
        let label = clip(
            &label,
            w.saturating_sub(2 + elapsed.width() + right.width() + stop.len() + 1),
        );
        let used = 2 + label.width() + elapsed.width();
        let gap = w.saturating_sub(used + right.width() + stop.len());
        let stop_style = if self.hover == Some(Hit::Stop) {
            th::ERROR.fg().bold()
        } else {
            th::MUTED.fg().bold()
        };
        // The command or file of a tool in its own colour, the verb secondary.
        let tool = !waiting && act.is_some_and(|a| a.status == "tool");
        let (verb, arg) = match label.split_once(' ') {
            Some((v, a)) if tool => (format!("{v} "), a.to_string()),
            _ => (label.clone(), String::new()),
        };
        Some((
            Line::from(vec![
                spinner_span(self.tick),
                Span::raw(" "),
                Span::styled(verb, th::SECONDARY.fg()),
                Span::styled(arg, th::PATH.fg()),
                Span::styled(elapsed, th::MUTED.fg()),
                Span::raw(" ".repeat(gap)),
                Span::styled(right, th::MUTED.fg()),
                Span::styled(stop, stop_style),
            ]),
            true,
        ))
    }
}
