//! `contrib/rex/rx` as `rip rx-hook` makes agents use it: a wrapped command must always return.
//! A fake `rex` stands in for Rex: its "pane" runs the command rx hands it, with a stdin nobody
//! ever writes to or closes (as a pane's tty is), and `rex wait --for` really times out.
//! Regression for wrapped commands that hung for ever: a pager waiting for a key in a short pane,
//! stdin read from the pane's tty, no bound on the wait, no way back to a plain run.
//! Needs `jq` (what rx itself needs); skipped without it.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const FAKE_REX: &str = r#"#!/bin/sh
D=$FAKE_REX_DIR
# rx puts its own bound in front: `rex --timeout 5s CMD ...`.
[ "$1" = --timeout ] && shift 2
echo "$*" >> "$D/calls"
case $1 in
  whoami) exit 0 ;;
  ls) if [ -n "$FAKE_SLOW_NEW" ] && [ ! -f "$D/made" ]; then echo '{"sessions":[]}'; else echo '{"sessions":[{"label":"fakes"}]}'; fi ;;
  new) [ -z "$FAKE_SLOW_NEW" ] || sleep 0.5; echo x >> "$D/new.log"; touch "$D/made" ;;
  window) [ "$2" != ls ] || echo '{"windows":[{"label":"rip-jobs","layers":[{"blocks":[{"block_id":"b0"}]}]}]}' ;;
  run)
    shift; w=
    # A split (`rex run --split ...`) is a new block each time; a window is always b1.
    id=b1
    case " $* " in *" --split "*) id=b$(( $(wc -l < "$D/blocks" 2>/dev/null || echo 0) + 2 )); echo "$id" >> "$D/blocks" ;; esac
    while [ "$1" != -- ]; do [ "$1" = --wait ] && w=1; shift; done
    shift
    [ -z "$FAKE_NO_PANE" ] || { echo "no pane" >&2; exit 1; }
    rm -f "$D/rc" "$D/in"; mkfifo "$D/in"
    (sleep 20 > "$D/in" &) > /dev/null 2>&1
    ("$@" < "$D/in" > "$D/out" 2>&1; echo $? > "$D/rc.tmp"; mv "$D/rc.tmp" "$D/rc") > /dev/null 2>&1 &
    echo "{\"block_ids\":[\"$id\"],\"window_id\":\"w1\"}"
    [ -z "$w" ] || exec "$0" wait "$id" ;;
  wait)
    shift; lim=
    while [ $# -gt 0 ]; do [ "$1" = --for ] && { lim=${2%s}; shift; }; shift; done
    i=0
    while [ ! -f "$D/rc" ]; do
      i=$((i + 1))
      [ -z "$lim" ] || [ "$i" -le $((lim * 10)) ] || { echo "Error: wait timed out after ${lim}s" >&2; exit 1; }
      sleep 0.1
    done
    exit "$(cat "$D/rc")" ;;
  capture) cat "$D/out" ;;
  block)
    case $2 in
      # The TUI ($FAKE_TUI) and the blocks the fake made are in a window of the session sess:u.
      inspect) grep -qx "$3" "$D/blocks" 2>/dev/null || [ "$3" = "$FAKE_TUI" ] || exit 3
        echo '{"session_id":"sess:u","block":{"placement":"placed"}}' ;;
      call) echo "{\"columns\":${FAKE_COLS:-200}}" ;;
      close) for last; do :; done; grep -vx "$last" "$D/blocks" > "$D/blocks.tmp" 2>/dev/null; mv "$D/blocks.tmp" "$D/blocks" 2>/dev/null; true ;;
    esac ;;
  *) echo "fake rex: $*" >&2; exit 9 ;;
esac
"#;

struct Run {
    code: i32,
    out: String,
    err: String,
    took: Duration,
    /// What rx wrote to its job state file (`~/.cache/rx/jobs-*`).
    jobs: String,
    /// The logs it left (`~/.cache/rx/out/*.log`), one after the other.
    logs: String,
    /// Every call it (and its window) made to the fake `rex`, one per line.
    calls: String,
}

