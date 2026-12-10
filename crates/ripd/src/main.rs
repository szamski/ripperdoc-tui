mod acp;
mod claude;
mod eco;
mod hook;
mod hub;
mod limit;
mod orch;
mod proc;
mod sched;
mod t3;
mod ws;

use anyhow::{Result, bail};
use hub::Hub;
use rip_proto::{
    AnswerParams, ApprovalParams, ConfigSetParams, ConfigureParams, CreateParams, DaemonState,
    ForkParams, QueueRemoveParams, ReloadParams, RexParam, Rpc, SearchParams, SendParams,
    SnapshotRestoreParams, SnapshotTurnParams, SubscribeParams, T3ImportParams, T3ListParams,
    Thread, ThreadParams, home_dir,
    orch::{CODE_NOT_FOUND, CODE_NOT_INIT, CoordinatorParams, OrchCall},
    routine::{RoutineEnable, RoutineId, RoutineImport},
    socket_path,
};
use serde_json::{Value, json};
use std::{
    fs::TryLockError,
    io::Write,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::{
        broadcast::{self, error::RecvError},
        mpsc, oneshot, watch,
    },
};

#[tokio::main]
async fn main() -> Result<()> {
    // Before the home is touched: these start nothing.
    if let Some(a) = std::env::args().nth(1)
        && let Some(text) = ws::info_flag(&a)
    {
        println!("{text}");
        return Ok(());
    }
    let home = home_dir();
    std::fs::create_dir_all(&home)?;
    // The socket has no auth; the directory permissions are the access control.
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
    let ws_addr = ws::addr_from_args()?;
    // One ripd per home, decided before anything else is touched. The kernel drops the lock with
    // the process, and the file is not inherited by agent children (std opens with O_CLOEXEC).
    let lock_path = home.join("ripd.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&lock_path)?;
    // After a reload the exec keeps the pid, but a child forked a moment before it (an agent, a
    // `git` of the snapshots) still shares the lock's file description until it execs, so the
    // lock can read as taken for a few milliseconds. Only when the file names our own pid is the
    // holder known to be that child, and only then do we wait; a second ripd fails at once.
    let mut waited = 0;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                // Only for humans and tests: the lock itself, not this pid, is what excludes a second ripd.
                lock.set_len(0)?;
                writeln!(&lock, "{}", std::process::id())?;
                break;
            }
            Err(TryLockError::WouldBlock) => {
                let holder = std::fs::read_to_string(&lock_path).unwrap_or_default();
                if holder.trim() == std::process::id().to_string() && waited < 100 {
                    waited += 1;
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                bail!(
                    "ripd is already running for {} (pid {}; lock {})",
                    home.display(),
                    holder.trim(),
                    lock_path.display()
                )
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    let sock = socket_path();
    // Bound before the old socket is touched, so a taken port leaves a failed start harmless.
    let ws_listener = match ws_addr {
        Some(addr) => Some((
            TcpListener::bind(addr).await?,
            ws::token()?,
            ws::hook_token()?,
        )),
        None => None,
    };
    let _ = std::fs::remove_file(&sock);
    let hub = Hub::open(&home.join("ripd.db"))?;
    // Snapshots older than a month go (the rows and the objects), in the background.
    tokio::spawn({
        let hub = hub.clone();
        async move { hub.prune_snapshots().await }
    });
    let listener = UnixListener::bind(&sock)?;
    eprintln!("ripd listening on {}", sock.display());
    // Routines and the resume of threads that a usage limit stopped.
    hub.start_scheduler();
    // With Rex running, one hidden `rip watch` tells it about the threads no TUI shows.
    hub.ensure_attention();
    if let Some((l, token, hook_token)) = ws_listener {
        eprintln!(
            "ripd websocket on ws://{} (token: {}, webhook token: {})",
            l.local_addr()?,
            rip_proto::token_path().display(),
            rip_proto::hook_token_path().display()
        );
        tokio::spawn(ws::accept_loop(hub.clone(), l, token, hook_token));
    }

    let mut term = signal(SignalKind::terminate())?;
    let _lock = lock;
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let (stream, _) = conn?;
                tokio::spawn(serve(hub.clone(), stream));
            }
            _ = term.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            // Only returns when the exec failed; the daemon then carries on as it was.
            _ = hub.exec.notified() => {
                let err = reexec();
                eprintln!("ripd: reload failed: {err}");
                hub.reload_failed(format!("could not start the new ripd: {err}")).await;
            }
        }
    }
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

