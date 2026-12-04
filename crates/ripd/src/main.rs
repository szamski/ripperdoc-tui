mod acp;
mod claude;
mod hub;
mod orch;
mod ws;

use anyhow::{Result, bail};
use hub::Hub;
use rip_proto::{
    ApprovalParams, CreateParams, Rpc, SendParams, SubscribeParams, home_dir,
    orch::{CODE_NOT_FOUND, CODE_NOT_INIT, CoordinatorParams, OrchCall},
    socket_path,
};
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::{broadcast::error::RecvError, mpsc},
};

#[tokio::main]
async fn main() -> Result<()> {
    let home = home_dir();
    std::fs::create_dir_all(&home)?;
    // The socket has no auth; the directory permissions are the access control.
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
    let ws_addr = ws::addr_from_args()?;
    let sock = socket_path();
    if UnixStream::connect(&sock).await.is_ok() {
        bail!("ripd is already running on {}", sock.display());
    }
    // Bound before the old socket is touched, so a taken port leaves a failed start harmless.
    let ws_listener = match ws_addr {
        Some(addr) => Some((TcpListener::bind(addr).await?, ws::token()?)),
        None => None,
    };
    let _ = std::fs::remove_file(&sock);
    let hub = Hub::open(&home.join("ripd.db"))?;
    let listener = UnixListener::bind(&sock)?;
    eprintln!("ripd listening on {}", sock.display());
    if let Some((l, token)) = ws_listener {
        eprintln!(
            "ripd websocket on ws://{} (token: {})",
            l.local_addr()?,
            rip_proto::token_path().display()
        );
        tokio::spawn(ws::accept_loop(hub.clone(), l, token));
    }

    let mut term = signal(SignalKind::terminate())?;
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let (stream, _) = conn?;
                tokio::spawn(serve(hub.clone(), stream));
            }
            _ = term.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

async fn serve(hub: Arc<Hub>, stream: UnixStream) {
    let (r, mut w) = stream.into_split();
    // Bounded: a slow client throttles only its own forwarders, never the daemon's memory.
    let (out, mut outbox) = mpsc::channel::<Rpc>(256);
    tokio::spawn(async move {
        while let Some(m) = outbox.recv().await {
            let Ok(mut s) = serde_json::to_string(&m) else {
                continue;
            };
            s.push('\n');
            if w.write_all(s.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        handle(&hub, &out, &line).await;
    }
}

/// One request (a line on the unix socket, a text frame on the WebSocket): parse, dispatch and
/// queue the reply on `out`. Every transport goes through here, so all share one set of methods.
async fn handle(hub: &Arc<Hub>, out: &mpsc::Sender<Rpc>, line: &str) {
    let req: Rpc = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            let _ = out.send(Rpc::err(Value::Null, -32700, e.to_string())).await;
            return;
        }
    };
    let (Some(id), Some(method)) = (req.id, req.method) else {
        return;
    };
    let params = req.params.unwrap_or(Value::Null);
    let reply = if method == "events.subscribe" {
        // Respond first, then stream, so the client sees the ack before any event.
        match parse::<SubscribeParams>(params).and_then(|p| hub.thread(&p.thread).map(|_| p)) {
            Ok(p) => {
                let _ = out.send(Rpc::ok(id, json!({}))).await;
                tokio::spawn(forward(hub.clone(), out.clone(), p));
                return;
            }
            Err(e) => Err(e),
        }
    } else {
        dispatch(hub, &method, params).await
    };
    let _ = out
        .send(reply.map_or_else(
            |e| {
                let code = match e.downcast_ref::<orch::OrchError>() {
                    Some(orch::OrchError::NotFound(_)) => CODE_NOT_FOUND,
                    Some(orch::OrchError::NotInit(_)) => CODE_NOT_INIT,
                    _ => -32000,
                };
                Rpc::err(id.clone(), code, format!("{e:#}"))
            },
            |v| Rpc::ok(id.clone(), v),
        ))
        .await;
}

fn parse<T: serde::de::DeserializeOwned>(params: Value) -> Result<T> {
    Ok(serde_json::from_value(params)?)
}

async fn dispatch(hub: &Arc<Hub>, method: &str, params: Value) -> Result<Value> {
    Ok(match method {
        "thread.create" => serde_json::to_value(hub.create(parse::<CreateParams>(params)?).await?)?,
        "thread.send" => {
            let p: SendParams = parse(params)?;
            hub.send(&p.thread, p.text).await?;
            json!({})
        }
        "thread.list" => serde_json::to_value(hub.threads()?)?,
        "orch" => hub.orch(parse::<OrchCall>(params)?).await?,
        "orch.coordinator" => {
            serde_json::to_value(hub.coordinator(parse::<CoordinatorParams>(params)?).await?)?
        }
        "approval.respond" => {
            let p: ApprovalParams = parse(params)?;
            hub.approve(&p.thread, p.request_id, p.decision).await?;
            json!({})
        }
        _ => bail!("unknown method: {method}"),
    })
}

/// Replay from `from_seq`, then live. The broadcast subscription is taken before the first DB
/// read and delivery is deduplicated by `seq`, so no event is lost or repeated at the seam.
async fn forward(hub: Arc<Hub>, out: mpsc::Sender<Rpc>, p: SubscribeParams) {
    let mut live = hub.sender(&p.thread).subscribe();
    let mut next = p.from_seq.max(1);
    if !catch_up(&hub, &out, &p.thread, &mut next).await {
        return;
    }
    loop {
        tokio::select! {
            _ = out.closed() => return,
            ev = live.recv() => {
                let ok = match ev {
                    Ok(ev) if ev.seq < next => true,
                    Ok(ev) if ev.seq == next => {
                        next += 1;
                        out.send(Rpc::notification("event", json!(ev))).await.is_ok()
                    }
                    // A gap (slow consumer) is refilled from the DB, which has everything.
                    Ok(_) | Err(RecvError::Lagged(_)) => catch_up(&hub, &out, &p.thread, &mut next).await,
                    Err(RecvError::Closed) => false,
                };
                if !ok { return }
            }
        }
    }
}

/// Send all stored events from `next` on; false when the client is gone or the DB failed.
async fn catch_up(hub: &Hub, out: &mpsc::Sender<Rpc>, thread: &str, next: &mut u64) -> bool {
    loop {
        let Ok(batch) = hub.events_from(thread, *next, 500) else {
            return false;
        };
        if batch.is_empty() {
            return true;
        }
        for ev in batch {
            *next = ev.seq + 1;
            if out
                .send(Rpc::notification("event", json!(ev)))
                .await
                .is_err()
            {
                return false;
            }
        }
    }
}
