//! The transcript of the open thread and its work indicator. Stored events become lines once per
//! width (cached); what is not stored yet (the message just sent, text streaming in) is drawn on
//! top of them, so a stored message replaces its live copy without a flicker or a duplicate.

use super::{
    App, Hit, Screen,
    icons::{self, Icon, icon},
    local_ms, md, theme as th,
    tools::{self, Status, Subs, is_agent_call, summary_in},
    ui::{approval_what, brief, clip, error_text, flat, fmt_tokens_short, wrap},
};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use rip_proto::{Event, EventKind, State, pending_approvals};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashSet,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

pub(crate) const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// What opens a line a click folds or unfolds: a tool group, a tool call (opened), a subagent.
fn group_mark() -> String {
    format!("{} ", icon(Icon::ToolGroup))
}
fn call_mark() -> String {
    format!("{} ", icon(Icon::Tool))
}
fn sub_mark() -> String {
    format!("{} ", icon(Icon::Subagent))
}
/// What agent work is set in under the user's message: the column the user's text, the agent's
/// and the cards' content all start at.
pub(super) const IND: usize = 3;

/// The bullet of work in progress: a wave of brightness running over time (`tick`, 10 a second).
fn wave(tick: u64) -> th::Role {
    let b = (tick as f32 * 0.3).sin().powi(2);
    th::BG.blend(th::ACCENT, 0.3 + 0.7 * b)
}

/// What ripd streams for the open thread and has not stored (yet): the text of the message being
/// written and the tail of the thinking.
#[derive(Default)]
pub(super) struct Live {
    pub text: String,
    pub think: String,
    /// When the thinking that is going on began; `None` once something else follows it.
    since: Option<Instant>,
    /// Time spent thinking so far, not counting what is going on now.
    spent: Duration,
}

impl Live {
    /// How long the agent has thought so far (ripd stores no thinking, so this is the only record
    /// of it).
    fn thought(&self) -> Option<Duration> {
        let d = self.spent + self.since.map_or(Duration::ZERO, |s| s.elapsed());
        (!d.is_zero()).then_some(d)
    }

    pub(super) fn push(&mut self, kind: &str, text: &str) {
        if kind != "thinking"
            && let Some(s) = self.since.take()
        {
            self.spent += s.elapsed();
        }
        match kind {
            "text" => {
                self.think.clear();
                self.text.push_str(text);
            }
            "thinking" => {
                self.since.get_or_insert_with(Instant::now);
                self.think.push_str(text);
                // Only the last words are ever shown.
                let cut = self.think.len().saturating_sub(300);
                if cut > 0 {
                    let at = (cut..)
                        .find(|i| self.think.is_char_boundary(*i))
                        .unwrap_or(0);
                    self.think.drain(..at);
                }
            }
            _ => {}
        }
    }
}

/// What ripd says a running thread is doing; `start` is when its turn began, on our clock.
pub(super) struct Act {
    pub status: String,
    pub detail: Option<String>,
    pub start: Instant,
}

/// The message the user just sent, shown before ripd has stored it.
pub(super) struct Sent {
    pub text: String,
    pub chips: Vec<String>,
    pub at: Instant,
}

#[derive(Default)]
pub(super) struct Cache {
    pub(super) w: usize,
    /// What the lines were made with besides the width: the lines go stale when it changes.
    sig: (bool, usize, usize, i64, u8, u8, u64),
    /// Events turned into `lines` so far.
    pub(super) n: usize,
    lines: Vec<Line<'static>>,
    /// Where the collapsed tool groups of `lines` start: (line, seq of the group's first event).
    marks: Vec<(usize, u64)>,
    last: Blk,
    /// `(seq of the event the thinking came before, how long)`; kept when the lines are redone.
    thoughts: Vec<(u64, Duration)>,
}

/// The kind of block written last: blocks of one kind sit together, the others are set apart by
/// an empty line (messages always are).
#[derive(Default, Clone, Copy, PartialEq)]
enum Blk {
    #[default]
    None,
    User,
    Agent,
    Tool,
    Note,
}

fn sep(out: &mut Vec<Line<'static>>, last: &mut Blk, now: Blk) {
    if *last != Blk::None && (*last != now || matches!(now, Blk::User | Blk::Agent)) {
        out.push(Line::default());
    }
    *last = now;
}

