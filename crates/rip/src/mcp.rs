//! `rip mcp --thread <id>`: ripd's tools over MCP (stdio, one JSON message per line), injected
//! into every thread but workers. All of them get the thread tools (`thread_create`, `thread_send`,
//! `thread_read`, `thread_list`: plain RPCs of ripd, made on behalf of this thread), the terminal
//! tools (`terminal_list`, `terminal_read`, `terminal_send`, see `term`) and, in the
//! ripperdoc repository, `reload`. A coordinator also gets the orchestrator tools: each is one `Op`
//! of `rip orch`, run with the thread id so ripd resolves the program, and its text reuses the
//! `rip orch` formatters.

use crate::{conn::Conn, orch::*, reload, term};
use anyhow::Result;
use rip_proto::{Provider, Thread, home_dir, hosts, orch::*};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

/// Versions this server speaks (the stateful handshake); a client asking for another gets the first.
const VERSIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];

const THREAD_INSTRUCTIONS: &str = "thread_create starts another agent thread from a prompt (optionally in its own git worktree); when that thread finishes a turn you receive a '[ripd] thread <id> ... finished' message with a short excerpt of its last answer (a few hundred characters; when several threads end while you are busy their reports arrive together in one message), and thread_read gives the full answer. thread_send writes to a thread (its text arrives headed with your id, so it can answer); thread_read shows a thread's state and last answer; thread_list lists threads. A thread cannot message itself, may send another at most 20 messages an hour, and threads made by agents nest at most 3 deep. With host=NAME (a machine linked with `rip host link`; see `rip host ls`) the four tools work on that machine's ripd instead: thread_create needs an absolute cwd on it and the thread runs there with that machine's defaults; its id reads NAME/<id> (pass it back as it is), you get the same '[ripd] thread NAME/<id> ... finished' message when it ends a turn (it never needs a way back to this machine), and the limits above apply to it too.";

/// The `host` property every thread tool takes.
fn host_field() -> Value {
    text_field(
        "Run this on another machine: a name from `rip host ls` (linked with `rip host link`). Absent or \"local\": this machine. A thread given as NAME/<id> implies it.",
    )
}

const COORDINATOR_INSTRUCTIONS: &str = "Tools of the ripd orchestrator. delegate starts a worker thread from a complete brief (all eight fields are required; an incomplete brief is refused). Workers report on their own: when they finish, an inbox entry appears and you receive one '[ripd] inbox: N new' message. Read entries with inbox_drain; use unit_set, ledger_record, ledger_check, gate_open and standing for bookkeeping.";

const RELOAD_INSTRUCTIONS: &str = "reload is the development loop: it builds ripperdoc from the repository you work in (cargo install of ripd and rip over the running binaries; refused for a Homebrew install, where `brew upgrade ripperdoc` is the way) and restarts the ripd daemon in place once every running turn, including this one, has ended. Call it as the last step of your turn. If the build fails you get the compiler output and nothing restarts; call it again after fixing. Pass build=false to restart ripd without building.";

