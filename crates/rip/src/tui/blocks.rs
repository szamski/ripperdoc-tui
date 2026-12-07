//! The blocks of the conversation: the user's message on a raised surface behind an accent bar, the
//! thinking (live behind a dim bar, then a `Thought for 3.2s` band that opens on a click) and the
//! line under a finished answer. Pure functions of their input: `chat` decides where they go, and
//! the colours and spacing come from `theme` and `layout`.
//!
//! Ported from grok-build `xai-grok-pager/src/scrollback/blocks/{user,thinking}.rs` (Apache-2.0):
//! the band of a prompt, `Thought for Xs` and its dim body behind the rail. The pending marks follow
//! opencode's user message (`packages/tui/src/routes/session/index.tsx`, `UserMessage`): a dim bar
//! while a message has not been delivered.

use super::{
    chat::{IND, duration},
    icons::{Icon, icon},
    layout::{band_line, left_bar_block, pad_x, raised_block},
    theme as th,
    ui::{clip, wrap},
};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

/// Where a message of the user is on its way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Delivery {
    /// Stored: the agent has it, or has answered.
    Sent,
    /// A steer ripd stored, the agent has not taken yet (it ends its step first).
    Steer,
    /// Waits its turn in the queue (a click offers steer now, edit, delete).
    Queued,
}

/// The fold key of a thought, apart from the keys of tool groups (those are event numbers).
pub(super) const THOUGHT_KEY: u64 = 1 << 62;

/// What the agent thought before event `at` (the one that came after it): how long, and what of it
/// we saw (ripd stores no thinking, so this is a record of the stream).
#[derive(Clone, Debug)]
pub(super) struct Thought {
    pub at: u64,
    pub dur: Duration,
    pub text: String,
}

/// The `┃` in the lead of every row of `lines` (a `raised_block`) in the colour of `bar`.
fn colour_bar(lines: &mut [Line<'static>], pad: usize, bar: th::Role) {
    let rail = icon(Icon::Rail);
    for l in lines {
        match l.spans.first() {
            Some(s) if s.content == rail => l.spans[0] = Span::styled(rail.clone(), bar.fg()),
            Some(_) => {
                l.spans[0] = Span::styled(rail.clone(), bar.fg());
                l.spans
                    .insert(1, Span::raw(" ".repeat(pad.saturating_sub(1))));
            }
            None => {}
        }
    }
}

/// The user's message, `w` columns: a raised block with an accent bar, padding all round, the time
/// muted at the right end of the first row (wide screens only) and attachments as chips under the
/// text. A message that is not delivered yet has a dim bar and says so on its last row. `steer`: it
/// cut a turn short (`↪` in front).
// Ported from grok-build xai-grok-pager/src/scrollback/blocks/user.rs (Apache-2.0).
pub(super) fn user_block(
    text: &str,
    chips: &[String],
    w: usize,
    steer: bool,
    delivery: Delivery,
    at: Option<String>,
) -> Vec<Line<'static>> {
    let pad = (pad_x(w as u16) as usize + 1).min(IND);
    let room = w.saturating_sub(2 * pad).max(1);
    let pending = delivery != Delivery::Sent;
    let time = at.filter(|_| w >= 66 && !pending);
    let reserve = time.as_ref().map_or(0, |t| t.width() + 2);
    let ink = if pending { th::SECONDARY } else { th::TEXT };
    let lead = if steer { "↪ " } else { "" };
    let mut rows = vec![];
    wrap(
        &mut rows,
        text,
        room.saturating_sub(reserve).max(1),
        Style::new(),
        lead,
    );
    let mut body: Vec<Line<'static>> = vec![];
    for (i, r) in rows.into_iter().enumerate() {
        let r = r.to_string();
        match r.strip_prefix(lead).filter(|_| i == 0 && steer) {
            Some(rest) => body.push(Line::from(vec![
                Span::styled(lead, th::ACCENT.fg().bold()),
                Span::styled(rest.to_string(), ink.fg()),
            ])),
            None => body.push(Line::styled(r, ink.fg())),
        }
    }
    let mut chip_rows: Vec<String> = vec![];
    for c in chips {
        match chip_rows.last_mut() {
            Some(r) if r.width() + 1 + c.width() <= room => {
                r.push(' ');
                r.push_str(c);
            }
            _ => chip_rows.push(c.clone()),
        }
    }
    body.extend(
        chip_rows
            .into_iter()
            .map(|r| Line::styled(clip(&r, room), th::PATH.fg())),
    );
    let tag = match delivery {
        Delivery::Sent => None,
        Delivery::Steer => Some("steering · the agent takes it after this step"),
        Delivery::Queued => Some("queued · click to steer now, edit or delete"),
    };
    if let Some(t) = tag {
        body.push(Line::styled(clip(t, room), th::MUTED.fg().italic()));
    }
    let mut lines = raised_block(body, w, pad, time.as_deref());
    colour_bar(&mut lines, pad, if pending { th::BAR } else { th::ACCENT });
    lines
}

