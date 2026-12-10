//! `rip watch`: notifications without a TUI. It follows the thread list of one or every ripd and,
//! when a thread needs you, ends a turn or fails, tells the terminal it runs in. In Rex that is a
//! status record per thread (OSC 7501 with an `id`, which Rex turns into a notification per its own
//! settings, on every client): `blocked` with `kind=permission` or `question` and what is asked
//! (`Approve Bash: cargo test`; a question is told as it is asked), `done` (the first sentence of the
//! last answer, `Fixed the build. · 1m19s`), `error` (its first line), and for the coordinator
//! of an Orchestrate program `working` with `progress` of its units. A thread started by another
//! (a spawned thread, an Orchestrate worker) is a record below its parent's (`parent/child`), so Rex
//! shows it under it. In any other terminal a macOS notification. Deciding is pure (`phase_of`,
//! `Board`, `Tracker`), delivering is one place (`main loop`), so no notification is ever shown by a
//! test. The open TUI uses `phase_of` and `Counts` too, for the threads it does not show.

use crate::{
    activity::{self, Phase},
    conn::{self, Conn, Target},
};
use anyhow::Result;
use rip_proto::{
    Activity, Provider, Role, State, Thread, home_dir,
    notify::{self, Cfg, Kind, Sender},
};
use serde_json::json;
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

/// The phase a thread is in after a change, `None` when it stays as it was (an idle thread keeps
/// its `done` until its next turn). `kind` is what the change meant ([`notify::kind_of`]); a kind
/// the settings switch off is not an attention phase, it clears the thread's record.
pub fn phase_of(cfg: &Cfg, state: State, kind: Option<Kind>) -> Option<Phase> {
    let wanted = |k, p| if cfg.wants(k) { p } else { Phase::Idle };
    match (kind, state) {
        (Some(k @ Kind::NeedsYou), _) => Some(wanted(k, Phase::Blocked)),
        (Some(k @ Kind::Done), _) => Some(wanted(k, Phase::Done)),
        (Some(k @ Kind::Error), _) => Some(wanted(k, Phase::Error)),
        (None, State::Running) => Some(Phase::Working),
        _ => None,
    }
}

/// How many threads are in each phase.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Counts {
    pub waiting: usize,
    pub working: usize,
    pub done: usize,
    pub failed: usize,
}

impl Counts {
    /// The one line of the block status: `2 waiting for you · 1 working`; empty when all is quiet.
    pub fn line(&self) -> String {
        [
            (self.waiting, "waiting for you"),
            (self.failed, "failed"),
            (self.done, "finished"),
            (self.working, "working"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, w)| format!("{n} {w}"))
        .collect::<Vec<_>>()
        .join(" · ")
    }

    /// The status of the terminal itself while it shows no thread. Only `working` or `idle`: the
    /// threads that need you have records of their own, and Rex notifies from those; a second
    /// `blocked` here would announce each of them twice.
    pub fn osc(&self) -> String {
        let phase = if self.working > 0 {
            Phase::Working
        } else {
            Phase::Idle
        };
        activity::osc(phase, "", "ripperdoc", &self.line())
    }
}

/// A record told to the terminal for one thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    /// The Rex id: `parent/child`, one hashed segment per thread.
    pub path: String,
    pub phase: Phase,
    pub app: String,
    pub title: String,
    pub msg: String,
    /// Percent, only when it is really known.
    pub progress: Option<u8>,
}

impl Told {
    /// The thread is quiet or gone: nothing to show.
    fn idle() -> Self {
        Self {
            path: String::new(),
            phase: Phase::Idle,
            app: String::new(),
            title: String::new(),
            msg: String::new(),
            progress: None,
        }
    }

    /// Has a record on the terminal: the phases that need the user or ended, and a `working` that
    /// knows how far it is.
    fn shown(&self) -> bool {
        matches!(
            self.phase,
            Phase::Blocked | Phase::Asking | Phase::Done | Phase::Error
        ) || (self.phase == Phase::Working && self.progress.is_some())
    }

    /// The same news (a changed title is not news).
    fn same(&self, o: &Self) -> bool {
        (self.phase, &self.msg, self.progress) == (o.phase, &o.msg, o.progress)
    }
}

/// What the terminal was told about each thread (one Rex status record per thread), kept so that
/// the same news is told once: ripd repeats a state, the user answers elsewhere, a list is
/// replayed, and each (thread, phase) still makes one record and one notification.
#[derive(Default)]
pub struct Signals(HashMap<String, Told>);

impl Signals {
    /// `thread` is now as `now` says. Returns the escape sequence to write: a record for what needs
    /// the user, ended or has progress, the removal of that record for the rest, and nothing when
    /// the thread was already told so. Rex removes the records below a record it clears, so a
    /// thread with such records is made `idle` instead.
    pub fn set(&mut self, thread: &str, now: Told) -> String {
        let was = match now.phase {
            Phase::Idle => self.0.remove(thread),
            _ => self.0.insert(thread.into(), now.clone()),
        };
        if was.as_ref().is_some_and(|w| w.same(&now)) {
            String::new()
        } else if now.shown() {
            activity::record(
                &now.path,
                now.phase,
                &now.app,
                &now.title,
                &now.msg,
                now.progress,
            )
        } else if let Some(w) = was.filter(Told::shown) {
            let below = format!("{}/", w.path);
            if self
                .0
                .values()
                .any(|t| t.shown() && t.path.starts_with(&below))
            {
                activity::record(&w.path, Phase::Idle, "", "", "", None)
            } else {
                activity::clear(&w.path)
            }
        } else {
            String::new()
        }
    }

    /// The user looked at the thread, or it is gone.
    pub fn clear(&mut self, thread: &str) -> String {
        self.set(thread, Told::idle())
    }

