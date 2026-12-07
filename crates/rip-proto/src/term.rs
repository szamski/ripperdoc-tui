//! The terminals an agent may reach through `rip mcp`'s `terminal_*` tools, and who may type into
//! them: "mine freely, yours with consent".
//!
//! A job the agent started with `rx` is its own: its Rex block is in a state file `rx` writes
//! (`~/.cache/rx/jobs-*`, format at the top of `contrib/rex/rx`) together with the id of the
//! thread, and the agent reads and types into it freely. A terminal of the user is reachable only
//! when the user shared it with the thread (`rip share`, run in that terminal; the shares are
//! files in `$RIPPERDOC_HOME/shares`, one per thread, so they outlive ripd). The agent may read a
//! shared terminal; typing into it is asked every time (the "Approval needed" card) and is never
//! saved as "always allow" (`rules`, `Hub::add_rule`). The tool asks, not the CLI: `terminal_send`
//! sends `approval.ask` to ripd before it types, so the card comes in every permission mode (a
//! bypassing CLI never asks by itself) and exactly once (ripd's gate lets the tool through).
//!
//! Both `rip mcp` (what a tool does) and ripd (what needs no question) decide from this module.

use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub const LIST: &str = "mcp__ripd__terminal_list";
pub const READ: &str = "mcp__ripd__terminal_read";
pub const SEND: &str = "mcp__ripd__terminal_send";

/// A job of a state file of `rx`: its `S` line and what the `E` and `P` lines said after it. The
/// one parser of that file: the TUI (`tui/jobs.rs`) builds its own job from this one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Job {
    pub id: String,
    /// Unix seconds.
    pub start: i64,
    /// The pid of the `rx` that waits for it.
    pub pid: u32,
    /// Empty for a command `rx` ran in its own process: it has no terminal.
    pub session: String,
    pub block: String,
    /// The id of the agent's tool call, when `rx` was told.
    pub call: String,
    pub thread: String,
    pub cwd: String,
    pub label: String,
    pub cmd: String,
    pub end: Option<i64>,
    pub rc: Option<i32>,
    /// `rx` stopped waiting for it once (status 124): it ended its wait, not the job.
    pub waited_out: bool,
    /// Its Rex block was closed.
    pub pruned: bool,
}

impl Job {
    /// There is a terminal to read and type into: a Rex block that was not closed.
    pub fn terminal(&self) -> bool {
        !self.block.is_empty() && !self.pruned
    }
}

/// The jobs in the text of a state file, in the order they began; a line of another kind (a torn
/// write, a newer format) is skipped.
pub fn parse(text: &str) -> Vec<Job> {
    let mut jobs: Vec<Job> = vec![];
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            [
                "S",
                id,
                start,
                pid,
                session,
                block,
                call,
                thread,
                cwd,
                label,
                cmd,
            ] => {
                let (Ok(start), Ok(pid)) = (start.parse(), pid.parse()) else {
                    continue;
                };
                jobs.push(Job {
                    id: id.to_string(),
                    start,
                    pid,
                    session: session.to_string(),
                    block: block.to_string(),
                    call: call.to_string(),
                    thread: thread.to_string(),
                    cwd: cwd.to_string(),
                    label: label.to_string(),
                    cmd: cmd.to_string(),
                    ..Job::default()
                });
            }
            ["E", id, end, rc] => {
                if let Some(j) = jobs.iter_mut().rev().find(|j| j.id == *id) {
                    j.end = end.parse().ok();
                    j.rc = rc.parse().ok();
                    j.waited_out |= j.rc == Some(124);
                }
            }
            ["P", id] => {
                if let Some(j) = jobs.iter_mut().rev().find(|j| j.id == *id) {
                    j.pruned = true;
                }
            }
            _ => {}
        }
    }
    jobs
}

/// `~/.cache/rx`, where `rx` keeps its state files.
pub fn rx_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/rx")
}

/// The jobs of `thread` in all the state files of `rx_dir`, those that ran in `rx` itself and
/// those whose block is closed too (`Job::terminal`).
pub fn jobs_of(rx_dir: &Path, thread: &str) -> Vec<Job> {
    let mut out: Vec<Job> = fs::read_dir(rx_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("jobs-"))
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .flat_map(|t| parse(&t))
        .filter(|j| j.thread == thread)
        .collect();
    out.sort_by_key(|j| j.start);
    out
}

