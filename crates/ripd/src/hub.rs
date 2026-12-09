//! Event store (SQLite is the source of truth), live fan-out and the agent supervisor.

use crate::{acp, claude, orch, t3};
use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{
    Activity, AgentCommands, Attached, Attachment, CreateParams, DaemonState, Decision, Event,
    EventKind, ImportedFrom, Provider, QueueState, Queued, Role, SendMode, State, T3ImportParams,
    T3Imported, T3Thread, Thread, Worktree, ask,
    orch::{CoordinatorParams, DelegateParams, Delegated, Op, OrchCall, ProviderChoice},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};

mod usage;
pub use switch::agents_installed;
use switch::valid_mode;
pub use usage::Spent;
mod fork;
mod images;
mod life;
pub use life::NeedsForce;
mod panel;
mod remote;
mod rex;
mod routines;
pub use routines::Hook;
mod search;
mod snapshot;
mod sweep;
mod switch;

/// A message on its way to an agent: the user's text and the files already copied for it.
#[derive(Clone)]
pub struct Msg {
    pub text: String,
    pub files: Vec<Attached>,
}

impl Msg {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            files: vec![],
        }
    }

    /// The text with the path of every file the agent does not get another way (all of them, or
    /// all but the images when those travel as content blocks).
    pub fn with_paths(&self, text: &str, images_sent: bool) -> String {
        let mut out = text.to_string();
        for f in self.files.iter().filter(|f| !(images_sent && f.is_image())) {
            out.push_str(&format!("\n\n[attached file: {}]", f.path));
        }
        out
    }
}

/// The instruction that makes an ACP agent run its commands through `rx`.
const RX_NOTE: &str = "[ripperdoc: run every shell command through ~/.agents/bin/rx, as \
`~/.agents/bin/rx 'COMMAND'` (single-quote the whole command; `~/.agents/bin/rx --bg LABEL 'COMMAND'` \
for one that keeps running, a server or a watcher; it runs in a split beside the user, and you stop it with `~/.agents/bin/rx --stop LABEL` when you are done with it). It runs the command in the background in Rex and prints \
its output and exit status.]";

fn rx_hook_settings(rip: &Path) -> String {
    let cmd = format!(
        "{} rx-hook",
        rip_proto::shell_quote(&rip.display().to_string())
    );
    json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": cmd}]}]}})
        .to_string()
}

