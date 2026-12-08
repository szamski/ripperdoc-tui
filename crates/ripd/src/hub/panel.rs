//! What the TUI's thread card asks for: `thread.git` (the branch of the thread's directory and how
//! many lines it changed since `HEAD`) and `agent.tail` (the new lines of a background subagent's
//! transcript). Both are answered when asked: nothing here runs on its own.
//!
//! A background subagent's tool result names its transcript (`output_file: PATH`, a symlink to the
//! JSONL claude keeps), because its work does not come through the stream. The client says which
//! path it means, and ripd reads it only when a tool result of that very thread named it and it is
//! a transcript by name: a client cannot make ripd read an arbitrary file. The file is read from
//! an offset, so a big transcript is never read whole.

use super::*;
use rip_proto::panel::{AgentLine, AgentTail, GitInfo};
use std::io::{Read, Seek, SeekFrom};

/// A transcript is read from its beginning up to this size; a bigger one from its last `FIRST`
/// bytes. The most one answer takes.
const WHOLE: u64 = 32 * 1024 * 1024;
const FIRST: u64 = 256 * 1024;
const MOST: u64 = 512 * 1024;
/// Untracked files counted, and how much of each is read (the rest is not counted).
const UNTRACKED: usize = 100;
const UNTRACKED_BYTES: u64 = 256 * 1024;
/// Longest text kept of a line of a transcript (characters).
const TEXT: usize = 20_000;
const RESULT: usize = 20_000;

async fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let o = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        // Looking must not write: `diff` refreshes the index otherwise, and the agent's own
        // `git commit` could meet our `index.lock`.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .await
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `(added, removed)` of `git diff --numstat`; a binary file (`-`) counts for nothing.
fn numstat(out: &str) -> (u64, u64) {
    out.lines().fold((0, 0), |(a, r), l| {
        let mut f = l.split('\t');
        let n = |s: Option<&str>| s.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        (a + n(f.next()), r + n(f.next()))
    })
}

/// Lines of a text file as `git diff` counts an added file's; a binary file has none.
fn lines_of_file(path: &Path) -> u64 {
    let mut buf = vec![];
    let ok = std::fs::File::open(path)
        .and_then(|f| f.take(UNTRACKED_BYTES).read_to_end(&mut buf))
        .is_ok();
    if !ok || buf.contains(&0) {
        return 0;
    }
    let n = buf.iter().filter(|b| **b == b'\n').count() as u64;
    n + u64::from(buf.last().is_some_and(|b| *b != b'\n'))
}

async fn git_info(dir: &Path) -> GitInfo {
    let Some(branch) = git_out(dir, &["branch", "--show-current"]).await else {
        return GitInfo::default();
    };
    let branch = match branch.trim() {
        "" => git_out(dir, &["rev-parse", "--short", "HEAD"])
            .await
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        b => Some(b.to_string()),
    };
    // No commit yet: there is no `HEAD` to compare with, everything is new.
    let (mut added, removed) = git_out(dir, &["diff", "--numstat", "HEAD"])
        .await
        .map_or((0, 0), |o| numstat(&o));
    if let Some(list) = git_out(dir, &["ls-files", "-z", "--others", "--exclude-standard"]).await {
        let files: Vec<PathBuf> = list
            .split('\0')
            .filter(|f| !f.is_empty())
            .take(UNTRACKED)
            .map(|f| dir.join(f))
            .collect();
        added += tokio::task::spawn_blocking(move || files.iter().map(|f| lines_of_file(f)).sum())
            .await
            .unwrap_or(0u64);
    }
    GitInfo {
        branch,
        added,
        removed,
    }
}

fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// A tool's argument as one short line: the command, the path, the pattern.
fn brief(input: &Value) -> String {
    [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "description",
    ]
    .iter()
    .find_map(|k| input[k].as_str())
    .map_or_else(|| input.to_string(), str::to_string)
}

/// `v` with every string cut at what a line keeps.
fn shorten(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(cut(s, TEXT)),
        Value::Array(a) => Value::Array(a.iter().map(shorten).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), shorten(v))).collect()),
        v => v.clone(),
    }
}

