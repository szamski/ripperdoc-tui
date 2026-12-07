//! The drawer: at most one split under the TUI, in the Rex window the TUI runs in, about a third of
//! its height. It shows the background job `[open]` / Alt+t chose (the job's Rex block is moved
//! next to the TUI: a real terminal, `htop` works) or a pop-out (the diff, a file, a thread, a log:
//! a pane of its own). Opening something else replaces what is there: a job goes back to the
//! quiet window `rip-jobs` of its session (a Rex block can only move inside its session), a
//! pop-out is closed.
//!
//! The drawer has no state of its own: what is in it is read from the layout of the TUI's window
//! each time (a block there that is a known job, or a pane this module opened, which carries the
//! label prefix `PANE`); a block the user put there is left alone. That also holds after a hot
//! reload of the TUI. `Rex` is the one door to the `rex` CLI, so the logic is tested against a
//! recording stand-in.

use serde_json::Value;
use std::{path::PathBuf, process::Command};

/// Share of the window the drawer gets, percent.
const RATIO: &str = "35";
/// Share of the keeper's window a job moved back gets (the keeper is a quiet placeholder).
const BACK: &str = "70";
/// The window of the session where jobs wait (rx makes it; the drawer makes it when it is gone).
const KEEPER: &str = "rip-jobs";
const KEEPER_CMD: &str = "printf 'rx: the background commands of this session run in windows of their own\\n'; exec tail -f /dev/null";
/// What the label of a pane opened here starts with.
const PANE: &str = "drawer · ";

/// The one door to `rex`: its arguments, its stdout or what it said on failure.
pub trait Rex: Send + Sync {
    fn rex(&self, args: &[&str]) -> Result<String, String>;
}

/// The real `rex`.
pub struct Cli;

impl Rex for Cli {
    fn rex(&self, args: &[&str]) -> Result<String, String> {
        let o = Command::new("rex")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("rex: {e}"))?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&o.stderr);
            let line = err.lines().rev().find(|l| !l.trim().is_empty());
            Err(line.unwrap_or("rex failed").trim().to_string())
        }
    }
}

/// What to put in the drawer.
#[derive(Clone, Debug, PartialEq)]
pub enum Put {
    /// The Rex block of a job: moved here, or back when it is already shown.
    Job(String),
    /// A command in a pane of its own.
    Pane {
        label: String,
        cmd: String,
        cwd: PathBuf,
    },
    /// Nothing: put away what is in it.
    Close,
}

/// The TUI's window as the drawer needs it.
struct Layout {
    /// `session_id`, the name `rex` takes for `-s` without ambiguity.
    session: String,
    /// What shares the TUI's window with it and is the drawer's: (block, is a job).
    drawn: Vec<(String, bool)>,
    /// The first block of the window `rip-jobs`.
    keeper: Option<String>,
}

fn layout(rex: &dyn Rex, client: &str, jobs: &[String]) -> Result<Layout, String> {
    let v: Value = serde_json::from_str(&rex.rex(&["window", "ls", "-s", client, "--json"])?)
        .map_err(|e| format!("rex window ls: {e}"))?;
    let session = v["session_id"]
        .as_str()
        .ok_or("rex window ls: no session")?
        .to_string();
    let blocks = |w: &Value| -> Vec<(String, String)> {
        w["layers"][0]["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| {
                Some((
                    b["block_id"].as_str()?.to_string(),
                    b["label"].as_str().unwrap_or_default().to_string(),
                ))
            })
            .collect()
    };
    let windows = v["windows"].as_array().map_or(&[][..], Vec::as_slice);
    let mine = windows
        .iter()
        .map(blocks)
        .find(|b| b.iter().any(|(id, _)| id == client))
        .ok_or("the TUI's block is not in a window of its session")?;
    let drawn = mine
        .into_iter()
        .filter(|(id, _)| id != client)
        .filter_map(|(id, label)| {
            let job = jobs.contains(&id);
            (job || label.starts_with(PANE)).then_some((id, job))
        })
        .collect();
    let keeper = windows
        .iter()
        .find(|w| w["label"] == KEEPER)
        .and_then(|w| blocks(w).into_iter().next())
        .map(|(id, _)| id);
    Ok(Layout {
        session,
        drawn,
        keeper,
    })
}

/// Does what `p` says. `client` is the Rex block of the TUI, `jobs` the blocks of the jobs `rx`
/// knows (a block of the TUI's window among them is a job in the drawer). The block that is in the
/// drawer afterwards, if any.
pub fn put(
    rex: &dyn Rex,
    client: &str,
    jobs: &[String],
    p: &Put,
) -> Result<Option<String>, String> {
    let l = layout(rex, client, jobs)?;
    let s = l.session.as_str();
    // The job that is shown, asked for again, goes away: Alt+t is a toggle.
    let close_only = match p {
        Put::Job(b) => l.drawn.iter().any(|(d, _)| d == b),
        Put::Close => true,
        Put::Pane { .. } => false,
    };
    let mut keeper = l.keeper.clone();
    for (block, job) in &l.drawn {
        if !job {
            rex.rex(&["block", "close", "-s", s, block])?;
            continue;
        }
        if keeper.is_none() {
            rex.rex(&[
                "window",
                "new",
                "-s",
                s,
                KEEPER,
                "--focus=false",
                "--",
                "sh",
                "-c",
                KEEPER_CMD,
            ])?;
            keeper = self::layout(rex, client, jobs)?.keeper;
        }
        let k = keeper
            .as_deref()
            .ok_or("no window rip-jobs to move the job back to")?;
        rex.rex(&["move", block, "below", k, "--ratio", BACK, "-s", s])?;
    }
    if close_only {
        return Ok(None);
    }
    match p {
        Put::Job(b) => {
            rex.rex(&["move", b, "below", client, "--ratio", RATIO, "-s", s])?;
            Ok(Some(b.clone()))
        }
        Put::Pane { label, cmd, cwd } => {
            let label = format!("{PANE}{label}");
            let cwd = cwd.to_string_lossy();
            let mut args = vec![
                "run",
                "-s",
                s,
                "-b",
                client,
                "--split=below",
                "--ratio",
                RATIO,
                "-c",
                &cwd,
                "--focus=false",
                "--label",
                &label,
                "--json",
            ];
            // The pane's `rip` finds the same ripd (copied from our environment when it is set).
            if std::env::var_os("RIPPERDOC_HOME").is_some() {
                args.extend(["--env", "RIPPERDOC_HOME"]);
            }
            args.extend(["--", "sh", "-c", cmd]);
            let out = rex.rex(&args)?;
            let v: Value = serde_json::from_str(&out).map_err(|e| format!("rex run: {e}"))?;
            Ok(v["block_ids"][0].as_str().map(str::to_string))
        }
        Put::Close => Ok(None),
    }
}

