//! The background jobs of `rx` as the TUI sees them. `rx` (contrib/rex/rx) runs every shell
//! command of an agent in a Rex window of its own and records it in `~/.cache/rx/jobs-<id of the
//! block of this TUI>` (one event per line, tab separated, the format is described at the top of
//! `rx`). The TUI reads that file to give a command card in the conversation its job: a running
//! one gets the tail of its screen (`rex capture`, twice a second, only while the card is in view),
//! `[open]` / Alt+t put its terminal in the drawer (`drawer`).
//!
//! A tool call is tied to its job by the id of the call (`RX_CALL`, which `rip rx-hook` puts in
//! front of the command); an agent that is not hooked (ACP) runs `rx 'COMMAND'` itself, and then
//! the command text, the thread and the time decide. See `assign`.

use super::{
    App, Msg, Screen,
    drawer::{self, Cli, Put, Rex},
};
use rip_proto::{Event, EventKind};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

/// How often the screen of a running job in view is read.
const TAIL_EVERY: Duration = Duration::from_millis(500);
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
}

impl Job {
    /// It runs: it has not ended and its `rx` is there.
    pub fn running(&self, alive: impl Fn(u32) -> bool) -> bool {
        self.end.is_none() && alive(self.pid)
    }
}

/// The jobs in the text of a state file, in the order they began. A line that is not one of the
/// three kinds is skipped (a torn write, a newer format).
pub(super) fn parse(text: &str) -> Vec<Job> {
    let mut jobs: Vec<Job> = vec![];
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            [
                "S",
                id,
                start,
                pid,
                session,
                block,
                call,
                thread,
                cwd,
                label,
                cmd,
            ] => {
                let (Ok(start), Ok(pid)) = (start.parse(), pid.parse()) else {
                    continue;
                };
                jobs.push(Job {
                    id: id.to_string(),
                    start,
                    pid,
                    session: session.to_string(),
                    block: block.to_string(),
                    call: call.to_string(),
                    thread: thread.to_string(),
                    cwd: cwd.to_string(),
                    label: label.to_string(),
                    cmd: cmd.to_string(),
                    ..Job::default()
                });
            }
            ["E", id, end, rc] => {
                if let Some(j) = jobs.iter_mut().rev().find(|j| j.id == *id) {
                    j.end = end.parse().ok();
                    j.rc = rc.parse().ok();
                }
            }
            ["P", id] => {
                if let Some(j) = jobs.iter_mut().rev().find(|j| j.id == *id) {
                    j.pruned = true;
                }
            }
            _ => {}
        }
    }
    jobs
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
    last: Option<Instant>,
    /// Blocks of the running jobs whose cards are in view (set when the transcript is drawn).
    pub watch: Vec<String>,
    /// What is in the drawer (a job's block or a pop-out's), as the last `put` said.
    pub shown: Option<String>,
    pub rex: Arc<dyn Rex>,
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
            last: None,
            watch: vec![],
            shown: None,
            rex,
        }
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
        let list = std::fs::read_to_string(file)
            .map(|t| parse(&t))
            .unwrap_or_default();
        if list == self.list {
            return false;
        }
        // What is not there any more has no screen to keep.
        let blocks: HashSet<&str> = list.iter().map(|j| j.block.as_str()).collect();
        self.tails.retain(|b, _| blocks.contains(b.as_str()));
        self.list = list;
        self.rev += 1;
        true
    }

    /// The blocks of the jobs `rx` knows.
    pub fn blocks(&self) -> Vec<String> {
        self.list.iter().map(|j| j.block.clone()).collect()
    }

    pub fn set_shown(&mut self, shown: Option<String>) {
        if self.shown != shown {
            self.shown = shown;
            self.rev += 1;
        }
    }
}

impl App {
    /// The main loop's turn for the jobs: read their state file when it changed, and read the
    /// screens of the running jobs that are in view, twice a second. `true`: draw again.
    pub(super) fn jobs_poll(&mut self) -> bool {
        let mut dirty = self.jobs.reload();
        // Only a transcript in view needs the screens.
        if self.screen != Screen::Thread || self.overlay.is_some() {
            self.jobs.watch.clear();
        }
        if self.jobs.last.is_none_or(|t| t.elapsed() >= TAIL_EVERY) && !self.jobs.watch.is_empty() {
            self.jobs.last = Some(Instant::now());
            for block in self.jobs.watch.clone() {
                let Some(job) = self.jobs.list.iter().find(|j| j.block == block) else {
                    continue;
                };
                if !self.jobs.pending.insert(block.clone()) {
                    continue;
                }
                let (rex, session, tx) =
                    (self.jobs.rex.clone(), job.session.clone(), self.tx.clone());
                std::thread::spawn(move || {
                    let rows = drawer::tail(&*rex, &session, &block, TAIL_ROWS).ok();
                    let _ = tx.send(Msg::Tail(block, rows));
                });
            }
        }
        dirty |= std::mem::take(&mut self.jobs_dirty);
        dirty
    }

    /// The screen of a job, as the helper read it (`None`: it could not be read).
    pub(super) fn job_tail(&mut self, block: String, rows: Option<Vec<String>>) {
        self.jobs.pending.remove(&block);
        if let Some(rows) = rows
            && self.jobs.tails.get(&block) != Some(&rows)
        {
            self.jobs.tails.insert(block, rows);
            self.jobs_dirty = true;
        }
    }

    /// Put `p` in the drawer, beside this TUI's block `client`. `rex` takes a second or so (several
    /// calls): not on the UI thread; the outcome is `Msg::Drawer`.
    pub(super) fn drawer_do(&mut self, client: &str, p: Put) {
        let (rex, jobs, tx) = (self.jobs.rex.clone(), self.jobs.blocks(), self.tx.clone());
        let client = client.to_string();
        std::thread::spawn(move || {
            let out = drawer::put(&*rex, &client, &jobs, &p);
            let _ = tx.send(Msg::Drawer(out));
        });
    }

    /// What came of `drawer_do`.
    pub(super) fn drawer_done(&mut self, out: Result<Option<String>, String>) {
        match out {
            Ok(shown) => self.jobs.set_shown(shown),
            Err(e) => self.status = format!("drawer: {e}"),
        }
    }

    /// `[open]` on a card (the job's block), or `[close]` on the one that is shown.
    pub(super) fn open_job(&mut self, block: String) {
        match self.jobs.client.clone() {
            Some(client) => self.drawer_do(&client, Put::Job(block)),
            None => self.status = "not in Rex: there is no drawer".into(),
        }
    }

    /// Alt+t: the drawer closes when it is open; else it shows the job of the card the last jump
    /// went to, or the newest job of this thread that still has its terminal.
    pub(super) fn toggle_drawer(&mut self) {
        let Some(client) = self.jobs.client.clone() else {
            self.status = "not in Rex: there is no drawer".into();
            return;
        };
        if self.jobs.shown.is_some() {
            return self.drawer_do(&client, Put::Close);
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
                .find(|j| !j.pruned && thread.as_deref().is_none_or(|t| j.thread == t))
                .map(|j| j.block.clone())
        };
        match at_cursor.or_else(newest) {
            Some(b) => self.drawer_do(&client, Put::Job(b)),
            None => self.status = "no command with a terminal to open".into(),
        }
    }
}