fn text_field(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

/// The tools of every thread: ripd's thread RPCs, called on behalf of this one.
fn thread_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "thread_create",
            "description": "Start another agent thread with a prompt and return its id. Its working directory defaults to yours. You get a message here when it finishes a turn. With host, the thread runs on that machine (cwd required there), with that machine's defaults, and you get the same message when it ends a turn.",
            "inputSchema": {"type": "object", "properties": {
                "prompt": text_field("The first message of the new thread; it must be self-contained."),
                "host": host_field(),
                "cwd": text_field("Working directory (default: yours). With host: required, an absolute path on that machine."),
                "provider": {"type": "string", "enum": ["claude", "grok"], "description": "Default claude."},
                "model": text_field("Claude model (opus, sonnet, haiku or a full name); default: the CLI's own. Claude only."),
                "effort": {"type": "string", "enum": ["low", "medium", "high", "xhigh", "max"], "description": "Claude effort level; default: the CLI's own. Claude only."},
                "worktree": {"type": "boolean", "description": "Run it in its own git worktree on branch rip/<short id> (default false); cwd must be inside a git repository."},
            }, "required": ["prompt"]}
        }),
        json!({
            "name": "thread_send",
            "description": "Send a message to another thread (not to yourself). A busy thread takes it after its current turn.",
            "inputSchema": {"type": "object", "properties": {
                "thread": text_field("Thread id or a unique prefix (NAME/<id> for a thread of another machine)."),
                "host": host_field(),
                "text": text_field("The message."),
            }, "required": ["thread", "text"]}
        }),
        json!({
            "name": "thread_read",
            "description": "A thread's state and its last answer (for one in a turn, what it has said so far).",
            "inputSchema": {"type": "object", "properties": {
                "thread": text_field("Thread id or a unique prefix (NAME/<id> for a thread of another machine)."),
                "host": host_field(),
            }, "required": ["thread"]}
        }),
        json!({
            "name": "thread_list",
            "description": "Threads, newest first: id, state, title, directory. Archived ones only with archived=true.",
            "inputSchema": {"type": "object", "properties": {
                "host": host_field(),
                "cwd": text_field("Only threads working in this directory or below it."),
                "state": {"type": "string", "enum": ["idle", "running", "awaiting_approval", "failed"]},
                "archived": {"type": "boolean", "description": "Include archived threads."},
                "limit": {"type": "integer", "description": "Default 30."},
            }}
        }),
    ]
}

fn coordinator_tools() -> Vec<Value> {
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
    let tools = json!([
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
    ]);
    tools.as_array().cloned().unwrap_or_default()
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
    /// A plain thread: no orchestrator tools.
    plain: bool,
    /// The thread works in the ripperdoc repository (or `RIPPERDOC_REPO` says where it is).
    reload: bool,
}

fn arg_str<'a>(a: &'a serde_json::Map<String, Value>, k: &str) -> Result<&'a str, String> {
    a.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{k} is required"))
}

type Map = serde_json::Map<String, Value>;

/// Which machine a thread tool call is for (`None`: this one) and the thread it names, without the
/// `NAME/` a remote thread's id is written with in messages. `host` wins; a `NAME/<id>` thread
/// names its own machine, and the two must agree.
fn route(tool: &str, a: &Map) -> Result<(Option<String>, String), String> {
    let t = a
        .get("thread")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if t.is_empty() && matches!(tool, "thread_send" | "thread_read") {
        return Err("thread is required".into());
    }
    let (named, id) = match t.split_once('/') {
        Some((h, id)) if !h.is_empty() => (Some(h), id),
        _ => (None, t),
    };
    let given = a
        .get("host")
        .and_then(Value::as_str)
        .filter(|h| !h.is_empty());
    if let (Some(g), Some(n)) = (given, named)
        && g != n
    {
        return Err(format!("thread {t} is on {n}, not on {g}"));
    }
    let host = given.or(named).filter(|h| *h != hosts::LOCAL);
    Ok((host.map(String::from), id.into()))
}

/// What `thread_create` takes besides where: the prompt, the agent and whether to use a worktree.
fn create_args(a: &Map) -> Result<(&str, Provider, Option<Value>), String> {
    let prompt = arg_str(a, "prompt")?;
    let opt = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let (model, effort) = (opt("model"), opt("effort"));
    let provider = match a.get("provider").and_then(Value::as_str) {
        None | Some("claude") => Provider::Claude {
            permission_mode: None,
            model,
            effort,
        },
        Some("grok") if model.is_some() || effort.is_some() => {
            return Err("model and effort are for claude only".into());
        }
        Some("grok") => crate::conn::grok(),
        Some(o) => return Err(format!("unknown provider: {o} (claude or grok)")),
    };
    let worktree = a
        .get("worktree")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        .then(|| json!({"name": null}));
    Ok((prompt, provider, worktree))
}

