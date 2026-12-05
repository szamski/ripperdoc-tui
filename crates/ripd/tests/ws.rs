//! Stage 4: the WebSocket transport (token, same dispatch as the unix socket) and per-thread git
//! worktrees. Needs `git` on PATH.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};
use tungstenite::{
    ClientRequestBuilder, Error, Message, WebSocket, connect, http::Uri, stream::MaybeTlsStream,
};

// Same trick as e2e.rs: requests are numbered deterministically, so a script can be the agent.
const FAKE_AGENT: &str = r#"#!/bin/sh
chunk() { echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}}}}'; }
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l; chunk hello-over-ws
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
cat >/dev/null
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn home(name: &str) -> PathBuf {
    let h = std::env::temp_dir().join(format!("ripd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    std::fs::create_dir_all(&h).unwrap();
    h
}

fn start(home: &Path, ws: Option<u16>) -> Daemon {
    // No real `claude` call to title the threads of a test.
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let sock = home.join("ripd.sock");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ripd"));
    cmd.env("RIPPERDOC_HOME", home);
    if let Some(p) = ws {
        cmd.env("RIPPERDOC_WS", format!("127.0.0.1:{p}"));
    }
    let d = Daemon(cmd.spawn().unwrap());
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    d
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// One JSON-RPC client over either transport.
enum Wire {
    Unix(BufReader<UnixStream>, UnixStream),
    Ws(Box<WebSocket<MaybeTlsStream<TcpStream>>>),
}

struct Client {
    wire: Wire,
    id: u64,
}

impl Client {
    fn unix(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        Self {
            wire: Wire::Unix(BufReader::new(w.try_clone().unwrap()), w),
            id: 0,
        }
    }

    fn try_ws(port: u16, token: Option<&str>) -> Result<Self, Error> {
        let uri: Uri = format!("ws://127.0.0.1:{port}").parse().unwrap();
        let mut req = ClientRequestBuilder::new(uri);
        if let Some(t) = token {
            req = req.with_header("Authorization", format!("Bearer {t}"));
        }
        let (ws, _) = connect(req)?;
        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        }
        Ok(Self {
            wire: Wire::Ws(Box::new(ws)),
            id: 0,
        })
    }

    fn read(&mut self) -> Rpc {
        match &mut self.wire {
            Wire::Unix(r, _) => {
                let mut l = String::new();
                assert!(r.read_line(&mut l).unwrap() > 0, "connection closed");
                serde_json::from_str(&l).unwrap()
            }
            Wire::Ws(ws) => loop {
                if let Message::Text(t) = ws.read().unwrap() {
                    // One message = one frame: never several JSON values or a trailing newline.
                    assert!(!t.as_str().ends_with('\n'));
                    return serde_json::from_str(t.as_str()).unwrap();
                }
            },
        }
    }

    fn send(&mut self, method: &str, params: Value) {
        self.id += 1;
        let s = serde_json::to_string(&Rpc::request(self.id, method, params)).unwrap();
        match &mut self.wire {
            Wire::Unix(_, w) => writeln!(w, "{s}").unwrap(),
            Wire::Ws(ws) => ws.send(Message::text(s)).unwrap(),
        }
    }

    /// The whole response, so tests can look at errors too.
    fn raw(&mut self, method: &str, params: Value) -> Rpc {
        self.send(method, params);
        loop {
            let m = self.read();
            if m.id == Some(json!(self.id)) {
                return m;
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let m = self.raw(method, params);
        assert!(m.error.is_none(), "{method}: {:?}", m.error);
        m.result.unwrap()
    }

    fn error(&mut self, method: &str, params: Value) -> String {
        self.raw(method, params)
            .error
            .expect("expected an error")
            .message
    }
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[test]
fn websocket_token_and_stream() {
    let home = home("ws");
    let port = free_port();
    let agent = script(&home, "agent.sh", FAKE_AGENT);
    let _d = start(&home, Some(port));

    let token_file = home.join("token");
    let token = std::fs::read_to_string(&token_file)
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(token.len(), 64, "256 bits of hex");
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        std::fs::metadata(&token_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Rejected before the upgrade: no header, wrong token, wrong scheme.
    let status = |r: Result<Client, Error>| match r.map(|_| ()).unwrap_err() {
        Error::Http(resp) => resp.status().as_u16(),
        e => panic!("expected an HTTP rejection, got {e}"),
    };
    assert_eq!(status(Client::try_ws(port, None)), 401);
    assert_eq!(status(Client::try_ws(port, Some("nope"))), 401);
    assert_eq!(status(Client::try_ws(port, Some(&token[..63]))), 401);
    assert_eq!(
        status(Client::try_ws(port, Some(&format!("{token}0")))),
        401
    );

    let mut ws = Client::try_ws(port, Some(&token)).unwrap();
    let mut unix = Client::unix(&home);
    assert_eq!(ws.call("thread.list", json!({})), json!([]));

    // Created over the WebSocket, visible on the unix socket (one hub, one dispatch).
    let t = ws.call(
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": home, "prompt": "hi"}),
    );
    let id = t["id"].as_str().unwrap().to_string();
    assert_eq!(unix.call("thread.list", json!({}))[0]["id"], id.as_str());

    // events.subscribe streams: replay from 1, then live, until the turn ends.
    ws.call("events.subscribe", json!({"thread": id, "from_seq": 1}));
    let (mut text, mut seqs) = (String::new(), vec![]);
    loop {
        let m = ws.read();
        if m.method.as_deref() != Some("event") {
            continue;
        }
        let ev = m.params.unwrap();
        seqs.push(ev["seq"].as_u64().unwrap());
        if ev["kind"] == "agent_text" {
            text += ev["payload"]["text"].as_str().unwrap();
        }
        if ev["kind"] == "state_changed" && ev["payload"]["state"] == "idle" {
            break;
        }
    }
    assert_eq!(text, "hello-over-ws");
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());

    // Errors come back as JSON-RPC errors on the same frame channel.
    assert!(ws.error("nope", json!({})).contains("unknown method"));
    let _ = std::fs::remove_dir_all(&home);
}

/// The server pings, and drops a client that stays silent past the limit (here 900 ms) while one
/// that keeps reading (so answers its pings) stays.
#[test]
fn the_server_pings_and_drops_a_client_that_went_silent() {
    let home = home("wsdead");
    let port = free_port();
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let sock = home.join("ripd.sock");
    let _d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", &home)
            .env("RIPPERDOC_WS", format!("127.0.0.1:{port}"))
            .env("RIPPERDOC_WS_DEAD_MS", "900")
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let token = std::fs::read_to_string(home.join("token"))
        .unwrap()
        .trim()
        .to_string();
    let open = || {
        let uri: Uri = format!("ws://127.0.0.1:{port}").parse().unwrap();
        let req =
            ClientRequestBuilder::new(uri).with_header("Authorization", format!("Bearer {token}"));
        let (ws, _) = connect(req).unwrap();
        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        ws
    };
    let (mut quiet, mut alive) = (open(), open());
    // The client that reads sees pings (reading answers them) for longer than the limit.
    let t = Instant::now();
    let mut pings = 0;
    while t.elapsed() < Duration::from_millis(2500) {
        if let Message::Ping(_) = alive.read().expect("a reading client is kept") {
            pings += 1;
        }
    }
    assert!(pings >= 3, "{pings} pings in 2.5 s");
    // The one that did not read answered nothing: closed (its pings are still in the pipe).
    loop {
        match quiet.read() {
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    // The survivor still has its connection and its answers.
    alive
        .send(Message::text(
            serde_json::to_string(&Rpc::request(1, "thread.list", json!({}))).unwrap(),
        ))
        .unwrap();
    loop {
        if let Message::Text(t) = alive.read().unwrap() {
            assert!(t.as_str().contains("\"result\""), "{t}");
            break;
        }
    }
}

#[test]
fn ws_address_must_be_loopback() {
    let home = home("wsb");
    let out = Command::new(env!("CARGO_BIN_EXE_ripd"))
        .env("RIPPERDOC_HOME", &home)
        .args(["--ws", "0.0.0.0:0"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("loopback"));
    assert!(
        !home.join("token").exists(),
        "nothing is created on a refused start"
    );
    let _ = std::fs::remove_dir_all(&home);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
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
fn thread_in_worktree() {
    let home = home("wt");
    std::fs::create_dir_all(home.join("my repo/sub")).unwrap();
    let repo = home.join("my repo").canonicalize().unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("sub/f.txt"), "x").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let plain = home.join("not-a-repo");
    std::fs::create_dir_all(&plain).unwrap();

    let _d = start(&home, None);
    let mut c = Client::unix(&home);
    let new = |name: Option<&str>, cwd: &Path| json!({"provider": {"acp": {"command": ["true"]}}, "cwd": cwd, "worktree": {"name": name}});

    let t = c.call("thread.create", new(Some("feat"), &repo));
    let wt = &t["worktree"];
    assert_eq!(wt["branch"], "rip/feat");
    let path = PathBuf::from(wt["path"].as_str().unwrap());
    assert!(path.starts_with(home.join("worktrees")), "{path:?}");
    assert!(path.ends_with("feat") && path.join("sub/f.txt").exists());
    assert_eq!(t["cwd"], path.to_str().unwrap());
    assert_eq!(t["project"], repo.to_str().unwrap());
    assert_eq!(wt["repo"], repo.to_str().unwrap());
    assert_eq!(
        git(&repo, &["rev-parse", "--verify", "rip/feat"]),
        git(&repo, &["rev-parse", "HEAD"])
    );
    // The repo's own work tree is untouched.
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(c.call("thread.list", json!({}))[0]["worktree"], *wt);

    // Same name again: an error, nothing overwritten, no second thread.
    let e = c.error("thread.create", new(Some("feat"), &repo));
    assert!(e.contains("already exists"), "{e}");
    assert_eq!(
        c.call("thread.list", json!({})).as_array().unwrap().len(),
        1
    );
    // Existing path without a branch of that name: also refused.
    std::fs::create_dir_all(path.with_file_name("taken")).unwrap();
    assert!(
        c.error("thread.create", new(Some("taken"), &repo))
            .contains("path already exists")
    );

    // No name: a short thread id; a subdirectory of the repo is kept.
    let t = c.call("thread.create", new(None, &repo.join("sub")));
    let id8 = &t["id"].as_str().unwrap()[..8];
    assert_eq!(t["worktree"]["branch"], format!("rip/{id8}"));
    assert!(t["cwd"].as_str().unwrap().ends_with(&format!("{id8}/sub")));

    // Not a repo / bad names are refused before anything is created.
    assert!(
        c.error("thread.create", new(Some("x"), &plain))
            .contains("not inside a git work tree")
    );
    for bad in ["../x", "a b", "-x", "x.lock"] {
        let e = c.error(
            "thread.create",
            json!({
            "provider": {"acp": {"command": ["true"]}}, "cwd": repo, "worktree": {"name": bad}}),
        );
        assert!(e.contains("invalid worktree name"), "{bad}: {e}");
    }
    assert_eq!(
        c.call("thread.list", json!({})).as_array().unwrap().len(),
        2
    );
}
