//! Blocking JSON-RPC connection to ripd: the local unix socket (which starts the daemon if it is
//! not running), or, after `set_remote`, a WebSocket to a remote ripd (never autostarted).

use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{Provider, Rpc, Thread, home_dir, socket_path};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    os::unix::{net::UnixStream, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};
use tungstenite::{
    ClientRequestBuilder, HandshakeError, Message, WebSocket, client_tls, http::Uri,
    stream::MaybeTlsStream,
};

/// `--remote` of this process; every `Conn::open` goes there instead of the unix socket.
static REMOTE: OnceLock<(Uri, String)> = OnceLock::new();

pub fn set_remote(url: &str, token: &str) -> Result<()> {
    let uri: Uri = url
        .parse()
        .with_context(|| format!("invalid --remote '{url}'"))?;
    if !matches!(uri.scheme_str(), Some("ws" | "wss")) || uri.host().is_none() {
        bail!("--remote must look like ws://host[:port] or wss://host[:port], got '{url}'");
    }
    let _ = REMOTE.set((uri, token.into()));
    Ok(())
}

/// The `--remote` of this process, as `set_remote` parsed it.
pub fn remote_url() -> Option<String> {
    REMOTE.get().map(|(uri, _)| uri.to_string())
}

/// An error answer from ripd; the code tells `rip orch` which exit code it maps to.
#[derive(Debug)]
pub struct RpcFail {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcFail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcFail {}

pub fn grok() -> Provider {
    Provider::Acp {
        command: ["grok", "agent", "stdio"].map(String::from).to_vec(),
    }
}

/// `grok` that never asks (`--always-approve`, an option of `agent`, so before `stdio`).
pub fn grok_full_access() -> Provider {
    Provider::Acp {
        command: ["grok", "agent", "--always-approve", "stdio"]
            .map(String::from)
            .to_vec(),
    }
}

/// Like tmux starting its server: detached, output to `ripd.log` in the ripperdoc home.
fn start_daemon() -> Result<()> {
    let home = home_dir();
    fs::create_dir_all(&home)?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("ripd.log"))?;
    let sibling = std::env::current_exe()?.with_file_name("ripd");
    let ripd = if sibling.exists() {
        sibling
    } else {
        "ripd".into()
    };
    // Own session: no controlling terminal, so a Ctrl-C or a closed terminal never reaches it.
    // The race of two clients autostarting at once is settled by ripd's lock, not here.
    let mut cmd = Command::new(&ripd);
    cmd.stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // SAFETY: setsid is async-signal-safe, and nothing else runs between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
    cmd.spawn()
        .with_context(|| format!("starting {}", ripd.display()))?;
    Ok(())
}

