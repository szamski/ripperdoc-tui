//! Domain types and JSON-RPC 2.0 messages shared by `ripd` and `rip`.

pub mod orch;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub type ThreadId = String;

/// Implicit for now: a thread's `project` is the root path it was started in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// `claude -p` over stream-json. `permission_mode` is passed as `--permission-mode`.
    Claude { permission_mode: Option<String> },
    /// Any Agent Client Protocol agent started as `command` (speaks JSON-RPC on stdio).
    Acp { command: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Idle,
    Running,
    AwaitingApproval,
    Failed,
}

/// Place of a thread in an Orchestrate program. Workers hang under the coordinator that
/// delegated them; a plain thread is not part of any program.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Plain,
    Coordinator {
        program: String,
    },
    Worker {
        program: String,
        parent: ThreadId,
        unit: String,
    },
}

/// A git worktree ripd created for a thread (`git worktree add -b <branch> <path>`).
/// Nothing removes it automatically: it holds the thread's work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub path: String,
    pub branch: String,
    /// Top level of the repository it was created from.
    pub repo: String,
}

/// Where an imported thread came from. `title` is the label shown in the thread list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedFrom {
    /// Always `"t3"` for now.
    pub source: String,
    pub t3_thread_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project: String,
    pub provider: Provider,
    pub cwd: String,
    pub state: State,
    pub provider_session: Option<String>,
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub worktree: Option<Worktree>,
    #[serde(default)]
    /// Boxed so a `Thread` stays small enough to travel in the TUI's message enum.
    pub imported_from: Option<Box<ImportedFrom>>,
    /// Set by ripd: the first prompt of a plain thread (max 60 characters), or the T3 title.
    #[serde(default)]
    pub title: Option<String>,
    /// The model the agent reported when it last started (Claude: `system/init`, ACP: the
    /// `models.currentModelId` of `session/new`), as the agent names it.
    #[serde(default)]
    pub model: Option<String>,
    /// Unix milliseconds of the thread's last event; ripd fills it in whenever it reads the thread.
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    UserMsg,
    AgentText,
    ToolCall,
    ToolResult,
    ApprovalRequest,
    StateChanged,
    Error,
    /// Neutral notice from ripd itself, e.g. an agent that cannot resume its session.
    Info,
    /// A subagent changed state: `{id, status: running|completed|failed|stopped, description,
    /// background, duration_ms?}`. `id` is the `id` of the parent's `ToolCall` that started it
    /// (Claude: the `Agent` call) or the agent's own subagent id (ACP). The tool calls a subagent
    /// makes are `ToolCall`/`ToolResult` events whose `parent` is that id.
    Task,
}

/// What a running thread is doing right now. Never stored: ripd keeps it in memory for threads in
/// `Running`/`AwaitingApproval` and tells clients with `activity` notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    /// `thinking`, `writing`, `tool` or `approval`.
    pub status: String,
    /// For `tool`: the tool and a short hint, e.g. `Bash: cargo test`.
    #[serde(default)]
    pub detail: Option<String>,
    /// Unix milliseconds the turn started.
    pub since: i64,
    /// Unix milliseconds on ripd's clock when this was sent, so a client with another clock can
    /// still tell how long the turn has run (`now - since`).
    pub now: i64,
}

/// Append-only; `seq` starts at 1 and is gap-free per thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub thread: ThreadId,
    pub seq: u64,
    /// Unix milliseconds.
    pub ts: i64,
    pub kind: EventKind,
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
}

/// Approval requests still waiting for an answer, oldest first. The log records no answers, so
/// this is what follows the last state change away from `awaiting_approval`: answering the last
/// request, a finished turn and a ripd restart (Error + Failed) all end with such a change.
pub fn pending_approvals(events: &[Event]) -> Vec<&Event> {
    let mut out: Vec<&Event> = events
        .iter()
        .rev()
        .take_while(|e| {
            e.kind != EventKind::StateChanged || e.payload["state"] == "awaiting_approval"
        })
        .filter(|e| e.kind == EventKind::ApprovalRequest)
        .collect();
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(seq: u64, kind: EventKind, payload: Value) -> Event {
        Event {
            thread: "t".into(),
            seq,
            ts: 0,
            kind,
            payload,
        }
    }

    #[test]
    fn pending_approvals_end_at_the_last_state_change() {
        use EventKind::*;
        let st = |seq, s| ev(seq, StateChanged, json!({ "state": s }));
        let req = |seq, id| ev(seq, ApprovalRequest, json!({ "request_id": id }));
        let ids = |evs: &[Event]| -> Vec<String> {
            pending_approvals(evs)
                .iter()
                .map(|e| e.payload["request_id"].as_str().unwrap().into())
                .collect()
        };
        let mut log = vec![st(1, "running"), req(2, "a"), st(3, "awaiting_approval")];
        log.push(req(4, "b"));
        assert_eq!(ids(&log), ["a", "b"]);
        // Both answered: the thread went back to running.
        log.push(st(5, "running"));
        assert!(ids(&log).is_empty());
        // After a restart a request from the old process is stale, even when the id repeats.
        log.extend([req(6, "a"), st(7, "awaiting_approval")]);
        assert_eq!(ids(&log), ["a"]);
        log.extend([ev(8, Error, json!({})), st(9, "failed"), st(10, "running")]);
        log.extend([req(11, "a"), st(12, "awaiting_approval")]);
        assert_eq!(pending_approvals(&log)[0].seq, 11);
        assert_eq!(pending_approvals(&log).len(), 1);
    }
}

