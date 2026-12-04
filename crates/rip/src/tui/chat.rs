//! The transcript of the open thread and its work indicator. Stored events become lines once per
//! width (cached); what is not stored yet (the message just sent, text streaming in) is drawn on
//! top of them, so a stored message replaces its live copy without a flicker or a duplicate.

use super::{
    App, Screen, md,
    tools::{self, Status, Subs, is_agent_call},
    ui::{approval_what, brief, clip, flat, options, wrap},
};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use rip_proto::{Event, EventKind, State, pending_approvals};
use serde_json::Value;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

pub(super) const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const USER_BG: Color = Color::Indexed(236);
const ERROR_BG: Color = Color::Indexed(52);

/// What ripd streams for the open thread and has not stored (yet): the text of the message being
/// written and the tail of the thinking.
#[derive(Default)]
pub(super) struct Live {
    pub text: String,
    pub think: String,
}

impl Live {
    pub(super) fn push(&mut self, kind: &str, text: &str) {
        match kind {
            "text" => {
                self.think.clear();
                self.text.push_str(text);
            }
            "thinking" => {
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
    sig: (bool, usize, i64),
    /// Events turned into `lines` so far.
    pub(super) n: usize,
    lines: Vec<Line<'static>>,
    last: Blk,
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

/// The user's message: a colour bar on the left, the text on a slightly lighter row, attachments
/// as chips under it.
fn user_block(out: &mut Vec<Line<'static>>, text: &str, chips: &[String], w: usize, steer: bool) {
    // A steering message (it cut the turn short) has a magenta bar and a `↪` in front.
    let bar = Style::new()
        .fg(if steer { Color::Magenta } else { Color::Cyan })
        .bg(USER_BG);
    let body = Style::new().fg(Color::White).bg(USER_BG);
    let mut rows = vec![];
    wrap(
        &mut rows,
        text,
        w.saturating_sub(2).max(1),
        Style::new(),
        if steer { "↪ " } else { "" },
    );
    let mut chip_rows: Vec<String> = vec![];
    for c in chips {
        match chip_rows.last_mut() {
            Some(r) if r.width() + 1 + c.width() + 2 <= w => {
                r.push(' ');
                r.push_str(c);
            }
            _ => chip_rows.push(c.clone()),
        }
    }
    for r in rows {
        out.push(padded(
            vec![Span::styled("▌ ", bar), Span::styled(r.to_string(), body)],
            w,
            body,
        ));
    }
    for r in chip_rows {
        let chip = Style::new().fg(Color::Magenta).bg(USER_BG);
        out.push(padded(
            vec![
                Span::styled("▌ ", bar),
                Span::styled(clip(&r, w.saturating_sub(2)), chip),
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
struct Ctx<'a> {
    w: usize,
    chosen: Option<u64>,
    /// Tool groups and subagent blocks shown in full (`ctrl+t`).
    open: bool,
    subs: &'a Subs,
    /// ripd's clock, for the age of a running subagent.
    now: i64,
    /// What the agent is doing this moment (`Bash: cargo test`), for the group still being written.
    live: Option<&'a str>,
}

/// One stored event (`AgentText` runs are glued by the caller).
fn event(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, w: usize, chosen: Option<u64>) {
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
            );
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
                Span::styled("⏺ ", Style::new().fg(Color::Yellow).dim()),
                Span::styled(format!("{name}  "), Style::new().bold().dim()),
                Span::styled(clip(&arg, w.saturating_sub(head)), Style::new().dark_gray()),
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
                ("  ✕ ", Style::new().fg(Color::Red).dim())
            } else {
                ("  ↳ ", Style::new().dark_gray())
            };
            out.push(Line::from(vec![
                Span::styled(glyph, st),
                Span::styled(clip(first, room), st),
                Span::styled(tail, Style::new().dark_gray().dim()),
            ]));
        }
        EventKind::Error => {
            sep(out, last, Blk::Note);
            let mut rows = vec![];
            wrap(
                &mut rows,
                &flat(&p["message"]),
                w.saturating_sub(2).max(1),
                Style::new(),
                "",
            );
            let st = Style::new().fg(Color::Indexed(210)).bg(ERROR_BG);
            for (i, r) in rows.iter().enumerate() {
                let lead = if i == 0 { "✕ " } else { "  " };
                out.push(padded(vec![Span::styled(format!("{lead}{r}"), st)], w, st));
            }
        }
        EventKind::Info => {
            sep(out, last, Blk::Note);
            wrap(
                out,
                &flat(&p["message"]),
                w,
                Style::new().dark_gray().italic(),
                "",
            );
        }
        EventKind::ApprovalRequest => {
            sep(out, last, Blk::Note);
            let what = approval_what(p);
            if Some(ev.seq) == chosen {
                let hl = Style::new().fg(Color::Black).bg(Color::Yellow).bold();
                for row in [
                    format!(" APPROVAL NEEDED: {what}"),
                    format!(" {}  (a allow, d deny)", options(&p["options"])),
                ] {
                    out.push(padded(vec![Span::styled(clip(&row, w), hl)], w, hl));
                }
            } else {
                out.push(Line::styled(
                    clip(&format!("  ? {what}"), w),
                    Style::new().fg(Color::Yellow).dim(),
                ));
            }
        }
        EventKind::StateChanged | EventKind::Task => {}
    }
}

/// `⧉ Count files · running · 5 tools · 32s`, the description cut to what the rest leaves.
fn sub_line(s: &tools::Sub, w: usize, now: i64) -> Line<'static> {
    let (label, color) = match s.status() {
        Status::Running => ("running", Color::Cyan),
        Status::Done => ("done", Color::Green),
        Status::Failed => ("failed", Color::Red),
        Status::Stopped => ("stopped", Color::DarkGray),
    };
    let n = s.tools();
    let rest = format!(
        " · {label} · {n} tool{} · {}",
        if n == 1 { "" } else { "s" },
        duration(Duration::from_secs(s.secs(now)))
    );
    let desc = clip(&s.desc, w.saturating_sub(2 + rest.width()).max(4));
    let st = Style::new().fg(color);
    let rest_st = if s.status() == Status::Done {
        st.dim()
    } else {
        st
    };
    Line::from(vec![
        Span::styled("⧉ ", st),
        Span::styled(desc, Style::new().fg(color).bold()),
        Span::styled(rest, rest_st),
    ])
}

/// A run of tool calls and results between messages: collapsed to one summary line and a line per
/// subagent, or (`ctrl+t`) every call and result in order with the subagents' tools under them.
fn group(out: &mut Vec<Line<'static>>, last: &mut Blk, evs: &[Event], c: &Ctx, growing: bool) {
    let regular = |e: &Event| {
        e.kind == EventKind::ToolCall && e.payload["parent"].is_null() && !is_agent_call(&e.payload)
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
    if c.open {
        for e in evs {
            if let Some(s) = home(e) {
                out.push(sub_line(s, c.w, c.now));
                for ch in &s.children {
                    let (glyph, st) = if ch.failed {
                        ("  ✕ ", Style::new().fg(Color::Red).dim())
                    } else {
                        ("  ⏺ ", Style::new().fg(Color::Yellow).dim())
                    };
                    let text = clip(&ch.text, c.w.saturating_sub(4));
                    out.push(Line::from(vec![
                        Span::styled(glyph, st),
                        Span::styled(text, Style::new().dark_gray()),
                    ]));
                }
            } else if regular(e)
                || (e.kind == EventKind::ToolResult
                    && e.payload["parent"].is_null()
                    && e.payload["id"]
                        .as_str()
                        .is_none_or(|id| !c.subs.by_id.contains_key(id)))
            {
                event(out, last, e, c.w, c.chosen);
            }
        }
        return;
    }
    if !names.is_empty() {
        let mut counts: Vec<(&str, usize)> = vec![];
        for n in &names {
            match counts.iter_mut().find(|(k, _)| k == n) {
                Some((_, v)) => *v += 1,
                None => counts.push((n, 1)),
            }
        }
        counts.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
        let n = names.len();
        let mut spans = vec![
            Span::styled("⏺ ", Style::new().fg(Color::Yellow).dim()),
            Span::styled(
                format!("{n} tool{}", if n == 1 { "" } else { "s" }),
                Style::new().bold().dim(),
            ),
        ];
        if failed > 0 {
            spans.push(Span::styled(
                format!(" · {failed} failed"),
                Style::new().fg(Color::Red),
            ));
        }
        let detail = match c.live.filter(|_| growing) {
            Some(now) => format!("now: {}", now.replacen(": ", " ", 1)),
            None => counts
                .iter()
                .map(|(k, v)| {
                    if *v > 1 {
                        format!("{k} ×{v}")
                    } else {
                        k.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" · "),
        };
        let used: usize = spans.iter().map(Span::width).sum::<usize>() + 3;
        let hint = "   ctrl+t";
        let room = c.w.saturating_sub(used);
        let (detail, hint) = if detail.width() + hint.width() <= room {
            (detail, hint)
        } else {
            (clip(&detail, room), "")
        };
        spans.push(Span::styled(
            format!(" · {detail}"),
            Style::new().dark_gray(),
        ));
        spans.push(Span::styled(hint, Style::new().dark_gray().dim()));
        out.push(Line::from(spans));
    }
    out.extend(subs.into_iter().map(|s| sub_line(s, c.w, c.now)));
}

/// Stored events in order; consecutive `AgentText`s (old threads stored one per chunk) are one
/// message, and the tool calls between messages are one group. `tail`: the slice ends where the
/// transcript does, so its last group may still be growing.
fn run(out: &mut Vec<Line<'static>>, last: &mut Blk, evs: &[Event], c: &Ctx, tail: bool) {
    let mut i = 0;
    while i < evs.len() {
        match evs[i].kind {
            EventKind::AgentText => {
                let mut text = String::new();
                while i < evs.len() && evs[i].kind == EventKind::AgentText {
                    text.push_str(evs[i].payload["text"].as_str().unwrap_or_default());
                    i += 1;
                }
                sep(out, last, Blk::Agent);
                out.extend(md::render(&text, c.w));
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
                group(out, last, &evs[i..j], c, tail && j == evs.len());
                i = j;
            }
            _ => {
                event(out, last, &evs[i], c.w, c.chosen);
                i += 1;
            }
        }
    }
}

/// `12s`, `2m05s`, `1h02m`.
pub(super) fn duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

impl App {
    pub(super) fn spinner(&self) -> &'static str {
        SPIN[self.tick as usize % SPIN.len()]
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

    /// `⠋ thinking · 12s`, `⠋ Bash: cargo test · 48s`: the row above the prompt while a turn runs.
    pub(super) fn activity_line(&self, w: usize) -> Option<Line<'static>> {
        let id = self.current.as_ref()?;
        let waiting = self
            .cur()
            .is_some_and(|t| t.state == State::AwaitingApproval)
            && !self.sent.contains_key(id);
        if waiting {
            return Some(Line::styled(
                format!(" ◆ {}", clip("waiting for approval", w.saturating_sub(3))),
                Style::new().fg(Color::Yellow),
            ));
        }
        if !self.working(id) {
            return None;
        }
        let act = self.act.get(id);
        let label = match act.map(|a| (a.status.as_str(), a.detail.as_deref())) {
            Some(("tool", detail)) => detail.unwrap_or("tool").replace('\n', " "),
            Some(("writing", _)) => "writing".into(),
            Some(("approval", _)) => "waiting for approval".into(),
            _ => "thinking".into(),
        };
        let since = act
            .map(|a| a.start)
            .or_else(|| self.sent.get(id).map(|s| s.at));
        let time = since.map_or(String::new(), |s| format!(" · {}", duration(s.elapsed())));
        let room = w.saturating_sub(3 + time.width());
        Some(Line::from(vec![
            Span::styled(
                format!(" {} ", self.spinner()),
                Style::new().fg(Color::Cyan).bold(),
            ),
            Span::styled(clip(&label, room), Style::new().fg(Color::Cyan)),
            Span::styled(time, Style::new().dark_gray()),
        ]))
    }

    /// The `h` lines of the transcript that are in view, `scroll` lines up from the bottom.
    pub(super) fn chat_lines(&mut self, w: usize, h: usize) -> Vec<Line<'static>> {
        let Some(id) = self.current.clone() else {
            return vec![];
        };
        let chosen = self.chosen().map(|e| e.seq);
        let evs = self.events.get(&id).map_or(&[][..], Vec::as_slice);
        // What is drawn afresh each time: the approvals still pending and everything after them,
        // and the last message (more of it may follow in the same run of events).
        let approval = pending_approvals(evs).first().map(|e| e.seq as usize - 1);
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
        if approval.is_none() && ends_in_tools {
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
            subs.events,
            if subs.running > 0 { now / 1000 } else { 0 },
        );
        let cache = self.chat.entry(id.clone()).or_default();
        let resized = cache.w != w;
        if resized || cache.n > cut || cache.sig != sig {
            *cache = Cache {
                w,
                sig,
                ..Default::default()
            };
        }
        let live = self
            .act
            .get(&id)
            .filter(|a| a.status == "tool")
            .and_then(|a| a.detail.as_deref())
            .filter(|_| {
                self.sent.contains_key(&id)
                    || self
                        .threads
                        .iter()
                        .any(|t| t.id == id && t.state == State::Running)
            });
        let ctx = Ctx {
            w,
            chosen,
            open: self.tools_open,
            subs: &subs,
            now,
            live,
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
        cache.n = cut;
        let mut tail = vec![];
        let mut last = cache.last;
        run(&mut tail, &mut last, &evs[cut..], &ctx, true);
        if let Some(s) = self.sent.get(&id) {
            sep(&mut tail, &mut last, Blk::User);
            user_block(&mut tail, &s.text, &s.chips, w, false);
        }
        if let Some(l) = self.live.get(&id) {
            if !l.text.trim().is_empty() {
                sep(&mut tail, &mut last, Blk::Agent);
                tail.extend(md::render(&l.text, w));
            } else if !l.think.trim().is_empty() {
                sep(&mut tail, &mut last, Blk::Note);
                let hint: String = l.think.split_whitespace().collect::<Vec<_>>().join(" ");
                let keep = w.saturating_sub(12);
                let skip = hint.chars().count().saturating_sub(keep);
                let hint: String = hint.chars().skip(skip).collect();
                let dots = if skip > 0 { "…" } else { "" };
                tail.push(Line::styled(
                    clip(&format!("thinking… {dots}{hint}"), w),
                    Style::new().dark_gray().italic(),
                ));
            }
        }
        if cache.lines.is_empty() && tail.is_empty() {
            tail.push(Line::styled(" no messages yet", Style::new().dark_gray()));
        }
        let base = cache.lines.len();
        let total = base + tail.len();
        self.view_h = h;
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
        (end.saturating_sub(h)..end)
            .map(|i| {
                if i < base {
                    cache.lines[i].clone()
                } else {
                    tail[i - base].clone()
                }
            })
            .collect()
    }
}