/// `Style` of a full-width row: the text, then spaces up to `w` in the same background.
fn padded(mut spans: Vec<Span<'static>>, w: usize, bg: Style) -> Line<'static> {
    let used: usize = spans.iter().map(Span::width).sum();
    spans.push(Span::styled(" ".repeat(w.saturating_sub(used)), bg));
    Line::from(spans)
}

/// `21:50` in local time for a unix-ms timestamp; nothing for an unknown one.
pub(super) fn clock(ts: i64) -> Option<String> {
    if ts <= 0 {
        return None;
    }
    let t = (ts / 1000) as libc::time_t;
    // SAFETY: `localtime_r` only writes into the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    Some(format!("{:02}:{:02}", tm.tm_hour, tm.tm_min))
}

/// The user's message: a full-width band on a slightly lighter row, `❯` in front, the time at the
/// right end of the first row (wide screens only), attachments as chips under it.
fn user_block(
    out: &mut Vec<Line<'static>>,
    text: &str,
    chips: &[String],
    w: usize,
    steer: bool,
    at: Option<String>,
) {
    // A steering message (it cut the turn short) has a magenta marker and a `↪` in front.
    let mark = (if steer { th::ERROR } else { th::ACCENT })
        .on(th::BAND)
        .bold();
    let body = th::TEXT.on(th::BAND);
    let time = at.filter(|_| w >= 66);
    let reserve = time.as_ref().map_or(0, |t| t.width() + 2);
    let mut rows = vec![];
    wrap(
        &mut rows,
        text,
        w.saturating_sub(3 + reserve).max(1),
        Style::new(),
        if steer { "↪ " } else { "" },
    );
    let mut chip_rows: Vec<String> = vec![];
    for c in chips {
        match chip_rows.last_mut() {
            Some(r) if r.width() + 1 + c.width() + 3 <= w => {
                r.push(' ');
                r.push_str(c);
            }
            _ => chip_rows.push(c.clone()),
        }
    }
    for (i, r) in rows.into_iter().enumerate() {
        let lead = if i == 0 {
            format!(" {} ", icon(Icon::Prompt))
        } else {
            "   ".into()
        };
        let mut spans = vec![Span::styled(lead, mark), Span::styled(r.to_string(), body)];
        if let (0, Some(t)) = (i, &time) {
            let used: usize = spans.iter().map(Span::width).sum();
            spans.push(Span::styled(
                " ".repeat(w.saturating_sub(used + t.width() + 1)),
                body,
            ));
            spans.push(Span::styled(t.clone(), th::MUTED.on(th::BAND)));
        }
        out.push(padded(spans, w, body));
    }
    for r in chip_rows {
        let chip = th::PATH.on(th::BAND);
        out.push(padded(
            vec![
                Span::styled("   ", mark),
                Span::styled(clip(&r, w.saturating_sub(3)), chip),
            ],
            w,
            body,
        ));
    }
}

fn chip_names(attachments: &Value) -> Vec<String> {
    attachments
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let kind = if a["mime"].as_str().is_some_and(|m| m.starts_with("image/")) {
                "img"
            } else {
                "file"
            };
            format!("[{kind}: {}]", flat(&a["name"]))
        })
        .collect()
}

/// What the lines of a stretch of events depend on besides the events.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    w: usize,
    /// Every stored event of the thread (a turn's start is looked up in it).
    all: &'a [Event],
    thoughts: &'a [(u64, Duration)],
    chosen: Option<u64>,
    /// Tool groups and subagent blocks shown in full (`ctrl+t`).
    open: bool,
    subs: &'a Subs,
    /// ripd's clock, for the age of a running subagent.
    now: i64,
    /// What the agent is doing this moment (`Bash: cargo test`), for the group still being written.
    live: Option<&'a str>,
    /// The animation clock (10 a second): the bullet of the group being written waves.
    tick: u64,
    /// The agent works on this thread (a turn runs, or the message is on its way).
    busy: bool,
    /// An approval waits: the group it belongs to says so.
    waiting: bool,
    /// Groups shown in full on their own (a click on their line), against `open`.
    unfolded: &'a HashSet<u64>,
    /// Where the collapsed groups put their line: the click that unfolds one finds it here.
    marks: &'a RefCell<Vec<(usize, u64)>>,
}

