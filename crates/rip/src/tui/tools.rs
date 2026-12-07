//! Subagents of a thread, read from its events. A subagent is an `Agent` tool call (Claude) or an
//! agent-announced subagent (ACP), a run of `task` events (`running`, then `completed`, `failed`
//! or `stopped`) and the tool calls it made, which carry `parent` = its id. Everything here is
//! derived from the stored events, so a reopened thread shows the same blocks.

use super::ui::{brief, flat};
use rip_proto::{Event, EventKind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Status {
    Running,
    Done,
    Failed,
    Stopped,
}

/// A line of an expanded block: a tool call of the subagent, or the error one of them ended in.
#[derive(Clone)]
pub(super) struct Child {
    pub text: String,
    pub failed: bool,
}

#[derive(Default, Clone)]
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
    /// The transcript of a background agent: the `output_file:` its tool result names. Its own
    /// work does not come through the stream, this file is where it is.
    pub output: Option<String>,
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
    /// Ids of `AskUserQuestion` calls: the question card and its row say it all, so neither the
    /// call (its input is raw JSON) nor its result is listed among the tools.
    pub asks: HashSet<String>,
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

/// The path after `output_file: ` in the text of a tool result.
fn output_file(text: &str) -> Option<String> {
    let rest = text.split_once("output_file: ")?.1;
    rest.split_whitespace().next().map(String::from)
}

pub(super) fn subs(evs: &[Event]) -> Subs {
    let mut out = Subs::default();
    for e in evs {
        let p = &e.payload;
        let id = p["id"].as_str().unwrap_or_default();
        match e.kind {
            EventKind::ToolCall => {
                if p["name"] == "AskUserQuestion" {
                    out.asks.insert(id.into());
                }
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
                    s.output = output_file(&flat(&p["content"])).or(s.output.take());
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

/// `1 file`, `3 commands`.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A run of tool calls as a sentence: `Explored 2 files, ran 3 commands, edited 1 file`, or while
/// one runs (`present`) `Exploring 2 files, running 3 commands, editing 1 file`. Tools it does not
/// know by name are `used N tools`.
pub(super) fn summary_in(names: &[String], present: bool) -> String {
    let mut n = [0usize; 7];
    for name in names {
        let i = match name.as_str() {
            "Read" | "NotebookRead" => 0,
            "Glob" | "Grep" | "LS" | "WebSearch" => 1,
            "WebFetch" => 2,
            "Bash" | "BashOutput" | "KillShell" => 3,
            "Edit" | "MultiEdit" | "NotebookEdit" => 4,
            "Write" => 5,
            _ => 6,
        };
        n[i] += 1;
    }
    let explored: Vec<String> = [
        (n[0], "file", "files"),
        (n[1], "search", "searches"),
        (n[2], "fetch", "fetches"),
    ]
    .iter()
    .filter(|(c, ..)| *c > 0)
    .map(|(c, one, many)| count(*c, one, many))
    .collect();
    let mut parts = vec![];
    let tense = |past: &'static str, now: &'static str| if present { now } else { past };
    if !explored.is_empty() {
        parts.push(format!(
            "{} {}",
            tense("explored", "exploring"),
            explored.join(", ")
        ));
    }
    for (c, verb, one, many) in [
        (n[3], tense("ran", "running"), "command", "commands"),
        (n[4], tense("edited", "editing"), "file", "files"),
        (n[5], tense("wrote", "writing"), "file", "files"),
        (n[6], tense("used", "using"), "tool", "tools"),
    ] {
        if c > 0 {
            parts.push(format!("{verb} {}", count(c, one, many)));
        }
    }
    let s = parts.join(", ");
    let mut cs = s.chars();
    cs.next()
        .map_or(s.clone(), |f| f.to_uppercase().chain(cs).collect())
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
    fn tools_are_told_as_a_sentence() {
        let v =
            |n: &[&str]| summary_in(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>(), false);
        assert_eq!(
            v(&["Read", "Grep", "Bash", "Bash", "Bash", "Edit"]),
            "Explored 1 file, 1 search, ran 3 commands, edited 1 file"
        );
        assert_eq!(v(&["Write", "Write"]), "Wrote 2 files");
        assert_eq!(v(&["WebFetch", "WebSearch"]), "Explored 1 search, 1 fetch");
        assert_eq!(v(&["mcp__x__y", "TodoWrite"]), "Used 2 tools");
        assert_eq!(v(&["Bash"]), "Ran 1 command");
        // While something runs the sentence is in the present tense.
        let now =
            |n: &[&str]| summary_in(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>(), true);
        assert_eq!(
            now(&["Read", "Read", "Grep", "Bash", "Edit", "Write"]),
            "Exploring 2 files, 1 search, running 1 command, editing 1 file, writing 1 file"
        );
        assert_eq!(now(&["mcp__x__y"]), "Using 1 tool");
    }

    #[test]
    fn a_background_agent_names_its_transcript() {
        let text = "Async agent launched.\noutput_file: /tmp/c/tasks/a1.output\nDo NOT read it";
        assert_eq!(output_file(text).as_deref(), Some("/tmp/c/tasks/a1.output"));
        assert_eq!(output_file("Count: 3 files"), None);
        let call = |seq, kind, payload| Event {
            thread: "t".into(),
            seq,
            ts: 0,
            kind,
            payload,
        };
        let evs = [
            call(
                1,
                EventKind::ToolCall,
                serde_json::json!({"id": "a", "name": "Agent", "input": {"description": "scan"}}),
            ),
            call(
                2,
                EventKind::ToolResult,
                serde_json::json!({"id": "a", "content": text}),
            ),
        ];
        let subs = subs(&evs);
        assert_eq!(
            subs.by_id["a"].output.as_deref(),
            Some("/tmp/c/tasks/a1.output")
        );
    }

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
