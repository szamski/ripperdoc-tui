//! Claude Code adapter: one long-lived `claude -p` process per thread, stream-json on both ends.
//! Approvals use the SDK's stdio control protocol (`--permission-prompt-tool stdio`): the CLI sends
//! `control_request` / `can_use_tool` on stdout and waits for a `control_response` on stdin.

use crate::hub::{Cmd, Hub, Msg, Spent, command_entry, image_data, tool_label};
use crate::limit;
use anyhow::{Context, Result, anyhow};
use rip_proto::{
    AgentCommand, AgentCommands, Decision, EventKind, Limit, Provider, State, Thread, ask,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use tokio::{io::AsyncWriteExt, sync::mpsc, time::Instant};

enum Exit {
    /// Retired for idleness, or the hub dropped us.
    Done,
    /// `--resume` was rejected; `text` is the message that was in flight, if it had been read.
    ResumeFailed { reason: String, msg: Option<Msg> },
}

pub async fn run(hub: &Hub, t: Thread, mut rx: mpsc::Receiver<Cmd>) -> Result<()> {
    // A stored session id means an earlier process (maybe before a ripd restart) owned this thread.
    let mut resume = t.provider_session.clone();
    let mut carry = None;
    loop {
        let ended = session(hub, &t, &mut rx, resume.take(), carry.take()).await;
        // The process is gone, and its subagents with it.
        let _ = hub.set_agents(&t.id, 0);
        match ended? {
            Exit::Done => return Ok(()),
            Exit::ResumeFailed { reason, msg } => {
                hub.emit(
                    &t.id,
                    EventKind::Error,
                    json!({"message": format!("could not resume session ({reason}); started a new one")}),
                )?;
                hub.clear_session(&t.id)?;
                carry = msg
                    .map(|m| {
                        Ok::<_, anyhow::Error>(Msg {
                            text: hub.seeded(&t.id, m.text)?,
                            files: m.files,
                        })
                    })
                    .transpose()?;
            }
        }
    }
}

async fn session(
    hub: &Hub,
    t: &Thread,
    rx: &mut mpsc::Receiver<Cmd>,
    resume: Option<String>,
    carry: Option<Msg>,
) -> Result<Exit> {
    let Provider::Claude {
        permission_mode,
        model,
        effort,
    } = &t.provider
    else {
        unreachable!()
    };
    // --verbose is mandatory with -p + stream-json output.
    let mut cmd = hub.agent_command(t, "claude");
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
    ]);
    if let Some(mode) = permission_mode {
        // `full-access` is how the TUI names the CLI's `bypassPermissions`.
        let mode = if mode == rip_proto::FULL_ACCESS {
            "bypassPermissions"
        } else {
            mode.as_str()
        };
        cmd.args(["--permission-mode", mode]);
    }
    if let Some(model) = model {
        cmd.args(["--model", model]);
    }
    if let Some(effort) = effort {
        cmd.args(["--effort", effort]);
    }
    // A coordinator gets ripd's own tools and nothing else; they are pre-approved so a turn driven
    // by a wake message never stalls on a prompt nobody is there to answer. A plain thread gets
    // `reload` on top of the user's own MCP servers, and asking before it restarts the daemon.
    if let Some((command, args, strict)) = hub.mcp_server(t) {
        let cfg =
            json!({"mcpServers": {"ripd": {"type": "stdio", "command": command, "args": args}}});
        cmd.args(["--mcp-config", &cfg.to_string()]);
        if strict {
            cmd.args(["--strict-mcp-config", "--allowedTools", "mcp__ripd"]);
        }
    }
    // Shell commands go through `rx` (background jobs in Rex): a hook rewrites them, whatever the agent was told.
    if let Some(settings) = hub.claude_rx_settings() {
        cmd.args(["--settings", &settings]);
    }
    if let Some(sid) = &resume {
        cmd.args(["--resume", sid]);
    }
    let (mut child, mut stdin, mut lines, mut errs) =
        crate::proc::spawn(cmd.current_dir(&t.cwd)).context("spawning claude")?;
    let mut session = resume.clone();
    // A resumed process proves it found the session by sending `system/init`; until then an
    // error result or EOF means the resume failed.
    let mut confirmed = resume.is_none();
    // The user message of the turn in flight, to replay into a fresh session if resume fails.
    let mut sent = None;
    // request_id -> (tool name, tool input); an allow must echo the input back as `updatedInput`
    let mut pending: HashMap<String, (String, Value)> = HashMap::new();
    // The ones of `pending` a tool of ours asked (`Cmd::Ask`), with where the answer goes.
    let mut asks: HashMap<String, tokio::sync::oneshot::Sender<Decision>> = HashMap::new();
    // tool_use_ids the user already answered; the final `permission_denials` would repeat a deny.
    let mut decided: HashSet<String> = HashSet::new();
    // task_ids of the subagents started and not yet reported finished. A background one outlives
    // the turn that launched it, so the process must not be retired while any is running.
    let mut subagents: HashSet<String> = HashSet::new();
    // Slash commands, skills and MCP servers the CLI reports (for the prompt's completion).
    let mut cmds = Cmds::default();

    // The message that replaces the turn being interrupted; it goes out when that turn's `result`
    // arrives. Only a steer that has to interrupt is kept here (see the `Cmd::Steer` arms).
    let mut steer: Option<Msg> = None;
    let mut interrupts = 0;
    // The model of the main agent (a subagent's calls are not its context), to pick its context
    // window out of the per-model usage of a result; and whether the CLI is summarising.
    let mut main_model: Option<String> = None;
    let mut compacting = false;
    // The reset of a limit this turn's `rate_limit_event` rejected (see `limit_reset`).
    let mut rejected: Option<i64> = None;

    // Armed from the end of the last turn, not from the last byte: agents emit unrelated chatter.
    let mut deadline = Instant::now() + hub.idle;
    if let Some(m) = carry {
        write(&mut stdin, &user_msg(hub, &t.id, &m).await).await?;
        sent = Some(m);
    }
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(Cmd::Send(m)) => {
                    let m = Msg { text: hub.seeded(&t.id, m.text)?, files: m.files };
                    write(&mut stdin, &user_msg(hub, &t.id, &m).await).await?;
                    sent = Some(m);
                    deadline = Instant::now() + hub.idle;
                }
                Some(Cmd::Steer(m)) if sent.is_none() => {
                    // The turn ended while the request was on its way: just start the next one.
                    let m = Msg { text: hub.seeded(&t.id, m.text)?, files: m.files };
                    hub.set_state(&t.id, State::Running)?;
                    write(&mut stdin, &user_msg(hub, &t.id, &m).await).await?;
                    sent = Some(m);
                    deadline = Instant::now() + hub.idle;
                }
                // The turn ended while the request was on its way.
                Some(Cmd::Interrupt) if sent.is_none() => {}
                // A steer does not interrupt: an interrupt also stops the background subagents, and
                // their work is lost. The CLI (checked on 2.1.337; `SDKUserMessage.priority`, default
                // `next`) reads a message written mid-turn in that same turn, once the tool calls it
                // is running finish. Only a turn stuck on an approval is still cut short, unless
                // subagents run: there the message waits behind the approval, and Stop is explicit.
                Some(Cmd::Steer(m)) if pending.is_empty() || !subagents.is_empty() => {
                    let m = Msg { text: hub.seeded(&t.id, m.text)?, files: m.files };
                    write(&mut stdin, &user_msg(hub, &t.id, &m).await).await?;
                    deadline = Instant::now() + hub.idle;
                }
                Some(cmd @ (Cmd::Steer(_) | Cmd::Interrupt)) => {
                    interrupts += 1;
                    let request = json!({"type": "control_request", "request_id": format!("ripd-int-{interrupts}"), "request": {"subtype": "interrupt"}});
                    write(&mut stdin, &request).await?;
                    if let Cmd::Steer(m) = cmd {
                        steer = Some(m);
                    }
                    // The approvals in flight die with the turn.
                    if !pending.is_empty() {
                        pending.clear();
                        asks.clear();
                        hub.set_state(&t.id, State::Running)?;
                    }
                }
                Some(Cmd::Answer { request_id, answers }) => match pending.remove(&request_id) {
                    Some((tool, input)) if tool == ask::TOOL => {
                        let done = ask::parse(&input["questions"])
                            .ok_or_else(|| "malformed questions".to_string())
                            .and_then(|qs| Ok((ask::answer_input(&input, &qs, &answers)?, ask::summary(&qs, &answers))));
                        let body = match done {
                            Ok((updated, summary)) => {
                                hub.emit(&t.id, EventKind::Info, json!({"message": format!("answered: {summary}")}))?;
                                json!({"behavior": "allow", "updatedInput": updated})
                            }
                            // `Hub::answer` checked the shape already; the agent must not hang if that raced.
                            Err(e) => {
                                hub.emit(&t.id, EventKind::Error, json!({"message": format!("could not use the answers: {e}")}))?;
                                json!({"behavior": "deny", "message": "The answers could not be used"})
                            }
                        };
                        write(&mut stdin, &control_response(&request_id, Ok(body))).await?;
                        if pending.is_empty() {
                            hub.set_state(&t.id, State::Running)?;
                        }
                    }
                    Some(other) => {
                        pending.insert(request_id.clone(), other);
                        hub.emit(&t.id, EventKind::Error, json!({"message": format!("request {request_id} is not a question")}))?;
                    }
                    None => { hub.emit(&t.id, EventKind::Error, json!({"message": format!("unknown approval request {request_id}")}))?; }
                },
                // A tool of ours asks: the same card as the CLI's own request, in any mode.
                Some(Cmd::Ask { request_id, tool, input, reply }) => {
                    let req = json!({
                        "request_id": request_id,
                        "tool_call": {"toolCallId": request_id, "title": tool, "rawInput": input},
                        "options": [
                            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                            {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                        ],
                    });
                    pending.insert(request_id.clone(), (tool, input));
                    asks.insert(request_id, reply);
                    hub.emit(&t.id, EventKind::ApprovalRequest, req)?;
                    hub.set_state(&t.id, State::AwaitingApproval)?;
                }
                Some(Cmd::Approval { request_id, decision, always, .. }) if asks.contains_key(&request_id) => {
                    pending.remove(&request_id);
                    if let Some(reply) = asks.remove(&request_id) {
                        let _ = reply.send(decision);
                    }
                    // What the tool asks is asked every time.
                    if always && decision == Decision::Allow {
                        hub.emit(&t.id, EventKind::Info, json!({"message": "not saved: this is asked every time"}))?;
                    }
                    if pending.is_empty() {
                        hub.set_state(&t.id, State::Running)?;
                    }
                }
                // The mode was switched while these waited: those it allows now go through (not a
                // question of one of our tools: only the user answers that).
                Some(Cmd::Recheck) => {
                    let ok: Vec<String> = pending.iter().filter(|(id, (tool, _))| !asks.contains_key(*id) && hub.mode_allows(&t.id, tool)).map(|(id, _)| id.clone()).collect();
                    for id in &ok {
                        if let Some((_, input)) = pending.remove(id) {
                            write(&mut stdin, &control_response(id, Ok(json!({"behavior": "allow", "updatedInput": input})))).await?;
                        }
                    }
                    if !ok.is_empty() && pending.is_empty() {
                        hub.set_state(&t.id, State::Running)?;
                    }
                }
                // An allow has nothing to say to a question (no answers): it stays open for `Answer`.
                Some(Cmd::Approval { request_id, decision: Decision::Allow, .. }) if pending.get(&request_id).is_some_and(|(tool, _)| tool == ask::TOOL) => {
                    hub.emit(&t.id, EventKind::Error, json!({"message": "this is a question: answer it, or deny to skip it"}))?;
                }
                Some(Cmd::Approval { request_id, decision, always, reason }) => match pending.remove(&request_id) {
                    Some((tool, input)) => {
                        let body = match decision {
                            Decision::Allow => {
                                if always {
                                    let rule = rip_proto::rules::rule_for(&tool, &input);
                                    match hub.add_rule(&t.project, &rule) {
                                        Ok(()) => hub.emit(&t.id, EventKind::Info, json!({"message": format!("always allowed: {rule}")}))?,
                                        Err(e) => hub.emit(&t.id, EventKind::Error, json!({"message": format!("could not save {rule}: {e}")}))?,
                                    };
                                }
                                json!({"behavior": "allow", "updatedInput": input})
                            }
                            Decision::Deny => {
                                let message = reason.map_or("Denied by the user".into(), |r| format!("Denied by the user: {r}"));
                                json!({"behavior": "deny", "message": message})
                            }
                        };
                        write(&mut stdin, &control_response(&request_id, Ok(body))).await?;
                        if pending.is_empty() {
                            hub.set_state(&t.id, State::Running)?;
                        }
                    }
                    None => { hub.emit(&t.id, EventKind::Error, json!({"message": format!("unknown approval request {request_id}")}))?; }
                },
                None => {
                    // The whole group, reaped: a reload execs right after.
                    child.kill().await;
                    return Ok(Exit::Done);
                }
            },
            line = child.read(&mut lines) => {
                let Some(line) = line? else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if !confirmed {
                    if v["type"] == "system" && v["subtype"] == "init" {
                        confirmed = true;
                    } else if v["type"] == "result" && v["is_error"] == true {
                        return Ok(Exit::ResumeFailed { reason: error_text(&v), msg: sent });
                    }
                }
                if let Some(sid) = v["session_id"].as_str()
                    && session.as_deref() != Some(sid)
                {
                    hub.set_session(&t.id, sid)?;
                    session = Some(sid.into());
                }
                match v["type"].as_str() {
                    Some("control_request") => {
                        let id = v["request_id"].as_str().unwrap_or_default().to_string();
                        let r = &v["request"];
                        let tool = r["tool_name"].as_str().unwrap_or_default();
                        // A question has no rule that could answer it.
                        if r["subtype"] == "can_use_tool" && tool != ask::TOOL && (hub.mode_allows(&t.id, tool) || hub.rule_allows(&t.project, tool, &r["input"]) || hub.terminal_allows(&t.id, tool, &r["input"])) {
                            // The thread's mode now (not the process's) or a rule the user saved with "always allow" covers it: no question.
                            let body = json!({"behavior": "allow", "updatedInput": r["input"]});
                            write(&mut stdin, &control_response(&id, Ok(body))).await?;
                        } else if r["subtype"] == "can_use_tool" {
                            pending.insert(id.clone(), (tool.into(), r["input"].clone()));
                            decided.insert(r["tool_use_id"].as_str().unwrap_or_default().into());
                            let mut req = json!({
                                "request_id": id,
                                "tool_call": {"toolCallId": r["tool_use_id"], "title": r["tool_name"], "rawInput": r["input"]},
                                "options": [
                                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                                ],
                            });
                            // `AskUserQuestion`: the same request, with the questions for a client to show.
                            if tool == ask::TOOL && ask::parse(&r["input"]["questions"]).is_some() {
                                req["questions"] = r["input"]["questions"].clone();
                            }
                            hub.emit(&t.id, EventKind::ApprovalRequest, req)?;
                            hub.set_state(&t.id, State::AwaitingApproval)?;
                        } else {
                            // Anything else would block the CLI forever waiting for an answer.
                            let err = format!("{} is not supported", r["subtype"]);
                            write(&mut stdin, &control_response(&id, Err(err))).await?;
                        }
                    }
                    Some("control_cancel_request") => {
                        if pending.remove(v["request_id"].as_str().unwrap_or_default()).is_some() && pending.is_empty() {
                            hub.set_state(&t.id, State::Running)?;
                        }
                    }
                    // A subagent's own stream is not forwarded by the CLI today; if it ever is, it is
                    // not the main thread's text.
                    Some("stream_event") if v["parent_tool_use_id"].is_null() => stream(hub, &t.id, &v["event"]),
                    Some("system") => match v["subtype"].as_str() {
                        Some("init") => {
                            if let Some(model) = v["model"].as_str() {
                                hub.set_model(&t.id, model)?;
                                main_model = Some(model.into());
                            }
                            cmds.init(&v);
                            cmds.publish(hub, &t.id)?;
                        }
                        Some("status") => {
                            // `status: null` ends the summarising `compacting` began.
                            if v["status"] == "compacting" || compacting {
                                compacting = v["status"] == "compacting";
                                hub.set_activity(&t.id, if compacting { "compacting" } else { "thinking" }, None);
                            }
                        }
                        Some("compact_boundary") => {
                            compacting = false;
                            hub.set_activity(&t.id, "thinking", None);
                            let meta = &v["compact_metadata"];
                            hub.emit(&t.id, EventKind::Info, json!({"message": format!(
                                "conversation compacted ({}, from {} tokens)",
                                meta["trigger"].as_str().unwrap_or("auto"), meta["pre_tokens"].as_u64().unwrap_or(0))}))?;
                        }
                        Some("api_retry") => hub.set_activity(&t.id, "retrying", Some(retry_note(&v))),
                        Some("commands_changed") => {
                            cmds.changed(&v);
                            cmds.publish(hub, &t.id)?;
                        }
                        Some("task_started" | "task_notification") => {
                            if let Some(p) = task_event(&v, &mut subagents) {
                                hub.emit(&t.id, EventKind::Task, p)?;
                                hub.set_agents(&t.id, subagents.len() as u32)?;
                            }
                        }
                        _ => {}
                    },
                    Some("rate_limit_event") => {
                        let info = &v["rate_limit_info"];
                        rejected = rejected_reset_of(info).or(rejected);
                        hub.set_limits(&limits_of(info))?;
                    }
                    _ => {
                        if v["type"] == "assistant"
                            && v["parent_tool_use_id"].is_null()
                            && let Some((model, used)) = context_of(&v["message"])
                        {
                            hub.set_context(&t.id, model, used)?;
                            main_model = Some(model.into());
                        }
                        if v["type"] == "result" {
                            let (spent, window) = spent_of(&v, main_model.as_deref());
                            hub.add_spent(&t.id, &spent, window)?;
                        }
                        // An interrupted turn ends with an error result (`terminal_reason:
                        // aborted_streaming`) that is the user's doing, not a failure.
                        let aborted = v["type"] == "result"
                            && v["terminal_reason"].as_str().is_some_and(|r| r.starts_with("aborted"));
                        let events = if aborted { vec![] } else { map(&v, permission_mode.as_deref(), &decided) };
                        for (kind, payload) in events {
                            // The activity is the main agent's; a subagent's tools are in its block.
                            match kind {
                                _ if payload["parent"].is_string() => {}
                                EventKind::ToolCall => hub.set_activity(&t.id, "tool", Some(tool_label(&payload["name"], &payload["input"]))),
                                EventKind::ToolResult => hub.set_activity(&t.id, "thinking", None),
                                _ => {}
                            }
                            hub.emit(&t.id, kind, payload)?;
                        }
                        if v["type"] == "result" {
                            sent = None;
                            deadline = Instant::now() + hub.idle;
                            // What this turn's events rejected counts for this turn only.
                            let turn_rejected = rejected.take();
                            if let Some(m) = steer.take() {
                                // The thread stays Running: the steering message is the next turn.
                                let m = Msg { text: hub.seeded(&t.id, m.text)?, files: m.files };
                                hub.set_activity(&t.id, "thinking", None);
                                write(&mut stdin, &user_msg(hub, &t.id, &m).await).await?;
                                sent = Some(m);
                            } else if aborted {
                                hub.emit(&t.id, EventKind::Info, json!({"message": "interrupted"}))?;
                                hub.set_state(&t.id, State::Idle)?;
                            } else {
                                // A turn that a usage limit stopped is continued when it resets.
                                if let Some(reset) = limit_reset(hub, &v, turn_rejected) {
                                    hub.limit_hit(&t.id, reset)?;
                                }
                                hub.set_state(&t.id, if v["is_error"] == true { State::Failed } else { State::Idle })?;
                            }
                        }
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                if subagents.is_empty() && hub.retire(&t.id) {
                    child.kill().await;
                    return Ok(Exit::Done);
                }
                deadline = Instant::now() + hub.idle;
            }
        }
    }
    let err = errs.tail().await;
    if !confirmed {
        return Ok(Exit::ResumeFailed {
            reason: err,
            msg: sent,
        });
    }
    // Its stdout is closed but the process may still be alive: wait for it, but let a command
    // (an interrupt, a steer, a delete dropping the sender) end it, or nothing could.
    let status = tokio::select! {
        s = child.wait() => s?,
        cmd = rx.recv() => {
            child.kill().await;
            if cmd.is_none() {
                return Ok(Exit::Done);
            }
            return Err(anyhow!("claude closed its output and was ended: {err}"));
        }
    };
    Err(anyhow!("claude exited ({status}): {err}"))
}