/// Standard base64 with padding (RFC 4648); a few lines instead of a dependency.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i <= c.len() {
                ABC[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// The base64 data of an attachment's copy, as an agent that takes images wants it.
pub async fn image_data(f: &Attached) -> std::io::Result<String> {
    let path = f.path.clone();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
        .await
        .map_err(std::io::Error::other)??;
    Ok(base64(&bytes))
}

/// A notification that is never stored (token deltas, activity): a subscriber gets it from the
/// moment it subscribes, and a slow one just misses some.
#[derive(Clone)]
pub struct Eph {
    pub thread: String,
    pub method: &'static str,
    pub params: Value,
}

/// One entry of `AgentCommands`. Descriptions can be a paragraph (skills): the first 160
/// characters on one line are all a popup shows.
pub fn command_entry(
    name: &str,
    description: Option<&str>,
    hint: Option<&str>,
    skill: bool,
) -> rip_proto::AgentCommand {
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    rip_proto::AgentCommand {
        name: name.into(),
        description: description
            .map(|d| flat(d).chars().take(160).collect::<String>())
            .filter(|d| !d.is_empty()),
        hint: hint.map(flat).filter(|h| !h.is_empty()),
        skill,
    }
}

fn commands_eph(id: &str, c: &AgentCommands) -> Eph {
    Eph {
        thread: id.into(),
        method: "commands",
        params: json!({"thread": id, "commands": c.commands, "mcp": c.mcp}),
    }
}

/// What a running thread does; `since` is the start of its turn.
struct Act {
    status: &'static str,
    detail: Option<String>,
    since: i64,
    /// Where a thread waiting for an approval goes back to when it is answered.
    resume: Option<(&'static str, Option<String>)>,
}

impl Act {
    fn new(since: i64) -> Self {
        Self {
            status: "thinking",
            detail: None,
            since,
            resume: None,
        }
    }

    fn eph(&self, id: &str) -> Eph {
        let activity = Activity {
            status: self.status.into(),
            detail: self.detail.clone(),
            since: self.since,
            now: now_ms(),
        };
        Eph {
            thread: id.into(),
            method: "activity",
            params: json!({"thread": id, "activity": activity}),
        }
    }
}

/// What the oldest request a thread waits on asks, on one line for a notification: `Question: <the
/// first question>` for an AskUserQuestion, else `Approve Bash: cargo test`. A client tells a
/// question (Rex `kind=question`) from an approval by the first word.
fn pending_what(db: &Connection, id: &str) -> Option<String> {
    let p = last_request(db, id).ok()?;
    if p.is_null() {
        return None;
    }
    let flat = |v: &Value| {
        v.as_str()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if let Some(qs) = p["questions"].as_array().filter(|q| !q.is_empty()) {
        let more = if qs.len() > 1 {
            format!(" (+{})", qs.len() - 1)
        } else {
            String::new()
        };
        return Some(format!("Question: {}{more}", flat(&qs[0]["question"])));
    }
    let tc = &p["tool_call"];
    Some(format!(
        "Approve {}",
        tool_label(&tc["title"], &tc["rawInput"])
    ))
}

/// The newest approval request of a thread (`null` when it has none).
fn last_request(db: &Connection, id: &str) -> Result<Value> {
    let req: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE thread = ?1 AND kind = 'approval_request' ORDER BY seq DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(req
        .and_then(|p| serde_json::from_str(&p).ok())
        .unwrap_or_default())
}

/// `Bash: cargo test`: the tool and the one field of its input a person would recognise it by.
pub fn tool_label(name: &Value, input: &Value) -> String {
    let name = name.as_str().filter(|n| !n.is_empty()).unwrap_or("tool");
    let hint = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "description",
    ]
    .iter()
    .find_map(|k| input[k].as_str())
    .unwrap_or_default();
    let hint = hint.split_whitespace().collect::<Vec<_>>().join(" ");
    match hint.chars().count() {
        0 => name.into(),
        1..=80 => format!("{name}: {hint}"),
        _ => format!("{name}: {}…", hint.chars().take(79).collect::<String>()),
    }
}

pub enum Cmd {
    Send(Msg),
    /// Put this message into the turn in flight (Claude), or cut it short and start a new one (ACP,
    /// and Claude when it waits on an approval).
    Steer(Msg),
    /// Cut the turn in flight short; the thread goes Idle.
    Interrupt,
    Approval {
        request_id: String,
        decision: Decision,
        /// Allow, and remember the rule for the project (claude).
        always: bool,
        /// Deny, and tell the agent why (claude).
        reason: Option<String>,
    },
    /// The answers to an `AskUserQuestion` request (claude), already checked by `Hub::answer`.
    Answer {
        request_id: String,
        answers: Vec<Vec<String>>,
    },
    /// The mode changed under a turn: answer the open requests the new mode allows.
    Recheck,
    /// A tool of the agent's own MCP server asks the user (`Hub::ask`): an ordinary pending
    /// approval of the turn, whose answer goes back on `reply`. Dropping `reply` denies it.
    Ask {
        request_id: String,
        tool: String,
        input: Value,
        reply: oneshot::Sender<Decision>,
    },
}

/// How long `approval.ask` waits for the user before it counts as a denial.
pub const ASK_WAIT: Duration = Duration::from_secs(600);

/// Tools that ask the user something rather than for a permission; no mode answers them.
pub(crate) fn is_question(tool: &str) -> bool {
    tool == ask::TOOL || tool == "ExitPlanMode"
}

/// The file-edit tools `acceptEdits` allows.
const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Does the mode the thread has now let `tool` through without asking? A process keeps the mode it
/// started with, but it asks ripd (`--permission-prompt-tool stdio`), so ripd applies the current
/// one: a switch to full-access or acceptEdits counts from the next request, not the next turn.
fn mode_allows(p: &Provider, tool: &str) -> bool {
    if is_question(tool) {
        return false;
    }
    p.full_access()
        || matches!(p, Provider::Claude { permission_mode: Some(m), .. } if m == "acceptEdits")
            && EDIT_TOOLS.contains(&tool)
}

/// Largest file a message may carry.
const MAX_ATTACHMENT: u64 = 20 * 1024 * 1024;

/// Threads one agent may have at work at once among those it created (`thread_create`).
const MAX_LIVE_CHILDREN: usize = 10;

pub struct Hub {
    db: Mutex<Connection>,
    live: Mutex<HashMap<String, broadcast::Sender<Event>>>,
    agents: Mutex<HashMap<String, mpsc::Sender<Cmd>>>,
    /// Agent tasks that have not ended yet; a reload execs only when it is 0, so no child outlives it.
    running: Arc<AtomicUsize>,
    /// Threads whose permission mode changed: their agent process is replaced at the next send.
    reconfigured: Mutex<HashSet<String>>,
    /// Reload progress; `draining` also makes `send` queue instead of start a turn.
    state: watch::Sender<DaemonState>,
    /// Woken when the drain is over and `main` should exec the new binary.
    pub exec: Notify,
    /// Start time (ms), told to clients so they can tell a restarted daemon from the same one.
    pub boot: i64,
    /// How long an agent process may sit without a turn before `retire` lets it go.
    pub idle: Duration,
    home: PathBuf,
    rip_bin: PathBuf,
    /// Coordinator thread ids to try waking; a task drains it so sync code can ask for a wake.
    wake: mpsc::UnboundedSender<String>,
    /// Every thread as it was just created or changed state (`threads.subscribe`).
    changes: broadcast::Sender<Thread>,
    /// Deltas and activity of every thread, for the subscribers of one thread or of all.
    eph: broadcast::Sender<Eph>,
    /// Threads in a turn and what they are doing; memory only, gone with the turn.
    activity: Mutex<HashMap<String, Act>>,
    /// Full-text index of the messages, a cache of the event log (`search.db`).
    search: Mutex<search::Index>,
    /// `(thread, turn)` of turns whose end state still has to be snapshotted.
    snap: mpsc::UnboundedSender<(String, u64)>,
    /// How many of those are not done; a restore waits for them.
    snap_pending: AtomicUsize,
    /// One git operation on the hidden snapshot repositories at a time (they share index files).
    snap_lock: tokio::sync::Mutex<()>,
    /// Held while an agent-made thread is created and started, so `fan_out_guard` counts and the
    /// new child is Running before the next create counts. ponytail: one global lock, per-parent if
    /// creation ever gets slow.
    spawn_lock: tokio::sync::Mutex<()>,
    /// Threads `delete` is working on: no turn may start on them (`start_turn`).
    deleting: Mutex<HashSet<String>>,
    /// Agent-created threads whose turn just ended (`failed`?): their creator is told (`life`).
    done: mpsc::UnboundedSender<(String, bool)>,
    /// Agent-created threads that stopped for an approval or a question: their creator is told once
    /// per turn (`asked` holds those told), because it would otherwise wait for a report that
    /// cannot come before somebody answers.
    ask: mpsc::UnboundedSender<String>,
    asked: Mutex<HashSet<String>>,
    /// When (ms) agent `from` wrote to thread `to` in the last hour: the ping-pong guard of
    /// `relay_text`. Memory only: a restart gives a fresh hour.
    relays: Mutex<HashMap<(String, String), VecDeque<i64>>>,
    /// `(host, thread)` of the delegated threads of other machines that are being followed (`remote`).
    remote_live: Mutex<HashSet<(String, String)>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Branch and directory name of a worktree: it ends up in a ref name and a path component.
fn check_worktree_name(n: &str) -> Result<()> {
    let ok = n.len() <= 64
        && n.starts_with(|c: char| c.is_ascii_alphanumeric())
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && !n.contains("..")
        && !n.ends_with('.')
        && !n.ends_with(".lock");
    if !ok {
        bail!(
            "invalid worktree name '{n}': up to 64 of letters, digits, '.', '_', '-', starting with a letter or digit"
        );
    }
    Ok(())
}

/// A start point for `git worktree add`: never an option, and one word.
fn check_base_ref(b: &str) -> Result<()> {
    if b.is_empty() || b.starts_with('-') || b.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("invalid base ref '{b}': a branch, tag or commit, not starting with '-'");
    }
    Ok(())
}

/// What `git fetch origin` may take before a worktree is made without it.
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);

fn slugify(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// FNV-1a, so the directory of a repo's worktrees stays the same across Rust versions.
fn short_hash(s: &str) -> String {
    let h = s.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{:08x}", h as u32)
}

/// An agent cannot hand a thread it makes (a child, a worker) more freedom than it has itself.
fn no_escalation(parent: &Provider, child: &Provider) -> Result<()> {
    if child.mode_rank() > parent.mode_rank() {
        bail!(
            "refused: the new thread would run in mode {}, more permissive than {} of the thread that makes it; pass a mode no broader than its own",
            mode_name(child),
            mode_name(parent)
        );
    }
    Ok(())
}

/// The permission mode an agent runs in, as a word: no mode is `default`.
fn mode_name(p: &Provider) -> String {
    match p {
        Provider::Claude {
            permission_mode: Some(m),
            ..
        } => m.clone(),
        _ if p.full_access() => rip_proto::FULL_ACCESS.into(),
        _ => "default".into(),
    }
}

async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let o = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .context("running git")?;
    if !o.status.success() {
        bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// `updated_at` is never stored: it is the `ts` of the thread's newest event, read together with it.
const THREAD_SQL: &str = "SELECT data, (SELECT ts FROM events WHERE thread = threads.id ORDER BY seq DESC LIMIT 1) FROM threads";

fn thread_row(data: String, last: Option<i64>) -> Result<Thread> {
    let mut t: Thread = serde_json::from_str(&data)?;
    t.updated_at = last.unwrap_or(0);
    Ok(t)
}

/// Counts an agent task until it is dropped.
struct Live(Arc<AtomicUsize>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn load(db: &Connection, id: &str) -> Result<Thread> {
    let row: Option<(String, Option<i64>)> = db
        .query_row(&format!("{THREAD_SQL} WHERE id = ?1"), [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let (data, last) = row.ok_or_else(|| anyhow!("no such thread: {id}"))?;
    thread_row(data, last)
}

/// First 60 characters of a prompt, whitespace collapsed; `None` for a prompt that is only blanks.
fn title_of(text: &str) -> Option<String> {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = t.chars().count();
    match n {
        0 => None,
        1..=60 => Some(t),
        _ => Some(format!("{}…", t.chars().take(59).collect::<String>())),
    }
}

/// What a thread's Rex window is called: the title, else the thread's role, else its folder.
/// ripd may have been started from a Rex pane, which offers `OSC7577_TOKEN`: whoever has it can
/// register a command the terminal later runs with the user's rights. Agents and helpers that
/// write to a terminal of their own must not inherit it (`rip` does the same for its children).
fn no_resume_token(cmd: &mut tokio::process::Command) {
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("OSC7577") {
            cmd.env_remove(k);
        }
    }
}

/// Start the watch as a DETACHED block (it runs, it is in no window, so nobody sees it) unless there
/// is one. A detached block still reports its program status to Rex, which is all the watch is for.
/// It lives in the first session of the user (a session of its own would show in Rex's sidebar); only
/// when Rex has none, an empty `rip-jobs` is made for it. A watch left in a window by an earlier
/// ripd (a window `rip · attention` of `rip-jobs`) is taken out of its window, not started again. A
/// failure is not worth more than a line: the next background event tries again.
fn attention_session(rip: &Path) {
    // `RIPPERDOC_REX_BIN` is for tests; launchd gives ripd no Homebrew PATH.
    let bin = std::env::var_os("RIPPERDOC_REX_BIN").map_or_else(
        || {
            if Path::new("/opt/homebrew/bin/rex").exists() {
                "/opt/homebrew/bin/rex".into()
            } else {
                "rex".into()
            }
        },
        PathBuf::from,
    );
    let rex = |args: &[&str]| -> Option<Value> {
        let o = std::process::Command::new(&bin)
            .arg("--autostart=false")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        o.status
            .success()
            .then(|| serde_json::from_slice(&o.stdout).unwrap_or(Value::Null))
    };
    // The ids of the sessions (an id names one for sure, a label can be shared), the user's first.
    let mut sessions: Vec<(String, String)> = rex(&["ls", "--json"])
        .and_then(|v| {
            Some(
                v["sessions"]
                    .as_array()?
                    .iter()
                    .filter_map(|s| {
                        Some((
                            s["label"].as_str()?.into(),
                            s["session_id"].as_str()?.into(),
                        ))
                    })
                    .collect(),
            )
        })
        .unwrap_or_default();
    sessions.sort_by_key(|(label, _)| label == JOBS);
    for (_, id) in &sessions {
        let blocks = rex(&["block", "ls", "-s", id, "--json"]);
        let Some(b) = blocks
            .as_ref()
            .and_then(|v| v["blocks"].as_array())
            .and_then(|b| b.iter().find(|b| b["label"] == ATTENTION))
        else {
            continue;
        };
        if b["placement"] == "placed"
            && let Some(block) = b["block_id"].as_str()
        {
            rex(&[
                "api",
                "call",
                "-s",
                id,
                "session.detach_block",
                &json!({"block_id": block}).to_string(),
            ]);
        }
        return;
    }
    let host = match sessions.first() {
        Some((_, id)) => id.clone(),
        None => match rex(&[
            "api",
            "call",
            "session.create",
            &json!({"label": JOBS}).to_string(),
        ])
        .and_then(|v| v["session_id"].as_str().map(String::from))
        {
            Some(id) => id,
            None => return eprintln!("ripd: could not make a session for the notification watch"),
        },
    };
    let mut options = json!({
        "command": [rip, "watch", "--all-hosts"],
        "shell": "none",
        // Always closes with its program, so a dead watch is not mistaken for a live one.
        "exit": {"on_completion": true, "quick_exit_threshold_ms": 0},
    });
    if let Some(home) = std::env::var_os("RIPPERDOC_HOME") {
        options["env"] = json!({"RIPPERDOC_HOME": home.to_string_lossy()});
    }
    let args = json!({"flavor": "com.superlogical.terminal.shell", "label": ATTENTION, "options": options});
    if rex(&[
        "api",
        "call",
        "-s",
        &host,
        "session.new_block",
        &args.to_string(),
    ])
    .is_none()
    {
        eprintln!("ripd: could not start the notification watch in Rex");
    }
}

/// The Rex session `rx` keeps the jobs in when there is no TUI to put a split beside, and the label
/// of the hidden `rip watch` block.
const JOBS: &str = "rip-jobs";
const ATTENTION: &str = "rip · attention";

fn rx_window(t: &Thread) -> String {
    match (&t.title, &t.role) {
        (Some(title), _) => title.clone(),
        (_, Role::Coordinator { program }) => format!("orchestrate {program}"),
        (_, Role::Worker { unit, .. }) => format!("worker {unit}"),
        _ => Path::new(&t.project)
            .file_name()
            .map_or_else(|| "agent".into(), |n| n.to_string_lossy().into_owned()),
    }
}

/// The agent's answer as a title: its first line without quotes or closing punctuation, at most
/// 60 characters. An answer that is not a few plain words (JSON, a paragraph) is no title.
fn clean_title(out: &str) -> Option<String> {
    let line = out.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .trim_matches(|c: char| "\"'`“”„«»*#".contains(c))
        .trim_end_matches(['.', ':', ';', ','])
        .trim();
    if line.starts_with(['{', '[']) || line.split_whitespace().count() > 10 {
        return None;
    }
    title_of(line)
}

/// Decides the type from the first bytes; the extension and the client's `mime` prove nothing.
fn sniff_image(head: &[u8]) -> Option<&'static str> {
    match head {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

fn save(db: &Connection, t: &Thread) -> Result<()> {
    db.execute("INSERT INTO threads (id, data) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET data = excluded.data", params![t.id, serde_json::to_string(t)?])?;
    Ok(())
}

/// The agent's last message of the turn that just ended: the final run of `agent_text` events
/// (state and info events do not break it, tool calls do). A turn with no text reports its error.
fn turn_report(db: &Connection, thread: &str, failed: bool) -> Result<String> {
    let mut st = db.prepare(
        "SELECT kind, payload FROM events WHERE thread = ?1 ORDER BY seq DESC LIMIT 5000",
    )?;
    let rows = st.query_map([thread], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let (mut parts, mut error) = (vec![], None);
    for r in rows {
        let (kind, payload) = r?;
        let payload: Value = serde_json::from_str(&payload)?;
        match kind.as_str() {
            "agent_text" => parts.push(payload["text"].as_str().unwrap_or_default().to_string()),
            "state_changed" | "info" => {}
            "error" if parts.is_empty() => {
                error.get_or_insert(payload["message"].as_str().unwrap_or_default().to_string());
            }
            "user_msg" => break,
            _ if !parts.is_empty() => break,
            _ => {}
        }
    }
    parts.reverse();
    let text = parts.concat();
    Ok(match (text.trim().is_empty(), error) {
        (false, Some(e)) if failed => format!("error: {e}\n\n{text}"),
        (false, _) => text,
        (true, Some(e)) => format!("error: {e}"),
        (true, None) => "(no output)".into(),
    })
}

impl Hub {
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS threads (id TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS events (
                 thread TEXT NOT NULL, seq INTEGER NOT NULL, ts INTEGER NOT NULL,
                 kind TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY (thread, seq)
             ) WITHOUT ROWID;
             -- `seed`: the thread's agent does not remember the imported history yet.
             CREATE TABLE IF NOT EXISTS t3_imports (
                 thread TEXT PRIMARY KEY, t3_thread_id TEXT NOT NULL UNIQUE, seed INTEGER NOT NULL
             );
             -- Messages waiting for a thread's next turn (sent while it was busy, or while ripd was
             -- draining for a reload); `files` is a JSON list of `Attached`.
             CREATE TABLE IF NOT EXISTS queue (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, thread TEXT NOT NULL,
                 text TEXT NOT NULL, files TEXT NOT NULL
             );
             -- Threads whose queue waits for the user: an interrupt or a failed turn put them here.
             CREATE TABLE IF NOT EXISTS queue_paused (thread TEXT PRIMARY KEY);
             -- What the thread's agent said it can run (`AgentCommands` as JSON).
             CREATE TABLE IF NOT EXISTS commands (thread TEXT PRIMARY KEY, data TEXT NOT NULL);
             -- What the thread has used (`Usage` as JSON).
             CREATE TABLE IF NOT EXISTS usage (thread TEXT PRIMARY KEY, data TEXT NOT NULL);
             -- Rate-limit windows per provider (`resets_at` in unix seconds); ended ones are deleted.
             CREATE TABLE IF NOT EXISTS limits (
                 provider TEXT NOT NULL, window TEXT NOT NULL, used_pct REAL NOT NULL,
                 resets_at INTEGER NOT NULL, status TEXT NOT NULL, overage INTEGER NOT NULL,
                 PRIMARY KEY (provider, window)
             );
             -- \"Always allow\" answers: `rip_proto::rules` rules per project (a thread's `project`).
             CREATE TABLE IF NOT EXISTS rules (
                 project TEXT NOT NULL, rule TEXT NOT NULL, PRIMARY KEY (project, rule)
             ) WITHOUT ROWID;
             -- Work tree (git tree ids in the hidden snapshot repository) before and after each turn
             -- (`kind` turn, `turn` = number of its user message), and around each restore.
             CREATE TABLE IF NOT EXISTS snapshots (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, thread TEXT NOT NULL, kind TEXT NOT NULL,
                 turn INTEGER, before TEXT NOT NULL, after TEXT, ts INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS snapshots_thread ON snapshots (thread);
             -- Forked threads: `seed` while their agent has not been told the copied history yet.
             CREATE TABLE IF NOT EXISTS forks (
                 thread TEXT PRIMARY KEY, source TEXT NOT NULL, turn INTEGER NOT NULL, seed INTEGER NOT NULL
             );
             -- Threads that changed agent: the new one has not been told the conversation yet.
             CREATE TABLE IF NOT EXISTS reseed (thread TEXT PRIMARY KEY, from_agent TEXT NOT NULL);",
        )?;
        db.execute_batch(orch::SCHEMA)?;
        routines::init(&db)?;
        remote::init(&db)?;
        usage::init(&db)?;
        // No agent process outlives the daemon, so no subagent is running (`set_agents`).
        db.execute(
            "UPDATE threads SET data = json_set(data, '$.agents_running', 0) WHERE json_extract(data, '$.agents_running') > 0",
            [],
        )?;
        let (wake, mut woken) = mpsc::unbounded_channel::<String>();
        let (snap, mut snaps) = mpsc::unbounded_channel::<(String, u64)>();
        let search = search::Index::open(&path.with_file_name("search.db"), &db);
        let (done, done_rx) = mpsc::unbounded_channel::<(String, bool)>();
        let (ask, mut asking) = mpsc::unbounded_channel::<String>();
        let hub = Arc::new(Self {
            db: Mutex::new(db),
            live: Default::default(),
            agents: Default::default(),
            running: Default::default(),
            reconfigured: Default::default(),
            state: watch::channel(DaemonState::default()).0,
            exec: Notify::new(),
            boot: now_ms(),
            idle: Duration::from_secs(
                std::env::var("RIPPERDOC_IDLE_SECS")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    // An hour: the prompt cache lives that long, so a resume after a pause still reads it.
                    .unwrap_or(3600),
            ),
            home: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            rip_bin: std::env::var_os("RIPPERDOC_RIP_BIN").map_or_else(
                || {
                    std::env::current_exe()
                        .map_or_else(|_| "rip".into(), |p| p.with_file_name("rip"))
                },
                PathBuf::from,
            ),
            wake,
            changes: broadcast::channel(256).0,
            eph: broadcast::channel(1024).0,
            activity: Default::default(),
            relays: Default::default(),
            remote_live: Default::default(),
            search: Mutex::new(search),
            snap,
            snap_pending: AtomicUsize::new(0),
            snap_lock: Default::default(),
            spawn_lock: Default::default(),
            deleting: Default::default(),
            done,
            ask,
            asked: Default::default(),
        });
        hub.spawn_lifecycle(done_rx);
        let asker = hub.clone();
        tokio::spawn(async move {
            while let Some(id) = asking.recv().await {
                if let Err(e) = asker.notify_creator_asking(&id).await {
                    eprintln!("ripd: telling the creator of {id} it waits: {e:#}");
                }
            }
        });
        let snapper = hub.clone();
        tokio::spawn(async move {
            while let Some((id, turn)) = snaps.recv().await {
                snapper.snapshot_after(&id, turn).await;
                snapper.snap_pending.fetch_sub(1, Ordering::SeqCst);
            }
        });
        let waker = hub.clone();
        tokio::spawn(async move {
            while let Some(id) = woken.recv().await {
                if let Err(e) = waker.wake_coordinator(&id).await {
                    eprintln!("ripd: waking {id}: {e:#}");
                }
                // After the inbox: a coordinator that just started a turn for it is busy now.
                waker.deliver_queued(&id).await;
            }
        });
        // No agent process survives a restart, so a turn that was in flight can never finish.
        for t in hub.threads()? {
            if matches!(t.state, State::Running | State::AwaitingApproval) {
                hub.emit(
                    &t.id,
                    EventKind::Error,
                    json!({"message": "ripd restarted while a turn was in progress"}),
                )?;
                hub.set_state(&t.id, State::Failed)?;
            }
            hub.close_tasks(&t.id)?;
            // Entries that were pushed but never announced before the restart.
            if matches!(t.role, Role::Coordinator { .. }) {
                let _ = hub.wake.send(t.id.clone());
            }
            hub.backfill_title(&t)?;
        }
        // Messages queued by the daemon that exec'd into this one.
        let queued = hub.clone();
        tokio::spawn(async move { queued.flush_queue().await });
        hub.resume_remote();
        Ok(hub)
    }

    /// Threads from before titles existed get theirs from their history.
    fn backfill_title(&self, t: &Thread) -> Result<()> {
        if t.title.is_some() {
            return Ok(());
        }
        let db = self.db.lock().unwrap();
        let title = match (&t.imported_from, &t.role) {
            (Some(i), _) => title_of(&i.title),
            (None, Role::Plain) => db
                .query_row(
                    "SELECT payload FROM events WHERE thread = ?1 AND kind = 'user_msg' ORDER BY seq LIMIT 1",
                    [&t.id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|p| serde_json::from_str::<Value>(&p).ok())
                .and_then(|p| title_of(p["text"].as_str().unwrap_or_default())),
            _ => None,
        };
        if title.is_some() {
            // Reloaded: the caller may just have changed the state of `t`.
            save(
                &db,
                &Thread {
                    title,
                    ..load(&db, &t.id)?
                },
            )?;
        }
        Ok(())
    }

    pub fn thread(&self, id: &str) -> Result<Thread> {
        load(&self.db.lock().unwrap(), id)
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("{THREAD_SQL} ORDER BY rowid"))?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        rows.map(|r| {
            let (data, last) = r?;
            thread_row(data, last)
        })
        .collect()
    }

    /// Threads with a turn that has not ended (running, or waiting for an approval).
    fn active_turns(&self) -> Result<u64> {
        let n: i64 = self.db.lock().unwrap().query_row(
            "SELECT COUNT(*) FROM threads WHERE json_extract(data, '$.state') IN ('running', 'awaiting_approval')",
            [],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    /// Take the subscription before the list, so a change in between shows up in both and the
    /// last message of a thread is always its newest state.
    pub fn watch_threads(&self) -> Result<(Vec<Thread>, broadcast::Receiver<Thread>)> {
        let rx = self.changes.subscribe();
        Ok((self.threads()?, rx))
    }

    /// Save a new thread and announce it.
    fn insert(&self, db: &Connection, t: &Thread) -> Result<()> {
        save(db, t)?;
        let _ = self.changes.send(t.clone());
        Ok(())
    }

    pub fn sender(&self, thread: &str) -> broadcast::Sender<Event> {
        self.live
            .lock()
            .unwrap()
            .entry(thread.into())
            .or_insert_with(|| broadcast::channel(1024).0)
            .clone()
    }

    /// Insert and broadcast under one db lock, so live order equals `seq` order and a
    /// subscriber that subscribed before its replay read can never miss an event.
    fn append(
        &self,
        db: &Connection,
        thread: &str,
        kind: EventKind,
        payload: Value,
    ) -> Result<Event> {
        self.append_at(db, thread, kind, payload, now_ms())
    }

    fn append_at(
        &self,
        db: &Connection,
        thread: &str,
        kind: EventKind,
        payload: Value,
        ts: i64,
    ) -> Result<Event> {
        let seq: i64 = db.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE thread = ?1",
            [thread],
            |r| r.get(0),
        )?;
        let ev = Event {
            thread: thread.into(),
            seq: seq as u64,
            ts,
            kind,
            payload,
        };
        db.execute(
            "INSERT INTO events (thread, seq, ts, kind, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                ev.thread,
                seq,
                ev.ts,
                serde_json::to_value(kind)?.as_str(),
                ev.payload.to_string()
            ],
        )?;
        self.index_event(db, &ev);
        let _ = self.sender(thread).send(ev.clone());
        Ok(ev)
    }

    pub fn emit(&self, thread: &str, kind: EventKind, mut payload: Value) -> Result<Event> {
        // Image data of a tool result goes to a file before the event is stored (not under the lock).
        if let (EventKind::ToolResult, Some(content)) = (kind, payload.get_mut("content")) {
            images::store(&self.home.join("attachments").join(thread), content);
        }
        self.append(&self.db.lock().unwrap(), thread, kind, payload)
    }

    /// Events with `seq >= from`, at most `limit`.
    pub fn events_from(&self, thread: &str, from: u64, limit: u32) -> Result<Vec<Event>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT seq, ts, kind, payload FROM events WHERE thread = ?1 AND seq >= ?2 ORDER BY seq LIMIT ?3")?;
        let rows = st.query_map(params![thread, from as i64, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|r| {
            let (seq, ts, kind, payload) = r?;
            Ok(Event {
                thread: thread.into(),
                seq: seq as u64,
                ts,
                kind: serde_json::from_value(Value::String(kind))?,
                payload: serde_json::from_str(&payload)?,
            })
        })
        .collect()
    }

    fn set_state_locked(&self, db: &Connection, id: &str, state: State) -> Result<()> {
        let mut t = load(db, id)?;
        if t.state == state {
            return Ok(());
        }
        let turn_ended = matches!(t.state, State::Running | State::AwaitingApproval)
            && matches!(state, State::Idle | State::Failed);
        let was = t.state;
        t.state = state;
        // The state change and the inbox entry it causes commit together, so a crash can neither
        // lose the entry nor, with the dedupe key (thread + seq), write it twice.
        let tx = db.unchecked_transaction()?;
        save(db, &t)?;
        let ev = self.append(db, id, EventKind::StateChanged, json!({"state": state}))?;
        if turn_ended && let Role::Worker { program, unit, .. } = &t.role {
            self.worker_done(db, &t, program, unit, ev.seq, state == State::Failed)?;
        }
        tx.commit()?;
        if turn_ended {
            self.snap_after(db, id);
            self.asked.lock().unwrap().remove(id);
            if t.created_by.is_some() {
                let _ = self.done.send((id.into(), state == State::Failed));
            }
        }
        if state == State::AwaitingApproval
            && t.created_by.is_some()
            && self.asked.lock().unwrap().insert(id.into())
        {
            let _ = self.ask.send(id.into());
        }
        t.updated_at = ev.ts;
        let ask = (state == State::AwaitingApproval)
            .then(|| pending_what(db, id))
            .flatten();
        self.track_activity(id, was, state, ask);
        // Each client is told by `changes`; with none attached nobody sees it, so ripd says so.
        if self.changes.send(t.clone()).is_err() {
            self.notify(&t, was);
        }
        if turn_ended && state == State::Failed {
            // A queue behind a failure waits for the user instead of piling more turns on it.
            self.pause_queue(db, id, false)?;
        }
        match &t.role {
            Role::Worker { parent, .. } if turn_ended => {
                let _ = self.wake.send(parent.clone());
            }
            _ => {}
        }
        // The waker serves the inbox of a coordinator and the queue of any thread.
        if state == State::Idle && (turn_ended || matches!(t.role, Role::Coordinator { .. })) {
            let _ = self.wake.send(id.into());
        }
        Ok(())
    }

    /// An agent-created thread waits for an approval or an answer: tell its creator, which would
    /// otherwise hear nothing until a turn that cannot end before the user acts. The message
    /// goes the way of a finished turn's report (`life`).
    async fn notify_creator_asking(self: &Arc<Self>, id: &str) -> Result<()> {
        let (to, text) = {
            let db = self.db.lock().unwrap();
            let t = load(&db, id)?;
            let Some(to) = t.created_by.clone() else {
                return Ok(());
            };
            if t.state != State::AwaitingApproval || load(&db, &to).is_err() {
                return Ok(());
            }
            let req = last_request(&db, id)?;
            let what = match req["questions"][0]["question"].as_str() {
                Some(q) => format!(
                    "has a question: {}",
                    q.chars().take(2000).collect::<String>()
                ),
                None => format!(
                    "needs approval: {}",
                    tool_label(&req["tool_call"]["title"], &req["tool_call"]["rawInput"])
                ),
            };
            let who = t.title.unwrap_or_default();
            (
                to,
                format!(
                    "[ripd] thread {id} ({who}) {what}\nIt is paused until the user answers it in ripd; carry on with other work or tell the user."
                ),
            )
        };
        self.send(&to, text, vec![], SendMode::Auto)
            .await
            .map(|_| ())
    }

    /// A worker's turn ended: push an inbox entry (done/failed, report = the agent's last message
    /// of the turn). The text is also written to a file, because an `orch` pointer is a path.
    fn worker_done(
        &self,
        db: &Connection,
        t: &Thread,
        program: &str,
        unit: &str,
        seq: u64,
        failed: bool,
    ) -> Result<()> {
        let text = turn_report(db, &t.id, failed)?;
        let dir = self.home.join("reports").join(program);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{unit}-{seq}.md").replace('/', "_"));
        std::fs::write(&path, &text)?;
        orch::inbox_insert(
            db,
            program,
            (
                &t.id,
                unit,
                if failed { "failed" } else { "done" },
                &path.display().to_string(),
            ),
            Some(&text),
            Some(&format!("{}:{seq}", t.id)),
        )?;
        Ok(())
    }

    /// A background thread (no `threads.subscribe` client, so no TUI and no `rip watch` to notify
    /// on its own) needs the user or ended a turn. With Rex running ripd does not say it itself:
    /// it makes sure the one hidden `rip watch` of the Rex session exists (this event is the one
    /// it missed), and Rex notifies from that. Without Rex it is a system notification, per the
    /// config's `notify*` keys: one per state change, so one per approval or question. Workers
    /// report to their coordinator, not to the user.
    fn notify(&self, t: &Thread, was: State) {
        use rip_proto::notify::{self, Sender};
        // `RIPPERDOC_NO_NOTIFY` is the switch; a daemon started by `cargo test` (cargo sets
        // `CARGO_MANIFEST_DIR` for what it runs, and children inherit it) or a unit test is a
        // harness whose threads end with nobody attached, and must not pop up notifications.
        let off = notify::no_notify()
            || cfg!(test)
            || std::env::var_os("CARGO_MANIFEST_DIR").is_some()
            || matches!(t.role, Role::Worker { .. });
        let rex = !off && notify::rex_up();
        match notify::sender(off, false, rex) {
            Sender::System => {
                let cfg = notify::Cfg::read(&self.home);
                if let Some(kind) = notify::kind_of(was, t.state)
                    && notify::decide(&cfg, kind, false)
                {
                    notify::system(&notify::notice(kind, &rx_window(t), &cfg));
                }
            }
            _ if rex => self.ensure_attention(),
            _ => {}
        }
    }

    /// The one hidden `rip watch --all-hosts` of the Rex server, a detached block (no window): it follows every thread and writes their status records, so Rex can notify on every client
    /// for threads that no TUI shows. Idempotent: one attempt at a time, and a window that already
    /// exists (the watch closes it when it ends) is left alone.
    /// Called when ripd starts and when a background thread needed it and found none.
    pub fn ensure_attention(&self) {
        use rip_proto::notify;
        static BUSY: AtomicBool = AtomicBool::new(false);
        let harness = cfg!(test) || std::env::var_os("CARGO_MANIFEST_DIR").is_some();
        if harness || notify::no_notify() || !notify::rex_up() || BUSY.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let rip = self.rip_bin.clone();
        std::thread::spawn(move || {
            attention_session(&rip);
            BUSY.store(false, Ordering::SeqCst);
        });
    }

    /// The activity follows the state: a new turn starts at `thinking`, an approval pauses it and
    /// its answer resumes it, the end of the turn clears it.
    fn track_activity(&self, id: &str, was: State, now: State, ask: Option<String>) {
        let mut all = self.activity.lock().unwrap();
        match now {
            State::Running => match all.get_mut(id) {
                Some(a) if was == State::AwaitingApproval => {
                    (a.status, a.detail) = a.resume.take().unwrap_or(("thinking", None));
                }
                _ => {
                    all.insert(id.into(), Act::new(now_ms()));
                }
            },
            State::AwaitingApproval => {
                let a = all.entry(id.into()).or_insert_with(|| Act::new(now_ms()));
                if a.status != "approval" {
                    a.resume = Some((a.status, a.detail.take()));
                    a.status = "approval";
                    a.detail = ask;
                }
            }
            State::Idle | State::Failed => {
                if all.remove(id).is_some() {
                    let _ = self.eph.send(Eph {
                        thread: id.into(),
                        method: "activity",
                        params: json!({"thread": id, "activity": null}),
                    });
                }
                return;
            }
        }
        if let Some(a) = all.get(id) {
            let _ = self.eph.send(a.eph(id));
        }
    }

    /// What the agent is doing now; ignored outside a turn and while an approval is pending.
    pub fn set_activity(&self, id: &str, status: &'static str, detail: Option<String>) {
        let mut all = self.activity.lock().unwrap();
        let Some(a) = all.get_mut(id) else { return };
        if a.status == "approval" || (a.status == status && a.detail == detail) {
            return;
        }
        (a.status, a.detail) = (status, detail);
        let _ = self.eph.send(a.eph(id));
    }

    /// A piece of the message being written (`kind`: `text`, `thinking`, `tool_input`). Not stored.
    pub fn delta(&self, id: &str, kind: &str, text: &str) {
        if !text.is_empty() {
            let _ = self.eph.send(Eph {
                thread: id.into(),
                method: "delta",
                params: json!({"thread": id, "kind": kind, "text": text}),
            });
        }
    }

    pub fn watch_eph(&self) -> broadcast::Receiver<Eph> {
        self.eph.subscribe()
    }

    /// `activity` notifications of the threads in a turn, for a subscriber that just arrived.
    pub fn activities(&self) -> Vec<Eph> {
        let all = self.activity.lock().unwrap();
        all.iter().map(|(id, a)| a.eph(id)).collect()
    }

    pub fn set_state(&self, id: &str, state: State) -> Result<()> {
        self.set_state_locked(&self.db.lock().unwrap(), id, state)
    }

    pub fn set_session(&self, id: &str, session: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        t.provider_session = Some(session.into());
        save(&db, &t)
    }

    pub fn clear_session(&self, id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        t.provider_session = None;
        save(&db, &t)?;
        self.arm_seed_locked(&db, id)
    }

    /// The model the agent says it runs (see `Thread::model`); clients hear of a change like of any
    /// other change of the thread.
    pub fn set_model(&self, id: &str, model: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        if t.model.as_deref() == Some(model) {
            return Ok(());
        }
        t.model = Some(model.into());
        save(&db, &t)?;
        let _ = self.changes.send(t);
        Ok(())
    }

    /// How many subagents of `id` are running (see `Thread::agents_running`); stored with the
    /// thread, so the list and every `threads.subscribe` message carry it, and announced like any
    /// other change when it moves.
    pub fn set_agents(&self, id: &str, n: u32) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        if t.agents_running == n {
            return Ok(());
        }
        t.agents_running = n;
        save(&db, &t)?;
        let _ = self.changes.send(t);
        Ok(())
    }

    /// The commands the agent of `id` offers (see `AgentCommands`); stored, and subscribers of the
    /// thread hear of a change (never of a repeat).
    pub fn set_commands(&self, id: &str, c: &AgentCommands) -> Result<()> {
        let data = serde_json::to_string(c)?;
        let db = self.db.lock().unwrap();
        let old: Option<String> = db
            .query_row("SELECT data FROM commands WHERE thread = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        if old.as_deref() == Some(data.as_str()) {
            return Ok(());
        }
        db.execute(
            "INSERT OR REPLACE INTO commands (thread, data) VALUES (?1, ?2)",
            params![id, data],
        )?;
        let _ = self.eph.send(commands_eph(id, c));
        Ok(())
    }

    /// Remember an "always allow" rule for a project.
    pub fn add_rule(&self, project: &str, rule: &str) -> Result<()> {
        if rule.starts_with(rip_proto::term::SEND) {
            bail!("typing into a terminal is asked every time");
        }
        self.db.lock().unwrap().execute(
            "INSERT OR IGNORE INTO rules (project, rule) VALUES (?1, ?2)",
            params![project, rule],
        )?;
        Ok(())
    }

    /// Whether the thread's mode as stored now lets `tool` through (see [`mode_allows`]).
    pub fn mode_allows(&self, id: &str, tool: &str) -> bool {
        self.thread(id)
            .is_ok_and(|t| mode_allows(&t.provider, tool))
    }

    /// Whether a `terminal_*` request of the thread needs no question: its own jobs freely, a
    /// terminal the user shared only to read (`rip_proto::term`).
    pub fn terminal_allows(&self, id: &str, tool: &str, input: &Value) -> bool {
        rip_proto::term::auto_allows(&rip_proto::term::rx_dir(), &self.home, id, tool, input)
    }

    /// Whether a saved rule of the project covers this tool request.
    pub fn rule_allows(&self, project: &str, tool: &str, input: &Value) -> bool {
        let db = self.db.lock().unwrap();
        let Ok(mut q) = db.prepare("SELECT rule FROM rules WHERE project = ?1") else {
            return false;
        };
        let Ok(rows) = q.query_map([project], |r| r.get::<_, String>(0)) else {
            return false;
        };
        // All of them together: a command that chains needs every part covered, by any rule.
        let rules: Vec<String> = rows.flatten().collect();
        rip_proto::rules::rules_allow(rules.iter().map(String::as_str), tool, input)
    }

    /// `rules.list`: every saved "always allow" rule, by project.
    pub fn rules_list(&self) -> Result<Vec<rip_proto::rules::SavedRule>> {
        let db = self.db.lock().unwrap();
        let mut q = db.prepare("SELECT project, rule FROM rules ORDER BY project, rule")?;
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|r| {
            let (project, rule) = r?;
            Ok(rip_proto::rules::SavedRule {
                id: rip_proto::rules::rule_id(&project, &rule),
                project,
                rule,
            })
        })
        .collect()
    }

    /// `rules.delete`: forget the rule `id` names (or the only one that id starts), so the next
    /// matching request asks again.
    pub fn rules_delete(&self, id: &str) -> Result<rip_proto::rules::SavedRule> {
        let id = id.trim();
        let mut hit = self.rules_list()?;
        hit.retain(|r| !id.is_empty() && r.id.starts_with(id));
        let [rule] = hit.as_slice() else {
            bail!(if hit.is_empty() {
                format!("no saved rule {id:?}")
            } else {
                format!("{id:?} names {} rules; use more of the id", hit.len())
            });
        };
        self.db.lock().unwrap().execute(
            "DELETE FROM rules WHERE project = ?1 AND rule = ?2",
            params![rule.project, rule.rule],
        )?;
        Ok(rule.clone())
    }

    /// The stored commands as a subscriber that just arrived should see them.
    pub fn commands_eph(&self, id: &str) -> Option<Eph> {
        let db = self.db.lock().unwrap();
        let data: String = db
            .query_row("SELECT data FROM commands WHERE thread = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .ok()??;
        Some(commands_eph(id, &serde_json::from_str(&data).ok()?))
    }

    /// An agent process for `t`, started as `program`. Its environment names the thread for `rx`
    /// (`~/.agents/bin/rx`, which the agents use for every shell command): the Rex session is the
    /// folder the thread was started in, the window its title, the icon its agent. `rx` also reads
    /// the window from `$RIPPERDOC_RX_WINDOW_FILE`, so a title that arrives later is used by the
    /// next command without a new process. `RX_OWNER` is the pid of the agent itself (the shell
    /// execs into it), so the window closes when the agent ends, not when some shell does.
    pub fn agent_command(&self, t: &Thread, program: &str) -> tokio::process::Command {
        let file = self.home.join("rx").join(&t.id);
        self.write_rx_window(&file, t);
        let session = Path::new(&t.project)
            .file_name()
            .map_or_else(|| "ripperdoc".into(), |n| n.to_string_lossy().into_owned());
        let app = match &t.provider {
            Provider::Claude { .. } => "claude-code".to_string(),
            Provider::Acp { command } => Path::new(&command[0])
                .file_name()
                .map_or_else(|| "acp".into(), |n| n.to_string_lossy().into_owned()),
        };
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args([
            "-c",
            r#"export RX_OWNER=$$; exec "$@""#,
            "ripd-agent",
            program,
        ])
        .env("RIPPERDOC_RX_SESSION", session)
        .env("RIPPERDOC_RX_WINDOW", rx_window(t))
        .env("RIPPERDOC_RX_APP", app)
        .env("RIPPERDOC_RX_WINDOW_FILE", file)
        .env("RIPPERDOC_RX_SESSION_FILE", self.rex_file(&t.id))
        // The pane ripd was started from: an agent is not in it, and `rex` or `rip` run by the
        // agent would take it for the agent's own.
        .env_remove("REX_BLOCK");
        no_resume_token(&mut cmd);
        cmd
    }

    /// ripd makes its agents run shell commands through `rx`: `rx_wrap` is not `off` in the
    /// config and `~/.agents/bin/rx` is there. Read when an agent process starts.
    fn rx_wrap(&self) -> bool {
        rip_proto::config_value(&self.home, "rx_wrap").is_none_or(|v| v != "off")
            && rip_proto::rx_installed()
    }

    /// The `--settings` of a claude process: a `PreToolUse` hook on `Bash` that is `rip rx-hook`.
    /// Claude merges it with the user's own settings and hooks.
    pub fn claude_rx_settings(&self) -> Option<String> {
        self.rx_wrap().then(|| rx_hook_settings(&self.rip_bin))
    }

    /// What an ACP agent (grok has hooks, but none that can be given to one process) is told in
    /// front of every message: the `rx` rule, as the user's own instructions used to say it.
    pub fn acp_rx_note(&self) -> Option<&'static str> {
        self.rx_wrap().then_some(RX_NOTE)
    }

    fn write_rx_window(&self, file: &Path, t: &Thread) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, rx_window(t));
    }

    /// The first message of a plain thread: a one-shot, cheap `claude -p` turns it into a title
    /// of a few words, in the background. Any failure leaves the title taken from the prompt.
    /// Off with `auto_title=off` in the config.
    fn auto_title(self: &Arc<Self>, id: String, text: String) {
        if rip_proto::config_value(&self.home, "auto_title").is_some_and(|v| v == "off") {
            return;
        }
        let hub = self.clone();
        tokio::spawn(async move {
            let Some(title) = hub.title_from_agent(&text).await else {
                return;
            };
            if let Err(e) = hub.set_title(&id, &text, title) {
                eprintln!("ripd: title of {id}: {e:#}");
            }
        });
    }

    /// Runs in a directory of ripd's own, so no project settings or CLAUDE.md are loaded, with no
    /// tools and no MCP servers; the message goes in on stdin (not in `ps`).
    async fn title_from_agent(&self, text: &str) -> Option<String> {
        use tokio::io::AsyncWriteExt;
        let dir = self.home.join("title");
        std::fs::create_dir_all(&dir).ok()?;
        let mut cmd = tokio::process::Command::new("claude");
        no_resume_token(&mut cmd);
        let mut child = cmd
            .args([
                "-p",
                "--model",
                "haiku",
                "--no-session-persistence",
                "--output-format",
                "text",
                "--tools",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
            ])
            .current_dir(dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let head: String = text.chars().take(600).collect();
        let prompt = format!(
            "Write a title of 2 to 5 words for a conversation that starts with the message below. \
             Use the language of the message. Reply with the title only, no quotes and no \
             punctuation.\n\nMessage:\n{head}\n"
        );
        let mut stdin = child.stdin.take()?;
        stdin.write_all(prompt.as_bytes()).await.ok()?;
        drop(stdin);
        let out = tokio::time::timeout(Duration::from_secs(45), child.wait_with_output())
            .await
            .ok()?
            .ok()?;
        out.status
            .success()
            .then(|| clean_title(&String::from_utf8_lossy(&out.stdout)))?
    }

    /// Replaces the provisional title taken from `prompt`, unless something else named the thread
    /// in the meantime.
    fn set_title(&self, id: &str, prompt: &str, title: String) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        if t.title != title_of(prompt) {
            return Ok(());
        }
        t.title = Some(title);
        save(&db, &t)?;
        self.write_rx_window(&self.home.join("rx").join(id), &t);
        let _ = self.changes.send(t);
        Ok(())
    }

    /// Subagents that never reported an end (their agent process is gone, or ripd restarted) are
    /// stopped for good: one `task` event each, so a client does not show them running forever.
    pub fn close_tasks(&self, id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut open: HashMap<String, Value> = HashMap::new();
        let mut st = db.prepare(
            "SELECT payload FROM events WHERE thread = ?1 AND kind = 'task' ORDER BY seq",
        )?;
        for p in st.query_map([id], |r| r.get::<_, String>(0))? {
            let p: Value = serde_json::from_str(&p?)?;
            let key = p["id"].as_str().unwrap_or_default().to_string();
            if p["status"] == "running" {
                open.insert(key, p);
            } else {
                open.remove(&key);
            }
        }
        for (_, mut p) in open {
            p["status"] = json!("stopped");
            self.append(&db, id, EventKind::Task, p)?;
        }
        Ok(())
    }

    fn arm_seed_locked(&self, db: &Connection, id: &str) -> Result<()> {
        db.execute("UPDATE t3_imports SET seed = 1 WHERE thread = ?1", [id])?;
        db.execute("UPDATE forks SET seed = 1 WHERE thread = ?1", [id])?;
        Ok(())
    }

    /// The agent of an imported thread could not take up its old session: the next message must
    /// carry the history (see `seeded`). No-op for any other thread.
    pub fn arm_seed(&self, id: &str) -> Result<()> {
        self.arm_seed_locked(&self.db.lock().unwrap(), id)
    }

    /// `text` as the agent should get it. An imported thread whose agent does not remember the
    /// T3 history gets it once, in front of its next message; everything else passes through.
    pub fn seeded(&self, id: &str, text: String) -> Result<String> {
        let db = self.db.lock().unwrap();
        // A thread that changed agent: the new one has not heard the conversation.
        let from: Option<String> = db
            .query_row(
                "SELECT from_agent FROM reseed WHERE thread = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(from) = from {
            db.execute("DELETE FROM reseed WHERE thread = ?1", [id])?;
            // Its copy of an older history (fork, T3) is part of the log told here.
            db.execute("UPDATE forks SET seed = 0 WHERE thread = ?1", [id])?;
            db.execute("UPDATE t3_imports SET seed = 0 WHERE thread = ?1", [id])?;
            let (text, n) = t3::history(
                &format!(
                    "This thread continues with a different agent (it was {from} before), which has not seen the conversation."
                ),
                &Self::text_log(&db, id)?,
                &text,
            );
            self.append(
                &db,
                id,
                EventKind::Info,
                json!({"message": format!("The conversation so far ({n} turns) was added to this message as context")}),
            )?;
            return Ok(text);
        }
        // A fork's agent has not heard the conversation it was forked from.
        if db.execute(
            "UPDATE forks SET seed = 0 WHERE thread = ?1 AND seed = 1",
            [id],
        )? > 0
        {
            let (text, n) = t3::history(
                "This thread was forked from another thread, and its agent has not seen that conversation.",
                &Self::text_log(&db, id)?,
                &text,
            );
            self.append(
                &db,
                id,
                EventKind::Info,
                json!({"message": format!("The conversation before the fork ({n} turns) was added to this message as context")}),
            )?;
            return Ok(text);
        }
        if db.execute(
            "UPDATE t3_imports SET seed = 0 WHERE thread = ?1 AND seed = 1",
            [id],
        )? == 0
        {
            return Ok(text);
        }
        let title = load(&db, id)?
            .imported_from
            .map(|i| i.title)
            .unwrap_or_default();
        let log = Self::text_log(&db, id)?;
        let (text, n) = t3::with_history(&title, &log, &text);
        self.append(
            &db,
            id,
            EventKind::Info,
            json!({"message": format!("T3 history ({n} turns) was added to this message as context")}),
        )?;
        Ok(text)
    }

    /// What the user and the agent said in a thread, oldest first.
    fn text_log(db: &Connection, id: &str) -> Result<Vec<(EventKind, String)>> {
        let mut st = db.prepare(
            "SELECT kind, payload FROM events
              WHERE thread = ?1 AND kind IN ('user_msg', 'agent_text') ORDER BY seq",
        )?;
        let mut log: Vec<(EventKind, String)> = vec![];
        for r in st.query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (kind, payload) = r?;
            let payload = serde_json::from_str::<Value>(&payload)?;
            let mut text = payload["text"].as_str().unwrap_or_default().to_string();
            let kind: EventKind = serde_json::from_value(Value::String(kind))?;
            // `t3::history` runs agent text that follows agent text together (chunks); a whole
            // message after another (two turns, a steer) gets its paragraph break here.
            if kind == EventKind::AgentText
                && rip_proto::is_whole(&payload)
                && log.last().is_some_and(|(k, _)| *k == EventKind::AgentText)
            {
                text.insert_str(0, "\n\n");
            }
            log.push((kind, text));
        }
        Ok(log)
    }

    /// Check-and-set under one lock, so two concurrent sends cannot both start a turn.
    /// The bool: this message gave the thread its (provisional) title, so it is the first one.
    fn begin_turn(&self, db: &Connection, id: &str, m: &Msg) -> Result<(Thread, bool)> {
        let mut t = load(db, id)?;
        if matches!(t.state, State::Running | State::AwaitingApproval) {
            bail!("thread is busy ({:?})", t.state);
        }
        // A turn on an archived thread brings it back to the main list (the state change below
        // announces it).
        if t.archived_at.take().is_some() {
            save(db, &t)?;
        }
        // Whoever starts a turn is driving the thread again: a paused queue runs on after it.
        if db.execute("DELETE FROM queue_paused WHERE thread = ?1", [id])? > 0 {
            self.queue_notify(db, id);
        }
        // Coordinators and workers are named by their role; their first prompt is a long preamble.
        let mut titled = false;
        if t.title.is_none() && t.role == Role::Plain && t.imported_from.is_none() {
            t.title = title_of(&m.text);
            if t.title.is_some() {
                save(db, &t)?;
                titled = true;
            }
        }
        let mut payload = json!({"text": m.text});
        if !m.files.is_empty() {
            payload["attachments"] = json!(m.files);
        }
        self.append(db, id, EventKind::UserMsg, payload)?;
        self.set_state_locked(db, id, State::Running)?;
        Ok((t, titled))
    }

    /// An agent may have at most `MAX_LIVE_CHILDREN` threads it created at work (running, or
    /// waiting for an answer) at once: `spawn_guard` bounds the depth, this bounds the breadth.
    /// A thread made by a person is not limited.
    fn fan_out_guard(&self, parent: Option<&str>) -> Result<()> {
        let Some(p) = parent else { return Ok(()) };
        let busy = self
            .threads()?
            .iter()
            .filter(|t| t.created_by.as_deref() == Some(p) && t.archived_at.is_none())
            .filter(|t| matches!(t.state, State::Running | State::AwaitingApproval))
            .count();
        if busy >= MAX_LIVE_CHILDREN {
            bail!(
                "this thread already has {busy} children at work (the limit is {MAX_LIVE_CHILDREN}); wait for their reports, or ask the user"
            );
        }
        Ok(())
    }

    pub async fn create(self: &Arc<Self>, p: CreateParams) -> Result<Thread> {
        self.create_at(p, None).await
    }

    /// `create` for a client that runs in the Rex pane `rex` (see `set_rex`).
    pub async fn create_at(self: &Arc<Self>, p: CreateParams, rex: Option<&str>) -> Result<Thread> {
        if matches!(&p.provider, Provider::Acp { command } if command.is_empty()) {
            bail!("acp provider needs a command");
        }
        // Argv of `claude`, and `create` is reachable from agents (MCP `thread_create`).
        if let Provider::Claude {
            permission_mode,
            model,
            effort,
        } = &p.provider
        {
            if model.as_deref().is_some_and(|m| !switch::valid_model(m)) {
                bail!("invalid model");
            }
            if effort
                .as_deref()
                .is_some_and(|e| !rip_proto::CLAUDE_EFFORTS.contains(&e))
            {
                bail!(
                    "effort must be one of {}",
                    rip_proto::CLAUDE_EFFORTS.join(", ")
                );
            }
            if permission_mode
                .as_deref()
                .is_some_and(|m| !switch::valid_mode(m))
            {
                bail!("invalid permission mode");
            }
        }
        if !Path::new(&p.cwd).is_dir() {
            bail!("cwd is not a directory: {}", p.cwd);
        }
        // A creator on another machine (`remote:N`) is not a thread here: the thread just carries it.
        let created_by = match p.parent.as_deref() {
            Some(c) if life::remote_depth(c).is_some() => None,
            parent => self.spawn_guard(parent)?,
        };
        let _slot = match created_by {
            Some(_) => Some(self.spawn_lock.lock().await),
            None => None,
        };
        self.fan_out_guard(created_by.as_deref())?;
        // An agent-made thread works like the thread that made it unless told otherwise: a child
        // left at the defaults would stop at the first approval nobody is there to answer.
        let mut provider = p.provider;
        if let (
            Some(parent),
            Provider::Claude {
                permission_mode,
                model,
                effort,
            },
        ) = (&created_by, &mut provider)
            && let Provider::Claude {
                permission_mode: pm,
                model: pmodel,
                effort: peffort,
            } = self.thread(parent)?.provider
        {
            *permission_mode = permission_mode.take().or(pm);
            *model = model.take().or(pmodel);
            *effort = effort.take().or(peffort);
        }
        let parent = match &created_by {
            Some(parent) => Some(self.thread(parent)?.provider),
            None => None,
        };
        provider = self.with_default_mode(provider, parent.as_ref());
        if let Some(parent) = &parent {
            no_escalation(parent, &provider)?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (cwd, worktree) = match p.worktree {
            Some(w) => {
                let name = w
                    .name
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| id[..8].into());
                let (wt, cwd) = self
                    .make_worktree(&p.cwd, &name, w.base.as_deref(), w.from_origin)
                    .await?;
                (cwd, Some(wt))
            }
            None => (p.cwd.clone(), None),
        };
        // The "always allow" rules belong to the project the person works in: a thread an agent
        // makes uses its creator's key, whatever cwd the agent picked.
        let project = match &created_by {
            Some(parent) => self.thread(parent)?.project,
            None => p.cwd,
        };
        let t = Thread {
            id,
            project,
            provider,
            cwd,
            state: State::Idle,
            provider_session: None,
            role: Role::Plain,
            worktree,
            imported_from: None,
            title: None,
            model: None,
            updated_at: 0,
            archived_at: None,
            created_by: created_by.or(p.parent.filter(|c| life::remote_depth(c).is_some())),
            agents_running: 0,
        };
        self.insert(&self.db.lock().unwrap(), &t)?;
        // A thread an agent makes keeps working in the creator's session.
        let rex = rex
            .map(str::to_owned)
            .or_else(|| self.rex_of(t.created_by.as_deref()?));
        self.set_rex(&t.id, rex.as_deref());
        if let Some(prompt) = p.prompt {
            self.send(&t.id, prompt, vec![], SendMode::Auto).await?;
        }
        self.thread(&t.id)
    }

    /// `git worktree add -b rip/<name> <home>/worktrees/<repo>-<hash>/<name> <base>` for a thread
    /// that starts in `cwd`; `base` defaults to `HEAD`. With `from_origin`, `git fetch origin` runs
    /// first and the start point is `origin/<base>`. Returns the worktree and the thread's cwd
    /// inside it (the same subdirectory `cwd` has in the repo). An existing branch or path is an
    /// error, never reused.
    async fn make_worktree(
        &self,
        cwd: &str,
        name: &str,
        base: Option<&str>,
        from_origin: bool,
    ) -> Result<(Worktree, String)> {
        check_worktree_name(name)?;
        let base = base.unwrap_or("HEAD");
        check_base_ref(base)?;
        let cwd = Path::new(cwd).canonicalize()?;
        let top = git(&cwd, &["rev-parse", "--show-toplevel"])
            .await
            .map_err(|e| anyhow!("cwd is not inside a git work tree: {} ({e})", cwd.display()))?;
        let top = Path::new(&top).canonicalize()?;
        let repo = top.display().to_string();
        let dir = self.home.join("worktrees").join(format!(
            "{}-{}",
            slugify(
                &top.file_name()
                    .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned())
            ),
            short_hash(&repo)
        ));
        let path = dir.join(name);
        let branch = format!("rip/{name}");
        if path.exists() {
            bail!("worktree path already exists: {}", path.display());
        }
        let start = if from_origin {
            tokio::time::timeout(FETCH_TIMEOUT, git(&top, &["fetch", "origin"]))
                .await
                .map_err(|_| {
                    anyhow!(
                        "git fetch origin timed out after {}s",
                        FETCH_TIMEOUT.as_secs()
                    )
                })?
                .map_err(|e| anyhow!("git fetch origin failed: {e}"))?;
            if base.starts_with("origin/") {
                base.to_string()
            } else {
                format!("origin/{base}")
            }
        } else {
            base.to_string()
        };
        std::fs::create_dir_all(&dir)?;
        let path_s = path.display().to_string();
        git(&top, &["worktree", "add", "-b", &branch, &path_s, &start])
            .await
            .map_err(|e| anyhow!("git worktree add failed: {e}"))?;
        let inner = match cwd.strip_prefix(&top) {
            Ok(rel) if !rel.as_os_str().is_empty() => path.join(rel),
            _ => path.clone(),
        };
        let cwd = if inner.is_dir() { inner } else { path };
        Ok((
            Worktree {
                path: path_s,
                branch,
                repo,
            },
            cwd.display().to_string(),
        ))
    }

    /// `thread.send`. Returns whether the message was queued instead of started or steered in.
    pub async fn send(
        self: &Arc<Self>,
        id: &str,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
    ) -> Result<bool> {
        let files = self.stage(id, &attachments)?;
        self.send_staged(id, Msg { text, files }, mode, None).await
    }

    /// `from_queue`: the queue row this message is (it is deleted together with the turn start, so
    /// a message is never lost between the two nor delivered twice).
    async fn send_staged(
        self: &Arc<Self>,
        id: &str,
        m: Msg,
        mode: SendMode,
        from_queue: Option<i64>,
    ) -> Result<bool> {
        // Before any lock, and before the agent can touch a file: git may take a while.
        let snap = self.snap_before(id, mode == SendMode::Steer).await;
        // `agents` is held across begin_turn so `retire` cannot slip between "turn started" and
        // "agent found": it either sees Running and keeps the agent, or removes it before we look.
        // The drain flag is read under it too, so no turn starts once a reload has seen "quiet".
        let (tx, cmd) = {
            let mut agents = self.agents.lock().unwrap();
            let db = self.db.lock().unwrap();
            if self.state.borrow().draining {
                if from_queue.is_some() {
                    bail!("ripd is reloading");
                }
                self.enqueue(&db, id, &m, true)?;
                return Ok(true);
            }
            let state = load(&db, id)?.state;
            let busy = matches!(state, State::Running | State::AwaitingApproval);
            if from_queue.is_none() {
                let (queued, paused) = self.queue_len(&db, id)?;
                match mode {
                    SendMode::Steer if busy => {
                        let tx = agents
                            .get(id)
                            .cloned()
                            .ok_or_else(|| anyhow!("agent is not running"))?;
                        let mut payload = json!({"text": m.text, "steer": true});
                        if !m.files.is_empty() {
                            payload["attachments"] = json!(m.files);
                        }
                        self.append(&db, id, EventKind::UserMsg, payload)?;
                        self.snap_recorded(&db, id, snap.as_deref());
                        (tx, Cmd::Steer(m))
                    }
                    // Behind a delivery that is about to happen the order is kept too.
                    SendMode::Auto | SendMode::Queue if busy || (queued > 0 && !paused) => {
                        self.enqueue(&db, id, &m, false)?;
                        if !busy {
                            let _ = self.wake.send(id.into());
                        }
                        return Ok(true);
                    }
                    _ => return self.start_turn(&mut agents, &db, id, m, (None, snap.as_deref())),
                }
            } else {
                return self.start_turn(&mut agents, &db, id, m, (from_queue, snap.as_deref()));
            }
        };
        self.deliver(id, tx, cmd).await?;
        Ok(false)
    }

    /// Begin a turn on `id` and hand `m` to its agent, which is started if it is not running. The
    /// caller holds both locks.
    fn start_turn(
        self: &Arc<Self>,
        agents: &mut HashMap<String, mpsc::Sender<Cmd>>,
        db: &Connection,
        id: &str,
        m: Msg,
        (from_queue, snap): (Option<i64>, Option<&str>),
    ) -> Result<bool> {
        if self.deleting.lock().unwrap().contains(id) {
            bail!("thread is being deleted");
        }
        // The sweep (`hub/sweep.rs`) or the user removed the worktree: there is nowhere to run.
        let t = load(db, id)?;
        if let Some(w) = &t.worktree
            && !Path::new(&t.cwd).is_dir()
        {
            bail!(
                "the worktree of this thread was removed ({}); its commits are on branch {}. Start a new thread from the repository",
                w.path,
                w.branch
            );
        }
        // A report may have been appended to the row since it was read for this delivery.
        let m = match from_queue {
            Some(row) => Msg {
                text: db
                    .query_row("SELECT text FROM queue WHERE id = ?1", [row], |r| r.get(0))
                    .optional()?
                    .unwrap_or(m.text),
                files: m.files,
            },
            None => m,
        };
        let (t, titled) = self.begin_turn(db, id, &m)?;
        self.snap_recorded(db, id, snap);
        if titled {
            self.auto_title(id.into(), m.text.clone());
        }
        if let Some(row) = from_queue {
            db.execute("DELETE FROM queue WHERE id = ?1", [row])?;
            self.queue_notify(db, id);
        }
        // The thread was reconfigured: let the old process go, the new one starts with its mode.
        if self.reconfigured.lock().unwrap().remove(id) {
            agents.remove(id);
        }
        let tx = agents
            .entry(id.into())
            .or_insert_with(|| self.spawn(t))
            .clone();
        // The channel has room (8) and nothing else is in flight for an idle thread, so this
        // cannot wait; a closed one is a dead agent.
        if tx.try_send(Cmd::Send(m)).is_err() {
            self.set_state_locked(db, id, State::Failed)?;
            bail!("agent process just exited, send again");
        }
        Ok(false)
    }

    async fn deliver(&self, id: &str, tx: mpsc::Sender<Cmd>, cmd: Cmd) -> Result<()> {
        if tx.send(cmd).await.is_err() {
            self.set_state(id, State::Failed)?;
            bail!("agent process just exited, send again");
        }
        Ok(())
    }

    /// Copy the files of a message to `attachments/<thread>/` (the agent reads the copy, so the
    /// original may change or vanish) and say what they are. Nothing but a regular file of at most
    /// 20 MB is accepted: not a directory, not a symlink (whose target nobody vetted).
    fn stage(&self, id: &str, files: &[Attachment]) -> Result<Vec<Attached>> {
        if files.is_empty() {
            return Ok(vec![]);
        }
        self.thread(id)?;
        let dir = self.home.join("attachments").join(id);
        let mut out = vec![];
        for f in files {
            let meta = std::fs::symlink_metadata(&f.path)
                .map_err(|e| anyhow!("attachment {}: {e}", f.path))?;
            if !meta.is_file() {
                bail!(
                    "attachment {} is not a regular file (symlinks are refused)",
                    f.path
                );
            }
            if meta.len() > MAX_ATTACHMENT {
                bail!(
                    "attachment {} is too large ({} bytes, the limit is {MAX_ATTACHMENT})",
                    f.path,
                    meta.len()
                );
            }
            let bytes =
                std::fs::read(&f.path).map_err(|e| anyhow!("attachment {}: {e}", f.path))?;
            let base = Path::new(&f.path)
                .file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            let name = slugify(&base);
            std::fs::create_dir_all(&dir)?;
            let copy = dir.join(format!("{}-{name}", now_ms()));
            std::fs::write(&copy, &bytes)?;
            out.push(Attached {
                path: copy.display().to_string(),
                name: base,
                mime: sniff_image(&bytes)
                    .unwrap_or("application/octet-stream")
                    .into(),
            });
        }
        Ok(out)
    }

    // ---- queue, steer, interrupt -------------------------------------------------------------

    /// Keep a message for the thread's next turn: in SQLite, so it survives a reload or restart.
    /// `drain`: it is queued only because ripd is about to restart, which the thread is told.
    ///
    /// A message about a thread (a report, an approval wait) that arrives while the last thing in
    /// the queue is such a message too is appended to it: what piled up while the creator was busy
    /// is one turn, not one per thread. Never into a person's message, and never past one: only the
    /// last row takes it, so the order stays what it was.
    fn enqueue(&self, db: &Connection, id: &str, m: &Msg, drain: bool) -> Result<()> {
        load(db, id)?;
        let last = db
            .query_row(
                "SELECT id, text, files FROM queue WHERE thread = ?1 ORDER BY id DESC LIMIT 1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some((row, text, files)) = last
            && !drain
            && m.files.is_empty()
            && files == "[]"
            && rip_proto::orch::is_thread_notice(&m.text)
            && rip_proto::orch::is_thread_notice(&text)
        {
            db.execute(
                "UPDATE queue SET text = ?2 WHERE id = ?1",
                params![row, format!("{text}\n\n{}", m.text.trim_start())],
            )?;
            self.queue_notify(db, id);
            return Ok(());
        }
        db.execute(
            "INSERT INTO queue (thread, text, files) VALUES (?1, ?2, ?3)",
            params![id, m.text, serde_json::to_string(&m.files)?],
        )?;
        if drain {
            self.append(
                db,
                id,
                EventKind::Info,
                json!({"message": "ripd is reloading: the message is queued and goes out when it is back"}),
            )?;
        }
        self.queue_notify(db, id);
        Ok(())
    }

    /// Entries waiting for `id`, and whether the delivery is paused.
    fn queue_len(&self, db: &Connection, id: &str) -> Result<(u64, bool)> {
        let n: i64 = db.query_row("SELECT COUNT(*) FROM queue WHERE thread = ?1", [id], |r| {
            r.get(0)
        })?;
        let paused = db
            .query_row("SELECT 1 FROM queue_paused WHERE thread = ?1", [id], |_| {
                Ok(())
            })
            .optional()?
            .is_some();
        Ok((n as u64, paused))
    }

    fn queue_state(&self, db: &Connection, id: &str) -> Result<QueueState> {
        let mut st =
            db.prepare("SELECT id, text, files FROM queue WHERE thread = ?1 ORDER BY id")?;
        let items = st
            .query_map([id], |r| {
                Ok(Queued {
                    id: r.get::<_, i64>(0)? as u64,
                    text: r.get(1)?,
                    attachments: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(QueueState {
            items,
            paused: self.queue_len(db, id)?.1,
        })
    }

    /// Tell the subscribers of `id` what its queue looks like now (never stored).
    fn queue_notify(&self, db: &Connection, id: &str) {
        if let Ok(q) = self.queue_state(db, id) {
            let _ = self.eph.send(Eph {
                thread: id.into(),
                method: "queue",
                params: json!({"thread": id, "queue": q}),
            });
        }
    }

    /// The queue as a subscriber that just arrived should see it.
    pub fn queue_eph(&self, id: &str) -> Option<Eph> {
        let db = self.db.lock().unwrap();
        let q = self.queue_state(&db, id).ok()?;
        Some(Eph {
            thread: id.into(),
            method: "queue",
            params: json!({"thread": id, "queue": q}),
        })
    }

    pub fn queue_list(&self, id: &str) -> Result<QueueState> {
        let db = self.db.lock().unwrap();
        load(&db, id)?;
        self.queue_state(&db, id)
    }

    /// `queue.remove`: one entry, all of them, or the last one.
    pub fn queue_remove(&self, id: &str, which: Option<u64>, all: bool) -> Result<QueueState> {
        let db = self.db.lock().unwrap();
        load(&db, id)?;
        if all {
            db.execute("DELETE FROM queue WHERE thread = ?1", [id])?;
        } else if let Some(row) = which {
            db.execute(
                "DELETE FROM queue WHERE thread = ?1 AND id = ?2",
                params![id, row as i64],
            )?;
        } else {
            db.execute(
                "DELETE FROM queue WHERE id = (SELECT MAX(id) FROM queue WHERE thread = ?1)",
                [id],
            )?;
        }
        self.queue_notify(&db, id);
        self.queue_state(&db, id)
    }

    /// `queue.resume`: the delivery goes on, starting now when the thread is idle.
    pub fn queue_resume(&self, id: &str) -> Result<QueueState> {
        let db = self.db.lock().unwrap();
        load(&db, id)?;
        db.execute("DELETE FROM queue_paused WHERE thread = ?1", [id])?;
        self.queue_notify(&db, id);
        let _ = self.wake.send(id.into());
        self.queue_state(&db, id)
    }

    /// Hold the delivery. `always`: also with nothing queued yet (an interrupt); a failed turn only
    /// pauses a queue that exists.
    fn pause_queue(&self, db: &Connection, id: &str, always: bool) -> Result<()> {
        if always || self.queue_len(db, id)?.0 > 0 {
            db.execute(
                "INSERT OR IGNORE INTO queue_paused (thread) VALUES (?1)",
                [id],
            )?;
            self.queue_notify(db, id);
        }
        Ok(())
    }

    /// `thread.interrupt`: end the turn in flight. The thread goes Idle and its queue waits.
    pub async fn interrupt(&self, id: &str) -> Result<()> {
        let tx = {
            let agents = self.agents.lock().unwrap();
            let db = self.db.lock().unwrap();
            if !matches!(
                load(&db, id)?.state,
                State::Running | State::AwaitingApproval
            ) {
                bail!("thread is not running");
            }
            self.pause_queue(&db, id, true)?;
            agents
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow!("agent is not running"))?
        };
        self.deliver(id, tx, Cmd::Interrupt).await
    }

    /// Start the first queued message of every thread that has one (after a restart, or when a
    /// reload gave up); each later one follows when the turn before it ends.
    async fn flush_queue(self: &Arc<Self>) {
        let threads: Vec<String> = {
            let db = self.db.lock().unwrap();
            let Ok(mut st) = db.prepare("SELECT DISTINCT thread FROM queue") else {
                return;
            };
            let Ok(rows) = st.query_map([], |r| r.get(0)) else {
                return;
            };
            rows.flatten().collect()
        };
        for thread in threads {
            self.deliver_queued(&thread).await;
        }
    }

    /// The next queued message of `id` becomes a turn, if the thread is idle, its queue is not
    /// paused and ripd is not about to restart. One at a time: the end of that turn comes back here.
    /// A message that cannot be delivered is reported on its thread and dropped.
    async fn deliver_queued(self: &Arc<Self>, id: &str) {
        let next = {
            let db = self.db.lock().unwrap();
            // A failed thread is fine too: its queue is paused, and `queue.resume` is the user's go.
            let free = load(&db, id).is_ok_and(|t| matches!(t.state, State::Idle | State::Failed));
            let paused = self.queue_len(&db, id).map_or(true, |q| q.1);
            if !free || paused || self.state.borrow().draining {
                return;
            }
            db.query_row(
                "SELECT id, text, files FROM queue WHERE thread = ?1 ORDER BY id LIMIT 1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
        };
        let Ok(Some((row, text, files))) = next else {
            return;
        };
        let m = Msg {
            text,
            files: serde_json::from_str(&files).unwrap_or_default(),
        };
        if let Err(e) = self.send_staged(id, m, SendMode::Auto, Some(row)).await {
            let gone = self
                .db
                .lock()
                .unwrap()
                .query_row("SELECT 1 FROM queue WHERE id = ?1", [row], |_| Ok(()))
                .optional()
                .is_ok_and(|r| r.is_none());
            // A row that is still there was not started (the thread got busy meanwhile); it goes
            // out when that turn ends.
            if gone {
                let _ = self.emit(
                    id,
                    EventKind::Error,
                    json!({"message": format!("queued message was not delivered: {e:#}")}),
                );
            }
        }
    }

    /// `config.get`: the keys a client may change, each with its value (the default when unset).
    pub fn config_get(&self) -> Value {
        rip_proto::CONFIG_KEYS
            .iter()
            .map(|(k, default, ok)| {
                let v = rip_proto::config_value(&self.home, k).filter(|v| ok.contains(&v.as_str()));
                (k.to_string(), json!(v.as_deref().unwrap_or(default)))
            })
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    /// `config.set`: a whitelisted key with an allowed value, nothing else (the file is also read
    /// by the daemon itself, and remote clients are not trusted to write into it freely).
    pub fn config_set(&self, key: &str, value: &str) -> Result<()> {
        rip_proto::config_check(key, value).map_err(|e| anyhow!(e))?;
        Ok(rip_proto::write_config(&self.home, key, value)?)
    }

    /// `thread.configure`: the permission mode: for what ripd answers at once, for the agent from the next turn.
    pub fn configure(&self, id: &str, mode: Option<String>) -> Result<Thread> {
        if mode.as_ref().is_some_and(|m| !valid_mode(m)) {
            bail!("invalid permission mode");
        }
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        match &mut t.provider {
            Provider::Claude {
                permission_mode, ..
            } => *permission_mode = mode.clone(),
            // An ACP agent is either asked about everything or told `--always-approve`.
            Provider::Acp { command } => {
                let full = match mode.as_deref() {
                    Some(rip_proto::FULL_ACCESS) => true,
                    None | Some("default") => false,
                    Some(m) => {
                        bail!("this agent has only the modes default and full-access, not {m}")
                    }
                };
                command.retain(|a| a != "--always-approve");
                if full {
                    // `grok agent [options] stdio`: options go in front of the subcommand.
                    let at = command
                        .iter()
                        .position(|a| a == "stdio")
                        .unwrap_or(command.len());
                    command.insert(at, "--always-approve".into());
                }
            }
        }
        save(&db, &t)?;
        // Only the process in flight keeps the old mode, and the next send replaces it.
        self.reconfigured.lock().unwrap().insert(id.into());
        let ev = self.append(
            &db,
            id,
            EventKind::Info,
            json!({"message": format!("permission mode: {} (approvals follow it now, the agent itself from the next turn)", mode.as_deref().unwrap_or("default"))}),
        )?;
        t.updated_at = ev.ts;
        drop(db);
        // (`send` locks agents before the db, so not both here.) What the thread waits on is
        // answered by the new mode where it covers it.
        if t.state == State::AwaitingApproval
            && let Some(tx) = self.agents.lock().unwrap().get(id)
        {
            let _ = tx.try_send(Cmd::Recheck);
        }
        let _ = self.changes.send(t.clone());
        Ok(t)
    }

    // ---- reload ------------------------------------------------------------------------------

    pub fn daemon_state(&self) -> watch::Receiver<DaemonState> {
        self.state.subscribe()
    }

    /// `daemon.reload`: stop starting turns, wait for the running ones, then ask `main` to exec.
    /// Returns at once; a second call while draining just reports the same drain.
    pub fn reload(self: &Arc<Self>, timeout: Option<Duration>, force: bool) -> Result<DaemonState> {
        let agents = self.agents.lock().unwrap();
        if self.state.borrow().draining {
            return Ok(self.state.borrow().clone());
        }
        let now = DaemonState {
            draining: true,
            active_turns: self.active_turns()?,
            error: None,
        };
        self.state.send_replace(now.clone());
        drop(agents);
        let hub = self.clone();
        tokio::spawn(async move { hub.drain(timeout, force).await });
        Ok(now)
    }

    async fn drain(self: Arc<Self>, timeout: Option<Duration>, force: bool) {
        let deadline = timeout.map(|d| tokio::time::Instant::now() + d);
        loop {
            let active = {
                // The lock `send` takes: nothing starts a turn between the count and the close.
                let mut agents = self.agents.lock().unwrap();
                let n = self.active_turns().unwrap_or(u64::MAX);
                if n == 0 || (force && deadline.is_some_and(|d| tokio::time::Instant::now() >= d)) {
                    // Dropping the senders ends every agent the quiet way (idle shutdown).
                    agents.clear();
                    break;
                }
                n
            };
            if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                self.state.send_replace(DaemonState {
                    draining: false,
                    active_turns: active,
                    error: Some(format!(
                        "reload aborted: {active} turn(s) still running after {}s (use --force to restart anyway)",
                        timeout.map_or(0, |t| t.as_secs())
                    )),
                });
                self.flush_queue().await;
                return;
            }
            self.state.send_if_modified(|s| {
                let changed = s.active_turns != active;
                s.active_turns = active;
                changed
            });
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // The children are killed when their tasks end; the exec must not leave one behind.
        for _ in 0..100 {
            if self.running.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.exec.notify_one();
    }

    /// `main` could not exec the new binary: carry on as before and say so.
    pub async fn reload_failed(self: &Arc<Self>, why: String) {
        self.state.send_replace(DaemonState {
            draining: false,
            active_turns: 0,
            error: Some(why),
        });
        self.flush_queue().await;
    }

    /// Tell an idle coordinator what its workers finished: one `[ripd] inbox: N new` message for
    /// everything not yet announced. A busy coordinator is skipped; it is woken again by its own
    /// transition to Idle, so completions during a turn are delivered as one message. A Failed
    /// one is woken too (a send resumes it); marking entries announced first keeps a coordinator
    /// that fails at once from being retried for the same entries.
    async fn wake_coordinator(self: &Arc<Self>, id: &str) -> Result<()> {
        let (tx, m) = {
            let mut agents = self.agents.lock().unwrap();
            let db = self.db.lock().unwrap();
            let t = load(&db, id)?;
            let Role::Coordinator { program } = &t.role else {
                return Ok(());
            };
            // The entries stay unannounced; a restarted ripd wakes every coordinator at start.
            if matches!(t.state, State::Running | State::AwaitingApproval)
                || self.state.borrow().draining
            {
                return Ok(());
            }
            let n: i64 = db.query_row(
                "SELECT COUNT(*) FROM inbox WHERE program = ?1 AND announced = 0",
                [program],
                |r| r.get(0),
            )?;
            if n == 0 {
                return Ok(());
            }
            db.execute(
                "UPDATE inbox SET announced = 1 WHERE program = ?1 AND announced = 0",
                [program],
            )?;
            let m = Msg::text(format!("[ripd] inbox: {n} new"));
            let (t, _) = self.begin_turn(&db, id, &m)?;
            (
                agents
                    .entry(id.into())
                    .or_insert_with(|| self.spawn(t))
                    .clone(),
                m,
            )
        };
        self.deliver(id, tx, Cmd::Send(m)).await
    }

    /// Called by an agent that has been quiet for `idle`: true means it was unregistered and must
    /// exit now. A Failed thread whose process is still alive is reaped too; the next send resumes.
    pub fn retire(&self, id: &str) -> bool {
        let mut agents = self.agents.lock().unwrap();
        let quiet = self
            .thread(id)
            .is_ok_and(|t| matches!(t.state, State::Idle | State::Failed));
        if quiet {
            agents.remove(id);
        }
        quiet
    }

    pub async fn approve(
        &self,
        id: &str,
        request_id: String,
        decision: Decision,
        always: bool,
        reason: Option<String>,
    ) -> Result<()> {
        if self.thread(id)?.state != State::AwaitingApproval {
            bail!("thread has no pending approval");
        }
        let tx = self
            .agents
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("agent is not running"))?;
        // One line the agent reads as its own tool result: no layout, bounded.
        let reason = reason
            .map(|r| r.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|r| !r.is_empty())
            .map(|r| r.chars().take(500).collect());
        tx.send(Cmd::Approval {
            request_id,
            decision,
            always,
            reason,
        })
        .await
        .map_err(|_| anyhow!("agent exited"))
    }

    /// `approval.ask`: a tool of the agent's MCP server (`rip mcp`, thread `id`) asks the user
    /// before it acts. It becomes a pending approval of the running claude turn, shown and
    /// answered like any other (the `ApprovalRequest` event, `approval.respond`), whatever the
    /// permission mode: the CLI's own prompts do not come into it. Waits for the answer; no answer
    /// in `wait`, or a turn that ends first, is an error (a denial).
    pub async fn ask(
        &self,
        id: &str,
        tool: &str,
        input: Value,
        wait: Duration,
    ) -> Result<Decision> {
        if !matches!(self.thread(id)?.provider, Provider::Claude { .. }) {
            bail!("tools can ask for approval only in claude threads");
        }
        let tx = self
            .agents
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("agent is not running"))?;
        let request_id = format!("ask-{}", uuid::Uuid::new_v4());
        let (reply, answer) = oneshot::channel();
        tx.send(Cmd::Ask {
            request_id: request_id.clone(),
            tool: tool.into(),
            input,
            reply,
        })
        .await
        .map_err(|_| anyhow!("agent exited"))?;
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(d)) => Ok(d),
            Ok(Err(_)) => bail!("the request was withdrawn: the turn ended"),
            Err(_) => {
                // Take the card down: a deny nobody receives.
                let _ = tx
                    .send(Cmd::Approval {
                        request_id,
                        decision: Decision::Deny,
                        always: false,
                        reason: None,
                    })
                    .await;
                bail!("not answered in {}s: counted as denied", wait.as_secs())
            }
        }
    }

    /// `approval.answer`: answer the `AskUserQuestion` request `request_id`. The answers are
    /// checked against the request as stored, so a bad one comes back to the client as an error
    /// and the question stays open.
    pub async fn answer(
        &self,
        id: &str,
        request_id: String,
        answers: Vec<Vec<String>>,
    ) -> Result<()> {
        if self.thread(id)?.state != State::AwaitingApproval {
            bail!("thread has no pending question");
        }
        let stored: Option<String> = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT payload FROM events WHERE thread = ?1 AND kind = 'approval_request'
             AND json_extract(payload, '$.request_id') = ?2 ORDER BY seq DESC LIMIT 1",
                params![id, request_id],
                |r| r.get(0),
            )
            .optional()?;
        let req: Value =
            serde_json::from_str(&stored.ok_or_else(|| anyhow!("unknown request {request_id}"))?)?;
        let qs = ask::parse(&req["questions"])
            .ok_or_else(|| anyhow!("request {request_id} is not a question"))?;
        ask::answer_input(&req["tool_call"]["rawInput"], &qs, &answers).map_err(|e| anyhow!(e))?;
        let tx = self
            .agents
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("agent is not running"))?;
        tx.send(Cmd::Answer {
            request_id,
            answers,
        })
        .await
        .map_err(|_| anyhow!("agent exited"))
    }

    fn spawn(self: &Arc<Self>, t: Thread) -> mpsc::Sender<Cmd> {
        let (tx, rx) = mpsc::channel(8);
        // Weak: a sender kept here would stop the agent from seeing "every sender dropped", which
        // is how `agents.remove`/`clear` (reconfigure, reload) tells it to go.
        let mine = tx.downgrade();
        let hub = self.clone();
        self.running.fetch_add(1, Ordering::SeqCst);
        let live = Live(self.running.clone());
        tokio::spawn(async move {
            let _live = live;
            let id = t.id.clone();
            let res = match t.provider {
                Provider::Claude { .. } => claude::run(&hub, t, rx).await,
                Provider::Acp { .. } => acp::run(&hub, t, rx).await,
            };
            // A retired agent is already unregistered (and maybe replaced): nothing left to report.
            let current = {
                let mut agents = hub.agents.lock().unwrap();
                let ours = agents
                    .get(&id)
                    .zip(mine.upgrade())
                    .is_some_and(|(c, m)| c.same_channel(&m));
                if ours {
                    agents.remove(&id);
                }
                ours
            };
            if !hub.agents.lock().unwrap().contains_key(&id) {
                let _ = hub.close_tasks(&id);
            }
            // An exit while idle is not worth an event; one mid-turn is a failure.
            if current
                && let Ok(t) = hub.thread(&id)
                && t.state != State::Idle
            {
                let message = res
                    .err()
                    .map_or_else(|| "agent exited mid-turn".into(), |e| format!("{e:#}"));
                let _ = hub.emit(&id, EventKind::Error, json!({ "message": message }));
                let _ = hub.set_state(&id, State::Failed);
            }
        });
        tx
    }

    // ---- T3 Code import ---------------------------------------------------------------------

    fn t3_imported(db: &Connection, t3_id: &str) -> Result<Option<String>> {
        Ok(db
            .query_row(
                "SELECT thread FROM t3_imports WHERE t3_thread_id = ?1",
                [t3_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Reads happen on the blocking pool: T3's file is big and its pages may not be cached.
    async fn t3_found(cwd: String, all: bool) -> Result<Vec<t3::Found>> {
        tokio::task::spawn_blocking(move || t3::list(&t3::db_path(), &cwd, all)).await?
    }

    pub async fn t3_list(&self, cwd: String, all: bool) -> Result<Vec<T3Thread>> {
        let found = Self::t3_found(cwd, all).await?;
        let db = self.db.lock().unwrap();
        found
            .into_iter()
            .map(|f| {
                Ok(T3Thread {
                    imported_thread: Self::t3_imported(&db, &f.id)?,
                    t3_thread_id: f.id,
                    title: f.title,
                    provider: f.driver,
                    updated_at: f.updated_at,
                    message_count: f.messages,
                    archived: f.archived,
                    resumable: f.resumable,
                })
            })
            .collect()
    }

    /// Each T3 thread becomes a ripd thread once: its transcript is the event log, and the next
    /// send continues the agent's own session when there is one to resume.
    pub async fn t3_import(self: &Arc<Self>, p: T3ImportParams) -> Result<Vec<T3Imported>> {
        let found = Self::t3_found(p.cwd.clone(), p.all_projects).await?;
        let picked = p
            .t3_thread_ids
            .iter()
            .map(|id| {
                found.iter().find(|f| f.id == *id).ok_or_else(|| {
                    if p.all_projects {
                        anyhow!("no T3 thread {id}")
                    } else {
                        anyhow!("no T3 thread {id} in a project of {}", p.cwd)
                    }
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut out = vec![];
        for f in picked {
            let existing = Self::t3_imported(&self.db.lock().unwrap(), &f.id)?;
            let entries = match existing {
                Some(_) => vec![],
                None => {
                    tokio::task::spawn_blocking({
                        let id = f.id.clone();
                        move || t3::transcript(&t3::db_path(), &id)
                    })
                    .await??
                }
            };
            out.push(self.t3_insert(f, entries)?);
        }
        Ok(out)
    }

    fn t3_insert(&self, f: &t3::Found, entries: Vec<t3::Entry>) -> Result<T3Imported> {
        let db = self.db.lock().unwrap();
        if let Some(thread) = Self::t3_imported(&db, &f.id)? {
            let t = load(&db, &thread)?;
            return Ok(T3Imported {
                t3_thread_id: f.id.clone(),
                resumable: t.provider_session.is_some(),
                thread_id: thread,
                already_imported: true,
            });
        }
        if !Path::new(&f.cwd).is_dir() {
            bail!("directory of T3 thread {} is gone: {}", f.id, f.cwd);
        }
        let t = Thread {
            id: uuid::Uuid::new_v4().to_string(),
            project: f.project_root.clone(),
            provider: Self::provider(
                if f.driver == "grok" {
                    ProviderChoice::Grok
                } else {
                    ProviderChoice::Claude
                },
                None,
            )?,
            cwd: f.cwd.clone(),
            state: State::Idle,
            provider_session: f.resume_id().map(String::from),
            role: Role::Plain,
            worktree: None,
            imported_from: Some(Box::new(ImportedFrom {
                source: "t3".into(),
                t3_thread_id: f.id.clone(),
                title: f.title.clone(),
            })),
            title: title_of(&f.title),
            model: None,
            updated_at: 0,
            archived_at: None,
            created_by: None,
            agents_running: 0,
        };
        let resumable = t.provider_session.is_some();
        // Dated like the conversation, so the thread list shows when it was last active, not when
        // it was imported.
        let last = entries.iter().map(|e| e.ts).max().unwrap_or_else(now_ms);
        let tx = db.unchecked_transaction()?;
        save(&db, &t)?;
        db.execute(
            "INSERT INTO t3_imports (thread, t3_thread_id, seed) VALUES (?1, ?2, ?3)",
            params![t.id, f.id, !resumable],
        )?;
        for e in entries {
            self.append_at(&db, &t.id, e.kind, e.payload, e.ts)?;
        }
        let how = if resumable {
            "the agent session will be resumed"
        } else {
            "the agent session cannot be resumed; the first message will carry the history as context"
        };
        self.append_at(
            &db,
            &t.id,
            EventKind::Info,
            json!({"message": format!("imported from T3 Code \"{}\" ({} messages); {how}", f.title, f.messages)}),
            last,
        )?;
        tx.commit()?;
        let _ = self.changes.send(Thread {
            updated_at: last,
            ..t.clone()
        });
        Ok(T3Imported {
            t3_thread_id: f.id.clone(),
            thread_id: t.id,
            resumable,
            already_imported: false,
        })
    }

    // ---- Orchestrate ------------------------------------------------------------------------

    /// The MCP server an agent gets: `rip mcp` bound to its thread. A coordinator gets all the
    /// orchestrator tools and nothing else (the `bool` asks for strict config); a plain thread gets
    /// the thread tools (create, send, read, list) and `reload` (in the ripperdoc repository),
    /// next to whatever MCP servers the user has. Workers get none.
    pub fn mcp_server(&self, t: &Thread) -> Option<(String, Vec<String>, bool)> {
        let coordinator = match t.role {
            Role::Coordinator { .. } => true,
            Role::Plain => false,
            Role::Worker { .. } => return None,
        };
        let mut args = ["mcp", "--thread", &t.id, "--socket"]
            .map(String::from)
            .to_vec();
        args.push(rip_proto::socket_path().display().to_string());
        if !coordinator {
            args.push("--plain".into());
        }
        Some((self.rip_bin.display().to_string(), args, coordinator))
    }

    /// A claude thread made without a mode starts in the one new threads get (`permission_mode`
    /// of the config, else `auto`), as one made in the TUI does; never above its creator's, which
    /// could not hand it on (`no_escalation`). An ACP agent has no such mode and keeps its own.
    fn with_default_mode(&self, mut p: Provider, parent: Option<&Provider>) -> Provider {
        if let Provider::Claude {
            permission_mode: mode @ None,
            ..
        } = &mut p
        {
            let m = rip_proto::config_value(&self.home, "permission_mode")
                .filter(|m| valid_mode(m))
                .unwrap_or_else(|| rip_proto::DEFAULT_MODE.into());
            let rank = Provider::Claude {
                permission_mode: Some(m.clone()),
                model: None,
                effort: None,
            }
            .mode_rank();
            if parent.is_none_or(|par| rank <= par.mode_rank()) {
                *mode = Some(m);
            }
        }
        p
    }

    /// The provider of a coordinator or worker thread. `permission_mode` is argv for `claude`,
    /// and `delegate` is reachable from agents (MCP), so it is a word, never a flag.
    fn provider(choice: ProviderChoice, permission_mode: Option<String>) -> Result<Provider> {
        if permission_mode.as_deref().is_some_and(|m| !valid_mode(m)) {
            bail!("invalid permission mode");
        }
        Ok(match choice {
            ProviderChoice::Claude => Provider::Claude {
                permission_mode,
                model: None,
                effort: None,
            },
            ProviderChoice::Grok => Provider::Acp {
                command: ["grok", "agent", "stdio"].map(String::from).to_vec(),
            },
        })
    }

    /// `rip orch coordinator`: a thread that runs the program. One per program.
    pub async fn coordinator(self: &Arc<Self>, p: CoordinatorParams) -> Result<Thread> {
        if !Path::new(&p.cwd).is_dir() {
            bail!("cwd is not a directory: {}", p.cwd);
        }
        let program = orch::slug(&p.program)?;
        let t = Thread {
            id: uuid::Uuid::new_v4().to_string(),
            project: p.cwd.clone(),
            provider: self.with_default_mode(Self::provider(p.provider, p.permission_mode)?, None),
            cwd: p.cwd,
            state: State::Idle,
            provider_session: None,
            role: Role::Coordinator {
                program: program.clone(),
            },
            worktree: None,
            imported_from: None,
            title: None,
            model: None,
            updated_at: 0,
            archived_at: None,
            created_by: None,
            agents_running: 0,
        };
        let prompt = {
            let db = self.db.lock().unwrap();
            orch::run(&db, &program, Op::Init)?;
            if let Some(c) = db.query_row(
                "SELECT coordinator FROM programs WHERE slug = ?1",
                [&program],
                |r| r.get::<_, Option<String>>(0),
            )? {
                return Err(orch::user(format!(
                    "program {program} already has coordinator thread {c}"
                )));
            }
            self.insert(&db, &t)?;
            db.execute(
                "UPDATE programs SET coordinator = ?2 WHERE slug = ?1",
                params![program, t.id],
            )?;
            orch::render_coordinator_prompt(&program, &orch::standing(&db, &program)?, &p.prompt)
        };
        self.send(&t.id, prompt, vec![], SendMode::Auto).await?;
        self.thread(&t.id)
    }

    /// The `orch` RPC: one bookkeeping op for a program, named directly or through the
    /// coordinator thread whose MCP server asks.
    pub async fn orch(self: &Arc<Self>, c: OrchCall) -> Result<Value> {
        let (program, coordinator) = {
            let db = self.db.lock().unwrap();
            match (&c.program, &c.thread) {
                (_, Some(id)) => match load(&db, id)?.role {
                    Role::Coordinator { program } => (program, Some(id.clone())),
                    _ => return Err(orch::user(format!("thread {id} is not a coordinator"))),
                },
                (Some(p), None) => {
                    let coord = db
                        .query_row(
                            "SELECT coordinator FROM programs WHERE slug = ?1",
                            [p],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()?
                        .flatten();
                    // A name becomes a directory of ripd's home: check it where a program is made
                    // (programs already there keep working under the names they have).
                    if matches!(c.op, Op::Init) {
                        orch::slug(p)?;
                    }
                    (p.clone(), coord)
                }
                (None, None) => return Err(orch::user("orch needs a program or a thread")),
            }
        };
        match c.op {
            Op::Delegate(d) => {
                let coord = coordinator.ok_or_else(|| {
                    orch::user(format!("program {program} has no coordinator thread"))
                })?;
                Ok(serde_json::to_value(
                    self.delegate(&coord, &program, d).await?,
                )?)
            }
            op => orch::run(&self.db.lock().unwrap(), &program, op),
        }
    }

    /// Unit + worker thread + first turn, in that order, so a worker that finishes instantly
    /// already has its unit. A brief missing any required field spawns nothing.
    async fn delegate(
        self: &Arc<Self>,
        coord: &str,
        program: &str,
        mut d: DelegateParams,
    ) -> Result<Delegated> {
        let missing = d.brief.missing();
        if !missing.is_empty() {
            return Err(orch::user(format!(
                "brief is missing required field(s): {}; nothing was spawned",
                missing.join(", ")
            )));
        }
        let coordinator = self.thread(coord)?;
        Self::provider(d.provider, d.permission_mode.clone())
            .and_then(|worker| no_escalation(&coordinator.provider, &worker))
            .map_err(|e| orch::user(format!("{e:#}")))?;
        let cwd = match d.cwd {
            Some(c) => c,
            None => coordinator.cwd,
        };
        if !Path::new(&cwd).is_dir() {
            return Err(orch::user(format!("cwd is not a directory: {cwd}")));
        }
        // Rules are keyed by the coordinator's project, not by a cwd the coordinator picked.
        let project = coordinator.project.clone();
        // The unit is settled first so a refused delegation does not leave a worktree behind.
        let (cwd, worktree) = if d.worktree {
            let unit = {
                let db = self.db.lock().unwrap();
                orch::need(&db, program)?;
                let unit = orch::unit_id(&db, program, d.unit.take())?;
                if orch::units(&db, program)?.iter().any(|u| u.id == unit) {
                    return Err(orch::user(format!("unit {unit} already exists")));
                }
                unit
            };
            let (wt, cwd) = self
                .make_worktree(&cwd, &slugify(&format!("{program}-{unit}")), None, false)
                .await?;
            d.unit = Some(unit);
            (cwd, Some(wt))
        } else {
            (cwd, None)
        };
        let (t, prompt) = {
            let db = self.db.lock().unwrap();
            orch::need(&db, program)?;
            let unit = orch::unit_id(&db, program, d.unit)?;
            let track = orch::track(d.track)?;
            let prompt =
                orch::render_prompt(program, &unit, &d.brief, &orch::standing(&db, program)?);
            let dir = self.home.join("briefs").join(program);
            std::fs::create_dir_all(&dir)?;
            let brief_path = dir.join(format!("{unit}.md").replace('/', "_"));
            std::fs::write(&brief_path, &prompt)?;
            let t = Thread {
                id: uuid::Uuid::new_v4().to_string(),
                project,
                provider: self.with_default_mode(
                    Self::provider(d.provider, d.permission_mode)?,
                    Some(&coordinator.provider),
                ),
                cwd,
                state: State::Idle,
                provider_session: None,
                role: Role::Worker {
                    program: program.into(),
                    parent: coord.into(),
                    unit: unit.clone(),
                },
                worktree,
                imported_from: None,
                title: None,
                model: None,
                updated_at: 0,
                archived_at: None,
                created_by: None,
                agents_running: 0,
            };
            orch::unit_insert(
                &db,
                program,
                (
                    &unit,
                    &track,
                    "in-flight",
                    &brief_path.display().to_string(),
                ),
                Some(&t.id),
            )?;
            self.insert(&db, &t)?;
            (t, prompt)
        };
        let Role::Worker { unit, .. } = &t.role else {
            unreachable!()
        };
        let out = Delegated {
            unit: unit.clone(),
            thread: t.id.clone(),
        };
        self.send(&t.id, prompt, vec![], SendMode::Auto).await?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_thread_made_without_a_mode_gets_the_one_new_threads_get() {
        let dir = std::env::temp_dir().join(format!("ripd-newmode-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let claude = |m: Option<&str>| Provider::Claude {
            permission_mode: m.map(Into::into),
            model: None,
            effort: None,
        };
        let mode = |p: Provider| match p {
            Provider::Claude {
                permission_mode, ..
            } => permission_mode,
            Provider::Acp { .. } => unreachable!(),
        };
        // No config: auto. An explicit mode is never touched.
        assert_eq!(
            mode(hub.with_default_mode(claude(None), None)),
            Some("auto".into())
        );
        let made = |m, parent: Option<&Provider>| mode(hub.with_default_mode(claude(m), parent));
        assert_eq!(made(Some("plan"), None), Some("plan".into()));
        // The creator's own mode caps it (it could not hand on more): auto under acceptEdits or
        // default is left unset, as before; under auto or full-access it is auto.
        assert_eq!(made(None, Some(&claude(Some("auto")))), Some("auto".into()));
        assert_eq!(
            made(None, Some(&claude(Some("full-access")))),
            Some("auto".into())
        );
        assert_eq!(made(None, Some(&claude(Some("default")))), None);
        assert_eq!(made(None, Some(&claude(Some("acceptEdits")))), None);
        // The configured mode replaces auto, and nonsense in the file does not reach argv.
        std::fs::write(dir.join("config"), "permission_mode=acceptEdits\n").unwrap();
        assert_eq!(made(None, None), Some("acceptEdits".into()));
        std::fs::write(dir.join("config"), "permission_mode=--bad\n").unwrap();
        assert_eq!(made(None, None), Some("auto".into()));
        // An ACP agent keeps its fallback.
        let grok = Provider::Acp {
            command: vec!["grok".into(), "agent".into(), "stdio".into()],
        };
        assert_eq!(hub.with_default_mode(grok.clone(), None), grok);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_mode_answers_permissions_but_never_questions() {
        let claude = |m: Option<&str>| Provider::Claude {
            permission_mode: m.map(Into::into),
            model: None,
            effort: None,
        };
        let acp = |full: bool| Provider::Acp {
            command: ["grok", "agent"]
                .into_iter()
                .chain(full.then_some("--always-approve"))
                .map(Into::into)
                .collect(),
        };
        for tool in ["Bash", "Edit", "WebFetch", ""] {
            assert!(mode_allows(&claude(Some("full-access")), tool), "{tool}");
            assert!(mode_allows(&claude(Some("bypassPermissions")), tool));
            assert!(mode_allows(&acp(true), tool));
            for m in [None, Some("default"), Some("plan"), Some("auto")] {
                assert!(!mode_allows(&claude(m), tool), "{m:?} {tool}");
            }
            assert!(!mode_allows(&acp(false), tool));
        }
        for tool in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
            assert!(mode_allows(&claude(Some("acceptEdits")), tool));
        }
        assert!(!mode_allows(&claude(Some("acceptEdits")), "Bash"));
        for p in [
            claude(Some("full-access")),
            claude(Some("acceptEdits")),
            acp(true),
        ] {
            assert!(!mode_allows(&p, ask::TOOL));
            assert!(!mode_allows(&p, "ExitPlanMode"));
        }
    }

    #[test]
    fn a_waiting_thread_says_what_it_asks() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE events (thread TEXT, seq INTEGER, ts INTEGER, kind TEXT, payload TEXT)",
        )
        .unwrap();
        let put = |seq: i64, p: Value| {
            db.execute(
                "INSERT INTO events VALUES ('t', ?1, 0, 'approval_request', ?2)",
                params![seq, p.to_string()],
            )
            .unwrap();
        };
        assert_eq!(pending_what(&db, "t"), None);
        put(
            1,
            json!({"tool_call": {"title": "Bash", "rawInput": {"command": "cargo  test"}}}),
        );
        assert_eq!(
            pending_what(&db, "t").as_deref(),
            Some("Approve Bash: cargo test")
        );
        // The newest request counts; a question is told by its first word and its first question.
        put(
            2,
            json!({"questions": [{"question": "Which\nformat?"}, {"question": "And?"}],
                   "tool_call": {"title": "AskUserQuestion", "rawInput": {}}}),
        );
        assert_eq!(
            pending_what(&db, "t").as_deref(),
            Some("Question: Which format? (+1)")
        );
        assert_eq!(pending_what(&db, "other"), None);
    }

    #[test]
    fn base64_matches_rfc_4648() {
        for (raw, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(raw.as_bytes()), enc);
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn an_agent_title_is_a_few_plain_words() {
        for (out, want) in [
            ("\"Fix Login Redirect.\"\n", Some("Fix Login Redirect")),
            (
                "\n  **Tune the cache**  \nmore text",
                Some("Tune the cache"),
            ),
            ("{\"type\":\"result\"}", None),
            ("[1, 2]", None),
            ("", None),
            (
                "one two three four five six seven eight nine ten eleven",
                None,
            ),
        ] {
            assert_eq!(clean_title(out).as_deref(), want, "{out:?}");
        }
    }

    #[test]
    fn titles_are_one_short_line() {
        assert_eq!(title_of("  fix\n the   bug "), Some("fix the bug".into()));
        assert_eq!(title_of(" \n "), None);
        let t = title_of(&"x".repeat(100)).unwrap();
        assert_eq!(t.chars().count(), 60);
        assert!(t.ends_with('…'));
        assert_eq!(title_of(&"y".repeat(60)).unwrap().chars().count(), 60);
    }

    #[test]
    fn images_are_told_by_their_first_bytes() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff_image(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a"), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(sniff_image(b"just text"), None);
    }

    #[tokio::test]
    async fn always_allow_rules_are_saved_per_project_and_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("ripd-rules-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("ripd.db");
        let cmd = |c: &str| json!({ "command": c });
        {
            let hub = Hub::open(&db).unwrap();
            assert!(!hub.rule_allows("/p", "Bash", &cmd("cargo test")));
            let rule = rip_proto::rules::rule_for("Bash", &cmd("cargo test -p ripd"));
            hub.add_rule("/p", &rule).unwrap();
            // Saving it twice is harmless.
            hub.add_rule("/p", &rule).unwrap();
            assert!(hub.rule_allows("/p", "Bash", &cmd("cargo test --all")));
            assert!(!hub.rule_allows("/p", "Bash", &cmd("cargo test; rm x")));
            assert!(!hub.rule_allows("/p", "Bash", &cmd("cargo publish")));
            assert!(!hub.rule_allows("/other", "Bash", &cmd("cargo test")));
        }
        let hub = Hub::open(&db).unwrap();
        assert!(hub.rule_allows("/p", "Bash", &cmd("cargo test")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn saved_rules_can_be_listed_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("ripd-rules-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let cmd = |c: &str| json!({ "command": c });
        for (project, c) in [("/p", "cargo test"), ("/p", "ls -la"), ("/q", "cargo test")] {
            hub.add_rule(project, &rip_proto::rules::rule_for("Bash", &cmd(c)))
                .unwrap();
        }
        let list = hub.rules_list().unwrap();
        assert_eq!(list.len(), 3);
        assert!(list.iter().all(|r| r.id.len() == 8));
        // Forget one by the start of its id: only that project's rule goes, and it asks again.
        let gone = list.iter().find(|r| r.project == "/q").unwrap();
        assert!(hub.rule_allows("/q", "Bash", &cmd("cargo test")));
        assert_eq!(hub.rules_delete(&gone.id[..6]).unwrap(), *gone);
        assert!(!hub.rule_allows("/q", "Bash", &cmd("cargo test")));
        assert!(hub.rule_allows("/p", "Bash", &cmd("cargo test")));
        assert_eq!(hub.rules_list().unwrap().len(), 2);
        // Unknown, empty: refused, nothing is lost.
        assert!(hub.rules_delete("zzzz").is_err());
        assert!(hub.rules_delete("").is_err());
        assert_eq!(hub.rules_list().unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn typing_into_a_terminal_is_never_saved_as_always_allow() {
        let dir = std::env::temp_dir().join(format!("ripd-termrule-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        assert!(hub.add_rule("/p", rip_proto::term::SEND).is_err());
        hub.add_rule("/p", rip_proto::term::READ).unwrap();
        assert_eq!(hub.rules_list().unwrap().len(), 1);
        // The gate lets the tool through (it asks the user itself), and reads only what is reachable.
        let input = json!({"block": "block:foreign-1"});
        assert!(hub.terminal_allows("t-no-share", rip_proto::term::SEND, &input));
        assert!(!hub.terminal_allows("t-no-share", rip_proto::term::READ, &input));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
