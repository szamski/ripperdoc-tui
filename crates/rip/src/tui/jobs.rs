//! The jobs of `rx` as the TUI sees them. `rx` (contrib/rex/rx) records every shell command of an
//! agent in `~/.cache/rx/jobs-<id of the block of this TUI>` (one event per line, tab separated,
//! the format is described at the top of `rx`): a short one ran in `rx`'s own process, a long one
//! (a dev server, a watcher) in a Rex window of its own, and each leaves its output in
//! `~/.cache/rx/out/<job>.log`. The TUI reads the state file to give a command card in the
//! conversation its job: a running one gets the tail of its output (the log, or `rex capture` of
//! its window, only while the card is in view), `[open]` / Ctrl+Shift+t put its output in the drawer: the
//! file for a command that ended, a live view of its window while it runs (`open_job`).
//!
//! The state file is looked at on every turn of the main loop (a `stat`): a command run in `rx`
//! itself makes no Rex event. What Rex says (`rexev`: a block made, its program ended, a block
//! closed) settles jobs that went on without their `rx`. Rex has no event for output, so the
//! window of a running job in view is still read with `rex capture`: every half second while it
//! changes, every few seconds when it does not. Without a stream of events (no Rex, it broke) that
//! is all there is.
//!
//! A job outlives its `rx` (killed with its agent, or tired of waiting: status 124): then Rex is
//! asked whether the block still runs (`probe`) and the card follows the block, not the file, until
//! the window ends the job itself (it writes the real `E` and `P`, and its log).
//!
//! A tool call is tied to its job by the id of the call (`RX_CALL`, which `rip rx-hook` puts in
//! front of the command); an agent that is not hooked (ACP) runs `rx 'COMMAND'` itself, and then
//! the command text, the thread and the time decide. See `assign`.

use super::{
    App, Msg, Screen,
    drawer::{self, Cli, Put, Rex},
    popout::{Env, Pop},
    ports,
    rexev::{self, Ev, Stream},
};
use rip_proto::{Event, EventKind, term};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::BufRead,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant, SystemTime},
};

/// How often the screen of a running job in view is read while it changes, and the longest wait
/// between two reads of one that does not.
const TAIL_EVERY: Duration = Duration::from_millis(500);
const TAIL_MAX: Duration = Duration::from_secs(4);
/// How much of the end of a log is read for the rows of a card.
const TAIL_BYTES: u64 = 16 * 1024;
/// Rows of a running command's tail kept.
pub(super) const TAIL_ROWS: usize = 5;

/// A background job: one `S` line of the state file, and what the `E` and `P` lines said after it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Job {
    pub id: String,
    /// Unix seconds.
    pub start: i64,
    /// The pid of the `rx` that waits for it: gone without an `E` line means it was cut short.
    pub pid: u32,
    pub session: String,
    pub block: String,
    /// The id of the agent's tool call, when `rx` was told.
    pub call: String,
    pub thread: String,
    pub cwd: String,
    pub label: String,
    pub cmd: String,
    pub end: Option<i64>,
    pub rc: Option<i32>,
    /// Its Rex block was closed (ten minutes after it ended).
    pub pruned: bool,
    /// What Rex says of the block, once asked (`detached` jobs only).
    pub live: Option<Live>,
    /// `rx` stopped waiting for it once (status 124): what the agent was told is from before its end.
    pub waited_out: bool,
    /// Its output file is there (set when the state file is read).
    pub log: bool,
}

/// What Rex says of a job's block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Live {
    Running,
    /// Its program ended with this status.
    Ended(i32),
    /// There is no such block (any more).
    Gone,
}

impl Job {
    /// The job goes on, or went on, without the `rx` that waited for it: that one gave up (status
    /// 124, `RX_MAX_WAIT`) or was cut short (no end line, its process gone). What the file says of
    /// such a job is not the end of it; Rex knows.
    pub fn detached(&self, alive: impl Fn(u32) -> bool) -> bool {
        !self.block.is_empty() && (self.rc == Some(124) || (self.end.is_none() && !alive(self.pid)))
    }

