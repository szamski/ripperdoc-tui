//! The card at the right of a thread, the one T3 Code floats there: the machine the thread runs on
//! with `Open in editor`, the git branch of its directory, `Changes +N −M` (a click opens the diff
//! view, `/diff`), and under them the subagents of the thread: state, task, time, the last thing
//! each did. Enter or a click on an agent opens what it did, read-only and live, in a text layer
//! (`viewer`) laid out like the conversation (`chat::agent_rows`); Esc closes it.
//!
//! The list of agents is bounded, as Grok Build's dock bounds its subagents
//! (`xai-grok-pager/src/views/dock/mod.rs`, Apache-2.0: a header per group, `show N more`, a band
//! that scrolls): the running ones come first, two lines each, at most `SHOWN` until `+N more` is
//! opened; the finished ones are a group of their own (`Finished N`, one line each, a click folds
//! it), open by itself when there are few of them or nothing runs. Both the group header and the
//! overflow row can be reached with the keys and the pointer; what does not fit the card scrolls
//! (↑↓, the wheel).
//!
//! The card is drawn on the raised surface over the empty margin of a wide terminal: the
//! conversation column is narrowed to make room (`panel_split`), and below `MIN` columns there is
//! no card. `Ctrl+Shift+a` shows it, gives it the keys (↑↓ choose an agent, Enter opens it, Esc gives the
//! keys back) and hides it; the `×` on its border hides it too, and the choice is kept (the
//! `agent_card` setting, which Settings shows as `Agent card`).
//!
//! Where the data comes from, and what asks for it. Nothing is polled:
//! - The agents are `tools::subs` of the thread's events, which `claude` streams (an `Agent` call,
//!   `task` events, the tool calls it made with `parent`). The text of a foreground agent is not
//!   forwarded, so its view lists its tool calls from those events.
//! - A background agent's tool result names its transcript (`output_file:`, see `tools`). While its
//!   view is open (and only then) ripd (`agent.tail`, on whatever machine the thread runs) reads the
//!   file from the offset of the last answer, once a second, until the agent has finished.
//! - Git (`thread.git`) is asked when a thread is opened, when a turn ends and when an `Edit`,
//!   `Write` or `Bash` call returns; one question at a time, and one more if another came meanwhile.
//!
//! The helpers that ask run off the UI thread and answer with `Msg::Panel`.

use super::{
    App, Hit, Msg, Overlay, Screen,
    chat::duration,
    icons::{Icon, icon},
    layout::{self, RowState},
    theme as th,
    tools::{self, Status, Sub},
    toolview::Kind,
    ui::clip,
    viewer::Viewer,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Position, Rect},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear},
};
use rip_proto::{
    Event, EventKind,
    panel::{AgentLine, AgentTail, GitInfo},
};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// The narrowest area (what the sidebar leaves of the terminal) that has a card.
pub(super) const MIN: u16 = 110;
/// The card's width, its gap to the conversation, and the least height worth drawing it in.
const WIDE: u16 = 38;
const NARROW: u16 = 30;
/// Blank columns between the transcript and the card.
const GAP: u16 = 2;
const LEAST_H: u16 = 14;
/// How often the open view of a running background agent asks for more.
const TAIL_EVERY: Duration = Duration::from_secs(1);
/// Lines of a transcript the view keeps (the oldest go).
const KEEP: usize = 50_000;
/// Tools that change the work tree: their result is a reason to look at git again.
const WRITES: [&str; 5] = ["Edit", "MultiEdit", "Write", "NotebookEdit", "Bash"];
/// A command in `$VISUAL` that is a terminal program cannot be started from here.
const TERMINAL: [&str; 9] = [
    "vi", "vim", "nvim", "nano", "emacs", "hx", "micro", "pico", "ed",
];

/// Agents listed before `+N more`, per group; finished agents fold by themselves above `FEW`.
const SHOWN: usize = 4;
const FEW: usize = 3;
/// The most lines the list of agents takes in the card, and the rows a wheel notch moves.
const LIST_MAX: usize = 16;
const STEP: usize = 3;

/// What a click on the card does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Act {
    Editor,
    Changes,
    /// The `×` on the card's border: hide it (`Ctrl+Shift+a` or Settings brings it back).
    Hide,
    /// The row `n` of what the keys reach in the list of agents (see `Nav`).
    Row(usize),
}

/// What makes the lines of a row of the list once its look is known.
type Make<'a> = &'a dyn Fn(RowState) -> Vec<Line<'static>>;

/// The two groups of the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    Running,
    Done,
}

/// A row of the list of agents the keys and the pointer reach.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Nav {
    Agent(String),
    /// The header of the finished agents: folds them.
    Head,
    /// `+N more` (opens the group) or `show fewer`.
    More(Group),
}

/// An answer of a helper thread.
pub(super) enum Reply {
    /// The git state of a thread (its key); `None`: ripd could not say.
    Git(String, Option<GitInfo>),
    /// The new lines of an agent's transcript: thread, agent, the answer or why there is none.
    Tail(String, String, Result<AgentTail, String>),
}

/// The agent whose view is open.
struct View {
    thread: String,
    agent: String,
    title: String,
    /// The transcript ripd reads (`None`: the view is the agent's tool calls from the stream).
    path: Option<String>,
    offset: Option<u64>,
    lines: Vec<AgentLine>,
    skipped: bool,
    /// A question is out; when the last one was.
    busy: bool,
    last: Option<Instant>,
    /// The agent had ended at the last question: one more was asked and no more are needed.
    closed: bool,
    /// The last answer was cut at what one holds: the next ask has the rest, at once.
    more: bool,
    /// Why the transcript cannot be read.
    err: Option<String>,
    /// Events of the thread the text was made from.
    seen: usize,
}

#[derive(Default)]
pub(super) struct Panel {
    /// Hidden by hand (`Ctrl+Shift+a`, the `×`, Settings); kept in the config.
    pub(super) hidden: bool,
    /// The keys of the card: ↑↓ Enter Esc.
    pub(super) focus: bool,
    /// The agent with the cursor (position among the rows drawn).
    sel: usize,
    /// Where the card was drawn (empty while it is not), and what the area had at the last frame.
    pub(super) rect: Rect,
    room: u16,
    /// The rows of the list drawn, in order.
    rows: Vec<Nav>,
    /// Groups opened past `SHOWN` (running, finished); the finished group as the person left it
    /// (`None`: as the count says); the first line of the list in view, and whether the wheel
    /// moved it (it then does not follow the cursor); where the cursor goes at the next draw.
    more: [bool; 2],
    done_open: Option<bool>,
    /// What `done_open` is without the person's word, as of the last draw.
    done_by_default: bool,
    top: usize,
    free: bool,
    reseat: Option<Nav>,
    pub(super) git: HashMap<String, GitInfo>,
    asking: bool,
    again: bool,
    /// Ids of the calls of `WRITES` whose result has not come.
    writing: HashSet<String>,
    /// `tools::subs` of a thread's events, kept until they change: (thread, events, subs).
    subs: Option<(String, usize, tools::Subs)>,
    view: Option<View>,
    /// An agent of the card is running (the clock ticks), and an answer came in (draw again).
    rows_running: bool,
    dirty: bool,
    /// The column the card begins at (0: there is none).
    left: u16,
}

impl Panel {
    /// The card is off in a test unless it is the card that is tested: the tests of the screens at
    /// 120 columns and more are about the screens.
    pub(super) fn new() -> Self {
        Self {
            hidden: cfg!(test),
            ..Self::default()
        }
    }
}

/// This machine's name, for the card of a thread that runs here.
fn local_host() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        Command::new("hostname")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .and_then(|s| s.trim().split('.').next().map(String::from))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "local".into())
    })
}

/// `cmd` (a program and its arguments) started on `dir`, not waited for. `false`: it did not start.
fn launch(cmd: &str, dir: &str) -> bool {
    let mut words = cmd.split_whitespace();
    let Some(prog) = words.next() else {
        return false;
    };
    let Ok(mut child) = Command::new(prog)
        .args(words)
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    true
}

/// The editors to try, in order: `$VISUAL` (unless it is a terminal program), `code`, the system's
/// opener.
fn editors(visual: Option<String>) -> Vec<String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    visual
        .filter(|v| {
            let prog = v.split_whitespace().next().unwrap_or_default();
            let name = prog.rsplit('/').next().unwrap_or(prog);
            !name.is_empty() && !TERMINAL.contains(&name)
        })
        .into_iter()
        .chain(["code".into(), opener.into()])
        .collect()
}

fn indent(text: &str, by: usize, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = all
        .iter()
        .take(lines)
        .map(|l| format!("{}{l}", " ".repeat(by)))
        .collect();
    if all.len() > lines {
        out.push(format!(
            "{}… {} more lines",
            " ".repeat(by),
            all.len() - lines
        ));
    }
    out.join("\n")
}

/// A transcript as plain text, what the layer copies: a heading per tool call, what came back and
/// what the agent said under it, indented.
fn transcript(lines: &[AgentLine], skipped: bool) -> String {
    let mut out = String::new();
    if skipped {
        out.push_str("… earlier work is not shown, the transcript is long\n\n");
    }
    for l in lines {
        match l.kind.as_str() {
            "prompt" => out.push_str(&format!("Task\n{}\n\n", indent(&l.text, 2, usize::MAX))),
            "text" => out.push_str(&format!("{}\n\n", indent(&l.text, 2, usize::MAX))),
            "thinking" => {
                out.push_str(&format!("Thinking\n{}\n\n", indent(&l.text, 2, usize::MAX)))
            }
            "tool" => out.push_str(&format!("▸ {}  {}\n", l.name, l.text.replace('\n', " "))),
            "error" => out.push_str(&format!(
                "{}\n",
                indent(&format!("✕ {}", l.text), 4, usize::MAX)
            )),
            _ => out.push_str(&format!("{}\n", indent(&l.text, 4, usize::MAX))),
        }
    }
    out
}

