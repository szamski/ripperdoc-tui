//! Optional WebSocket listener (`ripd --ws 127.0.0.1:PORT`): the same JSON-RPC as the unix
//! socket, one message per text frame, dispatched by the same `handle`. The only access control
//! is a bearer token checked during the handshake, before the connection is upgraded.

use crate::{Hub, handle};
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use rip_proto::{Rpc, hook_token_path, token_path};
use std::{
    io::{ErrorKind, Read, Write},
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpStream, sync::mpsc, time::timeout};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http,
        protocol::WebSocketConfig,
    },
};

/// A client that sends nothing for this long is dead (a phone that changed network or went to
/// sleep leaves the socket open): its connection is dropped, and with it its subscriptions. The
/// server pings every third of it, so a healthy idle client always answers in time.
/// `RIPPERDOC_WS_DEAD_MS` shortens it (tests).
fn dead_after() -> Duration {
    std::env::var("RIPPERDOC_WS_DEAD_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(Duration::from_secs(45), Duration::from_millis)
}

/// `--help` / `--version`: the text to print, the daemon is not started.
pub fn info_flag(arg: &str) -> Option<String> {
    let v = env!("CARGO_PKG_VERSION");
    match arg {
        "--version" | "-V" => Some(format!("ripd {v}")),
        "--help" | "-h" => Some(format!(
            "ripd {v}: the ripperdoc daemon (started by `rip`, or by `rip service install`)\n\n\
             usage: ripd [--ws 127.0.0.1:PORT]\n\n\
             \x20 --ws ADDR   also listen for WebSocket clients on ADDR (loopback only; or RIPPERDOC_WS)\n\
             \x20 --version   print the version\n\
             \x20 --help      print this\n\n\
             home: $RIPPERDOC_HOME (default ~/.local/share/ripperdoc); see docs/hosts.md"
        )),
        _ => None,
    }
}

/// `--ws ADDR` / `--ws=ADDR` / `RIPPERDOC_WS`. Loopback only: the token travels in clear over
/// `ws://`, so remote access goes through a TLS terminator (`tailscale serve`).
pub fn addr_from_args() -> Result<Option<SocketAddr>> {
    let mut addr = std::env::var("RIPPERDOC_WS").ok().filter(|s| !s.is_empty());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.strip_prefix("--ws=") {
            Some(v) => addr = Some(v.into()),
            None if a == "--ws" => addr = Some(args.next().context("--ws needs an address")?),
            None => bail!("unknown argument: {a} (try `ripd --help`)"),
        }
    }
    let Some(addr) = addr else { return Ok(None) };
    let addr: SocketAddr = addr
        .parse()
        .with_context(|| format!("--ws expects IP:PORT, got '{addr}'"))?;
    if !addr.ip().is_loopback() {
        bail!(
            "--ws must be a loopback address, got {addr}; expose it with `tailscale serve` (see docs/hosts.md)"
        );
    }
    Ok(Some(addr))
}

/// The token in `RIPPERDOC_HOME/token`: 256 random bits as hex, created (chmod 600) on first use.
pub fn token() -> Result<String> {
    secret(&token_path())
}

/// The webhook token in `RIPPERDOC_HOME/hook_token`, made the same way. Only `/hook/*` accepts it.
pub fn hook_token() -> Result<String> {
    secret(&hook_token_path())
}

fn secret(path: &std::path::Path) -> Result<String> {
    let mut raw = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut raw)?;
    let fresh: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(mut f) => {
            writeln!(f, "{fresh}")?;
            Ok(fresh)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            let t = std::fs::read_to_string(path)?.trim().to_string();
            if t.len() < 32 {
                bail!(
                    "{} holds fewer than 32 characters; delete it to generate a new token",
                    path.display()
                );
            }
            Ok(t)
        }
        Err(e) => Err(e).with_context(|| format!("creating {}", path.display())),
    }
}

/// Constant time for equal lengths; the token's length is not a secret.
pub fn token_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn authorized(req: &Request, token: &str) -> bool {
    req.headers()
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .is_some_and(|(scheme, t)| {
            scheme.eq_ignore_ascii_case("bearer") && token_eq(t.trim().as_bytes(), token.as_bytes())
        })
}

pub async fn accept_loop(
    hub: Arc<Hub>,
    listener: tokio::net::TcpListener,
    token: String,
    hook_token: String,
) {
    let token: Arc<str> = token.into();
    let hook_token: Arc<str> = hook_token.into();
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                tokio::spawn(serve(
                    hub.clone(),
                    stream,
                    peer,
                    token.clone(),
                    hook_token.clone(),
                ));
            }
            Err(e) => {
                eprintln!("ripd: ws accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn serve(
    hub: Arc<Hub>,
    stream: TcpStream,
    peer: SocketAddr,
    token: Arc<str>,
    hook_token: Arc<str>,
) {
    // A plain `POST /hook/<routine>` is a webhook, not a WebSocket handshake; it has its own
    // token, which `authorized` above does not accept (and this path never accepts `token`).
    if crate::hook::is_post(&stream).await {
        return crate::hook::serve(&hub, stream, &hook_token).await;
    }
    let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        if authorized(req, &token) {
            return Ok(resp);
        }
        eprintln!("ripd: ws {peer}: rejected (missing or wrong token)");
        Err(http::Response::builder()
            .status(http::StatusCode::UNAUTHORIZED)
            .header(http::header::WWW_AUTHENTICATE, "Bearer")
            .body(Some("unauthorized".into()))
            .expect("static response"))
    };
    let config = WebSocketConfig::default().max_message_size(Some(16 << 20));
    // A peer that connects and says nothing must not hold a task forever.
    let ws = match timeout(
        Duration::from_secs(10),
        accept_hdr_async_with_config(stream, check, Some(config)),
    )
    .await
    {
        Ok(Ok(ws)) => ws,
        _ => return,
    };
    let (mut sink, mut incoming) = ws.split();
    // Same shape as the unix transport: a bounded outbox drained by its own writer task.
    let (out, mut outbox) = mpsc::channel::<Rpc>(256);
    let dead = dead_after();
    let writer = tokio::spawn(async move {
        let mut tick = tokio::time::interval(dead / 3);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                m = outbox.recv() => {
                    let Some(m) = m else { break };
                    let Ok(s) = serde_json::to_string(&m) else {
                        continue;
                    };
                    if sink.send(Message::text(s)).await.is_err() {
                        break;
                    }
                }
                // The answer (a pong, or any frame) is what proves the client is still there.
                _ = tick.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    // Pings from the client are answered by the library while it reads; any frame counts as
    // life, and silence for `dead` ends the connection.
    while let Ok(Some(Ok(msg))) = timeout(dead, incoming.next()).await {
        match msg {
            Message::Text(t) => handle(&hub, &out, t.as_str()).await,
            Message::Close(_) => break,
            _ => {}
        }
    }
    // Ends the forwarders at once (see the unix transport in main.rs).
    writer.abort();
}