    /// What a card of this job opens and reads the rows of: its Rex window while there is one, else
    /// its output file (`log:<id>`: a command run in `rx` itself, or one whose window is gone).
    pub fn handle(&self) -> Option<String> {
        if !self.block.is_empty() && !self.pruned && self.live != Some(Live::Gone) {
            Some(self.block.clone())
        } else if self.log {
            Some(format!("{LOG}{}", self.id))
        } else {
            None
        }
    }

    /// It runs: it has not ended and its `rx` is there.
    pub fn running(&self, alive: impl Fn(u32) -> bool) -> bool {
        self.end.is_none() && alive(self.pid)
    }
}

/// The jobs in the text of a state file, in the order they began (`rip_proto::term::parse`, the
/// one parser of that file: a line that is not one of the three kinds is skipped).
pub(super) fn parse(text: &str) -> Vec<Job> {
    term::parse(text).into_iter().map(Job::from).collect()
}

impl From<term::Job> for Job {
    fn from(j: term::Job) -> Self {
        Self {
            id: j.id,
            start: j.start,
            pid: j.pid,
            session: j.session,
            block: j.block,
            call: j.call,
            thread: j.thread,
            cwd: j.cwd,
            label: j.label,
            cmd: j.cmd,
            end: j.end,
            rc: j.rc,
            pruned: j.pruned,
            waited_out: j.waited_out,
            ..Self::default()
        }
    }
}

/// The state file of the TUI whose Rex block is `block` (`block:<id>`), where `rx` writes.
pub(super) fn state_file(block: &str) -> Option<PathBuf> {
    let id = block.strip_prefix("block:")?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".cache/rx")
            .join(format!("jobs-{id}")),
    )
}

/// A command as `rx` records it: one line of text. What an agent that runs `rx` itself wrote
/// (`RX_WINDOW=x ~/.agents/bin/rx 'ls'`) is what is inside the wrapper.
pub(super) fn key(cmd: &str) -> String {
    rip_proto::rules::inner(cmd.trim())
        .trim()
        .replace(['\n', '\t'], " ")
}

/// A tool call to tie to a job: its id, its command and when it was made (unix ms).
pub(super) struct Call {
    pub id: String,
    pub cmd: String,
    pub ts: i64,
}

/// Which job belongs to which call (call id -> index in `jobs`). A job that says which call it
/// belongs to goes to that call. The others go in order: a call takes the first job not taken yet
/// that has its command text, is of its thread (or of none) and began no earlier than the call
/// (five seconds of slack for the two clocks). ponytail: identical commands run in parallel by a
/// hookless agent may swap places; the hook's id makes that exact.
pub(super) fn assign(calls: &[Call], jobs: &[Job], thread: &str) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    let mut taken = HashSet::new();
    for c in calls {
        if let Some(i) = jobs.iter().position(|j| j.call == c.id) {
            out.insert(c.id.clone(), i);
            taken.insert(i);
        }
    }
    for c in calls {
        if out.contains_key(&c.id) {
            continue;
        }
        let hit = jobs.iter().enumerate().find(|(i, j)| {
            !taken.contains(i)
                && j.call.is_empty()
                && key(&j.cmd) == key(&c.cmd)
                && (j.thread.is_empty() || j.thread == thread)
                && j.start * 1000 + 5000 >= c.ts
        });
        if let Some((i, _)) = hit {
            taken.insert(i);
            out.insert(c.id.clone(), i);
        }
    }
    out
}

/// The Bash calls of a thread's events that a card is made for.
pub(super) fn calls(evs: &[Event]) -> Vec<Call> {
    evs.iter()
        .filter(|e| {
            e.kind == EventKind::ToolCall
                && e.payload["name"] == "Bash"
                && e.payload["parent"].is_null()
        })
        .filter_map(|e| {
            Some(Call {
                id: e.payload["id"].as_str()?.to_string(),
                cmd: e.payload["input"]["command"].as_str()?.to_string(),
                ts: e.ts,
            })
        })
        .collect()
}

