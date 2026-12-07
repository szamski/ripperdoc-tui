//! Pop-outs: the diff, a file, this thread or its log in a Rex pane of their own, below the
//! Lineage pane in the right column of the TUI's window. Placement is `rx --pop` (contrib/rex/rx),
//! which owns the layout, the lock and the state of that column; this module only decides whether
//! a pop-out is possible here and runs rx with the client's block (`RX_CLIENT`, our own
//! `$REX_BLOCK`). The panes run `rip view diff|file`, `rip tui --thread` and `rip tail`.
//!
//! Without Rex (no `$REX_BLOCK`), with an `rx` that predates `--pop`, on a phone-sized terminal or
//! for what lives on another machine, nothing opens: the TUI's own view shows the same thing
//! (the diff overlay, a text layer with the file, the output of the last turn) and one line says why.

use super::{App, Msg, Overlay, Screen, hosts, viewer::Viewer};
use crate::{conn, view};
use rip_proto::{Event, EventKind};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// What an `rx` that can pop out has in it (a comment of the script).
const MARK: &str = "rx-pop-v1";
/// Narrower than this (a phone is about 45 columns) a split would be useless.
const MIN_WIDTH: u16 = 60;
/// A file in the text layer of the fallback is cut here.
const MAX_FALLBACK: u64 = 200_000;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Pop {
    Diff,
    /// `PATH[:LINE]`, or the file of the last tool call that has one.
    File(Option<String>),
    Thread,
    Tail,
}

/// Why nothing opened in Rex.
#[derive(Debug, PartialEq)]
pub(super) enum Why {
    NoRex,
    OldRx,
    Narrow,
    /// An ad-hoc `--remote`: the pane would have no token.
    Remote,
    /// A file of another machine.
    Elsewhere,
}

impl Why {
    fn say(&self) -> &'static str {
        match self {
            Why::NoRex => "not in Rex: shown here instead",
            Why::OldRx => "rx is too old for pop-outs (install contrib/rex/rx): shown here instead",
            Why::Narrow => "too narrow for a split: shown here instead",
            Why::Remote => "no pop-out for --remote (its token stays here): shown here instead",
            Why::Elsewhere => "that file is on another machine: shown here instead",
        }
    }
}

/// What the world offers a pop-out.
pub(super) struct Env {
    /// `$REX_BLOCK` of this TUI.
    pub block: Option<String>,
    /// An `rx` that knows `--pop`.
    pub rx: Option<PathBuf>,
    pub width: u16,
}

impl Env {
    pub fn here() -> Self {
        Self {
            block: std::env::var("REX_BLOCK").ok(),
            rx: find_rx(),
            // Unknown (not a terminal): do not block on it.
            width: ratatui::crossterm::terminal::size().map_or(u16::MAX, |(w, _)| w),
        }
    }
}

/// Does this `rx` script know `--pop`?
fn knows_pop(path: &Path) -> bool {
    use std::io::Read;
    let mut buf = vec![];
    std::fs::File::open(path)
        .and_then(|f| f.take(1 << 16).read_to_end(&mut buf))
        .is_ok()
        && String::from_utf8_lossy(&buf).contains(MARK)
}

/// The `rx` to use: `$RIPPERDOC_RX`, the installed `~/.agents/bin/rx`, `~/.local/bin/rx`, then the
/// `PATH`; the first that knows `--pop`.
pub(super) fn find_rx() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::var_os("RIPPERDOC_RX")
        .map(PathBuf::from)
        .into_iter()
        .chain(
            home.iter()
                .flat_map(|h| [h.join(".agents/bin/rx"), h.join(".local/bin/rx")]),
        )
        .chain(std::env::split_paths(&path).map(|d| d.join("rx")))
        .find(|p| knows_pop(p))
}

/// Can a pop-out open here? The block to put it beside and the `rx` to ask, or why not.
pub(super) fn decide(env: &Env, adhoc_remote: bool) -> Result<(&str, &Path), Why> {
    let block = env
        .block
        .as_deref()
        .filter(|b| b.starts_with("block:"))
        .ok_or(Why::NoRex)?;
    if adhoc_remote {
        return Err(Why::Remote);
    }
    if env.width < MIN_WIDTH {
        return Err(Why::Narrow);
    }
    let rx = env.rx.as_deref().ok_or(Why::OldRx)?;
    Ok((block, rx))
}

/// `s` as one shell word.
fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The command a pane runs: `rip [--host H] ARGS…`.
fn pane_cmd(exe: &str, host: Option<&str>, args: &[&str]) -> String {
    let mut c = q(exe);
    if let Some(h) = host {
        c.push_str(&format!(" --host {}", q(h)));
    }
    for a in args {
        c.push(' ');
        c.push_str(&q(a));
    }
    c
}

/// The paths a tool call names, newest call first: `file_path`, `path`, `filePath`,
/// `notebook_path` of its input.
fn named_files(evs: &[Event]) -> impl Iterator<Item = &str> {
    evs.iter()
        .rev()
        .filter(|e| e.kind == EventKind::ToolCall)
        .filter_map(|e| {
            ["file_path", "path", "filePath", "notebook_path"]
                .iter()
                .find_map(|k| e.payload["input"][k].as_str())
        })
        .filter(|p| !p.is_empty())
}

/// The file the thread last touched: the newest tool call whose path is a file on disk (a
/// `Grep` names a directory).
pub(super) fn last_file(evs: &[Event], cwd: &Path) -> Option<PathBuf> {
    named_files(evs)
        .map(|p| view::absolute(p, cwd))
        .find(|p| p.is_file())
}

