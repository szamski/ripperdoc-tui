//! Agent Client Protocol adapter (https://agentclientprotocol.com): JSON-RPC over the agent's stdio.
//! Vendor extension methods (e.g. Grok's `_x.ai/*`) are ignored.

use crate::hub::{Cmd, Hub, Msg, Spent, command_entry, image_data, tool_label};
use crate::proc::{Lines, Proc};
use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{AgentCommands, Decision, EventKind, Provider, Rpc, State, Thread};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::ChildStdin, sync::mpsc, time::Instant};

async fn write(stdin: &mut ChildStdin, m: &Rpc) -> Result<()> {
    stdin
        .write_all(format!("{}\n", serde_json::to_string(m)?).as_bytes())
        .await?;
    Ok(())
}

/// The next message of the agent; its end (the process ended, or closed stdout) is an error.
async fn read_msg(child: &mut Proc, lines: &mut Lines) -> Result<Rpc> {
    loop {
        let line = child
            .read(lines)
            .await?
            .ok_or_else(|| anyhow!("agent closed stdout"))?;
        if let Ok(m) = serde_json::from_str(&line) {
            return Ok(m);
        }
    }
}

/// Send a request and wait for its response; anything else the agent says meanwhile (including a
/// `session/load` history replay) is dropped, except the list of commands the agent offers: grok
/// sends it before it answers `session/new`. The inner `Err` is the agent rejecting the request.
#[allow(clippy::too_many_arguments)]
async fn call(
    hub: &Hub,
    thread: &str,
    child: &mut Proc,
    stdin: &mut ChildStdin,
    lines: &mut Lines,
    id: i64,
    method: &str,
    params: Value,
) -> Result<Result<Value, String>> {
    write(stdin, &Rpc::request(id, method, params)).await?;
    loop {
        let m = read_msg(child, lines).await?;
        if m.method.as_deref() == Some("session/update") {
            commands_update(hub, thread, &m.params.unwrap_or_default()["update"])?;
            continue;
        }
        if m.method.is_none() && m.id == Some(json!(id)) {
            return Ok(match m.error {
                Some(e) => Err(format!("{method} failed: {}", e.message)),
                None => Ok(m.result.unwrap_or(Value::Null)),
            });
        }
    }
}

pub async fn run(hub: &Hub, t: Thread, rx: mpsc::Receiver<Cmd>) -> Result<()> {
    let Provider::Acp { command } = &t.provider else {
        unreachable!()
    };
    let (mut child, stdin, lines, mut errs) = crate::proc::spawn(
        hub.agent_command(&t, &command[0])
            .args(&command[1..])
            .current_dir(&t.cwd),
    )
    .with_context(|| format!("spawning {}", command[0]))?;
    let ended = drive(hub, t, rx, &mut child, stdin, lines).await;
    if let Err(e) = ended {
        // A failure says what the agent wrote to stderr (the group goes first: its pipe then ends).
        child.kill().await;
        let tail = errs.tail().await;
        return Err(if tail.is_empty() {
            e
        } else {
            anyhow!("{e:#}\nagent stderr: {tail}")
        });
    }
    Ok(())
}