/// Is a process there (an `rx` that waits for its job)?
pub(super) fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    pid != 0 && unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
}

/// What a handle starts with when it names an output file.
const LOG: &str = "log:";

/// Where `rx` leaves the output files: `~/.cache/rx/out`.
fn out_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache/rx/out"))
}

/// The output file of the job `id` in `out`, when the id is a plain word.
pub(super) fn log_path(out: Option<&std::path::Path>, id: &str) -> Option<PathBuf> {
    let plain = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    out.filter(|_| plain).map(|d| d.join(format!("{id}.log")))
}

/// The last `n` rows of a file that are not blank (only its last `TAIL_BYTES` are read).
pub(super) fn file_tail(path: &std::path::Path, n: usize) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))?;
    let mut buf = vec![];
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let rows: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim_end().to_string())
        .collect();
    Ok(rows[rows.len().saturating_sub(n)..].to_vec())
}

/// What the helper threads tell `Jobs`.
enum In {
    Ev(Ev),
    /// What Rex said of a block (`probe`).
    Verdict(String, Live),
    /// The stream of events ended.
    Down,
}

/// What Rex says of a job's block: running, ended with its status, or gone. `None`: it could not be
/// told (a Rex that fails, a message not known).
pub(super) fn probe(rex: &dyn Rex, session: &str, block: &str) -> Option<Live> {
    match rex.rex(&["wait", "-s", session, "--for", "300ms", "--json", block]) {
        Ok(out) => {
            let v: Value = serde_json::from_str(&out).ok()?;
            Some(Live::Ended(v["exit_code"].as_i64()? as i32))
        }
        Err(e) if e.contains("timed out") => Some(Live::Running),
        Err(e) if e.contains("not found") => Some(Live::Gone),
        // `rex wait` returns the program's status, `rex` says it in its last line.
        Err(e) => match e.strip_prefix("Error: exit status ") {
            Some(n) => n.trim().parse().ok().map(Live::Ended),
            None => e.starts_with("Error: signal:").then_some(Live::Ended(-1)),
        },
    }
}

/// What the TUI knows of the jobs of the Rex window it runs in.
pub(super) struct Jobs {
    /// `$REX_BLOCK`: this TUI's block, when it runs in Rex.
    pub client: Option<String>,
    file: Option<PathBuf>,
    stamp: Option<(SystemTime, u64)>,
    pub list: Vec<Job>,
    /// Changes whenever what a card shows of its job (the list, the drawer) changes, so cached lines
    /// are redone.
    pub rev: u64,
    /// The last rows of the screen of the running jobs, by Rex block.
    pub tails: HashMap<String, Vec<String>>,
    /// Blocks being read right now.
    pending: HashSet<String>,
    /// Per block in view: the wait between its reads, and when the next one is due.
    sched: HashMap<String, (Duration, Instant)>,
    /// Blocks of the running jobs whose cards are in view (set when the transcript is drawn).
    pub watch: Vec<String>,
    /// What is in the drawer (a job's block or a pop-out's), as the last `put` said.
    pub shown: Option<String>,
    /// The handle of the card whose output is being put in the drawer (set while `open_job` asks).
    opening: Option<String>,
    /// Where the output files are (tests point it at a folder of their own).
    pub(super) out: Option<PathBuf>,
    /// The same, once the drawer has been asked: it becomes `shown` when the drawer answers.
    landing: Option<String>,
    pub rex: Arc<dyn Rex>,
    /// `rex events` of the session the jobs live in, once asked for; `None` too when it ended or
    /// never was.
    pub(super) stream: Option<Stream>,
    /// The session the events were asked for (once: a stream that ended is not asked for again).
    listening: Option<String>,
    /// What Rex says each running job's block listens on (`ports`): the `[open]` of its card.
    pub ports: HashMap<String, Vec<String>>,
    /// The blocks `ports::query` was run for.
    ports_asked: HashSet<String>,
    inbox: (Sender<In>, Receiver<In>),
    /// What Rex said of the blocks of detached jobs.
    verdicts: HashMap<String, Live>,
    probing: HashSet<String>,
}