    /// The threads that have a record on the terminal now.
    pub fn with_records(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|(_, t)| t.shown())
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn counts(&self) -> Counts {
        let n = |f: fn(&Phase) -> bool| self.0.values().filter(|t| f(&t.phase)).count();
        Counts {
            waiting: n(|p| matches!(p, Phase::Blocked | Phase::Asking)),
            working: n(|p| *p == Phase::Working),
            done: n(|p| *p == Phase::Done),
            failed: n(|p| *p == Phase::Error),
        }
    }
}

/// Who started whom, by thread key (`host/id`): a worker hangs under its coordinator, a spawned
/// thread under the thread that spawned it.
#[derive(Default)]
pub struct Tree(HashMap<String, String>);

impl Tree {
    fn learn(&mut self, host: &str, t: &Thread) {
        let parent = match &t.role {
            Role::Worker { parent, .. } => Some(parent),
            _ => t.created_by.as_ref(),
        };
        match parent {
            Some(p) => self.0.insert(key(host, &t.id), key(host, p)),
            None => self.0.remove(&key(host, &t.id)),
        };
    }

    /// The Rex id of a thread: the ids of its ancestors, oldest first, then its own.
    fn path(&self, host: &str, id: &str) -> String {
        let mut chain = vec![key(host, id)];
        // The chain is short (ripd allows 3 spawns deep); the bound is for a loop that cannot be.
        while chain.len() < 8
            && let Some(p) = self.0.get(chain.last().unwrap())
            && !chain.contains(p)
        {
            chain.push(p.clone());
        }
        chain
            .iter()
            .rev()
            .map(|k| record_id(k))
            .collect::<Vec<_>>()
            .join("/")
    }
}

fn key(host: &str, id: &str) -> String {
    format!("{host}/{id}")
}

