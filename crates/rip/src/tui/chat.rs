//! The transcript of the open thread and its work indicator. Stored events become lines once per
//! width (cached); what is not stored yet (the message just sent, text streaming in) is drawn on
//! top of them, so a stored message replaces its live copy without a flicker or a duplicate.

use super::{
    App, Screen,
    blocks::{self, Delivery, REPORTS_KEY, REPORTS_MAX, THOUGHT_KEY, Thought},
    cards::{self, CARD_KEY, Card, Run},
    edits::{self, EDIT_KEY, Edit},
    icons::{self, Icon, icon},
    layout::{band_line, spinner_span},
    md,
    status::TurnStat,
    theme as th,
    tools::{self, Status, Subs, is_agent_call, summary_in},
    ui::{approval_what, brief, clip, error_text, flat, fold, wrap},
};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use rip_proto::{Event, EventKind, State, pending_approvals};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

/// What opens a line a click shows the output of: a tool call (opened), a subagent.
fn call_mark() -> String {
    format!("{} ", icon(Icon::Tool))
}
fn sub_mark() -> String {
    format!("{} ", icon(Icon::Subagent))
}
/// The most of a thought that is kept to be opened (bytes).
const STORY: usize = 12_000;

/// What ripd streams for the open thread and has not stored (yet): the text of the message being
/// written and the tail of the thinking.
#[derive(Default)]
pub(super) struct Live {
    pub text: String,
    pub think: String,
    /// What of the thinking was seen, bounded: the body of the `Thought` band when it is opened.
    pub story: String,
    /// When the thinking that is going on began; `None` once something else follows it.
    since: Option<Instant>,
    /// Time spent thinking so far, not counting what is going on now.
    pub(super) spent: Duration,
}

impl Live {
    /// How long the agent has thought so far (ripd stores no thinking, so this is the only record
    /// of it).
    fn thought(&self) -> Option<Duration> {
        let d = self.spent + self.since.map_or(Duration::ZERO, |s| s.elapsed());
        (!d.is_zero()).then_some(d)
    }

    /// `Thought` as the band shows it: how long and what was seen, for the event `at`.
    fn thought_at(&self, at: u64) -> Option<Thought> {
        self.thought().map(|dur| Thought {
            at,
            dur,
            text: self.story.clone(),
        })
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
                self.story.push_str(text);
                let cut = self.story.len().saturating_sub(STORY);
                if cut > 0 {
                    let at = (cut..)
                        .find(|i| self.story.is_char_boundary(*i))
                        .unwrap_or(0);
                    self.story.drain(..at);
                }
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
    sig: (
        bool,
        usize,
        usize,
        i64,
        u8,
        u8,
        u64,
        usize,
        Option<u64>,
        u64,
    ),
    /// Events turned into `lines` so far.
    pub(super) n: usize,
    lines: Vec<Line<'static>>,
    /// Where the blocks of `lines` that a click folds or copies start.
    marks: Marks,
    last: Blk,
    /// The thinking, against the event it came before; kept when the lines are redone.
    thoughts: Vec<Thought>,
}

/// Where things are in the rows built so far (rows of the whole transcript, once added to the base
/// of the cache).
#[derive(Default, Clone)]
pub(super) struct Marks {
    /// A tool group or a thought: (row of its band, its fold key: the seq of the group's first
    /// event, or `THOUGHT_KEY | at`).
    pub folds: Vec<(usize, u64)>,
    /// The first text row of each message of the user.
    pub users: Vec<usize>,
    /// The first text row of each message, the user's and the agent's.
    pub msgs: Vec<usize>,
    /// The header row of each code block and the code (`[Copy]` copies it).
    pub copies: Vec<(usize, String)>,
    /// The command cards.
    pub cards: Vec<CardRow>,
    /// The rows of a thread's report whose `[open]` goes to that thread: (row, the thread's id).
    pub threads: Vec<(usize, String)>,
    /// What a click selects: (first row, rows) of each message, band, tool line, card and thought.
    pub exts: Vec<(usize, usize)>,
}

/// A command card in the rows: where it is, and its job's Rex block (what `[open]` shows) while it
/// runs or can still be shown.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct CardRow {
    pub row: usize,
    pub n: usize,
    pub block: Option<String>,
    pub running: bool,
    /// The address its button opens.
    pub url: Option<String>,
}

