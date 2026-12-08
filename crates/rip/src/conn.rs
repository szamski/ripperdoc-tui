//! Blocking JSON-RPC connection to ripd: the local unix socket (which starts the daemon if it is
//! not running), or a WebSocket to a remote ripd (never autostarted). Where to is a [`Target`]:
//! `Conn::open_to` takes one explicitly (multi-host clients keep one per machine), and
//! `Conn::open` / `attach` use the process's `current()` one, set by `--remote` / `--host`.

use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{Provider, Rpc, Thread, home_dir, hosts, socket_path};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs},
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

/// A remote connection that hears nothing for `DEAD_AFTER` is dead (a phone that changed network
/// or went to sleep leaves the socket open, so only silence tells); a ping every `PING_EVERY`
/// makes the other side answer, so a healthy idle one is never silent that long.
const PING_EVERY: Duration = Duration::from_secs(15);
const DEAD_AFTER: Duration = Duration::from_secs(45);
/// Per address, and for the TCP/TLS/WebSocket handshakes together as the socket's own timeout.
const CONNECT: Duration = Duration::from_secs(8);
const HANDSHAKE: Duration = Duration::from_secs(10);

/// A ripd this client can reach: the unix socket of this machine, or a saved/ad-hoc remote.
#[derive(Clone, PartialEq, Eq)]
pub enum Target {
    Local,
    /// `name` is the host's name in `$RIPPERDOC_HOME/hosts`; empty for an ad-hoc `--remote`.
    Remote {
        name: String,
        uri: Uri,
        token: String,
    },
}

// A token must not end up in a log or a panic message.
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Local => f.write_str("Local"),
            Target::Remote { name, uri, .. } => write!(f, "Remote({name:?}, {uri})"),
        }
    }
}

impl Target {
    pub fn remote(name: &str, url: &str, token: &str) -> Result<Self> {
        let uri: Uri = url
            .parse()
            .with_context(|| format!("invalid url '{url}'"))?;
        if !matches!(uri.scheme_str(), Some("ws" | "wss")) || uri.host().is_none() {
            bail!("expected ws://host[:port] or wss://host[:port], got '{url}'");
        }
        Ok(Target::Remote {
            name: name.into(),
            uri,
            token: token.into(),
        })
    }

    pub fn from_host(h: &hosts::Host) -> Result<Self> {
        Self::remote(&h.name, &h.url, &h.token).with_context(|| format!("host '{}'", h.name))
    }

    /// What a list shows in its host column: `local`, the host's name, or the address of an
    /// ad-hoc `--remote`.
    pub fn label(&self) -> String {
        match self {
            Target::Local => hosts::LOCAL.into(),
            Target::Remote { name, .. } if !name.is_empty() => name.clone(),
            Target::Remote { uri, .. } => {
                uri.authority().map_or("remote".into(), |a| a.to_string())
            }
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Target::Remote { .. })
    }
}

/// `local` first, then the hosts in file order. Pure, so selection is tested without a file.
pub fn targets_of(saved: &[hosts::Host]) -> Result<Vec<Target>> {
    let mut v = vec![Target::Local];
    for h in saved {
        v.push(Target::from_host(h)?);
    }
    Ok(v)
}

