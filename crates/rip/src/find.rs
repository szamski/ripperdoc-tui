//! `rip search`, `rip fork` and `rip snapshots`: thin clients of ripd's `search`, `thread.fork`
//! and `snapshots.*` methods, for scripts and for trying them without the TUI.

use crate::conn::Conn;
use anyhow::{Result, bail};
use clap::Subcommand;
use rip_proto::{SearchHit, SnapshotDiff, SnapshotEntry, SnapshotRestored};
use serde_json::json;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum SnapshotCmd {
    /// The snapshots of a thread: the work tree before and after each turn, and each restore.
    List {
        thread: String,
        #[arg(long)]
        json: bool,
    },
    /// What a turn (the number of a user message, from 1) changed.
    Diff { thread: String, turn: u64 },
    /// Put back what the agent changed since before TURN, or since TREE (the `safety` of an
    /// earlier restore, to undo it). Files edited outside the agent are reported and kept
    /// unless --force.
    Restore {
        thread: String,
        #[arg(required_unless_present = "tree", conflicts_with = "tree")]
        turn: Option<u64>,
        #[arg(long)]
        tree: Option<String>,
        #[arg(long)]
        force: bool,
    },
}

pub fn search(query: &str, cwd: Option<PathBuf>, limit: u32, json: bool) -> Result<()> {
    let cwd = cwd.map(std::fs::canonicalize).transpose()?;
    let v = Conn::open()?.call(
        "search",
        json!({"query": query, "cwd": cwd, "limit": limit}),
    )?;
    if json {
        println!("{v}");
        return Ok(());
    }
    let hits: Vec<SearchHit> = serde_json::from_value(v)?;
    for h in &hits {
        let snippet = h.snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        println!(
            "{}  {:<30} {}  {}",
            &h.thread_id[..8.min(h.thread_id.len())],
            h.title
                .as_deref()
                .unwrap_or("-")
                .chars()
                .take(30)
                .collect::<String>(),
            h.cwd,
            snippet
        );
    }
    if hits.is_empty() {
        eprintln!("no matches");
    }
    Ok(())
}

pub fn fork(thread: &str, turn: Option<u64>, worktree: bool) -> Result<()> {
    let mut c = Conn::open()?;
    let id = c.resolve(thread)?;
    let t = c.call(
        "thread.fork",
        json!({"thread": id, "turn": turn, "worktree": worktree}),
    )?;
    println!("{}", t["id"].as_str().unwrap_or_default());
    Ok(())
}

pub fn snapshots(cmd: SnapshotCmd) -> Result<()> {
    let mut c = Conn::open()?;
    match cmd {
        SnapshotCmd::List { thread, json } => {
            let id = c.resolve(&thread)?;
            let v = c.call("snapshots.list", json!({"thread": id}))?;
            if json {
                println!("{v}");
                return Ok(());
            }
            let list: Vec<SnapshotEntry> = serde_json::from_value(v)?;
            for e in &list {
                println!(
                    "{:>3}  {:<7} turn {:<4} before {}  after {}",
                    e.id,
                    e.kind,
                    e.turn.map_or("-".into(), |t| t.to_string()),
                    &e.before[..12.min(e.before.len())],
                    e.after
                        .as_deref()
                        .map_or("(running)", |a| &a[..12.min(a.len())]),
                );
            }
        }
        SnapshotCmd::Diff { thread, turn } => {
            let id = c.resolve(&thread)?;
            let d: SnapshotDiff = serde_json::from_value(
                c.call("snapshots.diff", json!({"thread": id, "turn": turn}))?,
            )?;
            for f in &d.files {
                eprintln!("{} {}", f.status, f.path);
            }
            print!("{}", d.diff);
            if d.truncated {
                eprintln!("(diff cut at 1 MiB)");
            }
        }
        SnapshotCmd::Restore {
            thread,
            turn,
            tree,
            force,
        } => {
            let id = c.resolve(&thread)?;
            let r: SnapshotRestored = serde_json::from_value(c.call(
                "snapshots.restore",
                json!({"thread": id, "turn": turn, "tree": tree, "force": force}),
            )?)?;
            for l in restore_notes(&r) {
                eprintln!("{l}");
            }
            if !r.restored {
                bail!("nothing restored; --force overwrites those files");
            }
            for f in &r.files {
                println!("{} {}", f.status, f.path);
            }
            eprintln!(
                "undo with: rip snapshots restore {thread} --tree {}",
                r.safety
            );
        }
    }
    Ok(())
}

/// What a restore did not cover (stderr): files changed outside the agent, nested repositories
/// it left alone, and ripd's warnings (git-ignored and big files).
pub(crate) fn restore_notes(r: &SnapshotRestored) -> Vec<String> {
    let mut v: Vec<String> = r
        .conflicts
        .iter()
        .map(|p| format!("changed outside the agent: {p}"))
        .collect();
    v.extend(r.skipped.iter().map(|p| format!("skipped: {p}")));
    v.extend(r.warnings.iter().map(|w| format!("warning: {w}")));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_prints_skipped_and_warnings() {
        let r = SnapshotRestored {
            restored: true,
            conflicts: vec!["a.txt".into()],
            files: vec![],
            safety: "abc".into(),
            skipped: vec!["vendor/lib".into()],
            warnings: vec!["3 git-ignored files were not restored".into()],
        };
        assert_eq!(
            restore_notes(&r),
            [
                "changed outside the agent: a.txt",
                "skipped: vendor/lib",
                "warning: 3 git-ignored files were not restored"
            ]
        );
    }
}