/// Replace this process by the ripd on disk, with the same arguments and environment. Agents are
/// gone and the lock and sockets close on exec (all opened close-on-exec), so the new process starts
/// as if after a stop, under the same pid. Returns only on failure.
fn reexec() -> std::io::Error {
    let exe = match rip_proto::exe_on_disk() {
        Ok(e) => e,
        Err(e) => return e,
    };
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .exec()
}

/// One reply on the wire; false when the client cannot be written to any more.
async fn write_line(w: &mut tokio::net::unix::OwnedWriteHalf, m: &Rpc) -> bool {
    let Ok(mut s) = serde_json::to_string(m) else {
        return true;
    };
    s.push('\n');
    w.write_all(s.as_bytes()).await.is_ok()
}

async fn serve(hub: Arc<Hub>, stream: UnixStream) {
    let (r, mut w) = stream.into_split();
    // Bounded: a slow client throttles only its own forwarders, never the daemon's memory.
    let (out, mut outbox) = mpsc::channel::<Rpc>(256);
    let (gone, mut gone_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                m = outbox.recv() => match m {
                    Some(m) if write_line(&mut w, &m).await => {}
                    _ => break,
                },
                // The client is gone (or only done sending): what is queued still goes out.
                _ = &mut gone_rx => {
                    while let Ok(m) = outbox.try_recv() {
                        if !write_line(&mut w, &m).await {
                            break;
                        }
                    }
                    break;
                }
            }
        }
        // `outbox` drops here: the forwarders, which hold senders of their own, see `closed()`
        // at once instead of at their next failed write (never, for a quiet thread).
    });

    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        handle(&hub, &out, &line).await;
    }
    let _ = gone.send(());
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
    let reply = if method == "threads.subscribe" {
        // The ack carries the current list; every later change follows as a `thread` notification.
        match hub.watch_threads() {
            Ok((list, rx)) => {
                let _ = out.send(Rpc::ok(id, json!(list))).await;
                tokio::spawn(forward_threads(hub.clone(), out.clone(), rx));
                return;
            }
            Err(e) => Err(e),
        }
    } else if method == "events.subscribe" {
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
                    _ if e.is::<hub::NeedsForce>() => rip_proto::CODE_NEEDS_FORCE,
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

fn parse_or_default<T: serde::de::DeserializeOwned + Default>(params: Value) -> Result<T> {
    if params.is_null() {
        return Ok(T::default());
    }
    parse(params)
}

/// `pid` stays across a reload (exec), `boot` does not.
fn daemon_status(hub: &Hub, st: &DaemonState) -> Value {
    json!({"pid": std::process::id(), "boot": hub.boot, "draining": st.draining,
        "active_turns": st.active_turns, "error": st.error, "version": env!("CARGO_PKG_VERSION")})
}

async fn dispatch(hub: &Arc<Hub>, method: &str, params: Value) -> Result<Value> {
    Ok(match method {
        "thread.create" => {
            let rex: RexParam = parse(params.clone())?;
            let p = parse::<CreateParams>(params)?;
            serde_json::to_value(hub.create_at(p, rex.rex.as_deref()).await?)?
        }
        "thread.send" => {
            let rex: RexParam = parse(params.clone())?;
            let p: SendParams = parse(params)?;
            hub.set_rex(&p.thread, rex.rex.as_deref());
            let text = match &p.from {
                Some(from) => hub.relay_text(from, &p.thread, &p.text)?,
                None => p.text,
            };
            let queued = hub.send(&p.thread, text, p.attachments, p.mode).await?;
            json!({"queued": queued})
        }
        "thread.interrupt" => {
            hub.interrupt(&parse::<ThreadParams>(params)?.thread)
                .await?;
            json!({})
        }
        "queue.list" => {
            serde_json::to_value(hub.queue_list(&parse::<ThreadParams>(params)?.thread)?)?
        }
        "queue.remove" => {
            let p: QueueRemoveParams = parse(params)?;
            serde_json::to_value(hub.queue_remove(&p.thread, p.id, p.all)?)?
        }
        "queue.resume" => {
            serde_json::to_value(hub.queue_resume(&parse::<ThreadParams>(params)?.thread)?)?
        }
        "thread.configure" => {
            let p: ConfigureParams = parse(params)?;
            serde_json::to_value(hub.configure(&p.thread, p.permission_mode)?)?
        }
        "thread.switch" => serde_json::to_value(
            hub.switch(parse::<rip_proto::SwitchParams>(params)?)
                .await?,
        )?,
        "agents.installed" => hub::agents_installed(),
        "usage.history" => serde_json::to_value(hub.usage_history(parse_or_default(params)?)?)?,
        "rules.list" => serde_json::to_value(hub.rules_list()?)?,
        "rules.delete" => serde_json::to_value(
            hub.rules_delete(&parse::<rip_proto::rules::DeleteRule>(params)?.id)?,
        )?,
        "config.get" => hub.config_get(),
        "config.set" => {
            let p: ConfigSetParams = parse(params)?;
            hub.config_set(&p.key, &p.value)?;
            json!({})
        }
        "daemon.reload" => {
            let p: ReloadParams = parse_or_default(params)?;
            let st = hub.reload(p.timeout_secs.map(Duration::from_secs), p.force)?;
            daemon_status(hub, &st)
        }
        "daemon.status" => daemon_status(hub, &hub.daemon_state().borrow().clone()),
        "thread.list" => serde_json::to_value(hub.threads()?)?,
        "thread.archive" => {
            serde_json::to_value(hub.archive(&parse::<ThreadParams>(params)?.thread)?)?
        }
        "thread.unarchive" => {
            serde_json::to_value(hub.unarchive(&parse::<ThreadParams>(params)?.thread)?)?
        }
        "thread.delete" => {
            let p: rip_proto::DeleteParams = parse(params)?;
            serde_json::to_value(hub.delete(&p.thread, p.force).await?)?
        }
        "thread.result" => hub.result(&parse::<ThreadParams>(params)?.thread)?,
        "remote.begin" => hub.remote_begin(params)?,
        "remote.track" => hub.remote_track(params)?,
        "thread.fork" => serde_json::to_value(hub.fork(parse::<ForkParams>(params)?).await?)?,
        "search" => serde_json::to_value(hub.search(parse::<SearchParams>(params)?)?)?,
        "snapshots.list" => {
            serde_json::to_value(hub.snapshots_list(&parse::<ThreadParams>(params)?.thread)?)?
        }
        "snapshots.diff" => {
            let p: SnapshotTurnParams = parse(params)?;
            serde_json::to_value(hub.snapshots_diff(&p.thread, p.turn).await?)?
        }
        "thread.git" => serde_json::to_value(
            hub.thread_git(&parse::<ThreadParams>(params)?.thread)
                .await?,
        )?,
        "agent.tail" => {
            let p: rip_proto::panel::AgentParams = parse(params)?;
            serde_json::to_value(hub.agent_tail(&p.thread, &p.path, p.offset)?)?
        }
        "snapshots.restore" => serde_json::to_value(
            hub.snapshots_restore(parse::<SnapshotRestoreParams>(params)?)
                .await?,
        )?,
        "t3.list" => {
            let p = parse::<T3ListParams>(params)?;
            serde_json::to_value(hub.t3_list(p.cwd, p.all_projects).await?)?
        }
        "t3.import" => {
            serde_json::to_value(hub.t3_import(parse::<T3ImportParams>(params)?).await?)?
        }
        "routine.add" => serde_json::to_value(hub.routine_add(parse(params)?)?)?,
        "routine.list" => serde_json::to_value(hub.routine_list()?)?,
        "routine.remove" => {
            hub.routine_remove(&parse::<RoutineId>(params)?.id)?;
            json!({})
        }
        "routine.enable" => {
            let p: RoutineEnable = parse(params)?;
            serde_json::to_value(hub.routine_enable(&p.id, p.enabled)?)?
        }
        "routine.edit" => serde_json::to_value(hub.routine_edit(parse(params)?)?)?,
        "routine.run" => hub.routine_run_now(&parse::<RoutineId>(params)?.id).await?,
        "routine.import_t3" => {
            let p: RoutineImport = parse(params)?;
            hub.routine_import_t3(&p.path, p.tz.as_deref())?
        }
        "orch" => hub.orch(parse::<OrchCall>(params)?).await?,
        "orch.coordinator" => {
            serde_json::to_value(hub.coordinator(parse::<CoordinatorParams>(params)?).await?)?
        }
        "approval.respond" => {
            let p: ApprovalParams = parse(params)?;
            hub.approve(&p.thread, p.request_id, p.decision, p.always, p.reason)
                .await?;
            json!({})
        }
        // A tool of `rip mcp` asks before it acts (`Hub::ask`); the reply is the user's answer.
        "approval.ask" => {
            let (Some(thread), Some(tool)) = (params["thread"].as_str(), params["tool"].as_str())
            else {
                bail!("thread and tool are required");
            };
            // `wait_secs` shortens the wait (a test's), never lengthens it.
            let wait = params["wait_secs"]
                .as_u64()
                .map_or(hub::ASK_WAIT, |s| Duration::from_secs(s).min(hub::ASK_WAIT));
            let d = hub.ask(thread, tool, params["input"].clone(), wait).await?;
            json!({"allow": d == rip_proto::Decision::Allow})
        }
        "approval.answer" => {
            let p: AnswerParams = parse(params)?;
            hub.answer(&p.thread, p.request_id, p.answers).await?;
            json!({})
        }
        _ => bail!("unknown method: {method}"),
    })
}

/// Each thread change as a full `Thread`, so a client just replaces its copy. A lagging client
/// gets the whole list again, which is idempotent for the same reason.
async fn forward_threads(
    hub: Arc<Hub>,
    out: mpsc::Sender<Rpc>,
    mut rx: broadcast::Receiver<Thread>,
) {
    // A `daemon` notification whenever a reload starts, progresses or ends (and once on subscribing
    // in the middle of one); clients that never see one assume a daemon that is not reloading.
    let mut state: watch::Receiver<DaemonState> = hub.daemon_state();
    // Subscribed before the snapshot, so an activity change in between is seen twice, not never.
    let mut eph = hub.watch_eph();
    for a in hub
        .activities()
        .into_iter()
        .chain(hub.usage_ephs())
        .chain(hub.limits_snapshot())
    {
        if out
            .send(Rpc::notification(a.method, a.params))
            .await
            .is_err()
        {
            return;
        }
    }
    let first = state.borrow_and_update().clone();
    if (first.draining || first.error.is_some())
        && out
            .send(Rpc::notification("daemon", json!(first)))
            .await
            .is_err()
    {
        return;
    }
    loop {
        let batch = tokio::select! {
            _ = out.closed() => return,
            // Deltas are only for the thread's own stream; a missed activity (or usage, or limits)
            // is corrected by the next.
            e = eph.recv() => match e {
                Ok(e) if matches!(e.method, "activity" | "usage" | "limits" | "thread_removed") => {
                    if out.send(Rpc::notification(e.method, e.params)).await.is_err() {
                        return;
                    }
                    continue;
                }
                Err(RecvError::Closed) => return,
                _ => continue,
            },
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let now = state.borrow_and_update().clone();
                if out.send(Rpc::notification("daemon", json!(now))).await.is_err() {
                    return;
                }
                continue;
            }
            t = rx.recv() => match t {
                Ok(t) => vec![t],
                Err(RecvError::Lagged(_)) => hub.threads().unwrap_or_default(),
                Err(RecvError::Closed) => return,
            },
        };
        for t in batch {
            if out
                .send(Rpc::notification("thread", json!(t)))
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

/// Replay from `from_seq`, then live. The broadcast subscription is taken before the first DB
/// read and delivery is deduplicated by `seq`, so no event is lost or repeated at the seam.
async fn forward(hub: Arc<Hub>, out: mpsc::Sender<Rpc>, p: SubscribeParams) {
    let mut live = hub.sender(&p.thread).subscribe();
    let mut eph = hub.watch_eph();
    let mut next = p.from_seq.max(1);
    if !catch_up(&hub, &out, &p.thread, &mut next).await {
        return;
    }
    for a in hub
        .activities()
        .into_iter()
        .filter(|a| a.thread == p.thread)
        .chain(hub.queue_eph(&p.thread))
        .chain(hub.commands_eph(&p.thread))
        .chain(hub.usage_eph(&p.thread))
        .chain(hub.resume_eph_for(&p.thread))
    {
        if out
            .send(Rpc::notification(a.method, a.params))
            .await
            .is_err()
        {
            return;
        }
    }
    loop {
        tokio::select! {
            // Deltas are emitted before the event that replaces them, so polling them first keeps
            // that order on the wire. Lagging only loses deltas, which the event makes whole.
            biased;
            _ = out.closed() => return,
            e = eph.recv() => match e {
                Ok(e) if e.thread == p.thread => {
                    if out.send(Rpc::notification(e.method, e.params)).await.is_err() {
                        return;
                    }
                }
                Err(RecvError::Closed) => return,
                _ => {}
            },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_forwarders_of_a_quiet_thread_end_when_the_client_disconnects() {
        let dir = std::env::temp_dir().join(format!("ripd-forward-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let thread = hub
            .create(CreateParams {
                provider: rip_proto::Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: dir.display().to_string(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap()
            .id;
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(serve(hub.clone(), server));
        let (r, mut w) = client.into_split();
        let mut lines = BufReader::new(r).lines();
        for (id, method, params) in [
            (
                1,
                "events.subscribe",
                json!({"thread": thread, "from_seq": 1}),
            ),
            (2, "threads.subscribe", json!({})),
        ] {
            let req = serde_json::to_string(&Rpc::request(id, method, params)).unwrap();
            w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
            // The ack; the thread is quiet, so nothing else is written after it.
            loop {
                let l = lines.next_line().await.unwrap().unwrap();
                if l.contains(&format!("\"id\":{id}")) {
                    break;
                }
            }
        }
        // Subscribed: the thread's stream has its forwarder as a receiver.
        assert_eq!(hub.sender(&thread).receiver_count(), 1);
        drop((lines, w));
        let t = std::time::Instant::now();
        while hub.sender(&thread).receiver_count() > 0 {
            assert!(
                t.elapsed() < Duration::from_secs(3),
                "the forwarder outlived its client"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// A TUI that subscribes to the thread list gets the stored usage of every thread with it
    /// (context size, energy estimate): the header's chips come from nothing else.
    #[tokio::test]
    async fn threads_subscribe_replays_the_stored_usage_of_each_thread() {
        let dir = std::env::temp_dir().join(format!("ripd-usage-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let thread = hub
            .create(CreateParams {
                provider: rip_proto::Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: dir.display().to_string(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap()
            .id;
        hub.set_window(&thread, 226_670, 1_000_000).unwrap();
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(serve(hub.clone(), server));
        let (r, mut w) = client.into_split();
        let mut lines = BufReader::new(r).lines();
        let req = serde_json::to_string(&Rpc::request(1, "threads.subscribe", json!({}))).unwrap();
        w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let mut seen = None;
        for _ in 0..20 {
            let l = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
                .await
                .expect("a notification")
                .unwrap()
                .unwrap();
            let m: Rpc = serde_json::from_str(&l).unwrap();
            if m.method.as_deref() == Some("usage") {
                seen = m.params;
                break;
            }
        }
        let p = seen.expect("a usage notification");
        assert_eq!(p["thread"], json!(thread));
        assert_eq!(p["usage"]["context_used"], json!(226_670));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