/// The text of a tool result: a string, or the `text` of its blocks.
fn flat(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What one line of a transcript says: the prompt it was given, its text, the tools it called and
/// what they returned. Thinking and the bookkeeping lines say nothing.
fn lines_in(line: &str) -> Vec<AgentLine> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let one = |kind: &str, name: &str, text: String| AgentLine {
        kind: kind.into(),
        name: name.into(),
        text,
        input: Value::Null,
    };
    let content = &v["message"]["content"];
    match (v["type"].as_str(), content) {
        (Some("user"), Value::String(s)) => vec![one("prompt", "", cut(s, TEXT))],
        (Some("user"), Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("tool_result") => {
                    let kind = if b["is_error"] == true {
                        "error"
                    } else {
                        "result"
                    };
                    Some(one(kind, "", cut(&flat(&b["content"]), RESULT)))
                }
                Some("text") => Some(one("prompt", "", cut(b["text"].as_str()?, TEXT))),
                _ => None,
            })
            .collect(),
        (Some("assistant"), Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("text") => Some(one("text", "", cut(b["text"].as_str()?, TEXT))),
                Some("thinking") => Some(one("thinking", "", cut(b["thinking"].as_str()?, TEXT)))
                    .filter(|l| !l.text.trim().is_empty()),
                Some("tool_use") => {
                    let mut l = one(
                        "tool",
                        b["name"].as_str().unwrap_or("tool"),
                        cut(&brief(&b["input"]), TEXT),
                    );
                    l.input = shorten(&b["input"]);
                    Some(l)
                }
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// Complete lines of `buf` (and a last one without its newline that is whole JSON, as a finished
/// transcript ends), with how many bytes they took.
fn read_lines(buf: &[u8]) -> (Vec<AgentLine>, usize) {
    let text = String::from_utf8_lossy(buf);
    let mut out = vec![];
    let mut used = 0;
    for l in text.split_inclusive('\n') {
        let whole = l.ends_with('\n') || serde_json::from_str::<Value>(l).is_ok();
        if !whole {
            break;
        }
        used += l.len();
        out.extend(lines_in(l.trim()));
    }
    (out, used)
}

/// A transcript by name: `…/tasks/NAME.output` (claude's link to it) or a `.jsonl`.
fn transcript_name(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str());
    path.is_absolute()
        && match ext {
            Some("jsonl") => true,
            Some("output") => path
                .parent()
                .and_then(|p| p.file_name())
                .is_some_and(|d| d == "tasks"),
            _ => false,
        }
}

impl Hub {
    /// `thread.git`.
    pub async fn thread_git(&self, id: &str) -> Result<GitInfo> {
        let dir = PathBuf::from(self.thread(id)?.cwd);
        tokio::time::timeout(Duration::from_secs(5), git_info(&dir))
            .await
            .map_err(|_| anyhow!("git timed out"))
    }

    /// `agent.tail`.
    pub fn agent_tail(&self, id: &str, path: &str, offset: Option<u64>) -> Result<AgentTail> {
        let p = Path::new(path);
        if !transcript_name(p) {
            bail!("not a subagent transcript");
        }
        let named = {
            let db = self.db.lock().unwrap();
            db.query_row(
                "SELECT 1 FROM events WHERE thread = ?1 AND kind = 'tool_result' AND instr(payload, ?2) > 0 LIMIT 1",
                params![id, format!("output_file: {path}")],
                |_| Ok(()),
            )
            .optional()?
            .is_some()
        };
        if !named {
            bail!("no tool result of this thread names that file");
        }
        let mut f = std::fs::File::open(p).context("the transcript is not there")?;
        let len = f.metadata()?.len();
        // A file shorter than where the last read ended was replaced: start again.
        let (start, fresh) = match offset {
            Some(o) if o <= len => (o, false),
            _ => (if len <= WHOLE { 0 } else { len - FIRST }, true),
        };
        f.seek(SeekFrom::Start(start))?;
        let mut buf = vec![];
        f.take(MOST).read_to_end(&mut buf)?;
        // Read from the middle of a line: its start belongs to what was left out.
        let skipped = fresh && start > 0;
        let from = if skipped {
            buf.iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |i| i + 1)
        } else {
            0
        };
        let (lines, used) = read_lines(&buf[from..]);
        Ok(AgentTail {
            lines,
            offset: start + (from + used) as u64,
            fresh,
            skipped,
            len,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const PROMPT: &str = r#"{"type":"user","message":{"role":"user","content":"count the files"}}"#;
    const CALL: &str = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":"Looking."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls | wc -l"}}]}}"#;
    const RESULT_OK: &str = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"42"}]}}"#;
    const RESULT_BAD: &str = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"nope"}],"is_error":true}]}}"#;

    #[test]
    fn a_transcript_is_told_as_prompt_text_tools_and_results() {
        let got: Vec<(String, String, String)> =
            [PROMPT, CALL, RESULT_OK, RESULT_BAD, "{}", "junk"]
                .iter()
                .flat_map(|l| lines_in(l))
                .map(|l| (l.kind, l.name, l.text))
                .collect();
        let want = [
            ("prompt", "", "count the files"),
            ("thinking", "", "hm"),
            ("text", "", "Looking."),
            ("tool", "Bash", "ls | wc -l"),
            ("result", "", "42"),
            ("error", "", "nope"),
        ]
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()));
        assert_eq!(got, want);
    }

    #[test]
    fn only_whole_lines_are_taken_and_the_offset_says_where_they_end() {
        let all = format!("{PROMPT}\n{CALL}\n{RESULT_OK}");
        // The last line has no newline yet and is cut: it waits.
        let cut_at = all.len() - 5;
        let (lines, used) = read_lines(&all.as_bytes()[..cut_at]);
        assert_eq!(lines.len(), 4, "prompt, thinking, text, tool");
        assert_eq!(used, PROMPT.len() + 1 + CALL.len() + 1);
        // A finished transcript ends without a newline: that line is whole JSON, and counts.
        let (lines, used) = read_lines(all.as_bytes());
        assert_eq!((lines.len(), used), (5, all.len()));
    }

    #[test]
    fn numstat_counts_text_files_and_skips_binary() {
        assert_eq!(numstat("3\t1\ta.rs\n-\t-\timg.png\n10\t0\tb.rs\n"), (13, 1));
        assert_eq!(numstat(""), (0, 0));
    }

    #[test]
    fn only_a_transcript_by_name_is_read() {
        assert!(transcript_name(Path::new(
            "/tmp/claude-501/x/tasks/a1.output"
        )));
        assert!(transcript_name(Path::new(
            "/h/.claude/p/subagents/agent-a1.jsonl"
        )));
        assert!(!transcript_name(Path::new("/etc/passwd")));
        assert!(!transcript_name(Path::new("/tmp/x/a1.output")));
        assert!(!transcript_name(Path::new("tasks/a1.output")));
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir()
            .join(format!("ripd-panel-{name}-{}", uuid::Uuid::new_v4()))
            .join("x");
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    #[tokio::test]
    async fn git_info_counts_tracked_and_untracked_changes() {
        let d = temp("git");
        assert_eq!(git_info(&d).await, GitInfo::default(), "not a repository");
        git_in(&d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.txt"), "1\n2\n3\n").unwrap();
        git_in(&d, &["add", "-A"]);
        git_in(&d, &["commit", "-q", "-m", "init"]);
        let clean = git_info(&d).await;
        assert_eq!(clean.branch.as_deref(), Some("main"));
        assert_eq!((clean.added, clean.removed), (0, 0));
        // One line replaced (+1 -1), one removed (-1), a new file of two lines (+2).
        std::fs::write(d.join("a.txt"), "1\nTWO\n").unwrap();
        std::fs::write(d.join("new.txt"), "x\ny\n").unwrap();
        let dirty = git_info(&d).await;
        assert_eq!((dirty.added, dirty.removed), (3, 2), "{dirty:?}");
        let _ = std::fs::remove_dir_all(d.parent().unwrap());
    }

    #[tokio::test]
    async fn agent_tail_reads_from_the_offset_and_only_what_the_thread_named() {
        let root = temp("tail");
        let tasks = root.join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let file = tasks.join("a1.output");
        std::fs::write(&file, format!("{PROMPT}\n{CALL}\n")).unwrap();
        let hub = Hub::open(&root.join("ripd.db")).unwrap();
        let t = hub
            .create(rip_proto::CreateParams {
                provider: Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: root.display().to_string(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap();
        let path = file.display().to_string();
        // Not named by any result of the thread: refused.
        assert!(hub.agent_tail(&t.id, &path, None).is_err());
        let said =
            json!({"id": "t0", "content": format!("launched\noutput_file: {path}\nDo NOT read")});
        hub.emit(&t.id, EventKind::ToolResult, said).unwrap();
        let first = hub.agent_tail(&t.id, &path, None).unwrap();
        assert_eq!(
            (first.lines.len(), first.fresh, first.skipped),
            (4, true, false)
        );
        assert_eq!(first.len, first.offset, "all of it was read");
        assert_eq!(first.lines[3].input, json!({"command": "ls | wc -l"}));
        // The agent goes on: only the new lines come, from where the last answer ended.
        let mut more = std::fs::read_to_string(&file).unwrap();
        more.push_str(RESULT_OK);
        more.push('\n');
        std::fs::write(&file, more).unwrap();
        let next = hub.agent_tail(&t.id, &path, Some(first.offset)).unwrap();
        assert_eq!((next.lines.len(), next.fresh), (1, false));
        assert_eq!(next.lines[0].text, "42");
        // A path that is not a transcript by name is refused whatever the thread said.
        assert!(hub.agent_tail(&t.id, "/etc/passwd", None).is_err());
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
    }
}