/// What the stream has of an agent whose own work does not come through it: the prompt of its
/// `Agent` call and everything with its id as `parent` (its tool calls and their results, and its
/// text where the stream has it), as events with no parent so that `toolview` draws them.
fn call_events(evs: &[Event], agent: &str) -> Vec<Event> {
    let info = |message: &str| Event {
        thread: String::new(),
        seq: 0,
        ts: 0,
        kind: EventKind::Info,
        payload: json!({"message": message}),
    };
    let prompt = evs
        .iter()
        .find(|e| e.kind == EventKind::ToolCall && e.payload["id"] == agent)
        .and_then(|e| e.payload["input"]["prompt"].as_str())
        .map(|text| Event {
            kind: EventKind::UserMsg,
            payload: json!({"text": text}),
            ..info("")
        });
    // Where the stream has no words of the agent, the view says so.
    let words = evs
        .iter()
        .any(|e| e.kind == EventKind::AgentText && e.payload["parent"] == agent);
    prompt
        .into_iter()
        .chain((!words).then(|| {
            info("The text of this agent is not in the stream; these are its tool calls.")
        }))
        .chain(
            evs.iter()
                .filter(|e| {
                    matches!(
                        e.kind,
                        EventKind::ToolCall | EventKind::ToolResult | EventKind::AgentText
                    ) && e.payload["parent"] == agent
                })
                .map(|e| {
                    let mut e = e.clone();
                    if let Some(p) = e.payload.as_object_mut() {
                        p.remove("parent");
                    }
                    e
                }),
        )
        .collect()
}

/// The plain text of `call_events`, what the layer copies.
fn calls(evs: &[Event]) -> String {
    let mut out = String::new();
    for e in evs {
        match e.kind {
            EventKind::Info => {
                out.push_str(&format!("{}\n\n", super::ui::flat(&e.payload["message"])))
            }
            EventKind::ToolCall => out.push_str(&format!(
                "▸ {}  {}\n",
                super::ui::flat(&e.payload["name"]),
                super::ui::brief(&e.payload["input"]).replace('\n', " ")
            )),
            _ => {
                let bad = e.payload["is_error"] == true;
                let body = super::ui::flat(&e.payload["content"]);
                let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                out.push_str(&format!("    {}{}\n", if bad { "✕ " } else { "" }, first));
            }
        }
    }
    out
}

/// A transcript read from its file as the events the conversation's rows are made of: the prompt a
/// message of the user, the text a message of the agent, a tool a call and the result after it
/// (they come in the order the calls were made).
fn tail_events(thread: &str, lines: &[AgentLine], skipped: bool) -> Vec<Event> {
    let mut out: Vec<Event> = vec![];
    let mut waiting: VecDeque<String> = VecDeque::new();
    let mut push = |kind, payload| {
        out.push(Event {
            thread: thread.into(),
            seq: out.len() as u64 + 1,
            ts: 0,
            kind,
            payload,
        })
    };
    if skipped {
        push(
            EventKind::Info,
            json!({"message": "Earlier work is not shown, the transcript is long."}),
        );
    }
    for (n, l) in lines.iter().enumerate() {
        match l.kind.as_str() {
            "prompt" => push(EventKind::UserMsg, json!({"text": l.text})),
            "text" => push(EventKind::AgentText, json!({"text": l.text, "whole": true})),
            "thinking" => push(
                EventKind::Info,
                json!({"message": l.text, "thinking": true}),
            ),
            "tool" => {
                let id = format!("t{n}");
                waiting.push_back(id.clone());
                // An older ripd sends the argument alone: `brief` finds it under `command`.
                let input = if l.input.is_null() {
                    json!({"command": l.text})
                } else {
                    l.input.clone()
                };
                push(
                    EventKind::ToolCall,
                    json!({"id": id, "name": l.name, "input": input}),
                );
            }
            kind => push(
                EventKind::ToolResult,
                json!({"id": waiting.pop_front().unwrap_or_default(), "content": l.text,
                    "is_error": kind == "error"}),
            ),
        }
    }
    out
}

/// `running · 12s`: the state of an agent and how long it has been in it.
fn agent_state(s: &Sub, now: i64) -> String {
    let state = match s.status() {
        Status::Running => "running",
        Status::Done => "done",
        Status::Failed => "failed",
        Status::Stopped => "stopped",
    };
    format!("{state} · {}", duration(Duration::from_secs(s.secs(now))))
}

/// A row of the card, `w` columns: a column of padding each side, `left` and `right` flush right.
fn card_row(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    w: usize,
    state: RowState,
) -> Line<'static> {
    let (l, r): (usize, usize) = (
        left.iter().map(Span::width).sum(),
        right.iter().map(Span::width).sum(),
    );
    let mut spans = vec![Span::raw(" ")];
    spans.append(&mut left);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(l + r + 2))));
    spans.extend(right);
    spans.push(Span::raw(" "));
    let line = Line::from(spans);
    match state {
        RowState::Selected => th::lift(line),
        RowState::Hover => th::hover(line),
        RowState::Rest => line,
    }
}

impl App {
    // ---- where it is -------------------------------------------------------------------------

    /// The thread view's area `main`: whether it has the card, and where the card begins (the
    /// transcript is narrowed to end before it, see `panel_chat`). The header, the status line, the
    /// prompt and the footer keep the whole width: the card floats beside the transcript only.
    pub(super) fn panel_split(&mut self, main: Rect) -> bool {
        self.panel.room = main.width;
        let on = !self.panel.hidden
            && main.width >= MIN
            && main.height >= LEAST_H
            && self.cur().is_some();
        if !on {
            (self.panel.left, self.panel.rect) = (0, Rect::default());
            self.panel.rows.clear();
            return false;
        }
        let w = (main.width * 2 / 7).clamp(NARROW, WIDE);
        // The last column is the scrollbar's.
        self.panel.left = main.right().saturating_sub(1 + w);
        true
    }

    /// The transcript's area `chat`, ending before the card.
    pub(super) fn panel_chat(&self, chat: Rect) -> Rect {
        match self.panel.left {
            0 => chat,
            x => Rect {
                width: chat.width.min(x.saturating_sub(GAP + chat.x)),
                ..chat
            },
        }
    }

    /// The clock must tick for the spinners and the times of the agents in the card.
    pub(super) fn panel_spins(&self) -> bool {
        self.panel.rect.width > 0 && self.panel.rows_running
    }

    fn host_name(&self, key: &str) -> String {
        match self.host_of(key) {
            Some(i) => self.peers[i].name.clone(),
            None if crate::conn::current().is_remote() => self.home_name.clone(),
            None => local_host().to_string(),
        }
    }

    /// The agents of the open thread, running first, then the finished ones, the newest first.
    fn agents(&mut self) -> Vec<(String, Sub)> {
        let Some(key) = self.current.clone() else {
            return vec![];
        };
        let n = self.events.get(&key).map_or(0, Vec::len);
        let stale = self
            .panel
            .subs
            .as_ref()
            .is_none_or(|(k, len, _)| *k != key || *len != n);
        if stale {
            let evs = self.events.get(&key).map_or(&[][..], Vec::as_slice);
            self.panel.subs = Some((key, n, tools::subs(evs)));
        }
        let mut all: Vec<(String, Sub)> = self
            .panel
            .subs
            .as_ref()
            .map(|(.., s)| s.by_id.iter())
            .into_iter()
            .flatten()
            .filter(|(_, s)| s.home != 0)
            .map(|(id, s)| (id.clone(), s.clone()))
            .collect();
        all.sort_by_key(|(_, s)| {
            let run = s.status() == Status::Running;
            (!run, if run { s.home } else { u64::MAX - s.home })
        });
        all
    }

    // ---- drawing -----------------------------------------------------------------------------