async fn drive(
    hub: &Hub,
    t: Thread,
    mut rx: mpsc::Receiver<Cmd>,
    child: &mut Proc,
    mut stdin: ChildStdin,
    mut lines: Lines,
) -> Result<()> {
    // fs/terminal are declared unsupported, so the agent must use its own tools.
    let caps = json!({"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false});
    let handshake = Duration::from_secs(60);
    let init = tokio::time::timeout(handshake, call(hub, &t.id, child, &mut stdin, &mut lines, 1, "initialize", json!({"protocolVersion": 1, "clientCapabilities": caps, "clientInfo": {"name": "ripd", "version": env!("CARGO_PKG_VERSION")}})))
        .await
        .context("ACP handshake timed out")??
        .map_err(|e| anyhow!(e))?;
    let mut next_id = 2;
    let mut session_id = None;
    // Coordinators get ripd's MCP server (stdio entry: name, command, args, env).
    let mcp: Vec<Value> = hub
        .mcp_server(&t)
        .map(|(command, args, _)| json!({"name": "ripd", "command": command, "args": args, "env": []}))
        .into_iter()
        .collect();
    // Images only go to an agent that said it takes them; any other gets the path in the text.
    let images = init["agentCapabilities"]["promptCapabilities"]["image"] == true;
    if let Some(prev) = &t.provider_session {
        if init["agentCapabilities"]["loadSession"] == true {
            let params = json!({"sessionId": prev, "cwd": t.cwd, "mcpServers": mcp});
            let load = tokio::time::timeout(
                handshake,
                call(
                    hub,
                    &t.id,
                    child,
                    &mut stdin,
                    &mut lines,
                    next_id,
                    "session/load",
                    params,
                ),
            )
            .await;
            next_id += 1;
            match load {
                Ok(Ok(Ok(r))) => {
                    set_model(hub, &t.id, &r)?;
                    session_id = Some(prev.clone());
                }
                Ok(Ok(Err(e))) => {
                    hub.arm_seed(&t.id)?;
                    hub.emit(
                        &t.id,
                        EventKind::Error,
                        json!({"message": format!("{e}; started a new session")}),
                    )?;
                }
                // The agent died or hung inside load; forget the session so the next send is not stuck on it.
                Ok(Err(e)) => {
                    hub.clear_session(&t.id)?;
                    return Err(e.context("session/load"));
                }
                Err(_) => {
                    hub.clear_session(&t.id)?;
                    bail!("session/load timed out");
                }
            }
        } else {
            hub.arm_seed(&t.id)?;
            hub.emit(
                &t.id,
                EventKind::Info,
                json!({"message": "agent cannot load sessions; started a new session"}),
            )?;
        }
    }
    let session_id = match session_id {
        Some(s) => s,
        None => {
            let id = next_id;
            next_id += 1;
            let s = tokio::time::timeout(
                handshake,
                call(
                    hub,
                    &t.id,
                    child,
                    &mut stdin,
                    &mut lines,
                    id,
                    "session/new",
                    json!({"cwd": t.cwd, "mcpServers": mcp}),
                ),
            )
            .await
            .context("ACP handshake timed out")??
            .map_err(|e| anyhow!(e))?;
            set_model(hub, &t.id, &s)?;
            s["sessionId"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| anyhow!("session/new returned no sessionId"))?
        }
    };
    hub.set_session(&t.id, &session_id)?;

    let mut prompt_id = None;
    // `session/cancel` is out for the turn in flight; `steer` is the message that replaces it.
    let mut cancelling = false;
    let mut steer: Option<Msg> = None;
    // The agent message being streamed in chunks; see `flush`.
    let mut said = String::new();
    // approval request_id -> (agent's JSON-RPC id, permission options, the tool's name and input
    // as `rules` knows them, for "always allow")
    let mut pending: HashMap<String, (Value, Vec<Value>, String, Value)> = HashMap::new();
    // Sessions of running subagents (announced by the agent before they say anything), and the
    // calls of the tool that starts them: those are shown as the subagent, not as a tool.
    let mut children: HashSet<String> = HashSet::new();
    let mut spawn_calls: HashSet<String> = HashSet::new();

    // Armed from the end of the last turn, not from the last byte: agents emit unrelated chatter.
    let mut deadline = Instant::now() + hub.idle;
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(Cmd::Send(m)) => {
                    prompt(hub, &t.id, &mut stdin, &m, images, &t.cwd, &session_id, &mut next_id, &mut prompt_id).await?;
                    deadline = Instant::now() + hub.idle;
                }
                Some(Cmd::Steer(m)) if prompt_id.is_none() => {
                    // The turn ended while the request was on its way: just start the next one.
                    hub.set_state(&t.id, State::Running)?;
                    prompt(hub, &t.id, &mut stdin, &m, images, &t.cwd, &session_id, &mut next_id, &mut prompt_id).await?;
                    deadline = Instant::now() + hub.idle;
                }
                Some(Cmd::Interrupt) if prompt_id.is_none() => {}
                Some(cmd @ (Cmd::Steer(_) | Cmd::Interrupt)) => {
                    // ACP cannot inject into a turn: `session/cancel` ends it (the prompt request is
                    // answered with `stopReason: cancelled`), and a steer sends its message then.
                    // Permission requests still open are answered as cancelled, as the protocol asks.
                    let open = !pending.is_empty();
                    for (_, (id, ..)) in pending.drain() {
                        write(&mut stdin, &Rpc::ok(id, json!({"outcome": {"outcome": "cancelled"}}))).await?;
                    }
                    if open {
                        hub.set_state(&t.id, State::Running)?;
                    }
                    write(&mut stdin, &Rpc::notification("session/cancel", json!({"sessionId": session_id}))).await?;
                    cancelling = true;
                    if let Cmd::Steer(m) = cmd {
                        steer = Some(m);
                    }
                }
                Some(Cmd::Approval { request_id, decision, always, .. }) => match pending.remove(&request_id) {
                    Some((id, options, tool, input)) => {
                        if always && decision == Decision::Allow && !tool.is_empty() {
                            let rule = rip_proto::rules::rule_for(&tool, &input);
                            match hub.add_rule(&t.project, &rule) {
                                Ok(()) => hub.emit(&t.id, EventKind::Info, json!({"message": format!("always allowed: {rule}")}))?,
                                Err(e) => hub.emit(&t.id, EventKind::Error, json!({"message": format!("could not save {rule}: {e}")}))?,
                            };
                        }
                        write(&mut stdin, &Rpc::ok(id, outcome(&options, decision))).await?;
                        if pending.is_empty() {
                            hub.set_state(&t.id, State::Running)?;
                        }
                    }
                    None => { hub.emit(&t.id, EventKind::Error, json!({"message": format!("unknown approval request {request_id}")}))?; }
                },
                // ACP has no AskUserQuestion: `Hub::answer` finds no question among its requests.
                Some(Cmd::Answer { .. }) => {}
                // Tools ask for approval in claude threads only (`Hub::ask` checks): dropping the
                // reply denies it.
                Some(Cmd::Ask { .. }) => {}
                // Switched to full access while these waited.
                Some(Cmd::Recheck) => {
                    let ok: Vec<String> = pending.iter().filter(|(_, (.., tool, _))| hub.mode_allows(&t.id, tool)).map(|(rid, _)| rid.clone()).collect();
                    for rid in &ok {
                        if let Some((id, options, ..)) = pending.remove(rid) {
                            write(&mut stdin, &Rpc::ok(id, outcome(&options, Decision::Allow))).await?;
                        }
                    }
                    if !ok.is_empty() && pending.is_empty() {
                        hub.set_state(&t.id, State::Running)?;
                    }
                }
                None => {
                    child.kill().await;
                    return Ok(());
                }
            },
            _ = tokio::time::sleep_until(deadline) => {
                // A subagent may still be at work in the background: not for idleness to end.
                if children.is_empty() && hub.retire(&t.id) {
                    child.kill().await;
                    return Ok(());
                }
                deadline = Instant::now() + hub.idle;
            }
            m = read_msg(child, &mut lines) => {
                let m = match m {
                    Ok(m) => m,
                    Err(e) => {
                        flush(hub, &t.id, &mut said)?;
                        return Err(e);
                    }
                };
                match (m.method.as_deref(), m.id) {
                    (Some("session/request_permission"), Some(id)) => {
                        flush(hub, &t.id, &mut said)?;
                        let p = m.params.unwrap_or_default();
                        let request_id = id.as_str().map_or_else(|| id.to_string(), String::from);
                        let options = p["options"].as_array().cloned().unwrap_or_default();
                        let (tool, input) = rule_tool(&p["toolCall"]);
                        // Full access now (a switch mid-turn counts): the agent is not to wait for
                        // anybody (it may ask even with `--always-approve`). Or covered by a rule
                        // the user saved with "always allow": no question.
                        if hub.mode_allows(&t.id, &tool) || !tool.is_empty() && (hub.rule_allows(&t.project, &tool, &input) || hub.terminal_allows(&t.id, &tool, &input)) {
                            write(&mut stdin, &Rpc::ok(id, outcome(&options, Decision::Allow))).await?;
                            continue;
                        }
                        pending.insert(request_id.clone(), (id, options, tool, input));
                        hub.emit(&t.id, EventKind::ApprovalRequest, json!({"request_id": request_id, "tool_call": p["toolCall"], "options": p["options"]}))?;
                        hub.set_state(&t.id, State::AwaitingApproval)?;
                    }
                    (Some(method), Some(id)) => {
                        write(&mut stdin, &Rpc::err(id, -32601, format!("{method} is not supported"))).await?;
                    }
                    // The usage of a finished turn (`isReplay` ones were counted when they happened).
                    (Some("_x.ai/session/update"), None) => {
                        let params = m.params.unwrap_or_default();
                        let u = &params["update"];
                        if u["sessionUpdate"] == "turn_completed"
                            && params["sessionId"] == session_id.as_str()
                            && params["_meta"]["isReplay"] != true
                        {
                            hub.add_spent(&t.id, &spent_of(&u["usage"], t.model.as_deref()), None)?;
                        }
                    }
                    (Some("_x.ai/session_notification"), None) => {
                        let params = m.params.unwrap_or_default();
                        if let Some(p) = subagent_event(&params["update"], &mut children) {
                            hub.emit(&t.id, EventKind::Task, p)?;
                        }
                    }
                    (Some("session/update"), None) => {
                        let params = m.params.unwrap_or_default();
                        let u = &params["update"];
                        let call = u["toolCallId"].as_str().unwrap_or_default();
                        if let Some(sub) = params["sessionId"].as_str().filter(|s| children.contains(*s)) {
                            // What a subagent does goes to its block; its chatter goes nowhere.
                            if let Some((kind, mut payload)) = map_update(u) {
                                payload["parent"] = json!(sub);
                                hub.emit(&t.id, kind, payload)?;
                            }
                            continue;
                        }
                        if commands_update(hub, &t.id, u)? {
                            continue;
                        }
                        // The context of the main agent: tokens in it and its window.
                        if u["sessionUpdate"] == "usage_update" {
                            if let (Some(used), Some(size)) = (u["used"].as_u64(), u["size"].as_u64()) {
                                hub.set_window(&t.id, used, size)?;
                            }
                            continue;
                        }
                        if is_spawn(u) {
                            spawn_calls.insert(call.into());
                        }
                        if spawn_calls.contains(call) {
                            continue;
                        }
                        let chunk = u["content"]["text"].as_str().filter(|_| u["content"]["type"] == "text");
                        match (u["sessionUpdate"].as_str(), chunk) {
                            // The chunks of a message are one stored event, written when it is over.
                            (Some("agent_message_chunk"), Some(s)) => {
                                said.push_str(s);
                                hub.set_activity(&t.id, "writing", None);
                                hub.delta(&t.id, "text", s);
                            }
                            (Some("agent_thought_chunk"), Some(s)) => {
                                hub.set_activity(&t.id, "thinking", None);
                                hub.delta(&t.id, "thinking", s);
                            }
                            _ => {
                                if let Some((kind, payload)) = map_update(u) {
                                    flush(hub, &t.id, &mut said)?;
                                    match kind {
                                        EventKind::ToolCall => hub.set_activity(&t.id, "tool", Some(tool_label(&payload["name"], &payload["input"]))),
                                        _ => hub.set_activity(&t.id, "thinking", None),
                                    }
                                    hub.emit(&t.id, kind, payload)?;
                                }
                            }
                        }
                    }
                    (None, Some(id)) if prompt_id.is_some_and(|p| id == json!(p)) => {
                        flush(hub, &t.id, &mut said)?;
                        prompt_id = None;
                        deadline = Instant::now() + hub.idle;
                        let stopped = m.result.as_ref().is_some_and(|r| r["stopReason"] == "cancelled");
                        if let Some(next) = steer.take() {
                            // The thread stays Running: the steering message is the next turn.
                            cancelling = false;
                            hub.set_activity(&t.id, "thinking", None);
                            prompt(hub, &t.id, &mut stdin, &next, images, &t.cwd, &session_id, &mut next_id, &mut prompt_id).await?;
                        } else if std::mem::take(&mut cancelling) || stopped {
                            // Some agents answer a cancelled prompt with an error: the user's doing.
                            hub.emit(&t.id, EventKind::Info, json!({"message": "interrupted"}))?;
                            hub.set_state(&t.id, State::Idle)?;
                        } else {
                            match m.error {
                                Some(e) => {
                                    hub.emit(&t.id, EventKind::Error, json!({"message": e.message}))?;
                                    hub.set_state(&t.id, State::Failed)?;
                                }
                                None => hub.set_state(&t.id, State::Idle)?,
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// `text` with `note` in front. Not in front of a slash command: the agent takes it for one only at
/// the start of the text.
fn with_note(note: Option<&str>, text: String) -> String {
    match note {
        Some(n) if !text.starts_with('/') => format!("{n}\n\n{text}"),
        _ => text,
    }
}

/// `session/prompt` with the message: its text (and the paths of files the agent cannot take as
/// content) and, for an agent that takes images, the images.
#[allow(clippy::too_many_arguments)]
async fn prompt(
    hub: &Hub,
    thread: &str,
    stdin: &mut ChildStdin,
    m: &Msg,
    images: bool,
    cwd: &str,
    session_id: &str,
    next_id: &mut i64,
    prompt_id: &mut Option<i64>,
) -> Result<()> {
    let text = with_note(
        hub.acp_rx_note(),
        m.with_paths(&hub.seeded(thread, m.text.clone())?, images),
    );
    let mut blocks = vec![json!({"type": "text", "text": text})];
    blocks.extend(mentions(&m.text, cwd));
    if images {
        for f in m.files.iter().filter(|f| f.is_image()) {
            match image_data(f).await {
                Ok(data) => blocks.push(json!({"type": "image", "data": data, "mimeType": f.mime})),
                Err(e) => {
                    hub.emit(
                        thread,
                        EventKind::Error,
                        json!({"message": format!("cannot read {}: {e}", f.path)}),
                    )?;
                }
            }
        }
    } else if m.files.iter().any(|f| f.is_image()) {
        hub.emit(thread, EventKind::Info, json!({"message": "this agent does not take images: the file path was added to the message instead"}))?;
    }
    *prompt_id = Some(*next_id);
    let p = json!({"sessionId": session_id, "prompt": blocks});
    write(stdin, &Rpc::request(*next_id, "session/prompt", p)).await?;
    *next_id += 1;
    Ok(())
}

/// The `@path` words of a message (after whitespace, `@"with spaces"` too) that name a file inside
/// the thread's directory, as `resource_link` blocks (every ACP agent takes those); the text keeps
/// the mention. A path that leaves the directory, or names no regular file, stays plain text.
fn mentions(text: &str, cwd: &str) -> Vec<Value> {
    let Ok(root) = std::path::Path::new(cwd).canonicalize() else {
        return vec![];
    };
    let mut seen = HashSet::new();
    let mut out = vec![];
    for (i, _) in text.match_indices('@') {
        if !text[..i].is_empty() && !text[..i].ends_with(char::is_whitespace) {
            continue;
        }
        let r = &text[i + 1..];
        let word = match r.strip_prefix('"') {
            Some(q) => q.split('"').next().unwrap_or_default(),
            None => r.split(char::is_whitespace).next().unwrap_or_default(),
        };
        // `see @a.rs.` : the sentence's punctuation is not part of the name.
        let found = [
            word,
            word.trim_end_matches([',', '.', ';', ':', '!', '?', ')']),
        ]
        .into_iter()
        .filter(|w| !w.is_empty())
        .find_map(|w| Some((w, root.join(w).canonicalize().ok()?)))
        .filter(|(_, p)| p.starts_with(&root) && p.is_file());
        if let Some((w, p)) = found
            && seen.insert(p.clone())
            && out.len() < 20
        {
            let uri = p
                .display()
                .to_string()
                .replace('%', "%25")
                .replace(' ', "%20");
            out.push(json!({"type": "resource_link", "uri": format!("file://{uri}"), "name": w}));
        }
    }
    out
}

/// Store the message the chunks added up to (if it says anything).
fn flush(hub: &Hub, thread: &str, said: &mut String) -> Result<()> {
    let text = std::mem::take(said);
    if !text.trim().is_empty() {
        hub.emit(
            thread,
            EventKind::AgentText,
            json!({"text": text, "whole": true}),
        )?;
    }
    Ok(())
}

fn map_update(u: &Value) -> Option<(EventKind, Value)> {
    match u["sessionUpdate"].as_str()? {
        "tool_call" => Some((
            EventKind::ToolCall,
            json!({"id": u["toolCallId"], "name": u["title"], "input": u["rawInput"]}),
        )),
        // Intermediate updates (in_progress, streamed output) are dropped; only the final one is a result.
        "tool_call_update" if matches!(u["status"].as_str(), Some("completed" | "failed")) => {
            Some((
                EventKind::ToolResult,
                json!({"id": u["toolCallId"], "content": u["content"], "is_error": u["status"] == "failed"}),
            ))
        }
        _ => None,
    }
}

/// ACP has no subagents of its own; Grok announces them in `_x.ai/session_notification`
/// (`subagent_spawned` / `subagent_finished`, keyed by the id of the subagent session) and tags
/// the tool that spawns one with `_meta["x.ai/tool"].kind == "task"`.
fn subagent_event(u: &Value, children: &mut HashSet<String>) -> Option<Value> {
    let id = u["subagent_id"].as_str()?;
    match u["sessionUpdate"].as_str()? {
        "subagent_spawned" => {
            children.insert(u["child_session_id"].as_str().unwrap_or(id).into());
            Some(
                json!({"id": id, "status": "running", "description": u["description"], "background": false}),
            )
        }
        "subagent_finished" => {
            children.remove(u["child_session_id"].as_str().unwrap_or(id));
            let status = match u["status"].as_str() {
                Some("completed") => "completed",
                Some("failed" | "error") => "failed",
                _ => "stopped",
            };
            Some(
                json!({"id": id, "status": status, "duration_ms": u["duration_ms"], "tools": u["tool_calls"]}),
            )
        }
        _ => None,
    }
}

/// The `usage` of Grok's `turn_completed`, per model (else the total, under the thread's model).
/// Its `inputTokens` is the whole prompt, the cached part included; cost is in ticks of 1e-10 USD.
// Codex: not installed here, nothing verified; codex-acp forwards only `usage_update` (context
// size), its rate limits and token counts do not reach an ACP client.
fn spent_of(u: &Value, model: Option<&str>) -> Vec<Spent> {
    let one = |model: &str, m: &Value| {
        let n = |k: &str| m[k].as_u64().unwrap_or(0);
        Spent {
            model: model.into(),
            input: n("inputTokens").saturating_sub(n("cachedReadTokens")),
            output: n("outputTokens"),
            cache_read: n("cachedReadTokens"),
            cache_write: n("cacheCreationTokens"),
            cost_usd: m["costUsdTicks"].as_f64().unwrap_or(0.0) / 1e10,
        }
    };
    match u["modelUsage"].as_object().filter(|m| !m.is_empty()) {
        Some(models) => models.iter().map(|(k, m)| one(k, m)).collect(),
        None if u.is_object() => vec![one(model.unwrap_or("unknown"), u)],
        None => vec![],
    }
}

fn is_spawn(u: &Value) -> bool {
    u["_meta"]["x.ai/tool"]["kind"] == "task"
}

/// An `available_commands_update` (slash commands and skills; the agent sends it again when they
/// change): stored for the prompt's completion. `true` when `u` was one.
fn commands_update(hub: &Hub, thread: &str, u: &Value) -> Result<bool> {
    if u["sessionUpdate"] != "available_commands_update" {
        return Ok(false);
    }
    let commands = u["availableCommands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let skill = c["_meta"]["path"]
                .as_str()
                .is_some_and(|p| p.ends_with("SKILL.md"));
            Some(command_entry(
                c["name"].as_str()?,
                c["description"].as_str(),
                c["input"]["hint"].as_str(),
                skill,
            ))
        })
        .collect();
    hub.set_commands(
        thread,
        &AgentCommands {
            commands,
            mcp: vec![],
        },
    )?;
    Ok(true)
}

/// The model of a `session/new` or `session/load` answer (`models.currentModelId`), when given.
fn set_model(hub: &Hub, thread: &str, answer: &Value) -> Result<()> {
    if let Some(m) = answer["models"]["currentModelId"].as_str() {
        hub.set_model(thread, m)?;
    }
    Ok(())
}

/// The tool of a permission request by the names `rip_proto::rules` knows (a command to run is
/// `Bash`, a fetch `WebFetch`), and its input; any other tool is its title.
fn rule_tool(call: &Value) -> (String, Value) {
    let input = call["rawInput"].clone();
    match call["kind"].as_str() {
        Some("execute") if input["command"].is_string() => ("Bash".into(), input),
        Some("fetch") if input["url"].is_string() => ("WebFetch".into(), input),
        _ => (call["title"].as_str().unwrap_or_default().into(), input),
    }
}

/// Pick the agent's own option of the right kind; with none to match, cancel rather than guess.
fn outcome(options: &[Value], d: Decision) -> Value {
    let kinds = match d {
        Decision::Allow => ["allow_once", "allow_always"],
        Decision::Deny => ["reject_once", "reject_always"],
    };
    kinds
        .iter()
        .find_map(|k| options.iter().find(|o| o["kind"] == *k))
        .map_or_else(
            || json!({"outcome": {"outcome": "cancelled"}}),
            |o| json!({"outcome": {"outcome": "selected", "optionId": o["optionId"]}}),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    // `usage` of a recorded grok 1.0.100 `turn_completed`.
    const USAGE: &str = r#"{"inputTokens":36720,"outputTokens":33,"totalTokens":36753,"cachedReadTokens":2176,"cacheCreationTokens":0,"reasoningTokens":32,"modelCalls":1,"apiDurationMs":3678,"costUsdTicks":703740000,"modelUsage":{"grok-4.7-build":{"inputTokens":36720,"outputTokens":33,"totalTokens":36753,"cachedReadTokens":2176,"cacheCreationTokens":0,"reasoningTokens":32,"modelCalls":1,"apiDurationMs":3678,"costUsdTicks":703740000}},"numTurns":1}"#;

    #[test]
    fn grok_turn_usage_is_tokens_without_the_cache_and_ticks_as_dollars() {
        let u: Value = serde_json::from_str(USAGE).unwrap();
        let spent = spent_of(&u, None);
        let [s] = &spent[..] else { panic!("one model") };
        assert_eq!(
            (
                s.model.as_str(),
                s.input,
                s.output,
                s.cache_read,
                s.cache_write
            ),
            ("grok-4.7-build", 36720 - 2176, 33, 2176, 0)
        );
        assert!((s.cost_usd - 0.070374).abs() < 1e-12);
        // Without the per-model part the total is the thread's model; without usage, nothing.
        let mut total = u.clone();
        total.as_object_mut().unwrap().remove("modelUsage");
        assert_eq!(spent_of(&total, Some("grok-x"))[0].model, "grok-x");
        assert!(spent_of(&Value::Null, None).is_empty());
    }

    #[test]
    fn the_rx_note_goes_in_front_of_a_message_but_not_of_a_slash_command() {
        let note = Some("[note]");
        assert_eq!(with_note(note, "fix it".into()), "[note]\n\nfix it");
        assert_eq!(with_note(note, "/compact now".into()), "/compact now");
        assert_eq!(with_note(None, "fix it".into()), "fix it");
    }
}
