//! The hourly cleanup of the worktrees ripd made for threads (`worktree: true`): one goes when the
//! thread's branch is merged into the repo's main branch, or when the thread has had no activity
//! for `worktree_ttl_days` (config, default 8; 0 = ripd never removes one by itself).
//!
//! The removal is `remove_worktree` of `life.rs`, the one `thread.delete` uses: a worktree with
//! uncommitted or untracked files (git-ignored build output does not count), commits on no branch,
//! or another thread working in it is never touched, and its branch goes only when git calls it
//! merged. Such a worktree is kept and the thread gets one notice (again only when the reason
//! changes). A thread in a turn, waiting for an answer, or with messages queued is skipped.
//!
//! What a removed worktree leaves behind: the thread is archived, with a notice in its history.
//! Its commits stay on the branch (unless merged, then they are in main). A message to it is
//! refused with the reason (`start_turn`): there is no directory to run in.

use super::*;

/// The notice carries this marker so the sweep can find its own events: they are not activity of
/// the thread, and the same notice is not written twice.
const MARK: &str = r#""sweep":"worktree""#;

/// Refs the main branch of `repo` may be: `origin/HEAD` (and the local branch of its name), else
/// `main` and `master`. A ref that does not exist simply never contains anything.
async fn base_refs(repo: &Path) -> Vec<String> {
    match git(
        repo,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        Ok(h) => {
            let local = h.strip_prefix("origin/").unwrap_or(&h).to_string();
            vec![h, local]
        }
        Err(_) => vec!["main".into(), "master".into()],
    }
}

/// The branch of `w` has commits of its own and all of them are in the main branch. A branch
/// still where it was created has nothing to merge (so it is not "merged"), and one whose
/// creation cannot be read (no reflog) is not either: the idle rule is left to decide.
/// ponytail: a squash or rebase merge leaves the commits out of main, so only the idle rule
/// removes those; compare patch ids (`git cherry`) if that matters.
async fn merged(w: &Worktree) -> bool {
    let repo = Path::new(&w.repo);
    let branch = format!("refs/heads/{}", w.branch);
    let Ok(tip) = git(repo, &["rev-parse", "-q", "--verify", &branch]).await else {
        return false;
    };
    let born = git(repo, &["reflog", "show", "--format=%H", &branch])
        .await
        .ok()
        .and_then(|l| l.lines().last().map(String::from));
    if born.is_none_or(|b| b == tip) {
        return false;
    }
    for base in base_refs(repo).await {
        if git(repo, &["merge-base", "--is-ancestor", &tip, &base])
            .await
            .is_ok()
        {
            return true;
        }
    }
    false
}

/// The first clause of a refusal of `remove_worktree` ("3 uncommitted or untracked path(s); nothing
/// was deleted. Commit or …" -> "3 uncommitted or untracked path(s)").
fn short(e: &anyhow::Error) -> String {
    let e = e.to_string();
    e.split(';').next().unwrap_or(&e).trim().to_string()
}

