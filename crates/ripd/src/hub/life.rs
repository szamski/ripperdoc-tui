//! Thread lifecycle (archive, delete, auto-archive) and the threads that agents create and
//! message through their MCP tools (`thread_create`, `thread_send`, `thread_read`).
//!
//! An archived thread is only hidden by the clients (`Thread::archived_at`): nothing else about it
//! changes, and the next turn on it (a message, a queued message, a wake) brings it back. Delete
//! removes the thread's rows and files and, when ripd made a git worktree for it, the worktree too,
//! unless that has uncommitted work. Snapshots keep their own retention (30 days).

use super::*;
use rip_proto::MAX_SPAWN_DEPTH;

/// How often ripd looks for threads to archive.
const AUTO_ARCHIVE_EVERY: Duration = Duration::from_secs(3600);
/// How many messages one thread may send to another in an hour (two agents answering each other
/// would otherwise spend the user's limits until someone stops them).
const MAX_RELAYS_PER_HOUR: usize = 20;
/// What a finished thread's report to its creator carries at most (characters).
const REPORT_MAX: usize = 8000;

/// What `thread.delete` did besides removing the thread.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Deleted {
    pub thread: String,
    /// `none` (the thread had no worktree of ripd's), `removed`, or `missing` (already gone; git's
    /// record of it was pruned).
    pub worktree: String,
    /// `none`, `deleted`, or `kept` (it has commits that are not merged anywhere).
    pub branch: String,
}