/// A plain string for a text message; with images, content blocks (`image` with a base64
/// `source`, then the text). Files that are not images, or cannot be read, go in as paths.
/// What the CLI says it can run. `system/init` has the names (`slash_commands`, of which `skills`
/// are the skills) and the MCP servers; `system/commands_changed` follows with the same commands
/// and their descriptions (`argumentHint`, and a `descriptionEnding` such as ` (user)` that is
/// part of the description). Init comes with every turn, the descriptions once.
#[derive(Default)]
struct Cmds {
    names: Vec<String>,
    skills: HashSet<String>,
    mcp: Vec<String>,
    described: Vec<AgentCommand>,
}

impl Cmds {
    fn init(&mut self, v: &Value) {
        let strs = |k: &str| -> Vec<String> {
            v[k].as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        };
        self.names = strs("slash_commands");
        self.skills = strs("skills").into_iter().collect();
        self.mcp = v["mcp_servers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["status"] == "connected")
            .filter_map(|s| s["name"].as_str().map(String::from))
            .collect();
    }

    fn changed(&mut self, v: &Value) {
        self.described = v["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let d = c["description"].as_str().unwrap_or_default();
                let d = d
                    .strip_suffix(c["descriptionEnding"].as_str().unwrap_or("\0"))
                    .unwrap_or(d);
                let hint = c["argumentHint"].as_str().filter(|h| !h.is_empty());
                Some(command_entry(c["name"].as_str()?, Some(d), hint, false))
            })
            .collect();
    }

