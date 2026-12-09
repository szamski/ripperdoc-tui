//! The blocks of the conversation: the user's message on a raised surface behind an accent bar, the
//! thinking (live behind a dim bar, then a `Thought for 3s` band that opens on a click) and the
//! line under a finished answer. Pure functions of their input: `chat` decides where they go, and
//! the colours and spacing come from `theme` and `layout`.
//!
//! Ported from grok-build `xai-grok-pager/src/scrollback/blocks/{user,thinking}.rs` (Apache-2.0):
//! the band of a prompt, `Thought for Xs` and its dim body behind the rail. The pending marks follow
//! opencode's user message (`packages/tui/src/routes/session/index.tsx`, `UserMessage`): a dim bar
//! while a message has not been delivered.

use super::{
    cards::OPEN,
    chat::duration,
    icons::{Icon, icon},
    layout::{band_line, half_pad, left_bar_block, raised_block},
    theme as th,
    ui::{clip, wrap},
};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use rip_proto::orch::{COORDINATOR_PROMPT, NOTICE, ThreadReport, WORKER_PROMPT};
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
/// The fold key of a group of thread reports (`REPORTS_KEY | seq of the first`).
pub(super) const REPORTS_KEY: u64 = 1 << 60;
/// The fold key of the second and later report of one message (`REPORT_ROW_KEY | seq << 8 | k`).
pub(super) const REPORT_ROW_KEY: u64 = 1 << 59;
/// More reports than this in a row fold into one `N threads reported` row.
pub(super) const REPORTS_MAX: usize = 3;

/// What the agent thought before event `at` (the one that came after it): how long, and what of it
/// we saw (ripd stores no thinking, so this is a record of the stream).
#[derive(Clone, Debug)]
pub(super) struct Thought {
    pub at: u64,
    pub dur: Duration,
    pub text: String,
}

/// A message ripd wrote into the thread (a notice such as `[ripd] inbox: 1 new`, a thread's report,
/// the brief of a coordinator or a worker) is not the person's: no bar, no surface, muted. One line
/// is a line (`ripd · inbox: 1 new`); a longer one is a band (`› Brief · coordinator`) that
/// `system_fold` says opens on a click, with the rest of the text behind a dim bar.
pub(super) fn system_block(text: &str, w: usize, open: bool) -> Vec<Line<'static>> {
    let t = text.trim();
    let notice = t.strip_prefix(NOTICE);
    let (first, rest) = notice
        .unwrap_or(t)
        .split_once('\n')
        .unwrap_or((notice.unwrap_or(t), ""));
    if !system_fold(text) {
        return vec![Line::styled(
            clip(&format!("ripd · {}", first.trim()), w),
            th::MUTED.fg(),
        )];
    }
    let (label, body) = if t.starts_with(COORDINATOR_PROMPT) {
        ("Brief · coordinator".to_string(), t)
    } else if t.starts_with(WORKER_PROMPT) {
        ("Brief · worker".to_string(), t)
    } else {
        (
            format!("ripd · {}", first.trim().trim_end_matches(':')),
            rest,
        )
    };
    let mut out = vec![band_line(
        vec![Span::styled(label, th::MUTED.fg().bold())],
        w,
        0,
        open,
    )];
    if open {
        out.extend(thinking_body(body, w, usize::MAX));
    }
    out
}

/// The report of a thread that ended a turn (ripd's `[ripd] thread ID (TITLE) finished:` message to
/// its creator) as one row: `↳ ✓ Check the config notes · finished · reported`, with `[open]` at the right end
/// (the thread), on the raised surface. One with a report to read is a band (`›` for `↳`) that opens on a click, the text
/// behind a dim bar. `queued`: it has not been delivered yet, and there is nothing to open or fold.
pub(super) fn report_rows(
    r: &ThreadReport,
    w: usize,
    open: bool,
    queued: bool,
) -> Vec<Line<'static>> {
    let body = r.body.trim();
    let fold = !queued && report_folds(r);
    let (glyph, color, verb) = if r.failed {
        (Icon::Cross, th::ERROR, "failed")
    } else {
        (Icon::Check, th::OK, "finished")
    };
    // No title: the id, short.
    let title = match r.title.trim() {
        "" => r
            .thread
            .rsplit('/')
            .next()
            .unwrap_or(r.thread)
            .chars()
            .take(8)
            .collect(),
        t => t.to_string(),
    };
    let button = if queued { "" } else { OPEN };
    let tail = if queued { " · queued" } else { " · reported" };
    // The row is a blank, `› ` or `↳ `, the glyph, the title, the verb, the tail and the button, a
    // blank, with the title cut.
    let fixed = 1 + 2 + 2 + 3 + verb.width() + tail.width() + button.width() + 1;
    let title = clip(&title, w.saturating_sub(fixed).max(4));
    let mut spans = vec![
        Span::styled(icon(glyph), color.fg()),
        Span::raw(" "),
        Span::styled(title, th::TEXT.fg()),
        Span::styled(format!(" · {verb}{tail}"), th::MUTED.fg()),
    ];
    let used: usize = spans.iter().map(Span::width).sum();
    let room = w.saturating_sub(4);
    if !button.is_empty() && room > used + button.width() {
        spans.push(Span::raw(" ".repeat(room - used - button.width())));
        spans.push(Span::styled(button, th::FAINT.fg()));
    }
    // Not the person's message (no bar), but a row of the raised surface as in the design.
    let row = if fold {
        band_line(spans, w, 1, open)
    } else {
        let mut all = vec![Span::raw(" "), Span::styled("↳ ", th::MUTED.fg())];
        all.extend(spans);
        Line::from(all)
    };
    let mut out = vec![row.style(th::RAISED.bg_style())];
    if fold && open {
        out.extend(thinking_body(body, w, usize::MAX));
    }
    out
}

