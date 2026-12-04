//! Domain types and JSON-RPC 2.0 messages shared by `ripd` and `rip`.

pub mod orch;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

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

pub fn socket_path() -> PathBuf {
    home_dir().join("ripd.sock")
}

/// Bearer token for the WebSocket listener (created by `ripd --ws`, printed by `rip token`).
pub fn token_path() -> PathBuf {
    home_dir().join("token")
}