    fn publish(&self, hub: &Hub, thread: &str) -> Result<()> {
        let mut commands = if self.described.is_empty() {
            self.names
                .iter()
                .map(|n| command_entry(n, None, None, false))
                .collect()
        } else {
            self.described.clone()
        };
        for c in &mut commands {
            c.skill = self.skills.contains(&c.name);
        }
        if commands.is_empty() && self.mcp.is_empty() {
            return Ok(());
        }
        hub.set_commands(
            thread,
            &AgentCommands {
                commands,
                mcp: self.mcp.clone(),
            },
        )
    }
}

async fn user_msg(hub: &Hub, thread: &str, m: &Msg) -> Value {
    if m.files.is_empty() {
        return json!({"type": "user", "message": {"role": "user", "content": m.text}});
    }
    let mut blocks = vec![];
    let mut as_paths = Msg {
        text: String::new(),
        files: vec![],
    };
    for f in &m.files {
        if !f.is_image() {
            as_paths.files.push(f.clone());
            continue;
        }
        match image_data(f).await {
            Ok(data) => blocks.push(json!({"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": data}})),
            Err(e) => {
                let _ = hub.emit(thread, EventKind::Error, json!({"message": format!("cannot read {}: {e}", f.path)}));
                as_paths.files.push(f.clone());
            }
        }
    }
    let text = as_paths.with_paths(&m.text, false);
    if !text.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    json!({"type": "user", "message": {"role": "user", "content": blocks}})
}

