//! Domain types and JSON-RPC 2.0 messages shared by `ripd` and `rip`.

pub mod ask;
pub mod hosts;
pub mod notify;
pub mod orch;
pub mod panel;
pub mod routine;
pub mod rules;
pub mod term;
pub mod usage;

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
    /// `claude -p` over stream-json. `permission_mode` is passed as `--permission-mode`
    /// (`full-access` as `bypassPermissions`); `model` and `effort` as `--model` and `--effort`.
    Claude {
        permission_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    /// Any Agent Client Protocol agent started as `command` (speaks JSON-RPC on stdio). A
    /// `--always-approve` in it is the agent's own `full-access`.
    Acp { command: Vec<String> },
}

/// The permission mode that lets the agent do anything without asking.
pub const FULL_ACCESS: &str = "full-access";
/// The mode of a new thread made without one, until the config key `permission_mode` says otherwise.
pub const DEFAULT_MODE: &str = "auto";
/// What `--model` offers besides the CLI's own default, as `(id, label)` grouped by family: the
/// alias (`opus` is whatever the CLI says is latest) and the concrete versions the CLI accepts as
/// full ids (checked in claude 2.1.339). Any other full model name works too.
pub const CLAUDE_MODELS: [(&str, &str); 14] = [
    ("opus", "Opus (latest)"),
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-opus-5", "Opus 5"),
    ("claude-opus-4-8", "Opus 4.8"),
    ("sonnet", "Sonnet (latest)"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-sonnet-5", "Sonnet 5"),
    ("claude-sonnet-4-6", "Sonnet 4.6"),
    ("haiku", "Haiku (latest)"),
    ("claude-haiku-5-5", "Haiku 5.5"),
    ("claude-haiku-4-5", "Haiku 4.5"),
    ("fable", "Fable (latest)"),
    ("claude-fable-5-2", "Fable 5.2"),
    ("claude-fable-5-1", "Fable 5.1"),
];

/// The label of a model id (`claude-opus-5-5` is `Opus 5.5`); an id not in the list stands for itself.
pub fn claude_model_label(id: &str) -> &str {
    CLAUDE_MODELS
        .iter()
        .find(|(i, _)| *i == id)
        .map_or(id, |(_, l)| l)
}
/// `claude --effort` levels.
pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

impl Provider {
    /// The agent never asks (Claude: `bypassPermissions`; ACP: started with `--always-approve`).
    pub fn full_access(&self) -> bool {
        match self {
            Provider::Claude {
                permission_mode, ..
            } => matches!(
                permission_mode.as_deref(),
                Some(FULL_ACCESS | "bypassPermissions")
            ),
            Provider::Acp { command } => command.iter().any(|a| a == "--always-approve"),
        }
    }

    /// How much the agent may do without asking: plan < default < acceptEdits < auto <
    /// full-access. A mode this does not know counts as full access, so only a thread that has
    /// that can hand it on.
    pub fn mode_rank(&self) -> u8 {
        match self {
            Provider::Claude {
                permission_mode, ..
            } => match permission_mode.as_deref() {
                Some("plan" | "dontAsk") => 0,
                None | Some("default") => 1,
                Some("acceptEdits") => 2,
                Some("auto") => 3,
                Some(_) => 4,
            },
            Provider::Acp { .. } if self.full_access() => 4,
            Provider::Acp { .. } => 1,
        }
    }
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

/// A git worktree ripd created for a thread (`git worktree add -b <branch> <path>`). It holds the
/// thread's work, so it goes only when clean: on delete, or by ripd's hourly sweep once its branch
/// is merged or the thread idle for `worktree_ttl_days` (see `hub/sweep.rs`).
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
    /// Unix milliseconds when the thread was archived (by the user, or by ripd after
    /// `auto_archive_days` of quiet); `None` while it is in the main list. Archived threads keep
    /// everything and are restored by `thread.unarchive` or by the next message sent to them.
    #[serde(default)]
    pub archived_at: Option<i64>,
    /// The thread whose agent created this one through its MCP tools (`thread_create`); the
    /// chain of these is at most `MAX_SPAWN_DEPTH` long.
    #[serde(default)]
    pub created_by: Option<ThreadId>,
    /// How many subagents of the thread (Claude's `Agent` tool) were started and have not ended.
    /// A background one outlives the turn that launched it, so an `Idle` thread with a count
    /// above 0 is still waiting for them. Runtime state: ripd resets it at boot, ACP threads
    /// leave it 0, and a peer that does not send it reads as 0.
    #[serde(default)]
    pub agents_running: u32,
}

/// An `AgentText` ripd stores now is a whole message (`"whole": true`), so the one after it is
/// another message. Old threads stored one per streamed chunk, and those chunks run together.
pub fn is_whole(payload: &Value) -> bool {
    payload["whole"] == true
}

/// How many agent-created threads may hang below one another (a thread made by a person is depth 0).
pub const MAX_SPAWN_DEPTH: usize = 3;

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
    /// `thinking`, `writing`, `tool`, `approval`, `compacting` (the agent is summarising the
    /// conversation) or `retrying` (an API call failed and is tried again).
    pub status: String,
    /// For `tool`: the tool and a short hint, e.g. `Bash: cargo test`. For `retrying`: `attempt 2/10
    /// · rate_limit · in 4s`. For `approval`: what is asked, `Approve Bash: cargo test` or
    /// `Question: <the first question>` (an AskUserQuestion), for a client that cannot read the
    /// events (`rip watch`).
    #[serde(default)]
    pub detail: Option<String>,
    /// Unix milliseconds the turn started.
    pub since: i64,
    /// Unix milliseconds on ripd's clock when this was sent, so a client with another clock can
    /// still tell how long the turn has run (`now - since`).
    pub now: i64,
}