/// A block id as Rex writes it (`block:<uuid>`), safe as an argument: no flag, no path.
pub fn valid_block(b: &str) -> bool {
    b.starts_with("block:")
        && b.len() < 80
        && b.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ':' || c == '-')
}

/// Thread ids are uuids; the check keeps one from naming a path.
fn valid_thread(t: &str) -> bool {
    !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn shares_dir(home: &Path) -> PathBuf {
    home.join("shares")
}

fn read_set(path: &Path) -> BTreeSet<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| valid_block(l))
        .map(String::from)
        .collect()
}

/// Replaces the file by the set (atomically); an empty set removes it.
fn write_set(path: &Path, set: &BTreeSet<String>) -> io::Result<()> {
    if set.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = path.with_extension("tmp");
    fs::write(
        &tmp,
        set.iter().map(|b| format!("{b}\n")).collect::<String>(),
    )?;
    fs::rename(&tmp, path)
}

/// The terminals shared with `thread`.
pub fn shared(home: &Path, thread: &str) -> Vec<String> {
    if !valid_thread(thread) {
        return vec![];
    }
    read_set(&shares_dir(home).join(thread))
        .into_iter()
        .collect()
}

/// Shares `block` with `thread`.
pub fn share(home: &Path, thread: &str, block: &str) -> io::Result<()> {
    if !valid_thread(thread) || !valid_block(block) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a thread or block id",
        ));
    }
    let dir = shares_dir(home);
    fs::create_dir_all(&dir)?;
    let path = dir.join(thread);
    let mut set = read_set(&path);
    set.insert(block.into());
    write_set(&path, &set)
}

/// Stops sharing `block` with every thread; how many threads had it.
pub fn unshare(home: &Path, block: &str) -> io::Result<usize> {
    let mut n = 0;
    for e in fs::read_dir(shares_dir(home))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = e.path();
        if path.extension().is_some() {
            continue;
        }
        let mut set = read_set(&path);
        if set.remove(block) {
            write_set(&path, &set)?;
            n += 1;
        }
    }
    Ok(n)
}

/// How a thread stands to a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// A job of the thread; `session` is its Rex session.
    Own { session: String },
    /// The user shared it with the thread.
    Shared,
    /// Neither: the tools refuse it.
    Foreign,
}

impl Access {
    /// The tools read and type only into what they can reach.
    pub fn reachable(&self) -> bool {
        *self != Access::Foreign
    }
}

pub fn access(rx_dir: &Path, home: &Path, thread: &str, block: &str) -> Access {
    if !valid_block(block) {
        return Access::Foreign;
    }
    if let Some(j) = jobs_of(rx_dir, thread)
        .iter()
        .find(|j| j.terminal() && j.block == block)
    {
        return Access::Own {
            session: j.session.clone(),
        };
    }
    if shared(home, thread).iter().any(|b| b == block) {
        return Access::Shared;
    }
    Access::Foreign
}

/// Whether ripd's gate (the CLI's own permission request) lets `tool` on a terminal that stands
/// so through: the list always (it shows only what is reachable) and reading what is reachable.
/// `terminal_send` always: it refuses what is not reachable and asks about what is not the
/// thread's own (`approval.ask`) itself, so the gate must not ask a second time.
pub fn auto(tool: &str, access: &Access) -> bool {
    match tool {
        LIST | SEND => true,
        READ => access.reachable(),
        _ => false,
    }
}

/// [`auto`] for a request of the agent (its tool and input), as ripd sees it.
pub fn auto_allows(rx_dir: &Path, home: &Path, thread: &str, tool: &str, input: &Value) -> bool {
    if ![LIST, READ, SEND].contains(&tool) {
        return false;
    }
    let block = input["block"].as_str().unwrap_or_default();
    auto(tool, &access(rx_dir, home, thread, block))
}

#[cfg(test)]
mod tests {
    use super::*;

    const B_OWN: &str = "block:own-1";
    const B_SHARED: &str = "block:shared-2";
    const B_FOREIGN: &str = "block:foreign-3";