fn control_response(request_id: &str, body: Result<Value, String>) -> Value {
    let response = match body {
        Ok(b) => json!({"subtype": "success", "request_id": request_id, "response": b}),
        Err(e) => json!({"subtype": "error", "request_id": request_id, "error": e}),
    };
    json!({"type": "control_response", "response": response})
}

async fn write(stdin: &mut tokio::process::ChildStdin, m: &Value) -> Result<()> {
    stdin.write_all(format!("{m}\n").as_bytes()).await?;
    Ok(())
}

fn error_text(v: &Value) -> String {
    v["result"].as_str().map(String::from).unwrap_or_else(|| {
        v["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ")
    })
}

/// The model of an `assistant` message and the context its call had: the tokens it read (input,
/// cache read, cache write; its own answer is not in it yet). `None` for a message without usage
/// (the CLI's synthetic ones, `<synthetic>`).
fn context_of(m: &Value) -> Option<(&str, u64)> {
    let n = |k: &str| m["usage"][k].as_u64().unwrap_or(0);
    let used = n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens");
    let model = m["model"].as_str().filter(|m| !m.starts_with('<'))?;
    (used > 0).then_some((model, used))
}

/// What the turn a `result` ends cost, per model, and the context window of the main model.
/// `model_usage_since_last_result` is the turn alone; `modelUsage` is what older CLIs have.
// ponytail: if `modelUsage` is the session's total there, a long-lived process counts turns twice;
// diff against the last total when a CLI without `model_usage_since_last_result` has to be supported.
fn spent_of(v: &Value, main: Option<&str>) -> (Vec<Spent>, Option<u64>) {
    let per_model = if v["model_usage_since_last_result"].is_object() {
        &v["model_usage_since_last_result"]
    } else {
        &v["modelUsage"]
    };
    let Some(models) = per_model.as_object() else {
        return (vec![], None);
    };
    let n = |m: &Value, k: &str| m[k].as_u64().unwrap_or(0);
    let spent = models
        .iter()
        .map(|(model, m)| Spent {
            model: model.clone(),
            input: n(m, "inputTokens"),
            output: n(m, "outputTokens"),
            cache_read: n(m, "cacheReadInputTokens"),
            cache_write: n(m, "cacheCreationInputTokens"),
            cost_usd: m["costUSD"].as_f64().unwrap_or(0.0),
        })
        .collect();
    let base = |m: &str| m.split('[').next().unwrap_or(m).to_string();
    let window = main.and_then(|main| {
        let (_, m) = models.iter().find(|(k, _)| base(k) == base(main))?;
        m["contextWindow"].as_u64()
    });
    (spent, window)
}