/// Range of the energy, carbon and water the output tokens of a thread cost (EcoLogits method; the
/// architectures of the models are estimates, hence min..max). Watt-hours, grams CO2eq, millilitres.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Eco {
    pub wh_min: f64,
    pub wh_max: f64,
    pub gco2_min: f64,
    pub gco2_max: f64,
    pub ml_min: f64,
    pub ml_max: f64,
}

impl Eco {
    pub fn add(&mut self, o: &Eco) {
        self.wh_min += o.wh_min;
        self.wh_max += o.wh_max;
        self.gco2_min += o.gco2_min;
        self.gco2_max += o.gco2_max;
        self.ml_min += o.ml_min;
        self.ml_max += o.ml_max;
    }
}

/// What a thread has used, summed over its turns (`usage` notification of `threads.subscribe` and
/// of `events.subscribe`: `{thread, usage}`; stored per thread). Tokens count what the agent
/// reports for the turns of this thread, `cache_read`/`cache_write` apart from `input`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// `claude`, or the name of the ACP agent's program (`grok`).
    pub provider: String,
    /// The model of the main agent, as it names it.
    #[serde(default)]
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// What the agent reports as the cost at list prices: for a subscription, an API equivalent,
    /// not a bill.
    pub cost_usd: f64,
    /// The context of the last call of the main agent (input, cache read and cache write tokens).
    pub context_used: u64,
    /// The model's context window, once the agent has said it (Claude: after the first turn).
    #[serde(default)]
    pub context_window: Option<u64>,
    /// `None` for a model the method has no estimate for.
    #[serde(default)]
    pub eco: Option<Eco>,
}

/// One rate-limit window of a provider (`limits` notification of `threads.subscribe`:
/// `{limits: [Limit]}`, all windows that have not ended, replaced whole on each change).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    /// `claude`.
    pub provider: String,
    /// `five_hour`, `seven_day`, ...
    pub window: String,
    /// 0..100.
    pub used_pct: f64,
    /// Unix seconds.
    pub resets_at: i64,
    /// `allowed`, `allowed_warning` or `rejected`, as the provider says.
    pub status: String,
    /// Extra usage (beyond the plan) is being used.
    pub overage: bool,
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
    /// The thread whose agent asks for this one (the MCP `thread_create` tool); refused beyond
    /// `MAX_SPAWN_DEPTH`. `remote:N` instead: an agent on another machine asks, and the new thread
    /// is N deep in its chain (see `rip host`, `docs/hosts.md`).
    #[serde(default)]
    pub parent: Option<ThreadId>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct WorktreeSpec {
    #[serde(default)]
    pub name: Option<String>,
    /// Branch, tag or commit the worktree starts from; none = `HEAD` of the repo of `cwd`.
    #[serde(default)]
    pub base: Option<String>,
    /// `git fetch origin` first and start from `origin/<base>` (`base` may already say `origin/`).
    #[serde(default)]
    pub from_origin: bool,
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
    /// The thread whose agent sends this (the MCP `thread_send` tool): the text is headed with
    /// who wrote it, and a thread cannot send to itself.
    #[serde(default)]
    pub from: Option<ThreadId>,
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
    /// Send it into the turn in flight now (stored as a `user_msg` with `steer: true`): Claude takes
    /// it after the tool calls it is running, ACP agents get the turn cancelled first.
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

/// `thread.create` and `thread.send` also take `rex`, read apart from their own params: the
/// `REX_BLOCK` (`block:<id>`) of the Rex pane a client on the same machine runs in. The agent's
/// `rx` opens its windows in that pane's session. Clients never send it to a remote ripd.
#[derive(Debug, Default, Deserialize)]
pub struct RexParam {
    #[serde(default)]
    pub rex: Option<String>,
}

/// `thread.delete`. `force` also deletes the git-ignored files of the thread's worktree (target/,
/// node_modules/ ...), which ripd otherwise reports with `CODE_NEEDS_FORCE` and leaves alone.
#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteParams {
    pub thread: ThreadId,
    #[serde(default)]
    pub force: bool,
}

