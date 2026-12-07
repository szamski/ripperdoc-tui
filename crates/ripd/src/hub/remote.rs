//! Threads an agent here delegated to another machine (`thread_create` with a `host`, see
//! `rip mcp`). The agent's `rip mcp` talks to the other ripd itself; what has to live in this ripd is
//! what outlasts the agent's process: the guards (`remote.begin`: depth, breadth, ping-pong), the
//! list of threads that are still to report (`remote.track`, table `remote_threads`, so a restart
//! loses none) and the follower that tells the creator when such a thread ends a turn, in the words
//! of `notify_creator`.
//!
//! The follower is `rip host wait HOST THREAD`, a child of ripd: `rip` already holds the WebSocket
//! and TLS client ripd does not have. It polls the other ripd and prints one JSON line per event
//! (`asking`, then `finished` / `failed` / `gone`). Its stdin is a pipe ripd keeps open, so it ends
//! with ripd (and with a reload's exec), and the next ripd starts one per row again.
//!
//! The other machine never needs a way back here: it does not know the creator, and its own ripd
//! reports nothing for a thread whose `created_by` is `remote:N` (`life::remote_depth`).

use super::life::report_text;
use super::*;
use rip_proto::hosts;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};

/// Pause before a follower that died is started again.
const RETRY: Duration = Duration::from_secs(5);