/// One stored event (`AgentText` runs are glued by the caller).
fn event(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, w: usize) {
    let p = &ev.payload;
    match ev.kind {
        EventKind::UserMsg => {
            sep(out, last, Blk::User);
            user_block(
                out,
                p["text"].as_str().unwrap_or_default(),
                &chip_names(&p["attachments"]),
                w,
                p["steer"] == true,
                clock(ev.ts),
            );
            // The images of the message under it, a few columns in.
            for (path, name) in super::image::files(ev) {
                let from = out.len();
                out.extend(super::image::block(&path, &name, w.saturating_sub(IND)));
                indent(out, from);
            }
        }
        EventKind::AgentText => {
            sep(out, last, Blk::Agent);
            out.extend(md::render(p["text"].as_str().unwrap_or_default(), w));
        }
        EventKind::ToolCall => {
            sep(out, last, Blk::Tool);
            let name = flat(&p["name"]);
            let head = 2 + name.width() + 2;
            let arg = brief(&p["input"]).replace('\n', " ");
            out.push(Line::from(vec![
                Span::styled(call_mark(), th::WARNING.recede(0.45).fg()),
                Span::styled(format!("{name}  "), th::SECONDARY.fg().bold()),
                Span::styled(clip(&arg, w.saturating_sub(head)), th::MUTED.fg()),
            ]));
        }
        EventKind::ToolResult => {
            sep(out, last, Blk::Tool);
            let bad = p["is_error"] == true;
            let text = flat(&p["content"]);
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let more = lines.len().saturating_sub(1);
            let tail = if more > 0 {
                format!(" (+{more} lines)")
            } else {
                String::new()
            };
            let first = lines.first().map_or("(no output)", |l| l.trim());
            let room = w.saturating_sub(4 + tail.width());
            let (glyph, st) = if bad {
                (
                    format!("  {} ", icon(Icon::Cross)),
                    th::ERROR.recede(0.3).fg(),
                )
            } else {
                ("  ↳ ".into(), th::MUTED.fg())
            };
            out.push(Line::from(vec![
                Span::styled(glyph, st),
                Span::styled(clip(first, room), st),
                Span::styled(tail, th::FAINT.fg()),
            ]));
        }
        EventKind::Error => {
            sep(out, last, Blk::Note);
            let mut rows = vec![];
            wrap(
                &mut rows,
                &error_text(&p["message"]),
                w.saturating_sub(2).max(1),
                Style::new(),
                "",
            );
            // The cross in the error colour, the text plain: no band.
            for (i, r) in rows.iter().enumerate() {
                let lead = if i == 0 {
                    Span::styled(format!("{} ", icon(Icon::Cross)), th::ERROR.fg().bold())
                } else {
                    Span::raw("  ")
                };
                out.push(Line::from(vec![
                    lead,
                    Span::styled(r.to_string(), th::TEXT.fg()),
                ]));
            }
        }
        EventKind::Info => {
            sep(out, last, Blk::Note);
            wrap(out, &flat(&p["message"]), w, th::MUTED.fg().italic(), "");
        }
        // An approval is drawn by `approval`, outside the tool groups.
        EventKind::ApprovalRequest | EventKind::StateChanged | EventKind::Task => {}
    }
}

/// What became of an approval request, as far as the log says (it records no answers): the tool
/// ran (`Some(true)`) or ripd's own "Denied by the user" came back (`Some(false)`). A tool that
/// failed for another reason says nothing about the answer.
fn outcome(all: &[Event], req: &Event) -> Option<bool> {
    let id = req.payload["tool_call"]["toolCallId"].as_str()?;
    let r = all[(req.seq as usize).min(all.len())..]
        .iter()
        .find(|e| e.kind == EventKind::ToolResult && e.payload["id"] == id)?;
    if r.payload["is_error"] != true {
        Some(true)
    } else if flat(&r.payload["content"])
        .to_lowercase()
        .contains("denied")
    {
        Some(false)
    } else {
        None
    }
}

/// `◆ Approval: Bash rm -rf target` in full (it is what the user decides on), wrapped under the
/// mark; once answered `✓ allowed` / `✕ denied` closes it. The keys live in the bar below the
/// transcript, so a pending request is not drawn as a second set of buttons.
fn approval(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, c: &Ctx) {
    sep(out, last, Blk::Tool);
    let pending = pending_approvals(c.all).iter().any(|p| p.seq == ev.seq);
    // Pending it is the one thing that asks for the user; answered it is history.
    let mut st = th::WARNING.fg();
    if !pending {
        st = th::MUTED.fg();
    } else if Some(ev.seq) == c.chosen {
        st = st.bold();
    }
    let from = out.len();
    // An AskUserQuestion is a question: answered or skipped rather than allowed or denied.
    let ask = ev.payload["questions"].is_array();
    wrap(
        out,
        &format!(
            "{}: {}",
            if ask { "Question" } else { "Approval" },
            approval_what(&ev.payload)
        ),
        c.w,
        st,
        "◆ ",
    );
    let Some(allowed) = outcome(c.all, ev) else {
        return;
    };
    let (check, cross) = (icon(Icon::Check), icon(Icon::Cross));
    let text = match (allowed, ask) {
        (true, false) => format!("{check} allowed"),
        (false, false) => format!("{cross} denied"),
        (true, true) => format!("{check} answered"),
        (false, true) => format!("{cross} skipped"),
    };
    let used = out[from..].last().map_or(0, Line::width);
    if used + 2 + text.width() <= c.w {
        out[from..]
            .last_mut()
            .unwrap()
            .push_span(Span::styled(format!("  {text}"), th::MUTED.fg()));
    } else {
        out.push(Line::styled(format!("  {text}"), th::MUTED.fg()));
    }
}

/// A tool group, tool call or subagent line (not a child of one, nor a message), under the
/// indent agent work is set in with: the click on it does what ctrl+t does.
pub(super) fn is_fold_line(l: &Line) -> bool {
    l.spans
        .iter()
        .find(|s| !s.content.trim().is_empty())
        .is_some_and(|s| {
            let c = s.content.as_ref();
            c == group_mark() || c == call_mark() || c == sub_mark()
        })
}