    fn dirs(tag: &str) -> (PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("rip-term-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("rx")).unwrap();
        (d.join("rx"), d.join("home"))
    }

    fn s(id: &str, block: &str, thread: &str) -> String {
        format!("S\t{id}\t100\t1\tsess\t{block}\t\t{thread}\t/w\trx · t\tcmd\n")
    }

    #[test]
    fn parse_reads_start_end_and_prune_lines() {
        let t = format!(
            "{}E\ta\t105\t3\n{}P\tb\njunk\n",
            s("a", "block:a", "t"),
            s("b", "block:b", "t")
        );
        let j = parse(&t);
        assert_eq!(
            (j.len(), j[0].end, j[0].rc, j[0].pruned),
            (2, Some(105), Some(3), false)
        );
        assert!(j[1].pruned && j[1].end.is_none());
    }

    #[test]
    fn own_shared_and_foreign_blocks_by_tool() {
        let (rx, home) = dirs("matrix");
        fs::write(
            rx.join("jobs-x"),
            s("a", B_OWN, "t1") + &s("b", B_FOREIGN, "t2"),
        )
        .unwrap();
        share(&home, "t1", B_SHARED).unwrap();
        let own = Access::Own {
            session: "sess".into(),
        };
        let at = |b| access(&rx, &home, "t1", b);
        assert_eq!(at(B_OWN), own);
        assert_eq!(at(B_SHARED), Access::Shared);
        assert_eq!(at(B_FOREIGN), Access::Foreign);
        // Another thread's share is not mine.
        assert_eq!(access(&rx, &home, "t2", B_SHARED), Access::Foreign);
        // tool x access: read what is reachable; the gate lets typing through (the tool asks).
        for (access, read, send) in [
            (&own, true, true),
            (&Access::Shared, true, true),
            (&Access::Foreign, false, true),
        ] {
            assert_eq!(
                (auto(READ, access), auto(SEND, access)),
                (read, send),
                "{access:?}"
            );
            assert!(auto(LIST, access));
        }
        assert!(!auto("mcp__ripd__thread_send", &own));
        // What ripd sees: the request of the agent.
        let ask = |tool, b| auto_allows(&rx, &home, "t1", tool, &serde_json::json!({"block": b}));
        assert!(ask(SEND, B_OWN) && ask(SEND, B_SHARED) && ask(SEND, B_FOREIGN));
        assert!(ask(READ, B_SHARED) && !ask(READ, B_FOREIGN));
    }

    #[test]
    fn a_command_rx_ran_itself_is_no_terminal_and_a_rx_that_gave_up_is_noted() {
        // No session, no block: ran in `rx`'s own process. Then one `rx` gave up on (124) whose
        // window wrote the real end.
        let t = format!(
            "S\tl\t100\t1\t\t\t\tt\t/w\trx · ls\tls\nE\tl\t101\t0\n{}E\ta\t105\t124\nE\ta\t200\t0\n",
            s("a", "block:a", "t")
        );
        let j = parse(&t);
        assert!(!j[0].terminal() && !j[0].waited_out);
        assert!(j[1].terminal() && j[1].waited_out && j[1].rc == Some(0));
        let (rx, home) = dirs("local");
        fs::write(rx.join("jobs-x"), t).unwrap();
        assert_eq!(jobs_of(&rx, "t").len(), 2);
        assert_eq!(access(&rx, &home, "t", ""), Access::Foreign);
        assert_eq!(
            access(&rx, &home, "t", "block:a"),
            Access::Own {
                session: "sess".into()
            }
        );
    }

    #[test]
    fn a_pruned_job_is_gone_and_a_share_can_be_stopped() {
        let (rx, home) = dirs("stop");
        fs::write(rx.join("jobs-x"), s("a", B_OWN, "t1") + "P\ta\n").unwrap();
        assert_eq!(access(&rx, &home, "t1", B_OWN), Access::Foreign);
        share(&home, "t1", B_SHARED).unwrap();
        share(&home, "t1", B_SHARED).unwrap();
        share(&home, "t2", B_SHARED).unwrap();
        assert_eq!(shared(&home, "t1"), [B_SHARED]);
        assert_eq!(unshare(&home, B_SHARED).unwrap(), 2);
        assert!(shared(&home, "t1").is_empty() && shared(&home, "t2").is_empty());
        assert!(share(&home, "../x", B_SHARED).is_err() && share(&home, "t", "--help").is_err());
    }
}
