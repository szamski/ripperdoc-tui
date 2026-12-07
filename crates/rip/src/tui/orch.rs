//! `/orchestrate`: the form that starts a program, and the view that shows it running.
//!
//! What a program is: a coordinator thread plus worker threads. The coordinator splits the task
//! into units, `delegate`s each one to a worker thread, reads the workers' reports (the inbox),
//! keeps score (units, ledger) and parks questions for the user (gates). ripd stores all of that
//! (`orch` RPC) and the threads (`thread.list`: `Role::Coordinator` / `Role::Worker`).
//!
//! - [`Orch::Form`]: name, agent and task, each with a plain-language explanation and inline
//!   validation. Enter starts the coordinator and opens the program view.
//! - [`Orch::Program`]: the running program in four sections: the coordinator, the workers (state,
//!   activity, elapsed), the inbox (worker reports the coordinator has not read yet) and the gates
//!   (questions and approvals waiting for the user). Enter or a click opens the thread of a row.
//! - [`Orch::List`]: the programs ripd knows (shown first when there are any), plus "New program".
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
    layout::{self, RowState, pad_x, section_title, selectable},
    theme as th,
    ui::{bar, clip, fold, plural, short_path, tail},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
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
    /// The agent the form opened with: what "Default" says.
    pub default_claude: bool,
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
            default_claude: claude,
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
    at: Option<Instant>,
}

impl View {
    pub(super) fn new(program: &str) -> Self {
        Self {
            program: program.into(),
            sel: 0,
            snap: Snap::default(),
            goals: HashMap::new(),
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

/// A row of the program view.
struct Row {
    dot: Span<'static>,
    name: String,
    text: String,
    /// The state in a word, and its colour.
    word: (String, th::Role),
    time: String,
    sub: String,
    /// The thread Enter opens.
    target: Option<String>,
}

struct Section {
    title: String,
    help: &'static str,
    empty: &'static str,
    rows: Vec<Row>,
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
            KeyCode::Enter => {
                if let Some(id) = self.target_of(&v) {
                    self.open_thread(id);
                    return None;
                }
            }
            _ => {}
        }
        Some(Orch::Program(v))
    }

    /// The thread Enter opens on the selected row of the view.
    fn target_of(&self, v: &View) -> Option<String> {
        self.sections(v)
            .into_iter()
            .flat_map(|s| s.rows)
            .nth(v.sel)
            .and_then(|r| r.target)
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
            Orch::Program(mut v) => {
                v.sel = i;
                match self.target_of(&v) {
                    Some(id) => {
                        self.open_thread(id);
                        None
                    }
                    None => Some(Orch::Program(v)),
                }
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
            Orch::Program(v) => {
                let n = self.sections(v).iter().map(|s| s.rows.len()).sum();
                v.sel = step(v.sel, n);
            }
            Orch::Form(_) => {}
        }
    }

    // ---- what the view shows -------------------------------------------------------------

    /// The glyph of a thread's state: the spinner while it works.
    pub(super) fn dot(&self, state: State) -> Span<'static> {
        match state {
            State::Running => layout::spinner_span(self.tick),
            State::AwaitingApproval => Span::styled(icon(Icon::Approval), th::WARNING.fg().bold()),
            State::Failed => Span::styled(icon(Icon::Failed), th::ERROR.fg().bold()),
            State::Idle => Span::styled(icon(Icon::Idle), th::OK.fg()),
        }
    }

    /// How long a thread has been at its turn, or since it last did anything.
    fn since(&self, t: &Thread) -> String {
        match (t.state, self.act.get(&t.id)) {
            (State::Running | State::AwaitingApproval, Some(a)) => duration(a.start.elapsed()),
            (State::Running | State::AwaitingApproval, None) => String::new(),
            _ if t.updated_at > 0 => ago(self.ripd_now() - t.updated_at),
            _ => String::new(),
        }
    }

