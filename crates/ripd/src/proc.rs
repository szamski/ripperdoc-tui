//! What the two agent adapters share about their child process: it leads a process group of its
//! own (so the agent's tools, shells and MCP servers die with it), its stderr is drained as it is
//! written (a full pipe would block the agent) into a bounded tail kept for failures, and its stdout
//! is read as lossily decoded lines of bounded size (one bad byte or runaway line must not end a
//! session).

use std::{
    io,
    process::ExitStatus,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    task::JoinHandle,
    time::timeout,
};

/// The longest line of agent output that is parsed; a longer one is dropped without being buffered.
const MAX_LINE: usize = 64 << 20;
/// How much of the end of stderr is kept.
const STDERR_KEEP: usize = 16 << 10;
/// How long the agent gets to end after SIGTERM before the whole group is killed.
const KILL_GRACE: Duration = Duration::from_secs(2);
/// How long what the agent wrote before it ended is still read once it has.
const DRAIN: Duration = Duration::from_millis(500);

/// Lines of an agent's stdout. Cancel-safe (the only await is `fill_buf`), so `next` can be a
/// `select!` branch.
pub struct Lines {
    r: BufReader<ChildStdout>,
    buf: Vec<u8>,
    /// The line being read is over `MAX_LINE`: its rest is discarded up to the newline.
    skipping: bool,
}

impl Lines {
    /// The next line decoded lossily (invalid UTF-8 becomes U+FFFD), `None` at the end of the
    /// stream. An over-long line comes back empty, which no caller can parse, so it is skipped.
    pub async fn next(&mut self) -> io::Result<Option<String>> {
        loop {
            let avail = self.r.fill_buf().await?;
            if avail.is_empty() {
                // The end: a last line without a newline still counts.
                return Ok((!self.buf.is_empty() || self.skipping).then(|| self.take()));
            }
            let end = avail.iter().position(|b| *b == b'\n');
            let used = end.map_or(avail.len(), |i| i + 1);
            let chunk = &avail[..end.unwrap_or(avail.len())];
            if !self.skipping {
                if self.buf.len() + chunk.len() > MAX_LINE {
                    self.skipping = true;
                    self.buf = Vec::new();
                } else {
                    self.buf.extend_from_slice(chunk);
                }
            }
            self.r.consume(used);
            if end.is_some() {
                return Ok(Some(self.take()));
            }
        }
    }

    fn take(&mut self) -> String {
        let line = if std::mem::take(&mut self.skipping) {
            String::new()
        } else {
            String::from_utf8_lossy(&self.buf).into_owned()
        };
        // A big message must not keep its memory for the rest of the session.
        if self.buf.capacity() > (1 << 20) {
            self.buf = Vec::new();
        } else {
            self.buf.clear();
        }
        line
    }
}

/// The end of what an agent wrote to stderr, collected while it runs.
pub struct Stderr {
    tail: Arc<Mutex<Vec<u8>>>,
    task: JoinHandle<()>,
}

impl Stderr {
    fn drain(mut e: ChildStderr) -> Self {
        let tail = Arc::<Mutex<Vec<u8>>>::default();
        let kept = tail.clone();
        let task = tokio::spawn(async move {
            let mut chunk = [0u8; 8192];
            while let Ok(n @ 1..) = e.read(&mut chunk).await {
                let mut t = kept.lock().unwrap();
                t.extend_from_slice(&chunk[..n]);
                if t.len() > STDERR_KEEP {
                    let cut = t.len() - STDERR_KEEP;
                    t.drain(..cut);
                }
            }
        });
        Self { tail, task }
    }

    /// The kept end of stderr, trimmed. The stream ends with the process, so this waits a moment
    /// for the last of it (not for ever: a leftover of the agent may hold the pipe open).
    pub async fn tail(&mut self) -> String {
        let _ = timeout(Duration::from_millis(500), &mut self.task).await;
        let t = self.tail.lock().unwrap();
        String::from_utf8_lossy(&t).trim().to_string()
    }
}

