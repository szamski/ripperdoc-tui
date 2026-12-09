//! `/orchestrate`: the form that starts a program, and the view that shows it running.
//!
//! What a program is: a coordinator thread plus worker threads. The coordinator splits the task
//! into units, `delegate`s each one to a worker thread, reads the workers' reports (the inbox),
//! keeps score (units, ledger) and parks questions for the user (gates). ripd stores all of that
//! (`orch` RPC) and the threads (`thread.list`: `Role::Coordinator` / `Role::Worker`).
//!
//! - [`Orch::Form`]: name, agent and task, each with one short line of help while it has the
//!   focus, and inline validation. Enter starts the coordinator and opens the program view.
//! - [`Orch::Program`]: the running program in four sections: the coordinator, the workers, the
//!   inbox (worker reports the coordinator has not read yet) and the gates (questions and approvals
//!   waiting for the user). Enter or a click opens the thread of a row; on a gate it opens a small
//!   choice list that answers it through ripd (`gate_resolve`, what `rip orch gate resolve` calls).
//! - [`Orch::List`]: the programs ripd knows (shown first when there are any), plus "New program".
//!
//! One state per row, from one fact each ([`Look`]): a thread's state and, for a worker, what
//! ripd's unit and inbox say about it. Glyph and colour say the same thing everywhere:
//! `⠋` working (running), `◆` needs you (attention: a gate or an approval), `✕` failed (error),
//! `✓` done or reported (ok), `●` in the accent for a coordinator that waits, `●` muted for idle.
//! Green never means "idle". The words are `working`, `needs you`, `failed`, `done`, `reported` (a
//! worker that ended its turn and whose report sits in the inbox), `idle`, `waiting` (the
//! coordinator, for workers or for you). The unread inbox is counted on the inbox section only; its
//! rows carry a plain yellow dot.
//!
//! The rows are the sidebar's: a glyph, a name, one dim line under it, and the selected row a
//! flush card in the colour of its state (`layout::Cell`). Two blank rows lie between two
//! rows (and between a section's title and its first row); the card's edges are the one next to its
//! own row, so selecting does not move anything and a blank row is left between the card and the
//! text around it. The pointer's ground is the card's own box (`Hit::OrchRow`), never the margins or a selected
//! card's edges. A screen too short for the blank rows draws the rows tight and lifts the selected
//! one (`❯`). Workers and the inbox are columns.
//!
//! The view reads `unit_list`, `inbox_drain{peek}` and `gate_list` every two seconds; none of them
//! changes anything (`status` would: it moves the "changed since last status" mark the coordinator
//! relies on). The threads, their state and their activity come from the streams the TUI already
//! has. The rows follow Grok Build's dashboard: a state glyph, a title, an age at the right and a
//! dim second line with what the agent is doing.
//!
//! Ported from grok-build crates/codegen/xai-grok-pager/src/views/dashboard/{render.rs,row_activity.rs}
//! (Apache-2.0): the state glyphs and colours (`state_icon`, `state_color`), the title row with the
//! age flush right, the secondary line (`top_level_secondary_line`), the section headers
//! (`render_group_header`). The subagent lines follow
//! scrollback/blocks/subagent.rs (a running line with its activity, a finished one with its time).

use super::{
    App, Hit, Overlay,
    chat::duration,
    icons::{Icon, icon},
    layout::{self, RowState, card, pad_x, selectable},
    theme as th,
    ui::{clip, fold, plural, provider_name, short_path, tail},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};
use rip_proto::{
    Role, State, Thread,
    orch::{CoordinatorParams, Gate, InboxRow, Op, OrchCall, ProviderChoice, Unit},
};
use serde_json::json;
use std::{
    collections::HashMap,
    io::Read,
    path::{Component, Path},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

/// Seconds between two reads of a program's bookkeeping.
const POLL: Duration = Duration::from_secs(2);
/// Columns of a field's label in the form.
const LABEL: usize = 8;
/// Name, agent, task, and the Start button: the stops of the form.
const STOPS: usize = 4;

/// What the Orchestrate layer shows.
pub(super) enum Orch {
    /// The programs, then "New program" (the selected row).
    List(usize),
    Form(Form),
    Program(View),
}

impl Orch {
    /// A form with its defaults.
    pub(super) fn form(claude: bool) -> Self {
        Orch::Form(Form::new(claude))
    }

    pub(super) fn paste(&mut self, s: &str) {
        if let Orch::Form(f) = self {
            for c in s.chars().map(|c| if c.is_control() { ' ' } else { c }) {
                f.type_char(c);
            }
        }
    }
}

pub(super) struct Form {
    pub slug: String,
    pub claude: bool,
    pub prompt: String,
    /// The stop that has the keyboard: 0 name, 1 agent, 2 task, 3 Start.
    pub field: usize,
    /// Start was pressed once: empty required fields now say so.
    pub tried: bool,
    /// What ripd refused with, under the Start button, until something is edited.
    pub refused: Option<String>,
}

impl Form {
    pub(super) fn new(claude: bool) -> Self {
        Self {
            slug: String::new(),
            claude,
            prompt: String::new(),
            field: 0,
            tried: false,
            refused: None,
        }
    }

    fn type_char(&mut self, c: char) {
        match self.field {
            0 => self.slug.push(c),
            2 => self.prompt.push(c),
            _ => return,
        }
        self.refused = None;
    }

    /// What is wrong with the name and the task (the agent cannot be wrong). `running` are the
    /// names of the programs that already have a coordinator.
    pub(super) fn problems(&self, running: &[String]) -> [Option<String>; 3] {
        let name = self.slug.trim();
        let slug = if name.is_empty() {
            self.tried.then(|| "Give the program a name.".to_string())
        } else if !rip_proto::orch::valid_program_name(name) {
            Some("Use letters, digits, - _ and . only: no spaces or slashes.".into())
        } else if running.iter().any(|r| r == name) {
            Some(format!(
                "A program called \"{name}\" is already running: open it from the list, or pick another name."
            ))
        } else {
            None
        };
        let task = (self.tried && self.prompt.trim().is_empty())
            .then(|| "Say what the program should get done.".to_string());
        [slug, None, task]
    }
}

/// One running program, as the view shows it.
pub(super) struct View {
    pub program: String,
    /// The selected row, counted over all sections.
    pub sel: usize,
    pub snap: Snap,
    /// What each unit is for (the GOAL of its brief), read once.
    pub goals: HashMap<String, String>,
    /// The gate being answered: its choices, over the view.
    pub pick: Option<Pick>,
    at: Option<Instant>,
}

/// A gate's choice list: what ripd was parked with, and which choice has the focus.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Pick {
    pub gate: String,
    pub question: String,
    pub options: Vec<String>,
    /// The default answer's place in `options`: marked, and where the focus starts.
    pub default: usize,
    pub sel: usize,
    /// What ripd refused with, until another choice is taken.
    pub error: Option<String>,
}

impl Pick {
    /// `options` is free text (`yes|no`, `yes,no`): split at `|`, `,` and whitespace; the default
    /// answer is always one of the choices.
    pub(super) fn new(gate: &str, question: &str, options: &str, default: &str) -> Self {
        let mut opts: Vec<String> = vec![];
        for o in options
            .split(|c: char| matches!(c, '|' | ',') || c.is_whitespace())
            .map(str::trim)
            .filter(|o| !o.is_empty())
        {
            if !opts.iter().any(|x| x == o) {
                opts.push(o.into());
            }
        }
        let default = match opts.iter().position(|o| o == default) {
            Some(i) => i,
            None => {
                opts.push(default.into());
                opts.len() - 1
            }
        };
        Self {
            gate: gate.into(),
            question: question.into(),
            options: opts,
            default,
            sel: default,
            error: None,
        }
    }
}

impl View {
    pub(super) fn new(program: &str) -> Self {
        Self {
            program: program.into(),
            sel: 0,
            snap: Snap::default(),
            goals: HashMap::new(),
            pick: None,
            at: None,
        }
    }
}

/// ripd's bookkeeping of a program, as of the last read.
#[derive(Default, Clone, PartialEq)]
pub(super) struct Snap {
    pub units: Vec<Unit>,
    pub inbox: Vec<InboxRow>,
    /// Open gates only (`gate_list`).
    pub gates: Vec<Gate>,
    /// ripd answered; without it the view has the threads alone.
    pub ok: bool,
}