impl Hub {
    /// Newest event of the thread that is not a sweep notice; `None` for a thread without any.
    fn last_activity(&self, id: &str) -> Option<i64> {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT MAX(ts) FROM events WHERE thread = ?1 AND payload NOT LIKE ?2",
                params![id, format!("%{MARK}%")],
                |r| r.get(0),
            )
            .ok()
            .flatten()
    }

    fn last_notice(&self, id: &str) -> Option<String> {
        let payload: String = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT payload FROM events WHERE thread = ?1 AND payload LIKE ?2 ORDER BY seq DESC LIMIT 1",
                params![id, format!("%{MARK}%")],
                |r| r.get(0),
            )
            .ok()?;
        let v: Value = serde_json::from_str(&payload).ok()?;
        v["message"].as_str().map(String::from)
    }

    fn notice(&self, id: &str, message: String, outcome: &str) {
        let payload = json!({"message": message, "sweep": "worktree", "outcome": outcome});
        if let Err(e) = self.emit(id, EventKind::Info, payload) {
            eprintln!("ripd: worktree notice for {id}: {e:#}");
        }
    }

    /// One pass: remove the worktrees that are due (see the module comment) and say what happened
    /// in their threads. Returns the ids of the threads whose worktree was removed. `now` is unix
    /// milliseconds.
    pub async fn sweep_worktrees(self: &Arc<Self>, now: i64) -> Result<Vec<String>> {
        let days = rip_proto::config_value(&self.home, "worktree_ttl_days")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(8);
        if days <= 0 {
            return Ok(vec![]);
        }
        let cutoff = now - days * 86_400_000;
        let mut removed = vec![];
        for t in self.threads()? {
            let Some(w) = t.worktree.clone() else {
                continue;
            };
            let queued: i64 = self.db.lock().unwrap().query_row(
                "SELECT COUNT(*) FROM queue WHERE thread = ?1",
                [&t.id],
                |r| r.get(0),
            )?;
            if !matches!(t.state, State::Idle | State::Failed)
                || queued > 0
                || !Path::new(&w.path).exists()
            {
                continue;
            }
            let why = if merged(&w).await {
                "merged".to_string()
            } else if self
                .last_activity(&t.id)
                .is_some_and(|ts| (1..cutoff).contains(&ts))
            {
                format!("idle for {days}+ days")
            } else {
                continue;
            };
            match self.sweep_one(&t.id, &w, &why).await {
                Ok(true) => removed.push(t.id),
                Ok(false) => {}
                Err(e) => eprintln!("ripd: worktree sweep of {}: {e:#}", t.id),
            }
        }
        Ok(removed)
    }

    /// Whether the worktree of `id` was removed. Held like a delete: under `agents`, so no turn
    /// begins between the check that the thread is quiet and the removal (`deleting` keeps it so).
    async fn sweep_one(self: &Arc<Self>, id: &str, w: &Worktree, why: &str) -> Result<bool> {
        {
            let _agents = self.agents.lock().unwrap();
            let db = self.db.lock().unwrap();
            let t = load(&db, id)?;
            let queued: i64 =
                db.query_row("SELECT COUNT(*) FROM queue WHERE thread = ?1", [id], |r| {
                    r.get(0)
                })?;
            if !matches!(t.state, State::Idle | State::Failed)
                || queued > 0
                || self.deleting.lock().unwrap().contains(id)
            {
                return Ok(false);
            }
            self.deleting.lock().unwrap().insert(id.into());
        }
        // Ignored files (target/, node_modules/) go with it: they are build output, and what is in
        // git or merely untracked is what `remove_worktree` refuses to lose.
        let r = self.remove_worktree(id, w, true).await;
        if r.is_ok() {
            self.agents.lock().unwrap().remove(id);
        }
        self.deleting.lock().unwrap().remove(id);
        match r {
            Ok((_, branch)) => {
                let kept = if branch == "kept" {
                    format!(" (its commits stay on branch {})", w.branch)
                } else {
                    String::new()
                };
                self.notice(id, format!("worktree removed: {why}{kept}"), "removed");
                // Done with: out of the main list; a message brings it back, and is refused.
                let _ = self.archive(id);
                Ok(true)
            }
            Err(e) => {
                let message = format!("worktree kept: {} ({why})", short(&e));
                if self.last_notice(id).as_deref() != Some(&message) {
                    self.notice(id, message, "kept");
                }
                Ok(false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const DAY: i64 = 86_400_000;

    fn git_in(dir: &Path, args: &[&str]) -> String {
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

    struct Fx {
        home: PathBuf,
        repo: PathBuf,
        hub: Arc<Hub>,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.home.parent().unwrap());
        }
    }

    fn fixture(name: &str) -> Fx {
        let root = std::env::temp_dir().join(format!("ripd-sweep-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let (home, repo) = (root.join("home"), root.join("proj"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-q", "-m", "init"]);
        let hub = Hub::open(&home.join("ripd.db")).unwrap();
        Fx { home, repo, hub }
    }

    /// A thread with a worktree of its own, an event "said" so it has a last activity.
    async fn wt_thread(fx: &Fx, name: &str) -> (String, PathBuf) {
        let t = fx
            .hub
            .create(rip_proto::CreateParams {
                provider: Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: fx.repo.display().to_string(),
                prompt: None,
                worktree: Some(rip_proto::WorktreeSpec {
                    name: Some(name.into()),
                    ..Default::default()
                }),
                parent: None,
            })
            .await
            .unwrap();
        fx.hub
            .emit(&t.id, EventKind::Info, json!({"message": "said"}))
            .unwrap();
        (t.id, PathBuf::from(t.worktree.unwrap().path))
    }

    fn commit_in(wt: &Path, file: &str) {
        std::fs::write(wt.join(file), "x\n").unwrap();
        git_in(wt, &["add", "-A"]);
        git_in(wt, &["commit", "-q", "-m", file]);
    }

    fn notices(hub: &Hub, id: &str) -> Vec<String> {
        hub.events_from(id, 0, 1000)
            .unwrap()
            .into_iter()
            .filter(|e| e.payload["sweep"] == "worktree")
            .map(|e| e.payload["message"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn a_merged_branch_loses_its_worktree_and_the_thread_is_archived() {
        let fx = fixture("merged");
        let (id, wt) = wt_thread(&fx, "feat").await;
        let (fresh, fresh_wt) = wt_thread(&fx, "fresh").await;
        commit_in(&wt, "b.txt");
        // Not merged yet: nothing happens, however soon.
        let now = now_ms();
        assert!(fx.hub.sweep_worktrees(now).await.unwrap().is_empty());
        assert!(wt.is_dir());
        git_in(&fx.repo, &["merge", "-q", "--ff-only", "rip/feat"]);
        // A branch nobody committed on is "merged" into anything, and so left to the idle rule.
        assert_eq!(
            fx.hub.sweep_worktrees(now).await.unwrap(),
            std::slice::from_ref(&id)
        );
        assert!(!wt.exists() && fresh_wt.is_dir());
        assert!(git_in(&fx.repo, &["branch", "--list", "rip/feat"]).is_empty());
        assert_eq!(notices(&fx.hub, &id), ["worktree removed: merged"]);
        assert!(fx.hub.thread(&id).unwrap().archived_at.is_some());
        assert!(fx.hub.thread(&fresh).unwrap().archived_at.is_none());
        // A message to it is refused with the reason; nothing is started.
        let e = fx
            .hub
            .send(&id, "hi".into(), vec![], SendMode::Auto)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("worktree") && e.contains("rip/feat"), "{e}");
        assert_eq!(fx.hub.thread(&id).unwrap().state, State::Idle);
        // A second pass finds nothing more to do.
        assert!(fx.hub.sweep_worktrees(now).await.unwrap().is_empty());
        assert_eq!(notices(&fx.hub, &id).len(), 1);
    }

    #[tokio::test]
    async fn an_idle_thread_loses_a_clean_worktree_after_n_days_and_keeps_its_commits() {
        let fx = fixture("idle");
        let (id, wt) = wt_thread(&fx, "old").await;
        commit_in(&wt, "b.txt");
        // Build output is not work: it goes along.
        std::fs::create_dir_all(wt.join("target")).unwrap();
        std::fs::write(wt.join("target/x.o"), "o").unwrap();
        let now = now_ms();
        assert!(
            fx.hub
                .sweep_worktrees(now + 7 * DAY)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            fx.hub.sweep_worktrees(now + 9 * DAY).await.unwrap(),
            std::slice::from_ref(&id)
        );
        assert!(!wt.exists());
        // Unmerged commits are on their branch still.
        assert!(!git_in(&fx.repo, &["branch", "--list", "rip/old"]).is_empty());
        assert_eq!(
            notices(&fx.hub, &id),
            ["worktree removed: idle for 8+ days (its commits stay on branch rip/old)"]
        );
    }

    #[tokio::test]
    async fn dirty_work_is_kept_with_one_warning_until_something_changes() {
        let fx = fixture("dirty");
        let (id, wt) = wt_thread(&fx, "dirty").await;
        std::fs::write(wt.join("a.txt"), "changed\n").unwrap();
        std::fs::write(wt.join("new.txt"), "new\n").unwrap();
        let later = now_ms() + 30 * DAY;
        for _ in 0..3 {
            assert!(fx.hub.sweep_worktrees(later).await.unwrap().is_empty());
        }
        assert!(wt.join("new.txt").is_file());
        let n = notices(&fx.hub, &id);
        assert_eq!(
            n,
            ["worktree kept: 2 uncommitted or untracked path(s) (idle for 8+ days)"]
        );
        assert!(fx.hub.thread(&id).unwrap().archived_at.is_none());
        // The notice is no activity: the thread is still as idle as before, so once the work is
        // committed the next pass removes the worktree.
        git_in(&wt, &["add", "-A"]);
        git_in(&wt, &["commit", "-q", "-m", "work"]);
        assert_eq!(
            fx.hub.sweep_worktrees(later).await.unwrap(),
            std::slice::from_ref(&id)
        );
        assert!(!wt.exists());
    }

    #[tokio::test]
    async fn a_thread_in_a_turn_or_with_a_queue_is_left_alone_and_zero_turns_it_off() {
        let fx = fixture("busy");
        let (running, w1) = wt_thread(&fx, "run").await;
        let (queued, w2) = wt_thread(&fx, "que").await;
        let (idle, w3) = wt_thread(&fx, "idle").await;
        fx.hub.set_state(&running, State::Running).unwrap();
        fx.hub
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO queue (thread, text, files) VALUES (?1, 'x', '[]')",
                [&queued],
            )
            .unwrap();
        let later = now_ms() + 30 * DAY;
        rip_proto::write_config(&fx.home, "worktree_ttl_days", "0").unwrap();
        assert!(fx.hub.sweep_worktrees(later).await.unwrap().is_empty());
        assert!(w1.is_dir() && w2.is_dir() && w3.is_dir());
        rip_proto::write_config(&fx.home, "worktree_ttl_days", "8").unwrap();
        assert_eq!(fx.hub.sweep_worktrees(later).await.unwrap(), [idle]);
        assert!(w1.is_dir() && w2.is_dir() && !w3.exists());
        assert!(notices(&fx.hub, &running).is_empty() && notices(&fx.hub, &queued).is_empty());
    }

    #[tokio::test]
    async fn a_worktree_another_thread_works_in_is_kept() {
        let fx = fixture("shared");
        let (id, wt) = wt_thread(&fx, "shared").await;
        // A fork without a worktree of its own: same directory, no `worktree`.
        let other = fx
            .hub
            .create(rip_proto::CreateParams {
                provider: Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: wt.display().to_string(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap()
            .id;
        let later = now_ms() + 30 * DAY;
        assert!(fx.hub.sweep_worktrees(later).await.unwrap().is_empty());
        assert!(wt.is_dir());
        assert!(notices(&fx.hub, &id)[0].starts_with("worktree kept: thread "));
        assert!(notices(&fx.hub, &other).is_empty());
    }
}