// ---- JSON-RPC 2.0 -------------------------------------------------------

/// One struct for requests, notifications and responses: ripd's own protocol and
/// the ACP stream both use it, and a message is told apart by which fields are set.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rpc {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl Rpc {
    pub fn request(id: impl Into<Value>, method: &str, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id: Some(id.into()),
            method: Some(method.into()),
            params: Some(params),
            ..Default::default()
        }
    }
    pub fn notification(method: &str, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            method: Some(method.into()),
            params: Some(params),
            ..Default::default()
        }
    }
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id: Some(id),
            result: Some(result),
            ..Default::default()
        }
    }
    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id: Some(id),
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
            ..Default::default()
        }
    }
}

// ---- ripd method params (JSON-RPC `params`) ----------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateParams {
    pub provider: Provider,
    pub cwd: String,
    pub prompt: Option<String>,
    /// Run the thread in a new git worktree; `Some("")`/`None` name means a short thread id.
    #[serde(default)]
    pub worktree: Option<WorktreeSpec>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct WorktreeSpec {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SendParams {
    pub thread: ThreadId,
    pub text: String,
    /// Files on the host of ripd; it copies them and decides their type from their first bytes.
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub mode: SendMode,
}

/// What `thread.send` does with a message for a thread that is in a turn.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendMode {
    /// Queue it when the thread is busy, else send it.
    #[default]
    Auto,
    /// Keep it in the thread's queue (delivered one by one after each turn); sent at once only
    /// when the thread is idle and nothing waits.
    Queue,
    /// Cut the turn in flight short and send it now (stored as a `user_msg` with `steer: true`).
    Steer,
}

/// A message waiting in a thread's queue (`queue.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub id: u64,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attached>,
}

/// A thread's queue as `queue.list` answers and the `queue` notification of `events.subscribe`
/// carries it. `paused`: an interrupt or a failed turn stopped the delivery until `queue.resume`
/// (or the next message the user sends).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueState {
    pub items: Vec<Queued>,
    pub paused: bool,
}

/// A slash command (or skill) the agent offers: `/name` in a message runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommand {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// What the argument looks like (`PATH`, `on|off`), when the agent says.
    #[serde(default)]
    pub hint: Option<String>,
    /// A skill (also invocable as `/name`), as opposed to a built-in or custom command.
    #[serde(default)]
    pub skill: bool,
}

/// What the agent of a thread said it can do: the `commands` notification of `events.subscribe`
/// (Claude: `system/init` + `system/commands_changed`, ACP: `available_commands_update`). Stored
/// per thread, so a reopened thread has it before the agent has started again. `mcp` are the
/// connected MCP servers (Claude only), for `@server:` mentions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommands {
    pub commands: Vec<AgentCommand>,
    #[serde(default)]
    pub mcp: Vec<String>,
}

/// `queue.remove`: one entry by `id`, `all` of them, or (neither) the last one.
#[derive(Debug, Serialize, Deserialize)]
pub struct QueueRemoveParams {
    pub thread: ThreadId,
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub all: bool,
}

/// `queue.list`, `queue.resume` and `thread.interrupt`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ThreadParams {
    pub thread: ThreadId,
}

/// A file sent with a message. `mime` is the client's guess and is not trusted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub path: String,
    #[serde(default)]
    pub mime: String,
}

/// An attachment as ripd stored it (a copy under `attachments/<thread>/`) and as the
/// `attachments` list of a `user_msg` payload carries it. `mime` is `image/*` only for a PNG,
/// JPEG, GIF or WebP that ripd recognised; anything else is `application/octet-stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attached {
    pub path: String,
    pub name: String,
    pub mime: String,
}

impl Attached {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }
}