/// `42s`, `1m19s`, `2h05m`.
fn took(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

/// An AskUserQuestion's detail (`Activity::detail`), not a tool approval's.
fn is_question(detail: &str) -> bool {
    detail.starts_with("Question")
}

/// A worker tells what stops its program (it needs you, it failed); that it finished is the news of
/// its coordinator's progress.
fn tells(t: &Thread, kind: Option<Kind>) -> bool {
    announces(t) || matches!(kind, Some(Kind::NeedsYou | Kind::Error))
}

/// Everything `rip watch` knows about the threads it follows, and what it tells a Rex terminal about
/// them. Pure: it returns the bytes to write.
#[derive(Default)]
pub struct Board {
    signals: Signals,
    tree: Tree,
    /// The last version of each thread, to tell again when a detail or its units arrive later.
    threads: HashMap<String, Thread>,
    /// What each waiting thread asks (`Activity::detail`).
    asks: HashMap<String, String>,
    /// What a thread whose turn just ended last said, until its change is told.
    answers: HashMap<String, String>,
    /// Units done and to do of the program of each coordinator.
    units: HashMap<String, (u64, u64)>,
    /// When the turn of each running thread was first seen.
    since: HashMap<String, Instant>,
}

impl Board {
    /// The threads a connection starts with: who started whom, and what each is.
    pub fn list(&mut self, host: &str, list: &[Thread]) {
        for t in list {
            self.tree.learn(host, t);
            self.threads.insert(key(host, &t.id), t.clone());
        }
    }

    /// What a thread last said, for the change that ends its turn (it comes just before it).
    pub fn said(&mut self, host: &str, id: &str, answer: String) {
        self.answers.insert(key(host, id), answer);
    }

    /// A thread changed (`kind`: what it meant). `home` is where a TUI marks the thread it shows.
    pub fn changed(
        &mut self,
        cfg: &Cfg,
        home: &Path,
        host: &str,
        t: &Thread,
        kind: Option<Kind>,
        now: Instant,
    ) -> String {
        let k = key(host, &t.id);
        let answer = self.answers.remove(&k);
        self.tree.learn(host, t);
        self.threads.insert(k.clone(), t.clone());
        if t.state != State::AwaitingApproval {
            self.asks.remove(&k);
        }
        let mut out = String::new();
        // What a TUI shows now is no news, and its old record goes.
        for r in self.signals.with_records().into_iter().chain([k.clone()]) {
            if shown(home, r.rsplit('/').next().unwrap_or(&r)) {
                out += &self.signals.clear(&r);
            }
        }
        if shown(home, &t.id) {
            return out;
        }
        if !tells(t, kind) {
            // A worker that went on or finished no longer waits.
            return out + &self.signals.clear(&k);
        }
        let Some(phase) = phase_of(cfg, t.state, kind) else {
            return out;
        };
        let ask = self.asks.get(&k);
        let phase = match phase {
            Phase::Blocked if ask.is_some_and(|a| is_question(a)) => Phase::Asking,
            p => p,
        };
        let ran = match phase {
            Phase::Working => {
                self.since.entry(k.clone()).or_insert(now);
                None
            }
            // Waiting for you is part of the turn: the clock runs on.
            Phase::Blocked | Phase::Asking => None,
            _ => self
                .since
                .remove(&k)
                .map(|s| now.saturating_duration_since(s)),
        };
        let after = |s: &str| {
            ran.filter(|d| d.as_secs() > 0)
                .map_or(s.into(), |d| format!("{s} · {}", took(d)))
        };
        // Only a coordinator knows how far it is: its program's units.
        let units = matches!(t.role, Role::Coordinator { .. })
            .then(|| self.units.get(&k).copied())
            .flatten()
            .filter(|(_, total)| *total > 0);
        let said =
            |a: &str| Some(activity::gist(a)).filter(|g| !g.is_empty() && g != "(no output)");
        let msg = match phase {
            Phase::Blocked => ask
                .cloned()
                .unwrap_or_else(|| "Needs your approval or answer".into()),
            Phase::Asking => ask.map_or("Needs your approval or answer".into(), |a| {
                a.strip_prefix("Question: ").unwrap_or(a).into()
            }),
            Phase::Done => after(
                &answer
                    .as_deref()
                    .and_then(said)
                    .unwrap_or("Turn finished".into()),
            ),
            // ripd's report of a failed turn starts with `error: `.
            Phase::Error => answer
                .as_deref()
                .and_then(|a| said(a.strip_prefix("error: ")?))
                .unwrap_or_else(|| after("Turn failed")),
            Phase::Working => units.map_or(String::new(), |(d, n)| format!("{d}/{n} units done")),
            Phase::Idle => String::new(),
        };
        let progress = units
            .filter(|_| matches!(phase, Phase::Working | Phase::Blocked | Phase::Asking))
            .map(|(done, total)| (done * 100 / total) as u8);
        out + &self.signals.set(
            &k,
            Told {
                path: self.tree.path(host, &t.id),
                phase,
                app: app_id(&t.provider),
                title: title_of(host, t),
                msg,
                progress,
            },
        )
    }

    /// What a waiting thread asks. It can arrive after the change that made the thread wait: the
    /// record is then told again, with the text (and the kind) it should have had.
    pub fn detail(
        &mut self,
        cfg: &Cfg,
        home: &Path,
        host: &str,
        id: &str,
        detail: String,
        now: Instant,
    ) -> String {
        let k = key(host, id);
        if self.asks.insert(k.clone(), detail.clone()) == Some(detail) {
            return String::new();
        }
        match self.threads.get(&k).cloned() {
            Some(t) if t.state == State::AwaitingApproval => {
                self.changed(cfg, home, host, &t, Some(Kind::NeedsYou), now)
            }
            _ => String::new(),
        }
    }

    /// The units of a coordinator's program: how far it is while it runs.
    pub fn units(
        &mut self,
        cfg: &Cfg,
        home: &Path,
        host: &str,
        coordinator: &str,
        counts: (u64, u64),
        now: Instant,
    ) -> String {
        let k = key(host, coordinator);
        if self.units.insert(k.clone(), counts) == Some(counts) {
            return String::new();
        }
        match self.threads.get(&k).cloned() {
            Some(t) if t.state == State::Running => self.changed(cfg, home, host, &t, None, now),
            _ => String::new(),
        }
    }

    /// A thread was deleted.
    pub fn gone(&mut self, host: &str, id: &str) -> String {
        let k = key(host, id);
        self.tree.0.remove(&k);
        self.threads.remove(&k);
        self.asks.remove(&k);
        self.units.remove(&k);
        self.since.remove(&k);
        self.signals.clear(&k)
    }

    /// The status of the terminal itself: what is going on, in one line.
    pub fn root(&self) -> String {
        self.signals.counts().osc()
    }
}

/// A TUI that shows a thread tells `rip watch`, so it announces nothing about that thread: the TUI's
/// own status does (in Rex), or the user is looking at it. One file per thread in `home/open`
/// holding the TUI's pid, so a TUI that died without removing it is not believed.
fn open_file(home: &Path, thread: &str) -> PathBuf {
    let name: String = thread
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    home.join("open").join(name)
}

pub fn mark_open(home: &Path, thread: &str) {
    let f = open_file(home, thread);
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(f, std::process::id().to_string());
}

pub fn unmark_open(home: &Path, thread: &str) {
    let _ = std::fs::remove_file(open_file(home, thread));
}

/// A live TUI shows `thread`.
pub fn shown(home: &Path, thread: &str) -> bool {
    std::fs::read_to_string(open_file(home, thread))
        .ok()
        .and_then(|p| p.trim().parse::<i32>().ok())
        // EPERM: the process exists, it is not ours.
        .is_some_and(|pid| {
            // SAFETY: signal 0 only checks that the process exists.
            let r = unsafe { libc::kill(pid, 0) };
            r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        })
}

/// A record id (at most 32 of `[A-Za-z0-9_.+-]`) that is the same for the same thread (of a host)
/// every time: ids of threads are longer than that.
fn record_id(thread: &str) -> String {
    let h = thread.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("rip{h:016x}")
}

/// The last state seen of each thread of one ripd.
#[derive(Default)]
pub struct Tracker(HashMap<String, State>);

impl Tracker {
    /// A (re)connection's list: the new truth, nothing to announce (a turn that ended while the
    /// connection was down is not told).
    pub fn snapshot(&mut self, list: &[Thread]) {
        self.0 = list.iter().map(|t| (t.id.clone(), t.state)).collect();
    }

    pub fn forget(&mut self, id: &str) {
        self.0.remove(id);
    }

    /// A thread changed. A thread never seen before has no change to speak of.
    pub fn update(&mut self, t: &Thread) -> Option<Kind> {
        notify::kind_of(self.0.insert(t.id.clone(), t.state)?, t.state)
    }
}

/// A worker of an Orchestrate program is its coordinator's business: it says nothing itself.
pub fn announces(t: &Thread) -> bool {
    !matches!(t.role, Role::Worker { .. })
}

/// Rex's id of the agent (its icon).
pub fn app_id(p: &Provider) -> String {
    match p {
        Provider::Claude { .. } => "claude-code".into(),
        Provider::Acp { command } => command
            .first()
            .map_or(String::new(), |c| c.rsplit('/').next().unwrap_or(c).into()),
    }
}

/// `title`, or `host: title` for a thread of another machine.
fn label(host: &Target, t: &Thread) -> String {
    label_of(&host.label(), t)
}

/// What a record's second line says: `project · title`, `host · project · title` for another machine.
fn title_of(host: &str, t: &Thread) -> String {
    let host = (host != Target::Local.label()).then_some(host);
    activity::title(host, &t.project, &crate::thread_title(t))
}

fn label_of(host: &str, t: &Thread) -> String {
    let title = crate::thread_title(t);
    if host == Target::Local.label() {
        title
    } else {
        format!("{host}: {title}")
    }
}

enum Msg {
    Up(String),
    Down(String, String),
    /// The list a (re)connection starts with.
    List(Target, Vec<Thread>),
    /// The last of them is what the thread last said, when its turn ended.
    Changed(Target, Box<Thread>, Option<Kind>, Option<String>),
    /// What a thread waiting for you asks.
    Detail(Target, String, String),
    /// Units done and to do of a coordinator's program.
    Units(Target, String, (u64, u64)),
    /// A thread was deleted.
    Gone(Target, String),
}

/// Units done and to do of the program of a coordinator thread (`orch unit_counts`; abandoned ones
/// are not to do), `None` when it has none. A connection of its own: the one `follow` reads must
/// not lose the changes that come meanwhile.
fn units_of(target: &Target, coordinator: &str) -> Option<(u64, u64)> {
    let mut c = Conn::attach_to(target).ok()?;
    let v = c
        .call(
            "orch",
            json!({"thread": coordinator, "op": {"op": "unit_counts"}}),
        )
        .ok()?;
    let counts: HashMap<String, u64> = serde_json::from_value(v).ok()?;
    let n = |s: &str| counts.get(s).copied().unwrap_or(0);
    let total = counts.values().sum::<u64>() - n("abandoned");
    (total > 0).then(|| (n("done"), total))
}

/// What a thread last said (`thread.result`), for the news of its ended turn. A connection of its
/// own, like `units_of`.
fn answer_of(target: &Target, id: &str) -> Option<String> {
    let mut c = Conn::attach_to(target).ok()?;
    let v = c.call("thread.result", json!({"thread": id})).ok()?;
    v["result"].as_str().map(String::from)
}

/// The coordinator whose program a thread belongs to.
fn coordinator_of(t: &Thread) -> Option<&str> {
    match &t.role {
        Role::Coordinator { .. } => Some(&t.id),
        Role::Worker { parent, .. } => Some(parent),
        Role::Plain => None,
    }
}

/// One target for ever: connect without starting a daemon, follow the list, and on a lost
/// connection try again with growing pauses.
fn follow(target: Target, tx: mpsc::Sender<Msg>) {
    let mut pause = Duration::from_millis(250);
    let mut was_up = None::<bool>;
    loop {
        let session = Conn::attach_to(&target).and_then(|mut c| {
            let list: Vec<Thread> =
                serde_json::from_value(c.call("threads.subscribe", json!({}))?)?;
            Ok((c, list))
        });
        match session {
            Ok((mut c, list)) => {
                if was_up != Some(true) {
                    let _ = tx.send(Msg::Up(target.label()));
                }
                pause = Duration::from_millis(250);
                let mut tracker = Tracker::default();
                tracker.snapshot(&list);
                let running: Vec<_> = list
                    .iter()
                    .filter(|t| {
                        t.state == State::Running && matches!(t.role, Role::Coordinator { .. })
                    })
                    .map(|t| t.id.clone())
                    .collect();
                let _ = tx.send(Msg::List(target.clone(), list));
                for id in running {
                    if let Some(u) = units_of(&target, &id) {
                        let _ = tx.send(Msg::Units(target.clone(), id, u));
                    }
                }
                while let Ok(Some(m)) = c.read() {
                    match m.method.as_deref() {
                        Some("thread") => {
                            if let Some(t) = m
                                .params
                                .and_then(|p| serde_json::from_value::<Thread>(p).ok())
                            {
                                let change = tracker.update(&t);
                                let program = coordinator_of(&t).map(String::from);
                                let said = change
                                    .filter(|k| {
                                        matches!(k, Kind::Done | Kind::Error) && tells(&t, change)
                                    })
                                    .and_then(|_| answer_of(&target, &t.id));
                                if tx
                                    .send(Msg::Changed(target.clone(), Box::new(t), change, said))
                                    .is_err()
                                {
                                    return;
                                }
                                // A unit moved: the program is that much further.
                                if let Some(c) = program
                                    && let Some(u) = units_of(&target, &c)
                                    && tx.send(Msg::Units(target.clone(), c, u)).is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Some("activity") => {
                            let p = m.params.unwrap_or_default();
                            let a: Option<Activity> =
                                serde_json::from_value(p["activity"].clone()).ok().flatten();
                            if let (Some(a), Some(id)) = (a, p["thread"].as_str())
                                && a.status == "approval"
                                && let Some(d) = a.detail
                                && tx.send(Msg::Detail(target.clone(), id.into(), d)).is_err()
                            {
                                return;
                            }
                        }
                        Some("thread_removed") => {
                            if let Some(id) = m.params.as_ref().and_then(|p| p["thread"].as_str()) {
                                tracker.forget(id);
                                let _ = tx.send(Msg::Gone(target.clone(), id.into()));
                            }
                        }
                        _ => {}
                    }
                }
                let _ = tx.send(Msg::Down(target.label(), "connection lost".into()));
                was_up = Some(false);
            }
            Err(e) => {
                // Said once per outage, not once per attempt.
                if was_up != Some(false) {
                    let _ = tx.send(Msg::Down(target.label(), format!("{e:#}")));
                }
                was_up = Some(false);
            }
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_secs(5));
    }
}

fn print_now(s: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

pub fn run(all_hosts: bool) -> Result<()> {
    let targets = if all_hosts {
        conn::all_targets()?
    } else {
        vec![conn::current()]
    };
    let names: Vec<_> = targets.iter().map(Target::label).collect();
    eprintln!("rip watch: following {}", names.join(", "));
    let (tx, rx) = mpsc::channel();
    for t in targets {
        let tx = tx.clone();
        std::thread::spawn(move || follow(t, tx));
    }
    drop(tx);
    let home = home_dir();
    let in_rex = notify::in_rex(std::env::var("TERM_PROGRAM").ok().as_deref());
    let quiet = notify::no_notify();
    let mut board = Board::default();
    let mut root = String::new();
    for m in rx {
        let out = match m {
            Msg::Up(h) => {
                eprintln!("rip watch: {h} online");
                continue;
            }
            Msg::Down(h, why) => {
                eprintln!("rip watch: {h} offline ({why})");
                continue;
            }
            m => {
                // Read each time, so a change in the TUI's Settings counts at once.
                let cfg = Cfg::read(&home);
                let rex = !in_rex && !quiet && notify::rex_up();
                let now = Instant::now();
                match (notify::sender(quiet, in_rex, rex), m) {
                    (Sender::Records, Msg::List(h, list)) => {
                        board.list(&h.label(), &list);
                        continue;
                    }
                    (Sender::Records, Msg::Changed(h, t, kind, said)) => {
                        if let Some(said) = said {
                            board.said(&h.label(), &t.id, said);
                        }
                        board.changed(&cfg, &home, &h.label(), &t, kind, now)
                    }
                    (Sender::Records, Msg::Detail(h, id, d)) => {
                        board.detail(&cfg, &home, &h.label(), &id, d, now)
                    }
                    (Sender::Records, Msg::Units(h, id, u)) => {
                        board.units(&cfg, &home, &h.label(), &id, u, now)
                    }
                    (Sender::Records, Msg::Gone(h, id)) => board.gone(&h.label(), &id),
                    (Sender::System, Msg::Changed(host, t, kind, _)) if announces(&t) => {
                        if let Some(kind) = kind.filter(|k| cfg.wants(*k)) {
                            notify::system(&notify::notice(kind, &label(&host, &t), &cfg));
                        }
                        continue;
                    }
                    _ => continue,
                }
            }
        };
        print_now(&out);
        let now = board.root();
        if now != root {
            print_now(&now);
            root = now;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, state: State, role: Role) -> Thread {
        serde_json::from_value(json!({
            "id": id, "project": "/p", "provider": {"claude": {"permission_mode": null}},
            "cwd": "/p/app", "state": state, "provider_session": null, "role": role,
            "title": "fix the build"
        }))
        .unwrap()
    }

    #[test]
    fn a_change_makes_the_phase_the_settings_allow() {
        let all = Cfg::default();
        for (kind, phase) in [
            (Kind::NeedsYou, Phase::Blocked),
            (Kind::Done, Phase::Done),
            (Kind::Error, Phase::Error),
        ] {
            assert_eq!(phase_of(&all, State::Idle, Some(kind)), Some(phase));
        }
        assert_eq!(phase_of(&all, State::Running, None), Some(Phase::Working));
        // Nothing new: an idle thread keeps what it last said.
        assert_eq!(phase_of(&all, State::Idle, None), None);
        assert_eq!(phase_of(&all, State::Failed, None), None);
        // A kind that is switched off clears the record instead of making one.
        let only_needs = Cfg {
            done: false,
            error: false,
            ..all
        };
        assert_eq!(
            phase_of(&only_needs, State::Idle, Some(Kind::Done)),
            Some(Phase::Idle)
        );
        let off = Cfg { on: false, ..all };
        assert_eq!(
            phase_of(&off, State::AwaitingApproval, Some(Kind::NeedsYou)),
            Some(Phase::Idle)
        );
    }

    fn told(path: &str, phase: Phase, msg: &str, progress: Option<u8>) -> Told {
        Told {
            path: path.into(),
            phase,
            app: "claude-code".into(),
            title: "fix".into(),
            msg: msg.into(),
            progress,
        }
    }

    #[test]
    fn each_thread_and_phase_is_told_once() {
        let mut s = Signals::default();
        let set = |s: &mut Signals, t: &str, p| s.set(t, told(&format!("r{t}"), p, "msg", None));
        // A thread waits: one record; ripd repeating itself says nothing.
        let first = set(&mut s, "a", Phase::Blocked);
        assert!(
            first.starts_with("\x1b]7501;state=blocked:kind=permission:id=ra:"),
            "{first:?}"
        );
        assert_eq!(set(&mut s, "a", Phase::Blocked), "");
        // Another thread has its own record; the first one is not touched.
        let other = set(&mut s, "b", Phase::Done);
        assert!(other.contains("state=done:id=rb:"));
        assert_eq!(set(&mut s, "b", Phase::Done), "");
        // Answered elsewhere (running again) removes the record; running twice says nothing.
        assert_eq!(
            set(&mut s, "a", Phase::Working),
            "\x1b]7501;state=clear:id=ra\x1b\\"
        );
        assert_eq!(set(&mut s, "a", Phase::Working), "");
        // The same phase again after another one is news again.
        assert!(set(&mut s, "a", Phase::Blocked).contains("state=blocked"));
        // Another text for the same phase is news too (the question arrived late).
        let again = s.set("a", told("ra", Phase::Asking, "Question: which?", None));
        assert!(again.contains("kind=question"), "{again:?}");
        // Looking at a thread removes its record once; a thread without one costs nothing.
        assert!(s.clear("b").contains("state=clear:id=rb"));
        assert_eq!(s.clear("b"), "");
        assert_eq!(s.clear("never/seen"), "");
        // Working without progress has no record, so clearing it prints nothing either.
        set(&mut s, "c", Phase::Working);
        assert_eq!(s.clear("c"), "");
        // With progress it has one, and it goes with the work.
        let up = s.set("c", told("rc", Phase::Working, "3/5 units done", Some(60)));
        assert!(up.contains("state=working:id=rc:progress=60"), "{up:?}");
        assert!(s.clear("c").contains("state=clear:id=rc"));
    }

    #[test]
    fn clearing_a_parent_keeps_the_records_below_it() {
        let mut s = Signals::default();
        s.set("p", told("rp", Phase::Done, "Turn finished", None));
        s.set("k", told("rp/rk", Phase::Blocked, "Approve Bash: ls", None));
        // Rex would remove rp/rk with rp: the parent is made idle instead.
        assert_eq!(s.clear("p"), "\x1b]7501;state=idle:id=rp\x1b\\");
        assert_eq!(s.with_records(), ["k"]);
        // Without a record below, it is a plain removal.
        s.set("q", told("rq", Phase::Done, "Turn finished", None));
        assert_eq!(s.clear("q"), "\x1b]7501;state=clear:id=rq\x1b\\");
    }

    #[test]
    fn a_thread_a_live_tui_shows_is_not_announced_by_the_watch() {
        let home = std::env::temp_dir().join(format!("rp-open-{}", std::process::id()));
        assert!(!shown(&home, "t-1"));
        mark_open(&home, "t-1");
        assert!(shown(&home, "t-1"));
        assert!(!shown(&home, "t-2"));
        unmark_open(&home, "t-1");
        assert!(!shown(&home, "t-1"));
        // A TUI that died without removing its mark is not believed (pid of an exited process).
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        gone.wait().unwrap();
        std::fs::write(open_file(&home, "t-3"), gone.id().to_string()).unwrap();
        assert!(!shown(&home, "t-3"));
        // The thread id is a file name, never a path.
        assert_eq!(open_file(&home, "../x/y"), home.join("open/xy"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_records_that_are_up_are_the_attention_phases() {
        let mut s = Signals::default();
        for (t, p) in [
            ("a", Phase::Done),
            ("b", Phase::Working),
            ("c", Phase::Blocked),
        ] {
            s.set(t, told(t, p, "", None));
        }
        let mut up = s.with_records();
        up.sort();
        assert_eq!(up, ["a", "c"]);
    }

    #[test]
    fn the_block_status_counts_threads_by_phase() {
        let mut s = Signals::default();
        assert_eq!(s.counts().line(), "");
        for (t, p) in [
            ("a", Phase::Blocked),
            ("b", Phase::Asking),
            ("c", Phase::Working),
            ("d", Phase::Working),
            ("e", Phase::Done),
            ("f", Phase::Error),
        ] {
            s.set(t, told(t, p, "", None));
        }
        assert_eq!(
            s.counts().line(),
            "2 waiting for you · 1 failed · 1 finished · 2 working"
        );
        // The terminal's own status never says `blocked`: Rex notifies from the records.
        assert!(s.counts().osc().contains("state=working"));
        assert!(Counts::default().osc().contains("state=idle"));
    }

    #[test]
    fn the_tracker_announces_transitions_not_snapshots() {
        let mut tr = Tracker::default();
        let plain = |s| thread("a", s, Role::Plain);
        tr.snapshot(&[plain(State::Running)]);
        // Running -> asks: needs you; answered elsewhere and ended: done.
        assert_eq!(
            tr.update(&plain(State::AwaitingApproval)),
            Some(Kind::NeedsYou)
        );
        assert_eq!(tr.update(&plain(State::Running)), None);
        assert_eq!(tr.update(&plain(State::Idle)), Some(Kind::Done));
        // A thread first seen as running says nothing, but its end does.
        let other = |s| thread("b", s, Role::Plain);
        assert_eq!(tr.update(&other(State::Running)), None);
        assert_eq!(tr.update(&other(State::Failed)), Some(Kind::Error));
        // A new connection forgets and announces nothing about what happened meanwhile.
        tr.snapshot(&[plain(State::Running)]);
        tr.forget("a");
        assert_eq!(tr.update(&plain(State::Idle)), None);
    }

    #[test]
    fn workers_of_an_orchestrate_program_tell_only_what_stops_it() {
        let worker = || {
            thread(
                "w",
                State::Idle,
                Role::Worker {
                    program: "p".into(),
                    parent: "c".into(),
                    unit: "u1".into(),
                },
            )
        };
        assert!(!announces(&worker()));
        assert!(!tells(&worker(), Some(Kind::Done)));
        assert!(!tells(&worker(), None));
        assert!(tells(&worker(), Some(Kind::NeedsYou)));
        assert!(tells(&worker(), Some(Kind::Error)));
        assert!(tells(
            &thread("a", State::Idle, Role::Plain),
            Some(Kind::Done)
        ));
    }

    #[test]
    fn a_turn_is_timed_for_humans() {
        assert_eq!(took(Duration::from_secs(42)), "42s");
        assert_eq!(took(Duration::from_secs(79)), "1m19s");
        assert_eq!(took(Duration::from_secs(7500)), "2h05m");
    }

    fn spawned(id: &str, by: &str, state: State) -> Thread {
        let mut t = thread(id, state, Role::Plain);
        t.created_by = Some(by.into());
        t
    }

    struct Rig {
        board: Board,
        cfg: Cfg,
        home: PathBuf,
        t0: Instant,
    }

    impl Rig {
        fn new() -> Self {
            // Its own home per rig (tests run side by side): nothing marks a thread as shown.
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Self {
                board: Board::default(),
                cfg: Cfg::default(),
                home: std::env::temp_dir().join(format!("rp-board-{}-{n}", std::process::id())),
                t0: Instant::now(),
            }
        }

        fn change(&mut self, t: &Thread, kind: Option<Kind>, secs: u64) -> String {
            self.said(t, kind, None, secs)
        }

        /// A change with what the thread last said.
        fn said(
            &mut self,
            t: &Thread,
            kind: Option<Kind>,
            said: Option<&str>,
            secs: u64,
        ) -> String {
            let at = self.t0 + Duration::from_secs(secs);
            if let Some(said) = said {
                self.board.said("local", &t.id, said.into());
            }
            self.board
                .changed(&self.cfg, &self.home, "local", t, kind, at)
        }
    }

    fn field<'a>(osc: &'a str, name: &str) -> Option<&'a str> {
        osc.trim_start_matches("\x1b]7501;")
            .trim_end_matches("\x1b\\")
            .split(':')
            .find_map(|f| f.strip_prefix(name)?.strip_prefix('='))
    }

    fn text(osc: &str, name: &str) -> String {
        let b64 = field(osc, name).unwrap_or_default();
        // Test-side decoder for the standard alphabet.
        const A: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bits = 0u32;
        let mut n = 0;
        let mut out = Vec::new();
        for c in b64.chars().filter(|c| *c != '=') {
            bits = bits << 6 | A.find(c).unwrap() as u32;
            n += 6;
            if n >= 8 {
                n -= 8;
                out.push((bits >> n & 0xff) as u8);
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn an_approval_is_blocked_with_what_it_asks_and_a_question_says_so() {
        let mut r = Rig::new();
        let a = thread("a", State::Running, Role::Plain);
        r.change(&a, None, 0);
        // The detail comes first (ripd sends the activity before the change).
        r.board.detail(
            &r.cfg,
            &r.home,
            "local",
            "a",
            "Approve Bash: cargo test".into(),
            r.t0,
        );
        let waiting = thread("a", State::AwaitingApproval, Role::Plain);
        let osc = r.change(&waiting, Some(Kind::NeedsYou), 5);
        assert_eq!(field(&osc, "state"), Some("blocked"), "{osc:?}");
        assert_eq!(field(&osc, "kind"), Some("permission"));
        assert_eq!(field(&osc, "progress"), None);
        assert_eq!(text(&osc, "msg"), "Approve Bash: cargo test");
        assert_eq!(text(&osc, "title"), "p · fix the build");
        // A question is another kind, with its text.
        let b = thread("b", State::AwaitingApproval, Role::Plain);
        r.board.detail(
            &r.cfg,
            &r.home,
            "local",
            "b",
            "Question: which format?".into(),
            r.t0,
        );
        let osc = r.change(&b, Some(Kind::NeedsYou), 6);
        assert_eq!(field(&osc, "kind"), Some("question"), "{osc:?}");
        assert_eq!(text(&osc, "msg"), "which format?");
        // Without a detail the record still says what to do.
        let c = thread("c", State::AwaitingApproval, Role::Plain);
        assert_eq!(
            text(&r.change(&c, Some(Kind::NeedsYou), 7), "msg"),
            "Needs your approval or answer"
        );
    }

    #[test]
    fn a_detail_that_comes_late_tells_the_record_again() {
        let mut r = Rig::new();
        let w = thread("a", State::AwaitingApproval, Role::Plain);
        let first = r.change(&w, Some(Kind::NeedsYou), 0);
        assert_eq!(field(&first, "kind"), Some("permission"));
        let late = r.board.detail(
            &r.cfg,
            &r.home,
            "local",
            "a",
            "Question: which?".into(),
            r.t0,
        );
        assert_eq!(field(&late, "kind"), Some("question"), "{late:?}");
        assert_eq!(field(&late, "id"), field(&first, "id"));
        // The same detail again is nothing; a detail for a thread that does not wait is kept, not told.
        assert_eq!(
            r.board.detail(
                &r.cfg,
                &r.home,
                "local",
                "a",
                "Question: which?".into(),
                r.t0
            ),
            ""
        );
        assert_eq!(
            r.board
                .detail(&r.cfg, &r.home, "local", "zz", "Approve X".into(), r.t0),
            ""
        );
    }

    #[test]
    fn a_finished_turn_says_how_long_it_took() {
        let mut r = Rig::new();
        let run = thread("a", State::Running, Role::Plain);
        // Working has no record of its own, and no progress.
        assert_eq!(r.change(&run, None, 0), "");
        // Waiting for you in the middle does not restart the clock.
        let ask = thread("a", State::AwaitingApproval, Role::Plain);
        r.change(&ask, Some(Kind::NeedsYou), 30);
        r.change(&run, None, 40);
        let done = r.change(&thread("a", State::Idle, Role::Plain), Some(Kind::Done), 79);
        assert_eq!(field(&done, "state"), Some("done"));
        assert_eq!(text(&done, "msg"), "Turn finished · 1m19s");
        // A turn that began before the watch did has no time to tell.
        let b = thread("b", State::Failed, Role::Plain);
        assert_eq!(
            text(&r.change(&b, Some(Kind::Error), 80), "msg"),
            "Turn failed"
        );
    }

    #[test]
    fn a_finished_turn_says_the_gist_of_its_answer_and_a_failed_one_its_error() {
        let mut r = Rig::new();
        let run = thread("a", State::Running, Role::Plain);
        let idle = thread("a", State::Idle, Role::Plain);
        r.change(&run, None, 0);
        let done = r.said(
            &idle,
            Some(Kind::Done),
            Some("## **Fixed** the build. Tests pass.\n\nMore."),
            79,
        );
        assert_eq!(text(&done, "msg"), "Fixed the build. · 1m19s");
        // No answer text (ripd says so, or could not be asked): the old line.
        r.change(&run, None, 100);
        let none = r.said(&idle, Some(Kind::Done), Some("(no output)"), 101);
        assert_eq!(text(&none, "msg"), "Turn finished · 1s");
        // A failed turn tells the first line of its error.
        let failed = thread("b", State::Failed, Role::Plain);
        let err = r.said(
            &failed,
            Some(Kind::Error),
            Some("error: rate limited\n\nhalf an answer"),
            102,
        );
        assert_eq!(text(&err, "msg"), "rate limited");
        assert_eq!(
            text(
                &r.said(
                    &thread("c", State::Failed, Role::Plain),
                    Some(Kind::Error),
                    None,
                    103
                ),
                "msg"
            ),
            "Turn failed"
        );
    }

    #[test]
    fn a_child_is_a_record_below_its_parent_all_the_way_up() {
        let mut r = Rig::new();
        let p = thread("p", State::Running, Role::Plain);
        r.change(&p, None, 0);
        let k = spawned("k", "p", State::AwaitingApproval);
        let kid = r.change(&k, Some(Kind::NeedsYou), 1);
        let (pid, kid_id) = (record_id("local/p"), record_id("local/k"));
        assert_eq!(
            field(&kid, "id").unwrap(),
            format!("{pid}/{kid_id}"),
            "{kid:?}"
        );
        // A grandchild is under both.
        let g = spawned("g", "k", State::AwaitingApproval);
        let deep = r.change(&g, Some(Kind::NeedsYou), 2);
        assert_eq!(
            field(&deep, "id").unwrap(),
            format!("{pid}/{kid_id}/{}", record_id("local/g")),
            "{deep:?}"
        );
        // Each segment and the whole id are what Rex takes.
        assert!(
            field(&deep, "id")
                .unwrap()
                .split('/')
                .all(|s| s.len() <= 32)
        );
        // The parent finishing does not take the child's record with it.
        let end = r.change(&thread("p", State::Idle, Role::Plain), Some(Kind::Done), 3);
        assert_eq!(field(&end, "id").unwrap(), pid);
        let seen = r.board.signals.clear("local/p");
        assert_eq!(field(&seen, "state"), Some("idle"), "{seen:?}");
    }

    #[test]
    fn a_worker_tells_when_it_blocks_and_the_coordinator_how_far_the_program_is() {
        let mut r = Rig::new();
        let coord = |s| {
            thread(
                "c",
                s,
                Role::Coordinator {
                    program: "p".into(),
                },
            )
        };
        let worker = |id: &str, s| {
            thread(
                id,
                s,
                Role::Worker {
                    program: "p".into(),
                    parent: "c".into(),
                    unit: id.into(),
                },
            )
        };
        // The coordinator runs; with its units known it has a `working` record with progress.
        assert_eq!(r.change(&coord(State::Running), None, 0), "");
        let up = r.board.units(&r.cfg, &r.home, "local", "c", (3, 5), r.t0);
        assert_eq!(field(&up, "state"), Some("working"), "{up:?}");
        assert_eq!(field(&up, "progress"), Some("60"));
        assert_eq!(text(&up, "msg"), "3/5 units done");
        // The same units again are nothing; one more done moves the bar.
        assert_eq!(
            r.board.units(&r.cfg, &r.home, "local", "c", (3, 5), r.t0),
            ""
        );
        let more = r.board.units(&r.cfg, &r.home, "local", "c", (4, 5), r.t0);
        assert_eq!(field(&more, "progress"), Some("80"));
        // A worker that needs you is a record below the coordinator's.
        let w = r.change(
            &worker("w1", State::AwaitingApproval),
            Some(Kind::NeedsYou),
            1,
        );
        assert_eq!(
            field(&w, "id").unwrap(),
            format!("{}/{}", record_id("local/c"), record_id("local/w1")),
            "{w:?}"
        );
        assert_eq!(field(&w, "kind"), Some("permission"));
        // Answered, it goes on: the record goes; finished, it says nothing at all.
        let go = r.change(&worker("w1", State::Running), None, 2);
        assert!(go.contains("state=clear"), "{go:?}");
        assert_eq!(r.change(&worker("w2", State::Running), None, 2), "");
        assert_eq!(
            r.change(&worker("w2", State::Idle), Some(Kind::Done), 3),
            ""
        );
        // The coordinator's turn ends: done replaces the progress, with no bar.
        let end = r.change(&coord(State::Idle), Some(Kind::Done), 9);
        assert_eq!(field(&end, "state"), Some("done"));
        assert_eq!(field(&end, "progress"), None);
        // A program that has no units yet (or a plain thread) never shows a bar.
        let mut q = Rig::new();
        q.change(&thread("a", State::Running, Role::Plain), None, 0);
        assert_eq!(
            q.board.units(&q.cfg, &q.home, "local", "a", (1, 2), q.t0),
            ""
        );
    }

    #[test]
    fn a_thread_a_tui_shows_has_no_record_even_when_it_waits() {
        let mut r = Rig::new();
        mark_open(&r.home, "a");
        let w = thread("a", State::AwaitingApproval, Role::Plain);
        assert_eq!(r.change(&w, Some(Kind::NeedsYou), 0), "");
        unmark_open(&r.home, "a");
        assert!(
            r.change(&w, Some(Kind::NeedsYou), 1)
                .contains("state=blocked")
        );
        let _ = std::fs::remove_dir_all(&r.home);
    }

    #[test]
    fn a_remote_thread_is_named_with_its_host() {
        let t = thread("a", State::Idle, Role::Plain);
        let box_ = Target::remote("mini", "ws://127.0.0.1:1", "t").unwrap();
        assert_eq!(label(&Target::Local, &t), "fix the build");
        assert_eq!(label(&box_, &t), "mini: fix the build");
        // A record's title says the project, and the host first when it is another machine.
        assert_eq!(title_of(&Target::Local.label(), &t), "p · fix the build");
        assert_eq!(title_of(&box_.label(), &t), "mini · p · fix the build");
        assert_eq!(app_id(&t.provider), "claude-code");
        assert_eq!(
            app_id(&Provider::Acp {
                command: vec!["/usr/bin/grok".into(), "agent".into()]
            }),
            "grok"
        );
    }
}
