//! Event store (SQLite is the source of truth), live fan-out and the agent supervisor.

use crate::{acp, claude};
use anyhow::{Result, anyhow, bail};
use rip_proto::{CreateParams, Decision, Event, EventKind, Provider, State, Thread};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::{broadcast, mpsc};

pub enum Cmd {
    Send(String),
    Approval {
        request_id: String,
        decision: Decision,
    },
}

pub struct Hub {
    db: Mutex<Connection>,
    live: Mutex<HashMap<String, broadcast::Sender<Event>>>,
    agents: Mutex<HashMap<String, mpsc::Sender<Cmd>>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn load(db: &Connection, id: &str) -> Result<Thread> {
    let data: Option<String> = db
        .query_row("SELECT data FROM threads WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    Ok(serde_json::from_str(
        &data.ok_or_else(|| anyhow!("no such thread: {id}"))?,
    )?)
}

fn save(db: &Connection, t: &Thread) -> Result<()> {
    db.execute("INSERT INTO threads (id, data) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET data = excluded.data", params![t.id, serde_json::to_string(t)?])?;
    Ok(())
}

impl Hub {
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS threads (id TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS events (
                 thread TEXT NOT NULL, seq INTEGER NOT NULL, ts INTEGER NOT NULL,
                 kind TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY (thread, seq)
             ) WITHOUT ROWID;",
        )?;
        let hub = Arc::new(Self {
            db: Mutex::new(db),
            live: Default::default(),
            agents: Default::default(),
        });
        // No agent process survives a restart, so a turn that was in flight can never finish.
        for t in hub.threads()? {
            if matches!(t.state, State::Running | State::AwaitingApproval) {
                hub.emit(
                    &t.id,
                    EventKind::Error,
                    json!({"message": "ripd restarted while a turn was in progress"}),
                )?;
                hub.set_state(&t.id, State::Failed)?;
            }
        }
        Ok(hub)
    }

    pub fn thread(&self, id: &str) -> Result<Thread> {
        load(&self.db.lock().unwrap(), id)
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT data FROM threads ORDER BY rowid")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn sender(&self, thread: &str) -> broadcast::Sender<Event> {
        self.live
            .lock()
            .unwrap()
            .entry(thread.into())
            .or_insert_with(|| broadcast::channel(1024).0)
            .clone()
    }

    /// Insert and broadcast under one db lock, so live order equals `seq` order and a
    /// subscriber that subscribed before its replay read can never miss an event.
    fn append(
        &self,
        db: &Connection,
        thread: &str,
        kind: EventKind,
        payload: Value,
    ) -> Result<Event> {
        let seq: i64 = db.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE thread = ?1",
            [thread],
            |r| r.get(0),
        )?;
        let ev = Event {
            thread: thread.into(),
            seq: seq as u64,
            ts: now_ms(),
            kind,
            payload,
        };
        db.execute(
            "INSERT INTO events (thread, seq, ts, kind, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                ev.thread,
                seq,
                ev.ts,
                serde_json::to_value(kind)?.as_str(),
                ev.payload.to_string()
            ],
        )?;
        let _ = self.sender(thread).send(ev.clone());
        Ok(ev)
    }

    pub fn emit(&self, thread: &str, kind: EventKind, payload: Value) -> Result<Event> {
        self.append(&self.db.lock().unwrap(), thread, kind, payload)
    }

    /// Events with `seq >= from`, at most `limit`.
    pub fn events_from(&self, thread: &str, from: u64, limit: u32) -> Result<Vec<Event>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT seq, ts, kind, payload FROM events WHERE thread = ?1 AND seq >= ?2 ORDER BY seq LIMIT ?3")?;
        let rows = st.query_map(params![thread, from as i64, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|r| {
            let (seq, ts, kind, payload) = r?;
            Ok(Event {
                thread: thread.into(),
                seq: seq as u64,
                ts,
                kind: serde_json::from_value(Value::String(kind))?,
                payload: serde_json::from_str(&payload)?,
            })
        })
        .collect()
    }

    fn set_state_locked(&self, db: &Connection, id: &str, state: State) -> Result<()> {
        let mut t = load(db, id)?;
        if t.state != state {
            t.state = state;
            save(db, &t)?;
            self.append(db, id, EventKind::StateChanged, json!({"state": state}))?;
        }
        Ok(())
    }

    pub fn set_state(&self, id: &str, state: State) -> Result<()> {
        self.set_state_locked(&self.db.lock().unwrap(), id, state)
    }

    pub fn set_session(&self, id: &str, session: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        t.provider_session = Some(session.into());
        save(&db, &t)
    }

    /// Check-and-set under one lock, so two concurrent sends cannot both start a turn.
    fn begin_turn(&self, id: &str, text: &str) -> Result<Thread> {
        let db = self.db.lock().unwrap();
        let t = load(&db, id)?;
        if matches!(t.state, State::Running | State::AwaitingApproval) {
            bail!("thread is busy ({:?})", t.state);
        }
        self.append(&db, id, EventKind::UserMsg, json!({"text": text}))?;
        self.set_state_locked(&db, id, State::Running)?;
        Ok(t)
    }

    pub async fn create(self: &Arc<Self>, p: CreateParams) -> Result<Thread> {
        if matches!(&p.provider, Provider::Acp { command } if command.is_empty()) {
            bail!("acp provider needs a command");
        }
        if !Path::new(&p.cwd).is_dir() {
            bail!("cwd is not a directory: {}", p.cwd);
        }
        let t = Thread {
            id: uuid::Uuid::new_v4().to_string(),
            project: p.cwd.clone(),
            provider: p.provider,
            cwd: p.cwd,
            state: State::Idle,
            provider_session: None,
        };
        save(&self.db.lock().unwrap(), &t)?;
        if let Some(prompt) = p.prompt {
            self.send(&t.id, prompt).await?;
        }
        self.thread(&t.id)
    }

    pub async fn send(self: &Arc<Self>, id: &str, text: String) -> Result<()> {
        let t = self.begin_turn(id, &text)?;
        let tx = self
            .agents
            .lock()
            .unwrap()
            .entry(id.into())
            .or_insert_with(|| self.spawn(t))
            .clone();
        if tx.send(Cmd::Send(text)).await.is_err() {
            self.set_state(id, State::Failed)?;
            bail!("agent process just exited, send again");
        }
        Ok(())
    }

    pub async fn approve(&self, id: &str, request_id: String, decision: Decision) -> Result<()> {
        if self.thread(id)?.state != State::AwaitingApproval {
            bail!("thread has no pending approval");
        }
        let tx = self
            .agents
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("agent is not running"))?;
        tx.send(Cmd::Approval {
            request_id,
            decision,
        })
        .await
        .map_err(|_| anyhow!("agent exited"))
    }

    fn spawn(self: &Arc<Self>, t: Thread) -> mpsc::Sender<Cmd> {
        let (tx, rx) = mpsc::channel(8);
        let hub = self.clone();
        tokio::spawn(async move {
            let id = t.id.clone();
            let res = match t.provider {
                Provider::Claude { .. } => claude::run(&hub, t, rx).await,
                Provider::Acp { .. } => acp::run(&hub, t, rx).await,
            };
            hub.agents.lock().unwrap().remove(&id);
            // An exit while idle is not worth an event; one mid-turn is a failure.
            if let Ok(t) = hub.thread(&id)
                && t.state != State::Idle
            {
                let message = res
                    .err()
                    .map_or_else(|| "agent exited mid-turn".into(), |e| format!("{e:#}"));
                let _ = hub.emit(&id, EventKind::Error, json!({ "message": message }));
                let _ = hub.set_state(&id, State::Failed);
            }
        });
        tx
    }
}