    fn sections(&self, v: &View) -> Vec<Section> {
        let ws = self.workers_of(&v.program);
        let snap = &v.snap;

        // The coordinator.
        let coord = match self.coordinator_of(&v.program) {
            Some(t) => {
                let (word, role) = match t.state {
                    State::Running => ("working", th::RUNNING),
                    State::AwaitingApproval => ("needs you", th::WARNING),
                    State::Failed => ("failed", th::ERROR),
                    State::Idle => ("waiting", th::MUTED),
                };
                let sub = match t.state {
                    State::Running => self.doing_now(&t.id),
                    State::AwaitingApproval => {
                        "waiting for your approval: open it to answer".into()
                    }
                    State::Failed => "its last turn failed: open it to see why".into(),
                    State::Idle if ws.iter().any(|w| w.state == State::Running) => {
                        "idle, waiting for a worker to report".into()
                    }
                    State::Idle => "idle until a worker reports or you write to it".into(),
                };
                vec![Row {
                    dot: self.dot(t.state),
                    name: "coordinator".into(),
                    text: String::new(),
                    word: (word.into(), role),
                    time: self.since(t),
                    sub,
                    target: Some(t.id.clone()),
                }]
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
            let unit_word = u.state.as_str().to_string();
            let (word, role) = match (t.map(|t| t.state), u.state.as_str()) {
                (Some(State::Running), _) => ("working".to_string(), th::RUNNING),
                (Some(State::AwaitingApproval), _) => ("needs you".into(), th::WARNING),
                (Some(State::Failed), _) | (_, "failed") => ("failed".into(), th::ERROR),
                (_, "done") => ("done".into(), th::OK),
                (_, "abandoned") => (unit_word.clone(), th::MUTED),
                (Some(State::Idle), _) => ("finished".into(), th::OK),
                (None, _) => (unit_word.clone(), th::MUTED),
            };
            let mut facts = vec![format!("unit {unit_word}")];
            facts.extend(Some(u.branch.clone()).filter(|b| !b.is_empty()));
            facts.extend(
                Some(u.pr.clone())
                    .filter(|p| !p.is_empty())
                    .map(|p| format!("PR #{p}")),
            );
            let sub = match t.map(|t| t.state) {
                Some(State::Running) => self.doing_now(&t.unwrap().id),
                Some(State::AwaitingApproval) => {
                    "waiting for your approval: open it to answer".into()
                }
                _ => facts.join(" · "),
            };
            workers.push(Row {
                dot: t.map_or_else(
                    || Span::styled(icon(Icon::Idle), th::MUTED.fg()),
                    |t| self.dot(t.state),
                ),
                name: u.id.clone(),
                text,
                word: (word, role),
                time: t.map(|t| self.since(t)).unwrap_or_default(),
                sub,
                target: t.map(|t| t.id.clone()),
            });
        }
        for t in &ws {
            let Role::Worker { unit, .. } = &t.role else {
                continue;
            };
            if snap.units.iter().any(|u| &u.id == unit) {
                continue;
            }
            let (word, role) = match t.state {
                State::Running => ("working", th::RUNNING),
                State::AwaitingApproval => ("needs you", th::WARNING),
                State::Failed => ("failed", th::ERROR),
                State::Idle => ("finished", th::OK),
            };
            workers.push(Row {
                dot: self.dot(t.state),
                name: unit.clone(),
                text: String::new(),
                word: (word.into(), role),
                time: self.since(t),
                sub: if t.state == State::Running {
                    self.doing_now(&t.id)
                } else {
                    "not in the coordinator's unit list yet".into()
                },
                target: Some(t.id.clone()),
            });
        }

        // The inbox: what workers reported that the coordinator has not read yet.
        let inbox: Vec<Row> = snap
            .inbox
            .iter()
            .map(|r| {
                let p = &r.pointer;
                let failed = p.status.as_str() == "failed";
                let target = self
                    .threads
                    .iter()
                    .find(|t| t.id == p.agent)
                    .map(|t| t.id.clone());
                Row {
                    dot: if failed {
                        Span::styled(icon(Icon::Cross), th::ERROR.fg().bold())
                    } else {
                        Span::styled(icon(Icon::Check), th::OK.fg())
                    },
                    name: format!("{} → coordinator", p.unit),
                    text: String::new(),
                    word: (
                        p.status.as_str().to_string(),
                        if failed { th::ERROR } else { th::OK },
                    ),
                    time: String::new(),
                    sub: r
                        .text
                        .as_deref()
                        .map(first_line)
                        .filter(|l| !l.is_empty())
                        .unwrap_or_else(|| p.report.clone()),
                    target,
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
                } => Some(Row {
                    dot: Span::styled(icon(Icon::Approval), th::WARNING.fg().bold()),
                    name: id.clone(),
                    text: question.clone(),
                    word: ("open".into(), th::WARNING),
                    time: String::new(),
                    sub: format!(
                        "options {options} · default {default_answer} · answer: rip orch gate resolve {id} <answer>"
                    ),
                    target: self.coordinator_of(&v.program).map(|t| t.id.clone()),
                }),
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
            gates.push(Row {
                dot: self.dot(t.state),
                name,
                text: "asks to run a tool".into(),
                word: ("approval".into(), th::WARNING),
                time: self.since(t),
                sub: "open the thread to allow or deny".into(),
                target: Some(t.id.clone()),
            });
        }

        vec![
            Section {
                title: "Coordinator".into(),
                help: "plans the work, starts the workers and keeps score",
                empty: "its thread is gone (archived or deleted)",
                rows: coord,
            },
            Section {
                title: format!("Workers · {}", workers.len()),
                help: "each gets one piece of the task (a unit) and reports when it is done",
                empty: "none yet: the coordinator has not handed anything out",
                rows: workers,
            },
            Section {
                title: format!("Inbox · {} unread", inbox.len()),
                help: "worker reports the coordinator has not read yet",
                empty: "empty: every report was read",
                rows: inbox,
            },
            Section {
                title: format!("Gates · {}", gates.len()),
                help: "questions and approvals that wait for you",
                empty: "nothing waits for you",
                rows: gates,
            },
        ]
    }

    // ---- drawing -------------------------------------------------------------------------

    /// The footer hints of the layer, longest first.
    pub(super) fn draw_orch(
        &self,
        f: &mut Frame,
        o: &Orch,
        head: Rect,
        body: Rect,
    ) -> &'static [&'static str] {
        match o {
            Orch::List(sel) => self.draw_list(f, *sel, head, body),
            Orch::Form(x) => self.draw_form(f, x, head, body),
            Orch::Program(v) => self.draw_program(f, v, head, body),
        }
    }

    fn draw_list(
        &self,
        f: &mut Frame,
        sel: usize,
        head: Rect,
        body: Rect,
    ) -> &'static [&'static str] {
        let (w, px) = (body.width as usize, pad_x(body.width) as usize);
        let progs = self.programs();
        f.render_widget(bar("Orchestrate", &plural(progs.len(), "program"), w), head);
        let sel = sel.min(progs.len());
        let mut blocks: Vec<Block> = vec![(None, vec![Line::default()])];
        let mut title = vec![blanks(px)];
        title.extend(section_title("Programs", w.saturating_sub(2 * px)).spans);
        blocks.push((None, vec![Line::from(title)]));
        for (i, p) in progs.iter().enumerate() {
            let mut facts = vec![plural(p.workers, "worker")];
            if p.working > 0 {
                facts.push(format!("{} working", p.working));
            }
            if p.waiting > 0 {
                facts.push(format!("{} need you", p.waiting));
            }
            let dot = if p.working > 0 {
                layout::spinner_span(self.tick)
            } else {
                self.dot(p.state)
            };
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
            "↑↓ select · enter open · n new program · esc close",
            "↑↓ select · enter open · n new · esc",
            "enter open · n new · esc",
        ]
    }