impl Jobs {
    pub fn new() -> Self {
        let client = std::env::var("REX_BLOCK")
            .ok()
            .filter(|b| b.starts_with("block:"));
        Self::with(client, Arc::new(Cli))
    }

    pub fn with(client: Option<String>, rex: Arc<dyn Rex>) -> Self {
        Self {
            file: client.as_deref().and_then(state_file),
            client,
            stamp: None,
            list: vec![],
            rev: 0,
            tails: HashMap::new(),
            pending: HashSet::new(),
            sched: HashMap::new(),
            watch: vec![],
            shown: None,
            opening: None,
            out: out_dir(),
            landing: None,
            rex,
            stream: None,
            listening: None,
            ports: HashMap::new(),
            ports_asked: HashSet::new(),
            inbox: channel(),
            verdicts: HashMap::new(),
            probing: HashSet::new(),
        }
    }

    /// Read the state file again even if it looks the same (tests write files within a second).
    #[cfg(test)]
    pub fn stamp_reset(&mut self) {
        self.stamp = None;
    }

    /// Where the state file is (tests point it at a file of their own).
    #[cfg(test)]
    pub fn at(&mut self, file: PathBuf) {
        self.file = Some(file);
        self.stamp = None;
    }

    /// Read the state file when it changed. `true`: the list is different.
    pub fn reload(&mut self) -> bool {
        let Some(file) = &self.file else {
            return false;
        };
        let stamp = std::fs::metadata(file)
            .and_then(|m| Ok((m.modified()?, m.len())))
            .ok();
        if stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        let mut list = std::fs::read_to_string(file)
            .map(|t| parse(&t))
            .unwrap_or_default();
        for j in &mut list {
            j.live = self.verdicts.get(&j.block).copied();
            j.log = log_path(self.out.as_deref(), &j.id).is_some_and(|p| p.is_file());
        }
        if list == self.list {
            return false;
        }
        // What is not there any more has no screen to keep.
        let blocks: HashSet<&str> = list.iter().map(|j| j.block.as_str()).collect();
        self.verdicts.retain(|b, _| blocks.contains(b.as_str()));
        self.ports.retain(|b, _| blocks.contains(b.as_str()));
        let handles: HashSet<String> = list.iter().filter_map(Job::handle).collect();
        self.tails.retain(|h, _| handles.contains(h));
        // A job `rx` gave up on has ended since: what the agent was told is from before its end,
        // its log has the last rows.
        for j in list
            .iter()
            .filter(|j| j.waited_out && j.rc != Some(124) && j.log)
        {
            if let (Some(h), Some(p)) = (j.handle(), log_path(self.out.as_deref(), &j.id))
                && !self.tails.contains_key(&h)
                && let Ok(rows) = file_tail(&p, TAIL_ROWS)
            {
                self.tails.insert(h, rows);
            }
        }
        self.list = list;
        self.rev += 1;
        self.probe_pending();
        self.ports_pending();
        true
    }

    pub fn set_shown(&mut self, shown: Option<String>) {
        if self.shown != shown {
            self.shown = shown;
            self.rev += 1;
        }
    }

    /// Ask Rex for its events, once per session. They are those of the session the jobs live in
    /// (from the newest job that has a block: the user's session for a split, `rip-jobs` for a
    /// window there). Without a stream (no Rex, a `rex` that fails) nothing changes for the caller: it polls.
    fn listen(&mut self) {
        let Some(session) = self
            .list
            .iter()
            .rev()
            .find(|j| !j.block.is_empty() && !j.pruned)
            .map(|j| j.session.clone())
        else {
            return;
        };
        if self.listening.as_deref() == Some(&session) {
            return;
        }
        self.listening = Some(session.clone());
        let Some(mut s) = self.rex.events(&session) else {
            return;
        };
        let Some(lines) = s.lines() else { return };
        let tx = self.inbox.0.clone();
        std::thread::spawn(move || {
            for l in BufRead::lines(lines).map_while(Result::ok) {
                if let Some(e) = rexev::parse(&l)
                    && tx.send(In::Ev(e)).is_err()
                {
                    return;
                }
            }
            let _ = tx.send(In::Down);
        });
        self.stream = Some(s);
    }