/// The target a `--host NAME` names (`local` is always this machine).
pub fn resolve(saved: &[hosts::Host], name: &str) -> Result<Target> {
    if name == hosts::LOCAL {
        return Ok(Target::Local);
    }
    match saved.iter().find(|h| h.name == name) {
        Some(h) => Target::from_host(h),
        None => bail!(
            "no host '{name}' (saved: {}); add it with `rip host add {name} wss://... --token ...`",
            saved
                .iter()
                .map(|h| h.name.as_str())
                .chain([hosts::LOCAL])
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn saved_hosts() -> Result<Vec<hosts::Host>> {
    hosts::load(&home_dir()).map_err(|e| anyhow!(e))
}

/// This machine and every saved host: what a multi-host client (`--all-hosts`, the TUI's merged
/// list) connects to.
pub fn all_targets() -> Result<Vec<Target>> {
    targets_of(&saved_hosts()?)
}

/// The target of this process: what `--remote` / `--host` chose, else the local socket.
static SELECTED: OnceLock<Target> = OnceLock::new();

pub fn select(t: Target) {
    let _ = SELECTED.set(t);
}

pub fn current() -> Target {
    SELECTED.get().cloned().unwrap_or(Target::Local)
}

/// `params` of a `thread.create`/`thread.send` with the Rex pane this client runs in (`REX_BLOCK`)
/// as `rex`, so ripd points the agent's `rx` windows at this session. Only for a ripd on this
/// machine (`remote`: false): a remote one cannot reach this Rex.
pub fn with_rex(mut params: Value, remote: bool) -> Value {
    if !remote
        && let Ok(block) = std::env::var("REX_BLOCK")
        && block.starts_with("block:")
    {
        params["rex"] = block.into();
    }
    params
}

/// `--remote URL --token T`: an ad-hoc remote that is not saved.
pub fn set_remote(url: &str, token: &str) -> Result<()> {
    select(Target::remote("", url, token).with_context(|| format!("invalid --remote '{url}'"))?);
    Ok(())
}

/// `--host NAME`: a saved host (or `local`).
pub fn select_host(name: &str) -> Result<()> {
    select(resolve(&saved_hosts()?, name)?);
    Ok(())
}

/// The URL of the selected remote, as parsed (`None` for local).
pub fn remote_url() -> Option<String> {
    match current() {
        Target::Remote { uri, .. } => Some(uri.to_string()),
        Target::Local => None,
    }
}

/// The name of the selected saved host, for commands that reopen this session (`rip --host NAME`).
pub fn host_name() -> Option<String> {
    match current() {
        Target::Remote { name, .. } if !name.is_empty() => Some(name),
        _ => None,
    }
}

/// Runs `f` on a fresh connection to each target at the same time (an offline host costs its
/// connect timeout once, not once per host before it); each answer or failure is paired with its
/// target, in the order of `targets`. A failing host never fails the others. `start`: a local
/// ripd that is not running is started (like `rip ls`), else it counts as offline.
pub fn on_each<T: Send>(
    targets: &[Target],
    start: bool,
    f: impl Fn(&mut Conn) -> Result<T> + Sync,
) -> Vec<(Target, Result<T>)> {
    let f = &f;
    std::thread::scope(|s| {
        let work: Vec<_> = targets
            .iter()
            .map(|t| {
                s.spawn(move || {
                    let c = if start {
                        Conn::open_to(t)
                    } else {
                        Conn::attach_to(t)
                    };
                    c.and_then(|mut c| f(&mut c))
                })
            })
            .collect();
        targets
            .iter()
            .cloned()
            .zip(work.into_iter().map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(anyhow!("connection worker panicked")))
            }))
            .collect()
    })
}

/// Every target's thread list: the building block of a merged list.
pub fn threads_everywhere() -> Result<Vec<(Target, Result<Vec<Thread>>)>> {
    Ok(on_each(&all_targets()?, true, Conn::threads))
}

/// A path on the machine of `target`: this machine's is made absolute and canonical, a remote's
/// must already be absolute (this machine cannot see its files).
pub fn host_path(p: &Path) -> Result<std::path::PathBuf> {
    if current().is_remote() {
        if !p.is_absolute() {
            bail!(
                "'{}' is on the remote host: give an absolute path there",
                p.display()
            );
        }
        return Ok(p.to_path_buf());
    }
    Ok(p.canonicalize()?)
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

/// A remote ripd answered 401: unlike an offline host, retrying cannot fix it.
#[derive(Debug)]
pub struct TokenRejected;

impl std::fmt::Display for TokenRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("remote ripd rejected the token (401); check --token / RIPPERDOC_TOKEN (a saved host: `rip host add NAME URL --token ...` replaces it)")
    }
}

impl std::error::Error for TokenRejected {}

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
        /// When a frame last arrived and when we last pinged.
        last_rx: Instant,
        last_ping: Instant,
        ping: Duration,
        dead: Duration,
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
    remote_with(uri, token, PING_EVERY, DEAD_AFTER)
}

