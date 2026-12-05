//! Stage 7: reload without losing turns, permission mode changes, attachments, titles. Fake `claude`
//! and ACP agents are shell scripts that log what they were started with and sent.

use rip_proto::Rpc;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// Logs its arguments (one line per start) and every message sent to it. A message containing
// "slow" takes two seconds to answer.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
echo "$*" >> "$PWD/claude.args"
echo $$ >> "$PWD/claude.pids"
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read -r l; do
  printf '%s\n' "$l" >> "$PWD/claude.stdin"
  case "$l" in *slow*) sleep 2;; esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"ok"}]}}'
  echo '{"type":"result","is_error":false,"session_id":"c1","permission_denials":[]}'
done
"#;

// ACP agent that takes images only when `image` exists in its cwd; logs every request.
const FAKE_ACP: &str = r#"#!/bin/sh
rid() { echo "$1" | sed 's/.*"id":\([0-9]*\).*/\1/'; }
read l
if [ -f "$PWD/image" ]; then caps='"promptCapabilities":{"image":true}'; else caps='"promptCapabilities":{}'; fi
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{'"$caps"'}}}'
read l
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
while read l; do
  echo "$l" >> "$PWD/acp.prompts"
  echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}'
  echo '{"jsonrpc":"2.0","id":'"$(rid "$l")"',"result":{"stopReason":"end_turn"}}'
done
"#;

// PNG magic plus three bytes, and the same as base64; likewise a JPEG start.
const PNG: [u8; 11] = [0x89, b'P', b'N', b'G', 13, 10, 26, 10, 1, 2, 3];
const PNG_B64: &str = "iVBORw0KGgoBAgM=";
const JPEG: [u8; 5] = [0xff, 0xd8, 0xff, 0xe0, 7];
const JPEG_B64: &str = "/9j/4Ac=";

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rl-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `home` with a fake `claude` on the PATH of the daemon.
fn start(home: &Path) -> Daemon {
    script(&home.join("bin"), "claude", FAKE_CLAUDE);
    let path = format!(
        "{}:{}",
        home.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", home)
            .env("PATH", path)
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    d
}

struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    id: u64,
}

impl Client {
    fn try_connect(home: &Path) -> Option<Self> {
        let w = UnixStream::connect(home.join("ripd.sock")).ok()?;
        w.set_read_timeout(Some(Duration::from_secs(15))).ok()?;
        Some(Self {
            r: BufReader::new(w.try_clone().ok()?),
            w,
            id: 0,
        })
    }
    fn connect(home: &Path) -> Self {
        Self::try_connect(home).unwrap()
    }
    fn read(&mut self) -> Option<Rpc> {
        let mut l = String::new();
        (self.r.read_line(&mut l).ok()? > 0).then(|| serde_json::from_str(&l).unwrap())
    }
    fn try_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.id += 1;
        let line = serde_json::to_string(&Rpc::request(self.id, method, params)).unwrap();
        writeln!(self.w, "{line}").map_err(|e| e.to_string())?;
        loop {
            let m = self.read().ok_or("connection closed")?;
            if m.id == Some(json!(self.id)) {
                return match m.error {
                    Some(e) => Err(e.message),
                    None => Ok(m.result.unwrap()),
                };
            }
        }
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }
}

/// Events of `thread` from the start up to and including the `n`th time it goes idle.
fn until_idle(home: &Path, thread: &str, n: usize) -> Vec<Value> {
    let mut c = Client::connect(home);
    c.call("events.subscribe", json!({"thread": thread, "from_seq": 1}));
    let (mut out, seen) = (vec![], Cell::new(0));
    while let Some(m) = c.read() {
        if m.method.as_deref() != Some("event") {
            continue;
        }
        let ev = m.params.unwrap();
        out.push(ev.clone());
        if ev["kind"] == "state_changed" && ev["payload"]["state"] == "idle" {
            seen.set(seen.get() + 1);
            if seen.get() == n {
                return out;
            }
        }
    }
    panic!("stream ended before {n} idle events of {thread}: {out:?}");
}

