//! `contrib/rex/rx` as `rip rx-hook` makes agents use it: a wrapped command must always return.
//! A fake `rex` stands in for Rex: its "pane" runs the command rx hands it, with a stdin nobody
//! ever writes to or closes (as a pane's tty is), and `rex wait --for` really times out.
//! Regression for wrapped commands that hung for ever: a pager waiting for a key in a short pane,
//! stdin read from the pane's tty, no bound on the wait, no way back to a plain run.
//! Needs `jq` (what rx itself needs); skipped without it.

use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const FAKE_REX: &str = r#"#!/bin/sh
D=$FAKE_REX_DIR
# rx puts its own bound in front: `rex --timeout 5s CMD ...`.
[ "$1" = --timeout ] && shift 2
case $1 in
  whoami) exit 0 ;;
  ls) echo '{"sessions":[{"label":"fakes"}]}' ;;
  window) [ "$2" != ls ] || echo '{"windows":[{"label":"rip-jobs","layers":[{"blocks":[{"block_id":"b0"}]}]}]}' ;;
  run)
    shift; w=
    while [ "$1" != -- ]; do [ "$1" = --wait ] && w=1; shift; done
    shift
    [ -z "$FAKE_NO_PANE" ] || { echo "no pane" >&2; exit 1; }
    rm -f "$D/rc" "$D/in"; mkfifo "$D/in"
    (sleep 20 > "$D/in" &) > /dev/null 2>&1
    ("$@" < "$D/in" > "$D/out" 2>&1; echo $? > "$D/rc.tmp"; mv "$D/rc.tmp" "$D/rc") > /dev/null 2>&1 &
    echo '{"block_ids":["b1"]}'
    [ -z "$w" ] || exec "$0" wait b1 ;;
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
  block) ;;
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
}

/// `rx COMMAND` against the fake Rex. `env` adds to a clean environment (no RIPPERDOC_RX_*).
fn rx(name: &str, command: &str, env: &[(&str, &str)]) -> Option<Run> {
    if Command::new("jq").arg("--version").output().is_err() {
        eprintln!("jq missing: skipped");
        return None;
    }
    let base = std::env::temp_dir().join(format!("rr-rx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let bin: PathBuf = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(base.join("home")).unwrap();
    let fake = bin.join("rex");
    std::fs::write(&fake, FAKE_REX).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../contrib/rex/rx");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let t = Instant::now();
    let out = Command::new("sh")
        .arg(&script)
        .arg(command)
        .env_clear()
        .env("PATH", path)
        .env("HOME", base.join("home"))
        .env("FAKE_REX_DIR", &base)
        .env("RX_SESSION", "fakes")
        .env("RX_WINDOW", "w")
        .env("RX_OWNER", "1")
        // A regression that waits for ever must fail this test, not hang it.
        .env("RX_MAX_WAIT", "15")
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let jobs = std::fs::read_dir(base.join("home/.cache/rx"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("jobs-"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    let _ = std::fs::remove_dir_all(&base);
    Some(Run {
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
    assert_eq!(lines.len(), 2, "{}", r.jobs);
    // S ID START PID SESSION BLOCK CALL THREAD CWD LABEL COMMAND
    let s = &lines[0];
    assert_eq!(
        (s[0], s[4], s[5], s[6]),
        ("S", "fakes", "b1", "toolu_01Ab-9"),
        "{s:?}"
    );
    assert_eq!(s[10], "echo hi; exit 3");
    assert_eq!((lines[1][0], lines[1][1], lines[1][3]), ("E", s[1], "3"));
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