/// TCP keepalive: the kernel probes an idle connection, so one that died without a word is
/// noticed even when nothing of ours is reading.
fn keepalive(tcp: &TcpStream) {
    use std::os::fd::AsRawFd;
    let fd = tcp.as_raw_fd();
    let (on, idle): (libc::c_int, libc::c_int) = (1, 30);
    let size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    #[cfg(target_vendor = "apple")]
    let idle_opt = libc::TCP_KEEPALIVE;
    #[cfg(not(target_vendor = "apple"))]
    let idle_opt = libc::TCP_KEEPIDLE;
    // SAFETY: `fd` is a live socket of `tcp`; both values are c_ints of the size passed.
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_KEEPALIVE,
            (&raw const on).cast(),
            size,
        );
        libc::setsockopt(
            fd,
            libc::IPPROTO_TCP,
            idle_opt,
            (&raw const idle).cast(),
            size,
        );
    }
}

/// The first of the host's addresses that answers (a name often has an unreachable IPv6 one
/// first).
fn dial(host: &str, port: u16) -> Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (host.trim_matches(['[', ']']), port)
        .to_socket_addrs()
        .with_context(|| format!("resolving {host}"))?
        .collect();
    let mut last = None;
    for a in &addrs {
        match TcpStream::connect_timeout(a, CONNECT) {
            Ok(t) => return Ok(t),
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e).with_context(|| format!("connecting to {host}:{port}")),
        None => Err(anyhow!("cannot resolve {host}")),
    }
}

fn remote_with(uri: &Uri, token: &str, ping: Duration, dead: Duration) -> Result<Conn> {
    let host = uri.host().unwrap_or_default();
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("wss") {
            443
        } else {
            80
        });
    let tcp = dial(host, port)?;
    tcp.set_nodelay(true)?;
    keepalive(&tcp);
    // A black hole after the connect must not stall the handshake (or a reconnect) for ever.
    tcp.set_read_timeout(Some(HANDSHAKE))?;
    tcp.set_write_timeout(Some(HANDSHAKE))?;
    let closer = tcp.try_clone()?;
    let req = ClientRequestBuilder::new(uri.clone())
        .with_header("Authorization", format!("Bearer {token}"));
    let (ws, _) = client_tls(req, tcp).map_err(|e| match e {
        HandshakeError::Failure(tungstenite::Error::Http(r)) if r.status() == 401 => {
            anyhow!(TokenRejected)
        }
        HandshakeError::Failure(e) => anyhow!("websocket handshake with {uri}: {e}"),
        HandshakeError::Interrupted(_) => anyhow!("websocket handshake interrupted"),
    })?;
    // From here a read wakes every `ping` to ping and to check how long it has been quiet.
    closer.set_read_timeout(Some(ping))?;
    let now = Instant::now();
    Ok(Conn {
        io: Io::Ws {
            ws: Box::new(ws),
            tcp: closer,
            last_rx: now,
            last_ping: now,
            ping,
            dead,
        },
        next_id: 1,
    })
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

impl Conn {
    pub fn open() -> Result<Self> {
        Self::open_to(&current())
    }

    /// Like `open` but never starts a daemon: for reconnecting, where a restart is someone else's call.
    pub fn attach() -> Result<Self> {
        Self::attach_to(&current())
    }

    /// The local socket (starting ripd when it is not running), or a WebSocket to a remote ripd.
    pub fn open_to(t: &Target) -> Result<Self> {
        match t {
            Target::Local => Self::on(connect()?),
            Target::Remote { .. } => Self::attach_to(t),
        }
    }