/// When a failed `result` should be continued: only if it really is a usage limit. That is when the
/// text names one (the reset is the time it gives, else Claude's rejected window), or when a
/// `rate_limit_event` of the same turn was rejected (`turn_rejected`, its reset). Any other
/// failure, and a limit of another provider, is not waited for.
fn limit_reset(hub: &Hub, result: &Value, turn_rejected: Option<i64>) -> Option<i64> {
    if result["is_error"] != true {
        return None;
    }
    if limit::names_limit(result) {
        limit::reset_in_result(result)
            .or(turn_rejected)
            .or_else(|| hub.rejected_reset("claude"))
    } else {
        turn_rejected
    }
}

/// The reset of a `rate_limit_info` whose own (top-level) `status` is `rejected`.
fn rejected_reset_of(info: &Value) -> Option<i64> {
    (info["status"] == "rejected")
        .then(|| info["resetsAt"].as_i64())
        .flatten()
}

/// The windows of a `rate_limit_event`'s `rate_limit_info`: `unifiedWindows` (`five_hour`,
/// `seven_day`, ...; `utilization` is 0..1), or, without them, the one `rateLimitType` names. A
/// top-level `status: rejected` holds even when the windows say `allowed`: it rejects the window
/// `rateLimitType` names.
fn limits_of(info: &Value) -> Vec<Limit> {
    let overage = info["isUsingOverage"] == true;
    let window = |name: &str, w: &Value| {
        let status = w["status"].as_str().unwrap_or("allowed");
        // A rejection need not say how much is used: it is all of it.
        let used = w["utilization"]
            .as_f64()
            .or((status == "rejected").then_some(1.0))?;
        Some(Limit {
            provider: "claude".into(),
            window: name.into(),
            // Percent, without the float noise of x * 100.
            used_pct: (used * 1e4).round() / 1e2,
            resets_at: w["resetsAt"].as_i64()?,
            status: status.into(),
            overage,
        })
    };
    let mut out: Vec<Limit> = match info["unifiedWindows"].as_object() {
        Some(ws) if !ws.is_empty() => ws.iter().filter_map(|(k, w)| window(k, w)).collect(),
        _ => info["rateLimitType"]
            .as_str()
            .and_then(|k| window(k, info))
            .into_iter()
            .collect(),
    };
    if let (Some(name), Some(reset)) = (info["rateLimitType"].as_str(), rejected_reset_of(info))
        && let Some(l) = window(name, info)
    {
        out.retain(|o| o.window != name);
        out.push(Limit {
            resets_at: reset,
            ..l
        });
    }
    out
}