    /// Let go of the events (their process is killed): the TUI is leaving or executing itself.
    pub fn stop(&mut self) {
        self.stream = None;
    }

    /// What the helper threads have told since. The blocks whose screen is worth one last read:
    /// detached jobs whose program ended.
    fn drain(&mut self) -> Vec<String> {
        let mut last = vec![];
        let mut seen = false;
        while let Ok(m) = self.inbox.1.try_recv() {
            seen = true;
            match m {
                In::Down => {
                    self.stream = None;
                    // Nothing says any more when a program ends: ask again.
                    self.verdicts.retain(|_, l| *l != Live::Running);
                    for j in &mut self.list {
                        j.live = self.verdicts.get(&j.block).copied();
                    }
                    self.probing.clear();
                }
                In::Verdict(b, l) => last.extend(self.verdict(b, l)),
                In::Ev(Ev::Exited(b, rc)) => last.extend(self.verdict(b, Live::Ended(rc))),
                In::Ev(Ev::Closed(b)) => last.extend(self.verdict(b, Live::Gone)),
                In::Ev(Ev::Ports(b, urls)) => {
                    if self.ports.get(&b) != Some(&urls) {
                        self.ports.insert(b, urls);
                        self.rev += 1;
                    }
                }
                In::Ev(Ev::Created) => {}
            }
        }
        if seen {
            self.probe_pending();
            self.ports_pending();
        }
        last
    }

    /// Rex says what became of a block. `Some(block)`: a detached job ended, read its screen.
    fn verdict(&mut self, block: String, live: Live) -> Option<String> {
        let mut known = false;
        let mut ended = false;
        for j in self.list.iter_mut().filter(|j| j.block == block) {
            known = true;
            // What ended or is gone does not run again: a `Running` that comes late is stale.
            let stale = live == Live::Running && j.live.is_some_and(|l| l != Live::Running);
            if j.live != Some(live) && !stale {
                j.live = Some(live);
                self.rev += 1;
                ended |= matches!(live, Live::Ended(_)) && j.detached(alive);
            }
        }
        if known {
            self.probing.remove(&block);
            let stale = live == Live::Running
                && self
                    .verdicts
                    .get(&block)
                    .is_some_and(|l| *l != Live::Running);
            if !stale {
                self.verdicts.insert(block.clone(), live);
            }
        }
        ended.then_some(block)
    }

    /// Ask Rex once what each running job's block listens on, off the UI thread: the event says
    /// when it changes, not what it was before this TUI looked. The answer comes as that event.
    fn ports_pending(&mut self) {
        for j in &self.list {
            let runs = j.running(alive) || j.detached(alive);
            if j.block.is_empty()
                || j.pruned
                || !runs
                || matches!(j.live, Some(Live::Ended(_) | Live::Gone))
                || !self.ports_asked.insert(j.block.clone())
            {
                continue;
            }
            let (rex, session, block) = (self.rex.clone(), j.session.clone(), j.block.clone());
            let tx = self.inbox.0.clone();
            std::thread::spawn(move || {
                if let Some(u) = ports::query(&*rex, &session, &block) {
                    let _ = tx.send(In::Ev(Ev::Ports(block, u)));
                }
            });
        }
    }

