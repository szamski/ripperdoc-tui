//! Subagents of a thread, read from its events. A subagent is an `Agent` tool call (Claude) or an
//! agent-announced subagent (ACP), a run of `task` events (`running`, then `completed`, `failed`
//! or `stopped`) and the tool calls it made, which carry `parent` = its id. Everything here is
//! derived from the stored events, so a reopened thread shows the same blocks.

use super::ui::{brief, flat};
use rip_proto::{Event, EventKind};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Status {
    Running,
    Done,
    Failed,
    Stopped,
}

/// A line of an expanded block: a tool call of the subagent, or the error one of them ended in.
pub(super) struct Child {
    pub text: String,
    pub failed: bool,
}

#[derive(Default)]
pub(super) struct Sub {
    pub desc: String,
    /// What the `task` events said last; they win over the parent's tool result, which for a
    /// background agent only says "launched".
    status: Option<Status>,
    /// `is_error` of the parent's tool result, for an agent that never sent `task` events.
    result: Option<bool>,
    start: Option<i64>,
    end: Option<i64>,
    millis: Option<i64>,
    hint_tools: usize,
    calls: usize,
    /// `seq` of the event that shows the block (the `Agent` call, else the first `task` event); 0
    /// for a subagent only its children told of.
    pub home: u64,
    pub children: Vec<Child>,
}

impl Sub {
    pub(super) fn status(&self) -> Status {
        self.status
            .or(self
                .result
                .map(|e| if e { Status::Failed } else { Status::Done }))
            .unwrap_or(Status::Running)
    }

    pub(super) fn tools(&self) -> usize {
        self.calls.max(self.hint_tools)
    }

    /// Seconds it has run, on ripd's clock `now` (unix ms) while it still does.
    pub(super) fn secs(&self, now: i64) -> u64 {
        let ms = match (self.millis, self.start, self.end) {
            (Some(ms), ..) => ms,
            (_, Some(s), Some(e)) => e - s,
            (_, Some(s), None) if self.status() == Status::Running => now - s,
            _ => 0,
        };
        ms.max(0) as u64 / 1000
    }
}

#[derive(Default)]
pub(super) struct Subs {
    pub by_id: HashMap<String, Sub>,
    /// Events that bear on the blocks: when this changes, cached lines of them are stale.
    pub events: usize,
    pub running: usize,
}

/// A call of the tool that starts a subagent.
pub(super) fn is_agent_call(p: &Value) -> bool {
    p["subagent"] == true || matches!(p["name"].as_str(), Some("Agent" | "Task"))
}

fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

pub(super) fn subs(evs: &[Event]) -> Subs {
    let mut out = Subs::default();
    for e in evs {
        let p = &e.payload;
        let id = p["id"].as_str().unwrap_or_default();
        match e.kind {
            EventKind::ToolCall => {
                if let Some(parent) = p["parent"].as_str() {
                    let s = out.by_id.entry(parent.into()).or_default();
                    s.calls += 1;
                    s.children.push(Child {
                        text: format!(
                            "{}  {}",
                            flat(&p["name"]),
                            brief(&p["input"]).replace('\n', " ")
                        ),
                        failed: false,
                    });
                    out.events += 1;
                }
                if is_agent_call(p) {
                    let s = out.by_id.entry(id.into()).or_default();
                    s.home = e.seq;
                    s.start.get_or_insert(e.ts);
                    if s.desc.is_empty() {
                        s.desc = ["description", "prompt"]
                            .iter()
                            .find_map(|k| p["input"][k].as_str().filter(|d| !d.trim().is_empty()))
                            .map(first_line)
                            .unwrap_or_else(|| "subagent".into());
                    }
                    out.events += 1;
                }
            }
            EventKind::ToolResult => {
                if let Some(parent) = p["parent"].as_str() {
                    if p["is_error"] == true {
                        let s = out.by_id.entry(parent.into()).or_default();
                        s.children.push(Child {
                            text: first_line(&flat(&p["content"])),
                            failed: true,
                        });
                    }
                    out.events += 1;
                } else if let Some(s) = out.by_id.get_mut(id) {
                    s.result = Some(p["is_error"] == true);
                    out.events += 1;
                }
            }
            EventKind::Task => {
                let s = out.by_id.entry(id.into()).or_default();
                if s.home == 0 {
                    s.home = e.seq;
                }
                if let Some(d) = p["description"].as_str().filter(|d| !d.is_empty()) {
                    s.desc = first_line(d);
                }
                let st = match p["status"].as_str() {
                    Some("running") => Status::Running,
                    Some("completed") => Status::Done,
                    Some("failed") => Status::Failed,
                    _ => Status::Stopped,
                };
                if st == Status::Running {
                    s.start.get_or_insert(e.ts);
                } else {
                    s.end = Some(e.ts);
                }
                s.status = Some(st);
                s.millis = p["duration_ms"].as_i64().or(s.millis);
                s.hint_tools = p["tools"].as_u64().map_or(s.hint_tools, |n| n as usize);
                out.events += 1;
            }
            _ => {}
        }
    }
    out.running = out
        .by_id
        .values()
        .filter(|s| s.home != 0 && s.status() == Status::Running)
        .count();
    out
}

/// `claude-opus-4-7` -> `opus-4.7`: no vendor prefix, no date or `[1m]` suffix, a version written
/// with a dash written with a dot. Anything else (an alias, a name this does not know) as it is.
pub(super) fn short_model(model: &str) -> String {
    let m = model.split('[').next().unwrap_or(model);
    let m = m.strip_prefix("claude-").unwrap_or(m);
    let mut parts: Vec<&str> = m.split('-').collect();
    if parts
        .last()
        .is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
    {
        parts.pop();
    }
    let ver = |s: &str| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit());
    let n = parts.len();
    if n >= 3 && ver(parts[n - 1]) && ver(parts[n - 2]) {
        format!(
            "{}-{}.{}",
            parts[..n - 2].join("-"),
            parts[n - 2],
            parts[n - 1]
        )
    } else {
        parts.join("-")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_get_short() {
        for (long, short) in [
            ("claude-opus-4-7", "opus-4.7"),
            ("claude-haiku-5-5", "haiku-5.5"),
            ("claude-sonnet-4-5-20250929", "sonnet-4.5"),
            ("claude-opus-4-7[1m]", "opus-4.7"),
            ("opus", "opus"),
            ("grok-4.7", "grok-4.7"),
            ("default", "default"),
        ] {
            assert_eq!(short_model(long), short, "{long}");
        }
    }
}