/// `attempt 2/10 · rate_limit · in 4s`, from a `system/api_retry`.
fn retry_note(v: &Value) -> String {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    format!(
        "attempt {}/{} · {} · in {}s",
        n("attempt"),
        n("max_retries"),
        v["error"].as_str().unwrap_or("error"),
        n("retry_delay_ms").div_ceil(1000)
    )
}

/// `--include-partial-messages` `stream_event`: the Messages API stream of the turn. Only what the
/// UI shows live goes out (deltas and the activity); the stored events still come from the
/// complete `assistant` messages, which follow each block.
fn stream(hub: &Hub, thread: &str, e: &Value) {
    let (block, delta) = (&e["content_block"], &e["delta"]);
    match (
        e["type"].as_str(),
        block["type"].as_str(),
        delta["type"].as_str(),
    ) {
        (Some("content_block_start"), Some("thinking"), _) => {
            hub.set_activity(thread, "thinking", None)
        }
        (Some("content_block_start"), Some("text"), _) => hub.set_activity(thread, "writing", None),
        (Some("content_block_start"), Some("tool_use"), _) => {
            hub.set_activity(thread, "tool", Some(tool_label(&block["name"], &json!({}))));
        }
        (Some("content_block_delta"), _, Some("text_delta")) => {
            hub.set_activity(thread, "writing", None);
            hub.delta(thread, "text", delta["text"].as_str().unwrap_or_default());
        }
        (Some("content_block_delta"), _, Some("thinking_delta")) => {
            hub.set_activity(thread, "thinking", None);
            hub.delta(
                thread,
                "thinking",
                delta["thinking"].as_str().unwrap_or_default(),
            );
        }
        (Some("content_block_delta"), _, Some("input_json_delta")) => {
            hub.delta(
                thread,
                "tool_input",
                delta["partial_json"].as_str().unwrap_or_default(),
            );
        }
        _ => {}
    }
}

/// A subagent's state from `task_started` / `task_notification`. Only agents count (the CLI
/// reports its background shells the same way); `agents` holds the task ids of those running.
fn task_event(v: &Value, agents: &mut HashSet<String>) -> Option<Value> {
    let task = v["task_id"].as_str()?.to_string();
    let id = v["tool_use_id"].as_str()?;
    if v["subtype"] == "task_started" {
        if v["task_type"] != "local_agent" {
            return None;
        }
        agents.insert(task);
        return Some(json!({
            "id": id, "status": "running", "description": v["description"],
            "background": v["is_backgrounded"].as_bool().unwrap_or(false),
        }));
    }
    if !agents.remove(&task) {
        return None;
    }
    let status = match v["status"].as_str() {
        Some("completed") => "completed",
        Some("failed" | "error") => "failed",
        _ => "stopped",
    };
    Some(json!({
        "id": id, "status": status, "description": v["description"],
        "duration_ms": v["usage"]["duration_ms"],
    }))
}