impl Drop for Stderr {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The agent process. It leads its own process group; `kill` ends the whole group and so does
/// dropping it while the process has not been reaped.
pub struct Proc {
    child: Child,
    group: libc::pid_t,
    reaped: bool,
    /// How the leader ended, once `read` or `wait` has seen it.
    status: Option<ExitStatus>,
}

/// Start `cmd` as the leader of a new process group, with all three pipes.
pub fn spawn(cmd: &mut Command) -> io::Result<(Proc, ChildStdin, Lines, Stderr)> {
    let mut child = cmd
        .process_group(0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take().expect("piped");
    let lines = Lines {
        r: BufReader::new(child.stdout.take().expect("piped")),
        buf: Vec::new(),
        skipping: false,
    };
    let err = Stderr::drain(child.stderr.take().expect("piped"));
    // A group of its own: its id is the child's pid.
    let group = child.id().expect("just spawned") as libc::pid_t;
    Ok((
        Proc {
            child,
            group,
            reaped: false,
            status: None,
        },
        stdin,
        lines,
        err,
    ))
}

impl Proc {
    fn signal(&self, sig: libc::c_int) {
        // Safety: plain syscall; an ended group is ESRCH, which is ignored.
        unsafe { libc::killpg(self.group, sig) };
    }

    /// SIGTERM to the group, SIGKILL after the grace (also for what outlived the leader), reaped.
    // ponytail: the leader's grace is the grace of the group; per-process escalation if a tool
    // is ever found that needs longer to clean up.
    pub async fn kill(&mut self) {
        if self.reaped {
            return;
        }
        self.signal(libc::SIGTERM);
        let _ = timeout(KILL_GRACE, self.child.wait()).await;
        self.signal(libc::SIGKILL);
        let _ = self.child.wait().await;
        self.reaped = true;
    }

    /// The leader ended by itself: reap it, and end what it left behind.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let status = self.child.wait().await?;
        self.reaped = true;
        self.signal(libc::SIGKILL);
        self.status = Some(status);
        Ok(status)
    }

    /// The next line of `lines`, `None` at the end. The end is also the leader's: a tool or MCP
    /// server it left behind can keep the pipe open for ever, so once the leader has ended (its
    /// group is killed then) only what is already written is read, for a moment at most.
    pub async fn read(&mut self, lines: &mut Lines) -> io::Result<Option<String>> {
        if self.status.is_none() {
            tokio::select! {
                l = lines.next() => return l,
                s = self.wait() => { s?; }
            }
        }
        match timeout(DRAIN, lines.next()).await {
            Ok(l) => l,
            // A stray still holds the pipe: what the leader wrote last, without its newline, is
            // still a line (the end of the stream would have returned it).
            Err(_) => Ok((!lines.buf.is_empty() || lines.skipping).then(|| lines.take())),
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // Not reaped: the group still exists, so its id still means it.
        if !self.reaped {
            self.signal(libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines_of(script: &str) -> (Proc, Lines, Stderr) {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        let (p, _stdin, lines, err) = spawn(&mut c).unwrap();
        (p, lines, err)
    }

    #[tokio::test]
    async fn invalid_utf8_is_replaced_and_an_overlong_line_is_dropped_not_buffered() {
        let (mut p, mut lines, _e) = lines_of(
            r#"printf 'a\377b\nok\n'; head -c 70000000 /dev/zero | tr '\0' x; printf '\nlast'"#,
        )
        .await;
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("a\u{fffd}b"));
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("ok"));
        // 70 MB > MAX_LINE: nothing to parse, and the line after it still comes.
        assert_eq!(lines.next().await.unwrap().as_deref(), Some(""));
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("last"));
        assert_eq!(lines.next().await.unwrap(), None);
        p.wait().await.unwrap();
    }

    #[tokio::test]
    async fn stderr_is_drained_while_the_agent_runs_and_only_its_end_is_kept() {
        // 3 MB to stderr is far more than a pipe holds: the script ends only if it is drained.
        let (mut p, mut lines, mut err) =
            lines_of(r#"head -c 3000000 /dev/zero | tr '\0' e >&2; echo END >&2; echo done"#).await;
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("done"));
        p.wait().await.unwrap();
        let tail = err.tail().await;
        assert!(
            tail.ends_with("END") && tail.len() <= STDERR_KEEP,
            "{}",
            tail.len()
        );
    }

    #[tokio::test]
    async fn a_leader_that_ends_while_a_stray_holds_stdout_ends_the_stream_after_its_last_line() {
        // The stray leaves the group (own session), so only the leader's end can close the stream.
        let (mut p, mut lines, _e) = lines_of(
            r#"perl -e 'use POSIX; setsid(); exec "sleep", "3"' & echo before; sleep 0.2; echo last; exit 3"#,
        )
        .await;
        let t = std::time::Instant::now();
        let mut got = vec![];
        while let Some(l) = p.read(&mut lines).await.unwrap() {
            got.push(l);
        }
        assert_eq!(got, ["before", "last"]);
        assert!(
            t.elapsed() < Duration::from_millis(2500),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(p.wait().await.unwrap().code(), Some(3));
    }

    #[tokio::test]
    async fn a_last_line_without_a_newline_survives_a_stray_that_holds_stdout() {
        let (mut p, mut lines, _e) = lines_of(
            r#"perl -e 'use POSIX; setsid(); exec "sleep", "3"' & sleep 0.2; printf 'first\nunfinished'; exit 0"#,
        )
        .await;
        let mut got = vec![];
        while let Some(l) = p.read(&mut lines).await.unwrap() {
            got.push(l);
        }
        assert_eq!(got, ["first", "unfinished"]);
    }

    #[tokio::test]
    async fn kill_ends_the_whole_process_group() {
        let dir = std::env::temp_dir().join(format!("proc-kill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("pid");
        let (mut p, mut lines, _e) = lines_of(&format!(
            "sleep 4711 & echo $! > {}; echo up; wait",
            pidfile.display()
        ))
        .await;
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("up"));
        let pid: libc::pid_t = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        p.kill().await;
        // Reparented to init when its parent died; gone once the signal is handled.
        let t = std::time::Instant::now();
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(t.elapsed() < Duration::from_secs(5), "grandchild survived");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
