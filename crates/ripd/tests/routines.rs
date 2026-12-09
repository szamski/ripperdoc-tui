//! Stage 19B, against a real ripd with a fake `claude` first in PATH: a thread that a usage limit
//! stopped is continued at the reset (and the TUI is told), a routine runs on its schedule into a
//! new, titled thread that is marked as the routine's, and a webhook filters, dedupes and needs
//! the token. (The clock-driven rules are unit tests in `hub/routines/tests.rs`.)

mod common;

use common::{call, dir, events, texts, try_call, until};
use rip_proto::{Rpc, routine::civil_from_days};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Fails the first message that says `limit-me` the way Claude does when a limit stops a turn: a
/// rejected window, then an error result. Everything else is answered.
const FAKE_CLAUDE: &str = r#"#!/bin/bash
d=$(dirname "$0")
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read -r l; do
  echo "$l" >> "$d/claude.in"
  if [[ "$l" == *limit-me* && ! -e "$d/limited" ]]; then
    touch "$d/limited"
    reset=$(( $(date +%s) + 2 ))
    echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":'$reset',"rateLimitType":"five_hour","overageStatus":"rejected"}}'
    echo '{"type":"result","subtype":"success","is_error":true,"result":"You'\''ve hit your limit","terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
  else
    echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"ok"}]}}'
    echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
  fi