    /// Ask Rex about the detached jobs it was not asked about, off the UI thread.
    fn probe_pending(&mut self) {
        for j in &self.list {
            if j.pruned
                || j.live.is_some()
                || !j.detached(alive)
                || !self.probing.insert(j.block.clone())
            {
                continue;
            }
            let (rex, session, block) = (self.rex.clone(), j.session.clone(), j.block.clone());
            let tx = self.inbox.0.clone();
            std::thread::spawn(move || {
                if let Some(l) = probe(&*rex, &session, &block) {
                    let _ = tx.send(In::Verdict(block, l));
                }
            });
        }
    }
}

impl App {
    /// The main loop's turn for the jobs: what Rex said, the state file if it changed, and the
    /// output of the running jobs in view. `true`: draw again.
    pub(super) fn jobs_poll(&mut self) -> bool {
        let rev = self.jobs.rev;
        let ended = self.jobs.drain();
        let mut dirty = self.jobs.reload();
        self.jobs.listen();
        // Only a transcript in view needs the screens.
        if self.screen != Screen::Thread || self.overlay.is_some() {
            self.jobs.watch.clear();
        }
        let now = Instant::now();
        let watch = self.jobs.watch.clone();
        self.jobs.sched.retain(|b, _| watch.contains(b));
        for block in &watch {
            if self
                .jobs
                .sched
                .entry(block.clone())
                .or_insert((TAIL_EVERY, now))
                .1
                <= now
            {
                self.read_tail(block);
            }
        }
        for block in &ended {
            self.read_tail(block);
        }
        dirty |= std::mem::take(&mut self.jobs_dirty);
        dirty || self.jobs.rev != rev
    }

    /// Read the output of a job (`handle`: its Rex block, or `log:<id>`) on a helper thread (`rex`
    /// takes its time); the outcome is `Msg::Tail`.
    fn read_tail(&mut self, handle: &str) {
        let Some(job) = self
            .jobs
            .list
            .iter()
            .find(|j| j.handle().as_deref() == Some(handle))
        else {
            return;
        };
        if !self.jobs.pending.insert(handle.to_string()) {
            return;
        }
        let (rex, session, tx) = (self.jobs.rex.clone(), job.session.clone(), self.tx.clone());
        let file = handle
            .starts_with(LOG)
            .then(|| log_path(self.jobs.out.as_deref(), &job.id))
            .flatten();
        let handle = handle.to_string();
        std::thread::spawn(move || {
            let rows = match file {
                Some(p) => file_tail(&p, TAIL_ROWS).ok(),
                None => drawer::tail(&*rex, &session, &handle, TAIL_ROWS).ok(),
            };
            let _ = tx.send(Msg::Tail(handle, rows));
        });
    }

    /// The screen of a job, as the helper read it (`None`: it could not be read). A screen that
    /// did not change makes the next read wait longer (up to `TAIL_MAX`).
    pub(super) fn job_tail(&mut self, block: String, rows: Option<Vec<String>>) {
        self.jobs.pending.remove(&block);
        let same = rows
            .as_ref()
            .is_none_or(|r| self.jobs.tails.get(&block) == Some(r));
        if let Some((every, next)) = self.jobs.sched.get_mut(&block) {
            *every = if same {
                (*every * 2).min(TAIL_MAX)
            } else {
                TAIL_EVERY
            };
            *next = Instant::now() + *every;
        }
        if let Some(rows) = rows
            && !same
        {
            self.jobs.tails.insert(block, rows);
            self.jobs_dirty = true;
        }
    }

    /// Put `p` in the drawer, beside this TUI's block `client`. `rex` takes a second or so (several
    /// calls): not on the UI thread; the outcome is `Msg::Drawer`.
    pub(super) fn drawer_do(&mut self, client: &str, p: Put) {
        self.jobs.landing = self.jobs.opening.clone();
        let (rex, tx) = (self.jobs.rex.clone(), self.tx.clone());
        let client = client.to_string();
        std::thread::spawn(move || {
            let out = drawer::put(&*rex, &client, &p);
            let _ = tx.send(Msg::Drawer(out));
        });
    }