/// `12.3s`, `2m05s`.
fn thought_time(d: Duration) -> String {
    if d.as_secs() < 60 {
        format!("{:.1}s", d.as_secs_f32())
    } else {
        duration(d)
    }
}

/// The last `last` rows of `text` as the body of a thought: dim italic behind a thin bar.
fn thinking_body(text: &str, w: usize, last: usize) -> Vec<Line<'static>> {
    let mut rows = vec![];
    wrap(
        &mut rows,
        text.trim(),
        w.saturating_sub(2).max(1),
        Style::new(),
        "",
    );
    let skip = rows.len().saturating_sub(last);
    let body = rows
        .into_iter()
        .skip(skip)
        .map(|r| Line::styled(r.to_string(), th::MUTED.fg().italic()))
        .collect();
    left_bar_block(body, None, w)
}

/// A thought that is over: `› Thought for 12.3s`, or opened (`▾`) with what of it was seen under
/// it. The band is the click target.
// Ported from grok-build xai-grok-pager/src/scrollback/blocks/thinking.rs (Apache-2.0): the
// collapsed header and the rail body.
pub(super) fn thought(t: &Thought, open: bool, w: usize) -> Vec<Line<'static>> {
    let mut out = vec![band_line(
        vec![
            Span::styled("Thought", th::MUTED.fg().bold()),
            Span::styled(format!(" for {}", thought_time(t.dur)), th::MUTED.fg()),
        ],
        w,
        1,
        open,
    )];
    if open && !t.text.trim().is_empty() {
        out.extend(thinking_body(&t.text, w, usize::MAX));
    }
    out
}

/// The thinking that goes on: `Thinking… 3.2s` and the last words of it behind a bar (the spinner
/// is the status line's).
pub(super) fn thinking_live(text: &str, w: usize, spent: Duration) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(vec![
        Span::styled("Thinking…", th::MUTED.fg().bold()),
        Span::styled(format!(" {}", thought_time(spent)), th::MUTED.fg()),
    ])];
    let words: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !words.is_empty() {
        out.extend(thinking_body(&words, w, 3));
    }
    out
}

/// `opus-4.7 · 36s · 41 tok/s` under a finished answer, muted. Without a model it opens with
/// `Worked for`, without tokens the rate is left out.
pub(super) fn turn_summary(model: Option<&str>, secs: u64, tokens: Option<u64>) -> Line<'static> {
    let time = duration(Duration::from_secs(secs));
    let mut parts = vec![];
    match model {
        Some(m) => parts.extend([m.to_string(), time]),
        None => parts.push(format!("Worked for {time}")),
    }
    if let Some(n) = tokens.filter(|n| *n > 0 && secs > 0) {
        let rate = n as f64 / secs as f64;
        parts.push(if rate < 10.0 {
            format!("{rate:.1} tok/s")
        } else {
            format!("{rate:.0} tok/s")
        });
    }
    let mut spans = vec![];
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", th::DIM.fg()));
        }
        spans.push(Span::styled(p, th::MUTED.fg()));
    }
    Line::from(spans)
}