    /// `open_to` without ever starting a daemon.
    pub fn attach_to(t: &Target) -> Result<Self> {
        match t {
            Target::Local => Self::open_at(&socket_path()),
            Target::Remote { name, uri, token } => {
                let c = remote(uri, token);
                if name.is_empty() {
                    c
                } else {
                    c.with_context(|| format!("host '{name}'"))
                }
            }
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
            Io::Ws {
                ws,
                last_rx,
                last_ping,
                ping,
                dead,
                ..
            } => loop {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        *last_rx = Instant::now();
                        return Ok(Some(t.as_str().into()));
                    }
                    Ok(Message::Close(_)) => return Ok(None),
                    // A ping (answered by the library), a pong: the peer is there.
                    Ok(_) => *last_rx = Instant::now(),
                    Err(
                        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed,
                    ) => {
                        return Ok(None);
                    }
                    // The read timed out: ping, and give up after `dead` of silence.
                    Err(tungstenite::Error::Io(e)) if is_timeout(&e) => {
                        if last_rx.elapsed() >= *dead {
                            return Ok(None);
                        }
                        if last_ping.elapsed() >= *ping {
                            *last_ping = Instant::now();
                            if ws.send(Message::Ping(tungstenite::Bytes::new())).is_err() {
                                return Ok(None);
                            }
                        }
                    }
                    // A shutdown from `Closer` surfaces as an io error, like EOF on a unix socket.
                    Err(tungstenite::Error::Io(_)) => return Ok(None),
                    Err(e) => return Err(e.into()),
                }
            },
        }
    }

    /// Between calls: answers what the peer sent (its pings) and pings it, so an idle connection
    /// that nobody reads is neither dropped by the server nor believed alive when it is not.
    /// `false` when it turned out dead; the caller reconnects. Always true on the unix socket.
    pub fn keepalive(&mut self) -> bool {
        let Io::Ws {
            ws,
            tcp,
            last_rx,
            last_ping,
            ping,
            ..
        } = &mut self.io
        else {
            return true;
        };
        if last_ping.elapsed() < *ping {
            return true;
        }
        *last_ping = Instant::now();
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(1)));
        let alive = loop {
            match ws.read() {
                Ok(Message::Close(_)) => break false,
                Ok(_) => *last_rx = Instant::now(),
                Err(tungstenite::Error::Io(e)) if is_timeout(&e) => break true,
                Err(_) => break false,
            }
        };
        let _ = tcp.set_read_timeout(Some(*ping));
        alive && ws.send(Message::Ping(tungstenite::Bytes::new())).is_ok()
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

    /// Usage over time: days, the last 24 hours, models and limit-window samples.
    pub fn usage_history(
        &mut self,
        p: &rip_proto::usage::HistoryParams,
    ) -> Result<rip_proto::usage::History> {
        Ok(serde_json::from_value(
            self.call("usage.history", serde_json::to_value(p)?)?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A WebSocket server on a loopback port; `serve` gets each accepted connection.
    fn server(
        serve: impl FnOnce(WebSocket<TcpStream>) + Send + 'static,
    ) -> (Uri, std::thread::JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let uri: Uri = format!("ws://{}", l.local_addr().unwrap()).parse().unwrap();
        let h = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            serve(tungstenite::accept(s).unwrap());
        });
        (uri, h)
    }

    #[test]
    fn a_silent_server_is_declared_dead_instead_of_waited_for_ever() {
        let (uri, h) = server(|ws| {
            // Connected, then nothing: never reads, so never answers a ping.
            std::thread::sleep(Duration::from_millis(1500));
            drop(ws);
        });
        let mut c = remote_with(
            &uri,
            "t",
            Duration::from_millis(100),
            Duration::from_millis(400),
        )
        .unwrap();
        let t = Instant::now();
        assert!(c.read().unwrap().is_none(), "dead peer reads as closed");
        assert!(
            t.elapsed() < Duration::from_millis(1400),
            "{:?}",
            t.elapsed()
        );
        h.join().unwrap();
    }

    #[test]
    fn a_slow_but_alive_server_is_not_declared_dead() {
        let (uri, h) = server(|mut ws| {
            // Answers pings while it waits (a read does that), then speaks after 2.5x `dead`.
            let end = Instant::now() + Duration::from_millis(1000);
            ws.get_ref()
                .set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            while Instant::now() < end {
                let _ = ws.read();
            }
            ws.send(Message::text(r#"{"jsonrpc":"2.0","method":"hi"}"#))
                .unwrap();
            let _ = ws.read();
        });
        let mut c = remote_with(
            &uri,
            "t",
            Duration::from_millis(100),
            Duration::from_millis(400),
        )
        .unwrap();
        let m = c
            .read()
            .unwrap()
            .expect("still connected after 1 s of quiet");
        assert_eq!(m.method.as_deref(), Some("hi"));
        drop(c);
        h.join().unwrap();
    }

    #[test]
    fn keepalive_notices_a_connection_the_server_closed() {
        let (uri, h) = server(|mut ws| {
            let _ = ws.close(None);
            let _ = ws.flush();
        });
        let mut c = remote_with(
            &uri,
            "t",
            Duration::from_millis(20),
            Duration::from_millis(400),
        )
        .unwrap();
        h.join().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(!c.keepalive(), "closed by the peer");
    }

    #[test]
    fn a_dead_address_does_not_hang_and_the_error_names_it() {
        // Port 1 on loopback: refused at once; the point is that every address is tried and the
        // error says which host failed.
        let uri: Uri = "ws://127.0.0.1:1".parse().unwrap();
        let e = remote(&uri, "t").err().unwrap();
        assert!(format!("{e:#}").contains("127.0.0.1:1"), "{e:#}");
        let uri: Uri = "ws://[::1]:1".parse().unwrap();
        assert!(remote(&uri, "t").is_err());
    }

    fn saved() -> Vec<hosts::Host> {
        hosts::parse("mikrus wss://m.ts.net:8443 tok1\nmini ws://127.0.0.1:7878 tok2\n").unwrap()
    }

    #[test]
    fn a_host_name_picks_its_target_and_local_is_always_there() {
        let h = saved();
        assert_eq!(resolve(&h, "local").unwrap(), Target::Local);
        let t = resolve(&h, "mini").unwrap();
        assert_eq!(t.label(), "mini");
        assert!(t.is_remote());
        let Target::Remote { uri, token, .. } = t else {
            panic!()
        };
        assert_eq!(
            (uri.to_string().as_str(), token.as_str()),
            ("ws://127.0.0.1:7878/", "tok2")
        );
        let e = resolve(&h, "nope").unwrap_err().to_string();
        assert!(
            e.contains("mikrus, mini, local") && e.contains("rip host add"),
            "{e}"
        );
        // Even with no file, `local` resolves.
        assert_eq!(resolve(&[], "local").unwrap(), Target::Local);
    }

    #[test]
    fn all_targets_start_with_local_then_the_hosts_in_order() {
        let t = targets_of(&saved()).unwrap();
        assert_eq!(
            t.iter().map(Target::label).collect::<Vec<_>>(),
            ["local", "mikrus", "mini"]
        );
        assert_eq!(targets_of(&[]).unwrap(), [Target::Local]);
    }

    #[test]
    fn an_ad_hoc_remote_is_labelled_by_its_address_and_hides_the_token() {
        let t = Target::remote("", "wss://box.ts.net:8443", "s3cret").unwrap();
        assert_eq!(t.label(), "box.ts.net:8443");
        assert!(!format!("{t:?}").contains("s3cret"));
        assert!(Target::remote("", "http://x", "t").is_err());
    }

    #[test]
    fn on_each_pairs_every_target_with_its_own_outcome() {
        let (up, h) = server(|mut ws| {
            let _ = ws.read();
        });
        let dead = Target::remote("dead", "ws://127.0.0.1:1", "t").unwrap();
        let live = Target::remote("live", &up.to_string(), "t").unwrap();
        let out = on_each(&[dead, live], false, |_| Ok(7));
        assert_eq!(out[0].0.label(), "dead");
        assert!(
            out[0].1.is_err(),
            "refused connection is an error of that host only"
        );
        assert_eq!(out[1].0.label(), "live");
        assert_eq!(*out[1].1.as_ref().unwrap(), 7);
        h.join().unwrap();
    }
}
