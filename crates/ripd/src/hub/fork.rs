//! `thread.fork`: a new thread that starts from the conversation of another one. The history is
//! copied into the new thread's own log (so every client shows it) and, because no agent can be
//! made to continue the old session at an earlier point, it travels to the agent as context in
//! front of the new thread's first message, the way an imported T3 thread's history does.

use super::*;
use rip_proto::ForkParams;

impl Hub {
    pub async fn fork(self: &Arc<Self>, p: ForkParams) -> Result<Thread> {
        let src = self.thread(&p.thread)?;
        let events = self.events_from(&p.thread, 1, u32::MAX)?;
        let users: Vec<u64> = events
            .iter()
            .filter(|e| e.kind == EventKind::UserMsg)
            .map(|e| e.seq)
            .collect();
        let turn = match p.turn {
            _ if users.is_empty() => bail!("the thread has no messages to fork"),
            None => users.len(),
            Some(n) if n == 0 || n > users.len() as u64 => {
                bail!("turn must be 1..={} for this thread", users.len())
            }
            Some(n) => n as usize,
        };
        // Everything before the next turn's message belongs to this one.
        let cut = users.get(turn).copied().unwrap_or(u64::MAX);
        let id = uuid::Uuid::new_v4().to_string();
        let (cwd, worktree) = if p.worktree {
            let (wt, cwd) = self.make_worktree(&src.cwd, &id[..8], None, false).await?;
            (cwd, Some(wt))
        } else {
            (src.cwd.clone(), None)
        };
        let t = Thread {
            id,
            project: src.project.clone(),
            provider: src.provider.clone(),
            cwd,
            state: State::Idle,
            provider_session: None,
            role: Role::Plain,
            worktree,
            imported_from: None,
            title: src.title.as_ref().map(|t| format!("{t} (fork)")),
            model: None,
            updated_at: 0,
            archived_at: None,
            created_by: None,
            agents_running: 0,
        };
        let db = self.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        save(&db, &t)?;
        db.execute(
            "INSERT INTO forks (thread, source, turn, seed) VALUES (?1, ?2, ?3, 1)",
            params![t.id, src.id, turn as i64],
        )?;
        for e in events.into_iter().take_while(|e| e.seq < cut) {
            if matches!(
                e.kind,
                EventKind::UserMsg
                    | EventKind::AgentText
                    | EventKind::ToolCall
                    | EventKind::ToolResult
            ) {
                self.append_at(&db, &t.id, e.kind, e.payload, e.ts)?;
            }
        }
        let ev = self.append(
            &db,
            &t.id,
            EventKind::Info,
            json!({"message": format!(
                "forked from thread {} after turn {turn}; the agent starts a new session, and the first message will carry this conversation as context",
                &src.id[..8.min(src.id.len())]
            )}),
        )?;
        tx.commit()?;
        let t = Thread {
            updated_at: ev.ts,
            ..t
        };
        let _ = self.changes.send(t.clone());
        Ok(t)
    }
}
