//! What threads have used and what the providers' rate limits say: stored (tables `usage` and
//! `limits`) and announced to subscribers like the commands of a thread (`usage` per thread,
//! `limits` for everyone).

use super::{Eph, Hub, load, now_ms};
use crate::eco;
use anyhow::Result;
use rip_proto::{Eco, Limit, Provider, Usage};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use std::path::Path;

/// Tokens and cost one agent reported for a stretch of work (a turn), by model.
pub struct Spent {
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost_usd: f64,
}

fn usage_eph(id: &str, u: &Usage) -> Eph {
    Eph {
        thread: id.into(),
        method: "usage",
        params: json!({"thread": id, "usage": u}),
    }
}

fn limits_eph(limits: &[Limit]) -> Eph {
    Eph {
        thread: String::new(),
        method: "limits",
        params: json!({"limits": limits}),
    }
}

fn stored_usage(db: &Connection, id: &str) -> Result<Option<Usage>> {
    let data: Option<String> = db
        .query_row("SELECT data FROM usage WHERE thread = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(data.map(|d| serde_json::from_str(&d)).transpose()?)
}

/// The windows that have not ended yet.
fn live_limits(db: &Connection) -> Result<Vec<Limit>> {
    let mut st = db.prepare(
        "SELECT provider, window, used_pct, resets_at, status, overage FROM limits
         WHERE resets_at > ?1 ORDER BY provider, window",
    )?;
    let rows = st.query_map([now_ms() / 1000], |r| {
        Ok(Limit {
            provider: r.get(0)?,
            window: r.get(1)?,
            used_pct: r.get(2)?,
            resets_at: r.get(3)?,
            status: r.get(4)?,
            overage: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `claude`, or the program of an ACP agent (`grok`).
pub(super) fn provider_label(p: &Provider) -> String {
    match p {
        Provider::Claude { .. } => "claude".into(),
        Provider::Acp { command } => Path::new(&command[0])
            .file_name()
            .map_or_else(|| "acp".into(), |n| n.to_string_lossy().into_owned()),
    }
}

impl Hub {
    /// Change the usage of `id` with `f`; stored, and subscribers hear of a change (never of a repeat).
    pub(super) fn update_usage(&self, id: &str, f: impl FnOnce(&mut Usage)) -> Result<()> {
        let db = self.db.lock().unwrap();
        let old = match stored_usage(&db, id)? {
            Some(u) => u,
            None => Usage {
                provider: provider_label(&load(&db, id)?.provider),
                ..Default::default()
            },
        };
        let mut new = old.clone();
        f(&mut new);
        if new == old {
            return Ok(());
        }
        db.execute(
            "INSERT OR REPLACE INTO usage (thread, data) VALUES (?1, ?2)",
            params![id, serde_json::to_string(&new)?],
        )?;
        let _ = self.eph.send(usage_eph(id, &new));
        Ok(())
    }

    /// Add what a turn cost: tokens, cost and, for the models the method knows, the environmental
    /// estimate (electricity mix: `eco_mix` of the config). `window` is the context window of the
    /// main model, when the agent said it.
    pub fn add_spent(&self, id: &str, spent: &[Spent], window: Option<u64>) -> Result<()> {
        let mix = rip_proto::config_value(&self.home, "eco_mix");
        self.update_usage(id, |u| {
            for s in spent {
                u.input_tokens += s.input;
                u.output_tokens += s.output;
                u.cache_read_tokens += s.cache_read;
                u.cache_write_tokens += s.cache_write;
                u.cost_usd += s.cost_usd;
                if let Some(e) = eco::impact(&s.model, s.output, mix.as_deref()) {
                    u.eco.get_or_insert_with(Eco::default).add(&e);
                }
            }
            u.context_window = window.or(u.context_window);
            if u.model.is_none() {
                u.model = spent.first().map(|s| s.model.clone());
            }
        })
    }

    /// The context of the last call of the main agent, and the model that made it.
    pub fn set_context(&self, id: &str, model: &str, used: u64) -> Result<()> {
        self.update_usage(id, |u| {
            u.model = Some(model.into());
            u.context_used = used;
        })
    }

    /// The context an ACP agent reports (`usage_update`: tokens in it, its size).
    pub fn set_window(&self, id: &str, used: u64, size: u64) -> Result<()> {
        self.update_usage(id, |u| {
            u.context_used = used;
            u.context_window = Some(size).filter(|s| *s > 0);
        })
    }

    /// The usage of every thread that has some, as a subscriber that just arrived should see it.
    pub fn usage_ephs(&self) -> Vec<Eph> {
        let db = self.db.lock().unwrap();
        let rows = db
            .prepare("SELECT thread, data FROM usage")
            .and_then(|mut st| {
                st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default();
        rows.into_iter()
            .filter_map(|(id, d)| Some(usage_eph(&id, &serde_json::from_str(&d).ok()?)))
            .collect()
    }

    pub fn usage_eph(&self, id: &str) -> Option<Eph> {
        let u = stored_usage(&self.db.lock().unwrap(), id).ok()??;
        Some(usage_eph(id, &u))
    }

    /// A provider's windows as its last event reported them: they replace the stored ones of the
    /// same name (the others stay until they end), and every window that has ended is dropped.
    pub fn set_limits(&self, new: &[Limit]) -> Result<()> {
        let db = self.db.lock().unwrap();
        let old = live_limits(&db)?;
        db.execute(
            "DELETE FROM limits WHERE resets_at <= ?1",
            [now_ms() / 1000],
        )?;
        for l in new {
            db.execute(
                "INSERT OR REPLACE INTO limits (provider, window, used_pct, resets_at, status, overage)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![l.provider, l.window, l.used_pct, l.resets_at, l.status, l.overage],
            )?;
        }
        let now = live_limits(&db)?;
        if now != old {
            let _ = self.eph.send(limits_eph(&now));
        }
        Ok(())
    }

    /// The limits as a subscriber that just arrived should see them.
    pub fn limits_snapshot(&self) -> Option<Eph> {
        let limits = live_limits(&self.db.lock().unwrap()).ok()?;
        (!limits.is_empty()).then(|| limits_eph(&limits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit(window: &str, used_pct: f64, resets_at: i64) -> Limit {
        Limit {
            provider: "claude".into(),
            window: window.into(),
            used_pct,
            resets_at,
            status: "allowed".into(),
            overage: false,
        }
    }

    #[tokio::test]
    async fn an_acp_usage_update_sets_the_context_and_its_window() {
        let dir = std::env::temp_dir().join(format!("usage-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let t = hub
            .create(rip_proto::CreateParams {
                provider: rip_proto::Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: dir.to_string_lossy().into(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap();
        hub.set_window(&t.id, 46_000, 256_000).unwrap();
        let u = hub.usage_eph(&t.id).unwrap().params["usage"].clone();
        assert_eq!(
            (&u["context_used"], &u["context_window"]),
            (&json!(46_000), &json!(256_000))
        );
    }

    #[tokio::test]
    async fn limits_drop_ended_windows_replace_by_name_and_announce_changes_only() {
        let dir = std::env::temp_dir().join(format!("usage-limits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let pcts = |h: &Hub| -> Vec<(String, f64)> {
            h.limits_snapshot().map_or(vec![], |e| {
                e.params["limits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|l| {
                        (
                            l["window"].as_str().unwrap().into(),
                            l["used_pct"].as_f64().unwrap(),
                        )
                    })
                    .collect()
            })
        };
        let soon = now_ms() / 1000 + 3600;
        // A window that has already ended is never shown; the other is.
        hub.set_limits(&[limit("five_hour", 10.0, soon), limit("seven_day", 50.0, 1)])
            .unwrap();
        assert_eq!(pcts(&hub), [("five_hour".to_string(), 10.0)]);
        // The next event replaces the window of that name; a window it does not mention stays.
        hub.set_limits(&[limit("seven_day", 5.0, soon + 1)])
            .unwrap();
        hub.set_limits(&[limit("five_hour", 20.0, soon)]).unwrap();
        assert_eq!(
            pcts(&hub),
            [
                ("five_hour".to_string(), 20.0),
                ("seven_day".to_string(), 5.0)
            ]
        );
        // The same again is not announced.
        let mut rx = hub.watch_eph();
        hub.set_limits(&[limit("five_hour", 20.0, soon)]).unwrap();
        assert!(rx.try_recv().is_err());
        hub.set_limits(&[limit("five_hour", 21.0, soon)]).unwrap();
        assert_eq!(rx.try_recv().unwrap().method, "limits");
    }
}