/// `thread.configure`: the claude `--permission-mode` from the thread's next turn on (`None` =
/// the CLI's own default).
#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigureParams {
    pub thread: ThreadId,
    pub permission_mode: Option<String>,
}

/// `config.set`: one key of the daemon's config, which must be in [`CONFIG_KEYS`] with an allowed value.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigSetParams {
    pub key: String,
    pub value: String,
}

/// `daemon.reload`. Building is the client's business; ripd only restarts itself.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ReloadParams {
    /// Give up draining after this long (the reload is then reported as aborted); default: never.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// After the timeout restart anyway; the turns still running fail.
    #[serde(default)]
    pub force: bool,
}

/// What ripd tells its clients about a reload in progress (`daemon` notification on
/// `threads.subscribe`, and part of `daemon.status`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonState {
    /// New `thread.send`s are queued until the daemon has restarted.
    pub draining: bool,
    /// Turns (running or waiting for an approval) the drain still waits for.
    pub active_turns: u64,
    /// Why the last reload was aborted.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SubscribeParams {
    pub thread: ThreadId,
    /// Inclusive: replay starts at the event with this `seq`, then goes live.
    #[serde(default)]
    pub from_seq: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApprovalParams {
    pub thread: ThreadId,
    pub request_id: String,
    pub decision: Decision,
}

/// `t3.list`: threads of the T3 Code project whose directory is `cwd` or contains it.
#[derive(Debug, Serialize, Deserialize)]
pub struct T3ListParams {
    pub cwd: String,
}

/// One T3 Code thread as `t3.list` reports it (deleted ones and subagent threads are not listed).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3Thread {
    pub t3_thread_id: String,
    pub title: String,
    /// T3's driver name: `claudeAgent`, `grok`, `codex`, ...
    pub provider: String,
    /// ISO 8601 as T3 stores it.
    pub updated_at: String,
    pub message_count: u64,
    pub archived: bool,
    /// The ripd thread it was imported as, if it already was.
    pub imported_thread: Option<ThreadId>,
    /// An import would continue the agent's own session instead of starting a new one with the
    /// history as context.
    pub resumable: bool,
}

/// `t3.import`: each id must be one `t3.list` returns for `cwd`; importing a thread twice
/// returns the first import.
#[derive(Debug, Serialize, Deserialize)]
pub struct T3ImportParams {
    pub cwd: String,
    pub t3_thread_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3Imported {
    pub t3_thread_id: String,
    pub thread_id: ThreadId,
    pub resumable: bool,
    pub already_imported: bool,
}

// ---- paths ----------------------------------------------------------------------

/// `$RIPPERDOC_HOME`, else `$XDG_DATA_HOME/ripperdoc`, else `~/.local/share/ripperdoc`
/// (also on macOS, on purpose).
pub fn home_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("RIPPERDOC_HOME") {
        return p.into();
    }
    if let Some(p) = std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty()) {
        return PathBuf::from(p).join("ripperdoc");
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/ripperdoc")
}

/// `key=value` of `$RIPPERDOC_HOME/config` (other lines are skipped): the TUI keeps its choices
/// there and ripd reads its switches from it (`auto_title=off`).
pub fn config_value(home: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(home.join("config")).ok()?;
    text.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim().to_string())
}

/// The keys ripd reads from the config and lets a client change (`config.get` / `config.set`):
/// (key, default, allowed values). Everything else in the file belongs to the TUI.
pub const CONFIG_KEYS: [(&str, &str, &[&str]); 1] = [("auto_title", "on", &["on", "off"])];

/// Whether `config.set` may store `value` under `key`.
pub fn config_check(key: &str, value: &str) -> Result<(), String> {
    match CONFIG_KEYS.iter().find(|(k, ..)| *k == key) {
        None => Err(format!("unknown config key: {key}")),
        Some((_, _, ok)) if !ok.contains(&value) => Err(format!(
            "invalid value for {key}: expected {}",
            ok.join("|")
        )),
        Some(_) => Ok(()),
    }
}

/// Sets `key` in `$RIPPERDOC_HOME/config`, keeping every other line; the file is replaced whole, so
/// a reader never sees half of it.
pub fn write_config(home: &Path, key: &str, value: &str) -> std::io::Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = home.join("config");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key))
        .map(String::from)
        .collect();
    lines.push(format!("{key}={value}"));
    std::fs::create_dir_all(home)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, lines.join("\n") + "\n")?;
    std::fs::rename(tmp, path)
}

pub fn socket_path() -> PathBuf {
    home_dir().join("ripd.sock")
}

/// Bearer token for the WebSocket listener (created by `ripd --ws`, printed by `rip token`).
pub fn token_path() -> PathBuf {
    home_dir().join("token")
}