/// `thread_list`: the rows that pass the filters of `a`, newest first, ids written with `prefix`
/// (`NAME/` for another machine's threads).
fn list_text(mut rows: Vec<Thread>, prefix: &str, a: &Map) -> String {
    let all = a.get("archived").and_then(Value::as_bool) == Some(true);
    let want = a.get("state").and_then(Value::as_str);
    let under = a
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty());
    let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
    rows.retain(|t| {
        (all || t.archived_at.is_none())
            && want.is_none_or(|w| serde_json::to_value(t.state).is_ok_and(|s| s == w))
            && under.is_none_or(|u| Path::new(&t.cwd).starts_with(u))
    });
    rows.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
    if rows.is_empty() {
        return "(no threads)".into();
    }
    rows.iter()
        .take(limit)
        .map(|t| {
            let row = crate::ls_json_row(t);
            format!(
                "{prefix}{}  {:<17} {}  ({}){}{}",
                t.id,
                row["state"].as_str().unwrap_or("?"),
                row["title"].as_str().unwrap_or_default(),
                t.cwd,
                if t.archived_at.is_some() {
                    "  archived"
                } else {
                    ""
                },
                t.created_by
                    .as_ref()
                    .map_or(String::new(), |p| format!("  from {p}")),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A long answer is cut here (characters); `thread_read` is for reading, not for archiving.
const READ_MAX: usize = 20_000;

fn read_text(v: &Value) -> String {
    let s = |k: &str| v[k].as_str().unwrap_or_default();
    let mut out = format!(
        "thread {}\nstate: {}{}\ntitle: {}\ncwd: {}\n",
        s("id"),
        s("state"),
        if v["archived"] == true {
            " (archived)"
        } else {
            ""
        },
        s("title"),
        s("cwd"),
    );
    if let Some(p) = v["created_by"].as_str() {
        out += &format!("created by: {p}\n");
    }
    let result = s("result");
    out += "\nlast answer:\n";
    if result.chars().count() > READ_MAX {
        out += &result.chars().take(READ_MAX).collect::<String>();
        out += "\n[cut]";
    } else {
        out += result;
    }
    out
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

    fn conn(&self) -> Result<Conn> {
        match self.socket {
            Some(s) => Conn::open_at(s),
            None => Conn::open(),
        }
    }

    /// The thread tools: ripd's RPCs on behalf of this thread (`parent`/`from` carry its id, and
    /// ripd refuses a self-message and too deep a chain of agent-made threads).
    fn threads(&self, name: &str, a: &Map) -> Result<String, String> {
        let err = |e: anyhow::Error| format!("{e:#}");
        let (host, thread) = route(name, a)?;
        if let Some(h) = host {
            return self.remote(name, &h, &thread, a);
        }
        let mut c = self.conn().map_err(err)?;
        match name {
            "thread_create" => {
                let (prompt, provider, worktree) = create_args(a)?;
                let dir = std::env::current_dir().map_err(|e| e.to_string())?;
                let cwd: PathBuf = match a
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|c| !c.is_empty())
                {
                    Some(p) => dir.join(p),
                    None => dir,
                };
                let t = c
                    .call(
                        "thread.create",
                        json!({"provider": provider, "cwd": cwd, "prompt": prompt,
                            "worktree": worktree, "parent": self.thread}),
                    )
                    .map_err(err)?;
                Ok(format!(
                    "created thread {}{}; you get a message here when it finishes a turn (thread_read shows where it stands)",
                    t["id"].as_str().unwrap_or_default(),
                    t["worktree"]["path"]
                        .as_str()
                        .map_or(String::new(), |p| format!(" in worktree {p}")),
                ))
            }
            "thread_send" => {
                let (to, text) = (thread.as_str(), arg_str(a, "text")?);
                let id = c.resolve(to).map_err(err)?;
                let r = c
                    .call(
                        "thread.send",
                        json!({"thread": id, "text": text, "from": self.thread}),
                    )
                    .map_err(err)?;
                Ok(if r["queued"] == true {
                    format!(
                        "queued for thread {id}: it is busy and takes the message after its turn"
                    )
                } else {
                    format!("sent to thread {id}")
                })
            }
            "thread_read" => {
                let id = c.resolve(&thread).map_err(err)?;
                Ok(read_text(
                    &c.call("thread.result", json!({"thread": id}))
                        .map_err(err)?,
                ))
            }
            "thread_list" => Ok(list_text(c.threads().map_err(err)?, "", a)),
            _ => Err(format!("unknown tool: {name}")),
        }
    }

    /// The thread tools with `host`: the other machine's ripd gets the thread RPCs (this process
    /// opens the connection from the hosts file, so the agent never sees a token), and this
    /// machine's ripd keeps the rest: the limits (`remote.begin`) and the follower that tells this
    /// thread when the other one ends a turn (`remote.track`), which outlive this process.
    fn remote(&self, name: &str, host: &str, thread: &str, a: &Map) -> Result<String, String> {
        let err = |e: anyhow::Error| format!("{e:#}");
        let saved = hosts::load(&home_dir())?;
        let target = crate::conn::resolve(&saved, host).map_err(err)?;
        let mut far = Conn::attach_to(&target).map_err(err)?;
        let named = |id: &str| format!("{host}/{id}");
        let ripd = |m: &str, thread: Option<&str>| -> Result<Value, String> {
            let mut p = json!({"parent": self.thread, "host": host});
            p["thread"] = json!(thread);
            self.conn()
                .and_then(|mut c| c.call(m, p))
                .map_err(|e| format!("{e:#}"))
        };
        match name {
            "thread_create" => {
                let (prompt, provider, worktree) = create_args(a)?;
                let cwd = a
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|c| Path::new(c).is_absolute())
                    .ok_or_else(|| {
                        format!("cwd is required with host: an absolute path on {host}")
                    })?;
                let begin = ripd("remote.begin", None)?;
                let depth = begin["depth"].as_u64().ok_or("ripd gave no depth")?;
                // The thread on the other machine works in the creator's mode, not in that
                // machine's default, which may be broader.
                let mut provider = provider;
                if let Provider::Claude {
                    permission_mode, ..
                } = &mut provider
                {
                    *permission_mode = Some(
                        begin["permission_mode"]
                            .as_str()
                            .ok_or("ripd gave no permission mode")?
                            .into(),
                    );
                }
                let t = far
                    .call(
                        "thread.create",
                        json!({"provider": provider, "cwd": cwd, "prompt": prompt,
                            "worktree": worktree, "parent": format!("remote:{depth}")}),
                    )
                    .map_err(err)?;
                let id = t["id"].as_str().unwrap_or_default();
                ripd("remote.track", Some(id)).map_err(|e| {
                    format!(
                        "created thread {} but this machine's ripd cannot follow it ({e}); thread_read shows where it stands",
                        named(id)
                    )
                })?;
                Ok(format!(
                    "created thread {}{}; you get a message here when it finishes a turn (thread_read shows where it stands)",
                    named(id),
                    t["worktree"]["path"]
                        .as_str()
                        .map_or(String::new(), |p| format!(" in worktree {p} on {host}")),
                ))
            }
            "thread_send" => {
                let text = arg_str(a, "text")?;
                let id = far.resolve(thread).map_err(err)?;
                ripd("remote.begin", Some(&id))?;
                let r = far
                    .call("thread.send", json!({"thread": id, "text": text}))
                    .map_err(err)?;
                ripd("remote.track", Some(&id))?;
                Ok(if r["queued"] == true {
                    format!(
                        "queued for thread {}: it is busy and takes the message after its turn; you get a message here when it ends one",
                        named(&id)
                    )
                } else {
                    format!(
                        "sent to thread {}; you get a message here when it ends its turn",
                        named(&id)
                    )
                })
            }
            "thread_read" => {
                let id = far.resolve(thread).map_err(err)?;
                let mut v = far
                    .call("thread.result", json!({"thread": id}))
                    .map_err(err)?;
                v["id"] = json!(named(&id));
                // `remote:N` names no thread you could look at.
                v["created_by"] = Value::Null;
                Ok(read_text(&v))
            }
            "thread_list" => Ok(list_text(
                far.threads().map_err(err)?,
                &format!("{host}/"),
                a,
            )),
            _ => Err(format!("unknown tool: {name}")),
        }
    }

    fn tool_list(&self) -> Value {
        let mut tools = if self.plain {
            vec![]
        } else {
            coordinator_tools()
        };
        tools.extend(thread_tools());
        tools.extend(term::tools());
        if self.reload {
            tools.push(reload_tool());
        }
        json!({"tools": tools})
    }

    fn instructions(&self) -> String {
        let mut text = vec![THREAD_INSTRUCTIONS, term::INSTRUCTIONS];
        if !self.plain {
            text.insert(0, COORDINATOR_INSTRUCTIONS);
        }
        if self.reload {
            text.push(RELOAD_INSTRUCTIONS);
        }
        text.join(" ")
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
        } else if name.starts_with("thread_") {
            self.threads(name, &args)
        } else if name.starts_with("terminal_") {
            term::call(self.thread, name, &args, || self.conn())
        } else if self.plain {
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
                    "instructions": self.instructions(),
                })
            }
            "ping" => json!({}),
            "tools/list" => self.tool_list(),
            "tools/call" => self.tool(params),
            other => {
                return Some(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": format!("method not found: {other}")}}));
            }
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

pub fn run(thread: &str, socket: Option<&Path>, plain: bool) -> Result<()> {
    let reload = std::env::current_dir()
        .ok()
        .is_some_and(|d| reload::find_repo(&d).is_ok_and(|r| r.is_some()));
    let mut server = Server {
        thread,
        socket,
        client: None,
        plain,
        reload,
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
    fn host_comes_from_the_argument_or_from_the_thread_id() {
        let r = |tool: &str, v: Value| route(tool, &args(v));
        let ok = |h: Option<&str>, t: &str| Ok((h.map(String::from), t.to_string()));
        assert_eq!(r("thread_read", json!({"thread": "abc"})), ok(None, "abc"));
        assert_eq!(
            r("thread_read", json!({"thread": "mini/abc"})),
            ok(Some("mini"), "abc")
        );
        assert_eq!(
            r("thread_send", json!({"thread": "abc", "host": "mini"})),
            ok(Some("mini"), "abc")
        );
        // `local` is this machine, spelled either way; no thread is fine for create and list.
        assert_eq!(
            r("thread_read", json!({"thread": "local/abc"})),
            ok(None, "abc")
        );
        assert_eq!(r("thread_list", json!({"host": "local"})), ok(None, ""));
        assert_eq!(
            r("thread_create", json!({"host": "vps"})),
            ok(Some("vps"), "")
        );
        // Disagreement and a missing thread are errors, not a guess.
        let e = r("thread_read", json!({"thread": "mini/abc", "host": "vps"})).unwrap_err();
        assert!(e.contains("mini") && e.contains("vps"), "{e}");
        assert!(
            r("thread_send", json!({"host": "mini"}))
                .unwrap_err()
                .contains("thread is required")
        );
    }

    #[test]
    fn every_thread_tool_takes_a_host() {
        for t in thread_tools() {
            assert!(
                t["inputSchema"]["properties"]["host"]["description"].is_string(),
                "{}",
                t["name"]
            );
        }
        assert!(THREAD_INSTRUCTIONS.contains("host=NAME"));
    }

    fn names(r: &Value) -> Vec<&str> {
        r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect()
    }

    #[test]
    fn handshake_and_list() {
        let mut s = Server {
            thread: "t",
            socket: None,
            client: None,
            plain: false,
            reload: false,
        };
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"}}))
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let coordinator = s.handle(&list).unwrap();
        // Eight orchestrator tools, the four thread tools and the three terminal tools; no
        // reload outside the repository.
        assert_eq!(names(&coordinator).len(), 15);
        assert!(!names(&coordinator).contains(&"reload"));
        s.plain = true;
        let r = s.handle(&list).unwrap();
        assert_eq!(
            names(&r),
            [
                "thread_create",
                "thread_send",
                "thread_read",
                "thread_list",
                "terminal_list",
                "terminal_read",
                "terminal_send"
            ]
        );
        // The agent is told about the terminal tools, and they are served (not "unknown tool").
        let init = s
            .handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {}}))
            .unwrap();
        assert!(
            init["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("terminal_send")
        );
        let r = s.tool(&json!({"name": "terminal_read", "arguments": {"block": "block:nope"}}));
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("not one of your jobs")
        );
        // `reload` only where the thread works in the ripperdoc repository.
        s.reload = true;
        let r = s.handle(&list).unwrap();
        assert_eq!(names(&r).last(), Some(&"reload"));
        // The coordinator tools are not reachable by name for a plain thread.
        let r = s.tool(&json!({"name": "delegate", "arguments": {}}));
        assert_eq!(r["isError"], true);
        assert!(
            s.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .is_none()
        );
    }
}
