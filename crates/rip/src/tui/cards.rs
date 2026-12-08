//! Command cards: a shell command of the agent (a `Bash` tool call) as a card of the conversation,
//! the way a GUI shows it: a status mark (a spinner while it runs), the command, how long, the exit
//! code; while it runs the last rows of its screen; a success is one line, a failure stays open with
//! its last rows. A click, or Enter on the card the last jump went to, opens and closes it;
//! `[open]` puts the command's terminal in the drawer. Pure functions of their input: `chat`
//! decides where they go, `jobs` knows the Rex job behind a command, the colours and the band come
//! from `theme` and `layout`.

use super::{
    chat::duration,
    icons::{Icon, icon},
    jobs::{self, Job, Live, TAIL_ROWS},
    layout::{PAD_RIGHT, band_line, left_bar_block, spinner_span},
    ports, theme as th,
    ui::{clip, flat},
};
use ratatui::text::{Line, Span};
use rip_proto::{Event, EventKind};
use std::{collections::HashMap, time::Duration};
use unicode_width::UnicodeWidthStr;

/// The fold key of a card (`CARD_KEY | seq of its call`): apart from tool groups (event numbers) and
/// thoughts (`THOUGHT_KEY`).
pub(super) const CARD_KEY: u64 = 1 << 61;
/// The button of a card that has a terminal to show / that shows it.
pub(super) const OPEN: &str = "[open]";
pub(super) const CLOSE: &str = "[close]";
/// The button of a running card whose command listens on a port: opens it where the user is.
pub(super) fn url_button(url: &str) -> String {
    let at = url.split_once("://").map_or(url, |(_, r)| r);
    let host_port = at.split('/').next().unwrap_or(at);
    format!(
        "[open :{}]",
        host_port.rsplit(':').next().unwrap_or(host_port)
    )
}
/// Rows of the last output a finished card shows.
const KEPT: usize = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Run {
    Running,
    Ok,
    Failed,
}

/// What a card shows of a command.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Card {
    /// The command, one line.
    pub cmd: String,
    pub run: Run,
    /// Seconds it ran, or has run so far.
    pub secs: u64,
    pub rc: Option<i32>,
    /// The last rows of its output: the screen while it runs, the end of the result after.
    pub tail: Vec<String>,
    /// The Rex block of its job, while there is a terminal to show.
    pub block: Option<String>,
    /// Its job went on after its `rx` and Rex says the window is gone.
    pub gone: bool,
    /// While it runs, the address it listens on (`ports`).
    pub url: Option<String>,
}

impl Card {
    /// Running and failed commands are open; the others are one line (`all`: ctrl+t shows them all).
    pub fn default_open(&self, all: bool) -> bool {
        all || self.run != Run::Ok
    }
}

/// The last rows of a tool result, without a blank row; a leading `Exit code N` of the Bash tool
/// is the exit code, not output.
fn result_tail(text: &str) -> (Option<i32>, Vec<String>) {
    let mut rows = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty());
    let mut all: Vec<&str> = rows.by_ref().collect();
    let rc = all
        .first()
        .and_then(|l| l.strip_prefix("Exit code "))
        .and_then(|n| n.trim().parse().ok());
    if rc.is_some() {
        all.remove(0);
    }
    let from = all.len().saturating_sub(KEPT);
    (rc, all[from..].iter().map(|l| l.to_string()).collect())
}

/// A card for every `Bash` call of `evs` (by call id), with what the jobs and the stored results
/// tell. Without a job (no Rex, an old `rx`) a command is known by its result alone: it runs until
/// the result comes, and there is no screen to show. `thread` is the id the jobs name; `now` is
/// ripd's clock (unix ms).
pub(super) fn build(
    evs: &[Event],
    jobs: &[Job],
    tails: &HashMap<String, Vec<String>>,
    listens: &HashMap<String, Vec<String>>,
    thread: &str,
    now: i64,
    alive: impl Fn(u32) -> bool,
) -> HashMap<String, Card> {
    let calls = jobs::calls(evs);
    if calls.is_empty() {
        return HashMap::new();
    }
    let hit = jobs::assign(&calls, jobs, thread);
    let results: HashMap<&str, &Event> = evs
        .iter()
        .filter(|e| e.kind == EventKind::ToolResult && e.payload["parent"].is_null())
        .filter_map(|e| Some((e.payload["id"].as_str()?, e)))
        .collect();
    calls
        .iter()
        .map(|c| {
            let job = hit.get(&c.id).map(|i| &jobs[*i]);
            let res = results.get(c.id.as_str());
            let (rc_text, text_tail) = res.map_or((None, vec![]), |r| {
                result_tail(&flat(&r.payload["content"]))
            });
            let ran = job.is_some_and(|j| j.running(&alive));
            // A job that went on without its `rx` is what Rex says of its block, once Rex said.
            let live = job.filter(|j| j.detached(&alive)).and_then(|j| j.live);
            let status = |rc: Option<i32>| if rc == Some(0) { Run::Ok } else { Run::Failed };
            let run = match (live, res, job) {
                (Some(Live::Running), ..) => Run::Running,
                (Some(Live::Ended(rc)), ..) => status(Some(rc)),
                (_, Some(r), _) if r.payload["is_error"] == true => Run::Failed,
                (_, Some(_), _) => Run::Ok,
                (_, None, Some(j)) if j.end.is_some() => status(j.rc),
                // The `rx` of the job is gone and left no end: it was cut short.
                (_, None, Some(_)) if !ran => Run::Failed,
                _ => Run::Running,
            };
            let secs = match (job, res) {
                // Still running: since the job began (rx's clock, the one that wrote it).
                (Some(j), _) if live == Some(Live::Running) => (now / 1000 - j.start).max(0) as u64,
                // ponytail: a job that went on after its `rx` gave up shows how long `rx` waited.
                (
                    Some(Job {
                        start,
                        end: Some(e),
                        ..
                    }),
                    _,
                ) => (e - start).max(0) as u64,
                (_, Some(r)) => ((r.ts - c.ts) / 1000).max(0) as u64,
                (Some(j), None) => (now / 1000 - j.start).max(0) as u64,
                _ => ((now - c.ts) / 1000).max(0) as u64,
            };
            // Its Rex window, or its output file (the card opens that).
            let block = job.and_then(Job::handle);
            let gone = live == Some(Live::Gone) && block.is_none();
            // `rx` gave up on it and it ended since: what the agent was told is from before.
            let late = job.is_some_and(|j| j.waited_out && j.end.is_some() && j.rc != Some(124));
            // The screen of its block while it runs, and once more when a detached job ended (what
            // the agent was told is from before).
            let screen = block
                .as_ref()
                .filter(|_| run == Run::Running || late || matches!(live, Some(Live::Ended(_))))
                .and_then(|b| tails.get(b));
            let tail = match (screen, run) {
                (Some(t), _) => t.clone(),
                (None, Run::Running) => vec![],
                _ => text_tail,
            };
            // What Rex says its block listens on; its output says so only while Rex has not (a job
            // without Rex, or before its first scan).
            let url = (run == Run::Running)
                .then(|| match block.as_ref().and_then(|b| listens.get(b)) {
                    Some(u) => u.first().cloned(),
                    None => ports::urls(&tail.join("\n")).into_iter().next(),
                })
                .flatten();
            let cmd = c.cmd.trim().lines().next().unwrap_or_default().to_string();
            let rc = match live {
                Some(Live::Ended(rc)) => Some(rc),
                Some(Live::Running) => None,
                _ => job.and_then(|j| j.rc).or(rc_text),
            };
            (
                c.id.clone(),
                Card {
                    cmd,
                    run,
                    secs,
                    rc,
                    tail,
                    block,
                    gone,
                    url,
                },
            )
        })
        .collect()
}