/// `⧉ Count files · running · 5 tools · 32s`, the description cut to what the rest leaves.
fn sub_line(s: &tools::Sub, w: usize, now: i64) -> Line<'static> {
    let (label, color) = match s.status() {
        Status::Running => ("running", th::ACCENT),
        Status::Done => ("done", th::OK),
        Status::Failed => ("failed", th::ERROR),
        Status::Stopped => ("stopped", th::FAINT),
    };
    let n = s.tools();
    let rest = format!(
        " · {label} · {n} tool{} · {}",
        if n == 1 { "" } else { "s" },
        duration(Duration::from_secs(s.secs(now)))
    );
    let desc = clip(&s.desc, w.saturating_sub(2 + rest.width()).max(4));
    let st = color.fg();
    let rest_st = if s.status() == Status::Done {
        color.recede(0.4).fg()
    } else {
        st
    };
    Line::from(vec![
        Span::styled(sub_mark(), st),
        Span::styled(desc, st.bold()),
        Span::styled(rest, rest_st),
    ])
}

/// A run of tool calls and results between messages: collapsed to one summary line and a line per
/// subagent, or (`ctrl+t`) every call and result in order with the subagents' tools under them.
fn group(out: &mut Vec<Line<'static>>, last: &mut Blk, evs: &[Event], c: &Ctx, growing: bool) {
    let asked = |e: &Event| {
        e.payload["id"]
            .as_str()
            .is_some_and(|id| c.subs.asks.contains(id))
    };
    let regular = |e: &Event| {
        e.kind == EventKind::ToolCall
            && e.payload["parent"].is_null()
            && !is_agent_call(&e.payload)
            && !asked(e)
    };
    // The block of a subagent is drawn where its home event is, once.
    let home = |e: &Event| -> Option<&tools::Sub> {
        let id = e.payload["id"].as_str()?;
        let is_home = matches!(e.kind, EventKind::ToolCall | EventKind::Task)
            && e.payload["parent"].is_null();
        c.subs.by_id.get(id).filter(|s| is_home && s.home == e.seq)
    };
    let names: Vec<String> = evs
        .iter()
        .filter(|e| regular(e))
        .map(|e| flat(&e.payload["name"]))
        .collect();
    let failed = evs
        .iter()
        .filter(|e| {
            e.kind == EventKind::ToolResult
                && e.payload["parent"].is_null()
                && e.payload["is_error"] == true
                && !asked(e)
                && e.payload["id"]
                    .as_str()
                    .is_none_or(|id| !c.subs.by_id.contains_key(id))
        })
        .count();
    let subs: Vec<&tools::Sub> = evs.iter().filter_map(home).collect();
    if names.is_empty() && subs.is_empty() {
        return;
    }
    sep(out, last, Blk::Tool);
    let id = evs[0].seq;
    if c.open != c.unfolded.contains(&id) {
        for e in evs {
            if let Some(s) = home(e) {
                out.push(sub_line(s, c.w, c.now));
                for ch in &s.children {
                    let (glyph, st) = if ch.failed {
                        (
                            format!("  {} ", icon(Icon::Cross)),
                            th::ERROR.recede(0.3).fg(),
                        )
                    } else {
                        (
                            format!("  {} ", icon(Icon::Tool)),
                            th::WARNING.recede(0.45).fg(),
                        )
                    };
                    let text = clip(&ch.text, c.w.saturating_sub(4));
                    out.push(Line::from(vec![
                        Span::styled(glyph, st),
                        Span::styled(text, th::MUTED.fg()),
                    ]));
                }
            } else if regular(e)
                || (e.kind == EventKind::ToolResult
                    && e.payload["parent"].is_null()
                    && !asked(e)
                    && e.payload["id"]
                        .as_str()
                        .is_none_or(|id| !c.subs.by_id.contains_key(id)))
            {
                event(out, last, e, c.w);
            }
        }
        return;
    }
    c.marks.borrow_mut().push((out.len(), id));
    if !names.is_empty() {
        // A failure stays in view: the sentence gives way to it.
        let failure = if failed > 0 {
            format!(" · {failed} failed")
        } else {
            String::new()
        };
        // Something runs in the group: its sentence is in the present tense and its bullet waves.
        // A call that has no result yet counts as running too (it may wait for an approval).
        let unfinished = evs.iter().any(|e| {
            regular(e)
                && e.payload["id"].as_str().is_some_and(|id| {
                    !evs.iter()
                        .any(|r| r.kind == EventKind::ToolResult && r.payload["id"] == id)
                })
        });
        let running = growing && (c.live.is_some() || c.waiting || (c.busy && unfinished));
        let text = clip(
            &summary_in(&names, running),
            c.w.saturating_sub(2 + failure.width()),
        );
        let (verb, rest) = text.split_once(' ').unwrap_or((&text, ""));
        let bullet = if running { wave(c.tick) } else { th::DIM };
        let mut spans = vec![
            Span::styled(group_mark(), bullet.fg()),
            Span::styled(verb.to_string(), th::SECONDARY.fg().bold()),
            Span::styled(format!(" {rest}"), th::MUTED.fg()),
            Span::styled(failure, th::ERROR.fg()),
        ];
        // The group still being written says what the agent does this moment.
        let detail = if growing && c.waiting {
            Some(" · Waiting for approval".to_string())
        } else {
            c.live
                .filter(|_| growing)
                .map(|now| format!(" · now: {}", now.replacen(": ", " ", 1)))
        };
        let used: usize = spans.iter().map(Span::width).sum();
        let hint = "   ctrl+t";
        let room = c.w.saturating_sub(used);
        match detail {
            Some(d) if d.width() + hint.width() <= room => {
                spans.push(Span::styled(d, th::MUTED.fg()));
                spans.push(Span::styled(hint, th::FAINT.fg()));
            }
            Some(d) if room >= 12 => {
                spans.push(Span::styled(clip(&d, room), th::MUTED.fg()));
            }
            None if hint.width() <= room => {
                spans.push(Span::styled(hint, th::FAINT.fg()));
            }
            _ => {}
        }
        out.push(Line::from(spans));
    }
    out.extend(subs.into_iter().map(|s| sub_line(s, c.w, c.now)));
}