impl Marks {
    /// `self` plus `later`, whose rows begin `by` rows further down.
    fn add(&mut self, later: Marks, by: usize) {
        self.folds
            .extend(later.folds.into_iter().map(|(l, k)| (l + by, k)));
        self.users.extend(later.users.into_iter().map(|l| l + by));
        self.msgs.extend(later.msgs.into_iter().map(|l| l + by));
        self.copies
            .extend(later.copies.into_iter().map(|(l, t)| (l + by, t)));
        self.cards.extend(later.cards.into_iter().map(|c| CardRow {
            row: c.row + by,
            ..c
        }));
        self.threads
            .extend(later.threads.into_iter().map(|(l, t)| (l + by, t)));
        self.exts
            .extend(later.exts.into_iter().map(|(l, n)| (l + by, n)));
    }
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

/// The local calendar day of a unix-ms timestamp, as a number that grows by one each day.
pub(super) fn local_day(ts: i64) -> Option<i64> {
    let t = (ts / 1000) as libc::time_t;
    // SAFETY: `localtime_r` only writes into the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    Some((t + tm.tm_gmtoff).div_euclid(86_400))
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
    thoughts: &'a [Thought],
    /// What this TUI answered to the requests of the thread (`seq` to allowed): known before the
    /// log says anything.
    decided: &'a HashMap<u64, bool>,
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
    /// Where the bands, messages and code blocks put their rows: a click or a jump finds them here.
    marks: &'a RefCell<Marks>,
    /// The steer the agent has not taken yet (its message's `seq`).
    steer: Option<u64>,
    /// What the turns the TUI saw used, by the message that began each, and the model to name for
    /// the ones it did not see.
    stats: &'a HashMap<u64, TurnStat>,
    model: Option<&'a str>,
    /// A card for each shell command (by call id), and the block of the job in the drawer.
    cards: &'a HashMap<String, Card>,
    shown: Option<&'a str>,
}

/// What ripd stores when the person stopped the turn (`Info`, whatever the agent).
fn is_stop(e: &Event) -> bool {
    e.kind == EventKind::Info && e.payload["message"] == "interrupted"
}

/// Where a stopped turn ends: not muted, so a cut answer is not taken for a finished one.
const STOPPED: &str = "Stopped by you";

/// One stored event (`AgentText` runs are glued by the caller).
fn event(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, w: usize) {
    let p = &ev.payload;
    match ev.kind {
        // A message of the user is drawn by `user` (it needs to know whether it is delivered).
        EventKind::UserMsg => {}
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
        EventKind::Info if is_stop(ev) => {
            sep(out, last, Blk::Note);
            out.push(Line::styled(STOPPED, th::WARNING.fg()));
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

/// A request that is answered: `✓ Allowed  Bash rm -rf target` or `✕ Denied  ...` (a question:
/// answered, skipped), the command whole and wrapped under the first word. A request still waiting
/// is not drawn here: the card above the prompt is the one place it is asked, so the command
/// is not on the screen twice.
fn approval(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, c: &Ctx) {
    let waiting = pending_approvals(c.all).iter().any(|p| p.seq == ev.seq);
    if waiting && !c.decided.contains_key(&ev.seq) && outcome(c.all, ev).is_none() {
        return;
    }
    sep(out, last, Blk::Note);
    // An AskUserQuestion is a question: answered or skipped rather than allowed or denied. What this
    // TUI sent is known at once; else the log says (a tool that ran, ripd's own "Denied").
    let ask = ev.payload["questions"].is_array();
    let allowed = c
        .decided
        .get(&ev.seq)
        .copied()
        .or_else(|| outcome(c.all, ev));
    let (mark, word, role) = match (allowed, ask) {
        (Some(true), false) => (Icon::Check, "Allowed", th::OK),
        (Some(false), false) => (Icon::Cross, "Denied", th::ERROR),
        (Some(true), true) => (Icon::Check, "Answered", th::OK),
        (Some(false), true) => (Icon::Cross, "Skipped", th::ERROR),
        // Answered by someone else and the log says no more.
        (None, _) => (Icon::Approval, "Answered", th::MUTED),
    };
    let head = format!("{} {word}  ", icon(mark));
    let lead = head.width();
    let what = approval_what(&ev.payload);
    for (i, row) in fold(&what, c.w.saturating_sub(lead).max(1))
        .into_iter()
        .enumerate()
    {
        let first = if i == 0 {
            Span::styled(head.clone(), role.fg().bold())
        } else {
            Span::raw(" ".repeat(lead))
        };
        out.push(Line::from(vec![first, Span::styled(row, th::MUTED.fg())]));
    }
}

/// A tool call or subagent line (not a child of one, nor a message), under the indent agent work is
/// set in with: the click on it opens the full output of its turn. (The band of a tool group is a
/// fold, see `Marks`.)
pub(super) fn is_fold_line(l: &Line) -> bool {
    l.spans
        .iter()
        .find(|s| !s.content.trim().is_empty())
        .is_some_and(|s| {
            let c = s.content.as_ref();
            c == call_mark() || c == sub_mark()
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
    // The card of a shell command; its result is the card's output, not a row of its own.
    let card_of = |e: &Event| {
        c.cards
            .get(e.payload["id"].as_str()?)
            .filter(|_| e.kind == EventKind::ToolCall && regular(e))
    };
    let result_of_card = |e: &Event| {
        e.kind == EventKind::ToolResult
            && e.payload["id"]
                .as_str()
                .is_some_and(|id| c.cards.contains_key(id))
    };
    // The diff of each edit that went through, under its call.
    let edits = edits::build(evs);
    let edit_of = |e: &Event| {
        edits
            .get(e.payload["id"].as_str()?)
            .filter(|_| e.kind == EventKind::ToolCall && regular(e))
    };
    let result_of_edit = |e: &Event| {
        e.kind == EventKind::ToolResult
            && e.payload["id"]
                .as_str()
                .is_some_and(|id| edits.contains_key(id))
    };
    sep(out, last, Blk::Tool);
    let id = evs[0].seq;
    let open = c.open != c.unfolded.contains(&id);
    // The band and its row in `exts`: an open band is one block with what it opened.
    let mut band = None;
    if !names.is_empty() {
        let mut m = c.marks.borrow_mut();
        m.folds.push((out.len(), id));
        band = Some((out.len(), m.exts.len()));
        m.exts.push((out.len(), 1));
        drop(m);
        out.push(group_band(&names, evs, (failed, open, growing), c));
    }
    if open {
        for e in evs {
            let from = out.len();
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
                c.marks.borrow_mut().exts.push((from, out.len() - from));
            } else if let Some(card) = card_of(e) {
                out.push(Line::default());
                card_rows(out, e.seq, card, c);
            } else if let Some(ed) = edit_of(e) {
                out.push(Line::default());
                edit_rows(out, e.seq, ed, c);
            } else if result_of_card(e) || result_of_edit(e) {
            } else if regular(e)
                || (e.kind == EventKind::ToolResult
                    && e.payload["parent"].is_null()
                    && !asked(e)
                    && e.payload["id"]
                        .as_str()
                        .is_none_or(|id| !c.subs.by_id.contains_key(id)))
            {
                event(out, last, e, c.w);
                if out.len() > from {
                    c.marks.borrow_mut().exts.push((from, out.len() - from));
                }
            }
        }
        if let Some((row, i)) = band {
            c.marks.borrow_mut().exts[i].1 = out.len() - row;
        }
    } else {
        for s in subs {
            c.marks.borrow_mut().exts.push((out.len(), 1));
            out.push(sub_line(s, c.w, c.now));
        }
        // What runs, and what failed, stays in view under the band (a success is in its count),
        // and an edit shows what it changed, each a block apart, also once the turn is over.
        for e in evs {
            if let Some(card) = card_of(e).filter(|cd| cd.run != Run::Ok) {
                out.push(Line::default());
                card_rows(out, e.seq, card, c);
            } else if let Some(ed) = edit_of(e) {
                out.push(Line::default());
                edit_rows(out, e.seq, ed, c);
            }
        }
    }
}

/// An edit: its band is a fold of its own (`EDIT_KEY | seq`), the diff is under it.
fn edit_rows(out: &mut Vec<Line<'static>>, seq: u64, edit: &Edit, c: &Ctx) {
    let key = EDIT_KEY | seq;
    let rows = edits::render(edit, c.unfolded.contains(&key), c.open, c.w);
    let mut m = c.marks.borrow_mut();
    m.folds.push((out.len(), key));
    m.exts.push((out.len(), rows.len()));
    drop(m);
    out.extend(rows);
}

/// A command card: its band is a fold of its own (`CARD_KEY | seq`) and the click target of the
/// card; `[open]` is a button on it.
fn card_rows(out: &mut Vec<Line<'static>>, seq: u64, card: &Card, c: &Ctx) {
    let key = CARD_KEY | seq;
    let open = card.default_open(c.open) != c.unfolded.contains(&key);
    let shown = card.block.as_deref().map(|b| c.shown == Some(b));
    let rows = cards::render(card, open, shown, c.w, c.tick);
    let mut m = c.marks.borrow_mut();
    m.folds.push((out.len(), key));
    m.exts.push((out.len(), rows.len()));
    m.cards.push(CardRow {
        row: out.len(),
        n: rows.len(),
        block: card.block.clone(),
        running: card.run == Run::Running,
        url: card.url.clone(),
    });
    drop(m);
    out.extend(rows);
}

/// `› Exploring 5 files, 2 searches, ran 3 commands · 1 failed`, a band a click opens (`⌄`): the
/// sentence of what the group did, live while it runs (a spinner, the counts that grow, what the
/// agent does this moment).
// Ported from grok-build xai-grok-pager/src/scrollback/state/groups.rs (Apache-2.0): a verb run
// folded to one line with its counts, and `glyphs::chevron` for its state.
fn group_band(
    names: &[String],
    evs: &[Event],
    (failed, open, growing): (usize, bool, bool),
    c: &Ctx,
) -> Line<'static> {
    // A failure stays in view: the sentence gives way to it.
    let failure = if failed > 0 {
        format!(" · {failed} failed")
    } else {
        String::new()
    };
    // Something runs in the group: its sentence is in the present tense and it has a spinner. A call
    // that has no result yet counts as running too (it may wait for an approval).
    let unfinished = evs.iter().any(|e| {
        e.kind == EventKind::ToolCall
            && e.payload["parent"].is_null()
            && !is_agent_call(&e.payload)
            && e.payload["id"].as_str().is_some_and(|id| {
                !evs.iter()
                    .any(|r| r.kind == EventKind::ToolResult && r.payload["id"] == id)
            })
    });
    let running = growing && (c.live.is_some() || c.waiting || (c.busy && unfinished));
    // A command that runs has its own card with the spinner: the sentence stays what was done and
    // the band only says what is going on (`now: cargo clippy`).
    let carded = evs.iter().any(|e| {
        e.payload["id"]
            .as_str()
            .and_then(|id| c.cards.get(id))
            .is_some_and(|k| k.run == Run::Running)
    });
    let spin = running && !carded;
    let lead = if spin { 2 } else { 0 };
    // The band's own width: padding, the chevron and a blank.
    let room = c.w.saturating_sub(4 + lead + failure.width());
    let text = clip(&summary_in(names, spin), room);
    let (verb, rest) = text.split_once(' ').unwrap_or((&text, ""));
    let mut spans = vec![];
    if spin {
        spans.push(spinner_span(c.tick));
        spans.push(Span::raw(" "));
    }
    spans.extend([
        Span::styled(verb.to_string(), th::SECONDARY.fg()),
        Span::styled(format!(" {rest}"), th::SECONDARY.fg()),
        Span::styled(failure, th::ERROR.fg()),
    ]);
    // The group still being written says what the agent does this moment.
    let detail = if running && c.waiting {
        Some(" · Waiting for approval".to_string())
    } else {
        c.live.filter(|_| running).map(|now| {
            format!(
                " · now: {}",
                now.strip_prefix("Bash: ")
                    .unwrap_or(now)
                    .replacen(": ", " ", 1)
            )
        })
    };
    if let Some(d) = detail {
        let used: usize = spans.iter().map(Span::width).sum();
        let left = c.w.saturating_sub(4 + used);
        if left >= 12 {
            spans.push(Span::styled(clip(&d, left), th::MUTED.fg()));
        }
    }
    band_line(spans, c.w, 0, open)
}

/// A thought as a band (its click target is noted in `marks`), with its body when opened.
fn thought_rows(out: &mut Vec<Line<'static>>, t: &Thought, c: &Ctx) {
    let key = THOUGHT_KEY | t.at;
    let from = out.len();
    out.extend(blocks::thought(t, c.unfolded.contains(&key), c.w));
    let mut m = c.marks.borrow_mut();
    m.folds.push((from, key));
    m.exts.push((from, out.len() - from));
}

/// The thoughts that came before events `first..=end`.
fn thoughts(out: &mut Vec<Line<'static>>, last: &mut Blk, c: &Ctx, first: u64, end: u64) {
    for t in c.thoughts.iter().filter(|t| (first..=end).contains(&t.at)) {
        sep(out, last, Blk::Note);
        thought_rows(out, t, c);
    }
}

/// `opus-4.7 · 36s · 41 tok/s` after a turn that ended: from the message that started it to the
/// idle state. A turn the person stopped ends in the `Stopped by you` marker instead.
fn worked(out: &mut Vec<Line<'static>>, last: &mut Blk, e: &Event, c: &Ctx) {
    if e.kind != EventKind::StateChanged || e.payload["state"] != "idle" || e.ts <= 0 {
        return;
    }
    // The marker of a stopped turn (`event`) is its end.
    if c.all[..(e.seq as usize - 1).min(c.all.len())]
        .last()
        .is_some_and(is_stop)
    {
        return;
    }
    let start = c.all[..(e.seq as usize - 1).min(c.all.len())]
        .iter()
        .rev()
        .find(|u| u.kind == EventKind::UserMsg && u.payload["steer"] != true);
    let Some((u, secs)) = start
        .map(|u| (u, (e.ts - u.ts).max(0) / 1000))
        .filter(|(_, s)| *s >= 1)
    else {
        return;
    };
    let stat = c.stats.get(&u.seq);
    let model = stat
        .and_then(|s| s.model.as_deref())
        .or(c.model)
        .map(tools::short_model);
    sep(out, last, Blk::Note);
    out.push(blocks::turn_summary(
        model.as_deref(),
        secs as u64,
        stat.and_then(|s| s.tokens),
    ));
}

/// A message of the user: the block, and the pictures under it a few columns in.
fn user(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, c: &Ctx) {
    let p = &ev.payload;
    if rip_proto::orch::is_system_message(p["text"].as_str().unwrap_or_default()) {
        return system(out, last, ev, c);
    }
    sep(out, last, Blk::User);
    let delivery = if c.steer == Some(ev.seq) {
        Delivery::Steer
    } else {
        Delivery::Sent
    };
    let from = out.len();
    // A picture drawn under the block (preview, or its name when it cannot be drawn) needs no
    // `[img: …]` chip as well.
    let pics = super::image::files(ev);
    let mut chips = chip_names(&p["attachments"]);
    chips.retain(|c| !pics.iter().any(|(_, n)| *c == format!("[img: {n}]")));
    out.extend(blocks::user_block(
        p["text"].as_str().unwrap_or_default(),
        &chips,
        c.w,
        p["steer"] == true,
        delivery,
    ));
    let mut m = c.marks.borrow_mut();
    m.users.push(from);
    m.msgs.push(from);
    drop(m);
    for (path, name) in pics {
        out.extend(super::image::block(&path, &name, c.w));
    }
    c.marks.borrow_mut().exts.push((from, out.len() - from));
}

/// The thread reports a stored message is: one, or several ripd joined while the creator was busy
/// (none for any other message).
fn reports_of(e: &Event) -> Vec<rip_proto::orch::ThreadReport<'_>> {
    if e.kind != EventKind::UserMsg {
        return vec![];
    }
    rip_proto::orch::thread_reports(e.payload["text"].as_str().unwrap_or_default())
}

/// How many of `evs` from the first on are messages of thread reports.
fn report_run(evs: &[Event]) -> usize {
    evs.iter().take_while(|e| !reports_of(e).is_empty()).count()
}

/// The fold key of the `k`th report of a message that holds several (the first one is the
/// message's own number, as when a message was one report).
fn report_key(seq: u64, k: usize) -> u64 {
    if k == 0 {
        seq
    } else {
        blocks::REPORT_ROW_KEY | seq << 8 | k as u64
    }
}

/// The reports of finished threads (`evs`, all of them reports): a row each, or with more than
/// `REPORTS_MAX` one row that opens into them. They are not the person's: no bar, no surface.
fn reports(out: &mut Vec<Line<'static>>, last: &mut Blk, evs: &[Event], c: &Ctx) {
    sep(out, last, Blk::Note);
    // They are blocks of their own, a blank row from the notes (the turn's summary) before them.
    if out.last().is_some_and(|l| l.width() > 0) {
        out.push(Line::default());
    }
    let w = c.w;
    let key = REPORTS_KEY | evs[0].seq;
    // A row per report, however many messages they came in.
    let units: Vec<_> = evs
        .iter()
        .flat_map(|e| {
            reports_of(e)
                .into_iter()
                .enumerate()
                .map(move |(k, r)| (report_key(e.seq, k), r))
        })
        .collect();
    let grouped = units.len() > REPORTS_MAX;
    let open = c.unfolded.contains(&key);
    let mut m = c.marks.borrow_mut();
    if grouped {
        let failed = units.iter().filter(|(_, r)| r.failed).count();
        m.folds.push((out.len(), key));
        m.exts.push((out.len(), 1));
        out.push(blocks::reports_group(units.len(), failed, w, open));
    }
    if !grouped || open {
        for (key, r) in units {
            let rows = blocks::report_rows(&r, w, c.unfolded.contains(&key), false);
            if blocks::report_folds(&r) {
                m.folds.push((out.len(), key));
            }
            m.threads.push((out.len(), r.thread.to_string()));
            m.exts.push((out.len(), rows.len()));
            out.extend(rows);
        }
    }
    drop(m);
}

/// A message ripd wrote (a notice, a brief): a muted line, or a band that opens on a click. It is
/// not the person's, so it has no bar and is not a message to jump to or copy.
fn system(out: &mut Vec<Line<'static>>, last: &mut Blk, ev: &Event, c: &Ctx) {
    let text = ev.payload["text"].as_str().unwrap_or_default();
    sep(out, last, Blk::User);
    let from = out.len();
    out.extend(blocks::system_block(
        text,
        c.w,
        c.unfolded.contains(&ev.seq),
    ));
    if blocks::system_fold(text) {
        let mut m = c.marks.borrow_mut();
        m.folds.push((from, ev.seq));
        m.exts.push((from, out.len() - from));
    }
}

/// A message of the agent: markdown, code blocks with a copy button.
fn agent(out: &mut Vec<Line<'static>>, last: &mut Blk, text: &str, c: &Ctx) {
    sep(out, last, Blk::Agent);
    let from = out.len();
    let (lines, copies) = md::render_blocks(text, c.w);
    out.extend(lines);
    let mut m = c.marks.borrow_mut();
    m.msgs.push(from);
    m.exts.push((from, out.len() - from));
    m.copies
        .extend(copies.into_iter().map(|(row, code)| (from + row, code)));
}

/// Stored events in order; consecutive `AgentText`s (old threads stored one per chunk) are one
/// message, and the tool calls between messages are one group. `tail`: the slice ends where the
/// transcript does, so its last group may still be growing.
fn run(out: &mut Vec<Line<'static>>, last: &mut Blk, evs: &[Event], c: &Ctx, tail: bool) {
    // Everything but the user's own messages and errors is agent work.
    let ci = Ctx { w: c.w, ..*c };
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
                agent(out, last, &text, c);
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
                approval(out, last, &evs[i], &ci);
                i += 1;
            }
            EventKind::UserMsg => {
                thoughts(out, last, c, evs[i].seq, evs[i].seq);
                let n = report_run(&evs[i..]);
                if n > 0 {
                    reports(out, last, &evs[i..i + n], c);
                    i += n;
                } else {
                    user(out, last, &evs[i], c);
                    i += 1;
                }
            }
            kind => {
                thoughts(out, last, c, evs[i].seq, evs[i].seq);
                event(
                    out,
                    last,
                    &evs[i],
                    if kind == EventKind::Error { c.w } else { ci.w },
                );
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

/// The `seq` of a steer that ripd stored and the agent has not taken yet: the last message of the
/// user is a steer, the thread still works and nothing of the agent follows it (the turn it cut
/// short ends first).
fn pending_steer(evs: &[Event], busy: bool) -> Option<u64> {
    let i = evs
        .iter()
        .rposition(|e| e.kind == EventKind::UserMsg)
        .filter(|_| busy)?;
    let none_after = !evs[i + 1..].iter().any(|e| {
        matches!(
            e.kind,
            EventKind::AgentText | EventKind::ToolCall | EventKind::ToolResult | EventKind::Task
        )
    });
    (evs[i].payload["steer"] == true && none_after).then_some(evs[i].seq)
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

    /// An approval or a question card is on screen and its frame pulses (`theme::pulse_at`): the
    /// clock must tick, and only then. Not with animations off or in the `terminal` theme.
    pub(super) fn pulsing(&self) -> bool {
        self.anim
            && self.screen == Screen::Thread
            && th::theme() != th::Theme::Terminal
            && self
                .cur()
                .is_some_and(|t| t.state == State::AwaitingApproval)
            && !self.pending().is_empty()
    }

    /// Something on the screen counts time or turns: the clock must tick.
    pub(super) fn spinning(&self) -> bool {
        let running = || {
            self.threads
                .iter()
                .any(|t| t.state == State::Running || super::side::waits(t))
        };
        match (&self.overlay, self.screen) {
            (Some(super::Overlay::Picker(_) | super::Overlay::Orch(_)), _)
            | (None, Screen::Home) => running(),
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
        let decided: HashMap<u64, bool> = self
            .answered
            .iter()
            .filter(|((t, _), _)| *t == id)
            .map(|((_, seq), allowed)| (*seq, *allowed))
            .collect();
        let evs = self.events.get(&id).map_or(&[][..], Vec::as_slice);
        // The thinking so far is kept against the event that will come after it (the next `seq`),
        // so it is still there when that event is stored and ripd's stream is dropped.
        let thought = self
            .live
            .get(&id)
            .and_then(|l| l.thought_at(evs.len() as u64 + 1));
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
        // A run of reports at the end may still grow into a group.
        while cut > 0 && !reports_of(&evs[cut - 1]).is_empty() {
            cut -= 1;
        }
        let subs = tools::subs(evs);
        let now = self.ripd_now();
        let busy = self.sent.contains_key(&id)
            || self
                .threads
                .iter()
                .any(|t| t.id == id && t.state == State::Running);
        let steer = pending_steer(evs, busy);
        // The jobs are those of this machine's `rx`: a thread of another host has none.
        let local = self.unscope(&id).0.is_none();
        let thread = self.unscope(&id).1.to_string();
        let cards = cards::build(
            evs,
            if local { &self.jobs.list } else { &[] },
            &self.jobs.tails,
            &self.jobs.ports,
            &thread,
            now,
            super::jobs::alive,
        );
        let no_stats = HashMap::new();
        let stats = self.tally.stats.get(&id).unwrap_or(&no_stats);
        // Elapsed times of subagents that run are in the cached lines too: they go stale each second.
        let sig = (
            self.tools_open,
            self.groups_open.get(&id).map_or(0, HashSet::len),
            subs.events,
            if subs.running > 0 { now / 1000 } else { 0 },
            // The styles are in the lines.
            th::theme().index(),
            th::mode() as u8,
            // A rendered diagram replaces its code.
            super::image::generation(),
            // A turn's summary line learns its tokens when ripd reports them.
            stats.len(),
            steer,
            // What a card shows of its job (and whether its terminal is in the drawer).
            self.jobs.rev,
        );
        let cache = self.chat.entry(id.clone()).or_default();
        if let Some(t) = thought {
            cache.thoughts.retain(|t| t.at <= evs.len() as u64);
            cache.thoughts.push(t);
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
        let live = self
            .act
            .get(&id)
            .filter(|a| a.status == "tool")
            .and_then(|a| a.detail.as_deref())
            .filter(|_| busy);
        let model = self
            .usage
            .get(&id)
            .and_then(|u| u.model.as_deref())
            .or_else(|| {
                self.threads
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.model.as_deref())
            });
        let none = HashSet::new();
        let gmarks = RefCell::new(Marks::default());
        let ctx = Ctx {
            w,
            all: evs,
            thoughts: &marks,
            decided: &decided,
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
            steer,
            stats,
            model,
            cards: &cards,
            shown: self.jobs.shown.as_deref(),
        };
        run(
            &mut cache.lines,
            &mut cache.last,
            &evs[cache.n..cut],
            &Ctx { live: None, ..ctx },
            false,
        );
        cache.marks.add(gmarks.take(), 0);
        cache.n = cut;
        let mut tail = vec![];
        let mut last = cache.last;
        run(&mut tail, &mut last, &evs[cut..], &ctx, true);
        if let Some(s) = self.sent.get(&id) {
            sep(&mut tail, &mut last, Blk::User);
            let at = tail.len();
            tail.extend(blocks::user_block(
                &s.text,
                &s.chips,
                w,
                false,
                Delivery::Sent,
            ));
            let mut m = gmarks.borrow_mut();
            m.users.push(at);
            m.msgs.push(at);
            m.exts.push((at, tail.len() - at));
        }
        if let Some(l) = self.live.get(&id) {
            let at = evs.len() as u64 + 1;
            if let Some(t) = l.thought_at(at).filter(|_| l.since.is_none()) {
                sep(&mut tail, &mut last, Blk::Note);
                thought_rows(&mut tail, &t, &ctx);
            }
            if !l.text.trim().is_empty() {
                agent(&mut tail, &mut last, &l.text, &ctx);
            } else if l.since.is_some() && !l.think.trim().is_empty() {
                // The last words of what it thinks, dim, behind a thin bar.
                sep(&mut tail, &mut last, Blk::Note);
                let spent = l.thought().unwrap_or_default();
                tail.extend(blocks::thinking_live(&l.think, w, spent));
            }
        }
        // The messages that wait in the queue, as they will look when they are sent: under the
        // turn they wait for, not above what it is writing.
        let mut queued = vec![];
        let items: &[rip_proto::Queued] = self.queue.get(&id).map_or(&[], |q| &q.items);
        let mut i = 0;
        while i < items.len() {
            let q = &items[i];
            // Reports of finished threads: a row each (a click still opens the queue), or one
            // row for many.
            let run = items[i..]
                .iter()
                .take_while(|q| !rip_proto::orch::thread_reports(&q.text).is_empty())
                .count();
            if run > 0 {
                sep(&mut tail, &mut last, Blk::Note);
                let from = tail.len();
                // (the report, the queue row it came in)
                let units: Vec<_> = items[i..i + run]
                    .iter()
                    .enumerate()
                    .flat_map(|(k, q)| {
                        rip_proto::orch::thread_reports(&q.text)
                            .into_iter()
                            .map(move |r| (r, i + k))
                    })
                    .collect();
                if units.len() > REPORTS_MAX {
                    let failed = units.iter().filter(|(r, _)| r.failed).count();
                    tail.push(blocks::reports_group(units.len(), failed, w, false));
                    queued.push((from, 1, i));
                } else {
                    for (r, row) in &units {
                        queued.push((tail.len(), 1, *row));
                        tail.extend(blocks::report_rows(r, w, false, true));
                    }
                }
                i += run;
                continue;
            }
            sep(&mut tail, &mut last, Blk::User);
            let chips: Vec<String> = q
                .attachments
                .iter()
                .map(|a| {
                    format!(
                        "[{}: {}]",
                        if a.is_image() { "img" } else { "file" },
                        a.name
                    )
                })
                .collect();
            let block = blocks::user_block(&q.text, &chips, w, false, Delivery::Queued);
            queued.push((tail.len(), block.len(), i));
            tail.extend(block);
            i += 1;
        }
        if cache.lines.is_empty() && tail.is_empty() {
            tail.push(Line::styled(" no messages yet", th::MUTED.fg()));
        }
        let base = cache.lines.len();
        let total = base + tail.len();
        self.view_h = h;
        let mut all = cache.marks.clone();
        all.add(gmarks.take(), base);
        self.turns = all.users.clone();
        self.group_rows = all.folds.clone();
        self.thread_rows = all.threads.clone();
        self.code_rows = all.copies.clone();
        self.card_rows = all.cards.clone();
        self.exts = all.exts.clone();
        self.queued_rows = queued
            .into_iter()
            .map(|(l, n, i)| (l + base, n, i))
            .collect();
        let mut blocks: Vec<usize> = all
            .msgs
            .iter()
            .chain(all.folds.iter().map(|(l, _)| l))
            .copied()
            .collect();
        blocks.sort_unstable();
        blocks.dedup();
        self.blocks = blocks;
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
        // The screens worth reading: the running jobs whose cards are in view.
        self.jobs.watch = all
            .cards
            .iter()
            .filter(|k| k.running && k.row < end && k.row + k.n > end.saturating_sub(h))
            .filter_map(|k| k.block.clone())
            .collect();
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