    /// What came of `drawer_do`: what is shown is the card whose output was asked for, else the
    /// pane (a pop-out).
    pub(super) fn drawer_done(&mut self, out: Result<Option<String>, String>) {
        let card = self.jobs.landing.take();
        match out {
            Ok(shown) => self.jobs.set_shown(shown.map(|b| card.unwrap_or(b))),
            Err(e) => self.status = format!("drawer: {e}"),
        }
    }

    /// `[open]` on a card (its handle), or `[close]` on the one that is shown. A command that ended
    /// shows its output file (`rip view file`, or the TUI's own viewer outside Rex); one that runs
    /// in a Rex block of the TUI's own window (a split beside it) has no drawer: its split is
    /// focused; one in another session (a window of `rip-jobs`, where a block cannot be moved
    /// from) shows that window, read again every second.
    pub(super) fn open_job(&mut self, handle: String) {
        let client = self.jobs.client.clone();
        if self.jobs.shown.as_deref() == Some(&handle) {
            if let Some(c) = client {
                self.drawer_do(&c, Put::Close);
            }
            return;
        }
        let Some(job) = self
            .jobs
            .list
            .iter()
            .find(|j| j.handle().as_deref() == Some(&handle))
            .cloned()
        else {
            return;
        };
        self.jobs.opening = Some(handle);
        let log = log_path(self.jobs.out.as_deref(), &job.id).filter(|p| p.is_file());
        match (log, client.clone()) {
            (Some(path), _) => {
                // Our own block, not what the environment says (it is the same, outside tests).
                let env = Env {
                    block: client,
                    ..Env::here()
                };
                self.pop_with(Pop::File(Some(path.to_string_lossy().into_owned())), &env)
            }
            (None, Some(client)) => {
                let cwd = PathBuf::from(&job.cwd);
                let cwd = if cwd.is_dir() {
                    cwd
                } else {
                    PathBuf::from(&self.cwd)
                };
                let label = job.label.trim_start_matches("rx · ").to_string();
                let cmd = mirror(&job.session, &job.block);
                let put = Put::Pane {
                    label,
                    cmd,
                    cwd,
                    job: Some(job.block.clone()),
                };
                self.drawer_do(&client, put);
            }
            (None, None) => self.status = "not in Rex: there is no drawer".into(),
        }
        self.jobs.opening = None;
    }

    /// Ctrl+Shift+t: the drawer closes when it is open; else it shows the output of the card the last jump
    /// went to, or of the newest command of this thread that has any.
    pub(super) fn toggle_drawer(&mut self) {
        if self.jobs.shown.is_some() {
            match self.jobs.client.clone() {
                Some(client) => self.drawer_do(&client, Put::Close),
                None => self.status = "not in Rex: there is no drawer".into(),
            }
            return;
        }
        let at_cursor = self.block_at.and_then(|r| {
            self.card_rows
                .iter()
                .find(|c| c.row == r)
                .and_then(|c| c.block.clone())
        });
        let thread = self
            .current
            .as_deref()
            .map(|k| self.unscope(k).1.to_string());
        let newest = || {
            self.jobs
                .list
                .iter()
                .rev()
                .filter(|j| thread.as_deref().is_none_or(|t| j.thread == t))
                .find_map(Job::handle)
        };
        match at_cursor.or_else(newest) {
            Some(h) => self.open_job(h),
            None => self.status = "no command with output to open".into(),
        }
    }
}

/// The command of a pane that shows the window of a job in another Rex session: its screen, read
/// again every second while the pane is open (the last rows that fit), until the window is gone.
fn mirror(session: &str, block: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        "S={} B={}; while :; do n=$(stty size 2>/dev/null | cut -d' ' -f1); \
         t=$(rex capture -s \"$S\" -b \"$B\" --trim --unwrap 2>/dev/null) || break; \
         printf '\\033[H\\033[2J%s\\n' \"$(printf '%s\\n' \"$t\" | tail -n \"${{n:-20}}\")\"; sleep 1; done; \
         echo 'the window of this command is gone: its output is in the card'; exec tail -f /dev/null",
        q(session),
        q(block)
    )
}
