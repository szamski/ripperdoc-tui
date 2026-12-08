//! What the thread card of the TUI asks ripd for: the git state of the thread's directory
//! (`thread.git`) and, for a background subagent, the new lines of its transcript (`agent.tail`).

use crate::ThreadId;
use serde::{Deserialize, Serialize};

/// `thread.git`: the directory of the thread. `branch` is `None` outside a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitInfo {
    pub branch: Option<String>,
    /// Lines added and removed since `HEAD` (staged, unstaged and untracked files).
    pub added: u64,
    pub removed: u64,
}

/// `agent.tail`: `path` is the `output_file` one of the thread's own tool results named.
/// `offset` is where the last answer ended; without it the answer starts at the beginning of the
/// file (the end of one too big to read whole).
#[derive(Debug, Serialize, Deserialize)]
pub struct AgentParams {
    pub thread: ThreadId,
    pub path: String,
    #[serde(default)]
    pub offset: Option<u64>,
}

/// A line of what a subagent did. `kind`: `prompt`, `text`, `thinking`, `tool` (`name`, `text` its
/// argument, `input` the whole input), `result` or `error` (`text` what came back).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLine {
    pub kind: String,
    #[serde(default)]
    pub name: String,
    pub text: String,
    /// The input of a `tool` (strings cut at what a line keeps); `null` from an older ripd.
    #[serde(default)]
    pub input: serde_json::Value,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AgentTail {
    pub lines: Vec<AgentLine>,
    /// Where this answer ended: the `offset` of the next ask.
    pub offset: u64,
    /// The answer starts where the file does not (a big file is read from its end) or the file
    /// was cut short since the last ask: the client's lines are replaced, not added to.
    pub fresh: bool,
    /// Earlier work was left out of a `fresh` answer.
    pub skipped: bool,
    /// The size of the file at this answer: more than `offset` says the answer was cut at what one
    /// answer holds, and the next ask has the rest.
    #[serde(default)]
    pub len: u64,
}