done
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(home: &Path, ws: Option<u16>) -> Daemon {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let p = bin.join("claude");
    std::fs::write(&p, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    // No `claude` call to title a thread.
    std::fs::write(home.join("config"), "auto_title=off\nsnapshots=off\n").unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let sock = home.join("ripd.sock");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ripd"));
    cmd.env("RIPPERDOC_HOME", home).env("PATH", path);
    if let Some(port) = ws {
        cmd.env("RIPPERDOC_WS", format!("127.0.0.1:{port}"));
    }
    let d = Daemon(cmd.spawn().unwrap());
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    d
}

fn project(home: &Path) -> PathBuf {
    let p = home.join("proj");
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn thread_state(home: &Path, id: &str) -> Option<String> {
    let all = call(home, "thread.list", json!({}));
    let t = all.as_array()?.iter().find(|t| t["id"] == id)?;
    t["state"].as_str().map(String::from)
}

fn user_msgs(home: &Path, thread: &str) -> Vec<String> {
    texts(&events(home, thread), "user_msg")
}

#[test]
fn a_thread_a_limit_stopped_is_continued_at_the_reset_and_the_tui_is_told() {
    let home = dir("limit");
    let _d = start(&home, None);
    let cwd = project(&home);
    let t = call(
        &home,
        "thread.create",
        json!({"provider": common::claude(), "cwd": cwd, "prompt": "limit-me please"}),
    );
    let id = t["id"].as_str().unwrap().to_string();
    until("the turn failed on the limit", || {
        (thread_state(&home, &id)? == "failed").then_some(())
    });

    // A subscriber of the thread learns when it resumes.
    let mut w = UnixStream::connect(home.join("ripd.sock")).unwrap();
    w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let req = Rpc::request(1, "events.subscribe", json!({"thread": id, "from_seq": 1}));
    writeln!(w, "{}", serde_json::to_string(&req).unwrap()).unwrap();
    let mut r = BufReader::new(w);
    let mut wait = None;
    let t0 = Instant::now();
    while wait.is_none() && t0.elapsed() < Duration::from_secs(5) {
        let mut l = String::new();
        if r.read_line(&mut l).unwrap_or(0) == 0 {
            break;
        }
        let m: Rpc = serde_json::from_str(&l).unwrap();
        if m.method.as_deref() == Some("resume") {
            wait = m.params;
        }
    }
    let wait = wait.expect("a resume notification");
    assert_eq!(wait["auto"], true);
    assert!(wait["reset_at"].as_i64().unwrap() > 1_700_000_000);

    // At the reset (a few seconds on) ripd sends the continuation to the same thread, once.
    until("the thread was continued", || {
        (user_msgs(&home, &id).len() == 2 && thread_state(&home, &id)? == "idle").then_some(())
    });
    assert_eq!(
        user_msgs(&home, &id),
        ["limit-me please", "Continue where you left off."]
    );
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(user_msgs(&home, &id).len(), 2, "not a second time");
}

fn iso(t: u64) -> String {
    let (y, m, d) = civil_from_days((t / 86_400) as i64);
    let s = t % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn a_routine_runs_on_schedule_into_a_titled_thread_marked_as_its_run() {
    let home = dir("run");
    let _d = start(&home, None);
    let cwd = project(&home);
    let r = call(
        &home,
        "routine.add",
        json!({"title": "nightly", "prompt": "check the build", "cwd": cwd,
            "schedule": {"type": "once", "at": iso(now() + 2)}}),
    );
    let rid = r["id"].as_str().unwrap().to_string();
    assert!(r["next_run_at"].as_i64().is_some());
    // The scheduler looks every few seconds.
    let thread = until("the routine ran", || {
        let all = call(&home, "routine.list", json!({}));
        let r = all.as_array()?.iter().find(|r| r["id"] == rid)?;
        (r["run_count"] == 1).then(|| r.clone())
    });
    assert_eq!(
        (
            &thread["last_status"],
            &thread["enabled"],
            &thread["next_run_at"]
        ),
        (&json!("ok"), &json!(false), &Value::Null)
    );
    let id = until("its thread", || {
        let all = call(&home, "thread.list", json!({}));
        let t = all.as_array()?.iter().find(|t| {
            t["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("nightly · 20"))
        })?;
        Some(t["id"].as_str()?.to_string())
    });
    until("the turn ended", || {
        (thread_state(&home, &id)? == "idle").then_some(())
    });
    assert_eq!(user_msgs(&home, &id), ["check the build"]);

    // The run is recorded against the routine, with its thread.
    let db = rusqlite::Connection::open_with_flags(
        home.join("ripd.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mark: (String, String) = db
        .query_row("SELECT routine, thread FROM routine_runs", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(mark, (rid.clone(), id.clone()));

    // Run now: a second thread of its own.
    let out = call(&home, "routine.run", json!({"id": rid}));
    let second = out["thread"].as_str().unwrap();
    assert_ne!(second, id);
    assert_eq!(call(&home, "routine.list", json!({}))[0]["run_count"], 2);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

#[test]
fn a_routine_with_a_worktree_runs_each_run_in_its_own_one_off_the_fetched_origin() {
    let home = dir("wt");
    let _d = start(&home, None);
    let (origin, repo, other) = (
        home.join("origin.git"),
        home.join("repo"),
        home.join("other"),
    );
    git(&home, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    git(&home, &["init", "-q", "-b", "main", "repo"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "-q", "origin", "main"]);
    // origin moves on after the repo last looked: only a fetch brings it in.
    git(&home, &["clone", "-q", origin.to_str().unwrap(), "other"]);
    std::fs::write(other.join("b.txt"), "b\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "from origin"]);
    git(&other, &["push", "-q", "origin", "main"]);

    let r = call(
        &home,
        "routine.add",
        json!({"title": "wt", "prompt": "go", "cwd": repo, "enabled": false,
            "schedule": {"type": "interval", "seconds": 3600},
            "worktree": {"base": "main", "from_origin": true}}),
    );
    let rid = r["id"].as_str().unwrap().to_string();
    assert_eq!(r["worktree"], json!({"base": "main", "from_origin": true}));

    // Two runs in the same second: two worktrees, both with the commit that was only on origin.
    let ids: Vec<String> = (0..2)
        .map(|_| {
            let out = call(&home, "routine.run", json!({"id": rid}));
            out["thread"].as_str().unwrap().to_string()
        })
        .collect();
    let all = call(&home, "thread.list", json!({}));
    let paths: Vec<PathBuf> = ids
        .iter()
        .map(|id| {
            let t = all
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == *id)
                .unwrap();
            assert!(
                t["worktree"]["branch"]
                    .as_str()
                    .unwrap()
                    .starts_with("rip/")
            );
            let cwd = PathBuf::from(t["cwd"].as_str().unwrap());
            assert!(cwd.starts_with(home.join("worktrees")), "{cwd:?}");
            assert!(cwd.join("b.txt").exists(), "{cwd:?} is not off origin/main");
            cwd
        })
        .collect();
    assert_ne!(paths[0], paths[1]);

    // A base that does not exist fails the run (not the scheduler), with the reason in last_status.
    call(
        &home,
        "routine.edit",
        json!({"id": rid, "worktree": {"base": "no-such-branch", "from_origin": true}}),
    );
    assert!(try_call(&home, "routine.run", json!({"id": rid})).is_err());
    let r = &call(&home, "routine.list", json!({}))[0];
    assert!(
        r["last_status"].as_str().unwrap().starts_with("error: "),
        "{r}"
    );
    // An empty base clears the setting: runs are in the cwd itself again.
    let r = call(
        &home,
        "routine.edit",
        json!({"id": rid, "worktree": {"base": ""}}),
    );
    assert_eq!(r["worktree"], Value::Null);
}

fn post(port: u16, path: &str, token: Option<&str>, body: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let code = out[9..12].parse().unwrap();
    let body = out.split_once("\r\n\r\n").map_or("", |p| p.1);
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// A POST whose body is `Transfer-Encoding: chunked` (no Content-Length), in two chunks.
fn post_chunked(port: u16, path: &str, token: &str, parts: [&str; 2]) -> (u16, Value) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        parts[0].len(),
        parts[0],
        parts[1].len(),
        parts[1]
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let code = out[9..12].parse().unwrap();
    let body = out.split_once("\r\n\r\n").map_or("", |p| p.1);
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[test]
fn a_webhook_needs_the_token_applies_its_filters_and_runs_a_request_once() {
    let home = dir("hook");
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let _d = start(&home, Some(port));
    let read = |f: &str| {
        std::fs::read_to_string(home.join(f))
            .unwrap()
            .trim()
            .to_string()
    };
    // The webhook has a token of its own: the master one (which opens the RPC) is not a webhook
    // credential, and the webhook one does not open the WebSocket.
    let (token, master) = (read("hook_token"), read("token"));
    assert_ne!(token, master);
    assert_eq!(token.len(), 64);
    assert_eq!(
        std::fs::metadata(home.join("hook_token"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(post(port, "/hook/x", Some(&master), "{}").0, 401);
    let upgrade = |t: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            s,
            "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {t}\r\n\r\n"
        )
        .unwrap();
        let mut buf = [0u8; 12];
        s.read_exact(&mut buf).unwrap();
        String::from_utf8_lossy(&buf[9..12]).into_owned()
    };
    assert_eq!(upgrade(&master), "101");
    assert_eq!(upgrade(&token), "401");
    let cwd = project(&home);
    let r = call(
        &home,
        "routine.add",
        json!({"title": "intake", "prompt": "handle the request", "cwd": cwd,
            "schedule": {"type": "webhook",
                "filters": [{"path": "body.request_id", "op": "startsWith", "value": "x-"}],
                "dedupe": "{{body.request_id}}"}}),
    );
    let rid = r["id"].as_str().unwrap();
    assert_eq!(r["next_run_at"], Value::Null);
    let hook = format!("/hook/{rid}");
    let tok = Some(token.as_str());

    assert_eq!(post(port, &hook, None, "{}").0, 401);
    assert_eq!(post(port, &hook, Some("nope"), "{}").0, 401);
    // A refusal is answered before the body is read; the answer must still arrive, not a reset.
    let big = "x".repeat(300_000);
    for _ in 0..5 {
        assert_eq!(post(port, &hook, None, &big).0, 401);
    }
    assert_eq!(post(port, "/hook/nothere", tok, "{}").0, 404);
    assert_eq!(
        post(port, &hook, tok, r#"{"request_id":"y-1"}"#),
        (200, json!({"status": "ignored"}))
    );

    let (code, out) = post(port, &hook, tok, r#"{"request_id":"x-1","what":"deploy"}"#);
    assert_eq!((code, &out["status"]), (202, &json!("started")), "{out}");
    let id = out["thread"].as_str().unwrap();
    let msgs = user_msgs(&home, id);
    assert_eq!(msgs.len(), 1);
    assert!(
        msgs[0].starts_with("handle the request") && msgs[0].contains("\"what\":\"deploy\""),
        "{msgs:?}"
    );

    // The same request id again: not run again. A new one, with the token in the query: run.
    assert_eq!(
        post(port, &hook, tok, r#"{"request_id":"x-1"}"#),
        (200, json!({"status": "duplicate"}))
    );
    let (code, _) = post(
        port,
        &format!("{hook}?token={token}"),
        None,
        r#"{"request_id":"x-2"}"#,
    );
    assert_eq!(code, 202);
    assert_eq!(call(&home, "routine.list", json!({}))[0]["run_count"], 2);
    // R2-8: a sender without Content-Length (chunked) is served, not answered 411.
    let (code, out) = post_chunked(port, &hook, &token, [r#"{"request_id":"#, r#""x-chunk"}"#]);
    assert_eq!((code, &out["status"]), (202, &json!("started")), "{out}");
    assert_eq!(
        post_chunked(port, &hook, &token, [r#"{"request_id":"#, r#""x-chunk"}"#]),
        (200, json!({"status": "duplicate"}))
    );

    // The token never reaches the agent: the routine's thread has no trace of it.
    assert!(!user_msgs(&home, id).concat().contains(&token));
    // Disabled: refused.
    call(
        &home,
        "routine.enable",
        json!({"id": rid, "enabled": false}),
    );
    assert_eq!(post(port, &hook, tok, r#"{"request_id":"x-3"}"#).0, 409);
}
