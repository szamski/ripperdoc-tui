//! The drawer: at most one split under the TUI, in the Rex window the TUI runs in, about a third of
//! its height: a pane of its own. It shows what `[open]` / Ctrl+Shift+t chose for a command (its output
//! file, or a live view of its Rex window while it runs when that window is in another session, a
//! block can only move inside its session) or a pop-out (the diff, a file, a thread, a log). A running
//! job that has its split in the TUI's own window has no drawer: `[open]` focuses the split.
//! Opening something else replaces what is there.
//!
//! The drawer has no state of its own: what is in it is read from the layout of the TUI's window
//! each time (a pane this module opened, which carries the label prefix `PANE`); a block the user
//! put there is left alone. That also holds after a hot reload of the TUI. `Rex` is the one door to
//! the `rex` CLI, so the logic is tested against a recording stand-in.

use super::rexev::{self, Stream};
use serde_json::Value;
use std::{path::PathBuf, process::Command};

/// Share of the window the drawer gets, percent.
const RATIO: &str = "35";
/// What the label of a pane opened here starts with.
const PANE: &str = "drawer · ";

/// The one door to `rex`: its arguments, its stdout or what it said on failure.
pub trait Rex: Send + Sync {
    fn rex(&self, args: &[&str]) -> Result<String, String>;

    /// The events of the session of `target` as they come (`rex events`); `None`: there is no
    /// stream, and whoever asks reads what it needs by itself.
    fn events(&self, _target: &str) -> Option<Stream> {
        None
    }
}

/// The real `rex`.
pub struct Cli;

impl Rex for Cli {
    fn events(&self, target: &str) -> Option<Stream> {
        rexev::spawn(target)
    }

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
    /// A command in a pane of its own. `job`: the Rex block of a running job whose output this
    /// shows; when that block is in the TUI's own window (a split beside it), it is focused instead
    /// and no pane is made.
    Pane {
        label: String,
        cmd: String,
        cwd: PathBuf,
        job: Option<String>,
    },
    /// Nothing: put away what is in it.
    Close,
}

/// The TUI's window as the drawer needs it.
struct Layout {
    /// `session_id`, the name `rex` takes for `-s` without ambiguity.
    session: String,
    /// The panes of the drawer that share the TUI's window with it.
    drawn: Vec<String>,
    /// Every other block of that window.
    beside: Vec<String>,
}

fn layout(rex: &dyn Rex, client: &str) -> Result<Layout, String> {
    let v: Value = serde_json::from_str(&rex.rex(&["window", "ls", "-s", client, "--json"])?)
        .map_err(|e| format!("rex window ls: {e}"))?;
    let session = v["session_id"]
        .as_str()
        .ok_or("rex window ls: no session")?
        .to_string();
    let windows = v["windows"].as_array().map_or(&[][..], Vec::as_slice);
    let mine = windows
        .iter()
        .map(|w| {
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
                .collect::<Vec<_>>()
        })
        .find(|b| b.iter().any(|(id, _)| id == client))
        .ok_or("the TUI's block is not in a window of its session")?;
    let drawn = mine
        .iter()
        .filter(|(id, label)| id != client && label.starts_with(PANE))
        .map(|(id, _)| id.clone())
        .collect();
    let beside = mine
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| id != client)
        .collect();
    Ok(Layout {
        session,
        drawn,
        beside,
    })
}