fn connect() -> Result<UnixStream> {
    let sock = socket_path();
    if let Ok(s) = UnixStream::connect(&sock) {
        return Ok(s);
    }
    start_daemon()?;
    let t = Instant::now();
    loop {
        match UnixStream::connect(&sock) {
            Ok(s) => return Ok(s),
            Err(e) if t.elapsed() > Duration::from_secs(10) => {
                bail!(
                    "started ripd but cannot reach {}: {e} (see ripd.log)",
                    sock.display()
                )
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

enum Io {
    Unix {
        r: BufReader<UnixStream>,
        w: UnixStream,
    },
    /// `tcp` is a handle on the same socket, only there to `shutdown()` it from another thread.
    Ws {
        ws: Box<WebSocket<MaybeTlsStream<TcpStream>>>,
        tcp: TcpStream,
    },
}

/// Unblocks a `read` on a connection owned by another thread.
pub enum Closer {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Closer {
    pub fn shutdown(&self) {
        let _ = match self {
            Closer::Unix(s) => s.shutdown(Shutdown::Both),
            Closer::Tcp(s) => s.shutdown(Shutdown::Both),
        };
    }
}

pub struct Conn {
    io: Io,
    next_id: u64,
}

fn remote(uri: &Uri, token: &str) -> Result<Conn> {
    let host = uri.host().unwrap_or_default();
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("wss") {
            443
        } else {
            80
        });
    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow!("cannot resolve {host}"))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
        .with_context(|| format!("connecting to {host}:{port}"))?;
    tcp.set_nodelay(true)?;
    let closer = tcp.try_clone()?;
    let req = ClientRequestBuilder::new(uri.clone())
        .with_header("Authorization", format!("Bearer {token}"));
    let (ws, _) = client_tls(req, tcp).map_err(|e| match e {
        HandshakeError::Failure(tungstenite::Error::Http(r)) if r.status() == 401 => {
            anyhow!("remote ripd rejected the token (401); check --token / RIPPERDOC_TOKEN")
        }
        HandshakeError::Failure(e) => anyhow!("websocket handshake with {uri}: {e}"),
        HandshakeError::Interrupted(_) => anyhow!("websocket handshake interrupted"),
    })?;
    Ok(Conn {
        io: Io::Ws {
            ws: Box::new(ws),
            tcp: closer,
        },
        next_id: 1,
    })
}

impl Conn {
    pub fn open() -> Result<Self> {
        match REMOTE.get() {
            Some((uri, token)) => remote(uri, token),
            None => Self::on(connect()?),
        }
    }

    /// Like `open` but never starts a daemon: for reconnecting, where a restart is someone else's call.
    pub fn attach() -> Result<Self> {
        match REMOTE.get() {
            Some((uri, token)) => remote(uri, token),
            None => Self::open_at(&socket_path()),
        }
    }

    /// Connect to a socket that must already be served (no daemon autostart).
    pub fn open_at(sock: &Path) -> Result<Self> {
        let w = UnixStream::connect(sock)
            .with_context(|| format!("connecting to {}", sock.display()))?;
        Self::on(w)
    }

    fn on(w: UnixStream) -> Result<Self> {
        Ok(Self {
            io: Io::Unix {
                r: BufReader::new(w.try_clone()?),
                w,
            },
            next_id: 1,
        })
    }

    /// A handle that can `shutdown()` this connection from another thread, unblocking `read`.
    pub fn closer(&self) -> Result<Closer> {
        Ok(match &self.io {
            Io::Unix { w, .. } => Closer::Unix(w.try_clone()?),
            Io::Ws { tcp, .. } => Closer::Tcp(tcp.try_clone()?),
        })
    }

    fn send(&mut self, msg: &str) -> Result<()> {
        match &mut self.io {
            Io::Unix { w, .. } => writeln!(w, "{msg}")?,
            Io::Ws { ws, .. } => ws.send(Message::text(msg))?,
        }
        Ok(())
    }

    /// The next message, `None` once the peer is gone (also after a `Closer::shutdown`).
    fn recv(&mut self) -> Result<Option<String>> {
        match &mut self.io {
            Io::Unix { r, .. } => {
                let mut line = String::new();
                Ok((r.read_line(&mut line)? > 0).then_some(line))
            }
            Io::Ws { ws, .. } => loop {
                match ws.read() {
                    Ok(Message::Text(t)) => return Ok(Some(t.as_str().into())),
                    Ok(Message::Close(_)) => return Ok(None),
                    Ok(_) => {}
                    Err(
                        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed,
                    ) => {
                        return Ok(None);
                    }
                    // A shutdown from `Closer` surfaces as an io error, like EOF on a unix socket.
                    Err(tungstenite::Error::Io(_)) => return Ok(None),
                    Err(e) => return Err(e.into()),
                }
            },
        }
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&serde_json::to_string(&Rpc::request(id, method, params))?)?;
        loop {
            let m = self
                .read()?
                .ok_or_else(|| anyhow!("ripd closed the connection"))?;
            if m.id == Some(json!(id)) {
                return match m.error {
                    Some(e) => Err(RpcFail {
                        code: e.code,
                        message: e.message,
                    }
                    .into()),
                    None => Ok(m.result.unwrap_or(Value::Null)),
                };
            }
        }
    }

    pub fn read(&mut self) -> Result<Option<Rpc>> {
        self.recv()?
            .map(|line| Ok(serde_json::from_str(&line)?))
            .transpose()
    }

    pub fn threads(&mut self) -> Result<Vec<Thread>> {
        Ok(serde_json::from_value(
            self.call("thread.list", json!({}))?,
        )?)
    }

    /// Accepts any unique id prefix.
    pub fn resolve(&mut self, prefix: &str) -> Result<String> {
        let mut hits = self
            .threads()?
            .into_iter()
            .filter(|t| t.id.starts_with(prefix));
        match (hits.next(), hits.next()) {
            (Some(t), None) => Ok(t.id),
            (None, _) => bail!("no thread matches '{prefix}'"),
            _ => bail!("'{prefix}' matches several threads"),
        }
    }
}