/// A program of the list.
struct Prog {
    slug: String,
    state: State,
    workers: usize,
    working: usize,
    waiting: usize,
    updated: i64,
}

/// What a row is doing: its glyph and its colour, the same in every section.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Look {
    Working,
    NeedsYou,
    Failed,
    Done,
    /// The coordinator, waiting for its workers or for you.
    Waiting,
    Idle,
}

impl Look {
    fn of(state: State) -> Self {
        match state {
            State::Running => Look::Working,
            State::AwaitingApproval => Look::NeedsYou,
            State::Failed => Look::Failed,
            State::Idle => Look::Idle,
        }
    }

    fn role(self) -> th::Role {
        match self {
            Look::Working => th::RUNNING,
            Look::NeedsYou => th::ATTENTION,
            Look::Failed => th::ERROR,
            Look::Done => th::OK,
            Look::Waiting => th::ACCENT,
            Look::Idle => th::MUTED,
        }
    }

    /// The colour of the card the row is when it is selected (a quiet row has none).
    fn tone(self) -> Option<th::Role> {
        match self {
            Look::Waiting | Look::Idle => None,
            l => Some(l.role()),
        }
    }

    /// The state word's colour: only what asks for something is loud.
    fn word_role(self) -> th::Role {
        match self {
            Look::Done | Look::Waiting | Look::Idle => th::MUTED,
            l => l.role(),
        }
    }

    fn dot(self, tick: u64) -> Span<'static> {
        match self {
            Look::Working => layout::spinner_span(tick),
            Look::NeedsYou => Span::styled(icon(Icon::Approval), th::ATTENTION.fg().bold()),
            Look::Failed => Span::styled(icon(Icon::Failed), th::ERROR.fg().bold()),
            Look::Done => Span::styled(icon(Icon::Check), th::OK.fg()),
            Look::Waiting => Span::styled(icon(Icon::Idle), th::ACCENT.fg()),
            Look::Idle => Span::styled(icon(Icon::Idle), th::MUTED.fg()),
        }
    }
}

/// What Enter does on a row.
#[derive(Clone, PartialEq, Debug)]
enum Act {
    /// Open this thread.
    Thread(String),
    /// Answer this gate.
    Gate(String),
}

/// A row of the program view: a glyph, a name, what it is for, and under them one dim line.
struct Row {
    dot: Span<'static>,
    name: String,
    text: String,
    /// The state in a word, and its colour.
    word: (String, th::Role),
    time: String,
    sub: Vec<Span<'static>>,
    act: Option<Act>,
    /// The colour of its card while it is selected.
    tone: Option<th::Role>,
}

impl Row {
    /// `reported · 2m`: the state in its colour, the time after it.
    fn state_line(&self) -> Vec<Span<'static>> {
        let mut out = vec![];
        if !self.word.0.is_empty() {
            out.push(Span::styled(self.word.0.clone(), self.word.1.fg()));
        }
        if !self.time.is_empty() {
            let sep = if out.is_empty() { "" } else { " · " };
            out.push(Span::styled(format!("{sep}{}", self.time), th::MUTED.fg()));
        }
        out
    }

    fn time_line(&self) -> Vec<Span<'static>> {
        dim(self.time.clone())
            .into_iter()
            .filter(|s| !s.content.is_empty())
            .collect()
    }
}

/// Blank columns between a row's text and its state.
const WORD_GAP: usize = 4;

/// The widths of the columns of a section: the name, what it is for, the state.
struct Cols {
    name: usize,
    text: usize,
    word: usize,
}

impl Cols {
    /// The widest of each, the text giving way so that the state stays whole; `avail` is the row
    /// after its glyph.
    fn of(s: &Section, avail: usize) -> Self {
        let max = |f: &dyn Fn(&Row) -> usize| s.rows.iter().map(f).max().unwrap_or(0);
        let word = max(&|r| r.state_line().iter().map(Span::width).sum::<usize>());
        let name = (max(&|r| r.name.width()) + 2).min(avail * 2 / 5);
        let gap = if word > 0 { WORD_GAP } else { 0 };
        let text = max(&|r| r.text.width()).min(avail.saturating_sub(name + word + gap));
        Cols { name, text, word }
    }
}

/// How a section sets its rows (see `row_lines`).
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// The coordinator: name, its agent, the time at the right.
    Lead,
    /// Columns: name, what it is for, then the state and its time.
    Workers,
    /// Columns: where from, what it said.
    Inbox,
    /// Name, the question, `needs you` at the right.
    Gates,
}

struct Section {
    title: String,
    kind: Kind,
    /// What an empty section says.
    empty: &'static str,
    rows: Vec<Row>,
}

/// One dim line.
fn dim(s: impl Into<String>) -> Vec<Span<'static>> {
    vec![Span::styled(s.into(), th::MUTED.fg())]
}

/// `Name`, a row's lines and which row they answer to.
type Block = (Option<usize>, Vec<Line<'static>>);

fn blanks(n: usize) -> Span<'static> {
    Span::raw(" ".repeat(n))
}