/// stream-json message -> events. Thinking blocks and system noise (hooks, init, ...) are dropped.
/// What a subagent does carries `parent_tool_use_id`, the parent's `Agent` call: its tool calls and
/// results are kept with `parent` set.
fn map(
    v: &Value,
    permission_mode: Option<&str>,
    decided: &HashSet<String>,
) -> Vec<(EventKind, Value)> {
    let mut out = vec![];
    let parent = v["parent_tool_use_id"].as_str();
    let tag = |mut p: Value| {
        if let Some(parent) = parent {
            p["parent"] = json!(parent);
        }
        p
    };
    match v["type"].as_str() {
        Some("assistant") => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    // A subagent's report comes back in the parent's tool result; its text is not
                    // part of the main transcript.
                    Some("text") if parent.is_none() => out.push((
                        EventKind::AgentText,
                        json!({"text": b["text"], "whole": true}),
                    )),
                    Some("tool_use") => {
                        let mut p = json!({"id": b["id"], "name": b["name"], "input": b["input"]});
                        if matches!(b["name"].as_str(), Some("Agent" | "Task")) {
                            p["subagent"] = json!(true);
                        }
                        out.push((EventKind::ToolCall, tag(p)));
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] == "tool_result" {
                    out.push((EventKind::ToolResult, tag(json!({"id": b["tool_use_id"], "content": b["content"], "is_error": b["is_error"].as_bool().unwrap_or(false)}))));
                }
            }
        }
        Some("result") => {
            for d in v["permission_denials"].as_array().into_iter().flatten() {
                if d["tool_use_id"]
                    .as_str()
                    .is_some_and(|id| decided.contains(id))
                {
                    continue;
                }
                let mode = permission_mode.unwrap_or("default");
                out.push((EventKind::Error, json!({"message": format!("tool {} was denied by permission mode '{mode}'", d["tool_name"]), "tool_use_id": d["tool_use_id"]})));
            }
            if v["is_error"] == true {
                out.push((EventKind::Error, json!({"message": error_text(v)})));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_stream_json() {
        let m = |s: &str| {
            map(
                &serde_json::from_str(s).unwrap(),
                Some("default"),
                &HashSet::from(["t3".to_string()]),
            )
        };
        let text = m(
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"ok"}]}}"#,
        );
        assert_eq!(text.len(), 1);
        assert_eq!(text[0].1["text"], "ok");
        let call = m(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
        );
        assert_eq!(
            (call[0].0, call[0].1["name"].clone()),
            (EventKind::ToolCall, json!("Bash"))
        );
        let res = m(
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"x","is_error":true}]}}"#,
        );
        assert_eq!(
            (res[0].0, res[0].1["is_error"].clone()),
            (EventKind::ToolResult, json!(true))
        );
        let done = m(
            r#"{"type":"result","is_error":false,"permission_denials":[{"tool_name":"Write","tool_use_id":"t2"}]}"#,
        );
        assert_eq!(done.len(), 1);
        assert!(done[0].1["message"].as_str().unwrap().contains("Write"));
        // A deny the user already gave is not reported again as a mode denial.
        let done = m(
            r#"{"type":"result","is_error":false,"permission_denials":[{"tool_name":"Write","tool_use_id":"t3"}]}"#,
        );
        assert!(done.is_empty());
        assert!(m(r#"{"type":"system","subtype":"hook_started"}"#).is_empty());
    }

    // Lines of a recorded claude 2.1.337 turn (haiku-5-5, "reply ok"), without the session noise.
    const ASSISTANT: &str = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_011","type":"message","role":"assistant","content":[{"type":"text","text":"ok"}],"stop_reason":null,"usage":{"input_tokens":2,"cache_creation_input_tokens":92369,"cache_read_input_tokens":14270,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":92369},"output_tokens":4,"service_tier":"standard","inference_geo":"global","speed":"standard"}},"parent_tool_use_id":null}"#;
    const RATE_LIMIT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796427600,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":0.75,"resetsAt":1796427600,"status":"allowed"},"seven_day":{"utilization":0.18,"resetsAt":1796810400,"status":"allowed"}}}}"#;
    const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.09309350000000001,"usage":{"input_tokens":2,"cache_creation_input_tokens":92369,"cache_read_input_tokens":14270,"output_tokens":4},"modelUsage":{"claude-haiku-5-5":{"inputTokens":2,"outputTokens":4,"cacheReadInputTokens":14270,"cacheCreationInputTokens":92369,"webSearchRequests":0,"costUSD":0.09309350000000001,"contextWindow":1000000,"maxOutputTokens":128000,"thinkingTokens":0,"canonicalModel":"claude-haiku-5-5","costBasis":"list"}},"permission_denials":[],"terminal_reason":"completed","model_usage_since_last_result":{"claude-haiku-5-5":{"inputTokens":2,"outputTokens":4,"cacheReadInputTokens":14270,"cacheCreationInputTokens":92369,"costUSD":0.09309350000000001,"contextWindow":1000000}}}"#;

    fn json(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn context_is_what_the_last_call_read() {
        assert_eq!(
            context_of(&json(ASSISTANT)["message"]),
            Some(("claude-haiku-5-5", 2 + 92369 + 14270))
        );
        // The CLI's own error messages carry no usage.
        let synthetic = json(r#"{"message":{"model":"<synthetic>","usage":{"input_tokens":0}}}"#);
        assert_eq!(context_of(&synthetic["message"]), None);
    }

    #[test]
    fn rate_limit_windows_in_percent_with_their_reset() {
        let l = limits_of(&json(RATE_LIMIT)["rate_limit_info"]);
        assert_eq!(l.len(), 2);
        let five = l.iter().find(|l| l.window == "five_hour").unwrap();
        assert_eq!(
            (
                five.provider.as_str(),
                five.used_pct,
                five.resets_at,
                five.status.as_str(),
                five.overage
            ),
            ("claude", 75.0, 1796427600, "allowed", false)
        );
        assert_eq!(
            l.iter().find(|l| l.window == "seven_day").unwrap().used_pct,
            18.0
        );
        // No unified windows (or a utilization of 0.57 that is 56.999... in floats): the one window named.
        let l = limits_of(&json(
            r#"{"status":"allowed_warning","resetsAt":5,"rateLimitType":"seven_day","utilization":0.57,"isUsingOverage":true}"#,
        ));
        assert_eq!(
            (
                l[0].window.as_str(),
                l[0].used_pct,
                l[0].status.as_str(),
                l[0].overage
            ),
            ("seven_day", 57.0, "allowed_warning", true)
        );
        assert!(limits_of(&json(r#"{"status":"allowed"}"#)).is_empty());
        // The SDK's rejection (docs: `status`, `resetsAt`, `rateLimitType`; utilization optional).
        let l = limits_of(&json(
            r#"{"status":"rejected","resetsAt":1796427600,"rateLimitType":"five_hour","overageStatus":"rejected"}"#,
        ));
        assert_eq!(
            (
                l[0].window.as_str(),
                l[0].used_pct,
                l[0].status.as_str(),
                l[0].resets_at
            ),
            ("five_hour", 100.0, "rejected", 1796427600)
        );
    }

    #[test]
    fn a_result_gives_the_cost_by_model_and_the_context_window() {
        let (spent, window) = spent_of(&json(RESULT), Some("claude-haiku-5-5[1m]"));
        assert_eq!(window, Some(1_000_000));
        let [s] = &spent[..] else { panic!("one model") };
        assert_eq!(
            (
                s.model.as_str(),
                s.input,
                s.output,
                s.cache_read,
                s.cache_write
            ),
            ("claude-haiku-5-5", 2, 4, 14270, 92369)
        );
        assert!((s.cost_usd - 0.0930935).abs() < 1e-9);
        // Another model than the main one's does not give the window; an empty turn costs nothing.
        assert_eq!(spent_of(&json(RESULT), Some("claude-opus-5-5")).1, None);
        let empty = json(r#"{"type":"result","model_usage_since_last_result":{}}"#);
        assert!(spent_of(&empty, None).0.is_empty());
    }

    #[test]
    fn a_retry_says_how_far_it_is() {
        let v = json(
            r#"{"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"retry_delay_ms":3500,"error_status":429,"error":"rate_limit"}"#,
        );
        assert_eq!(retry_note(&v), "attempt 2/10 · rate_limit · in 4s");
    }

    #[test]
    fn a_top_level_rejection_holds_even_when_the_windows_say_allowed() {
        let info = json(
            r#"{"status":"rejected","resetsAt":1796427600,"rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"status":"allowed","utilization":0.4,"resetsAt":1796420000},"seven_day":{"status":"allowed","utilization":0.2,"resetsAt":1796900000}}}"#,
        );
        assert_eq!(rejected_reset_of(&info), Some(1_796_427_600));
        let l = limits_of(&info);
        let five = l.iter().find(|w| w.window == "five_hour").unwrap();
        assert_eq!(
            (five.status.as_str(), five.used_pct, five.resets_at),
            ("rejected", 100.0, 1_796_427_600)
        );
        assert_eq!(l.len(), 2);
        assert_eq!(
            l.iter().find(|w| w.window == "seven_day").unwrap().status,
            "allowed"
        );
        // Only the top-level status counts as a rejection of the turn.
        assert_eq!(
            rejected_reset_of(&json(r#"{"status":"allowed","resetsAt":1796427600}"#)),
            None
        );
    }

    fn hub(name: &str) -> std::sync::Arc<Hub> {
        let d = std::env::temp_dir().join(format!("claude-limit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Hub::open(&d.join("ripd.db")).unwrap()
    }

    fn rejected_window(provider: &str, resets_at: i64) -> Limit {
        Limit {
            provider: provider.into(),
            window: "five_hour".into(),
            used_pct: 100.0,
            resets_at,
            status: "rejected".into(),
            overage: false,
        }
    }

    fn failed(text: &str) -> Value {
        json!({"type": "result", "is_error": true, "result": text})
    }

    #[tokio::test]
    async fn only_a_usage_limit_gets_a_resume() {
        let hub = hub("only");
        let soon = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 600;
        // A window of Claude is rejected now, and another provider's too.
        hub.set_limits(&[
            rejected_window("claude", soon),
            rejected_window("grok", soon + 5),
        ])
        .unwrap();
        // A failure that names no limit, with no rejection in its turn: not waited for.
        assert_eq!(
            limit_reset(&hub, &failed("API Error: 500 overloaded"), None),
            None
        );
        assert_eq!(
            limit_reset(
                &hub,
                &json!({"type": "result", "is_error": false}),
                Some(soon)
            ),
            None
        );
        // The text names a limit but no time: the rejected window of Claude, not Grok's.
        assert_eq!(
            limit_reset(&hub, &failed("You've hit your limit · resets 3pm"), None),
            Some(soon)
        );
        // A time in the text wins; a rejection of this turn counts without any phrase.
        assert_eq!(
            limit_reset(
                &hub,
                &failed("Claude AI usage limit reached|1796427600"),
                Some(soon)
            ),
            Some(1_796_427_600)
        );
        assert_eq!(
            limit_reset(&hub, &failed("something broke"), Some(soon + 1)),
            Some(soon + 1)
        );
        // Only another provider's window is rejected: nothing to wait for.
        let hub = self::hub("other");
        hub.set_limits(&[rejected_window("grok", soon)]).unwrap();
        assert_eq!(
            limit_reset(&hub, &failed("You've hit your limit"), None),
            None
        );
    }
}