fn user_texts(evs: &[Value]) -> Vec<String> {
    evs.iter()
        .filter(|e| e["kind"] == "user_msg")
        .map(|e| e["payload"]["text"].as_str().unwrap().to_string())
        .collect()
}

fn kinds(evs: &[Value], kind: &str) -> Vec<Value> {
    evs.iter()
        .filter(|e| e["kind"] == kind)
        .map(|e| e["payload"].clone())
        .collect()
}

fn status(home: &Path) -> Option<Value> {
    Client::try_connect(home)?
        .try_call("daemon.status", json!({}))
        .ok()
}

/// Wait for a daemon with another `boot` than `old`, riding out the gap of the exec.
fn wait_new(home: &Path, old: i64) -> Value {
    let t = Instant::now();
    loop {
        if let Some(s) = status(home).filter(|s| s["boot"].as_i64() != Some(old)) {
            return s;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "no new ripd");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn create(c: &mut Client, home: &Path, cwd: &str, prompt: &str) -> String {
    let cwd = home.join(cwd);
    std::fs::create_dir_all(&cwd).unwrap();
    let t = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": cwd, "prompt": prompt}),
    );
    t["id"].as_str().unwrap().into()
}

fn lines(path: PathBuf) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn reload_waits_for_the_turn_queues_sends_and_loses_nothing() {
    let home = dir("reload");
    let _d = start(&home);
    let mut c = Client::connect(&home);
    let a = create(&mut c, &home, "a", "slow one");
    let b = create(&mut c, &home, "b", "hello");
    until_idle(&home, &b, 1);
    let before = c.call("daemon.status", json!({}));
    assert_eq!(before["draining"], false);

    // `a` is two seconds into a turn, `b` is idle.
    let t0 = Instant::now();
    let r = c.call("daemon.reload", json!({}));
    assert_eq!(
        (r["draining"].clone(), r["active_turns"].clone()),
        (json!(true), json!(1))
    );
    // A send during the drain is accepted, not run.
    c.call("thread.send", json!({"thread": a, "text": "queued a"}));
    c.call("thread.send", json!({"thread": b, "text": "queued b"}));

    let after = wait_new(&home, before["boot"].as_i64().unwrap());
    assert!(
        t0.elapsed() >= Duration::from_millis(1000),
        "the turn was cut short"
    );
    assert_eq!(after["pid"], before["pid"], "an exec keeps the pid");
    assert_eq!(after["draining"], false);

    // Delivered by the new daemon, after the turn that was running.
    let ea = until_idle(&home, &a, 2);
    assert_eq!(user_texts(&ea), ["slow one", "queued a"]);
    let eb = until_idle(&home, &b, 2);
    assert_eq!(user_texts(&eb), ["hello", "queued b"]);
    for evs in [&ea, &eb] {
        assert!(kinds(evs, "error").is_empty(), "{evs:?}");
        assert!(
            !evs.iter().any(|e| e["payload"]["state"] == "failed"),
            "{evs:?}"
        );
        assert_eq!(kinds(evs, "agent_text").len(), 2);
    }
    // The agent of each thread was started again with the session of the first.
    for name in ["a", "b"] {
        let args = lines(home.join(name).join("claude.args"));
        assert_eq!(args.len(), 2, "{args:?}");
        assert!(args[1].contains("--resume"), "{args:?}");
    }
    let list = Client::connect(&home).call("thread.list", json!({}));
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|t| t["state"] == "idle"),
        "{list}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn reload_gives_up_after_the_timeout_and_force_does_not() {
    let home = dir("force");
    let _d = start(&home);
    let mut c = Client::connect(&home);
    let a = create(&mut c, &home, "a", "slow");
    let boot = c.call("daemon.status", json!({}))["boot"].as_i64().unwrap();

    c.call("daemon.reload", json!({"timeout_secs": 1}));
    let t = Instant::now();
    let s = loop {
        let s = c.call("daemon.status", json!({}));
        if s["error"].is_string() {
            break s;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no verdict: {s}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        s["error"].as_str().unwrap().contains("reload aborted"),
        "{s}"
    );
    assert_eq!(
        (s["draining"].clone(), s["boot"].as_i64()),
        (json!(false), Some(boot))
    );
    // The daemon went on as before: the turn finishes and the thread takes new work.
    until_idle(&home, &a, 1);
    c.call("thread.send", json!({"thread": a, "text": "after"}));
    until_idle(&home, &a, 2);

    // Forced: the turn is abandoned and the daemon restarts at the deadline.
    c.call("thread.send", json!({"thread": a, "text": "slow again"}));
    c.call("daemon.reload", json!({"timeout_secs": 1, "force": true}));
    let new = wait_new(&home, boot);
    assert_eq!(new["draining"], false);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn configure_changes_the_mode_from_the_next_turn() {
    let home = dir("mode");
    let _d = start(&home);
    let mut c = Client::connect(&home);
    let id = create(&mut c, &home, "a", "one");
    until_idle(&home, &id, 1);

    let t = c.call(
        "thread.configure",
        json!({"thread": id, "permission_mode": "plan"}),
    );
    assert_eq!(t["provider"]["claude"]["permission_mode"], "plan");
    assert!(
        c.try_call(
            "thread.configure",
            json!({"thread": id, "permission_mode": "plan --dangerously-skip-permissions"})
        )
        .is_err(),
        "a mode is a word, not arguments"
    );
    // Nothing happens to the idle agent until there is a turn for it.
    assert_eq!(lines(home.join("a/claude.args")).len(), 1);
    c.call("thread.send", json!({"thread": id, "text": "two"}));
    let evs = until_idle(&home, &id, 2);
    let args = lines(home.join("a/claude.args"));
    assert_eq!(args.len(), 2, "{args:?}");
    assert!(args[0].contains("--permission-mode default"), "{args:?}");
    assert!(args[1].contains("--permission-mode plan"), "{args:?}");
    assert!(args[1].contains("--resume"), "{args:?}");
    assert!(kinds(&evs, "error").is_empty(), "{evs:?}");
    // The old process went when the new one was asked for, not at its own idle timeout.
    let pids = lines(home.join("a/claude.pids"));
    assert_eq!(pids.len(), 2, "{pids:?}");
    let t = Instant::now();
    while Command::new("kill")
        .args(["-0", &pids[0]])
        .output()
        .unwrap()
        .status
        .success()
    {
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the old claude {} is still running",
            pids[0]
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // And once only: the next turn reuses the process.
    c.call("thread.send", json!({"thread": id, "text": "three"}));
    until_idle(&home, &id, 3);
    assert_eq!(lines(home.join("a/claude.args")).len(), 2);

    // An agent with two modes only says so.
    let acp = script(&home, "acp.sh", FAKE_ACP);
    let g = c.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [acp]}}, "cwd": home, "prompt": "hi"}),
    );
    let err = c
        .try_call(
            "thread.configure",
            json!({"thread": g["id"], "permission_mode": "plan"}),
        )
        .unwrap_err();
    assert!(
        err.contains("only the modes default and full-access"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_claude_attachment_is_an_image_block_with_the_sniffed_type() {
    let home = dir("img");
    let _d = start(&home);
    let mut c = Client::connect(&home);
    let id = create(&mut c, &home, "a", "first");
    until_idle(&home, &id, 1);
    // A JPEG named .png, and a text file: the content decides, not the name or the client's mime.
    let src = home.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("shot.png"), JPEG).unwrap();
    std::fs::write(src.join("real.png"), PNG).unwrap();
    std::fs::write(src.join("notes.txt"), "hello").unwrap();
    let att = |n: &str, mime: &str| json!({"path": src.join(n), "mime": mime});
    c.call(
        "thread.send",
        json!({"thread": id, "text": "what is this?", "attachments": [
            att("shot.png", "image/png"), att("real.png", "image/png"), att("notes.txt", "text/plain")]}),
    );
    let evs = until_idle(&home, &id, 2);

    let sent: Value =
        serde_json::from_str(lines(home.join("a/claude.stdin")).last().unwrap()).unwrap();
    let blocks = sent["message"]["content"].as_array().unwrap();
    let images: Vec<(&str, &str)> = blocks
        .iter()
        .filter(|b| b["type"] == "image")
        .map(|b| {
            assert_eq!(b["source"]["type"], "base64");
            (
                b["source"]["media_type"].as_str().unwrap(),
                b["source"]["data"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        images,
        [("image/jpeg", JPEG_B64), ("image/png", PNG_B64)],
        "{blocks:?}"
    );
    let text = blocks.last().unwrap();
    assert_eq!(text["type"], "text");
    let t = text["text"].as_str().unwrap();
    assert!(
        t.starts_with("what is this?") && t.contains("notes.txt"),
        "{t}"
    );
    assert!(
        !t.contains("shot.png"),
        "an image sent as a block is not also a path: {t}"
    );

    // History keeps what was attached, with ripd's copies; the originals may go.
    let user = kinds(&evs, "user_msg").pop().unwrap();
    let files = user["attachments"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(files[0]["mime"], "image/jpeg");
    assert_eq!(files[2]["mime"], "application/octet-stream");
    for f in files {
        let p = Path::new(f["path"].as_str().unwrap());
        assert!(p.starts_with(home.join("attachments").join(&id)), "{p:?}");
        assert!(p.is_file());
    }
    std::fs::remove_dir_all(&src).unwrap();
    assert!(Path::new(files[1]["path"].as_str().unwrap()).is_file());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn acp_gets_an_image_only_if_it_says_it_takes_one() {
    let home = dir("acp");
    let _d = start(&home);
    let mut c = Client::connect(&home);
    let acp = script(&home, "acp.sh", FAKE_ACP);
    let png = home.join("p.png");
    std::fs::write(&png, PNG).unwrap();
    for (name, capable) in [("plain", false), ("capable", true)] {
        let cwd = home.join(name);
        std::fs::create_dir_all(&cwd).unwrap();
        if capable {
            std::fs::write(cwd.join("image"), "").unwrap();
        }
        let t = c.call(
            "thread.create",
            json!({"provider": {"acp": {"command": [acp]}}, "cwd": cwd, "prompt": "hi"}),
        );
        let id = t["id"].as_str().unwrap();
        until_idle(&home, id, 1);
        c.call(
            "thread.send",
            json!({"thread": id, "text": "look", "attachments": [{"path": png, "mime": "image/png"}]}),
        );
        let evs = until_idle(&home, id, 2);
        let prompt: Value =
            serde_json::from_str(lines(cwd.join("acp.prompts")).last().unwrap()).unwrap();
        let blocks = prompt["params"]["prompt"].as_array().unwrap();
        let infos = kinds(&evs, "info");
        let notice = infos.iter().any(|i| {
            i["message"]
                .as_str()
                .unwrap_or("")
                .contains("does not take images")
        });
        if capable {
            let img = blocks
                .iter()
                .find(|b| b["type"] == "image")
                .expect("image block");
            assert_eq!(
                (img["data"].as_str(), img["mimeType"].as_str()),
                (Some(PNG_B64), Some("image/png"))
            );
            assert!(!notice, "{infos:?}");
            assert!(
                !blocks[0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("attached file")
            );
        } else {
            assert!(blocks.iter().all(|b| b["type"] == "text"), "{blocks:?}");
            let text = blocks[0]["text"].as_str().unwrap();
            let copy = kinds(&evs, "user_msg").pop().unwrap()["attachments"][0]["path"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(
                text.contains(&copy),
                "the path of the copy travels as text: {text}"
            );
            assert!(notice, "{infos:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn files_that_are_not_ordinary_small_files_are_refused() {
    let home = dir("bad");
    let _d = start(&home);
    let mut c = Client::connect(&home);
    let id = create(&mut c, &home, "a", "first");
    until_idle(&home, &id, 1);
    let src = home.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let big = src.join("big.png");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(20 * 1024 * 1024 + 1).unwrap(); // sparse: costs nothing
    let target = src.join("real.png");
    std::fs::write(&target, PNG).unwrap();
    let link = src.join("link.png");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let exact = src.join("exact.bin");
    std::fs::File::create(&exact)
        .unwrap()
        .set_len(20 * 1024 * 1024)
        .unwrap();

    for (path, want) in [
        (big, "too large"),
        (link, "not a regular file"),
        (src.clone(), "not a regular file"),
        (src.join("missing.png"), "attachment"),
    ] {
        let err = c
            .try_call(
                "thread.send",
                json!({"thread": id, "text": "x", "attachments": [{"path": path, "mime": "image/png"}]}),
            )
            .unwrap_err();
        assert!(err.contains(want), "{path:?}: {err}");
    }
    // Refused before anything happened: no message, no new process, thread still idle.
    assert_eq!(lines(home.join("a/claude.stdin")).len(), 1);
    assert_eq!(lines(home.join("a/claude.args")).len(), 1);
    // The limit itself is fine.
    c.call(
        "thread.send",
        json!({"thread": id, "text": "ok", "attachments": [{"path": exact, "mime": "x/y"}]}),
    );
    until_idle(&home, &id, 2);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn titles_and_updated_at_are_set_and_old_threads_get_them() {
    let home = dir("title");
    let d = start(&home);
    let mut c = Client::connect(&home);
    let long = "word ".repeat(30);
    let a = create(&mut c, &home, "a", "  fix the\n flaky   test  ");
    let b = create(&mut c, &home, "b", &long);
    let evs = until_idle(&home, &a, 1);
    until_idle(&home, &b, 1);
    c.call(
        "thread.send",
        json!({"thread": a, "text": "a later prompt"}),
    );
    let evs2 = until_idle(&home, &a, 2);
    let list = |c: &mut Client| -> Vec<Value> {
        c.call("thread.list", json!({})).as_array().unwrap().clone()
    };
    let get = |l: &[Value], id: &str| l.iter().find(|t| t["id"] == id).unwrap().clone();
    let l = list(&mut c);
    // First prompt only, whitespace collapsed; long ones cut with an ellipsis at 60 characters.
    assert_eq!(get(&l, &a)["title"], "fix the flaky test");
    let t = get(&l, &b)["title"].as_str().unwrap().to_string();
    assert_eq!(t.chars().count(), 60, "{t}");
    assert!(t.ends_with('…'));
    // updated_at is the time of the last event.
    let last = evs2.last().unwrap()["ts"].as_i64().unwrap();
    assert_eq!(get(&l, &a)["updated_at"].as_i64().unwrap(), last);
    assert!(last > evs.last().unwrap()["ts"].as_i64().unwrap());

    // Data from before this stage: no title in the thread's JSON. Strip them, restart, read back.
    drop(c);
    drop(d);
    let db = Connection::open(home.join("ripd.db")).unwrap();
    for id in [&a, &b] {
        let data: String = db
            .query_row("SELECT data FROM threads WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        let mut v: Value = serde_json::from_str(&data).unwrap();
        let o = v.as_object_mut().unwrap();
        o.remove("title");
        o.remove("updated_at");
        db.execute(
            "UPDATE threads SET data = ?2 WHERE id = ?1",
            rusqlite::params![id, v.to_string()],
        )
        .unwrap();
    }
    drop(db);
    let _d = start(&home);
    let l = list(&mut Client::connect(&home));
    assert_eq!(get(&l, &a)["title"], "fix the flaky test");
    assert_eq!(get(&l, &b)["title"].as_str().unwrap().chars().count(), 60);
    assert_eq!(get(&l, &a)["updated_at"].as_i64().unwrap(), last);
    let _ = std::fs::remove_dir_all(&home);
}