/// `/pop ARG`: what the words after it ask for.
pub(super) fn parse(arg: &str) -> Option<Pop> {
    let arg = arg.trim();
    let (word, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
    let rest = rest.trim();
    match word {
        "" | "diff" if rest.is_empty() => Some(Pop::Diff),
        "file" | "view" => Some(Pop::File(Some(rest.to_string()).filter(|r| !r.is_empty()))),
        "thread" if rest.is_empty() => Some(Pop::Thread),
        "log" | "tail" if rest.is_empty() => Some(Pop::Tail),
        _ => None,
    }
}

impl App {
    /// The key and the slash command: pop `p` out of the TUI, or show it here.
    pub(super) fn pop_out(&mut self, p: Pop) {
        self.pop_with(p, &Env::here());
    }

    pub(super) fn pop_command(&mut self, arg: &str) {
        match parse(arg) {
            Some(p) => self.pop_out(p),
            None => self.status = "usage: /pop [diff | file [PATH[:LINE]] | thread | log]".into(),
        }
    }

    fn pop_with(&mut self, p: Pop, env: &Env) {
        self.status.clear();
        let Some(key) = self
            .current
            .clone()
            .filter(|_| self.screen == Screen::Thread)
        else {
            self.status = "open a thread to pop it out".into();
            return;
        };
        let (peer, id) = self.unscope(&key);
        let id = id.to_string();
        let host = peer
            .map(|i| self.peers[i].name.clone())
            .or_else(conn::host_name);
        let adhoc = host.is_none() && conn::remote_url().is_some();
        let thread = self.raw.iter().find(|t| t.id == key);
        let cwd = thread
            .map(|t| PathBuf::from(&t.cwd))
            .filter(|d| peer.is_none() && d.is_dir())
            .unwrap_or_else(|| PathBuf::from(&self.cwd));
        let title = thread
            .and_then(|t| t.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| hosts::short(&key));

        // What the pane shows; a file is resolved here, where its thread's folder is known.
        let file = match &p {
            Pop::File(arg) => {
                let found = match arg {
                    Some(a) => {
                        let (path, line) = view::split_target(a);
                        let abs = view::absolute(&path, &cwd);
                        Some((abs, line))
                    }
                    None => self
                        .events
                        .get(&key)
                        .and_then(|e| last_file(e, &cwd))
                        .map(|f| (f, None)),
                };
                match found {
                    Some(f) => Some(f),
                    None => {
                        self.status =
                            "no file in the tool calls of this thread: /pop file PATH".into();
                        return;
                    }
                }
            }
            _ => None,
        };

        let gate = decide(env, adhoc).and_then(|ok| {
            if file.is_some() && peer.is_some() {
                Err(Why::Elsewhere)
            } else {
                Ok(ok)
            }
        });
        let (block, rx) = match gate {
            Ok(ok) => ok,
            Err(why) => return self.fall_back(&p, why, file.map(|f| f.0)),
        };

        let exe = std::env::current_exe()
            .ok()
            .filter(|e| e.exists())
            .map_or_else(|| "rip".to_string(), |e| e.to_string_lossy().into_owned());
        let host = host.as_deref();
        let (label, cmd) = match (&p, &file) {
            (Pop::Diff, _) => (
                "diff".to_string(),
                pane_cmd(&exe, host, &["view", "diff", "--thread", &id]),
            ),
            (Pop::File(_), Some((path, line))) => {
                let target = path.to_string_lossy().into_owned()
                    + &line.map_or(String::new(), |n| format!(":{n}"));
                let name = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                (
                    format!("file · {name}"),
                    pane_cmd(&exe, host, &["view", "file", &target]),
                )
            }
            (Pop::Thread, _) => (
                format!("thread · {}", title.chars().take(24).collect::<String>()),
                // The pane's agent commands stay in this client's column: it reports our block.
                format!(
                    "env REX_BLOCK={} {}",
                    q(block),
                    pane_cmd(&exe, host, &["tui", "--thread", &id])
                ),
            ),
            _ => (
                format!("log · {}", title.chars().take(24).collect::<String>()),
                pane_cmd(&exe, host, &["tail", &id]),
            ),
        };

        // rx takes a second or two (several `rex` calls, a lock): not on the UI thread.
        let mut c = Command::new(rx);
        c.args(["--pop", &label, &cmd])
            .env("RX_CLIENT", block)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let say = match c.output() {
                Ok(o) if o.status.success() => return,
                Ok(o) => String::from_utf8_lossy(&o.stderr)
                    .lines()
                    .last()
                    .unwrap_or("rx failed")
                    .to_string(),
                Err(e) => format!("rx: {e}"),
            };
            let _ = tx.send(Msg::Note(format!("pop-out: {say}")));
        });
    }

    /// The same thing in the TUI, and the reason in one line.
    fn fall_back(&mut self, p: &Pop, why: Why, file: Option<PathBuf>) {
        match p {
            Pop::Diff => self.open_diff(),
            Pop::Tail => self.open_output(None),
            Pop::Thread => {}
            Pop::File(_) => {
                let Some(path) = file else { return };
                let text = std::fs::File::open(&path).and_then(|f| {
                    use std::io::Read;
                    let mut s = String::new();
                    f.take(MAX_FALLBACK).read_to_string(&mut s)?;
                    Ok(s)
                });
                match text {
                    Ok(t) => {
                        let name = path.to_string_lossy();
                        self.overlay = Some(Overlay::Viewer(Viewer::new(&name, t)));
                    }
                    Err(e) => {
                        self.status = format!("{}: {e}", path.display());
                        return;
                    }
                }
            }
        }
        // Not over an error the view itself reported (a thread without snapshots).
        if self.overlay.is_some() || matches!(p, Pop::Thread) {
            self.status = why.say().into();
        }
    }
}

#[cfg(test)]
mod tests;
