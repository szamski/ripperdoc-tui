//! Continue a thread in Claude Code: `rip claude` and the TUI's `/claude`. ripd keeps Claude's
//! session id on the thread, and Claude Code reopens it with `claude --resume ID` run in the
//! thread's folder (the transcript lives under that folder's slug in `~/.claude/projects`).

use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{Provider, State, Thread};
use std::{os::unix::process::CommandExt, path::Path};

/// The session id Claude Code can resume, or why there is none. An id from another machine's ripd
/// ends up in a command line: only what a session id is made of (and not a flag) passes.
pub fn session(t: &Thread) -> Result<&str, &'static str> {
    if !matches!(t.provider, Provider::Claude { .. }) {
        return Err("not a Claude thread");
    }
    match t.provider_session.as_deref() {
        None | Some("") => Err("no Claude session yet (send a message first)"),
        Some(s)
            if s.starts_with('-')
                || !s
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) =>
        {
            Err("the session id looks wrong")
        }
        Some(s) => Ok(s),
    }
}

/// A turn is under way: Claude Code opens a copy of the session, the thread goes on without it.
pub fn working(t: &Thread) -> bool {
    matches!(t.state, State::Running | State::AwaitingApproval)
}

pub const WORKING_NOTE: &str = "it is working: Claude Code will open a copy";

/// What a shell needs to read `s` as one word.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `cd '<cwd>' && claude --resume <session>`, to run on the thread's machine.
pub fn command(t: &Thread) -> Result<String, &'static str> {
    Ok(format!(
        "cd {} && claude --resume {}",
        quote(&t.cwd),
        session(t)?
    ))
}

/// The line `/claude` leaves in the status bar once `command` is on the clipboard; `host` is the
/// machine it has to run on when that is not this one.
pub fn status(t: &Thread, host: Option<&str>) -> String {
    match command(t) {
        Ok(cmd) => format!(
            "{}{cmd} - copied{}",
            host.map_or(String::new(), |h| format!("on {h}: ")),
            if working(t) {
                format!(" ({WORKING_NOTE})")
            } else {
                String::new()
            }
        ),
        Err(why) => format!("/claude: {why}"),
    }
}

/// The thread `rip claude` takes without an argument: the newest unarchived Claude thread with a
/// session that works in exactly `cwd`.
pub fn newest_in<'a>(threads: &'a [Thread], cwd: &str) -> Result<&'a Thread> {
    threads
        .iter()
        .filter(|t| t.cwd == cwd && t.archived_at.is_none() && session(t).is_ok())
        .max_by_key(|t| t.updated_at)
        .ok_or_else(|| anyhow!("no Claude thread with a session in {cwd}; name one: rip claude ID"))
}

/// `rip claude [THREAD]`. Local: run Claude Code in the thread's folder, in place of this process.
/// Another machine (`--host`, `--remote`) or `--print`: only the command, to run there.
pub fn run(thread: Option<&str>, print: bool) -> Result<()> {
    let mut c = crate::conn::Conn::open()?;
    let id = thread.map(|p| c.resolve(p)).transpose()?;
    let threads = c.threads()?;
    let t = match &id {
        Some(id) => threads
            .iter()
            .find(|t| &t.id == id)
            .context("thread gone")?,
        None => newest_in(&threads, &std::env::current_dir()?.to_string_lossy())?,
    };
    let cmd = command(t).map_err(|e| anyhow!(e))?;
    let target = crate::conn::current();
    if print {
        println!("{cmd}");
        return Ok(());
    }
    if target.is_remote() {
        println!("{cmd}");
        eprintln!("run it on {}", target.label());
        return Ok(());
    }
    if !Path::new(&t.cwd).is_dir() {
        bail!("the thread's folder {} is gone", t.cwd);
    }
    if working(t) {
        eprintln!("{WORKING_NOTE}");
    }
    let err = std::process::Command::new("claude")
        .args(["--resume", session(t).map_err(|e| anyhow!(e))?])
        .current_dir(&t.cwd)
        .exec();
    Err(anyhow!(err)).context("exec claude (is Claude Code installed?)")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude(cwd: &str, session: Option<&str>, state: State, updated_at: i64) -> Thread {
        Thread {
            id: format!("t{updated_at}"),
            project: "/p".into(),
            provider: Provider::Claude {
                permission_mode: None,
                model: None,
                effort: None,
            },
            cwd: cwd.into(),
            state,
            provider_session: session.map(Into::into),
            role: Default::default(),
            worktree: None,
            imported_from: None,
            title: None,
            model: None,
            updated_at,
            archived_at: None,
            created_by: None,
            agents_running: 0,
        }
    }

    const ID: &str = "0b7e3c52-9a41-4f0e-8d6b-2c1a5e9f7d34";

    #[test]
    fn the_command_quotes_the_folder_and_names_the_session() {
        let t = claude("/w/it's here $HOME", Some(ID), State::Idle, 1);
        assert_eq!(
            command(&t).unwrap(),
            format!(r"cd '/w/it'\''s here $HOME' && claude --resume {ID}")
        );
    }

    #[test]
    fn the_status_says_where_to_run_it_and_that_the_thread_is_working() {
        let mut t = claude("/srv/app", Some(ID), State::Idle, 1);
        let plain = format!("cd '/srv/app' && claude --resume {ID} - copied");
        assert_eq!(status(&t, None), plain);
        assert_eq!(status(&t, Some("mini")), format!("on mini: {plain}"));
        t.state = State::Running;
        assert_eq!(
            status(&t, None),
            format!("{plain} (it is working: Claude Code will open a copy)")
        );
    }

    #[test]
    fn only_a_claude_thread_with_a_sane_session_continues() {
        let mut t = claude("/p", None, State::Idle, 1);
        assert_eq!(
            command(&t),
            Err("no Claude session yet (send a message first)")
        );
        assert_eq!(
            status(&t, None),
            "/claude: no Claude session yet (send a message first)"
        );
        for bad in ["", "-x", "a b", "a;b", "a'b", "$(id)"] {
            t.provider_session = Some(bad.into());
            assert!(command(&t).is_err(), "{bad:?}");
        }
        t.provider_session = Some(ID.into());
        t.provider = Provider::Acp {
            command: vec!["grok".into()],
        };
        assert_eq!(command(&t), Err("not a Claude thread"));
    }

    #[test]
    fn without_a_thread_the_newest_usable_one_of_this_folder() {
        let mut archived = claude("/p", Some(ID), State::Idle, 9);
        archived.archived_at = Some(1);
        let threads = [
            claude("/p", Some(ID), State::Idle, 2),
            claude("/p", Some("newer"), State::Idle, 5),
            claude("/p", None, State::Idle, 7),
            claude("/p/sub", Some("deeper"), State::Idle, 8),
            archived,
        ];
        assert_eq!(newest_in(&threads, "/p").unwrap().id, "t5");
        let err = newest_in(&threads, "/other").unwrap_err().to_string();
        assert!(
            err.contains("no Claude thread with a session in /other"),
            "{err}"
        );
    }
}