/// JSON-RPC error code of a `thread.delete` that only needs `force` (its message names what goes).
pub const CODE_NEEDS_FORCE: i64 = -32011;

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
/// the CLI's own default). An ACP agent takes `default` and `full-access` only.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigureParams {
    pub thread: ThreadId,
    pub permission_mode: Option<String>,
}

/// `thread.switch`: the idle thread continues with this agent, model and effort from its next
/// turn on. The same provider keeps its session (`--resume`); another one starts a new session
/// whose first message carries the conversation. `model` and `effort` are Claude's (`None` = the
/// CLI's default); `permission_mode` is the mode a thread switching to Claude from another agent
/// gets, unless it was in full access.
#[derive(Debug, Serialize, Deserialize)]
pub struct SwitchParams {
    pub thread: ThreadId,
    pub provider: orch::ProviderChoice,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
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
    /// Allow only (claude): also save [`rules::rule_for`] the request for the thread's project, so
    /// later requests it covers are allowed without asking.
    #[serde(default)]
    pub always: bool,
    /// Deny only (claude): why, so the agent can adapt.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `approval.answer`: the answers to a pending `AskUserQuestion` request (an `approval_request`
/// event with `questions`); declining to answer is `approval.respond` with `deny`.
#[derive(Debug, Serialize, Deserialize)]
pub struct AnswerParams {
    pub thread: ThreadId,
    pub request_id: String,
    /// One entry per question, in order: the labels chosen (several only for a multi-select) or
    /// the text typed for "Other". See [`ask::answer_input`].
    pub answers: Vec<Vec<String>>,
}

/// `t3.list`: threads of the T3 Code project whose directory is `cwd` or contains it; with
/// `all_projects`, of every project (and the ones without a project), wherever `cwd` is.
#[derive(Debug, Serialize, Deserialize)]
pub struct T3ListParams {
    pub cwd: String,
    #[serde(default)]
    pub all_projects: bool,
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

/// `t3.import`: each id must be one `t3.list` returns for `cwd` (and `all_projects`); importing a
/// thread twice returns the first import.
#[derive(Debug, Serialize, Deserialize)]
pub struct T3ImportParams {
    pub cwd: String,
    #[serde(default)]
    pub all_projects: bool,
    pub t3_thread_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3Imported {
    pub t3_thread_id: String,
    pub thread_id: ThreadId,
    pub resumable: bool,
    pub already_imported: bool,
}

/// `search`: full-text search over the user and agent messages of all threads, best thread first.
#[derive(Debug, Serialize, Deserialize)]
pub struct SearchParams {
    pub query: String,
    /// Only threads whose cwd or project is this directory or inside it.
    #[serde(default)]
    pub cwd: Option<String>,
    /// At most this many threads (default 20, at most 200).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// One thread's best match. `snippet` wraps the matched words in `«` and `»`; `score` is higher
/// for a better match; `seq` and `role` (`user` or `agent`) locate the message in the thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub thread_id: ThreadId,
    pub title: Option<String>,
    pub cwd: String,
    pub snippet: String,
    pub ts: i64,
    pub score: f64,
    pub seq: u64,
    pub role: String,
}

/// `snapshots.diff`; `turn` is the 1-based number of a user message of the thread, or 0 for
/// everything the thread changed since its first snapshot (up to the end of its last turn).
#[derive(Debug, Serialize, Deserialize)]
pub struct SnapshotTurnParams {
    pub thread: ThreadId,
    pub turn: u64,
}

/// `snapshots.restore`: the files go back to how they were before `turn`, or to `tree` (the
/// `safety` of an earlier restore, which undoes it); exactly one of them.
#[derive(Debug, Serialize, Deserialize)]
pub struct SnapshotRestoreParams {
    pub thread: ThreadId,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub tree: Option<String>,
    /// Overwrite files that were changed outside the agent since its last turn.
    #[serde(default)]
    pub force: bool,
}

/// One entry of `snapshots.list`. A `turn` entry has the working tree (a git tree id) before the
/// turn and, once it ended, after it; a `restore` entry has the state before the restore (what
/// `snapshots.restore {tree}` takes to undo it) and the state it restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub id: u64,
    /// `turn` or `restore`.
    pub kind: String,
    pub turn: Option<u64>,
    pub before: String,
    pub after: Option<String>,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotFile {
    pub path: String,
    /// `A`dded, `M`odified or `D`eleted by the turn.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDiff {
    pub turn: u64,
    pub files: Vec<SnapshotFile>,
    /// Unified diff of all of them (cut at 1 MiB, then `truncated`).
    pub diff: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRestored {
    pub restored: bool,
    /// Files changed outside the agent that the restore would have overwritten; when not empty
    /// and not `force`d nothing was touched.
    pub conflicts: Vec<String>,
    /// Files the restore changed.
    pub files: Vec<SnapshotFile>,
    /// The state just before the restore, to undo it with `snapshots.restore {tree}`.
    pub safety: String,
    /// Paths a restore cannot put back: nested git repositories (their content is not part of a
    /// snapshot). Without `force`, a deleted one stops the restore.
    #[serde(default)]
    pub skipped: Vec<String>,
    /// What the restore did not cover, in words (nested repositories, git-ignored and big files).
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// `thread.fork`: a new thread that starts from this thread's conversation up to the end of
/// `turn` (all of it by default), in a new git worktree when `worktree`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ForkParams {
    pub thread: ThreadId,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub worktree: bool,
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
pub const CONFIG_KEYS: [(&str, &str, &[&str]); 7] = [
    ("auto_title", "on", &["on", "off"]),
    // Snapshots of the working tree around each turn (`snapshots.*`, undo).
    ("snapshots", "on", &["on", "off"]),
    // Electricity mix of the eco estimate: the provider's own (any unknown name), or an average.
    ("eco_mix", "auto", &["auto", "USA", "WOR", "POL"]),
    // Days an idle, finished thread stays in the main list before ripd archives it; 0 = never.
    (
        "auto_archive_days",
        "7",
        &["0", "1", "3", "7", "14", "30", "90"],
    ),
    // A turn that failed on a usage limit gets "Continue where you left off." at the reset.
    ("auto_resume", "on", &["on", "off"]),
    // ripd removes the clean worktree of a thread once its branch is merged, or the thread has
    // been idle this many days; 0 = never remove one by itself.
    ("worktree_ttl_days", "8", &["0", "3", "8", "14", "30"]),
    // ripd makes its agents run shell commands through `~/.agents/bin/rx` (a Claude PreToolUse
    // hook, an instruction to ACP agents); takes effect for agent processes started afterwards.
    ("rx_wrap", "on", &["on", "off"]),
];

/// Whether the user's `rx` wrapper (`~/.agents/bin/rx`, the path `rules` looks through) is there
/// and executable.
pub fn rx_installed() -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".agents/bin/rx"))
        .and_then(|p| p.metadata().ok())
        .is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `s` as one POSIX shell word: single-quoted, a quote inside written as `'\''`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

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

/// Bearer token for `POST /hook/<routine>` only (`rip token --hook`): it is handed to webhook
/// senders (CI, T3), so it must not open the WebSocket/RPC listener the `token` file guards.
pub fn hook_token_path() -> PathBuf {
    home_dir().join("hook_token")
}

/// The running binary's path on disk. Linux names a binary replaced under a running process
/// (`cargo install`, `rip reload`) `PATH (deleted)`, which is no file: the new binary is at `PATH`.
pub fn exe_on_disk() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(undeleted)
}

fn undeleted(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => p,
    }
}

#[cfg(test)]
mod exe_tests {
    use super::*;

    #[test]
    fn a_replaced_binary_is_found_at_its_path_without_the_deleted_mark() {
        assert_eq!(
            undeleted("/h/.cargo/bin/ripd (deleted)".into()),
            PathBuf::from("/h/.cargo/bin/ripd")
        );
        assert_eq!(
            undeleted("/usr/bin/rip".into()),
            PathBuf::from("/usr/bin/rip")
        );
    }
}