/// Is there a report to read behind the row of `r` (a band that opens)?
pub(super) fn report_folds(r: &ThreadReport) -> bool {
    !r.body.trim().is_empty()
}

/// `› 5 threads reported · 1 failed`: more than `REPORTS_MAX` reports in a row as one band, which
/// opens (a click) into the rows of `report_rows`.
pub(super) fn reports_group(n: usize, failed: usize, w: usize, open: bool) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("{n} threads reported"),
        th::MUTED.fg().bold(),
    )];
    if failed > 0 {
        spans.push(Span::styled(format!(" · {failed} failed"), th::ERROR.fg()));
    }
    band_line(spans, w, 1, open).style(th::RAISED.bg_style())
}

/// Is `text` (see `system_block`) long enough to be a band that opens?
pub(super) fn system_fold(text: &str) -> bool {
    let t = text.trim();
    t.starts_with(COORDINATOR_PROMPT) || t.starts_with(WORKER_PROMPT) || t.contains('\n')
}

/// The `▍` in the lead of every row of `lines` (a `raised_block`) in the colour of `bar`.
fn colour_bar(lines: &mut [Line<'static>], pad: usize, bar: th::Role) {
    let rail = icon(Icon::Mark);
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

/// The user's message, `w` columns: a raised block with an accent bar, padding left and right, half
/// a row above and below (`half_pad`; the bar stops at the text rows) and attachments as chips
/// under the text. A message that is not delivered yet has a dim bar and says so on its last row. `steer`: it
/// cut a turn short (`↪` in front).
// Ported from grok-build xai-grok-pager/src/scrollback/blocks/user.rs (Apache-2.0).
pub(super) fn user_block(
    text: &str,
    chips: &[String],
    w: usize,
    steer: bool,
    delivery: Delivery,
) -> Vec<Line<'static>> {
    // The bar, a blank, the text (the design: 16 px in).
    let pad = 2;
    let room = w.saturating_sub(2 * pad).max(1);
    let pending = delivery != Delivery::Sent;
    let ink = if pending { th::SECONDARY } else { th::TEXT };
    let lead = if steer { "↪ " } else { "" };
    let mut rows = vec![];
    wrap(&mut rows, text, room, Style::new(), lead);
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
    // Steering goes in now (the accent bar and tag: it is on its way into the turn); a queued
    // message waits behind it (the dim bar and tag).
    let tag = match delivery {
        Delivery::Sent => None,
        Delivery::Steer => Some((
            "steering · the agent takes it after this step",
            th::ACCENT.fg().italic(),
        )),
        Delivery::Queued => Some((
            "queued · click to steer now, edit or delete",
            th::MUTED.fg().italic(),
        )),
    };
    if let Some((t, style)) = tag {
        body.push(Line::styled(clip(t, room), style));
    }
    let mut lines = raised_block(body, w, pad);
    let bar = if delivery == Delivery::Queued {
        th::BAR
    } else {
        th::MARK
    };
    colour_bar(&mut lines, pad, bar);
    half_pad(lines, w, th::RAISED)
}

/// `12s`, `2m05s`.
fn thought_time(d: Duration) -> String {
    if d.as_secs() < 60 {
        format!("{:.0}s", d.as_secs_f32())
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

/// A thought that is over: `› Thought for 12s`, or opened (`▾`) with what of it was seen under
/// it. The band is the click target.
// Ported from grok-build xai-grok-pager/src/scrollback/blocks/thinking.rs (Apache-2.0): the
// collapsed header and the rail body.
pub(super) fn thought(t: &Thought, open: bool, w: usize) -> Vec<Line<'static>> {
    let mut out = vec![band_line(
        vec![
            Span::styled("Thought", th::SECONDARY.fg()),
            Span::styled(format!(" for {}", thought_time(t.dur)), th::SECONDARY.fg()),
        ],
        w,
        0,
        open,
    )];
    if open && !t.text.trim().is_empty() {
        out.extend(thinking_body(&t.text, w, usize::MAX));
    }
    out
}

/// The thinking that goes on: `Thinking… 3s` and the last words of it behind a bar (the spinner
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
