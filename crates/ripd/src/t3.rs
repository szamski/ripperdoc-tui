//! Read-only view of T3 Code's state database (`docs/t3-import.md` has the schema notes). T3 is
//! running and writing to the file while we read, so it is only ever opened with `mode=ro`.

use anyhow::{Context, Result};
use rip_proto::EventKind;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

/// Tool output and input beyond this is cut when imported; clients replay events whole.
const FIELD_MAX: usize = 16 * 1024;
/// Context for a thread whose agent cannot remember its history: newest turns up to this many
/// bytes, each clipped to `TURN_MAX`.
const HISTORY_MAX: usize = 20 * 1024;
const TURN_MAX: usize = 4 * 1024;

pub fn db_path() -> PathBuf {
    std::env::var_os("RIPPERDOC_T3_DB").map_or_else(
        || {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".t3/userdata/statev2.sqlite")
        },
        PathBuf::from,
    )
}

/// `None` when T3 has no database; that is an empty list, not an error.
fn open(path: &Path) -> Result<Option<Connection>> {
    if !path.is_file() {
        return Ok(None);
    }
    let mut uri = String::from("file:");
    for &b in path.as_os_str().as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'.' | b'_' | b'-' | b'~' => {
                uri.push(b as char)
            }
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri.push_str("?mode=ro");
    let db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("opening T3 database {} read-only", path.display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.pragma_update(None, "query_only", true)?;
    Ok(Some(db))
}

pub struct Found {
    pub id: String,
    pub title: String,
    /// T3's driver name: `claudeAgent`, `grok`, `codex`, ...
    pub driver: String,
    pub updated_at: String,
    pub archived: bool,
    pub messages: u64,
    /// The provider's own session id (`nativeThreadRef.nativeId`), when T3 has one.
    pub session: Option<String>,
    pub project_root: String,
    /// Where the imported thread runs: Claude resumes a session only from the directory it ran in.
    pub cwd: String,
    pub resumable: bool,
}

impl Found {
    /// The id the imported thread's agent is resumed with; `None` means it starts a new session.
    pub fn resume_id(&self) -> Option<&str> {
        self.session.as_deref().filter(|_| self.resumable)
    }
}

fn norm(p: &str) -> String {
    std::fs::canonicalize(p).map_or_else(
        |_| p.trim_end_matches('/').to_string(),
        |c| c.display().to_string(),
    )
}

/// `~/.claude/projects/<cwd with every non-alphanumeric as '-'>/<session>.jsonl`.
fn claude_session_exists(cwd: &str, id: &str) -> bool {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    {
        return false;
    }
    let base = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude"),
        PathBuf::from,
    );
    let enc = |p: &str| -> String {
        p.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect()
    };
    [cwd.to_string(), norm(cwd)].iter().any(|c| {
        base.join("projects")
            .join(enc(c))
            .join(format!("{id}.jsonl"))
            .is_file()
    })
}

const THREADS: &str = "
    SELECT t.thread_id, t.title, COALESCE(pt.driver, t.default_provider), t.updated_at,
           t.archived_at IS NOT NULL,
           (SELECT COUNT(*) FROM orchestration_v2_projection_turn_items i
             WHERE i.thread_id = t.thread_id AND i.type IN ('user_message', 'assistant_message')),
           json_extract(pt.payload_json, '$.nativeThreadRef.nativeId'),
           json_extract(ps.payload_json, '$.cwd'),
           json_extract(t.payload_json, '$.worktreePath')
      FROM orchestration_v2_projection_threads t
      LEFT JOIN orchestration_v2_projection_provider_threads pt
        ON pt.provider_thread_id = t.active_provider_thread_id
      LEFT JOIN orchestration_v2_projection_provider_sessions ps
        ON ps.provider_session_id = pt.provider_session_id
     WHERE t.project_id IS ?1 AND t.deleted_at IS NULL
       AND COALESCE(json_extract(t.payload_json, '$.lineage.relationshipToParent'), '') <> 'subagent'
     ORDER BY t.updated_at DESC";

/// Threads of every live T3 project whose directory is `cwd` or contains it; with `all`, of every
/// live project and the threads that have none ("No project"), wherever `cwd` is. Empty threads
/// and subagent threads (work T3 itself delegated) are left out.
pub fn list(path: &Path, cwd: &str, all: bool) -> Result<Vec<Found>> {
    let Some(db) = open(path)? else {
        return Ok(vec![]);
    };
    list_in(&db, cwd, all).with_context(|| {
        format!(
            "reading T3 database {} (did its schema change?)",
            path.display()
        )
    })
}

