//! The events of the Rex session the jobs live in, the user's own for a split beside the TUI,
//! `rip-jobs` for a window there (`rex events --json -s SESSION`): one process for the whole TUI, read by one
//! thread (`jobs`), killed when the TUI lets go of it. What Rex says (observed, Rex 2026-12): a
//! block appearing (`block_created`), its program ending (`block_event` / `child_exited` with the
//! exit code), the block closing (`block_closed`), what it listens on (`block_event` /
//! `ports_changed`, the payload is the reply of `com.superlogical.terminal.ports`); the rest
//! (`process_changed`, `client_connected`, `session_view_changed` ...) is noise here. Rex has no
//! event for output: a screen is only ever read with `rex capture`.

use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

/// What `jobs` wants to hear of Rex.
#[derive(Debug, PartialEq)]
pub(super) enum Ev {
    /// A block was made (`rx` writes the job's `S` line a moment later).
    Created,
    /// The program of a block ended with this status (-1: killed by a signal).
    Exited(String, i32),
    /// A block was closed.
    Closed(String),
    /// What a block listens on now (`ports::ports_urls`).
    Ports(String, Vec<String>),
}

/// One line of `rex events --json`: `Some` for the events above.
pub(super) fn parse(line: &str) -> Option<Ev> {
    let v: Value = serde_json::from_str(line).ok()?;
    let e = &v["payload"]["event"];
    let p = &e["payload"];
    let block = || p["block_id"].as_str().map(str::to_string);
    match e["type"].as_str()? {
        "block_created" => Some(Ev::Created),
        "block_closed" => Some(Ev::Closed(block()?)),
        "block_event" if p["name"] == "child_exited" => Some(Ev::Exited(
            block()?,
            p["payload"]["exit_code"].as_i64()? as i32,
        )),
        "block_event" if p["name"] == "ports_changed" => Some(Ev::Ports(
            block()?,
            super::ports::ports_urls(&p["payload"]).ok()?,
        )),
        _ => None,
    }
}

/// A running `rex events`: its lines go to one reader (`lines`), the process is killed when this is
/// dropped, which ends that reader too.
pub struct Stream {
    lines: Option<Box<dyn BufRead + Send>>,
    child: Option<Child>,
}

impl Stream {
    /// A stream that is only its lines (tests).
    #[cfg(test)]
    pub fn of(lines: impl BufRead + Send + 'static) -> Self {
        Self {
            lines: Some(Box::new(lines)),
            child: None,
        }
    }

    /// The lines, for the one thread that reads them.
    pub(super) fn lines(&mut self) -> Option<Box<dyn BufRead + Send>> {
        self.lines.take()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// `rex events` for the session `target` (its id: `-s` takes a label or a block too). Never
/// starts a Rex server; `None` without a `rex`.
pub(super) fn spawn(target: &str) -> Option<Stream> {
    let mut child = Command::new("rex")
        .args(["events", "--json", "--autostart=false", "-s", target])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    Some(Stream {
        lines: Some(Box::new(BufReader::new(out))),
        child: Some(child),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str, payload: &str) -> String {
        format!(
            r#"{{"type":"session_event","payload":{{"session_id":"session:1","event":{{"type":"{kind}","payload":{payload}}}}}}}"#
        )
    }

    #[test]
    fn the_events_of_a_job_are_told_apart_from_the_noise() {
        let exit = ev(
            "block_event",
            r#"{"block_id":"block:b1","creator_name":"x","name":"child_exited","payload":{"exit_code":3,"error":"exit status 3"}}"#,
        );
        assert_eq!(parse(&exit), Some(Ev::Exited("block:b1".into(), 3)));
        let killed = ev(
            "block_event",
            r#"{"block_id":"block:b1","name":"child_exited","payload":{"exit_code":-1}}"#,
        );
        assert_eq!(parse(&killed), Some(Ev::Exited("block:b1".into(), -1)));
        assert_eq!(
            parse(&ev("block_closed", r#"{"block_id":"block:b2"}"#)),
            Some(Ev::Closed("block:b2".into()))
        );
        assert_eq!(
            parse(&ev("block_created", r#"{"block_id":"block:b3"}"#)),
            Some(Ev::Created)
        );
        let ports = ev(
            "block_event",
            r#"{"block_id":"block:b4","name":"ports_changed","payload":{"status":"ok","ports":[{"port":5173,"address":"::","protocol":"tcp"}]}}"#,
        );
        assert_eq!(
            parse(&ports),
            Some(Ev::Ports(
                "block:b4".into(),
                vec!["http://localhost:5173".into()]
            ))
        );
        // Noise, other block events, torn and foreign lines.
        for line in [
            ev(
                "block_event",
                r#"{"block_id":"block:b1","name":"process_changed","payload":{}}"#,
            ),
            ev("client_connected", r#"{"client_id":"client:1"}"#),
            ev("session_view_changed", r#"{"revision":4}"#),
            ev(
                "block_event",
                r#"{"block_id":"block:b1","name":"child_exited","payload":{}}"#,
            ),
            r#"{"type":"session_event","payl"#.to_string(),
            String::new(),
        ] {
            assert_eq!(parse(&line), None, "{line}");
        }
    }
}