/// Rows of agent work are set in under the message of the user.
fn indent(out: &mut [Line<'static>], from: usize) {
    for l in &mut out[from..] {
        if !l.spans.is_empty() {
            l.spans.insert(0, Span::raw(" ".repeat(IND)));
        }
    }
}

/// `◆ Thought for 12.3s`.
fn thought_line(d: Duration) -> Line<'static> {
    let t = if d.as_secs() < 60 {
        format!("{:.1}s", d.as_secs_f32())
    } else {
        duration(d)
    };
    Line::from(vec![
        Span::styled(
            format!("{} ", icon(Icon::Bullet)),
            th::ACCENT.recede(0.5).fg(),
        ),
        Span::styled("Thought", th::MUTED.fg().bold()),
        Span::styled(format!(" for {t}"), th::MUTED.fg()),
    ])
}

/// The thoughts that came before events `first..=end`.
fn thoughts(out: &mut Vec<Line<'static>>, last: &mut Blk, c: &Ctx, first: u64, end: u64) {
    for (_, d) in c
        .thoughts
        .iter()
        .filter(|(at, _)| (first..=end).contains(at))
    {
        sep(out, last, Blk::Note);
        let from = out.len();
        out.push(thought_line(*d));
        indent(out, from);
    }
}

/// `Worked for 36s` after a turn that ended: from the message that started it to the idle state.
fn worked(out: &mut Vec<Line<'static>>, last: &mut Blk, e: &Event, c: &Ctx) {
    if e.kind != EventKind::StateChanged || e.payload["state"] != "idle" || e.ts <= 0 {
        return;
    }
    let start = c.all[..(e.seq as usize - 1).min(c.all.len())]
        .iter()
        .rev()
        .find(|u| u.kind == EventKind::UserMsg && u.payload["steer"] != true);
    let Some(secs) = start
        .map(|u| (e.ts - u.ts).max(0) / 1000)
        .filter(|s| *s >= 1)
    else {
        return;
    };
    sep(out, last, Blk::Note);
    let from = out.len();
    out.push(Line::styled(
        format!("Worked for {}", duration(Duration::from_secs(secs as u64))),
        th::MUTED.fg().bold(),
    ));
    indent(out, from);
}

/// Stored events in order; consecutive `AgentText`s (old threads stored one per chunk) are one
/// message, and the tool calls between messages are one group. `tail`: the slice ends where the
/// transcript does, so its last group may still be growing.
fn run(out: &mut Vec<Line<'static>>, last: &mut Blk, evs: &[Event], c: &Ctx, tail: bool) {
    // Everything but the user's own messages and errors is agent work.
    let ci = Ctx {
        w: c.w.saturating_sub(IND),
        ..*c
    };
    let mut i = 0;
    while i < evs.len() {
        match evs[i].kind {
            EventKind::AgentText => {
                let mut text = String::new();
                let j = i;
                while i < evs.len() && evs[i].kind == EventKind::AgentText {
                    // Whole messages (two turns, a steer) stay apart; chunks run together.
                    if i > j && rip_proto::is_whole(&evs[i].payload) {
                        text.push_str("\n\n");
                    }
                    text.push_str(evs[i].payload["text"].as_str().unwrap_or_default());
                    i += 1;
                }
                thoughts(out, last, c, evs[j].seq, evs[i - 1].seq);
                sep(out, last, Blk::Agent);
                let from = out.len();
                out.extend(md::render(&text, ci.w));
                indent(out, from);
            }
            EventKind::ToolCall | EventKind::ToolResult | EventKind::Task => {
                let j = i + evs[i..]
                    .iter()
                    .take_while(|e| {
                        matches!(
                            e.kind,
                            EventKind::ToolCall
                                | EventKind::ToolResult
                                | EventKind::Task
                                | EventKind::StateChanged
                        )
                    })
                    .count();
                thoughts(out, last, c, evs[i].seq, evs[j - 1].seq);
                let from = out.len();
                // The last group still grows, an approval request after it or not.
                let growing = tail
                    && evs[j..].iter().all(|e| {
                        matches!(e.kind, EventKind::ApprovalRequest | EventKind::StateChanged)
                    });
                group(out, last, &evs[i..j], &ci, growing);
                // What a tool returned as a picture (a screenshot) is shown whether the group is
                // folded or not.
                for (path, name) in evs[i..j].iter().flat_map(super::image::files) {
                    out.extend(super::image::block(&path, &name, ci.w));
                }
                indent(out, from);
                for e in &evs[i..j] {
                    worked(out, last, e, c);
                }
                i = j;
            }
            EventKind::StateChanged => {
                worked(out, last, &evs[i], c);
                i += 1;
            }
            EventKind::ApprovalRequest => {
                thoughts(out, last, c, evs[i].seq, evs[i].seq);
                let from = out.len();
                approval(out, last, &evs[i], &ci);
                indent(out, from);
                i += 1;
            }
            kind => {
                thoughts(out, last, c, evs[i].seq, evs[i].seq);
                let from = out.len();
                let wide = matches!(kind, EventKind::UserMsg | EventKind::Error);
                event(out, last, &evs[i], if wide { c.w } else { ci.w });
                if !wide {
                    indent(out, from);
                }
                i += 1;
            }
        }
    }
}