    fn draw_program(
        &self,
        f: &mut Frame,
        v: &View,
        head: Rect,
        body: Rect,
    ) -> &'static [&'static str] {
        let (w, px) = (body.width as usize, pad_x(body.width) as usize);
        let secs = self.sections(v);
        let n: usize = secs.iter().map(|s| s.rows.len()).sum();
        let sel = v.sel.min(n.saturating_sub(1));
        let waiting = secs[3].rows.len();
        let working = secs[1]
            .rows
            .iter()
            .filter(|r| r.word.0 == "working")
            .count();
        let mut summary = vec![format!("{working} working")];
        if waiting > 0 {
            summary.push(format!("{waiting} need you"));
        }
        if !v.snap.ok {
            summary.push("ripd gave no program data".into());
        }
        f.render_widget(
            bar(
                "Orchestrate",
                &format!("{} · {}", v.program, summary.join(" · ")),
                w,
            ),
            head,
        );
        // The one-line explanations under the titles, when everything still fits.
        let rows = secs
            .iter()
            .map(|s| {
                s.rows
                    .iter()
                    .map(|r| 1 + usize::from(!r.sub.is_empty()))
                    .sum::<usize>()
                    .max(1)
            })
            .sum::<usize>();
        let help = 1 + rows + 4 * 3 + 4 <= body.height as usize;
        let mut blocks: Vec<Block> = vec![(None, vec![Line::default()])];
        let mut at = 0;
        for s in &secs {
            let mut title = vec![blanks(px)];
            title.extend(section_title(&s.title, w.saturating_sub(2 * px)).spans);
            let mut head = vec![Line::from(title)];
            if help {
                head.push(Line::styled(
                    format!(
                        "{}{}",
                        " ".repeat(px + 2),
                        clip(s.help, w.saturating_sub(2 * px + 2))
                    ),
                    th::MUTED.fg(),
                ));
            }
            blocks.push((None, head));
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
            }
            for r in &s.rows {
                let state = if at == sel {
                    RowState::Selected
                } else {
                    RowState::Rest
                };
                let mut left = vec![
                    r.dot.clone(),
                    blanks(1),
                    Span::styled(r.name.clone(), th::TEXT.fg().bold()),
                ];
                if !r.text.is_empty() {
                    left.push(Span::styled(format!("  {}", r.text), th::SECONDARY.fg()));
                }
                let mut right = vec![Span::styled(r.word.0.clone(), r.word.1.fg())];
                if !r.time.is_empty() {
                    right.push(Span::styled(format!(" {}", r.time), th::MUTED.fg()));
                }
                let mut lines = vec![selectable(left, right, w, px, state)];
                if !r.sub.is_empty() {
                    let room = w.saturating_sub(2 * px + 4);
                    let sub = Line::from(vec![
                        blanks(px + 4),
                        Span::styled(clip(&r.sub, room), th::MUTED.fg()),
                        blanks(room.saturating_sub(r.sub.width().min(room)) + px),
                    ]);
                    lines.push(if state == RowState::Selected {
                        th::lift(sub)
                    } else {
                        sub
                    });
                }
                blocks.push((Some(at), lines));
                at += 1;
            }
            blocks.push((None, vec![Line::default()]));
        }
        let (lines, hits) = window(blocks, sel, body.height as usize);
        for (y, n, i) in hits {
            self.hit(
                Rect::new(body.x, body.y + y as u16, body.width, n as u16),
                Hit::Orch(i),
            );
        }
        f.render_widget(Paragraph::new(lines), body);
        &[
            "↑↓ select · enter open the thread · esc programs",
            "↑↓ select · enter open · esc back",
            "enter open · esc",
        ]
    }

    fn draw_form(
        &self,
        f: &mut Frame,
        x: &Form,
        head: Rect,
        body: Rect,
    ) -> &'static [&'static str] {
        let (w, px) = (body.width as usize, pad_x(body.width) as usize);
        f.render_widget(bar("Orchestrate", "new program", w), head);
        let running: Vec<String> = self.programs().into_iter().map(|p| p.slug).collect();
        let probs = x.problems(&running);
        let h = body.height as usize;
        // From the roomiest to the tightest: the intro, the blank rows, rows per explanation.
        let mut built = None;
        for cfg in [
            (true, true, 2),
            (false, true, 2),
            (false, false, 2),
            (false, false, 1),
        ] {
            let b = self.form_lines(x, w, px, cfg, &probs);
            let fits = b.lines.len() <= h;
            built = Some(b);
            if fits {
                break;
            }
        }
        let b = built.unwrap();
        for (y, n, i) in &b.hits {
            if *y < h {
                self.hit(
                    Rect::new(
                        body.x,
                        body.y + *y as u16,
                        body.width,
                        (*n).min(h - *y) as u16,
                    ),
                    Hit::Orch(*i),
                );
            }
        }
        if let Some((y, col)) = b.cursor.filter(|(y, _)| *y < h) {
            f.set_cursor_position((
                (body.x + col.min(w.saturating_sub(1)) as u16).min(body.right().saturating_sub(1)),
                body.y + y as u16,
            ));
        }
        let mut lines = b.lines;
        lines.truncate(h);
        f.render_widget(Paragraph::new(lines), body);
        &[
            "tab next · ←→ agent · enter start · esc back",
            "tab next · enter start · esc",
            "tab · enter · esc",
        ]
    }

    /// The form as lines: (first line, line count, stop) per clickable area, and the cursor.
    fn form_lines(
        &self,
        x: &Form,
        w: usize,
        px: usize,
        (intro, gaps, rows): (bool, bool, usize),
        probs: &[Option<String>; 3],
    ) -> Built {
        let text_col = px + 2;
        let room = w.saturating_sub(text_col + px);
        let agent = |claude: bool| if claude { "claude" } else { "grok" };
        let mut b = Built::default();
        let gap = |b: &mut Built| {
            if gaps {
                b.lines.push(Line::default());
            }
        };
        let note = |b: &mut Built, tiers: &[String], role: th::Role| {
            let tier = tiers
                .iter()
                .find(|t| fold(t, room).len() <= rows)
                .unwrap_or(&tiers[tiers.len() - 1]);
            let mut folded = fold(tier, room);
            if folded.len() > rows {
                folded.truncate(rows);
                if let Some(last) = folded.last_mut() {
                    *last = clip(&format!("{last}…"), room);
                }
            }
            for l in folded {
                b.lines.push(Line::styled(
                    format!("{}{l}", " ".repeat(text_col)),
                    role.fg(),
                ));
            }
        };
        if intro {
            note(
                &mut b,
                &[
                    "A coordinator agent splits your task into pieces (units), starts a worker agent for each and keeps score. You follow all of it in the program view.".into(),
                    "A coordinator agent splits your task between worker agents and keeps score.".into(),
                ],
                th::SECONDARY,
            );
            b.lines.push(Line::default());
        }
        type Field<'a> = (usize, &'a str, String, Option<&'a str>, Vec<String>);
        let d = agent(x.default_claude);
        let fields: [Field; 3] = [
            (
                0,
                "Name",
                x.slug.clone(),
                Some("login-redesign"),
                vec![
                    "A short name that tells this program apart from others. Example: login-redesign. Required; one program per name.".into(),
                    "A short name for this program, e.g. login-redesign. Required.".into(),
                    "A short name, e.g. login-redesign.".into(),
                ],
            ),
            (
                1,
                "Agent",
                format!("‹ {} ›", agent(x.claude)),
                None,
                vec![
                    format!("Runs the coordinator, which picks the agents of its workers. ← → changes it. Default: {d}, your current agent."),
                    format!("Runs the coordinator. ← → changes it. Default: {d}."),
                    format!("← → changes it. Default: {d}."),
                ],
            ),
            (
                2,
                "Task",
                x.prompt.clone(),
                Some("move every screen to the new design system"),
                vec![
                    "What the whole program should get done, in plain words; the coordinator splits it into pieces for the workers. Example: move every screen to the new design system, one PR per screen. Required.".into(),
                    "What the program should get done, in plain words. Example: move every screen to the new design system. Required.".into(),
                    "What to get done, e.g. fix all failing tests. Required.".into(),
                ],
            ),
        ];
        for (i, label, value, placeholder, tiers) in fields {
            let on = x.field == i;
            let start = b.lines.len();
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
                vec![Span::styled(format!("{label:<LABEL$}"), label_style), val],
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
            note(&mut b, &tiers, th::MUTED);
            if let Some(e) = &probs[i] {
                b.lines.push(Line::styled(
                    format!(
                        "{}{} {}",
                        " ".repeat(text_col),
                        icon(Icon::Cross),
                        clip(e, room.saturating_sub(2))
                    ),
                    th::ERROR.fg(),
                ));
            }
            b.hits.push((start, b.lines.len() - start, i));
            gap(&mut b);
        }
        b.lines.push(Line::from(vec![
            blanks(text_col),
            Span::styled(format!("{:<LABEL$}", "Folder"), th::MUTED.fg().bold()),
            Span::styled(
                short_path(&self.cwd, room.saturating_sub(LABEL)),
                th::PATH.fg(),
            ),
        ]));
        if rows > 1 || gaps {
            note(
                &mut b,
                &[
                    "Where the agents work: the folder rip was started in.".into(),
                    "Where the agents work.".into(),
                ],
                th::MUTED,
            );
        }
        gap(&mut b);
        let start = b.lines.len();
        b.lines.push(selectable(
            vec![Span::styled("Start the program", th::TEXT.fg().bold())],
            vec![Span::styled("enter", th::MUTED.fg())],
            w,
            px,
            if x.field == 3 {
                RowState::Selected
            } else {
                RowState::Rest
            },
        ));
        if rows > 1 {
            note(
                &mut b,
                &[
                    "Starts the coordinator thread, then shows the program running here.".into(),
                    "Starts the coordinator, then shows the program.".into(),
                ],
                th::MUTED,
            );
        }
        if let Some(r) = &x.refused {
            b.lines.push(Line::styled(
                format!(
                    "{}{} {}",
                    " ".repeat(text_col),
                    icon(Icon::Cross),
                    clip(r, room.saturating_sub(2))
                ),
                th::ERROR.fg(),
            ));
        }
        b.hits.push((start, b.lines.len() - start, 3));
        b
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