/// `5m`, `3h`, `2d` since `ms` (nothing for a moment ago).
fn ago(ms: i64) -> String {
    match (ms / 1000).max(0) {
        0..60 => "just now".into(),
        s @ 60..3600 => format!("{}m ago", s / 60),
        s @ 3600..86400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

/// `now`, `5m`, `3h`, `2d` since `ms`: the short age of a row.
fn age(ms: i64) -> String {
    match (ms / 1000).max(0) {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// The GOAL of a worker's brief, from the file ripd wrote it to: only inside ripd's own `briefs`
/// directory (the path is whatever `unit_add` was given), at most 8 KiB.
fn goal_of(path: &str) -> Option<String> {
    let briefs = rip_proto::home_dir().join("briefs");
    let p = Path::new(path);
    if !p.starts_with(&briefs) || p.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    let mut buf = vec![];
    std::fs::File::open(p)
        .ok()?
        .take(8192)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    let goal = text.split("\nGOAL\n").nth(1)?.lines().next()?.trim();
    Some(goal.to_string()).filter(|g| !g.is_empty())
}

/// The first line of a report, whitespace collapsed.
fn first_line(s: &str) -> String {
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

/// What a report says, for the line under its row: its first line, else where it is stored.
fn report_line(r: &InboxRow) -> String {
    r.text
        .as_deref()
        .map(first_line)
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| r.pointer.report.clone())
}

/// The blocks of a list laid into `h` rows with the selected one in view, and where each row's
/// lines ended up (first line, line count, row index).
fn window(
    blocks: Vec<Block>,
    sel: usize,
    h: usize,
) -> (Vec<Line<'static>>, Vec<(usize, usize, usize)>) {
    let on = blocks
        .iter()
        .position(|(i, _)| *i == Some(sel))
        .unwrap_or(0);
    let (mut top, mut used) = (on, blocks.get(on).map_or(0, |b| b.1.len()));
    while top > 0 && used + blocks[top - 1].1.len() <= h {
        top -= 1;
        used += blocks[top].1.len();
    }
    let (mut lines, mut hits) = (vec![], vec![]);
    for (i, l) in blocks.into_iter().skip(top) {
        if lines.len() >= h {
            break;
        }
        if let Some(i) = i {
            hits.push((lines.len(), l.len().min(h - lines.len()), i));
        }
        lines.extend(l);
    }
    lines.truncate(h);
    (lines, hits)
}

impl App {
    /// `/orchestrate`: inside a program's thread the program; else the programs, or, when there
    /// are none yet, the form.
    pub(super) fn open_orch(&mut self) {
        self.status.clear();
        let own = self
            .cur()
            .filter(|_| self.screen == super::Screen::Thread)
            .and_then(|t| match &t.role {
                Role::Coordinator { program } | Role::Worker { program, .. } => {
                    Some(program.clone())
                }
                Role::Plain => None,
            });
        let o = match own {
            Some(p) => Orch::Program(self.program_view(&p)),
            None if self.programs().is_empty() => Orch::form(self.claude),
            None => Orch::List(0),
        };
        self.overlay = Some(Overlay::Orch(o));
    }

    /// The program view of `slug` (a click on a program of the sidebar).
    pub(super) fn open_program(&mut self, slug: &str) {
        self.status.clear();
        let v = self.program_view(slug);
        self.overlay = Some(Overlay::Orch(Orch::Program(v)));
    }

    fn program_view(&mut self, program: &str) -> View {
        let mut v = View::new(program);
        self.orch_refresh(&mut v);
        v
    }

    /// The programs of this machine's ripd (the newest first), from their coordinator threads.
    fn programs(&self) -> Vec<Prog> {
        let mut out: Vec<Prog> = vec![];
        for t in &self.threads {
            let Role::Coordinator { program } = &t.role else {
                continue;
            };
            if t.archived_at.is_some()
                || self.host_of(&t.id).is_some()
                || out.iter().any(|p| &p.slug == program)
            {
                continue;
            }
            let ws = self.workers_of(program);
            out.push(Prog {
                slug: program.clone(),
                state: t.state,
                workers: ws.len(),
                working: ws.iter().filter(|w| w.state == State::Running).count(),
                waiting: ws
                    .iter()
                    .copied()
                    .chain([t])
                    .filter(|w| w.state == State::AwaitingApproval)
                    .count(),
                updated: t.updated_at,
            });
        }
        out
    }

    pub(super) fn workers_of(&self, program: &str) -> Vec<&Thread> {
        self.threads
            .iter()
            .filter(|t| {
                self.host_of(&t.id).is_none()
                    && matches!(&t.role, Role::Worker { program: p, .. } if p == program)
            })
            .collect()
    }

    fn coordinator_of(&self, program: &str) -> Option<&Thread> {
        self.threads.iter().find(|t| {
            self.host_of(&t.id).is_none()
                && matches!(&t.role, Role::Coordinator { program: p } if p == program)
        })
    }

    // ---- ripd ----------------------------------------------------------------------------

    fn orch_ask<T: serde::de::DeserializeOwned>(&mut self, program: &str, op: Op) -> Option<T> {
        let call = OrchCall {
            program: Some(program.into()),
            thread: None,
            op,
        };
        let v = self.try_call(None, "orch", json!(call)).ok()?;
        serde_json::from_value(v).ok()
    }

    /// Reads the bookkeeping again; true when something changed.
    fn orch_refresh(&mut self, v: &mut View) -> bool {
        v.at = Some(Instant::now());
        let p = v.program.clone();
        let units = self.orch_ask::<Vec<Unit>>(
            &p,
            Op::UnitList {
                state: None,
                track: None,
            },
        );
        let inbox = self.orch_ask::<Vec<InboxRow>>(&p, Op::InboxDrain { peek: true });
        let gates = self.orch_ask::<Vec<Gate>>(&p, Op::GateList);
        let snap = match (units, inbox, gates) {
            (Some(units), Some(inbox), Some(gates)) => Snap {
                units,
                inbox,
                gates,
                ok: true,
            },
            _ => Snap::default(),
        };
        let mut changed = snap != v.snap;
        for u in &snap.units {
            if !v.goals.contains_key(&u.id)
                && let Some(g) = goal_of(&u.brief)
            {
                v.goals.insert(u.id.clone(), g);
                changed = true;
            }
        }
        v.snap = snap;
        changed
    }

    /// Called by the main loop: the open program view reads ripd every `POLL`.
    pub(super) fn orch_poll(&mut self) -> bool {
        if !matches!(&self.overlay, Some(Overlay::Orch(Orch::Program(v))) if v.at.is_none_or(|t| t.elapsed() >= POLL))
        {
            return false;
        }
        let Some(Overlay::Orch(Orch::Program(mut v))) = self.overlay.take() else {
            return false;
        };
        let changed = self.orch_refresh(&mut v);
        self.overlay = Some(Overlay::Orch(Orch::Program(v)));
        changed
    }

    // ---- keys and clicks -----------------------------------------------------------------

    /// Each state is given by value and returned to stay open, `None` to close.
    pub(super) fn orch_key(&mut self, o: Orch, k: KeyEvent) -> Option<Orch> {
        match o {
            Orch::List(sel) => self.orch_list_key(sel, k),
            Orch::Form(f) => self.form_key(f, k),
            Orch::Program(v) => self.program_key(v, k),
        }
    }

    fn orch_list_key(&mut self, sel: usize, k: KeyEvent) -> Option<Orch> {
        let n = self.programs().len();
        match k.code {
            KeyCode::Esc => return None,
            KeyCode::Up | KeyCode::Char('k') => return Some(Orch::List(sel.saturating_sub(1))),
            KeyCode::Down | KeyCode::Char('j') => return Some(Orch::List((sel + 1).min(n))),
            KeyCode::Char('n') => return Some(Orch::form(self.claude)),
            KeyCode::Enter => return self.list_open(sel),
            _ => {}
        }
        Some(Orch::List(sel.min(n)))
    }

    fn list_open(&mut self, sel: usize) -> Option<Orch> {
        match self.programs().get(sel) {
            Some(p) => Some(Orch::Program(self.program_view(&p.slug.clone()))),
            None => Some(Orch::form(self.claude)),
        }
    }

    fn form_key(&mut self, mut f: Form, k: KeyEvent) -> Option<Orch> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => {
                return (!self.programs().is_empty()).then_some(Orch::List(0));
            }
            KeyCode::Char('p') if ctrl => f.claude = !f.claude,
            KeyCode::Tab | KeyCode::Down => f.field = (f.field + 1) % STOPS,
            KeyCode::BackTab | KeyCode::Up => f.field = (f.field + STOPS - 1) % STOPS,
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if f.field == 1 => {
                f.claude = !f.claude
            }
            KeyCode::Enter => return self.orch_start(f),
            KeyCode::Backspace => {
                match f.field {
                    0 => f.slug.pop(),
                    2 => f.prompt.pop(),
                    _ => None,
                };
                f.refused = None;
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                f.type_char(c)
            }
            _ => {}
        }
        Some(Orch::Form(f))
    }

    /// Enter on the form: the first thing wrong gets the focus; else the coordinator starts.
    fn orch_start(&mut self, mut f: Form) -> Option<Orch> {
        f.tried = true;
        let running: Vec<String> = self.programs().into_iter().map(|p| p.slug).collect();
        if let Some(bad) = f.problems(&running).iter().position(Option::is_some) {
            f.field = bad;
            return Some(Orch::Form(f));
        }
        let p = CoordinatorParams {
            program: f.slug.trim().into(),
            provider: if f.claude {
                ProviderChoice::Claude
            } else {
                ProviderChoice::Grok
            },
            cwd: self.cwd.clone(),
            prompt: f.prompt.clone(),
            permission_mode: f.claude.then(|| "default".into()),
        };
        let started = self
            .try_call(None, "orch.coordinator", json!(p))
            .and_then(|t| Ok(serde_json::from_value::<Thread>(t)?));
        match started {
            Ok(t) => {
                self.upsert(t);
                Some(Orch::Program(self.program_view(&p.program)))
            }
            Err(e) => {
                f.refused = Some(format!("{e:#}"));
                Some(Orch::Form(f))
            }
        }
    }

    fn program_key(&mut self, mut v: View, k: KeyEvent) -> Option<Orch> {
        if v.pick.is_some() {
            return self.pick_key(v, k);
        }
        let n: usize = self.sections(&v).iter().map(|s| s.rows.len()).sum();
        match k.code {
            KeyCode::Esc => {
                return (!self.programs().is_empty()).then_some(Orch::List(0));
            }
            KeyCode::Up | KeyCode::Char('k') => v.sel = v.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => v.sel = (v.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => v.sel = v.sel.saturating_sub(5),
            KeyCode::PageDown => v.sel = (v.sel + 5).min(n.saturating_sub(1)),
            KeyCode::Home => v.sel = 0,
            KeyCode::End => v.sel = n.saturating_sub(1),
            KeyCode::Enter => return self.program_act(v),
            _ => {}
        }
        Some(Orch::Program(v))
    }

    /// Enter or a click on the selected row: a thread opens (and the view closes), a gate opens
    /// its choices.
    fn program_act(&mut self, mut v: View) -> Option<Orch> {
        match self.act_of(&v) {
            Some(Act::Thread(id)) => {
                self.open_thread(id);
                None
            }
            Some(Act::Gate(id)) => {
                v.pick = v.snap.gates.iter().find_map(|g| match g {
                    Gate::Open {
                        id: gid,
                        question,
                        options,
                        default_answer,
                    } if *gid == id => Some(Pick::new(gid, question, options, default_answer)),
                    _ => None,
                });
                Some(Orch::Program(v))
            }
            None => Some(Orch::Program(v)),
        }
    }

    /// The keys of a gate's choices: arrows and Enter, a digit answers on the spot, Esc leaves it.
    fn pick_key(&mut self, mut v: View, k: KeyEvent) -> Option<Orch> {
        let Some(p) = v.pick.as_mut() else {
            return Some(Orch::Program(v));
        };
        let n = p.options.len();
        match k.code {
            KeyCode::Esc => v.pick = None,
            KeyCode::Up | KeyCode::Char('k') => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => p.sel = (p.sel + 1).min(n - 1),
            KeyCode::Enter => return self.gate_answer(v, None),
            KeyCode::Char(c @ '1'..='9') if (c as usize - '1' as usize) < n => {
                return self.gate_answer(v, Some(c as usize - '1' as usize));
            }
            _ => {}
        }
        Some(Orch::Program(v))
    }

    /// Resolves the gate of the open choice list with choice `at` (the focused one when `None`)
    /// through ripd, then reads the program again. A refusal stays in the list.
    fn gate_answer(&mut self, mut v: View, at: Option<usize>) -> Option<Orch> {
        let Some(mut p) = v.pick.take() else {
            return Some(Orch::Program(v));
        };
        let answer = p.options[at.unwrap_or(p.sel).min(p.options.len() - 1)].clone();
        let call = OrchCall {
            program: Some(v.program.clone()),
            thread: None,
            op: Op::GateResolve {
                id: p.gate.clone(),
                answer: answer.clone(),
            },
        };
        match self.try_call(None, "orch", json!(call)) {
            Ok(_) => {
                self.orch_refresh(&mut v);
            }
            Err(e) => {
                p.sel = at.unwrap_or(p.sel);
                p.error = Some(format!("{e:#}"));
                v.pick = Some(p);
            }
        }
        Some(Orch::Program(v))
    }

    /// What Enter does on the selected row of the view.
    fn act_of(&self, v: &View) -> Option<Act> {
        self.sections(v)
            .into_iter()
            .flat_map(|s| s.rows)
            .nth(v.sel)
            .and_then(|r| r.act)
    }

    /// A click on row `i` of what was drawn (`Hit::Orch`): what Enter does there.
    pub(super) fn orch_click(&mut self, i: usize) {
        let Some(Overlay::Orch(o)) = self.overlay.take() else {
            return;
        };
        let next = match o {
            Orch::List(_) => self.list_open(i),
            Orch::Form(mut f) => {
                if i == 3 {
                    self.orch_start(f)
                } else {
                    f.field = i;
                    if i == 1 {
                        f.claude = !f.claude;
                    }
                    Some(Orch::Form(f))
                }
            }
            // While the choices of a gate are open, the rows drawn are theirs.
            Orch::Program(v) if v.pick.is_some() => self.gate_answer(v, Some(i)),
            Orch::Program(mut v) => {
                v.sel = i;
                self.program_act(v)
            }
        };
        if next.is_some() || self.overlay.is_none() {
            self.overlay = next.map(Overlay::Orch);
        }
    }

    /// The wheel moves the selection.
    pub(super) fn orch_wheel(&self, o: &mut Orch, up: bool) {
        let step = |sel: usize, n: usize| {
            if up {
                sel.saturating_sub(1)
            } else {
                (sel + 1).min(n.saturating_sub(1))
            }
        };
        match o {
            Orch::List(sel) => *sel = step(*sel, self.programs().len() + 1),
            Orch::Program(v) => match &mut v.pick {
                Some(p) => p.sel = step(p.sel, p.options.len()),
                None => {
                    let n = self.sections(v).iter().map(|s| s.rows.len()).sum();
                    v.sel = step(v.sel, n);
                }
            },
            Orch::Form(_) => {}
        }
    }

    // ---- what the view shows -------------------------------------------------------------

    /// The glyph of a thread's state (the same one the rows of the program view use).
    pub(super) fn dot(&self, state: State) -> Span<'static> {
        Look::of(state).dot(self.tick)
    }

    /// How long a thread has been at its turn, or since it last did anything (`12s`, `5m`).
    fn since(&self, t: &Thread) -> String {
        match (t.state, self.act.get(&t.id)) {
            (State::Running | State::AwaitingApproval, Some(a)) => duration(a.start.elapsed()),
            (State::Running | State::AwaitingApproval, None) => String::new(),
            _ if t.updated_at > 0 => age(self.ripd_now() - t.updated_at),
            _ => String::new(),
        }
    }

    fn sections(&self, v: &View) -> Vec<Section> {
        let ws = self.workers_of(&v.program);
        let snap = &v.snap;
        let tick = self.tick;
        let row = |look: Look,
                   name: String,
                   text: String,
                   word: &str,
                   time: String,
                   sub: Vec<Span<'static>>,
                   act| Row {
            dot: look.dot(tick),
            name,
            text,
            word: (word.into(), look.word_role()),
            time,
            sub,
            act,
            tone: look.tone(),
        };
        // The line of a row that waits for an approval: the attention colour, as in the sidebar.
        let asks = |s: &str| vec![Span::styled(s.to_string(), th::ATTENTION.fg())];
        let open_gates: Vec<&str> = snap
            .gates
            .iter()
            .filter_map(|g| match g {
                Gate::Open { id, .. } => Some(id.as_str()),
                Gate::Resolved { .. } => None,
            })
            .collect();
        // A report of a unit is waiting in the inbox.
        let reported = |unit: &str| snap.inbox.iter().any(|r| r.pointer.unit == unit);

        // The coordinator: its thread, and what it waits for.
        let coord = match self.coordinator_of(&v.program) {
            Some(t) => {
                let working = ws.iter().filter(|w| w.state == State::Running).count();
                let finished = !snap.units.is_empty()
                    && snap
                        .units
                        .iter()
                        .all(|u| matches!(u.state.as_str(), "done" | "abandoned"));
                let (look, word, sub) = match t.state {
                    State::Running => (Look::Working, "working", dim(self.doing_now(&t.id))),
                    State::AwaitingApproval => (
                        Look::NeedsYou,
                        "needs you",
                        asks("asks to run a tool: open its thread to allow or deny"),
                    ),
                    State::Failed => (
                        Look::Failed,
                        "failed",
                        dim("its last turn failed: open its thread to see why"),
                    ),
                    State::Idle if working > 0 => (
                        Look::Waiting,
                        "waiting",
                        dim(format!("waiting for {}", plural(working, "worker"))),
                    ),
                    State::Idle if !open_gates.is_empty() => (
                        Look::Waiting,
                        "waiting",
                        match open_gates.as_slice() {
                            [g] => vec![
                                Span::styled("waiting for your answer at gate ", th::MUTED.fg()),
                                Span::styled(g.to_string(), th::ATTENTION.fg()),
                            ],
                            g => dim(format!(
                                "waiting for your answer at {}",
                                plural(g.len(), "gate")
                            )),
                        },
                    ),
                    State::Idle if finished => (
                        Look::Done,
                        "done",
                        dim(format!("all {} done", plural(snap.units.len(), "unit"))),
                    ),
                    State::Idle => (
                        Look::Idle,
                        "idle",
                        dim("idle until a worker reports or you write to it"),
                    ),
                };
                vec![row(
                    look,
                    "coordinator".into(),
                    provider_name(&t.provider),
                    word,
                    self.since(t),
                    sub,
                    Some(Act::Thread(t.id.clone())),
                )]
            }
            None => vec![],
        };

        // The workers: the units ripd keeps, each with its thread; threads without a unit last.
        let thread_of = |unit: &str| {
            ws.iter()
                .find(|t| matches!(&t.role, Role::Worker { unit: u, .. } if u == unit))
                .copied()
        };
        let mut workers: Vec<Row> = vec![];
        for u in &snap.units {
            let t = thread_of(&u.id);
            let text = v
                .goals
                .get(&u.id)
                .cloned()
                .unwrap_or_else(|| format!("track {}", u.track));
            let unit_word = u.state.as_str();
            let (look, word) = match (t.map(|t| t.state), unit_word) {
                (Some(State::Running), _) => (Look::Working, "working"),
                (Some(State::AwaitingApproval), _) => (Look::NeedsYou, "needs you"),
                (Some(State::Failed), _) | (_, "failed") => (Look::Failed, "failed"),
                (_, "done") => (Look::Done, "done"),
                (_, "abandoned") => (Look::Idle, "abandoned"),
                (Some(State::Idle), _) if reported(&u.id) => (Look::Done, "reported"),
                (Some(State::Idle), _) => (Look::Idle, "idle"),
                (None, _) => (Look::Idle, unit_word),
            };
            let mut facts: Vec<String> = vec![];
            facts.extend(Some(u.branch.clone()).filter(|b| !b.is_empty()));
            facts.extend(
                Some(u.pr.clone())
                    .filter(|p| !p.is_empty())
                    .map(|p| format!("PR #{p}")),
            );
            // The report is in the inbox below: a reported worker needs no second line.
            let sub = match (t, word) {
                (Some(t), "working") => dim(self.doing_now(&t.id)),
                (Some(_), "needs you") => {
                    asks("asks to run a tool: open its thread to allow or deny")
                }
                (_, "reported") => vec![],
                (Some(_), "idle") => {
                    facts.insert(0, "its turn ended without a report".into());
                    dim(facts.join(" · "))
                }
                (None, _) => {
                    facts.insert(0, "no thread here".into());
                    dim(facts.join(" · "))
                }
                _ => dim(facts.join(" · ")),
            };
            workers.push(row(
                look,
                u.id.clone(),
                text,
                word,
                t.map(|t| self.since(t)).unwrap_or_default(),
                sub,
                t.map(|t| Act::Thread(t.id.clone())),
            ));
        }
        for t in &ws {
            let Role::Worker { unit, .. } = &t.role else {
                continue;
            };
            if snap.units.iter().any(|u| &u.id == unit) {
                continue;
            }
            let word = match t.state {
                State::Running => "working",
                State::AwaitingApproval => "needs you",
                State::Failed => "failed",
                State::Idle => "idle",
            };
            workers.push(row(
                Look::of(t.state),
                unit.clone(),
                String::new(),
                word,
                self.since(t),
                dim(if t.state == State::Running {
                    self.doing_now(&t.id)
                } else {
                    "not in the coordinator's unit list yet".into()
                }),
                Some(Act::Thread(t.id.clone())),
            ));
        }

        // The inbox: what workers reported that the coordinator has not read yet. A plain dot, not
        // a tick: nothing here is handled.
        let inbox: Vec<Row> = snap
            .inbox
            .iter()
            .map(|r| {
                let p = &r.pointer;
                let failed = p.status.as_str() == "failed";
                let act = self
                    .threads
                    .iter()
                    .find(|t| t.id == p.agent)
                    .map(|t| Act::Thread(t.id.clone()));
                Row {
                    dot: if failed {
                        Look::Failed.dot(tick)
                    } else {
                        Span::styled(icon(Icon::Idle), th::WARNING.fg())
                    },
                    name: format!("{} → coordinator", p.unit),
                    text: report_line(r),
                    word: (String::new(), th::MUTED),
                    time: String::new(),
                    sub: vec![],
                    act,
                    tone: failed.then_some(th::ERROR),
                }
            })
            .collect();

        // Gates: the questions the coordinator parked for the user, and every thread of the
        // program that waits for an approval.
        let mut gates: Vec<Row> = snap
            .gates
            .iter()
            .filter_map(|g| match g {
                Gate::Open {
                    id,
                    question,
                    options,
                    default_answer,
                } => {
                    let p = Pick::new(id, question, options, default_answer);
                    Some(row(
                        Look::NeedsYou,
                        id.clone(),
                        question.clone(),
                        "needs you",
                        String::new(),
                        vec![
                            Span::styled(
                                format!("{} · default ", p.options.join(" / ")),
                                th::MUTED.fg(),
                            ),
                            Span::styled(p.options[p.default].clone(), th::SECONDARY.fg()),
                        ],
                        Some(Act::Gate(id.clone())),
                    ))
                }
                Gate::Resolved { .. } => None,
            })
            .collect();
        for t in self
            .coordinator_of(&v.program)
            .into_iter()
            .chain(ws.iter().copied())
        {
            if t.state != State::AwaitingApproval {
                continue;
            }
            let name = match &t.role {
                Role::Worker { unit, .. } => unit.clone(),
                _ => "coordinator".into(),
            };
            gates.push(row(
                Look::NeedsYou,
                name,
                "asks to run a tool".into(),
                "needs you",
                self.since(t),
                dim("open its thread to allow or deny"),
                Some(Act::Thread(t.id.clone())),
            ));
        }

        vec![
            Section {
                title: "Coordinator".into(),
                kind: Kind::Lead,
                empty: "its thread is gone (archived or deleted)",
                rows: coord,
            },
            Section {
                title: format!("Workers · {}", workers.len()),
                kind: Kind::Workers,
                empty: "none yet: the coordinator has not delegated anything",
                rows: workers,
            },
            Section {
                title: if inbox.is_empty() {
                    "Inbox".into()
                } else {
                    format!("Inbox · {} unread", inbox.len())
                },
                kind: Kind::Inbox,
                empty: "no reports waiting",
                rows: inbox,
            },
            Section {
                title: format!("Gates · {}", gates.len()),
                kind: Kind::Gates,
                empty: "nothing waits for you",
                rows: gates,
            },
        ]
    }

    // ---- drawing -------------------------------------------------------------------------

    /// The footer hints of the layer (key, what it does), the first ones the last to go.
    pub(super) fn draw_orch(
        &self,
        f: &mut Frame,
        o: &Orch,
        head: Rect,
        body: Rect,
    ) -> &'static [(&'static str, &'static str)] {
        match o {
            Orch::List(sel) => self.draw_list(f, *sel, head, body),
            Orch::Form(x) => self.draw_form(f, x, head, body),
            Orch::Program(v) => self.draw_program(f, v, head, body),
        }
    }

    /// The header row of the layer: `Orchestrate  name  meta` (the first of `metas` that fits) and
    /// `[×]` at the right, which closes it. The rule under it is `rule`, the first row of the body.
    fn draw_head(&self, f: &mut Frame, head: Rect, name: &str, metas: &[Vec<Span<'static>>]) {
        let (w, px) = (head.width as usize, pad_x(head.width) as usize);
        let close = "[×]";
        let mut spans = vec![
            blanks(px),
            Span::styled("Orchestrate", th::MARK.fg().bold()),
        ];
        if !name.is_empty() {
            spans.push(Span::styled(format!("  {name}"), th::TEXT.fg()));
        }
        let used: usize = spans.iter().map(Span::width).sum();
        let room = w.saturating_sub(used + close.width() + px + 1);
        let meta = metas
            .iter()
            .find(|m| m.iter().map(Span::width).sum::<usize>() <= room)
            .or(metas.last())
            .cloned()
            .unwrap_or_default();
        let meta = layout::cut(meta, room);
        let used = used + meta.iter().map(Span::width).sum::<usize>();
        spans.extend(meta);
        spans.push(blanks(w.saturating_sub(used + close.width() + px)));
        spans.push(Span::styled(close, th::SECONDARY.fg()));
        f.render_widget(Line::from(spans), head);
        let at = head.right().saturating_sub((px + close.width()) as u16);
        self.hit(
            Rect::new(at, head.y, close.width() as u16, 1),
            Hit::SettingsClose,
        );
    }

    /// The rule under the header, the width of the content.
    fn head_rule(w: usize, px: usize) -> Line<'static> {
        Line::from(vec![
            blanks(px),
            Span::styled("─".repeat(w.saturating_sub(2 * px)), th::BORDER.fg()),
        ])
    }

    /// `Workers · 3 ─────`: the title in the secondary colour, a dim rule to the margin.
    fn title_line(title: &str, w: usize, px: usize) -> Line<'static> {
        let rule = w.saturating_sub(2 * px + title.width() + 1);
        Line::from(vec![
            blanks(px),
            Span::styled(title.to_string(), th::SECONDARY.fg().bold()),
            Span::styled(format!(" {}", "─".repeat(rule)), th::BORDER.fg()),
        ])
    }

    fn draw_list(
        &self,
        f: &mut Frame,
        sel: usize,
        head: Rect,
        body: Rect,
    ) -> &'static [(&'static str, &'static str)] {
        let (w, px) = (body.width as usize, pad_x(body.width) as usize);
        let progs = self.programs();
        self.draw_head(f, head, &plural(progs.len(), "program"), &[vec![]]);
        let sel = sel.min(progs.len());
        let mut blocks: Vec<Block> = vec![(None, vec![Self::head_rule(w, px)])];
        blocks.push((None, vec![Line::default()]));
        blocks.push((None, vec![Self::title_line("Programs", w, px)]));
        for (i, p) in progs.iter().enumerate() {
            let mut facts = vec![plural(p.workers, "worker")];
            if p.working > 0 {
                facts.push(format!("{} working", p.working));
            }
            if p.waiting > 0 {
                facts.push(format!("{} to answer", plural(p.waiting, "approval")));
            }
            let dot = if p.working > 0 {
                Look::Working
            } else {
                Look::of(p.state)
            }
            .dot(self.tick);
            let line = selectable(
                vec![
                    dot,
                    blanks(1),
                    Span::styled(p.slug.clone(), th::TEXT.fg().bold()),
                    Span::styled(format!("  {}", facts.join(" · ")), th::MUTED.fg()),
                ],
                vec![Span::styled(
                    ago(self.ripd_now() - p.updated),
                    th::MUTED.fg(),
                )],
                w,
                px,
                if i == sel {
                    RowState::Selected
                } else {
                    RowState::Rest
                },
            );
            blocks.push((Some(i), vec![line]));
        }
        blocks.push((None, vec![Line::default()]));
        let n = progs.len();
        blocks.push((
            Some(n),
            vec![selectable(
                vec![
                    Span::styled("+ ", th::ACCENT.fg().bold()),
                    Span::styled("New program", th::TEXT.fg().bold()),
                    Span::styled("  start a coordinator for a new task", th::MUTED.fg()),
                ],
                vec![Span::styled("n", th::MUTED.fg())],
                w,
                px,
                if sel == n {
                    RowState::Selected
                } else {
                    RowState::Rest
                },
            )],
        ));
        let (lines, hits) = window(blocks, sel, body.height as usize);
        for (at, n, i) in hits {
            self.hit(
                Rect::new(body.x, body.y + at as u16, body.width, n as u16),
                Hit::Orch(i),
            );
        }
        f.render_widget(Paragraph::new(lines), body);
        &[
            ("Enter", "open"),
            ("n", "new program"),
            ("↑↓", "select"),
            ("Esc", "close"),
        ]
    }

    /// A row of the program view as lines inside `cell` (the card it is when selected): a glyph, the
    /// name, what it is for and the state, then one dim line. `cols` are the widths of the columns
    /// of the section.
    fn row_lines(r: &Row, kind: Kind, cols: &Cols, cell: &layout::Cell) -> Vec<Line<'static>> {
        let avail = cell.inner.saturating_sub(3);
        let name_style = match kind {
            Kind::Inbox => th::SECONDARY.fg(),
            _ => th::TEXT.fg().bold(),
        };
        let text_style = match kind {
            Kind::Lead => th::MUTED.fg(),
            Kind::Workers => th::SECONDARY.fg(),
            Kind::Inbox | Kind::Gates => th::TEXT.fg(),
        };
        let word = r.state_line();
        let mut body = vec![blanks(1), r.dot.clone(), blanks(1)];
        match kind {
            Kind::Workers | Kind::Inbox => {
                let name = clip(&r.name, cols.name.saturating_sub(2));
                body.push(Span::styled(
                    format!(
                        "{name}{}",
                        " ".repeat(cols.name.saturating_sub(name.width()))
                    ),
                    name_style,
                ));
                let text = clip(&r.text, cols.text);
                body.push(Span::styled(
                    format!(
                        "{text}{}",
                        " ".repeat(cols.text.saturating_sub(text.width()))
                    ),
                    text_style,
                ));
                if cols.word > 0 {
                    body.push(blanks(WORD_GAP));
                    body.extend(word);
                }
            }
            Kind::Lead | Kind::Gates => {
                let right: Vec<Span<'static>> = if kind == Kind::Gates {
                    word
                } else {
                    r.time_line()
                };
                let rw: usize = right.iter().map(Span::width).sum();
                let room = avail.saturating_sub(rw + if rw > 0 { 2 } else { 0 });
                let mut left = vec![Span::styled(r.name.clone(), name_style)];
                if !r.text.is_empty() {
                    left.push(Span::styled(format!("  {}", r.text), text_style));
                }
                let left = layout::cut(left, room);
                let lw: usize = left.iter().map(Span::width).sum();
                body.extend(left);
                body.push(blanks(avail.saturating_sub(lw + rw + 1)));
                body.extend(right);
            }
        }
        let mut lines = vec![cell.row(body)];
        // A line with no text (a unit with no branch yet) is no line.
        if r.sub.iter().any(|s| !s.content.is_empty()) {
            let mut sub = vec![blanks(3)];
            sub.extend(layout::cut(r.sub.clone(), avail));
            lines.push(cell.row(sub));
        }
        lines
    }

    fn draw_program(
        &self,
        f: &mut Frame,
        v: &View,
        head: Rect,
        body: Rect,
    ) -> &'static [(&'static str, &'static str)] {
        let (w, px) = (body.width as usize, pad_x(body.width) as usize);
        let secs = self.sections(v);
        let n: usize = secs.iter().map(|s| s.rows.len()).sum();
        let sel = v.sel.min(n.saturating_sub(1));
        let working = secs[1]
            .rows
            .iter()
            .filter(|r| r.word.0 == "working")
            .count();
        // What waits for the person, said as what it is.
        let gates = v.snap.gates.len();
        let approvals = secs[3].rows.len().saturating_sub(gates);
        let mut asks = vec![];
        if gates > 0 {
            asks.push(plural(gates, "gate"));
        }
        if approvals > 0 {
            asks.push(plural(approvals, "approval"));
        }
        let none = if v.snap.ok {
            ""
        } else {
            " · ripd gave no program data"
        };
        let mut metas = vec![vec![Span::styled(
            format!("  · {working} working{none}"),
            th::MUTED.fg(),
        )]];
        if !asks.is_empty() {
            // The names of what waits, or at least how many when the bar is narrow.
            metas = [asks.join(", "), (gates + approvals).to_string()]
                .map(|a| {
                    vec![
                        Span::styled(format!("  · {working} working{none} · "), th::MUTED.fg()),
                        Span::styled(format!("needs you: {a}"), th::ATTENTION.fg()),
                    ]
                })
                .into();
            // On a phone only what waits for the person.
            metas.push(vec![Span::styled(
                format!("  needs you: {}", gates + approvals),
                th::ATTENTION.fg(),
            )]);
        }
        self.draw_head(f, head, &v.program, &metas);
        // Airy: the border of a selected row's card is the blank row next to it (two lie between
        // rows). When the screen is too short for that, the rows are tight and the selected one is
        // lifted.
        let build = |airy: bool| {
            let mut blocks: Vec<Block> = vec![(None, vec![Self::head_rule(w, px)])];
            blocks.push((None, vec![Line::default()]));
            let mut at = 0;
            for s in &secs {
                blocks.push((None, vec![Self::title_line(&s.title, w, px)]));
                if s.rows.is_empty() {
                    blocks.push((
                        None,
                        vec![Line::styled(
                            format!(
                                "{}{}",
                                " ".repeat(px + 2),
                                clip(s.empty, w.saturating_sub(2 * px + 2))
                            ),
                            th::FAINT.fg(),
                        )],
                    ));
                    blocks.push((None, vec![Line::default()]));
                    continue;
                }
                let inner = w.saturating_sub(2 * px + 2).max(6);
                let cols = Cols::of(s, inner.saturating_sub(3));
                // Between two rows (and a title and a row) are two blank rows; the card's
                // edge takes the one next to its own row.
                if airy {
                    blocks.push((None, vec![Line::default()]));
                }
                for r in &s.rows {
                    let selected = at == sel;
                    let hovered = self.hover == Some(Hit::OrchRow(at));
                    let (e, fill) = layout::card_tones(r.tone, true);
                    let edge = (selected && airy).then_some(e);
                    // The pointer's ground is the card's own box, never more.
                    let fill = if selected {
                        fill
                    } else if hovered {
                        th::HOVER.bg_style()
                    } else {
                        Style::new()
                    };
                    let cell = layout::Cell {
                        lead: px,
                        inner,
                        edge,
                        fill,
                    };
                    let mut body = Self::row_lines(r, s.kind, &cols, &cell);
                    if selected && !airy {
                        // The marker takes the place of the border column.
                        body[0].spans[1] =
                            Span::styled(icon(Icon::Select), th::ACCENT.fg().bold().patch(fill));
                    }
                    if airy {
                        // The two rows around a row are its edges: the card's, the pointer's
                        // ground (the same box) or blank; they answer the pointer like the row.
                        let edge_row = |top| {
                            if selected || hovered {
                                cell.rule(top)
                            } else {
                                Line::default()
                            }
                        };
                        let mut lines = vec![edge_row(true)];
                        lines.extend(body);
                        lines.push(edge_row(false));
                        blocks.push((Some(at), lines));
                    } else {
                        blocks.push((Some(at), body));
                    }
                    at += 1;
                }
                blocks.push((None, vec![Line::default()]));
            }
            blocks
        };
        let mut blocks = build(true);
        if blocks.iter().map(|b| b.1.len()).sum::<usize>() > body.height as usize {
            blocks = build(false);
        }
        let (lines, hits) = window(blocks, sel, body.height as usize);
        // While the choices of a gate are open, the rows drawn are theirs (`orch_click`).
        if v.pick.is_none() {
            // A row answers over its card's box (the page margins are no part of it).
            let (x, cw) = (
                body.x + px as u16,
                (w.saturating_sub(2 * px).max(6) + 2) as u16,
            );
            for (y, n, i) in hits {
                self.hit(
                    Rect::new(x, body.y + y as u16, cw.min(body.width), n as u16),
                    Hit::OrchRow(i),
                );
            }
        }
        f.render_widget(Paragraph::new(lines), body);
        if let Some(p) = &v.pick {
            self.draw_pick(f, p, body);
            return &[
                ("Enter", "answer"),
                ("↑↓", "choose"),
                ("1-9", "answer"),
                ("Esc", "cancel"),
            ];
        }
        match self.act_of(v) {
            Some(Act::Gate(_)) => &[("Enter", "answer"), ("↑↓", "select"), ("Esc", "back")],
            _ => &[("Enter", "open"), ("↑↓", "select"), ("Esc", "back")],
        }
    }

    /// The choices of a gate in a small card over the view: the question, one row per choice (the
    /// default marked), and what ripd refused with.
    fn draw_pick(&self, f: &mut Frame, p: &Pick, body: Rect) {
        let w = body.width.saturating_sub(4).clamp(1, 56);
        let inner_w = (w as usize)
            .saturating_sub(2 + 2 * layout::FRAME_PAD as usize)
            .max(1);
        let question = fold(&p.question, inner_w);
        let error = p
            .error
            .as_deref()
            .map(|e| fold(e, inner_w.saturating_sub(2)));
        let h = (3 + question.len() + 1 + p.options.len() + error.as_ref().map_or(0, |e| e.len()))
            .min(body.height as usize) as u16;
        let layer = Rect::new(
            body.x + (body.width - w) / 2,
            body.y + body.height.saturating_sub(h) / 2,
            w,
            h,
        );
        let c = card(f, layer, &format!("Gate · {}", p.gate), false);
        let mut lines: Vec<Line<'static>> = question
            .into_iter()
            .map(|l| Line::styled(l, th::TEXT.fg().bold()))
            .collect();
        lines.push(Line::default());
        let first = lines.len();
        for (i, o) in p.options.iter().enumerate() {
            lines.push(selectable(
                vec![
                    Span::styled(format!("{} ", i + 1), th::MUTED.fg()),
                    Span::styled(o.clone(), th::TEXT.fg().bold()),
                ],
                if i == p.default {
                    vec![Span::styled("default", th::MUTED.fg())]
                } else {
                    vec![]
                },
                c.inner.width as usize,
                0,
                if i == p.sel {
                    RowState::Selected
                } else {
                    RowState::Rest
                },
            ));
        }
        for e in error.into_iter().flatten() {
            lines.push(Line::styled(
                format!("{} {e}", icon(Icon::Cross)),
                th::ERROR.fg(),
            ));
        }
        for i in 0..p.options.len() {
            let y = c.inner.y + (first + i) as u16;
            if y < c.inner.bottom() {
                self.hit(Rect::new(c.inner.x, y, c.inner.width, 1), Hit::Orch(i));
            }
        }
        f.render_widget(Paragraph::new(lines), c.inner);
    }

    fn draw_form(
        &self,
        f: &mut Frame,
        x: &Form,
        head: Rect,
        body: Rect,
    ) -> &'static [(&'static str, &'static str)] {
        let (w, px) = (body.width as usize, pad_x(body.width) as usize);
        self.draw_head(f, head, "new program", &[vec![]]);
        let running: Vec<String> = self.programs().into_iter().map(|p| p.slug).collect();
        let probs = x.problems(&running);
        let h = body.height.saturating_sub(1) as usize;
        // From the roomiest to the tightest: boxes and the intro, then plain rows.
        let mut built = None;
        for cfg in [
            (true, 2, false),
            (true, 1, false),
            (true, 0, false),
            (false, 1, true),
            (false, 0, true),
            (false, 0, false),
        ] {
            let b = self.form_lines(x, w, px, cfg, &probs);
            let fits = b.lines.len() <= h;
            built = Some(b);
            if fits {
                break;
            }
        }
        let b = built.unwrap();
        // The rule under the header is the first row of the body.
        let area = Rect::new(
            body.x,
            body.y + 1,
            body.width,
            body.height.saturating_sub(1),
        );
        f.render_widget(
            Self::head_rule(w, px),
            Rect::new(body.x, body.y, body.width, 1),
        );
        for (y, n, i) in &b.hits {
            if *y < h {
                self.hit(
                    Rect::new(
                        area.x,
                        area.y + *y as u16,
                        area.width,
                        (*n).min(h - *y) as u16,
                    ),
                    Hit::Orch(*i),
                );
            }
        }
        if let Some((y, col)) = b.cursor.filter(|(y, _)| *y < h) {
            f.set_cursor_position((
                (area.x + col.min(w.saturating_sub(1)) as u16).min(area.right().saturating_sub(1)),
                area.y + y as u16,
            ));
        }
        let mut lines = b.lines;
        lines.truncate(h);
        f.render_widget(Paragraph::new(lines), area);
        &[
            ("Enter", "start"),
            ("Tab", "next"),
            ("←→", "agent"),
            ("Esc", "back"),
        ]
    }

    /// The form as lines: (first line, line count, stop) per clickable area, and the cursor.
    /// `(boxed, intro, gaps)`: a field is a box (else one row) beside its label; `intro` 0 says
    /// nothing, 1 a line, 2 the whole paragraph; `gaps` are the blank rows between plain rows. The
    /// field with the focus has one line of help under it.
    fn form_lines(
        &self,
        x: &Form,
        w: usize,
        px: usize,
        (boxed, intro, gaps): (bool, u8, bool),
        probs: &[Option<String>; 3],
    ) -> Built {
        let text_col = px + 2;
        // The column of the boxes: the marker, the label and a blank after them.
        let box_x = px + 2 + LABEL;
        let room = w.saturating_sub(text_col + px);
        let agent = |claude: bool| if claude { "claude" } else { "grok" };
        let mut b = Built::default();
        let gap = |b: &mut Built| {
            if gaps {
                b.lines.push(Line::default());
            }
        };
        // One dim line at `col`, the first of `tiers` that fits (the last one is clipped).
        let note = |b: &mut Built, col: usize, tiers: &[&str], role: th::Role| {
            let room = w.saturating_sub(col + px);
            let tier = tiers
                .iter()
                .find(|t| t.width() <= room)
                .unwrap_or(&tiers[tiers.len() - 1]);
            b.lines.push(Line::styled(
                format!("{}{}", " ".repeat(col), clip(tier, room)),
                role.fg(),
            ));
        };
        let whole = "A coordinator splits your task into units and starts a worker for each. \
                     Workers report to its inbox; gates wait for you before anything ships.";
        // The whole paragraph when it is at most three rows, else the first sentence's line.
        // A readable measure: the paragraph stops at 88 columns however wide the screen.
        let para = fold(whole, w.saturating_sub(2 * px).min(88));
        let intro = if intro == 2 && para.len() > 3 {
            1
        } else {
            intro
        };
        match intro {
            2 => {
                for l in fold(whole, w.saturating_sub(2 * px).min(88))
                    .into_iter()
                    .take(3)
                {
                    b.lines.push(Line::styled(
                        format!("{}{l}", " ".repeat(px)),
                        th::SECONDARY.fg(),
                    ));
                }
                b.lines.push(Line::default());
            }
            1 => {
                note(
                    &mut b,
                    px,
                    &[
                        "A coordinator splits your task into units and starts a worker for each.",
                        "A coordinator splits your task between workers.",
                        "A task, split between workers.",
                    ],
                    th::SECONDARY,
                );
                b.lines.push(Line::default());
            }
            _ => {}
        }
        type Field<'a> = (usize, &'a str, String, Option<&'a str>, [&'a str; 2]);
        let fields: [Field; 3] = [
            (
                0,
                "Name",
                x.slug.clone(),
                Some("e.g. login-redesign"),
                [
                    "Tells this program apart from others: letters, digits, - _ and . only.",
                    "Letters, digits, - _ and . only.",
                ],
            ),
            (
                1,
                "Agent",
                format!("‹ {} ›", agent(x.claude)),
                None,
                [
                    "Runs the coordinator, which picks the agents of its workers. ← → changes it.",
                    "Runs the coordinator. ← → changes it.",
                ],
            ),
            (
                2,
                "Task",
                x.prompt.clone(),
                Some("e.g. move every screen to the new design system"),
                [
                    "What the program should get done, in plain words; the coordinator splits it up.",
                    "What the program should get done.",
                ],
            ),
        ];
        // The marker and the label of a row of the form.
        let label = |name: &str, on: bool, strong: bool| -> Vec<Span<'static>> {
            let mark = if on {
                Span::styled(icon(Icon::Select), th::ACCENT.fg().bold())
            } else {
                blanks(1)
            };
            let style = match (on, strong) {
                (true, _) => th::TEXT.fg().bold(),
                (false, true) => th::SECONDARY.fg().bold(),
                (false, false) => th::MUTED.fg(),
            };
            vec![
                blanks(px),
                mark,
                blanks(1),
                Span::styled(format!("{name:<LABEL$}"), style),
            ]
        };
        let problem = |b: &mut Built, col: usize, e: &str| {
            let room = w.saturating_sub(col + px);
            b.lines.push(Line::styled(
                format!(
                    "{}{} {}",
                    " ".repeat(col),
                    icon(Icon::Cross),
                    clip(e, room.saturating_sub(2))
                ),
                th::ERROR.fg(),
            ));
        };
        for (i, name, value, placeholder, help) in fields {
            let on = x.field == i;
            let start = b.lines.len();
            if boxed {
                let bw = w.saturating_sub(box_x + px).max(6);
                let vroom = bw.saturating_sub(4);
                let shown = tail(&value, vroom);
                let val: Vec<Span<'static>> = if i == 1 {
                    // The choices: the one this program has between chevrons, the others dim.
                    vec![
                        Span::styled("‹ ", th::MUTED.fg()),
                        Span::styled(agent(x.claude), th::TEXT.fg().bold()),
                        Span::styled(" ›", th::MUTED.fg()),
                        Span::styled("   claude · grok", th::MUTED.fg()),
                    ]
                } else if value.is_empty() {
                    vec![Span::styled(
                        clip(placeholder.unwrap_or_default(), vroom),
                        th::FAINT.fg(),
                    )]
                } else {
                    vec![Span::styled(shown.clone(), th::TEXT.fg())]
                };
                let edge = if on { th::MARK } else { th::BORDER_FOCUS }.fg();
                self.boxed_field(&mut b, label(name, on, false), box_x, bw, edge, val);
                if on && i != 1 {
                    b.cursor = Some((start + 1, box_x + 2 + shown.width()));
                }
            } else {
                let vroom = room.saturating_sub(LABEL);
                let shown = tail(&value, vroom);
                let val = match (value.is_empty(), placeholder) {
                    (true, Some(p)) => Span::styled(clip(p, vroom), th::FAINT.fg()),
                    _ => Span::styled(shown.clone(), th::TEXT.fg()),
                };
                let label_style = if on {
                    th::TEXT.fg().bold()
                } else {
                    th::SECONDARY.fg().bold()
                };
                b.lines.push(selectable(
                    vec![Span::styled(format!("{name:<LABEL$}"), label_style), val],
                    vec![],
                    w,
                    px,
                    if on {
                        RowState::Selected
                    } else {
                        RowState::Rest
                    },
                ));
                if on && i != 1 {
                    b.cursor = Some((start, text_col + LABEL + shown.width()));
                }
            }
            let col = if boxed { box_x } else { text_col };
            if on {
                note(&mut b, col, &help, th::MUTED);
            }
            if let Some(e) = &probs[i] {
                problem(&mut b, col, e);
            }
            b.hits.push((start, b.lines.len() - start, i));
            gap(&mut b);
        }
        let folder = short_path(&self.cwd, w.saturating_sub(box_x + px + 4).max(4));
        if boxed {
            let bw = w.saturating_sub(box_x + px).max(6);
            self.boxed_field(
                &mut b,
                label("Folder", false, false),
                box_x,
                bw,
                th::BORDER_FOCUS.fg(),
                vec![Span::styled(folder, th::TEXT.fg())],
            );
        } else {
            b.lines.push(Line::from(vec![
                blanks(text_col),
                Span::styled(format!("{:<LABEL$}", "Folder"), th::MUTED.fg().bold()),
                Span::styled(
                    short_path(&self.cwd, room.saturating_sub(LABEL)),
                    th::PATH.fg(),
                ),
            ]));
        }
        gap(&mut b);
        let start = b.lines.len();
        let on = x.field == 3;
        if boxed {
            let mut spans = vec![blanks(px), blanks(1), blanks(1), blanks(LABEL)];
            if on {
                spans[1] = Span::styled(icon(Icon::Select), th::ACCENT.fg().bold());
            }
            let (br, name) = if on {
                (th::MARK.fg().bold(), th::TEXT.fg().bold())
            } else {
                (th::SECONDARY.fg(), th::SECONDARY.fg().bold())
            };
            spans.extend([
                Span::styled("[ ", br),
                Span::styled("Start program", name),
                Span::styled(" ]", br),
            ]);
            b.lines.push(Line::from(spans));
        } else {
            b.lines.push(selectable(
                vec![Span::styled("Start program", th::TEXT.fg().bold())],
                vec![],
                w,
                px,
                if on {
                    RowState::Selected
                } else {
                    RowState::Rest
                },
            ));
        }
        let col = if boxed { box_x } else { text_col };
        if on {
            note(
                &mut b,
                col,
                &[
                    "Starts the coordinator, then shows the program running here.",
                    "Starts the coordinator.",
                ],
                th::MUTED,
            );
        }
        if let Some(r) = &x.refused {
            problem(&mut b, col, r);
        }
        b.hits.push((start, b.lines.len() - start, 3));
        b
    }

    /// An input box of the form, three rows: `label` on its middle row, the frame in `edge`, `val`
    /// inside it with a blank each side.
    fn boxed_field(
        &self,
        b: &mut Built,
        label: Vec<Span<'static>>,
        box_x: usize,
        bw: usize,
        edge: ratatui::style::Style,
        val: Vec<Span<'static>>,
    ) {
        let inner = bw.saturating_sub(2);
        let top = |l: char, r: char| {
            Line::from(vec![
                blanks(box_x),
                Span::styled(format!("{l}{}{r}", "─".repeat(inner)), edge),
            ])
        };
        b.lines.push(top('╭', '╮'));
        let val = layout::cut(val, inner.saturating_sub(2));
        let used: usize = val.iter().map(Span::width).sum();
        let mut mid = label;
        mid.push(Span::styled("│ ", edge));
        mid.extend(val);
        mid.push(blanks(inner.saturating_sub(used + 2)));
        mid.push(Span::styled(" │", edge));
        b.lines.push(Line::from(mid));
        b.lines.push(top('╰', '╯'));
    }
}

#[derive(Default)]
struct Built {
    lines: Vec<Line<'static>>,
    /// (first line, lines, stop).
    hits: Vec<(usize, usize, usize)>,
    /// (line, column) of the text cursor.
    cursor: Option<(usize, usize)>,
}
