//! Shared by the stage 18A tests (search, snapshots, fork): a real ripd in a temp home, with a fake
//! `claude` first in PATH. The fake answers every message with "reply to <message>" and can also
//! touch files in its cwd: `edit:<file>=<content>`, `rm:<file>` and `big:<file>` (3 MB).
#![allow(dead_code)]

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

const FAKE_CLAUDE: &str = r#"#!/bin/bash
echo '{"type":"system","subtype":"init","session_id":"c1"}'
while read -r l; do
  text=$(echo "$l" | sed 's/.*"content":"\([^"]*\)".*/\1/')
  echo "$text" >> "$(dirname "$0")/claude.msgs"
  case "$text" in
    edit:*) spec=${text#edit:}; printf '%s\n' "${spec#*=}" > "$PWD/${spec%%=*}";;
    rm:*) rm -f "$PWD/${text#rm:}";;
    big:*) head -c 3000000 /dev/zero > "$PWD/${text#big:}";;
  esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"reply to '"$text"'"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
done
"#;

pub fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("s18-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

pub struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn start(home: &Path) -> Daemon {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let p = bin.join("claude");
    std::fs::write(&p, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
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

pub struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    id: u64,
}

impl Client {
    pub fn connect(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        Self {
            r: BufReader::new(w.try_clone().unwrap()),
            w,
            id: 0,
        }
    }
    fn read(&mut self) -> Option<Rpc> {
        let mut l = String::new();
        (self.r.read_line(&mut l).ok()? > 0).then(|| serde_json::from_str(&l).unwrap())
    }
    pub fn try_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.id += 1;
        let req = Rpc::request(self.id, method, params);
        writeln!(self.w, "{}", serde_json::to_string(&req).unwrap()).unwrap();
        loop {
            let m = self.read().expect("connection closed");
            if m.id == Some(json!(self.id)) {
                return m
                    .error
                    .map_or_else(|| Ok(m.result.unwrap()), |e| Err(e.message));
            }
        }
    }
}

pub fn try_call(home: &Path, method: &str, params: Value) -> Result<Value, String> {
    Client::connect(home).try_call(method, params)
}

pub fn call(home: &Path, method: &str, params: Value) -> Value {
    try_call(home, method, params).unwrap_or_else(|e| panic!("{method}: {e}"))
}

pub fn claude() -> Value {
    json!({"claude": {"permission_mode": null}})
}

pub fn create(home: &Path, cwd: &Path) -> String {
    std::fs::create_dir_all(cwd).unwrap();
    let t = call(
        home,
        "thread.create",
        json!({"provider": claude(), "cwd": cwd}),
    );
    t["id"].as_str().unwrap().to_string()
}

/// All stored events of a thread right now.
pub fn events(home: &Path, thread: &str) -> Vec<Value> {
    let mut c = Client::connect(home);
    c.try_call("events.subscribe", json!({"thread": thread, "from_seq": 1}))
        .unwrap();
    c.w.set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let mut out = vec![];
    while let Some(m) = c.read() {
        if m.method.as_deref() == Some("event") {
            out.push(m.params.unwrap());
        }
    }
    out
}

pub fn texts(evs: &[Value], kind: &str) -> Vec<String> {
    evs.iter()
        .filter(|e| e["kind"] == kind)
        .map(|e| e["payload"]["text"].as_str().unwrap_or_default().into())
        .collect()
}

/// Sends `text` and waits until the thread has answered all of its messages and is idle again.
pub fn turn(home: &Path, thread: &str, text: &str) {
    let before = texts(&events(home, thread), "user_msg").len();
    call(home, "thread.send", json!({"thread": thread, "text": text}));
    let t = Instant::now();
    loop {
        let evs = events(home, thread);
        let idle = evs
            .iter()
            .rfind(|e| e["kind"] == "state_changed")
            .is_some_and(|e| e["payload"]["state"] == "idle");
        if texts(&evs, "user_msg").len() > before && idle {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "turn '{text}' never ended"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Polls until `check` holds (for the background work that follows a turn).
pub fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A project directory that is a git repository with one commit and a .gitignore.
pub fn repo(root: &Path, name: &str) -> PathBuf {
    let d = root.join(name);
    std::fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join(".gitignore"), "ignored.log\n").unwrap();
    std::fs::write(d.join("README.md"), "readme\n").unwrap();
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-q", "-m", "init"]);
    d
}