pub(super) fn init(db: &Connection) -> Result<()> {
    // `parent`: the local thread to tell. A row lasts until its thread has been reported (or its
    // parent is gone); `host/thread` is how the thread is named in messages.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS remote_threads (
             host TEXT NOT NULL, thread TEXT NOT NULL, parent TEXT NOT NULL,
             PRIMARY KEY (host, thread)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

/// The words for the creator of a thread `host/id` when the follower reported `ev`.
fn event_text(host: &str, id: &str, ev: &Value) -> String {
    let name = format!("{host}/{id}");
    let who = ev["title"].as_str().unwrap_or_default();
    match ev["event"].as_str() {
        Some(what @ ("finished" | "failed")) => {
            report_text(&name, who, what, ev["result"].as_str().unwrap_or_default())
        }
        Some("asking") => format!(
            "[ripd] thread {name} ({who}) is waiting for an approval or an answer on {host}\nIt is paused until the user answers it there (rip --host {host}); carry on with other work or tell the user."
        ),
        _ => format!(
            "[ripd] thread {name} cannot be followed any more: {}\nthread_read {name} shows where it stands, if it still exists.",
            ev["why"].as_str().unwrap_or("unknown reason")
        ),
    }
}

/// `host` and `thread` end up in the argv of the follower: a saved host's name and an id.
fn valid(host: &str, thread: &str) -> Result<()> {
    hosts::validate_name(host).map_err(|e| anyhow!(e))?;
    let id = !thread.is_empty()
        && !thread.starts_with('-')
        && thread
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !id {
        bail!("invalid thread id '{thread}'");
    }
    Ok(())
}

impl Hub {
    /// `remote.begin {parent, host, thread?}`: may the agent `parent` create a thread on `host`
    /// (no `thread`; answers its `depth` for the new thread's `remote:N` and the creator's
    /// `permission_mode`, which the new thread may not exceed), or message `thread`
    /// there? The same limits as for local threads: depth, children at work, 20 messages an hour.
    pub fn remote_begin(&self, params: Value) -> Result<Value> {
        let (parent, host) = (params["parent"].as_str(), params["host"].as_str());
        let (Some(parent), Some(host)) = (parent, host) else {
            bail!("remote.begin needs parent and host");
        };
        match params["thread"].as_str() {
            None => {
                let depth = self.spawn_depth(parent)?;
                let mode = mode_name(&self.thread(parent)?.provider);
                self.fan_out_guard(Some(parent))?;
                let open: i64 = self.db.lock().unwrap().query_row(
                    "SELECT COUNT(*) FROM remote_threads WHERE parent = ?1",
                    [parent],
                    |r| r.get(0),
                )?;
                if open as usize >= MAX_LIVE_CHILDREN {
                    bail!(
                        "this thread already has {open} threads at work on other machines (the limit is {MAX_LIVE_CHILDREN}); wait for their reports, or ask the user"
                    );
                }
                // The other ripd cannot see this thread: the new one gets its mode, so a creator
                // that has to ask cannot make a thread that does not (`no_escalation`).
                Ok(json!({"depth": depth, "permission_mode": mode}))
            }
            Some(thread) => {
                self.thread(parent)
                    .map_err(|_| anyhow!("no such sender thread: {parent}"))?;
                self.relay_slot(parent, &format!("{host}/{thread}"), now_ms())?;
                Ok(json!({}))
            }
        }
    }

    /// `remote.track {parent, host, thread}`: `parent` is to be told when `host/thread` ends its
    /// turn. Called after the agent created the thread there or wrote to it; once per turn.
    pub fn remote_track(self: &Arc<Self>, params: Value) -> Result<Value> {
        let s = |k: &str| params[k].as_str().unwrap_or_default().to_string();
        let (parent, host, thread) = (s("parent"), s("host"), s("thread"));
        valid(&host, &thread)?;
        self.thread(&parent)?;
        self.remote_start(&host, &thread, Some(&parent))?;
        Ok(json!({}))
    }

    /// After a restart: every thread still to report gets its follower again.
    pub(super) fn resume_remote(self: &Arc<Self>) {
        let rows: Vec<(String, String)> = {
            let db = self.db.lock().unwrap();
            let Ok(mut st) = db.prepare("SELECT host, thread FROM remote_threads") else {
                return;
            };
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        };
        for (host, thread) in rows {
            if let Err(e) = self.remote_start(&host, &thread, None) {
                eprintln!("ripd: following {host}/{thread}: {e:#}");
            }
        }
    }

    /// Stores the row (with a `parent`) and starts the follower unless one runs. The row and the
    /// set of followers change together, so a follower that just reported cannot erase a row that
    /// was added a moment later without noticing (the one race left: a message sent in the very
    /// instant the previous turn ended may go unreported; `thread_read` shows the answer).
    fn remote_start(
        self: &Arc<Self>,
        host: &str,
        thread: &str,
        parent: Option<&str>,
    ) -> Result<()> {
        let mut live = self.remote_live.lock().unwrap();
        if let Some(p) = parent {
            self.db.lock().unwrap().execute(
                "INSERT OR REPLACE INTO remote_threads (host, thread, parent) VALUES (?1, ?2, ?3)",
                params![host, thread, p],
            )?;
        }
        if !live.insert((host.into(), thread.into())) {
            return Ok(());
        }
        let (hub, host, thread) = (self.clone(), host.to_string(), thread.to_string());
        tokio::spawn(async move {
            loop {
                match hub.follow(&host, &thread).await {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(e) => eprintln!("ripd: following {host}/{thread}: {e:#}"),
                }
                if hub.remote_parent(&host, &thread).is_none() {
                    break;
                }
                tokio::time::sleep(RETRY).await;
            }
            let mut live = hub.remote_live.lock().unwrap();
            let _ = hub.db.lock().unwrap().execute(
                "DELETE FROM remote_threads WHERE host = ?1 AND thread = ?2",
                [&host, &thread],
            );
            live.remove(&(host, thread));
        });
        Ok(())
    }

    fn remote_parent(&self, host: &str, thread: &str) -> Option<String> {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT parent FROM remote_threads WHERE host = ?1 AND thread = ?2",
                [host, thread],
                |r| r.get(0),
            )
            .ok()
    }

    /// Runs the follower and passes its events on to the creator. `true` when the thread's end
    /// was reported (or there is nobody left to tell), `false` when the follower died first.
    async fn follow(self: &Arc<Self>, host: &str, thread: &str) -> Result<bool> {
        // Stdin stays open as long as `child` lives: that is how the follower knows ripd is there.
        let mut child = tokio::process::Command::new(&self.rip_bin)
            .args(["host", "wait", host, thread])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", self.rip_bin.display()))?;
        let out = child.stdout.take().context("no stdout")?;
        let mut lines = BufReader::new(out).lines();
        while let Some(line) = lines.next_line().await? {
            let Ok(ev) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(parent) = self.remote_parent(host, thread) else {
                return Ok(true);
            };
            let text = event_text(host, thread, &ev);
            if let Err(e) = self.send(&parent, text, vec![], SendMode::Auto).await {
                eprintln!("ripd: reporting {host}/{thread} to {parent}: {e:#}");
                if self.thread(&parent).is_err() {
                    return Ok(true);
                }
            }
            if ev["event"] != "asking" {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::super::life::remote_depth;
    use super::*;

    #[test]
    fn events_read_like_a_local_threads_report() {
        let fin = event_text(
            "mini",
            "abc",
            &json!({"event": "finished", "title": "build it", "result": "done"}),
        );
        assert_eq!(fin, "[ripd] thread mini/abc (build it) finished:\ndone");
        let failed = event_text(
            "mini",
            "abc",
            &json!({"event": "failed", "result": "error: x"}),
        );
        assert!(failed.starts_with("[ripd] thread mini/abc () failed:\nerror: x"));
        let asking = event_text("mini", "abc", &json!({"event": "asking", "title": "t"}));
        assert!(asking.contains("mini/abc") && asking.contains("rip --host mini"));
        let gone = event_text(
            "mini",
            "abc",
            &json!({"event": "gone", "why": "no such thread"}),
        );
        assert!(gone.contains("cannot be followed") && gone.contains("no such thread"));
    }

    #[test]
    fn host_and_thread_are_checked_before_they_reach_an_argv() {
        assert!(valid("mini", "0a1b-2c").is_ok());
        for (h, t) in [
            ("local", "a"),
            ("Mini", "a"),
            ("mini", "-x"),
            ("mini", ""),
            ("mini", "a b"),
        ] {
            assert!(valid(h, t).is_err(), "{h} {t}");
        }
    }

    async fn thread(hub: &Arc<Hub>, home: &Path, parent: Option<&str>) -> Result<String> {
        Ok(hub
            .create(rip_proto::CreateParams {
                provider: Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: home.display().to_string(),
                prompt: None,
                worktree: None,
                parent: parent.map(String::from),
            })
            .await?
            .id)
    }

    #[tokio::test]
    async fn the_limits_hold_for_threads_on_other_machines() {
        let home = std::env::temp_dir().join(format!("ripd-remote-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let hub = Hub::open(&home.join("ripd.db")).unwrap();
        let begin = |parent: &str, thread: Option<&str>| {
            hub.remote_begin(json!({"parent": parent, "host": "mini", "thread": thread}))
        };
        // A person's thread: a thread it delegates is depth 1.
        let root = thread(&hub, &home, None).await.unwrap();
        assert_eq!(begin(&root, None).unwrap()["depth"], 1);
        // Threads of agents elsewhere carry their depth in `created_by`; the chain goes on here.
        let deep = thread(&hub, &home, Some("remote:3")).await.unwrap();
        assert_eq!(
            hub.thread(&deep).unwrap().created_by.as_deref(),
            Some("remote:3")
        );
        let e = begin(&deep, None).unwrap_err().to_string();
        assert!(e.contains("at most 3 deep"), "{e}");
        let e = thread(&hub, &home, Some(&deep))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("at most 3 deep"), "{e}");
        let two = thread(&hub, &home, Some("remote:2")).await.unwrap();
        assert_eq!(begin(&two, None).unwrap()["depth"], 3);
        let child = thread(&hub, &home, Some(&two)).await.unwrap();
        assert!(
            begin(&child, None).is_err(),
            "3 below a remote 2 is too deep"
        );
        // A marker out of range names no thread.
        assert!(thread(&hub, &home, Some("remote:4")).await.is_err());
        // Messages: 20 an hour to one remote thread, counted apart from other threads.
        for _ in 0..20 {
            begin(&root, Some("abc")).unwrap();
        }
        let e = begin(&root, Some("abc")).unwrap_err().to_string();
        assert!(e.contains("20 messages"), "{e}");
        begin(&root, Some("def")).unwrap();
        assert!(begin("nope", Some("abc")).is_err());
        // The children at work on other machines are limited like local ones.
        for i in 0..MAX_LIVE_CHILDREN {
            hub.db
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO remote_threads (host, thread, parent) VALUES ('mini', ?1, ?2)",
                    params![format!("t{i}"), root],
                )
                .unwrap();
        }
        let e = begin(&root, None).unwrap_err().to_string();
        assert!(e.contains("on other machines"), "{e}");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_remote_creator_is_a_marker_with_a_depth_in_range() {
        assert_eq!(remote_depth("remote:1"), Some(1));
        assert_eq!(remote_depth("remote:3"), Some(3));
        for bad in ["remote:0", "remote:4", "remote:x", "remote", "a-thread-id"] {
            assert_eq!(remote_depth(bad), None, "{bad}");
        }
    }
}