/// `12s`, `2m05s`, `1h02m`.
pub(crate) fn duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

/// `Bash: cargo test` as the status line says it: `Running cargo test`.
fn doing(detail: &str) -> String {
    let detail = detail.replace('\n', " ");
    let (tool, arg) = detail.split_once(": ").unwrap_or((&detail, ""));
    let verb = match tool {
        "Bash" => "Running",
        "Read" => "Reading",
        "Edit" | "MultiEdit" | "Write" => "Editing",
        "Grep" | "Glob" | "LS" => "Searching",
        "WebFetch" => "Fetching",
        "WebSearch" => "Searching the web",
        t => t,
    };
    if arg.is_empty() {
        verb.into()
    } else {
        format!("{verb} {arg}")
    }
}

impl App {
    pub(super) fn spinner(&self) -> &'static str {
        icons::spinner(self.tick)
    }

    /// The agent is working on this thread (or the user just sent it something).
    pub(super) fn working(&self, id: &str) -> bool {
        self.sent.contains_key(id)
            || self
                .threads
                .iter()
                .any(|t| t.id == id && t.state == State::Running)
    }

    /// Something on the screen counts time or turns: the clock must tick.
    pub(super) fn spinning(&self) -> bool {
        let running = || self.threads.iter().any(|t| t.state == State::Running);
        match (&self.overlay, self.screen) {
            (Some(super::Overlay::Picker(_)), _) | (None, Screen::Home) => running(),
            (Some(_), _) => false,
            (None, Screen::Thread) => {
                self.current.as_deref().is_some_and(|id| self.working(id))
                    || self.agents_running() > 0
            }
        }
    }

    /// What the agent does this moment, in a few words (`Running cargo test`, `Responding`,
    /// `Thinking`, `Waiting for response`): the status line above the prompt and the Rex status
    /// both say this.
    pub(super) fn doing_now(&self, id: &str) -> String {
        let act = self.act.get(id);
        match act.map(|a| (a.status.as_str(), a.detail.as_deref())) {
            Some(("tool", detail)) => doing(detail.unwrap_or("tool")),
            Some(("writing", _)) => "Responding".into(),
            Some(("compacting", _)) => "Compacting".into(),
            Some(("retrying", detail)) => match detail {
                Some(d) => format!("Retrying ({d})"),
                None => "Retrying".into(),
            },
            Some(("approval", _)) => "Waiting for approval".into(),
            None if self.sent.contains_key(id) => "Waiting for response".into(),
            _ => "Thinking".into(),
        }
    }

    /// The tokens the turn has added to the context so far (ripd reports the context per message
    /// of the agent, the sums only when a turn ends): `None` until there is something to show.
    fn turn_tokens(&self, id: &str) -> Option<u64> {
        let base = (*self.turn_base.get(id)?)?;
        let now = self.usage.get(id)?.context_used;
        Some(now.saturating_sub(base)).filter(|n| *n > 0)
    }

    /// `⠸ Thinking… 7.9s` left, `1m20s ⇣12.3k [stop]` right: the row above the prompt while a turn
    /// runs. The second value says the row ends in a `[stop]` button (clickable: `Hit::Stop`).
    pub(super) fn activity_line(&self, w: usize) -> Option<(Line<'static>, bool)> {
        let id = self.current.as_ref()?;
        let waiting = self
            .cur()
            .is_some_and(|t| t.state == State::AwaitingApproval)
            && !self.sent.contains_key(id);
        // The card (approval or question) is the one signal that something waits.
        if waiting {
            return None;
        }
        if !self.working(id) {
            return None;
        }
        let act = self.act.get(id);
        let label = format!("{}…", self.doing_now(id));
        let since = act
            .map(|a| a.start)
            .or_else(|| self.sent.get(id).map(|s| s.at));
        // How long this thinking has gone on, when we saw it begin; a narrow screen has no room.
        let phase = self
            .live
            .get(id)
            .and_then(|l| l.since)
            .filter(|_| label == "Thinking…" && w >= 60)
            .map_or(String::new(), |s| {
                format!(" {:.1}s", s.elapsed().as_secs_f32())
            });
        let time = since.map_or(String::new(), |s| format!("{} ", duration(s.elapsed())));
        let tokens = self.turn_tokens(id).map_or(String::new(), |n| {
            format!("{} {} ", icon(Icon::Tokens), fmt_tokens_short(n))
        });
        let right = format!("{time}{tokens}[stop]");
        let left_room = w.saturating_sub(2 + right.width() + 1);
        let label = clip(&label, left_room);
        let phase = if label.width() + phase.width() <= left_room {
            phase
        } else {
            String::new()
        };
        let used = 2 + label.width() + phase.width();
        let gap = w.saturating_sub(used + right.width());
        let stop = if self.hover == Some(Hit::Stop) {
            th::ERROR.fg().bold()
        } else {
            th::MUTED.fg().bold()
        };
        // The command or file of a tool in its own colour, the verb muted.
        let tool = act.is_some_and(|a| a.status == "tool");
        let (verb, arg) = match label.split_once(' ') {
            Some((v, a)) if tool => (format!("{v} "), a.to_string()),
            _ => (label.clone(), String::new()),
        };
        Some((
            Line::from(vec![
                Span::styled(format!("{} ", self.spinner()), th::ACCENT.fg().bold()),
                Span::styled(verb, th::SECONDARY.fg()),
                Span::styled(arg, th::PATH.fg()),
                Span::styled(phase, th::MUTED.fg()),
                Span::raw(" ".repeat(gap)),
                Span::styled(format!("{time}{tokens}"), th::MUTED.fg()),
                Span::styled("[stop]", stop),
            ]),
            true,
        ))
    }

    /// The `h` lines of the transcript that are in view, `scroll` lines up from the bottom.
    pub(super) fn chat_lines(&mut self, w: usize, h: usize) -> Vec<Line<'static>> {
        self.chat_rows(w, h, None).0
    }

    /// `chat_lines`, and the plain text of the rows `want.0..=want.1` of the whole transcript
    /// (a selection, which may reach beyond the view).
    pub(super) fn chat_rows(
        &mut self,
        w: usize,
        h: usize,
        want: Option<(usize, usize)>,
    ) -> (Vec<Line<'static>>, Vec<String>) {
        let Some(id) = self.current.clone() else {
            return (vec![], vec![]);
        };
        let chosen = self.chosen().map(|e| e.seq);
        let evs = self.events.get(&id).map_or(&[][..], Vec::as_slice);
        // The thinking so far is kept against the event that will come after it (the next `seq`),
        // so it is still there when that event is stored and ripd's stream is dropped.
        let thought = self.live.get(&id).and_then(Live::thought);
        // What is drawn afresh each time: the approvals still pending and everything after them,
        // and the last message (more of it may follow in the same run of events).
        // An approval just answered stays too until its outcome is known (the result of the tool
        // comes after it).
        let unsettled = || {
            let from = evs
                .iter()
                .rposition(|e| {
                    matches!(
                        e.kind,
                        EventKind::UserMsg | EventKind::AgentText | EventKind::Error
                    )
                })
                .map_or(0, |i| i + 1);
            evs[from..]
                .iter()
                .position(|e| e.kind == EventKind::ApprovalRequest && outcome(evs, e).is_none())
                .map(|i| from + i)
        };
        let approval = pending_approvals(evs)
            .first()
            .map(|e| e.seq as usize - 1)
            .or_else(unsettled);
        let mut cut = approval.unwrap_or(evs.len());
        let tool = |e: &Event| {
            matches!(
                e.kind,
                EventKind::ToolCall | EventKind::ToolResult | EventKind::Task
            )
        };
        // A group of tool calls at the end may still grow: it is drawn afresh too (an approval
        // ends it).
        let ends_in_tools = evs[..cut]
            .iter()
            .rev()
            .find(|e| e.kind != EventKind::StateChanged)
            .is_some_and(tool);
        if ends_in_tools {
            while cut > 0 && (tool(&evs[cut - 1]) || evs[cut - 1].kind == EventKind::StateChanged) {
                cut -= 1;
            }
        }
        while cut > 0 && evs[cut - 1].kind == EventKind::AgentText {
            cut -= 1;
        }
        let subs = tools::subs(evs);
        let now = self.ripd_now();
        // Elapsed times of subagents that run are in the cached lines too: they go stale each second.
        let sig = (
            self.tools_open,
            self.groups_open.get(&id).map_or(0, HashSet::len),
            subs.events,
            if subs.running > 0 { now / 1000 } else { 0 },
            // The styles are in the lines.
            th::theme() as u8,
            th::mode() as u8,
            // A rendered diagram replaces its code.
            super::image::generation(),
        );
        let cache = self.chat.entry(id.clone()).or_default();
        if let Some(d) = thought {
            cache.thoughts.retain(|(at, _)| *at <= evs.len() as u64);
            cache.thoughts.push((evs.len() as u64 + 1, d));
        }
        let resized = cache.w != w;
        if resized || cache.n > cut || cache.sig != sig {
            *cache = Cache {
                w,
                sig,
                thoughts: std::mem::take(&mut cache.thoughts),
                ..Default::default()
            };
        }
        let marks = cache.thoughts.clone();
        let busy = self.sent.contains_key(&id)
            || self
                .threads
                .iter()
                .any(|t| t.id == id && t.state == State::Running);
        let live = self
            .act
            .get(&id)
            .filter(|a| a.status == "tool")
            .and_then(|a| a.detail.as_deref())
            .filter(|_| busy);
        let none = HashSet::new();
        let gmarks = RefCell::new(vec![]);
        let ctx = Ctx {
            w,
            all: evs,
            thoughts: &marks,
            chosen,
            open: self.tools_open,
            subs: &subs,
            now,
            live,
            tick: self.tick,
            busy,
            waiting: self.act.get(&id).is_some_and(|a| a.status == "approval")
                || !pending_approvals(evs).is_empty(),
            unfolded: self.groups_open.get(&id).unwrap_or(&none),
            marks: &gmarks,
        };
        run(
            &mut cache.lines,
            &mut cache.last,
            &evs[cache.n..cut],
            &Ctx {
                chosen: None,
                live: None,
                ..ctx
            },
            false,
        );
        cache.marks.extend(gmarks.take());
        cache.n = cut;
        let mut tail = vec![];
        let mut last = cache.last;
        run(&mut tail, &mut last, &evs[cut..], &ctx, true);
        if let Some(s) = self.sent.get(&id) {
            sep(&mut tail, &mut last, Blk::User);
            user_block(&mut tail, &s.text, &s.chips, w, false, clock(local_ms()));
        }
        if let Some(l) = self.live.get(&id) {
            let from = tail.len();
            if let Some(d) = l.thought().filter(|_| l.since.is_none()) {
                sep(&mut tail, &mut last, Blk::Note);
                tail.push(thought_line(d));
            }
            if !l.text.trim().is_empty() {
                sep(&mut tail, &mut last, Blk::Agent);
                tail.extend(md::render(&l.text, w.saturating_sub(IND)));
            } else if !l.think.trim().is_empty() {
                // The last words of what it thinks, dim, behind a thin bar.
                sep(&mut tail, &mut last, Blk::Note);
                let words: String = l.think.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut rows = vec![];
                wrap(
                    &mut rows,
                    &words,
                    w.saturating_sub(IND + 2).max(1),
                    Style::new(),
                    "",
                );
                let skip = rows.len().saturating_sub(3);
                for r in rows.into_iter().skip(skip) {
                    tail.push(Line::from(vec![
                        Span::styled(
                            format!("{} ", icon(Icon::Rail)),
                            th::ACCENT.recede(0.55).fg(),
                        ),
                        Span::styled(r.to_string(), th::MUTED.fg().italic()),
                    ]));
                }
            }
            indent(&mut tail, from);
        }
        if cache.lines.is_empty() && tail.is_empty() {
            tail.push(Line::styled(" no messages yet", th::MUTED.fg()));
        }
        let base = cache.lines.len();
        let total = base + tail.len();
        self.view_h = h;
        self.turns = super::viewer::turn_rows(cache.lines.iter().chain(tail.iter()));
        self.group_rows = cache
            .marks
            .iter()
            .copied()
            .chain(gmarks.take().into_iter().map(|(l, s)| (l + base, s)))
            .collect();
        // History being read stays put: what arrives at the bottom moves the offset along (not
        // when the width changed, where the counts are not comparable).
        if self.scroll > 0 && !resized && self.anchor.0 == id {
            self.scroll += total.saturating_sub(self.anchor.1);
        }
        self.anchor = (id, total);
        self.scroll = self.scroll.min(total.saturating_sub(h));
        if self.scroll == 0 {
            self.bottom = total;
        }
        let end = total - self.scroll;
        let pick = |i: usize| {
            if i < base {
                cache.lines[i].clone()
            } else {
                tail[i - base].clone()
            }
        };
        let rows = want.map_or(vec![], |(a, b)| {
            (a..=b.min(total.saturating_sub(1)))
                .map(|i| super::select::row_text(&pick(i)))
                .collect()
        });
        ((end.saturating_sub(h)..end).map(pick).collect(), rows)
    }
}