impl Hub {
    /// Archive and auto-archive loop; the first pass runs at once.
    pub(super) fn spawn_lifecycle(
        self: &Arc<Self>,
        mut done: mpsc::UnboundedReceiver<(String, bool)>,
    ) {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(AUTO_ARCHIVE_EVERY);
            loop {
                tick.tick().await;
                if let Err(e) = hub.auto_archive(now_ms()) {
                    eprintln!("ripd: auto-archive: {e:#}");
                }
            }
        });
        let hub = self.clone();
        tokio::spawn(async move {
            while let Some((id, failed)) = done.recv().await {
                if let Err(e) = hub.notify_creator(&id, failed).await {
                    eprintln!("ripd: reporting {id} to its creator: {e:#}");
                }
            }
        });
    }

    fn set_archived(&self, id: &str, at: Option<i64>) -> Result<Thread> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        if t.archived_at == at {
            return Ok(t);
        }
        if at.is_some() && matches!(t.state, State::Running | State::AwaitingApproval) {
            bail!("thread is running; interrupt it before archiving");
        }
        t.archived_at = at;
        save(&db, &t)?;
        let _ = self.changes.send(t.clone());
        Ok(t)
    }

    /// `thread.archive`.
    pub fn archive(&self, id: &str) -> Result<Thread> {
        self.set_archived(id, Some(now_ms()))
    }

    /// `thread.unarchive`.
    pub fn unarchive(&self, id: &str) -> Result<Thread> {
        self.set_archived(id, None)
    }

    /// Archive every thread that is finished (idle or failed, nothing queued for it) and has had
    /// no event for `auto_archive_days` (config, default 7, 0 = never) before `now`. Imported T3
    /// threads are left alone: their dates are the original conversation's, and importing one is
    /// a decision to keep it at hand. Returns the ids archived.
    pub fn auto_archive(&self, now: i64) -> Result<Vec<String>> {
        let days = rip_proto::config_value(&self.home, "auto_archive_days")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(7);
        if days <= 0 {
            return Ok(vec![]);
        }
        let cutoff = now - days * 86_400_000;
        let mut out = vec![];
        for t in self.threads()? {
            let queued: i64 = self.db.lock().unwrap().query_row(
                "SELECT COUNT(*) FROM queue WHERE thread = ?1",
                [&t.id],
                |r| r.get(0),
            )?;
            if t.archived_at.is_none()
                && matches!(t.state, State::Idle | State::Failed)
                && t.imported_from.is_none()
                && (1..cutoff).contains(&t.updated_at)
                && queued == 0
                && self.set_archived(&t.id, Some(now)).is_ok()
            {
                out.push(t.id);
            }
        }
        Ok(out)
    }

    /// `thread.delete`: the thread, its events and everything ripd keeps for it; its worktree when
    /// ripd created one. Refused (nothing removed) for a thread in a turn, a coordinator (archive
    /// it), and a worktree with uncommitted changes.
    pub async fn delete(self: &Arc<Self>, id: &str) -> Result<Deleted> {
        let t = self.thread(id)?;
        if matches!(t.state, State::Running | State::AwaitingApproval) {
            bail!("thread is running; interrupt it before deleting");
        }
        if matches!(t.role, Role::Coordinator { .. }) {
            bail!("a coordinator holds its program's bookkeeping; archive it instead");
        }
        let (worktree, branch) = match &t.worktree {
            Some(w) => self.remove_worktree(w).await?,
            None => ("none".into(), "none".into()),
        };
        // No agent process for a thread that is gone: dropping the sender makes it exit.
        self.agents.lock().unwrap().remove(id);
        {
            let db = self.db.lock().unwrap();
            let tx = db.unchecked_transaction()?;
            for table in [
                "events",
                "t3_imports",
                "queue",
                "queue_paused",
                "commands",
                "usage",
                "forks",
            ] {
                tx.execute(&format!("DELETE FROM {table} WHERE thread = ?1"), [id])?;
            }
            tx.execute("DELETE FROM threads WHERE id = ?1", [id])?;
            tx.commit()?;
            self.search.lock().unwrap().remove(id);
        }
        self.live.lock().unwrap().remove(id);
        self.activity.lock().unwrap().remove(id);
        self.reconfigured.lock().unwrap().remove(id);
        let _ = std::fs::remove_dir_all(self.home.join("attachments").join(id));
        let _ = std::fs::remove_file(self.home.join("rx").join(id));
        let _ = self.eph.send(Eph {
            thread: id.into(),
            method: "thread_removed",
            params: json!({"thread": id}),
        });
        Ok(Deleted {
            thread: id.into(),
            worktree,
            branch,
        })
    }

    /// `(worktree, branch)` outcomes. Only a worktree under ripd's own `worktrees/` is ever
    /// touched, and never one with uncommitted or untracked files (`git worktree remove` without
    /// `--force` would refuse as well). The branch goes only when git calls it merged.
    async fn remove_worktree(&self, w: &Worktree) -> Result<(String, String)> {
        let path = Path::new(&w.path);
        if !path.starts_with(self.home.join("worktrees")) {
            bail!("worktree {} is not one ripd created; left alone", w.path);
        }
        let repo = Path::new(&w.repo);
        if !path.exists() {
            let _ = git(repo, &["worktree", "prune"]).await;
            return Ok(("missing".into(), self.drop_branch(repo, &w.branch).await));
        }
        let dirty = git(path, &["status", "--porcelain", "--untracked-files=all"])
            .await
            .map_err(|e| anyhow!("cannot tell whether worktree {} is clean: {e}", w.path))?;
        if !dirty.is_empty() {
            bail!(
                "worktree {} has uncommitted changes ({} file(s)); nothing was deleted. Commit or discard them, or archive the thread instead",
                w.path,
                dirty.lines().count()
            );
        }
        git(repo, &["worktree", "remove", &w.path])
            .await
            .map_err(|e| anyhow!("git worktree remove failed: {e}"))?;
        Ok(("removed".into(), self.drop_branch(repo, &w.branch).await))
    }

    async fn drop_branch(&self, repo: &Path, branch: &str) -> String {
        match git(repo, &["branch", "-d", branch]).await {
            Ok(_) => "deleted",
            Err(_) => "kept",
        }
        .into()
    }

    /// Agent-created threads below `parent`: how deep a new one would be, or an error when that is
    /// beyond `MAX_SPAWN_DEPTH`. `None` when a person (or a client) creates the thread.
    pub(super) fn spawn_guard(&self, parent: Option<&str>) -> Result<Option<String>> {
        let Some(p) = parent else { return Ok(None) };
        let mut cur = self
            .thread(p)
            .map_err(|_| anyhow!("no such parent thread: {p}"))?;
        let mut depth = 1;
        while let Some(up) = cur.created_by.clone() {
            depth += 1;
            if depth > MAX_SPAWN_DEPTH {
                bail!(
                    "threads created by agents may nest at most {MAX_SPAWN_DEPTH} deep; ask the user or do the work in this thread"
                );
            }
            match self.thread(&up) {
                Ok(t) => cur = t,
                Err(_) => break,
            }
        }
        Ok(Some(p.into()))
    }

    /// The text `thread.send` delivers when an agent (`from`) writes to `to`: headed with the
    /// sender, so the recipient can answer with `thread_send`. A thread cannot write to itself.
    pub fn relay_text(&self, from: &str, to: &str, text: &str) -> Result<String> {
        if from == to {
            bail!("a thread cannot message itself");
        }
        let f = self
            .thread(from)
            .map_err(|_| anyhow!("no such sender thread: {from}"))?;
        self.thread(to)?;
        self.relay_slot(from, to, now_ms())?;
        let who = f
            .title
            .or_else(|| f.cwd.rsplit('/').next().map(String::from))
            .unwrap_or_default();
        Ok(format!("[message from thread {from} ({who})]\n{text}"))
    }

    /// Take one of the `MAX_RELAYS_PER_HOUR` messages `from` may send to `to` in the hour before `now`.
    fn relay_slot(&self, from: &str, to: &str, now: i64) -> Result<()> {
        let mut all = self.relays.lock().unwrap();
        let sent = all.entry((from.into(), to.into())).or_default();
        while sent.front().is_some_and(|t| now - t >= 3_600_000) {
            sent.pop_front();
        }
        if sent.len() >= MAX_RELAYS_PER_HOUR {
            bail!(
                "thread {from} has already sent {MAX_RELAYS_PER_HOUR} messages to thread {to} in the last hour; this looks like a ping-pong. Stop messaging it, finish the work, and report to the user"
            );
        }
        sent.push_back(now);
        Ok(())
    }

    /// `thread.result`: where a thread stands and what it last said (the agent's last message of
    /// its latest turn; for a thread in a turn, what it has said so far).
    pub fn result(&self, id: &str) -> Result<Value> {
        let db = self.db.lock().unwrap();
        let t = load(&db, id)?;
        Ok(json!({
            "id": t.id, "title": t.title, "cwd": t.cwd, "state": t.state,
            "archived": t.archived_at.is_some(), "created_by": t.created_by,
            "updated_at": t.updated_at,
            "result": turn_report(&db, id, t.state == State::Failed)?,
        }))
    }

    /// A turn of an agent-created thread ended: tell its creator, as a message that waits for the
    /// creator's turn to end when it is busy (the generalised inbox of a coordinator).
    async fn notify_creator(self: &Arc<Self>, id: &str, failed: bool) -> Result<()> {
        let (to, text) = {
            let db = self.db.lock().unwrap();
            let t = load(&db, id)?;
            let Some(to) = t.created_by.clone() else {
                return Ok(());
            };
            if load(&db, &to).is_err() {
                return Ok(());
            }
            let mut report = turn_report(&db, id, failed)?;
            if report.chars().count() > REPORT_MAX {
                report = format!(
                    "{}\n[cut; thread_read has the rest]",
                    report.chars().take(REPORT_MAX).collect::<String>()
                );
            }
            let who = t.title.unwrap_or_default();
            let what = if failed { "failed" } else { "finished" };
            (to, format!("[ripd] thread {id} ({who}) {what}:\n{report}"))
        };
        self.send(&to, text, vec![], SendMode::Auto)
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn thread(hub: &Arc<Hub>, home: &Path) -> String {
        hub.create(rip_proto::CreateParams {
            provider: Provider::Acp {
                command: vec!["true".into()],
            },
            cwd: home.display().to_string(),
            prompt: None,
            worktree: None,
            parent: None,
        })
        .await
        .unwrap()
        .id
    }

    const DAY: i64 = 86_400_000;

    #[tokio::test]
    async fn one_thread_may_message_another_twenty_times_an_hour() {
        let home = std::env::temp_dir().join(format!("ripd-relay-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let hub = Hub::open(&home.join("ripd.db")).unwrap();
        let (a, b) = (thread(&hub, &home).await, thread(&hub, &home).await);
        for i in 0..20 {
            hub.relay_slot(&a, &b, i * 1000).unwrap();
        }
        let e = hub.relay_slot(&a, &b, 21_000).unwrap_err().to_string();
        assert!(e.contains("20 messages") && e.contains("ping-pong"), "{e}");
        // The other direction and other pairs have their own count; an hour later this one is free.
        hub.relay_slot(&b, &a, 21_000).unwrap();
        hub.relay_slot(&a, &b, 3_600_000).unwrap();
        // The guard sits in the path `thread.send` takes.
        assert!(hub.relay_text(&a, &b, "hi").unwrap().contains("hi"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[tokio::test]
    async fn auto_archive_goes_by_the_clock_it_is_given_and_spares_unfinished_threads() {
        let home = std::env::temp_dir().join(format!("ripd-life-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let hub = Hub::open(&home.join("ripd.db")).unwrap();
        let (idle, failed, running, queued) = (
            thread(&hub, &home).await,
            thread(&hub, &home).await,
            thread(&hub, &home).await,
            thread(&hub, &home).await,
        );
        for id in [&idle, &failed, &running, &queued] {
            hub.emit(id, EventKind::Info, json!({"message": "said"}))
                .unwrap();
        }
        hub.set_state(&failed, State::Failed).unwrap();
        hub.set_state(&running, State::Running).unwrap();
        hub.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO queue (thread, text, files) VALUES (?1, 'x', '[]')",
                [&queued],
            )
            .unwrap();
        let now = now_ms();
        let archived = |id: &String| hub.thread(id).unwrap().archived_at;

        // Default 7 days: nothing before, the two finished ones after.
        assert!(hub.auto_archive(now + 6 * DAY).unwrap().is_empty());
        let mut got = hub.auto_archive(now + 8 * DAY).unwrap();
        got.sort();
        let mut want = vec![idle.clone(), failed.clone()];
        want.sort();
        assert_eq!(got, want);
        assert_eq!(archived(&idle), Some(now + 8 * DAY));
        // A turn in flight and a queued message keep a thread in the list; archived ones are not
        // archived again.
        assert_eq!((archived(&running), archived(&queued)), (None, None));
        assert!(hub.auto_archive(now + 30 * DAY).unwrap().is_empty());

        hub.unarchive(&idle).unwrap();
        assert_eq!(archived(&idle), None);

        // 0 turns it off, 1 shortens it.
        rip_proto::write_config(&home, "auto_archive_days", "0").unwrap();
        assert!(hub.auto_archive(now + 400 * DAY).unwrap().is_empty());
        rip_proto::write_config(&home, "auto_archive_days", "1").unwrap();
        assert_eq!(
            hub.auto_archive(now + 2 * DAY).unwrap(),
            std::slice::from_ref(&idle)
        );

        // A thread in a turn cannot be archived by hand either.
        assert!(
            hub.archive(&running)
                .unwrap_err()
                .to_string()
                .contains("running")
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