/// Does what `p` says. `client` is the Rex block of the TUI. The block that is in the drawer
/// afterwards, if any.
pub fn put(rex: &dyn Rex, client: &str, p: &Put) -> Result<Option<String>, String> {
    let l = layout(rex, client)?;
    let s = l.session.as_str();
    if let Put::Pane { job: Some(job), .. } = p
        && l.beside.contains(job)
    {
        rex.rex(&["focus", "-s", s, job])?;
        return Ok(None);
    }
    for block in &l.drawn {
        rex.rex(&["block", "close", "-s", s, block])?;
    }
    match p {
        Put::Pane {
            label, cmd, cwd, ..
        } => {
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

/// A TUI alone in its Rex session names the session and its window after the project folder (Rex's
/// own names are random: `tidal-spire`, `Window ca66d233`). `client` is the TUI's block. Any other
/// block in the session, a detached one too, is the user's own arrangement and nothing is renamed.
/// Each call is bounded by `--timeout`; the caller runs this off the UI thread and ignores the error.
pub fn name_session(rex: &dyn Rex, client: &str, cwd: &str) -> Result<(), String> {
    let label = crate::activity::folder(cwd);
    // A name that starts with `-` would be read as a flag.
    if label.is_empty() || label.starts_with(['-', '/']) {
        return Ok(());
    }
    let ask = |args: &[&str]| rex.rex(&[&["--timeout", "3s"], args].concat());
    let v: Value = serde_json::from_str(&ask(&["block", "ls", "-s", client, "--json"])?)
        .map_err(|e| format!("rex block ls: {e}"))?;
    let [only] = v["blocks"].as_array().map_or(&[][..], Vec::as_slice) else {
        return Ok(());
    };
    if only["block_id"] != client {
        return Ok(());
    }
    ask(&["session", "rename", client, label])?;
    if let Some(w) = only["window_id"].as_str() {
        ask(&["window", "rename", "-s", client, w, label])?;
    }
    Ok(())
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
        /// What `rex wait` answers for a block (an `Err` is its last stderr line).
        pub waits: Mutex<std::collections::HashMap<String, Result<String, String>>>,
        /// The stream `events` hands out, once.
        pub stream: Mutex<Option<Box<dyn std::io::BufRead + Send>>>,
        /// The sessions `events` was asked for.
        pub listened: Mutex<Vec<String>>,
        n: Mutex<u32>,
    }

    impl Fake {
        pub fn new(windows: &[(&str, &[(&str, &str)])]) -> Self {
            Self {
                calls: Mutex::default(),
                listened: Mutex::default(),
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
                waits: Mutex::default(),
                stream: Mutex::default(),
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

    /// A Rex session with `blocks` (the first is the TUI's) that records what it is asked.
    struct Session {
        blocks: Vec<&'static str>,
        calls: Mutex<Vec<String>>,
    }

    impl Rex for Session {
        fn rex(&self, args: &[&str]) -> Result<String, String> {
            // `--timeout 3s` leads every call.
            assert_eq!(args[..2], ["--timeout", "3s"]);
            self.calls.lock().unwrap().push(args[2..].join(" "));
            match args[2..] {
                ["block", "ls", ..] => Ok(json!({"blocks": self.blocks.iter()
                    .map(|b| json!({"block_id": b, "window_id": "window:w1"})).collect::<Vec<_>>()})
                .to_string()),
                _ => Ok(String::new()),
            }
        }
    }

    #[test]
    fn a_tui_alone_in_its_session_names_session_and_window_after_the_folder() {
        let run = |blocks: Vec<&'static str>, cwd: &str| {
            let s = Session {
                blocks,
                calls: Mutex::new(vec![]),
            };
            name_session(&s, "block:me", cwd).unwrap();
            s.calls.into_inner().unwrap()
        };
        assert_eq!(
            run(vec!["block:me"], "/w/ripperdoc/"),
            [
                "block ls -s block:me --json",
                "session rename block:me ripperdoc",
                "window rename -s block:me window:w1 ripperdoc",
            ]
        );
        // Another block (a split, a detached one) or another TUI's block: the user's, not ours.
        assert_eq!(run(vec!["block:me", "block:x"], "/w/a").len(), 1);
        assert_eq!(run(vec!["block:other"], "/w/a").len(), 1);
        // No usable folder name: nothing is asked at all.
        assert!(run(vec!["block:me"], "/").is_empty());
        assert!(run(vec!["block:me"], "/w/-x").is_empty());
    }

    impl Rex for Fake {
        fn events(&self, target: &str) -> Option<Stream> {
            self.listened.lock().unwrap().push(target.to_string());
            self.stream.lock().unwrap().take().map(Stream::of)
        }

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
                ["focus", ..] => Ok(String::new()),
                ["capture", ..] => Ok("$ cmd\nline 1\n\nline 2\nline 3\n".into()),
                ["wait", .., block] => self
                    .waits
                    .lock()
                    .unwrap()
                    .get(*block)
                    .cloned()
                    .unwrap_or_else(|| Err("fake rex: no verdict".into())),
                _ => Err(format!("fake rex: {args:?}")),
            }
        }
    }
}