/// The text of a job's block as it is on screen now: its last `n` non-empty lines after the first
/// (the command `rx` printed).
pub fn tail(rex: &dyn Rex, session: &str, block: &str, n: usize) -> Result<Vec<String>, String> {
    let text = rex.rex(&["capture", "-s", session, "-b", block, "--trim", "--unwrap"])?;
    let rows: Vec<String> = text
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim_end().to_string())
        .collect();
    Ok(rows[rows.len().saturating_sub(n)..].to_vec())
}

#[cfg(test)]
pub(super) mod fake {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    /// A window: its label, its blocks (id, label).
    type Window = (String, Vec<(String, String)>);

    /// A Rex that has one session: windows with blocks, and keeps the layout as `move`, `run`,
    /// `window new` and `block close` change it. `calls` records every call.
    pub struct Fake {
        pub calls: Mutex<Vec<String>>,
        /// (window label, [(block id, label)])
        pub windows: Mutex<Vec<Window>>,
        n: Mutex<u32>,
    }

    impl Fake {
        pub fn new(windows: &[(&str, &[(&str, &str)])]) -> Self {
            Self {
                calls: Mutex::default(),
                windows: Mutex::new(
                    windows
                        .iter()
                        .map(|(w, bs)| {
                            (
                                w.to_string(),
                                bs.iter()
                                    .map(|(b, l)| (b.to_string(), l.to_string()))
                                    .collect(),
                            )
                        })
                        .collect(),
                ),
                n: Mutex::new(0),
            }
        }

        /// The blocks of the window with this label.
        pub fn blocks(&self, window: &str) -> Vec<String> {
            self.windows
                .lock()
                .unwrap()
                .iter()
                .filter(|(w, _)| w == window)
                .flat_map(|(_, bs)| bs.iter().map(|(b, _)| b.clone()))
                .collect()
        }

        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn take(&self, block: &str) -> Option<(String, String)> {
            let mut ws = self.windows.lock().unwrap();
            let mut got = None;
            for (_, bs) in ws.iter_mut() {
                if let Some(i) = bs.iter().position(|(b, _)| b == block) {
                    got = Some(bs.remove(i));
                }
            }
            // A window without blocks is gone, as in Rex.
            ws.retain(|(_, bs)| !bs.is_empty());
            got
        }
    }

    impl Rex for Fake {
        fn rex(&self, args: &[&str]) -> Result<String, String> {
            self.calls.lock().unwrap().push(args.join(" "));
            let flag = |name: &str| {
                args.iter()
                    .position(|a| *a == name)
                    .and_then(|i| args.get(i + 1))
                    .copied()
            };
            match args {
                ["window", "ls", ..] => {
                    let ws: Vec<Value> = self
                        .windows
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|(w, bs)| {
                            json!({"label": w, "layers": [{"blocks": bs.iter()
                                .map(|(b, l)| json!({"block_id": b, "label": l})).collect::<Vec<_>>()}]})
                        })
                        .collect();
                    Ok(
                        json!({"session_id": "session:1", "label": "work", "windows": ws})
                            .to_string(),
                    )
                }
                ["move", block, "below", anchor, ..] => {
                    let b = self.take(block).ok_or("no such block")?;
                    let mut ws = self.windows.lock().unwrap();
                    let w = ws
                        .iter_mut()
                        .find(|(_, bs)| bs.iter().any(|(x, _)| x == anchor))
                        .ok_or("no such anchor")?;
                    w.1.push(b);
                    Ok(String::new())
                }
                ["block", "close", _, _, block] => {
                    self.take(block).ok_or("no such block")?;
                    Ok(String::new())
                }
                ["window", "new", _, _, label, ..] => {
                    let mut n = self.n.lock().unwrap();
                    *n += 1;
                    self.windows.lock().unwrap().push((
                        label.to_string(),
                        vec![(format!("block:k{n}"), "shell".into())],
                    ));
                    Ok(String::new())
                }
                ["run", ..] => {
                    let anchor = flag("-b").ok_or("no anchor")?;
                    let label = flag("--label").unwrap_or_default().to_string();
                    let mut n = self.n.lock().unwrap();
                    *n += 1;
                    let id = format!("block:n{n}");
                    let mut ws = self.windows.lock().unwrap();
                    let w = ws
                        .iter_mut()
                        .find(|(_, bs)| bs.iter().any(|(x, _)| x == anchor))
                        .ok_or("no such anchor")?;
                    w.1.push((id.clone(), label));
                    Ok(json!({"block_ids": [id]}).to_string())
                }
                ["capture", ..] => Ok("$ cmd\nline 1\n\nline 2\nline 3\n".into()),
                _ => Err(format!("fake rex: {args:?}")),
            }
        }
    }
}