/// A card, `w` columns: the band (a click turns it, the whole row) and, `open`, the rows of its
/// output behind a bar. `shown`: `Some(true)` when its terminal is in the drawer, `Some(false)`
/// when it could be (a button says so); `None`: there is no terminal.
pub(super) fn render(
    c: &Card,
    open: bool,
    shown: Option<bool>,
    w: usize,
    tick: u64,
) -> Vec<Line<'static>> {
    let mut lead = vec![];
    match c.run {
        Run::Running => lead.push(spinner_span(tick)),
        Run::Ok => lead.push(Span::styled(icon(Icon::Check), th::OK.fg())),
        Run::Failed => lead.push(Span::styled(icon(Icon::Cross), th::ERROR.fg().bold())),
    }
    lead.push(Span::raw(" "));
    let mut meta = vec![];
    // A command that has just begun has no time worth saying.
    if c.run != Run::Running || c.secs >= 1 {
        meta.push(Span::styled(
            format!(" · {}", duration(Duration::from_secs(c.secs))),
            th::MUTED.fg(),
        ));
    }
    match (c.run, c.rc) {
        _ if c.gone => meta.push(Span::styled(" · window closed", th::MUTED.fg())),
        (Run::Failed, rc) => {
            meta.push(Span::styled(" · failed", th::ERROR.fg()));
            if let Some(n) = rc {
                meta.push(Span::styled(format!(" · exit {n}"), th::MUTED.fg()));
            }
        }
        _ => {}
    }
    let button = shown.map(|s| if s { CLOSE } else { OPEN });
    let port = c.url.as_deref().map(url_button);
    // The band's own width: the chevron and a blank, and the blank the right rail keeps.
    let room = w.saturating_sub(2 + PAD_RIGHT as usize);
    let side: usize = lead.iter().chain(&meta).map(Span::width).sum::<usize>()
        + button.map_or(0, |b| b.width() + 2)
        + port.as_ref().map_or(0, |p| p.width() + 2);
    let cmd = clip(&c.cmd.replace('\t', " "), room.saturating_sub(side).max(8));
    let ink = if c.run == Run::Ok {
        th::MUTED.fg()
    } else {
        th::TEXT.fg()
    };
    let mut spans = lead;
    spans.push(Span::styled(cmd, ink));
    spans.extend(meta);
    if button.is_some() || port.is_some() {
        let btns: Vec<&str> = port.as_deref().into_iter().chain(button).collect();
        let used: usize = spans.iter().map(Span::width).sum();
        let need: usize = btns.iter().map(|b| b.width() + 2).sum::<usize>() - 2;
        spans.push(Span::raw(
            " ".repeat(room.saturating_sub(used + need).max(1)),
        ));
        for (i, b) in btns.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw("  "));
            }
            spans.push(Span::styled(b.to_string(), th::ACCENT.fg()));
        }
    }
    let mut out = vec![band_line(spans, w, 0, open)];
    if open && !c.tail.is_empty() {
        // What a failed command printed is read (secondary), what a running one prints goes by (muted).
        let text = if c.run == Run::Failed {
            th::SECONDARY
        } else {
            th::MUTED
        };
        let rows: Vec<Line<'static>> = c
            .tail
            .iter()
            .rev()
            .take(if c.run == Run::Running {
                TAIL_ROWS - 1
            } else {
                KEPT
            })
            .rev()
            .map(|r| {
                Line::styled(
                    clip(r.trim_end(), w.saturating_sub(2 + PAD_RIGHT as usize)),
                    text.fg(),
                )
            })
            .collect();
        let bar = (c.run == Run::Failed).then_some(th::ERROR);
        out.extend(left_bar_block(rows, bar, w));
    }
    out
}
