//! `rip mcp --thread <id>`: the coordinator's tools over MCP (stdio, one JSON message per line).
//! ripd injects it into coordinator threads. Every tool is one `Op` of `rip orch`, run with the
//! thread id so ripd resolves the program, and its text reuses the `rip orch` formatters.

use crate::{conn::Conn, orch::*, reload};
use anyhow::Result;
use rip_proto::orch::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::Path,
};

/// Versions this server speaks (the stateful handshake); a client asking for another gets the first.
const VERSIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];

const INSTRUCTIONS: &str = "Tools of the ripd orchestrator. delegate starts a worker thread from a complete brief (all eight fields are required; an incomplete brief is refused). Workers report on their own: when they finish, an inbox entry appears and you receive one '[ripd] inbox: N new' message. Read entries with inbox_drain; use unit_set, ledger_record, ledger_check, gate_open and standing for bookkeeping.";

const RELOAD_INSTRUCTIONS: &str = "reload builds ripperdoc from the repository you work in (cargo install of ripd and rip over the running binaries) and restarts the ripd daemon in place once every running turn, including this one, has ended. Call it as the last step of your turn. If the build fails you get the compiler output and nothing restarts; call it again after fixing. Pass build=false to restart ripd without building.";

fn text_field(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

fn tools() -> Value {
    let brief_fields = [
        ("goal", "One sentence: the outcome."),
        ("scope", "Files, areas and boundaries the worker may touch."),
        (
            "context",
            "What the worker must know that is not in the repo.",
        ),
        ("acceptance", "Observable criteria for done."),
        ("verify", "Exact check the worker runs before reporting."),
        ("timebox", "When to stop and report the blocker."),
        ("forbidden", "What the worker must not do."),
        ("report", "What the final message must contain."),
    ];
    let brief: serde_json::Map<String, Value> = brief_fields
        .iter()
        .map(|(k, d)| ((*k).into(), text_field(d)))
        .collect();
    json!([
        {
            "name": "delegate",
            "description": "Start a worker thread for one unit of work. Refused when any brief field is empty.",
            "inputSchema": {"type": "object", "properties": {
                "brief": {"type": "object", "properties": brief,
                    "required": brief_fields.map(|(k, _)| k)},
                "provider": {"type": "string", "enum": ["claude", "grok"]},
                "cwd": text_field("Worker working directory (default: the coordinator's)."),
                "unit": text_field("Unit id (default: generated)."),
                "track": text_field("Track name (default: the program's)."),
                "permission_mode": text_field("claude workers only: --permission-mode."),
                "worktree": {"type": "boolean", "description": "Run the worker in its own git worktree on branch rip/<program>-<unit> (default false); cwd must be inside a git repository."},
            }, "required": ["brief", "provider"]}
        },
        {
            "name": "inbox_drain",
            "description": "Read and clear the inbox: one line per finished worker, then its report. peek=true reads without clearing.",
            "inputSchema": {"type": "object", "properties": {"peek": {"type": "boolean"}}}
        },
        {
            "name": "unit_set",
            "description": "Update a unit's state (pending, in-flight, done, failed, abandoned) and optionally branch, PR and SHA.",
            "inputSchema": {"type": "object", "properties": {
                "id": {"type": "string"}, "state": {"type": "string"},
                "branch": {"type": "string"}, "pr": {"type": "integer"}, "sha": {"type": "string"},
            }, "required": ["id", "state"]}
        },
        {
            "name": "ledger_record",
            "description": "Record a verification verdict for a PR at a SHA.",
            "inputSchema": {"type": "object", "properties": {
                "pr": {"type": "integer"}, "sha": {"type": "string"},
                "verdict": {"type": "string", "enum": ["live-ui-verified", "unit-test-verified",
                    "type-check-only", "verifier-blocked", "verifier-failed"]},
                "evidence": {"type": "string"}, "verifier": {"type": "string"},
            }, "required": ["pr", "sha", "verdict", "evidence"]}
        },
        {
            "name": "ledger_check",
            "description": "The recorded verdict for a PR at a SHA; NOT-VERIFIED when there is none.",
            "inputSchema": {"type": "object", "properties": {
                "pr": {"type": "integer"}, "sha": {"type": "string"},
            }, "required": ["pr", "sha"]}
        },
        {
            "name": "gate_open",
            "description": "Park a question for the human with its options and the default that applies if unanswered.",
            "inputSchema": {"type": "object", "properties": {
                "id": {"type": "string"}, "question": {"type": "string"},
                "options": {"type": "string"}, "default": {"type": "string"},
            }, "required": ["id", "question", "options", "default"]}
        },
        {
            "name": "status",
            "description": "Unit and ledger counts, whether anything changed since the last status, and open gates.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "standing",
            "description": "Standing orders pasted into every worker brief. With `line`, adds one; without, lists them.",
            "inputSchema": {"type": "object", "properties": {"line": {"type": "string"}}}
        },
        reload_tool()
    ])
}

fn reload_tool() -> Value {
    json!({
        "name": "reload",
        "description": "Rebuild and install ripperdoc (when working in its repository) and restart the ripd daemon in place. Returns at once: ripd restarts after every running turn has ended, yours included, so call it last. A failed build is returned as an error and nothing restarts.",
        "inputSchema": {"type": "object", "properties": {
            "build": {"type": "boolean", "description": "Build and install first (default: yes when the working directory is in the ripperdoc repository)."},
        }}
    })
}

/// The `Op` a tool call stands for, built through serde so argument errors read like `rip orch`'s.
fn op(tool: &str, mut args: serde_json::Map<String, Value>) -> Result<Op, String> {
    let name = match tool {
        "gate_open" => {
            if let Some(v) = args.remove("default") {
                args.insert("default_answer".into(), v);
            }
            "gate_park"
        }
        "inbox_drain" => {
            args.entry("peek").or_insert(json!(false));
            tool
        }
        "standing" if args.contains_key("line") => "standing_add",
        "standing" => "standing_show",
        "delegate" | "unit_set" | "ledger_record" | "ledger_check" | "status" => tool,
        _ => return Err(format!("unknown tool: {tool}")),
    };
    args.insert("op".into(), json!(name));
    serde_json::from_value(Value::Object(args)).map_err(|e| e.to_string())
}

fn render(op: &Op, v: Value) -> Result<String> {
    Ok(match op {
        Op::Delegate(_) => {
            let d: Delegated = serde_json::from_value(v)?;
            format!("delegated unit {} to worker thread {}", d.unit, d.thread)
        }
        Op::InboxDrain { .. } => {
            let rows: Vec<InboxRow> = serde_json::from_value(v)?;
            if rows.is_empty() {
                "(empty)".into()
            } else {
                rows.iter()
                    .map(|r| match &r.text {
                        Some(t) => format!("{}\n{t}", pointer_line(&r.pointer)),
                        None => pointer_line(&r.pointer),
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }
        }
        Op::UnitSet { .. } => unit_line(&serde_json::from_value(v)?),
        Op::LedgerRecord { .. } => {
            let e: LedgerEntry = serde_json::from_value(v)?;
            format!("{}\t{}\t{}", e.pr, e.sha, e.verdict.as_str())
        }
        Op::LedgerCheck { .. } => match serde_json::from_value(v)? {
            LedgerCheck::Entry(e) => e.verdict.as_str().into(),
            LedgerCheck::Missing(m) => m.verdict,
        },
        Op::GatePark { .. } => {
            let g: Gate = serde_json::from_value(v)?;
            format!("{}\topen", g.id())
        }
        Op::Status => status_lines(&serde_json::from_value(v)?),
        Op::StandingAdd { .. } => standing_line(&serde_json::from_value(v)?),
        Op::StandingShow => {
            let rows: Vec<StandingLine> = serde_json::from_value(v)?;
            compact_rows(&rows, standing_line, "(no standing orders)", None)
        }
        _ => v.to_string(),
    })
}

struct Server<'a> {
    thread: &'a str,
    socket: Option<&'a Path>,
    client: Option<Client>,
    /// Plain threads: `reload` and nothing else.
    reload_only: bool,
}

impl Server<'_> {
    fn call(&mut self, op: Op) -> Result<Value> {
        if self.client.is_none() {
            let conn = match self.socket {
                Some(s) => Conn::open_at(s)?,
                None => Conn::open()?,
            };
            self.client = Some(Client::new(conn, None, Some(self.thread.into())));
        }
        let r = self.client.as_mut().unwrap().call(op);
        // A broken connection is rebuilt by the next call; this one is not retried, because a
        // delegate may already have reached ripd.
        if r.as_ref()
            .is_err_and(|e| e.downcast_ref::<crate::conn::RpcFail>().is_none())
        {
            self.client = None;
        }
        r
    }

    /// Build in this process (the thread's directory), then ask ripd to restart after its turns.
    fn reload(&self, args: &serde_json::Map<String, Value>) -> Result<String, String> {
        let dir = std::env::current_dir().map_err(|e| e.to_string())?;
        let repo = reload::plan(args.get("build").and_then(Value::as_bool), &dir)
            .map_err(|e| format!("{e:#}"))?;
        if let Some(repo) = &repo {
            reload::build(repo, true).map_err(|e| format!("{e:#}"))?;
        }
        let conn = match self.socket {
            Some(s) => Conn::open_at(s),
            None => Conn::open(),
        };
        let (st, _) = reload::request(&mut conn.map_err(|e| format!("{e:#}"))?, None, false)
            .map_err(|e| format!("{e:#}"))?;
        Ok(format!(
            "{}ripd restarts when {} running turn(s) have ended (this one included); messages sent meanwhile are queued and delivered after the restart.",
            if repo.is_some() {
                "built and installed ripperdoc; "
            } else {
                ""
            },
            st.active_turns
        ))
    }

    fn tool(&mut self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        let args = params["arguments"].as_object().cloned().unwrap_or_default();
        let result = if name == "reload" {
            self.reload(&args)
        } else if self.reload_only {
            Err(format!("unknown tool: {name}"))
        } else {
            op(name, args).map_err(|e| e.to_string()).and_then(|op| {
                let v = self.call(op.clone()).map_err(|e| format!("{e:#}"))?;
                render(&op, v).map_err(|e| e.to_string())
            })
        };
        match result {
            Ok(t) => json!({"content": [{"type": "text", "text": t}]}),
            Err(t) => json!({"content": [{"type": "text", "text": t}], "isError": true}),
        }
    }

    fn handle(&mut self, m: &Value) -> Option<Value> {
        let id = m.get("id")?.clone();
        let params = &m["params"];
        let result = match m["method"].as_str()? {
            "initialize" => {
                let asked = params["protocolVersion"].as_str().unwrap_or_default();
                let version = VERSIONS
                    .iter()
                    .find(|v| **v == asked)
                    .unwrap_or(&VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "ripd", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": if self.reload_only { RELOAD_INSTRUCTIONS } else { INSTRUCTIONS },
                })
            }
            "ping" => json!({}),
            "tools/list" if self.reload_only => json!({"tools": [reload_tool()]}),
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => self.tool(params),
            other => {
                return Some(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": format!("method not found: {other}")}}));
            }
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

pub fn run(thread: &str, socket: Option<&Path>, reload_only: bool) -> Result<()> {
    let mut server = Server {
        thread,
        socket,
        client: None,
        reload_only,
    };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(m) => server.handle(&m),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn tools_map_to_ops() {
        assert!(matches!(
            op("gate_open", args(json!({"id": "g", "question": "q", "options": "a|b", "default": "a"}))),
            Ok(Op::GatePark { default_answer, .. }) if default_answer == "a"
        ));
        assert!(matches!(
            op("standing", args(json!({}))),
            Ok(Op::StandingShow)
        ));
        assert!(matches!(
            op("standing", args(json!({"line": "x"}))),
            Ok(Op::StandingAdd { .. })
        ));
        assert!(matches!(
            op("inbox_drain", args(json!({}))),
            Ok(Op::InboxDrain { peek: false })
        ));
        assert!(
            op("ledger_check", args(json!({"pr": 1})))
                .unwrap_err()
                .contains("sha")
        );
        assert!(op("nope", args(json!({}))).is_err());
    }

    #[test]
    fn handshake_and_list() {
        let mut s = Server {
            thread: "t",
            socket: None,
            client: None,
            reload_only: false,
        };
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"}}))
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .unwrap();
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 9);
        s.reload_only = true;
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}))
            .unwrap();
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, ["reload"]);
        // The coordinator tools are not reachable by name either.
        let r = s.tool(&json!({"name": "delegate", "arguments": {}}));
        assert_eq!(r["isError"], true);
        assert!(
            s.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .is_none()
        );
    }
}
