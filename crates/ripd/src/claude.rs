//! Claude Code adapter: one long-lived `claude -p` process per thread, stream-json on both ends.

use crate::hub::{Cmd, Hub};
use anyhow::{Context, Result, anyhow};
use rip_proto::{EventKind, Provider, State, Thread};
use serde_json::{Value, json};
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
};

pub async fn run(hub: &Hub, t: Thread, mut rx: mpsc::Receiver<Cmd>) -> Result<()> {
    let Provider::Claude { permission_mode } = &t.provider else {
        unreachable!()
    };
    // --verbose is mandatory with -p + stream-json output.
    let mut cmd = Command::new("claude");
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ]);
    if let Some(mode) = permission_mode {
        cmd.args(["--permission-mode", mode]);
    }
    // A stored session id means an earlier process (maybe before a ripd restart) owned this thread.
    if let Some(sid) = &t.provider_session {
        cmd.args(["--resume", sid]);
    }
    let mut child = cmd
        .current_dir(&t.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("spawning claude")?;
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut session = t.provider_session.clone();

    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(Cmd::Send(text)) => {
                    let msg = json!({"type": "user", "message": {"role": "user", "content": text}});
                    stdin.write_all(format!("{msg}\n").as_bytes()).await?;
                }
                // Claude approvals need an MCP permission tool; not part of this stage.
                Some(Cmd::Approval { .. }) => {}
                None => return Ok(()),
            },
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(sid) = v["session_id"].as_str()
                    && session.as_deref() != Some(sid)
                {
                    hub.set_session(&t.id, sid)?;
                    session = Some(sid.into());
                }
                for (kind, payload) in map(&v, permission_mode.as_deref()) {
                    hub.emit(&t.id, kind, payload)?;
                }
                if v["type"] == "result" {
                    hub.set_state(&t.id, if v["is_error"] == true { State::Failed } else { State::Idle })?;
                }
            }
        }
    }
    let mut err = String::new();
    if let Some(e) = child.stderr.take() {
        let _ = e.take(2000).read_to_string(&mut err).await;
    }
    let status = child.wait().await?;
    Err(anyhow!("claude exited ({status}): {}", err.trim()))
}

/// stream-json message -> events. Thinking blocks and system noise (hooks, init, ...) are dropped.
fn map(v: &Value, permission_mode: Option<&str>) -> Vec<(EventKind, Value)> {
    let mut out = vec![];
    match v["type"].as_str() {
        Some("assistant") => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => out.push((EventKind::AgentText, json!({"text": b["text"]}))),
                    Some("tool_use") => out.push((
                        EventKind::ToolCall,
                        json!({"id": b["id"], "name": b["name"], "input": b["input"]}),
                    )),
                    _ => {}
                }
            }
        }
        Some("user") => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] == "tool_result" {
                    out.push((EventKind::ToolResult, json!({"id": b["tool_use_id"], "content": b["content"], "is_error": b["is_error"].as_bool().unwrap_or(false)})));
                }
            }
        }
        Some("result") => {
            for d in v["permission_denials"].as_array().into_iter().flatten() {
                let mode = permission_mode.unwrap_or("default");
                out.push((EventKind::Error, json!({"message": format!("tool {} was denied by permission mode '{mode}'", d["tool_name"]), "tool_use_id": d["tool_use_id"]})));
            }
            if v["is_error"] == true {
                out.push((EventKind::Error, json!({"message": v["result"]})));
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
        let m = |s: &str| map(&serde_json::from_str(s).unwrap(), Some("default"));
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
        assert!(m(r#"{"type":"system","subtype":"hook_started"}"#).is_empty());
    }
}