/// A directory with the fake `rex` in it and a home of its own.
fn setup(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("rr-rx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let bin: PathBuf = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(base.join("home")).unwrap();
    let fake = bin.join("rex");
    std::fs::write(&fake, FAKE_REX).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    base
}

/// `rx COMMAND` in `base` (from `setup`). `env` adds to a clean environment (no RIPPERDOC_RX_*).
fn rx_command(base: &Path, command: &str, env: &[(&str, &str)]) -> Command {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../contrib/rex/rx");
    let path = format!(
        "{}:{}",
        base.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let mut c = Command::new("sh");
    c.arg(&script)
        .arg(command)
        .env_clear()
        .env("PATH", path)
        .env("HOME", base.join("home"))
        .env("FAKE_REX_DIR", base)
        .env("RX_SESSION", "fakes")
        .env("RX_WINDOW", "w")
        .env("RX_OWNER", "1")
        // The commands of most of these tests are for the window; the others say `RX_REX=`.
        .env("RX_REX", "1")
        // A regression that waits for ever must fail this test, not hang it.
        .env("RX_MAX_WAIT", "15")
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::null());
    c
}

fn have_jq() -> bool {
    let ok = Command::new("jq").arg("--version").output().is_ok();
    if !ok {
        eprintln!("jq missing: skipped");
    }
    ok
}

/// `rx COMMAND` against the fake Rex.
fn rx(name: &str, command: &str, env: &[(&str, &str)]) -> Option<Run> {
    if !have_jq() {
        return None;
    }
    let base = setup(name);
    let t = Instant::now();
    let out = rx_command(&base, command, env).output().unwrap();
    let jobs = std::fs::read_dir(base.join("home/.cache/rx"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("jobs-"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    let logs = std::fs::read_dir(base.join("home/.cache/rx/out"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    let calls = std::fs::read_to_string(base.join("calls")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&base);
    Some(Run {
        logs,
        calls,
        jobs,
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&out.stdout).into(),
        err: String::from_utf8_lossy(&out.stderr).into(),
        took: t.elapsed(),
    })
}

#[test]
fn a_command_gets_no_pager_and_no_stdin() {
    // `cat` would wait for the pane's never-closing stdin, a pager for a key.
    let cmd = "echo \"pager=$GIT_PAGER/$PAGER/$MANPAGER\"; cat; echo stdin-eof; exit 3";
    let Some(r) = rx("stdin", cmd, &[]) else {
        return;
    };
    assert_eq!(r.code, 3, "{} / {}", r.out, r.err);
    assert!(r.out.contains("pager=cat/cat/cat"), "{}", r.out);
    assert!(r.out.contains("stdin-eof"), "{}", r.out);
}

#[test]
fn multi_line_heredoc_and_chain_return() {
    // The shape of the commands that hung: cd, heredoc, `;` and `&&` chains.
    let cmd = "cd /tmp && cat <<'EOF'\nline one\nEOF\necho after; sleep 1; echo done && true";
    let Some(r) = rx("chain", cmd, &[]) else {
        return;
    };
    assert_eq!(r.code, 0, "{} / {}", r.out, r.err);
    for want in ["line one", "after", "done"] {
        assert!(r.out.contains(want), "{want} in {}", r.out);
    }
}

#[test]
fn the_wait_is_bounded() {
    let Some(r) = rx("bound", "echo started; sleep 30", &[("RX_MAX_WAIT", "1")]) else {
        return;
    };
    assert_eq!(r.code, 124, "{} / {}", r.out, r.err);
    assert!(r.err.contains("RX_MAX_WAIT"), "{}", r.err);
    assert!(r.out.contains("started"), "{}", r.out);
    assert!(r.took < Duration::from_secs(10), "{:?}", r.took);
}

#[test]
fn without_a_pane_the_command_runs_plainly() {
    let Some(r) = rx("nopane", "echo plain; exit 4", &[("FAKE_NO_PANE", "1")]) else {
        return;
    };
    assert_eq!(r.code, 4, "{} / {}", r.out, r.err);
    assert!(r.out.contains("plain"), "{}", r.out);
    assert!(r.err.contains("running locally"), "{}", r.err);
}

#[test]
fn a_job_is_recorded_with_the_id_of_its_call_and_its_status() {
    let Some(r) = rx("jobs", "echo hi; exit 3", &[("RX_CALL", "toolu_01Ab-9")]) else {
        return;
    };
    assert_eq!(r.code, 3, "{} / {}", r.out, r.err);
    assert_eq!(r.out.trim(), "hi", "{}", r.out);
    let lines: Vec<Vec<&str>> = r.jobs.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines.len(), 3, "{}", r.jobs);
    // S ID START PID SESSION BLOCK CALL THREAD CWD LABEL COMMAND
    let s = &lines[0];
    assert_eq!(
        (s[0], s[4], s[5], s[6]),
        ("S", "fakes", "b1", "toolu_01Ab-9"),
        "{s:?}"
    );
    assert_eq!(s[10], "echo hi; exit 3");
    assert_eq!((lines[1][0], lines[1][1], lines[1][3]), ("E", s[1], "3"));
    // The window is closed once the job is over, and says so.
    assert_eq!((lines[2][0], lines[2][1]), ("P", s[1]), "{}", r.jobs);
    assert!(r.calls.contains("block close -s fakes b1"), "{}", r.calls);
    // An id that is more than one safe word is not recorded.
    let Some(r) = rx("jobs2", "true", &[("RX_CALL", "a b;x")]) else {
        return;
    };
    assert_eq!(
        r.jobs.lines().next().unwrap().split('\t').nth(6),
        Some(""),
        "{}",
        r.jobs
    );
}

#[test]
fn a_timed_out_job_is_recorded_as_124_so_that_it_is_not_pruned() {
    let Some(r) = rx("jobs124", "sleep 30", &[("RX_MAX_WAIT", "1")]) else {
        return;
    };
    assert_eq!(r.code, 124, "{}", r.err);
    assert!(
        r.jobs.contains("\t124\n") || r.jobs.ends_with("\t124"),
        "{}",
        r.jobs
    );
}

#[test]
fn rx_calls_made_together_make_the_session_once() {
    // Two rx that look for the session before either has made it: without the lock both made one
    // (two `rip-jobs` sessions). The fake `rex new` takes half a second.
    if !have_jq() {
        return;
    }
    let base = setup("race");
    let env = [("FAKE_SLOW_NEW", "1"), ("RX_MAX_WAIT", "5")];
    let started: Vec<_> = (0..3)
        .map(|_| {
            let mut c = rx_command(&base, "true", &env);
            c.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            c.spawn().unwrap()
        })
        .collect();
    for mut c in started {
        c.wait().unwrap();
    }
    let made = std::fs::read_to_string(base.join("new.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(made.lines().count(), 1, "sessions made: {made:?}");
}

/// Harmless stand-ins for the commands the heuristic knows by name: they only say they ran.
fn shims(base: &Path) {
    for n in [
        "npm", "pnpm", "vite", "docker", "cargo", "git", "watch", "uvicorn", "kubectl", "tsc",
    ] {
        let f = base.join("bin").join(n);
        std::fs::write(&f, "#!/bin/sh\necho \"shim $0 $*\"\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Did `command` go to Rex (a window was made for it)?
fn goes_to_rex(command: &str) -> bool {
    let base = setup("heur");
    shims(&base);
    let out = rx_command(&base, command, &[("RX_REX", "")])
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(base.join("calls")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&base);
    assert!(out.status.success(), "{command}: {out:?}");
    calls.lines().any(|l| l.starts_with("run "))
}

#[test]
fn what_does_not_end_by_itself_goes_to_rex_and_the_rest_runs_here() {
    if !have_jq() {
        return;
    }
    for long in [
        "npm run dev",
        "cd /tmp && pnpm dev --port 3000",
        "PORT=3000 npm start",
        "vite",
        "uvicorn app:app --reload",
        "cargo watch -x test",
        "watch ls",
        "tsc --noEmit --watch",
        "kubectl port-forward svc/x 80",
        "docker compose up",
    ] {
        assert!(goes_to_rex(long), "{long} should run in Rex");
    }
    for short in [
        "git log --oneline -3",
        "cargo test --workspace",
        "npm run build",
        "vite build",
        "tail -n 5 /dev/null",
        "docker compose up -d",
        "ls -la",
    ] {
        assert!(!goes_to_rex(short), "{short} should run here");
    }
}

#[test]
fn a_command_run_here_leaves_the_same_traces_as_a_job() {
    let Some(r) = rx(
        "here",
        "echo hi; echo oops >&2; exit 3",
        &[("RX_REX", ""), ("RX_CALL", "toolu_9")],
    ) else {
        return;
    };
    assert_eq!(r.code, 3, "{} / {}", r.out, r.err);
    assert_eq!(r.out, "hi\noops\n", "stdout and stderr are one stream");
    // No Rex at all, not even a look.
    assert_eq!(r.calls, "");
    // S (no session, no block), E, and no P: there is no window.
    let lines: Vec<Vec<&str>> = r.jobs.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines.len(), 2, "{}", r.jobs);
    let s = &lines[0];
    assert_eq!((s[0], s[4], s[5], s[6]), ("S", "", "", "toolu_9"), "{s:?}");
    assert_eq!(s[10], "echo hi; echo oops >&2; exit 3");
    assert_eq!((lines[1][0], lines[1][1], lines[1][3]), ("E", s[1], "3"));
    // The output is kept for rip.
    assert_eq!(r.logs, "hi\noops\n");
}

#[test]
fn a_command_run_here_has_no_pager_and_no_stdin_either() {
    let cmd = "echo \"pager=$GIT_PAGER\"; cat; echo stdin-eof";
    let Some(r) = rx("herein", cmd, &[("RX_REX", "")]) else {
        return;
    };
    assert_eq!(r.out, "pager=cat\nstdin-eof\n", "{}", r.err);
}

#[test]
fn the_window_is_named_after_the_command_and_the_thread_and_never_in_the_users_session() {
    if !have_jq() {
        return;
    }
    let base = setup("name");
    let title = base.join("thread-1");
    std::fs::write(&title, "Fix the login form\n").unwrap();
    let session = base.join("client");
    std::fs::write(&session, "block:abc-1\n").unwrap();
    let (session, title) = (session.to_string_lossy(), title.to_string_lossy());
    let out = rx_command(
        &base,
        "echo hi",
        &[
            ("RX_SESSION", ""),
            ("RIPPERDOC_RX_SESSION", "Ripperdoc"),
            ("RIPPERDOC_RX_SESSION_FILE", &session),
            ("RIPPERDOC_RX_WINDOW_FILE", &title),
        ],
    )
    .output()
    .unwrap();
    assert!(out.status.success(), "{out:?}");
    let calls = std::fs::read_to_string(base.join("calls")).unwrap();
    let jobs = std::fs::read_to_string(base.join("home/.cache/rx/jobs-abc-1")).unwrap();
    let _ = std::fs::remove_dir_all(&base);
    // The window and the block are named alike.
    assert!(
        calls.contains("window rename -s rip-jobs w1 echo hi · Fix the login form"),
        "{calls}"
    );
    assert!(
        calls.contains("--label echo hi · Fix the login form"),
        "{calls}"
    );
    // The session of the user is not used, nor made; the state file is the client's. (The block
    // of the client is only looked at: this one is not in a window, so no split.)
    assert!(
        !calls.contains("Ripperdoc") && !calls.contains("--split"),
        "{calls}"
    );
    assert!(calls.contains("run -s rip-jobs"), "{calls}");
    assert!(jobs.starts_with("S\t"), "{jobs}");
}

#[test]
fn the_screen_is_kept_and_the_window_goes_when_the_command_ends() {
    let Some(r) = rx("close", "echo one; echo two", &[]) else {
        return;
    };
    assert_eq!(r.out, "one\ntwo\n", "{}", r.err);
    assert_eq!(r.logs, "one\ntwo\n");
    let close = r.calls.lines().position(|l| l.starts_with("block close"));
    let capture = r.calls.lines().position(|l| l.starts_with("capture"));
    assert!(close.is_some() && capture < close, "{}", r.calls);
}

/// Everything under `home/.cache/rx` whose name starts with `prefix`, one after the other.
fn cached(base: &Path, dir: &str, prefix: &str) -> String {
    std::fs::read_dir(base.join("home/.cache/rx").join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect()
}

#[test]
fn a_window_rx_stopped_waiting_for_finishes_its_job_by_itself() {
    if !have_jq() {
        return;
    }
    let base = setup("late");
    let out = rx_command(
        &base,
        "echo started; sleep 2; echo late",
        &[("RX_MAX_WAIT", "1")],
    )
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(124), "{out:?}");
    // Nobody waits any more: the window writes the real end, the log, and closes.
    let t = Instant::now();
    while !cached(&base, "", "jobs-").contains("\nP\t") && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let state = cached(&base, "", "jobs-");
    let log = cached(&base, "out", "");
    let calls = std::fs::read_to_string(base.join("calls")).unwrap();
    let _ = std::fs::remove_dir_all(&base);
    let ends: Vec<&str> = state.lines().filter(|l| l.starts_with("E\t")).collect();
    assert_eq!(ends.len(), 2, "{state}");
    assert!(
        ends[0].ends_with("\t124") && ends[1].ends_with("\t0"),
        "{state}"
    );
    assert!(state.lines().last().unwrap().starts_with("P\t"), "{state}");
    assert_eq!(log, "started\nlate\n");
    assert!(calls.contains("block close"), "{calls}");
}

#[test]
fn old_and_surplus_logs_are_swept() {
    let base = setup("sweep");
    let dir = base.join("home/.cache/rx/out");
    std::fs::create_dir_all(&dir).unwrap();
    let day = Duration::from_secs(86_400);
    let hour = Duration::from_secs(3600);
    // (name, kilobytes, age): one is a month old, two are recent.
    for (name, kb, age) in [
        ("ancient.log", 1, 30 * day),
        ("a.log", 40, 2 * hour),
        ("b.log", 40, hour),
    ] {
        let f = dir.join(name);
        std::fs::write(&f, "x".repeat(kb * 1024)).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }
    // The old one goes by age; 80 KB are over the 60 KB allowed: the older of the two goes too.
    let out = rx_command(&base, "true", &[("RX_REX", ""), ("RX_LOG_MAX_KB", "60")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let has = |n: &str| dir.join(n).exists();
    let left = (has("ancient.log"), has("a.log"), has("b.log"));
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(left, (false, false, true));
}

// The split: a long command lands beside the block of the TUI, in the user's own window.

/// `rx` in a base with shims, for a TUI whose block is `block:tui` (as the client file says), 200
/// columns wide unless `env` says otherwise.
fn tui(base: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
    let client = base.join("client");
    std::fs::write(&client, "block:tui\n").unwrap();
    let title = base.join("thread-1");
    std::fs::write(&title, "Fix it\n").unwrap();
    let (client, title) = (client.to_string_lossy(), title.to_string_lossy());
    let mut c = rx_command(
        base,
        args[0],
        &[
            ("RX_SESSION", ""),
            ("FAKE_TUI", "block:tui"),
            ("RIPPERDOC_RX_SESSION_FILE", &client),
            ("RIPPERDOC_RX_WINDOW_FILE", &title),
            ("RX_REX", ""),
        ],
    );
    c.args(&args[1..]).envs(env.iter().copied());
    c
}

fn calls_of(base: &Path) -> Vec<String> {
    std::fs::read_to_string(base.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn jobs_of(base: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(base.join("home/.cache/rx/jobs-tui"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\t').map(String::from).collect())
        .collect()
}

#[test]
fn a_server_gets_a_split_on_the_right_of_the_tui_and_stays_until_it_is_stopped() {
    if !have_jq() {
        return;
    }
    let base = setup("split");
    shims(&base);
    let out = tui(&base, &["npm run dev"], &[]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let calls = calls_of(&base);
    let run = calls.iter().find(|c| c.starts_with("run ")).unwrap();
    assert!(
        run.starts_with("run -s sess:u -b block:tui --split right --ratio 40 ")
            && run.contains("--label npm run dev · Fix it"),
        "{run}"
    );
    // No window, nothing in `rip-jobs`, no rename.
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("window") || c.starts_with("new")),
        "{calls:?}"
    );
    // The job names the user's session and the split; it ended, and its block is still there.
    let jobs = jobs_of(&base);
    assert_eq!(
        (&jobs[0][0][..], &jobs[0][4][..], &jobs[0][5][..]),
        ("S", "sess:u", "b2"),
        "{jobs:?}"
    );
    assert_eq!(jobs[1][0], "E");
    assert!(jobs.iter().all(|j| j[0] != "P"), "{jobs:?}");
    assert!(
        !calls.iter().any(|c| c.starts_with("block close")),
        "{calls:?}"
    );

    // The agent stops it by its label: the block closes, the job is closed.
    let stop = tui(&base, &["--stop", "npm run dev"], &[])
        .output()
        .unwrap();
    assert!(stop.status.success(), "{stop:?}");
    assert!(
        String::from_utf8_lossy(&stop.stdout).contains("stopped"),
        "{stop:?}"
    );
    assert!(
        calls_of(&base)
            .iter()
            .any(|c| c == "block close -s sess:u b2")
    );
    assert_eq!(jobs_of(&base).last().unwrap()[0], "P");
    // A second stop finds nothing open; and a block that is not a job of rx is never closed.
    for target in ["npm run dev", "block:tui", "b9"] {
        let again = tui(&base, &["--stop", target], &[]).output().unwrap();
        assert_eq!(again.status.code(), Some(1), "{target}: {again:?}");
    }
    assert_eq!(
        calls_of(&base)
            .iter()
            .filter(|c| c.starts_with("block close"))
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn long_commands_started_together_share_one_split() {
    if !have_jq() {
        return;
    }
    let base = setup("stack");
    shims(&base);
    let started: Vec<_> = ["web", "api", "docs"]
        .iter()
        .map(|label| {
            let mut c = tui(&base, &["--bg", label, "npm run dev"], &[]);
            c.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            c.spawn().unwrap()
        })
        .collect();
    for mut c in started {
        assert!(c.wait().unwrap().success());
    }
    let runs: Vec<String> = calls_of(&base)
        .into_iter()
        .filter(|c| c.starts_with("run "))
        .collect();
    assert_eq!(runs.len(), 3, "{runs:?}");
    // One on the right of the TUI, the others below the newest block of the split.
    assert_eq!(
        runs.iter()
            .filter(|r| r.contains("-b block:tui --split right"))
            .count(),
        1,
        "{runs:?}"
    );
    assert!(
        runs.iter().any(|r| r.contains("-b b2 --split below")),
        "{runs:?}"
    );
    assert!(
        runs.iter().any(|r| r.contains("-b b3 --split below")),
        "{runs:?}"
    );
    // Each is a job of the thread, named by its label, in the one session.
    let jobs = jobs_of(&base);
    let started: Vec<_> = jobs.iter().filter(|j| j[0] == "S").collect();
    assert_eq!(started.len(), 3, "{jobs:?}");
    assert!(
        started
            .iter()
            .all(|j| j[4] == "sess:u" && j[7] == "thread-1"),
        "{jobs:?}"
    );
    for label in ["web", "api", "docs"] {
        assert!(
            started.iter().any(|j| j[9] == format!("{label} · Fix it")),
            "{label}: {jobs:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_command_that_is_not_a_server_closes_its_block_when_it_ends() {
    if !have_jq() {
        return;
    }
    let base = setup("splitclose");
    let out = tui(&base, &["echo built"], &[("RX_REX", "1")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "built\n");
    let calls = calls_of(&base);
    assert!(
        calls.iter().any(|c| c.contains("--split right")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == "block close -s sess:u b2"),
        "{calls:?}"
    );
    assert_eq!(jobs_of(&base).last().unwrap()[0], "P");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_narrow_tui_or_one_not_in_rex_gets_the_window_in_rip_jobs_as_before() {
    if !have_jq() {
        return;
    }
    // A phone: 45 columns would be left to a TUI beside a split.
    let base = setup("narrow");
    shims(&base);
    let out = tui(&base, &["npm run dev"], &[("FAKE_COLS", "80")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let calls = calls_of(&base);
    assert!(
        calls.iter().any(|c| c.starts_with("run -s rip-jobs ")),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|c| c.contains("--split")), "{calls:?}");
    // No such block (the TUI is gone) or RX_SESSION named: the same.
    for env in [("FAKE_TUI", "block:other"), ("RX_SESSION", "fakes")] {
        let base = setup("gone");
        shims(&base);
        let out = tui(&base, &["npm run dev"], &[env]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            !calls_of(&base).iter().any(|c| c.contains("--split")),
            "{env:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
    let _ = std::fs::remove_dir_all(&base);
}