    /// The lines of one agent, as a row of the sidebar has them: the state glyph and the task
    /// (primary while it runs), and under it `state · time` in muted (and, while it runs, what it
    /// did last when there is room). The row is a tinted card while it has the cursor.
    fn agent_row(&self, s: &Sub, now: i64, w: usize, st: RowState) -> Vec<Line<'static>> {
        let status = s.status();
        let glyph = match status {
            Status::Running => layout::spinner_span(self.tick),
            Status::Done => Span::styled(icon(Icon::Check), th::OK.fg()),
            Status::Failed => Span::styled(icon(Icon::Cross), th::ERROR.fg()),
            Status::Stopped => Span::styled(icon(Icon::Paused), th::FAINT.fg()),
        };
        let title = if status == Status::Running {
            th::TEXT.fg()
        } else {
            th::SECONDARY.fg()
        };
        let mut sub = agent_state(s, now);
        if status == Status::Running {
            // A background agent's tools are not in the stream: its view has them.
            let last = s.children.last().map_or_else(
                || {
                    if s.output.is_some() {
                        "in the background"
                    } else {
                        ""
                    }
                    .to_string()
                },
                |c| c.text.replace('\n', " "),
            );
            if !last.is_empty() {
                sub = format!("{sub} · {last}");
            }
        }
        let lines = vec![
            Line::from(vec![
                Span::raw(" "),
                glyph,
                Span::raw(" "),
                Span::styled(clip(&s.desc, w.saturating_sub(4)), title),
            ]),
            Line::from(vec![
                Span::raw("   "),
                Span::styled(clip(&sub, w.saturating_sub(4)), th::MUTED.fg()),
            ]),
        ];
        let pad = |l: Line<'static>| {
            let n = w.saturating_sub(l.width());
            let mut l = l;
            l.spans.push(Span::raw(" ".repeat(n)));
            l
        };
        lines
            .into_iter()
            .map(|l| match st {
                // The tint of the Figma card of the thread that needs you.
                RowState::Selected if th::theme().has_surfaces() => {
                    pad(l).style(th::TINT.bg_style())
                }
                RowState::Selected => th::lift(pad(l)),
                RowState::Hover => th::hover(pad(l)),
                RowState::Rest => l,
            })
            .collect()
    }

    /// The list of agents as lines, each with the row of `panel.rows` it belongs to (`None`: none),
    /// and `panel.rows` itself: the running agents, then the finished ones under their header.
    fn agent_lines(
        &mut self,
        agents: &[(String, Sub)],
        now: i64,
        w: usize,
    ) -> Vec<(Line<'static>, Option<usize>)> {
        let (run, done): (Vec<_>, Vec<_>) = agents
            .iter()
            .partition(|(_, s)| s.status() == Status::Running);
        self.panel.done_by_default = run.is_empty() || done.len() <= FEW;
        let done_open = self.panel.done_open.unwrap_or(self.panel.done_by_default);
        let (hover, focus, sel) = (self.hover, self.panel.focus, self.panel.sel);
        let state = |i: usize| {
            if focus && i == sel {
                RowState::Selected
            } else if hover == Some(Hit::Panel(Act::Row(i))) {
                RowState::Hover
            } else {
                RowState::Rest
            }
        };
        let (mut rows, mut out) = (vec![], vec![]);
        let mut add = |nav: Nav, make: Make| {
            let i = rows.len();
            out.extend(make(state(i)).into_iter().map(|l| (l, Some(i))));
            rows.push(nav);
        };
        let more = |add: &mut dyn FnMut(Nav, Make), g: Group, n: usize, open: bool| {
            let text = if open {
                "show fewer".to_string()
            } else {
                format!("+{} more", n - SHOWN)
            };
            add(Nav::More(g), &|st| {
                vec![card_row(
                    vec![Span::raw("  "), Span::styled(text.clone(), th::MUTED.fg())],
                    vec![],
                    w,
                    st,
                )]
            });
        };
        let cap = |g: Group, n: usize| {
            if self.panel.more[g as usize] {
                n
            } else {
                n.min(SHOWN)
            }
        };
        for (id, s) in run.iter().take(cap(Group::Running, run.len())) {
            add(Nav::Agent(id.clone()), &|st| self.agent_row(s, now, w, st));
        }
        if run.len() > SHOWN {
            more(&mut add, Group::Running, run.len(), self.panel.more[0]);
        }
        if !done.is_empty() {
            let (chevron, n) = (
                if done_open {
                    Icon::ChevronDown
                } else {
                    Icon::Chevron
                },
                done.len(),
            );
            add(Nav::Head, &|st| {
                vec![card_row(
                    vec![
                        Span::styled(icon(chevron), th::MUTED.fg()),
                        Span::raw(" "),
                        Span::styled(format!("Finished {n}"), th::SECONDARY.fg()),
                    ],
                    vec![],
                    w,
                    st,
                )]
            });
            if done_open {
                for (id, s) in done.iter().take(cap(Group::Done, n)) {
                    add(Nav::Agent(id.clone()), &|st| self.agent_row(s, now, w, st));
                }
                if n > SHOWN {
                    more(&mut add, Group::Done, n, self.panel.more[1]);
                }
            }
        }
        self.panel.rows = rows;
        out
    }

    /// The card, beside the transcript that `draw_thread` just drew in `main`.
    pub(super) fn draw_panel(&mut self, f: &mut Frame, main: Rect) {
        let Some(key) = self.current.clone() else {
            return;
        };
        let chat = self.chat_at.0;
        let (x, w) = (
            self.panel.left,
            main.right().saturating_sub(1 + self.panel.left),
        );
        if chat.height < LEAST_H / 2 || w < NARROW {
            self.panel.rect = Rect::default();
            self.panel.rows.clear();
            return;
        }
        // The keys belong to one column at a time.
        if self.side.focus {
            self.panel.focus = false;
        }
        let inner_w = usize::from(w.saturating_sub(2));
        let now = self.ripd_now();
        let local = self.host_of(&key).is_none() && !crate::conn::current().is_remote();
        let git = self.panel.git.get(&key).cloned().unwrap_or_default();
        let agents = self.agents();
        self.panel.rows_running = agents.iter().any(|(_, s)| s.status() == Status::Running);

        let row = |left: Vec<Span<'static>>, right: Vec<Span<'static>>, state: RowState| {
            card_row(left, right, inner_w, state)
        };
        let rule = || {
            Line::styled(
                format!(" {} ", "─".repeat(inner_w.saturating_sub(2))),
                th::BORDER.fg(),
            )
        };
        let state_of = |panel: &Panel, hover: Option<Hit>, act: Act, picked: bool| {
            if picked && panel.focus {
                RowState::Selected
            } else if hover == Some(Hit::Panel(act)) {
                RowState::Hover
            } else {
                RowState::Rest
            }
        };
        // Each entry: its lines and what it opens.
        let mut body: Vec<(Vec<Line<'static>>, Option<Act>)> = vec![];
        // The machine the thread runs on with the way to hide the card (`Act::Hide`), and under it
        // `Open in editor`.
        let hide_hover = self.hover == Some(Hit::Panel(Act::Hide));
        body.push((
            vec![row(
                vec![
                    Span::styled(icon(Icon::Dir), th::ACCENT.fg()),
                    Span::raw(" "),
                    Span::styled(self.host_name(&key).to_uppercase(), th::TEXT.fg().bold()),
                ],
                vec![Span::styled(
                    "[hide]",
                    if hide_hover {
                        th::TEXT.fg().bold()
                    } else {
                        th::MUTED.fg()
                    },
                )],
                RowState::Rest,
            )],
            None,
        ));
        if local {
            let st = state_of(&self.panel, self.hover, Act::Editor, false);
            body.push((
                vec![row(
                    vec![
                        Span::raw("  "),
                        Span::styled("↗", th::ACCENT.fg()),
                        Span::raw(" "),
                        Span::styled("Open in editor", th::SECONDARY.fg()),
                    ],
                    vec![],
                    st,
                )],
                Some(Act::Editor),
            ));
        }
        if let Some(branch) = &git.branch {
            body.push((vec![rule()], None));
            body.push((
                vec![row(
                    vec![
                        Span::styled(icon(Icon::Branch), th::MUTED.fg()),
                        Span::raw(" "),
                        Span::styled(branch.clone(), th::TEXT.fg()),
                    ],
                    vec![],
                    RowState::Rest,
                )],
                None,
            ));
            let st = state_of(&self.panel, self.hover, Act::Changes, false);
            body.push((
                vec![row(
                    vec![
                        Span::styled(icon(Icon::File), th::MUTED.fg()),
                        Span::raw(" "),
                        Span::styled("Changes", th::SECONDARY.fg()),
                    ],
                    vec![
                        Span::styled(format!("+{}", git.added), th::OK.fg()),
                        Span::raw(" "),
                        Span::styled(format!("−{}", git.removed), th::ERROR.fg()),
                    ],
                    st,
                )],
                Some(Act::Changes),
            ));
        }
        // The agents: a bounded list (see the module doc), scrolled when it does not fit.
        let used: usize = body.iter().map(|(l, _)| l.len()).sum();
        // What the list leaves out: the borders, the rule and the header over it, and the hints.
        let keep = 2 + 2 + 1;
        let room = usize::from(chat.height)
            .saturating_sub(used + keep)
            .min(LIST_MAX);
        self.panel.rows.clear();
        let listed = !agents.is_empty() && room >= 2;
        if listed {
            body.push((vec![rule()], None));
            let running = agents
                .iter()
                .filter(|(_, s)| s.status() == Status::Running)
                .count();
            let mut all = self.agent_lines(&agents, now, inner_w);
            if let Some(n) = self.panel.reseat.take()
                && let Some(at) = self.panel.rows.iter().position(|r| *r == n)
            {
                self.panel.sel = at;
                all = self.agent_lines(&agents, now, inner_w);
            }
            // One line of the room says what is below when the list does not fit.
            let view = if all.len() > room { room - 1 } else { room };
            let mut top = self.panel.top.min(all.len().saturating_sub(view));
            if self.panel.focus && !self.panel.free {
                let sel = Some(self.panel.sel);
                if let (Some(first), Some(last)) = (
                    all.iter().position(|(_, n)| *n == sel),
                    all.iter().rposition(|(_, n)| *n == sel),
                ) {
                    if first < top {
                        top = first;
                    } else if last >= top + view {
                        top = last + 1 - view;
                    }
                }
            }
            self.panel.top = top;
            // The label of the sidebar (`THREADS`): capitals, muted; the counts on the right.
            let done = agents.len() - running;
            let mut count = match (running, done) {
                (r, 0) => format!("{r} running"),
                (0, d) => format!("{d} done"),
                (r, d) => format!("{r} running · {d} done"),
            };
            if top > 0 {
                count = format!("↑ {top} · {count}");
            }
            body.push((
                vec![row(
                    vec![Span::styled("AGENTS", th::MUTED.fg())],
                    vec![Span::styled(count, th::MUTED.fg())],
                    RowState::Rest,
                )],
                None,
            ));
            let below = all.len().saturating_sub(top + view);
            let mut group: Vec<(Vec<Line<'static>>, Option<Act>)> = vec![];
            for (line, nav) in all.into_iter().skip(top).take(view) {
                match group.last_mut() {
                    Some((lines, act)) if nav.is_some() && *act == nav.map(Act::Row) => {
                        lines.push(line)
                    }
                    _ => group.push((vec![line], nav.map(Act::Row))),
                }
            }
            body.append(&mut group);
            if below > 0 {
                body.push((
                    vec![Line::styled(format!("   ↓ {below} more"), th::FAINT.fg())],
                    None,
                ));
            }
            // What the keys do, under the list.
            let keys = if self.panel.focus {
                "↑↓ move · Enter open · Esc back"
            } else {
                "Ctrl+Shift+a keys · Enter open"
            };
            body.push((
                vec![row(
                    vec![Span::styled(keys, th::MUTED.fg())],
                    vec![],
                    RowState::Rest,
                )],
                None,
            ));
        }

        let h = (body.iter().map(|(l, _)| l.len()).sum::<usize>() as u16 + 2).min(chat.height);
        let rect = Rect::new(x, chat.y, w, h);
        f.render_widget(Clear, rect);
        th::wash(f.buffer_mut(), rect);
        f.buffer_mut().set_style(rect, th::RAISED.bg_style());
        let border = if self.panel.focus {
            th::ACCENT
        } else {
            th::BORDER_FOCUS
        };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(border.fg());
        let inside = block.inner(rect);
        f.render_widget(block, rect);
        let mut y = inside.y;
        for (lines, act) in body {
            let n = lines.len() as u16;
            if y + n > inside.bottom() {
                break;
            }
            if let Some(act) = act {
                self.hit(Rect::new(inside.x, y, inside.width, n), Hit::Panel(act));
            }
            for l in lines {
                f.render_widget(l, Rect::new(inside.x, y, inside.width, 1));
                y += 1;
            }
        }
        // The way out, at the right end of the first row: a click hides the card for good.
        let hide = Rect::new(inside.right().saturating_sub(7), inside.y, 6, 1);
        self.hit(hide, Hit::Panel(Act::Hide));
        self.panel.rect = rect;
        self.panel.sel = self.panel.sel.min(self.panel.rows.len().saturating_sub(1));
    }

    // ---- keys and clicks ---------------------------------------------------------------------

    /// `Ctrl+Shift+a`: show the card, give it the keys when it has agents, hide it.
    pub(super) fn panel_toggle(&mut self) {
        if self.panel.rect.width == 0 {
            if self.panel.room < MIN {
                self.status = format!("the card needs {MIN} columns");
                return;
            }
            self.panel_hide(false);
        } else if !self.panel.focus && !self.panel.rows.is_empty() {
            self.panel.focus = true;
            self.side.focus = false;
        } else {
            self.panel_hide(true);
        }
    }

    /// Hides the card or brings it back, and keeps the choice (the `agent_card` setting).
    fn panel_hide(&mut self, hide: bool) {
        (self.panel.hidden, self.panel.focus) = (hide, false);
        let v = if hide { "hidden" } else { "shown" };
        if let Err(e) = super::state::write_key(&self.home, "agent_card", v) {
            self.status = format!("cannot save the choice: {e}");
        } else if hide {
            // The way back, said once where the hidden card was.
            self.toast("agent card hidden · Ctrl+Shift+a brings it back".into());
        }
    }

    /// A key for the card; `false`: it is not for it.
    pub(super) fn panel_key(&mut self, k: KeyEvent) -> bool {
        if self.screen != Screen::Thread {
            return false;
        }
        let m = k.modifiers;
        if super::keys::ctrl_shift(k) == Some('a') {
            self.panel_toggle();
            return true;
        }
        if !self.panel.focus {
            return false;
        }
        if self.panel.rect.width == 0
            || self.side.focus
            || m.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            self.panel.focus = false;
            return false;
        }
        let last = self.panel.rows.len().saturating_sub(1);
        // The cursor moved: the list follows it again.
        self.panel.free = false;
        match k.code {
            KeyCode::Up => self.panel.sel = self.panel.sel.saturating_sub(1),
            KeyCode::Down => self.panel.sel = (self.panel.sel + 1).min(last),
            KeyCode::PageUp => self.panel.sel = self.panel.sel.saturating_sub(5),
            KeyCode::PageDown => self.panel.sel = (self.panel.sel + 5).min(last),
            KeyCode::Home => self.panel.sel = 0,
            KeyCode::End => self.panel.sel = last,
            KeyCode::Enter => self.panel_act(Act::Row(self.panel.sel)),
            KeyCode::Esc => self.panel.focus = false,
            // What is typed goes to the prompt.
            _ => {
                self.panel.focus = false;
                return false;
            }
        }
        true
    }

    /// The wheel over the card scrolls the list of agents; `false`: the pointer is elsewhere.
    pub(super) fn panel_wheel(&mut self, at: Position, up: bool) -> bool {
        let p = &mut self.panel;
        if p.rect.width == 0 || !p.rect.contains(at) {
            return false;
        }
        p.top = if up {
            p.top.saturating_sub(STEP)
        } else {
            p.top + STEP
        };
        p.free = true;
        true
    }

    pub(super) fn panel_act(&mut self, act: Act) {
        match act {
            Act::Editor => self.open_editor(),
            Act::Changes => self.open_diff(),
            Act::Hide => self.panel_hide(true),
            Act::Row(i) => {
                self.panel.sel = i;
                self.panel.free = false;
                match self.panel.rows.get(i).cloned() {
                    Some(Nav::Agent(_)) => self.open_agent(i),
                    Some(Nav::Head) => {
                        let p = &mut self.panel;
                        let open = p.done_open.unwrap_or(p.done_by_default);
                        p.done_open = Some(!open);
                    }
                    Some(Nav::More(g)) => {
                        let open = &mut self.panel.more[g as usize];
                        *open = !*open;
                        // Closed again: the cursor goes with the row that took its place.
                        if !*open {
                            self.panel.reseat = Some(Nav::More(g));
                        }
                    }
                    None => {}
                }
            }
        }
    }

    /// The thread's directory in an editor on this machine.
    fn open_editor(&mut self) {
        let Some(t) = self.cur() else { return };
        if self.host_of(&t.id).is_some() || crate::conn::current().is_remote() {
            self.status = "Open in editor needs a thread on this machine".into();
            return;
        }
        let dir = t.cwd.clone();
        match editors(std::env::var("VISUAL").ok())
            .into_iter()
            .find(|e| launch(e, &dir))
        {
            Some(e) => self.toast(format!(
                "Opened in {}",
                e.split_whitespace().next().unwrap_or(&e)
            )),
            None => self.status = "no editor to open it in ($VISUAL, code)".into(),
        }
    }

    // ---- the view of an agent ----------------------------------------------------------------

    fn open_agent(&mut self, i: usize) {
        let (Some(Nav::Agent(id)), Some(thread)) =
            (self.panel.rows.get(i).cloned(), self.current.clone())
        else {
            return;
        };
        let Some(s) = self
            .agents()
            .into_iter()
            .find(|(a, _)| *a == id)
            .map(|(_, s)| s)
        else {
            return;
        };
        let title = format!("Agent · {}", clip(&s.desc, 60));
        self.panel.view = Some(View {
            thread,
            agent: id,
            title: title.clone(),
            path: s.output.clone(),
            offset: None,
            lines: vec![],
            skipped: false,
            busy: false,
            last: None,
            closed: false,
            more: false,
            err: None,
            seen: usize::MAX,
        });
        self.panel.focus = false;
        let mut v = Viewer::new(&title, String::new());
        v.label = "Agent";
        v.sub = s.desc.clone();
        v.meta = agent_state(&s, self.ripd_now());
        v.kind = Kind::Agent;
        // From the start, which is what a finished agent is read from; a running one is followed.
        v.top = if s.status() == Status::Running {
            usize::MAX
        } else {
            0
        };
        self.overlay = Some(Overlay::Viewer(v));
        self.view_text();
        self.tail_ask();
    }

    /// The text of the open view, from what is known now, into the layer (staying at the end if it
    /// was there). The layer draws the events it is made of, the text is what `y` copies.
    fn view_text(&mut self) {
        let Some(v) = &mut self.panel.view else {
            return;
        };
        let evs = self.events.get(&v.thread).map_or(&[][..], Vec::as_slice);
        v.seen = evs.len();
        let (text, src) = match (&v.path, &v.err, v.lines.is_empty()) {
            (Some(_), Some(e), true) => (format!("The transcript cannot be read: {e}\n"), None),
            (Some(_), _, true) => ("Reading the transcript…\n".to_string(), None),
            (Some(_), ..) => (
                transcript(&v.lines, v.skipped),
                Some(tail_events(&v.thread, &v.lines, v.skipped)),
            ),
            (None, ..) => {
                let own = call_events(evs, &v.agent);
                (calls(&own), Some(own))
            }
        };
        if let Some(Overlay::Viewer(w)) = &mut self.overlay
            && w.title == v.title
        {
            let end = w.at_end();
            w.show(text, src);
            if end {
                w.top = usize::MAX;
            }
        }
    }

    /// Asks ripd for the next lines of the open view's transcript.
    fn tail_ask(&mut self) {
        let Some(v) = &mut self.panel.view else {
            return;
        };
        let Some(path) = v.path.clone().filter(|_| !v.busy && v.err.is_none()) else {
            return;
        };
        let (thread, agent, offset) = (v.thread.clone(), v.agent.clone(), v.offset);
        v.busy = true;
        v.last = Some(Instant::now());
        if cfg!(test) {
            return;
        }
        let (host, id) = self.unscope(&thread);
        if host.is_some_and(|i| !self.peers[i].up) {
            return;
        }
        let (dial, id, tx) = (self.dial_of(host), id.to_string(), self.tx.clone());
        std::thread::spawn(move || {
            let got = dial()
                .and_then(|mut c| {
                    c.call(
                        "agent.tail",
                        json!({"thread": id, "path": path, "offset": offset}),
                    )
                })
                .map_err(|e| format!("{e:#}"))
                .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()));
            let _ = tx.send(Msg::Panel(Box::new(Reply::Tail(thread, agent, got))));
        });
    }

    /// The answer was cut at what one holds: asks for the rest, at once.
    fn tail_more(&mut self) {
        if self.panel.view.as_ref().is_some_and(|v| v.more) {
            self.tail_ask();
        }
    }

    // ---- git ---------------------------------------------------------------------------------

    /// Ask ripd for the git state of thread `key`. One question at a time: another meanwhile is
    /// asked again once, when the answer is in.
    pub(super) fn panel_git(&mut self, key: &str) {
        if self.panel.asking {
            self.panel.again = true;
            return;
        }
        let (host, id) = self.unscope(key);
        if host.is_some_and(|i| !self.peers[i].up) {
            return;
        }
        self.panel.asking = true;
        if cfg!(test) {
            return;
        }
        let (dial, id, key, tx) = (
            self.dial_of(host),
            id.to_string(),
            key.to_string(),
            self.tx.clone(),
        );
        std::thread::spawn(move || {
            let got = dial()
                .and_then(|mut c| c.call("thread.git", json!({"thread": id})))
                .ok()
                .and_then(|v| serde_json::from_value(v).ok());
            let _ = tx.send(Msg::Panel(Box::new(Reply::Git(key, got))));
        });
    }

    /// An event of the open thread: what makes git worth asking again.
    pub(super) fn panel_event(&mut self, e: &Event) {
        if self.current.as_deref() != Some(&e.thread) {
            return;
        }
        // The replay of a thread that is opened is not news.
        if self.ripd_now() - e.ts > 120_000 {
            return;
        }
        let id = e.payload["id"].as_str().unwrap_or_default();
        match e.kind {
            EventKind::ToolCall
                if e.payload["name"]
                    .as_str()
                    .is_some_and(|n| WRITES.contains(&n)) =>
            {
                self.panel.writing.insert(id.into());
            }
            EventKind::ToolResult if self.panel.writing.remove(id) => self.panel_git(&e.thread),
            EventKind::StateChanged
                if matches!(e.payload["state"].as_str(), Some("idle" | "failed")) =>
            {
                self.panel_git(&e.thread)
            }
            _ => {}
        }
    }

    /// A thread was opened: its git state is asked again.
    pub(super) fn panel_opened(&mut self, key: &str) {
        self.panel.view = None;
        self.panel_git(key);
    }

    pub(super) fn panel_reply(&mut self, r: Reply) {
        match r {
            Reply::Git(key, got) => {
                self.panel.asking = false;
                // An answer that failed still ends the wait: the card shows what it knew.
                let g =
                    got.unwrap_or_else(|| self.panel.git.get(&key).cloned().unwrap_or_default());
                self.panel.git.insert(key, g);
                self.panel.dirty = true;
                if std::mem::take(&mut self.panel.again)
                    && let Some(k) = self.current.clone()
                {
                    self.panel_git(&k);
                }
            }
            Reply::Tail(thread, agent, got) => {
                let Some(v) = self
                    .panel
                    .view
                    .as_mut()
                    .filter(|v| v.thread == thread && v.agent == agent)
                else {
                    return;
                };
                v.busy = false;
                let mut first = false;
                match got {
                    Ok(t) => {
                        if t.fresh {
                            v.lines.clear();
                        }
                        v.skipped = if t.fresh { t.skipped } else { v.skipped };
                        v.lines.extend(t.lines);
                        let n = v.lines.len().saturating_sub(KEEP);
                        v.lines.drain(..n);
                        v.skipped |= n > 0;
                        first = v.offset.is_none();
                        v.more = t.offset < t.len;
                        v.offset = Some(t.offset);
                    }
                    Err(e) => v.err = Some(e),
                }
                // A long transcript comes in pages: the first one is shown at once, the rest when
                // the last is in (the rows are made again for each page else).
                if first || !self.panel.view.as_ref().is_some_and(|v| v.more) {
                    self.view_text();
                }
                self.tail_more();
                self.panel.dirty = true;
            }
        }
    }

    /// The loop's turn for the card: asks for what is missing, keeps the open view alive. `true`:
    /// draw again.
    pub(super) fn panel_poll(&mut self) -> bool {
        let mut dirty = std::mem::take(&mut self.panel.dirty);
        // The card is there and knows nothing of git yet (it was shown by hand, or resized in).
        if self.panel.rect.width > 0
            && let Some(k) = self.current.clone()
            && !self.panel.git.contains_key(&k)
            && !self.panel.asking
        {
            self.panel_git(&k);
        }
        // The title row of the open view says how long the agent has been at it.
        if let Some(v) = &self.panel.view {
            let (agent, title) = (v.agent.clone(), v.title.clone());
            let meta = self
                .agents()
                .iter()
                .find(|(a, _)| *a == agent)
                .map(|(_, s)| agent_state(s, self.ripd_now()));
            if let (Some(m), Some(Overlay::Viewer(w))) = (meta, &mut self.overlay)
                && w.title == title
                && w.meta != m
            {
                w.meta = m;
                dirty = true;
            }
        }
        let Some((title, agent, thread, has_path, seen)) = self.panel.view.as_ref().map(|v| {
            (
                v.title.clone(),
                v.agent.clone(),
                v.thread.clone(),
                v.path.is_some(),
                v.seen,
            )
        }) else {
            return dirty;
        };
        if !matches!(&self.overlay, Some(Overlay::Viewer(w)) if w.title == title) {
            self.panel.view = None;
            return dirty;
        }
        if !has_path {
            // The tool calls of an agent in the stream: the layer follows the events.
            if self.events.get(&thread).map_or(0, Vec::len) != seen {
                self.view_text();
                dirty = true;
            }
            return dirty;
        }
        let running = self
            .agents()
            .iter()
            .any(|(a, s)| *a == agent && s.status() == Status::Running);
        let Some(v) = &mut self.panel.view else {
            return dirty;
        };
        // One more read after it ended, for what it did last; then no more.
        if !running {
            if v.closed {
                return dirty;
            }
            v.closed = true;
        } else if v.last.is_some_and(|t| t.elapsed() < TAIL_EVERY) {
            return dirty;
        }
        v.busy = false;
        self.tail_ask();
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests_look::{app, draw, ev, open, text};
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rip_proto::State;
    use serde_json::json;

    const T: &str = "a0000000-1";
    const NOW: i64 = 95_000;

    fn call(
        seq: u64,
        id: &str,
        name: &str,
        input: serde_json::Value,
        parent: Option<&str>,
    ) -> Event {
        let mut p = json!({"id": id, "name": name, "input": input});
        if let Some(parent) = parent {
            p["parent"] = parent.into();
        }
        ev(T, seq, EventKind::ToolCall, p)
    }

    fn line(kind: &str, name: &str, text: &str) -> AgentLine {
        AgentLine {
            kind: kind.into(),
            name: name.into(),
            text: text.into(),
            input: serde_json::Value::Null,
        }
    }

    /// A thread with one agent at work (two tool calls so far), one that finished, and one in the
    /// background whose transcript is a file. The listener is returned to keep the connection.
    fn thread_with_agents() -> (App, std::os::unix::net::UnixListener) {
        let (mut a, l) = app();
        a.now_ms = Some(NOW);
        open(&mut a, T, State::Running);
        a.panel.hidden = false;
        a.panel.git.insert(
            T.into(),
            GitInfo {
                branch: Some("feature/card".into()),
                added: 12,
                removed: 3,
            },
        );
        let evs = vec![
            ev(T, 1, EventKind::UserMsg, json!({"text": "fix it"})),
            call(
                2,
                "ag1",
                "Agent",
                json!({"description": "Map the query paths", "prompt": "Find every query path.\nList the handlers first."}),
                None,
            ),
            call(
                3,
                "g1",
                "Grep",
                json!({"pattern": "fn handle"}),
                Some("ag1"),
            ),
            call(
                4,
                "r1",
                "Read",
                json!({"file_path": "src/db.rs"}),
                Some("ag1"),
            ),
            ev(
                T,
                5,
                EventKind::Task,
                json!({"id": "ag2", "status": "running", "description": "Write the tests"}),
            ),
            ev(
                T,
                6,
                EventKind::Task,
                json!({"id": "ag2", "status": "completed", "duration_ms": 14_000}),
            ),
            call(
                7,
                "ag3",
                "Agent",
                json!({"description": "Scan in the background"}),
                None,
            ),
            ev(
                T,
                8,
                EventKind::ToolResult,
                json!({"id": "ag3", "content": "launched\noutput_file: /tmp/c/tasks/a3.output\nDo NOT read"}),
            ),
            ev(
                T,
                9,
                EventKind::Task,
                json!({"id": "ag3", "status": "running", "background": true}),
            ),
        ];
        a.events.insert(T.into(), evs);
        (a, l)
    }

    fn render(a: &mut App, w: u16, h: u16) -> String {
        text(&th::scoped(th::Theme::Terminal, || draw(a, w, h)))
    }

    fn ctrl_shift_a(a: &mut App) {
        a.key(KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
    }

    fn press(a: &mut App, code: KeyCode) {
        a.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// The four views of the design as colour dumps (`RIP_DUMP_DIR=… cargo test dump_the_views`).
    #[test]
    fn the_card_the_agent_view_and_the_tools_view_match_the_design() {
        // With RIP_DUMP_DIR set the frames are also saved (for the PNGs next to the Figma ones).
        let dir = std::env::var("RIP_DUMP_DIR")
            .ok()
            .map(std::path::PathBuf::from);
        let save = |name: &str, buf: &ratatui::buffer::Buffer| {
            let Some(dir) = &dir else { return };
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(
                dir.join(format!("{name}.ansi.txt")),
                super::super::tests_design::ansi(buf),
            )
            .unwrap();
        };
        let at = |seq: u64, ts: i64, kind, p| Event {
            thread: T.into(),
            seq,
            ts,
            kind,
            payload: p,
        };
        let (mut a, _l) = app();
        a.now_ms = Some(NOW);
        open(&mut a, T, State::Running);
        a.panel.hidden = false;
        a.panel.git.insert(
            T.into(),
            GitInfo {
                branch: Some("main".into()),
                added: 12,
                removed: 3,
            },
        );
        let numbered = |n: usize| {
            (1..=n)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut evs = vec![
            ev(
                T,
                1,
                EventKind::UserMsg,
                json!({"text": "Audit the modules of the compiler."}),
            ),
            ev(
                T,
                2,
                EventKind::AgentText,
                json!({"text": "Splitting the audit: a thread per module, and subagents for what they share."}),
            ),
        ];
        for (i, d) in [
            "Map the query paths",
            "Find the callers of events_of",
            "Check the error enums",
        ]
        .iter()
        .enumerate()
        {
            evs.push(ev(
                T,
                10 + 2 * i as u64,
                EventKind::Task,
                json!({"id": format!("d{i}"), "status": "running", "description": d}),
            ));
            evs.push(ev(
                T,
                11 + 2 * i as u64,
                EventKind::Task,
                json!({"id": format!("d{i}"), "status": "completed", "duration_ms": 4_000}),
            ));
        }
        // The agent at work: its prompt, what it read and ran.
        let agent = "w1";
        evs.push(at(
            30,
            1_000,
            EventKind::ToolCall,
            json!({"id": agent, "name": "Agent", "input": {
                "description": "Write up the audit while the threads finish",
                "prompt": "Write up the audit in docs/AUDIT.md while the module threads finish: one section per module, link each thread's report, list the open questions at the end."}}),
        ));
        let child = |seq: u64, ts: i64, id: &str, name: &str, input| {
            at(
                seq,
                ts,
                EventKind::ToolCall,
                json!({"id": id, "name": name, "input": input, "parent": agent}),
            )
        };
        let res = |seq: u64, ts: i64, id: &str, content: &str| {
            at(
                seq,
                ts,
                EventKind::ToolResult,
                json!({"id": id, "content": content, "is_error": false, "parent": agent}),
            )
        };
        evs.push(at(31, 1_100, EventKind::AgentText, json!({"text": "I'll read the current notes first, then collect what the threads found.", "parent": agent})));
        evs.push(child(
            32,
            1_200,
            "c1",
            "Read",
            json!({"file_path": "docs/AUDIT.md"}),
        ));
        evs.push(res(33, 1_300, "c1", &numbered(40)));
        evs.push(child(
            34,
            1_400,
            "c2",
            "Grep",
            json!({"pattern": "TODO", "path": "src/"}),
        ));
        evs.push(res(
            35,
            1_500,
            "c2",
            "src/lib.rs:3: // TODO: split the resolver pass",
        ));
        evs.push(child(
            36,
            1_600,
            "c3",
            "Bash",
            json!({"command": "cd ~/work/compiler && cargo test --lib 2>&1 | tail -n 40"}),
        ));
        evs.push(res(37, 4_000, "c3", &format!("running 41 tests\ntest lexer::empty_input ... ok\ntest parser::precedence ... ok\n{}", numbered(39))));
        evs.push(at(38, 4_100, EventKind::AgentText, json!({"text": "All 41 tests pass. The audit has 11 sections and 3 open questions.", "parent": agent})));
        a.events.insert(T.into(), evs);

        // 05: the card.
        a.side.shown = true;
        a.side.manual = true;
        let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 150, 32));
        save("05-card", &buf);
        let shown = render(&mut a, 150, 32);
        for want in [
            "AGENTS",
            "1 running · 3 done",
            "[hide]",
            "Ctrl+Shift+a keys · Enter open",
        ] {
            assert!(shown.contains(want), "05 {want}\n{shown}");
        }

        // 06: the agent view.
        let i = a
            .panel
            .rows
            .iter()
            .position(|r| *r == Nav::Agent(agent.into()))
            .expect("the agent is a row");
        a.panel_act(Act::Row(i));
        let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 150, 32));
        save("06-agent", &buf);
        let shown = render(&mut a, 150, 32);
        for want in [
            "Agent  Write up the audit",
            "PROMPT FROM THE THREAD",
            "⋯ 40 more lines",
            "[×]",
        ] {
            assert!(shown.contains(want), "06 {want}\n{shown}");
        }
        a.overlay = None;
        a.panel.view = None;

        // 07: the tools of a turn.
        let mut evs = vec![ev(T, 1, EventKind::UserMsg, json!({"text": "go"}))];
        let tcall = |seq: u64, ts: i64, id: &str, name: &str, input| {
            at(
                seq,
                ts,
                EventKind::ToolCall,
                json!({"id": id, "name": name, "input": input}),
            )
        };
        let tres = |seq: u64, ts: i64, id: &str, content: &str| {
            at(
                seq,
                ts,
                EventKind::ToolResult,
                json!({"id": id, "content": content, "is_error": false}),
            )
        };
        evs.push(tcall(2, 1_000, "b1", "Bash", json!({"command": "cd ~/work/compiler && python3 - <<'EOF'\nimport json, pathlib\nmods = sorted(p.name for p in pathlib.Path('src').iterdir() if p.is_dir())\nprint(json.dumps({\"modules\": mods}))\nEOF"})));
        evs.push(tres(
            3,
            1_400,
            "b1",
            &format!(
                "{{\"modules\": [\"cli\", \"codegen\", \"config\", \"errors\", \"lexer\", …]}}\n{}",
                numbered(11)
            ),
        ));
        evs.push(tcall(4, 2_000, "t1", "thread_create", json!({"prompt": "Audit the parser module: error recovery, precedence, tests.", "cwd": "~/work/compiler", "worktree": true, "agent": "claude"})));
        evs.push(tres(5, 2_100, "t1", "thread f2e53b3e"));
        evs.push(tcall(
            6,
            3_000,
            "r1",
            "Read",
            json!({"file_path": "src/parser/mod.rs"}),
        ));
        evs.push(tres(7, 3_100, "r1", &numbered(312)));
        evs.push(tcall(
            8,
            4_000,
            "g1",
            "Grep",
            json!({"pattern": "fn parse_"}),
        ));
        evs.push(tres(9, 4_100, "g1", &numbered(18)));
        a.events.insert(T.into(), evs);
        a.open_output(None);
        let buf = th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 150, 32));
        save("07-tools", &buf);
        let shown = render(&mut a, 150, 32);
        for want in ["Tools  · turn 1", "4 calls", "⋯ 9 more lines", "[×]"] {
            assert!(shown.contains(want), "07 {want}\n{shown}");
        }
    }

    fn view_text(a: &App) -> String {
        match &a.overlay {
            Some(Overlay::Viewer(v)) => v.text.clone(),
            _ => panic!("no view"),
        }
    }

    #[test]
    fn the_card_floats_at_the_right_of_a_wide_thread_beside_the_transcript() {
        for (w, h) in [(120u16, 40u16), (160, 45)] {
            let (mut a, _l) = thread_with_agents();
            let screen = render(&mut a, w, h);
            let rows: Vec<&str> = screen.lines().collect();
            // The column (not the byte) a needle starts at, and its row.
            let at = |needle: &str| {
                rows.iter()
                    .filter_map(|r| r.find(needle).map(|x| (r[..x].chars().count(), *r)))
                    .max_by_key(|(x, _)| *x)
                    .unwrap_or_else(|| panic!("no {needle:?} in\n{screen}"))
            };
            // The machine, the editor, the branch and the changes, the agents with what each does.
            let (card_x, _) = at("Open in editor");
            for needle in [
                "feature/card",
                "Changes",
                "+12",
                "−3",
                "AGENTS",
                "2 running",
                "Map the query p",
                "Write the tests",
                "Scan in the bac",
                "1m35s",
                "14s",
                "running · 1m35s",
            ] {
                assert!(
                    at(needle).0 + 6 >= card_x,
                    "{w}: {needle} is in the card\n{screen}"
                );
            }
            // The transcript (the same agents as lines) ends before the card, and the prompt and the footer keep the width.
            let (user_x, user) = at("fix it");
            assert!(user_x < card_x, "{screen}");
            assert!(!user.contains("fix it") || user_x < card_x, "{screen}");
            let prompt = rows.iter().find(|r| r.contains('╭')).unwrap();
            assert!(prompt.chars().count() >= w as usize - 3, "{w}\n{screen}");
            assert!(a.panel.rect.width >= NARROW && a.panel.rect.right() < w);
        }
    }

    #[test]
    fn there_is_no_card_on_a_narrow_terminal_and_ctrl_shift_a_shows_gives_the_keys_and_hides_it() {
        let (mut a, _l) = thread_with_agents();
        assert!(!render(&mut a, 100, 40).contains("Open in editor"));
        assert_eq!(a.panel.rect.width, 0);
        // Hidden by hand on a narrow terminal: the key says why it does nothing.
        a.panel.hidden = true;
        ctrl_shift_a(&mut a);
        assert!(a.status.contains("110 columns"), "{}", a.status);
        a.panel.hidden = false;
        // Wide: Ctrl+Shift+a gives the keys to the card, and once more hides it.
        assert!(render(&mut a, 120, 40).contains("Open in editor"));
        ctrl_shift_a(&mut a);
        assert!(a.panel.focus);
        assert!(render(&mut a, 120, 40).contains("Enter open · Esc back"));
        ctrl_shift_a(&mut a);
        assert!(!render(&mut a, 120, 40).contains("Open in editor"));
        ctrl_shift_a(&mut a);
        assert!(render(&mut a, 120, 40).contains("Open in editor"));
        assert!(!a.panel.focus);
    }

    /// Ctrl+Shift+letter is the shortcut (Alt+letter types the Polish letters on a Mac), in both
    /// forms a terminal may report it, and the plain Ctrl handler of the same letter stays out.
    #[test]
    fn ctrl_shift_letters_are_shortcuts_in_both_case_forms_and_not_the_plain_ctrl_ones() {
        let cs = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        let (mut a, l) = thread_with_agents();
        let rx = super::super::tests_feel::serving(l, |_, _| json!({}));
        render(&mut a, 120, 40);
        for c in ['a', 'A'] {
            let hidden = a.panel.hidden;
            a.key(KeyEvent::new(KeyCode::Char(c), cs));
            assert!(a.panel.focus || a.panel.hidden != hidden, "{c}");
            a.key(KeyEvent::new(KeyCode::Char(c), cs));
            render(&mut a, 120, 40);
        }
        assert_eq!(
            super::super::keys::ctrl_shift(KeyEvent::new(
                KeyCode::Char('H'),
                KeyModifiers::CONTROL
            )),
            Some('h')
        );
        assert_eq!(
            super::super::keys::ctrl_shift(KeyEvent::new(
                KeyCode::Char('h'),
                KeyModifiers::CONTROL
            )),
            None
        );
        assert_eq!(
            super::super::keys::ctrl_shift(KeyEvent::new(
                KeyCode::Char('h'),
                cs | KeyModifiers::ALT
            )),
            None
        );
        a.remember("an earlier message");
        for c in ['h', 'H'] {
            a.key(KeyEvent::new(KeyCode::Char(c), cs));
            assert!(matches!(a.overlay, Some(Overlay::Rows(_))), "{c}");
            a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            assert!(a.overlay.is_none());
        }
        for c in ['n', 'N', 'p', 'P'] {
            a.key(KeyEvent::new(KeyCode::Char(c), cs));
            // Not a new thread (Ctrl+n), not the model picker (Ctrl+p).
            assert!(a.overlay.is_none(), "{c}");
            assert_eq!(a.current.as_deref(), Some(T), "{c}");
        }
        while let Ok((method, _)) = rx.try_recv() {
            assert_ne!(method, "thread.create");
        }
    }

    #[test]
    fn the_x_on_the_card_hides_it_for_good_and_the_conversation_gets_the_width_back() {
        let (mut a, _l) = thread_with_agents();
        let shown = render(&mut a, 140, 40);
        let chat_w = |a: &App| a.chat_at.0.width;
        let narrow = chat_w(&a);
        assert!(
            shown.contains("Open in editor") && shown.contains("[hide]"),
            "{shown}"
        );
        let (r, _) = a
            .hits
            .borrow()
            .iter()
            .find(|(_, h)| *h == Hit::Panel(Act::Hide))
            .copied()
            .expect("the × is a hit target");
        a.panel_act(Act::Hide);
        let hidden = render(&mut a, 140, 40);
        assert!(!hidden.contains("Open in editor"));
        // The way back is said where the card was.
        assert!(hidden.contains("Ctrl+Shift+a brings it back"), "{hidden}");
        assert!(chat_w(&a) > narrow, "{} > {narrow} ({r:?})", chat_w(&a));
        // Kept: the setting says hidden, a fresh start reads it, Ctrl+Shift+a brings it back (and says so).
        assert_eq!(
            rip_proto::config_value(&a.home, "agent_card").as_deref(),
            Some("hidden")
        );
        let row = super::super::settings::ROWS
            .iter()
            .find(|r| r.key == "agent_card")
            .unwrap();
        assert_eq!(super::super::settings::read(&a.home, row), "hidden");
        a.panel.hidden = false;
        a.load_settings();
        assert!(a.panel.hidden);
        ctrl_shift_a(&mut a);
        assert!(render(&mut a, 140, 40).contains("Open in editor"));
        assert_eq!(
            rip_proto::config_value(&a.home, "agent_card").as_deref(),
            Some("shown")
        );
        // The Settings row does the same as the ×.
        a.apply_setting("agent_card", "hidden");
        assert!(!render(&mut a, 140, 40).contains("Open in editor"));
    }

    #[test]
    fn enter_on_an_agent_opens_what_it_did_and_esc_closes_it() {
        let (mut a, _l) = thread_with_agents();
        render(&mut a, 120, 40);
        // Running agents come first, then the finished ones under their header (open: there are few).
        let agent = |id: &str| Nav::Agent(id.into());
        assert_eq!(
            a.panel.rows,
            [agent("ag1"), agent("ag3"), Nav::Head, agent("ag2")]
        );
        ctrl_shift_a(&mut a);
        press(&mut a, KeyCode::Down);
        press(&mut a, KeyCode::Up);
        press(&mut a, KeyCode::Enter);
        let Some(Overlay::Viewer(v)) = &a.overlay else {
            panic!("no view");
        };
        assert_eq!(v.title, "Agent · Map the query paths");
        let t = view_text(&a);
        assert!(
            t.contains("▸ Grep  fn handle") && t.contains("▸ Read  src/db.rs"),
            "{t}"
        );
        // The stream gives the agent a third call: the open view follows it.
        a.events.get_mut(T).unwrap().push(call(
            9,
            "b1",
            "Bash",
            json!({"command": "cargo test"}),
            Some("ag1"),
        ));
        assert!(a.panel_poll());
        assert!(view_text(&a).contains("▸ Bash  cargo test"));
        press(&mut a, KeyCode::Esc);
        assert!(a.overlay.is_none());
        a.panel_poll();
        assert!(a.panel.view.is_none());
        // A click on a row does what Enter does: the card's hit areas are the editor, the changes
        // and then the agents.
        render(&mut a, 120, 40);
        assert!(
            a.hit_named("panel:3")
                .is_some_and(|(_, h)| h == Hit::Panel(Act::Row(0)))
        );
        a.panel_act(Act::Row(0));
        assert!(matches!(a.overlay, Some(Overlay::Viewer(_))));
    }

    #[test]
    fn a_background_agent_is_read_from_its_transcript_as_the_answers_come() {
        let (mut a, _l) = thread_with_agents();
        render(&mut a, 120, 40);
        let at = a
            .panel
            .rows
            .iter()
            .position(|r| *r == Nav::Agent("ag3".into()))
            .unwrap();
        a.panel_act(Act::Row(at));
        let v = a.panel.view.as_ref().unwrap();
        assert_eq!(v.path.as_deref(), Some("/tmp/c/tasks/a3.output"));
        assert!(v.busy, "the first question is out");
        let first = AgentTail {
            lines: vec![line("tool", "Bash", "ls | wc -l"), line("result", "", "42")],
            offset: 100,
            fresh: true,
            skipped: true,
            ..Default::default()
        };
        a.panel_reply(Reply::Tail(T.into(), "ag3".into(), Ok(first)));
        let t = view_text(&a);
        assert!(t.contains("earlier work is not shown"), "{t}");
        assert!(t.contains("▸ Bash  ls | wc -l\n    42"), "{t}");
        // The view sits at the end and stays there while the transcript grows.
        render(&mut a, 120, 20);
        let more = AgentTail {
            lines: vec![line("text", "", "Done counting.")],
            offset: 160,
            ..Default::default()
        };
        a.panel_reply(Reply::Tail(T.into(), "ag3".into(), Ok(more)));
        let t = view_text(&a);
        assert!(
            t.contains("▸ Bash") && t.contains("  Done counting."),
            "{t}"
        );
        assert_eq!(a.panel.view.as_ref().unwrap().offset, Some(160));
        let Some(Overlay::Viewer(v)) = &a.overlay else {
            panic!()
        };
        assert_eq!(v.top, usize::MAX);
        // A transcript that cannot be read says so, and is not asked for again.
        a.panel.view.as_mut().unwrap().lines.clear();
        a.panel_reply(Reply::Tail(T.into(), "ag3".into(), Err("not there".into())));
        assert!(view_text(&a).contains("cannot be read: not there"));
        a.panel_poll();
        assert!(!a.panel.view.as_ref().unwrap().busy);
    }

    /// `running` agents at work and `done` finished ones, the newest last.
    fn crowd(a: &mut App, running: usize, done: usize) {
        let mut evs = vec![ev(T, 1, EventKind::UserMsg, json!({"text": "audit"}))];
        let mut seq = 2;
        for i in 0..done {
            for p in [
                json!({"id": format!("d{i}"), "status": "running", "description": format!("done {i}")}),
                json!({"id": format!("d{i}"), "status": "completed", "duration_ms": 5_000}),
            ] {
                evs.push(ev(T, seq, EventKind::Task, p));
                seq += 1;
            }
        }
        for i in 0..running {
            evs.push(ev(
                T,
                seq,
                EventKind::Task,
                json!({"id": format!("r{i}"), "status": "running", "description": format!("run {i}")}),
            ));
            seq += 1;
        }
        a.events.insert(T.into(), evs);
    }

    /// What the card shows (the columns of the screen from its left edge).
    fn card(a: &mut App, w: u16, h: u16) -> String {
        let screen = render(a, w, h);
        screen
            .lines()
            .map(|l| l.chars().skip(a.panel.rect.x as usize).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn row_of(a: &App, nav: &Nav) -> usize {
        a.panel.rows.iter().position(|r| r == nav).unwrap()
    }

    #[test]
    fn a_long_list_is_bounded_its_overflow_rows_open_it_and_the_finished_fold() {
        let (mut a, _l) = thread_with_agents();
        crowd(&mut a, 9, 12);
        let screen = card(&mut a, 120, 40);
        // Four running agents, then `+5 more`; the finished ones are a folded group.
        for needle in [
            "AGENTS",
            "9 running",
            "run 0",
            "run 3",
            "+5 more",
            "Finished 12",
        ] {
            assert!(screen.contains(needle), "{needle}\n{screen}");
        }
        for needle in ["run 4", "done 11"] {
            assert!(!screen.contains(needle), "{needle}\n{screen}");
        }
        assert!(
            a.panel.rect.height <= a.chat_at.0.height,
            "the card fits its column"
        );
        // The overflow row is a hit area like an agent: the pointer reaches it, a click opens it.
        let more = row_of(&a, &Nav::More(Group::Running));
        let (r, hit) = a.hit_named(&format!("panel:{}", more + 3)).expect("a row");
        assert_eq!(hit, Hit::Panel(Act::Row(more)), "{r:?}");
        a.panel_act(Act::Row(more));
        assert_eq!(a.panel.sel, more);
        let screen = card(&mut a, 120, 40);
        // More are listed now (two lines each; the list scrolls: the room has sixteen lines).
        assert!(screen.contains("run 6") && screen.contains("↓"), "{screen}");
        // Opened, the cursor is on the first row that came in; folded again it goes back to the row.
        let fewer = row_of(&a, &Nav::More(Group::Running));
        a.panel_act(Act::Row(fewer));
        render(&mut a, 120, 40);
        assert!(!a.panel.more[0]);
        assert_eq!(a.panel.rows[a.panel.sel], Nav::More(Group::Running));
        // The header of the finished agents opens the group (four, then `+8 more`, below the fold of
        // the card) and folds it.
        a.panel_act(Act::Row(row_of(&a, &Nav::Head)));
        let screen = card(&mut a, 120, 40);
        assert!(
            screen.contains("done 11") && screen.contains("↓"),
            "{screen}"
        );
        assert!(!screen.contains("done 7"), "{screen}");
        a.panel_act(Act::Row(row_of(&a, &Nav::Head)));
        assert!(!card(&mut a, 120, 40).contains("done 11"));
    }

    #[test]
    fn what_does_not_fit_the_card_scrolls_with_the_wheel_and_follows_the_cursor() {
        let (mut a, _l) = thread_with_agents();
        crowd(&mut a, 12, 0);
        a.panel.more = [true, true];
        let screen = card(&mut a, 120, 30);
        assert!(
            screen.contains("run 0") && !screen.contains("run 11"),
            "{screen}"
        );
        assert!(
            screen.contains("↓"),
            "it says there is more below\n{screen}"
        );
        // The wheel moves the list; the card's header says how far.
        let at = Position::new(a.panel.rect.x + 4, a.panel.rect.y + 3);
        assert!(a.panel_wheel(at, false));
        let screen = card(&mut a, 120, 30);
        assert!(
            !screen.contains("run 0") && screen.contains("↑"),
            "{screen}"
        );
        assert!(
            !a.panel_wheel(Position::new(2, 2), false),
            "elsewhere it is not the card's"
        );
        // The cursor at the last row brings the end into view.
        ctrl_shift_a(&mut a);
        press(&mut a, KeyCode::End);
        let screen = card(&mut a, 120, 30);
        assert!(
            screen.contains("run 11") && screen.contains("show fewer"),
            "{screen}"
        );
    }

    #[test]
    fn an_agents_work_is_drawn_like_the_conversation_markdown_and_tool_rows() {
        let (mut a, _l) = thread_with_agents();
        render(&mut a, 120, 40);
        let at = row_of(&a, &Nav::Agent("ag3".into()));
        a.panel_act(Act::Row(at));
        let lines = vec![
            line("prompt", "", "Count the files"),
            line(
                "text",
                "",
                "Counting **all** the files:\n\n- one\n- two\n\n```sh\nls | wc -l\n```",
            ),
            line("tool", "Bash", "ls | wc -l"),
            line("result", "", "42"),
            line("tool", "Read", "src/db.rs"),
            line("error", "", "no such file"),
            line("text", "", "Done: 42 files."),
        ];
        let tail = AgentTail {
            lines,
            offset: 10,
            fresh: true,
            ..Default::default()
        };
        a.panel_reply(Reply::Tail(T.into(), "ag3".into(), Ok(tail)));
        let screen = render(&mut a, 120, 30);
        // Markdown, not its marks: no asterisks, a bullet list, the code in its block; a tool call
        // is a header with its result under it (`⌄ Bash  ls | wc -l`, `↳ 42`, a failure with its cross).
        assert!(screen.contains("Counting all the files:"), "{screen}");
        assert!(!screen.contains("**"), "{screen}");
        assert!(
            screen.contains("Count the files"),
            "the task is a block of its own\n{screen}"
        );
        for needle in [
            "⌄ Bash  ls | wc -l",
            "↳ 42",
            "⌄ Read ✕  src/db.rs",
            "✕ no such file",
            "Done: 42 files.",
        ] {
            assert!(screen.contains(needle), "{needle}\n{screen}");
        }
        // What `y` copies is still the plain text.
        assert!(view_text(&a).contains("▸ Bash  ls | wc -l\n    42"));
    }

    #[test]
    fn git_is_asked_when_a_write_returns_or_a_turn_ends_once_at_a_time() {
        let (mut a, _l) = thread_with_agents();
        let fresh = |seq, kind, payload| {
            let mut e = ev(T, seq, kind, payload);
            e.ts = NOW - 1000;
            e
        };
        let tool = |seq, id: &str, name: &str| {
            fresh(
                seq,
                EventKind::ToolCall,
                json!({"id": id, "name": name, "input": {}}),
            )
        };
        a.panel_event(&tool(20, "x1", "Read"));
        a.panel_event(&fresh(21, EventKind::ToolResult, json!({"id": "x1"})));
        assert!(!a.panel.asking, "a Read changes nothing");
        a.panel_event(&tool(22, "x2", "Bash"));
        assert!(!a.panel.asking, "the call is not the result");
        a.panel_event(&fresh(23, EventKind::ToolResult, json!({"id": "x2"})));
        assert!(a.panel.asking && !a.panel.again);
        // Another one while the question is out is remembered, not sent.
        a.panel_event(&fresh(
            24,
            EventKind::StateChanged,
            json!({"state": "idle"}),
        ));
        assert!(a.panel.again);
        let info = GitInfo {
            branch: Some("main".into()),
            added: 1,
            removed: 0,
        };
        a.panel_reply(Reply::Git(T.into(), Some(info.clone())));
        assert_eq!(a.panel.git[T], info);
        assert!(a.panel.asking && !a.panel.again, "asked once more");
        // A failed answer keeps what the card knew.
        a.panel_reply(Reply::Git(T.into(), None));
        assert_eq!(a.panel.git[T], info);
        assert!(!a.panel.asking);
        // The replay of an old thread is no news.
        let mut old = ev(T, 30, EventKind::StateChanged, json!({"state": "idle"}));
        old.ts = NOW - 200_000;
        a.panel_event(&old);
        assert!(!a.panel.asking);
    }

    #[test]
    fn the_editor_is_visual_unless_it_is_a_terminal_program_then_code_then_the_opener() {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        assert_eq!(editors(None), ["code", opener]);
        assert_eq!(editors(Some("vim".into())), ["code", opener]);
        assert_eq!(editors(Some("/usr/bin/nvim".into())), ["code", opener]);
        assert_eq!(editors(Some("zed -w".into())), ["zed -w", "code", opener]);
    }

    #[test]
    fn a_transcript_reads_as_headings_for_tools_and_indented_words() {
        let t = transcript(
            &[
                line("prompt", "", "count the files"),
                line("text", "", "Looking."),
                line("tool", "Bash", "ls"),
                line("result", "", "1\n2\n3\n4\n5\n6"),
                line("error", "", "boom"),
            ],
            false,
        );
        assert_eq!(
            t,
            "Task\n  count the files\n\n  Looking.\n\n▸ Bash  ls\n    1\n    2\n    3\n    4\n    5\n    6\n    ✕ boom\n"
        );
    }

    #[test]
    fn a_foreground_agents_view_starts_with_its_prompt_and_has_every_call() {
        let (mut a, _l) = thread_with_agents();
        render(&mut a, 120, 40);
        let at = row_of(&a, &Nav::Agent("ag1".into()));
        a.panel_act(Act::Row(at));
        let screen = render(&mut a, 120, 40);
        // The prompt as the message it was (real lines), then each call under a header.
        let order: Vec<usize> = [
            "Find every query path.",
            "List the handlers first.",
            "⌄ Grep  fn handle",
            "⌄ Read  src/db.rs",
        ]
        .iter()
        .map(|n| screen.find(n).unwrap_or_else(|| panic!("{n}\n{screen}")))
        .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{screen}");
        assert!(!screen.contains("\\n"), "{screen}");
    }

    #[test]
    fn a_long_transcript_is_read_from_its_start_page_by_page() {
        let (mut a, _l) = thread_with_agents();
        render(&mut a, 120, 40);
        let at = row_of(&a, &Nav::Agent("ag3".into()));
        a.panel_act(Act::Row(at));
        let page = |lines: Vec<AgentLine>, offset, len| AgentTail {
            lines,
            offset,
            len,
            fresh: offset <= 100,
            skipped: false,
        };
        let mut call = line("tool", "Bash", "cargo test");
        call.input =
            json!({"command": "cargo test -p rip\ncargo clippy", "description": "Run the checks"});
        // The first page is shown, and the rest is asked for at once (the file is longer).
        a.panel_reply(Reply::Tail(
            T.into(),
            "ag3".into(),
            Ok(page(
                vec![
                    line("prompt", "", "Scan the repo"),
                    line("thinking", "", "Start with the crates."),
                ],
                100,
                300,
            )),
        ));
        let v = a.panel.view.as_ref().unwrap();
        assert!(v.more && v.busy, "the next page is out");
        let screen = render(&mut a, 120, 40);
        assert!(
            screen.contains("Scan the repo") && screen.contains("Thinking"),
            "{screen}"
        );
        // The last page: nothing more is asked, the transcript is whole and read from its start.
        a.panel_reply(Reply::Tail(
            T.into(),
            "ag3".into(),
            Ok(page(vec![call, line("result", "", "ok")], 300, 300)),
        ));
        assert!(!a.panel.view.as_ref().unwrap().more);
        let screen = render(&mut a, 120, 40);
        for needle in [
            "Scan the repo",
            "Start with the crates.",
            "⌄ Bash  Run the checks",
            "cargo clippy",
            "↳ ok",
        ] {
            assert!(screen.contains(needle), "{needle}\n{screen}");
        }
    }
}