fn list_in(db: &Connection, cwd: &str, all: bool) -> Result<Vec<Found>> {
    let cwd = norm(cwd);
    let mut projects: Vec<(Option<String>, String)> = db
        .prepare(
            "SELECT project_id, workspace_root FROM projection_projects WHERE deleted_at IS NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if all {
        // Threads without a project run in T3's scratch directory.
        let scratch = Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".t3/scratch");
        projects.push((None, scratch.display().to_string()));
    }
    let mut st = db.prepare(THREADS)?;
    let mut out = vec![];
    for (pid, root) in projects {
        let root = norm(&root);
        if !all && cwd != root && !cwd.strip_prefix(&root).is_some_and(|r| r.starts_with('/')) {
            continue;
        }
        let rows = st.query_map([&pid], |r| {
            Ok((
                Found {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    driver: r.get(2)?,
                    updated_at: r.get(3)?,
                    archived: r.get(4)?,
                    messages: r.get::<_, i64>(5)? as u64,
                    session: r.get(6)?,
                    project_root: root.clone(),
                    cwd: String::new(),
                    resumable: false,
                },
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;
        for row in rows {
            let (mut f, session_cwd, worktree) = row?;
            if f.messages == 0 {
                continue;
            }
            f.cwd = [session_cwd, worktree]
                .into_iter()
                .flatten()
                .find(|d| Path::new(d).is_dir())
                .unwrap_or_else(|| f.project_root.clone());
            f.resumable = match (f.driver.as_str(), &f.session) {
                ("claudeAgent", Some(id)) => claude_session_exists(&f.cwd, id),
                // Whether the agent still has the session is for its `session/load` to say.
                ("grok", Some(_)) => true,
                _ => false,
            };
            out.push(f);
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(out)
}

pub struct Entry {
    pub ts: i64,
    pub kind: EventKind,
    pub payload: Value,
}

/// The conversation in T3's own order: messages and the tool calls between them. Reasoning,
/// checkpoints, file-change summaries, searches and subagent items are not imported.
pub fn transcript(path: &Path, thread: &str) -> Result<Vec<Entry>> {
    let db = open(path)?.context("the T3 database is gone")?;
    let mut st = db.prepare(
        "SELECT type, status, payload_json FROM orchestration_v2_projection_turn_items
          WHERE thread_id = ?1
            AND type IN ('user_message', 'assistant_message', 'command_execution', 'dynamic_tool')
          ORDER BY ordinal, turn_item_id",
    )?;
    let rows = st.query_map([thread], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut out = vec![];
    for row in rows {
        let (ty, status, payload) = row?;
        let p: Value = serde_json::from_str(&payload).context("T3 item is not JSON")?;
        let started = p["startedAt"]
            .as_str()
            .or(p["updatedAt"].as_str())
            .and_then(iso_ms)
            .unwrap_or(0);
        let ended = p["completedAt"]
            .as_str()
            .and_then(iso_ms)
            .unwrap_or(started);
        let mut push = |ts, kind, payload| out.push(Entry { ts, kind, payload });
        match ty.as_str() {
            "user_message" | "assistant_message" => {
                let text = p["text"].as_str().unwrap_or_default();
                if !text.trim().is_empty() {
                    let kind = if ty == "user_message" {
                        EventKind::UserMsg
                    } else {
                        EventKind::AgentText
                    };
                    push(started, kind, json!({ "text": text, "whole": true }));
                }
            }
            _ => {
                let (name, input) = if ty == "command_execution" {
                    ("Bash".into(), json!({ "command": p["input"] }))
                } else {
                    (
                        p["toolName"].as_str().unwrap_or("tool").to_string(),
                        p["input"].clone(),
                    )
                };
                let id = &p["id"];
                push(
                    started,
                    EventKind::ToolCall,
                    json!({ "id": id, "name": name, "input": cap(input) }),
                );
                let failed = matches!(status.as_str(), "failed" | "cancelled" | "interrupted")
                    || p["exitCode"].as_i64().is_some_and(|c| c != 0);
                if !p["output"].is_null() || failed {
                    let content = if p["output"].is_null() {
                        json!(status)
                    } else {
                        cap(p["output"].clone())
                    };
                    push(
                        ended,
                        EventKind::ToolResult,
                        json!({ "id": id, "content": content, "is_error": failed }),
                    );
                }
            }
        }
    }
    Ok(out)
}

/// A value whose JSON is longer than `FIELD_MAX` becomes a clipped string.
fn cap(v: Value) -> Value {
    let long = match &v {
        Value::String(s) => s.len() > FIELD_MAX,
        Value::Array(_) | Value::Object(_) => v.to_string().len() > FIELD_MAX,
        _ => false,
    };
    if !long {
        return v;
    }
    let s = match v {
        Value::String(s) => s,
        other => other.to_string(),
    };
    Value::String(format!(
        "{} [truncated, {} bytes]",
        clip(&s, FIELD_MAX),
        s.len()
    ))
}

fn clip(s: &str, max: usize) -> &str {
    let end = (0..=max.min(s.len()))
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0);
    &s[..end]
}

/// `2026-11-25T10:36:20.312Z` as unix milliseconds (UTC; days via the civil-calendar algorithm).
fn iso_ms(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, se) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let frac: String = s
        .get(19..)
        .and_then(|r| r.strip_prefix('.'))
        .map(|f| f.chars().take_while(char::is_ascii_digit).take(3).collect())
        .unwrap_or_default();
    let ms = format!("{frac:0<3}").parse::<i64>().ok()?;
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some((((days * 24 + h) * 60 + mi) * 60 + se) * 1000 + ms)
}

/// `text` with the earlier conversation in front of it, for an agent that does not remember it.
/// `log` is the thread's user and agent text, ending with the message being sent (already stored,
/// so it is cut here and appended below the history). Returns the text and how many turns fit.
pub fn with_history(title: &str, log: &[(EventKind, String)], text: &str) -> (String, usize) {
    history(
        &format!(
            "This thread was imported from T3 Code (\"{title}\") and its agent session could not be resumed."
        ),
        log,
        text,
    )
}

/// `with_history` with its own account (`what`) of why the agent has to be told the conversation.
pub fn history(what: &str, log: &[(EventKind, String)], text: &str) -> (String, usize) {
    let upto = log
        .iter()
        .rposition(|(k, _)| *k == EventKind::UserMsg)
        .unwrap_or(log.len());
    // Agent text arrives in chunks as often as in whole messages: one turn is a run of it.
    let mut turns: Vec<(&str, String)> = vec![];
    for (kind, t) in &log[..upto] {
        match turns.last_mut() {
            Some((who, s)) if *who == "Assistant" && *kind == EventKind::AgentText => s.push_str(t),
            _ => turns.push((
                if *kind == EventKind::UserMsg {
                    "User"
                } else {
                    "Assistant"
                },
                t.clone(),
            )),
        }
    }
    let (mut used, mut kept) = (0, vec![]);
    for (who, t) in turns.iter().rev() {
        let t = clip(t, TURN_MAX);
        if used + t.len() > HISTORY_MAX {
            break;
        }
        used += t.len();
        kept.push(format!("{who}: {t}"));
    }
    let omitted = if kept.len() < turns.len() {
        ", older ones omitted"
    } else {
        ""
    };
    let n = kept.len();
    kept.reverse();
    (
        format!(
            "[ripd] {what} \
             Earlier conversation, oldest first{omitted}:\n\n{}\n\n[end of earlier conversation] Reply only to this new message:\n\n{text}",
            kept.join("\n\n")
        ),
        n,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_to_unix_ms() {
        assert_eq!(iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_ms("2026-11-25T10:36:20.312Z"), Some(1_795_602_980_312));
        assert_eq!(iso_ms("2024-02-29T23:59:59.5Z"), Some(1_709_251_199_500));
        assert_eq!(iso_ms("garbage"), None);
    }

    #[test]
    fn cap_keeps_short_values_and_clips_long_ones() {
        assert_eq!(cap(json!({"a": [1, "é"]})), json!({"a": [1, "é"]}));
        let long = cap(json!({"a": "é".repeat(FIELD_MAX)}));
        let s = long.as_str().unwrap();
        assert!(
            s.len() < FIELD_MAX + 64 && s.contains("[truncated,"),
            "{}",
            s.len()
        );
    }

    #[test]
    fn history_is_bounded_and_leaves_the_new_message_out() {
        use EventKind::*;
        let big = "x".repeat(TURN_MAX * 2);
        let mut log = vec![(UserMsg, "first".to_string())];
        log.extend([
            (AgentText, "ans".to_string()),
            (AgentText, "wer".to_string()),
        ]);
        for _ in 0..10 {
            log.extend([(UserMsg, big.clone()), (AgentText, big.clone())]);
        }
        log.push((UserMsg, "now".to_string()));
        let (out, n) = with_history("T", &log, "now");
        assert!((2..21).contains(&n), "{n}");
        assert!(out.contains("older ones omitted"));
        assert!(!out.contains("User: now"));
        assert!(out.ends_with("now"));
        assert!(out.len() < HISTORY_MAX + 1024);
        let (out, n) = with_history("T", &log[..4], "now");
        assert_eq!(n, 2);
        assert!(
            out.contains("User: first\n\nAssistant: answer\n\n"),
            "{out}"
        );
        assert!(!out.contains("omitted"));
    }
}
