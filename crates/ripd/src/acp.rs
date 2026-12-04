//! Agent Client Protocol adapter (https://agentclientprotocol.com): JSON-RPC over the agent's stdio.
//! Vendor extension methods (e.g. Grok's `_x.ai/*`) are ignored.

use crate::hub::{Cmd, Hub};
use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{Decision, EventKind, Provider, Rpc, State, Thread};
use serde_json::{Value, json};
use std::{collections::HashMap, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{ChildStdin, ChildStdout, Command},
    sync::mpsc,
};

async fn write(stdin: &mut ChildStdin, m: &Rpc) -> Result<()> {
    stdin
        .write_all(format!("{}\n", serde_json::to_string(m)?).as_bytes())
        .await?;
    Ok(())
}

async fn read(lines: &mut Lines<BufReader<ChildStdout>>) -> Result<Rpc> {
    loop {
        let line = lines
            .next_line()
            .await?
            .ok_or_else(|| anyhow!("agent closed stdout"))?;
        if let Ok(m) = serde_json::from_str(&line) {
            return Ok(m);
        }
    }
}

/// Send a request and wait for its response; anything else the agent says meanwhile is dropped.
async fn call(
    stdin: &mut ChildStdin,
    lines: &mut Lines<BufReader<ChildStdout>>,
    id: i64,
    method: &str,
    params: Value,
) -> Result<Value> {
    write(stdin, &Rpc::request(id, method, params)).await?;
    loop {
        let m = read(lines).await?;
        if m.method.is_none() && m.id == Some(json!(id)) {
            return match m.error {
                Some(e) => bail!("{method} failed: {}", e.message),
                None => Ok(m.result.unwrap_or(Value::Null)),
            };
        }
    }
}

pub async fn run(hub: &Hub, t: Thread, mut rx: mpsc::Receiver<Cmd>) -> Result<()> {
    let Provider::Acp { command } = &t.provider else {
        unreachable!()
    };
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&t.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("spawning {}", command[0]))?;
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();

    // fs/terminal are declared unsupported, so the agent must use its own tools.
    let caps = json!({"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false});
    let session_id = tokio::time::timeout(Duration::from_secs(60), async {
        call(&mut stdin, &mut lines, 1, "initialize", json!({"protocolVersion": 1, "clientCapabilities": caps, "clientInfo": {"name": "ripd", "version": env!("CARGO_PKG_VERSION")}})).await?;
        let s = call(&mut stdin, &mut lines, 2, "session/new", json!({"cwd": t.cwd, "mcpServers": []})).await?;
        s["sessionId"].as_str().map(String::from).ok_or_else(|| anyhow!("session/new returned no sessionId"))
    })
    .await
    .context("ACP handshake timed out")??;
    // Informational: a restarted ripd opens a fresh ACP session (no session/load, which would replay history as events).
    hub.set_session(&t.id, &session_id)?;

    let mut next_id = 3;
    let mut prompt_id = None;
    // approval request_id -> (agent's JSON-RPC id, permission options)
    let mut pending: HashMap<String, (Value, Vec<Value>)> = HashMap::new();

    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(Cmd::Send(text)) => {
                    prompt_id = Some(next_id);
                    let p = json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]});
                    write(&mut stdin, &Rpc::request(next_id, "session/prompt", p)).await?;
                    next_id += 1;
                }
                Some(Cmd::Approval { request_id, decision }) => match pending.remove(&request_id) {
                    Some((id, options)) => {
                        write(&mut stdin, &Rpc::ok(id, outcome(&options, decision))).await?;
                        if pending.is_empty() {
                            hub.set_state(&t.id, State::Running)?;
                        }
                    }
                    None => { hub.emit(&t.id, EventKind::Error, json!({"message": format!("unknown approval request {request_id}")}))?; }
                },
                None => return Ok(()),
            },
            m = read(&mut lines) => {
                let m = m?;
                match (m.method.as_deref(), m.id) {
                    (Some("session/request_permission"), Some(id)) => {
                        let p = m.params.unwrap_or_default();
                        let request_id = id.as_str().map_or_else(|| id.to_string(), String::from);
                        let options = p["options"].as_array().cloned().unwrap_or_default();
                        pending.insert(request_id.clone(), (id, options));
                        hub.emit(&t.id, EventKind::ApprovalRequest, json!({"request_id": request_id, "tool_call": p["toolCall"], "options": p["options"]}))?;
                        hub.set_state(&t.id, State::AwaitingApproval)?;
                    }
                    (Some(method), Some(id)) => {
                        write(&mut stdin, &Rpc::err(id, -32601, format!("{method} is not supported"))).await?;
                    }
                    (Some("session/update"), None) => {
                        if let Some((kind, payload)) = map_update(&m.params.unwrap_or_default()["update"]) {
                            hub.emit(&t.id, kind, payload)?;
                        }
                    }
                    (None, Some(id)) if prompt_id.is_some_and(|p| id == json!(p)) => {
                        prompt_id = None;
                        match m.error {
                            Some(e) => {
                                hub.emit(&t.id, EventKind::Error, json!({"message": e.message}))?;
                                hub.set_state(&t.id, State::Failed)?;
                            }
                            None => hub.set_state(&t.id, State::Idle)?,
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn map_update(u: &Value) -> Option<(EventKind, Value)> {
    match u["sessionUpdate"].as_str()? {
        "agent_message_chunk" if u["content"]["type"] == "text" => {
            Some((EventKind::AgentText, json!({"text": u["content"]["text"]})))
        }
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
