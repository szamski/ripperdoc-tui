//! What threads have used and what the providers' rate limits say: stored (tables `usage` and
//! `limits`) and announced to subscribers like the commands of a thread (`usage` per thread,
//! `limits` for everyone).

use super::{Eph, Hub, load, now_ms};
use crate::eco;
use anyhow::Result;
use rip_proto::usage::{Bucket, History, HistoryParams, LimitSample, ModelSpend, Spend};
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

/// How long history is kept.
const KEEP_SECS: i64 = 90 * 86400;
/// Limit samples are thinned to the last of each of these many seconds when read.
const SAMPLE_SECS: i64 = 600;

/// History tables (`ts` of a turn in unix milliseconds, of a sample in unix seconds). Additive:
/// databases of an older ripd just get them.
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "-- One row per model per finished turn.
         CREATE TABLE IF NOT EXISTS usage_turns (
             id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, thread TEXT NOT NULL,
             provider TEXT NOT NULL, model TEXT NOT NULL, input INTEGER NOT NULL,
             output INTEGER NOT NULL, cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL,
             cost_usd REAL NOT NULL
         );
         CREATE INDEX IF NOT EXISTS usage_turns_ts ON usage_turns (ts);
         -- A window's `used_pct` whenever it changed.
         CREATE TABLE IF NOT EXISTS limit_samples (
             provider TEXT NOT NULL, window TEXT NOT NULL, ts INTEGER NOT NULL,
             used_pct REAL NOT NULL, resets_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS limit_samples_ts ON limit_samples (provider, window, ts);",
    )?;
    prune(db, now_ms())
}

fn prune(db: &Connection, now_ms: i64) -> Result<()> {
    let cut = now_ms / 1000 - KEEP_SECS;
    db.execute("DELETE FROM usage_turns WHERE ts < ?1", [cut * 1000])?;
    db.execute("DELETE FROM limit_samples WHERE ts < ?1", [cut])?;
    Ok(())
}

fn record_turns(
    db: &Connection,
    ts_ms: i64,
    thread: &str,
    provider: &str,
    spent: &[Spent],
) -> Result<()> {
    for s in spent
        .iter()
        .filter(|s| s.input + s.output + s.cache_read + s.cache_write > 0)
    {
        db.execute(
            "INSERT INTO usage_turns (ts, thread, provider, model, input, output, cache_read, cache_write, cost_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![ts_ms, thread, provider, s.model, s.input as i64, s.output as i64, s.cache_read as i64, s.cache_write as i64, s.cost_usd],
        )?;
    }
    prune(db, ts_ms)
}

/// A sample when the window's use or end differs from its last sample.
fn sample_limit(db: &Connection, ts: i64, l: &Limit) -> Result<()> {
    let last: Option<(f64, i64)> = db
        .query_row(
            "SELECT used_pct, resets_at FROM limit_samples WHERE provider = ?1 AND window = ?2
             ORDER BY ts DESC, rowid DESC LIMIT 1",
            params![l.provider, l.window],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if last != Some((l.used_pct, l.resets_at)) {
        db.execute(
            "INSERT INTO limit_samples (provider, window, ts, used_pct, resets_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![l.provider, l.window, ts, l.used_pct, l.resets_at],
        )?;
    }
    Ok(())
}

fn buckets(db: &Connection, bucket_secs: i64, since_ms: i64, tz: i64) -> Result<Vec<Bucket>> {
    let mut st = db.prepare(
        "SELECT (ts / 1000 + ?1) / ?2 AS b, SUM(input), SUM(output), SUM(cache_read), SUM(cache_write),
                SUM(cost_usd), COUNT(*) FROM usage_turns WHERE ts >= ?3 GROUP BY b ORDER BY b",
    )?;
    let rows = st.query_map(params![tz, bucket_secs, since_ms], |r| {
        Ok(Bucket {
            start: r.get::<_, i64>(0)? * bucket_secs - tz,
            spend: Spend {
                input: r.get::<_, i64>(1)? as u64,
                output: r.get::<_, i64>(2)? as u64,
                cache_read: r.get::<_, i64>(3)? as u64,
                cache_write: r.get::<_, i64>(4)? as u64,
                cost_usd: r.get(5)?,
                turns: r.get::<_, i64>(6)? as u64,
            },
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn history(db: &Connection, now_ms: i64, p: &HistoryParams) -> Result<History> {
    let now = now_ms / 1000;
    let since = p.since.unwrap_or(now - 30 * 86400).max(now - KEEP_SECS);
    let tz = i64::from(p.tz_offset);
    let mut st = db.prepare(
        "SELECT provider, model, SUM(input), SUM(output), SUM(cache_read), SUM(cache_write),
                SUM(cost_usd), COUNT(*) FROM usage_turns WHERE ts >= ?1
         GROUP BY provider, model ORDER BY SUM(input) + SUM(output) DESC, provider, model",
    )?;
    let models = st
        .query_map([since * 1000], |r| {
            Ok(ModelSpend {
                provider: r.get(0)?,
                model: r.get(1)?,
                spend: Spend {
                    input: r.get::<_, i64>(2)? as u64,
                    output: r.get::<_, i64>(3)? as u64,
                    cache_read: r.get::<_, i64>(4)? as u64,
                    cache_write: r.get::<_, i64>(5)? as u64,
                    cost_usd: r.get(6)?,
                    turns: r.get::<_, i64>(7)? as u64,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut st = db.prepare(
        "SELECT provider, window, resets_at, ts / ?2 AS b, MAX(ts), MAX(used_pct) FROM limit_samples
         WHERE ts >= ?1 GROUP BY provider, window, resets_at, b ORDER BY provider, window, MAX(ts)",
    )?;
    let limits = st
        .query_map(params![since, SAMPLE_SECS], |r| {
            Ok(LimitSample {
                provider: r.get(0)?,
                window: r.get(1)?,
                resets_at: r.get(2)?,
                ts: r.get(4)?,
                used_pct: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(History {
        now,
        days: buckets(db, 86400, since * 1000, tz)?,
        hours: buckets(db, 3600, (now - 86400) * 1000, tz)?,
        models,
        limits,
    })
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
        {
            let db = self.db.lock().unwrap();
            let provider = provider_label(&load(&db, id)?.provider);
            record_turns(&db, now_ms(), id, &provider, spent)?;
        }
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
        let ts = now_ms() / 1000;
        for l in new.iter().filter(|l| l.resets_at > ts) {
            sample_limit(&db, ts, l)?;
        }
        prune(&db, now_ms())?;
        let now = live_limits(&db)?;
        if now != old {
            let _ = self.eph.send(limits_eph(&now));
        }
        Ok(())
    }

    /// `usage.history`: what finished turns used per day, per hour of the last 24, per model, and
    /// how the limit windows filled.
    pub fn usage_history(&self, p: HistoryParams) -> Result<History> {
        history(&self.db.lock().unwrap(), now_ms(), &p)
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

    const NOW: i64 = 1_796_731_200; // 2026-12-08 12:00 UTC, 13:00 at TZ
    const TZ: i32 = 3600;
    const D8: i64 = 1_796_684_400; // local midnight of 2026-12-08 at TZ
    const D7: i64 = D8 - 86400;

    fn mem() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        init(&db).unwrap();
        db
    }

    fn spent(
        model: &str,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        cost_usd: f64,
    ) -> Spent {
        Spent {
            model: model.into(),
            input,
            output,
            cache_read,
            cache_write,
            cost_usd,
        }
    }

    fn turn(db: &Connection, ts: i64, provider: &str, s: Spent) {
        record_turns(db, ts * 1000, "t", provider, &[s]).unwrap();
    }

    fn at(db: &Connection, ts: i64, window: &str, used_pct: f64, resets_at: i64) {
        sample_limit(
            db,
            ts,
            &Limit {
                window: window.into(),
                used_pct,
                resets_at,
                ..limit(window, 0.0, 0)
            },
        )
        .unwrap();
    }

    fn spend(
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        cost_usd: f64,
        turns: u64,
    ) -> Spend {
        Spend {
            input,
            output,
            cache_read,
            cache_write,
            cost_usd,
            turns,
        }
    }

    fn count(db: &Connection, table: &str) -> i64 {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn history_aggregates_days_hours_models_and_window_samples() {
        let db = mem();
        let (opus, sonnet) = ("claude-opus-4-7", "claude-sonnet-4-6");
        turn(
            &db,
            D7 + 10 * 3600,
            "claude",
            spent(opus, 100, 50, 1000, 10, 0.5),
        );
        turn(
            &db,
            D7 + 23 * 3600 + 1800,
            "claude",
            spent(opus, 10, 5, 0, 0, 0.25),
        );
        turn(&db, D8 + 3600, "grok", spent("grok-4", 7, 3, 0, 0, 0.125));
        turn(&db, NOW - 600, "claude", spent(sonnet, 1, 2, 3, 4, 0.0625));
        // 40 days ago: outside the default 30 days.
        turn(
            &db,
            NOW - 40 * 86400,
            "claude",
            spent(opus, 999, 999, 0, 0, 9.0),
        );
        // An empty turn is not a row.
        turn(&db, NOW - 500, "claude", spent(opus, 0, 0, 0, 0, 0.0));

        let r = NOW + 3600;
        at(
            &db,
            NOW - 3 * 86400,
            "five_hour",
            90.0,
            NOW - 3 * 86400 + 100,
        );
        at(&db, NOW - 3000, "five_hour", 10.0, r);
        at(&db, NOW - 2900, "five_hour", 10.0, r); // no change: no sample
        at(&db, NOW - 2800, "five_hour", 12.0, r); // same 10 minutes as the first: they merge
        at(&db, NOW - 1200, "five_hour", 20.0, r);
        at(&db, NOW - 10, "five_hour", 25.0, r);
        at(&db, NOW - 10, "seven_day", 40.0, NOW + 86400);

        let h = history(
            &db,
            NOW * 1000,
            &HistoryParams {
                since: None,
                tz_offset: TZ,
            },
        )
        .unwrap();
        let bucket = |start, spend| Bucket { start, spend };
        assert_eq!(h.now, NOW);
        assert_eq!(
            h.days,
            [
                bucket(D7, spend(110, 55, 1000, 10, 0.75, 2)),
                bucket(D8, spend(8, 5, 3, 4, 0.1875, 2))
            ]
        );
        assert_eq!(
            h.hours,
            [
                bucket(D7 + 23 * 3600, spend(10, 5, 0, 0, 0.25, 1)),
                bucket(D8 + 3600, spend(7, 3, 0, 0, 0.125, 1)),
                bucket(D8 + 12 * 3600, spend(1, 2, 3, 4, 0.0625, 1)),
            ]
        );
        let model = |provider: &str, model: &str, spend| ModelSpend {
            provider: provider.into(),
            model: model.into(),
            spend,
        };
        assert_eq!(
            h.models,
            [
                model("claude", opus, spend(110, 55, 1000, 10, 0.75, 2)),
                model("grok", "grok-4", spend(7, 3, 0, 0, 0.125, 1)),
                model("claude", sonnet, spend(1, 2, 3, 4, 0.0625, 1)),
            ]
        );
        let sample = |window: &str, ts, used_pct, resets_at| LimitSample {
            provider: "claude".into(),
            window: window.into(),
            ts,
            used_pct,
            resets_at,
        };
        assert_eq!(
            h.limits,
            [
                sample("five_hour", NOW - 3 * 86400, 90.0, NOW - 3 * 86400 + 100),
                sample("five_hour", NOW - 2800, 12.0, r),
                sample("five_hour", NOW - 1200, 20.0, r),
                sample("five_hour", NOW - 10, 25.0, r),
                sample("seven_day", NOW - 10, 40.0, NOW + 86400),
            ]
        );
        // A later start narrows every part of the answer.
        let h = history(
            &db,
            NOW * 1000,
            &HistoryParams {
                since: Some(D8),
                tz_offset: TZ,
            },
        )
        .unwrap();
        assert_eq!(h.days, [bucket(D8, spend(8, 5, 3, 4, 0.1875, 2))]);
        assert_eq!(h.models.len(), 2);
        assert_eq!(h.limits.len(), 4);
    }

    #[test]
    fn history_older_than_the_keep_time_is_pruned_on_insert_and_at_start() {
        let db = mem();
        let old = NOW - 91 * 86400;
        turn(&db, old, "claude", spent("m", 1, 1, 0, 0, 0.0));
        at(&db, old, "five_hour", 50.0, old + 100);
        // Inserting a turn of 91 days later drops them: the cut moves with the newest row.
        turn(&db, NOW, "claude", spent("m", 2, 2, 0, 0, 0.0));
        assert_eq!(
            (count(&db, "usage_turns"), count(&db, "limit_samples")),
            (1, 0)
        );
        // And a too old row that got in some other way goes at the next start.
        db.execute("INSERT INTO usage_turns (ts, thread, provider, model, input, output, cache_read, cache_write, cost_usd) VALUES (1000, 't', 'c', 'm', 1, 1, 0, 0, 0)", []).unwrap();
        init(&db).unwrap();
        assert_eq!(count(&db, "usage_turns"), 1);
    }

    #[tokio::test]
    async fn an_old_database_gets_the_history_tables_and_keeps_its_rows() {
        let dir = std::env::temp_dir().join(format!("usage-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ripd.db");
        {
            // What a ripd without history had: the per-thread totals and the windows.
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE usage (thread TEXT PRIMARY KEY, data TEXT NOT NULL);
                 INSERT INTO usage VALUES ('t1', '{}');
                 CREATE TABLE limits (provider TEXT NOT NULL, window TEXT NOT NULL, used_pct REAL NOT NULL,
                     resets_at INTEGER NOT NULL, status TEXT NOT NULL, overage INTEGER NOT NULL,
                     PRIMARY KEY (provider, window));",
            )
            .unwrap();
        }
        let hub = Hub::open(&path).unwrap();
        let db = hub.db.lock().unwrap();
        assert_eq!(count(&db, "usage"), 1);
        assert_eq!(
            (count(&db, "usage_turns"), count(&db, "limit_samples")),
            (0, 0)
        );
        // Again (every start) changes nothing.
        init(&db).unwrap();
        init(&db).unwrap();
        assert_eq!(count(&db, "usage"), 1);
    }

    #[tokio::test]
    async fn a_finished_turn_and_a_changed_window_are_recorded() {
        let dir = std::env::temp_dir().join(format!("usage-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let t = hub
            .create(rip_proto::CreateParams {
                provider: rip_proto::Provider::Acp {
                    command: vec!["grok".into()],
                },
                cwd: dir.to_string_lossy().into(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap();
        hub.add_spent(&t.id, &[spent("grok-4", 7, 3, 0, 0, 0.125)], None)
            .unwrap();
        let soon = now_ms() / 1000 + 3600;
        hub.set_limits(&[limit("five_hour", 10.0, soon)]).unwrap();
        hub.set_limits(&[limit("five_hour", 10.0, soon)]).unwrap();
        hub.set_limits(&[limit("five_hour", 11.0, soon), limit("seven_day", 5.0, 1)])
            .unwrap();
        let h = hub.usage_history(HistoryParams::default()).unwrap();
        assert_eq!(h.days.len(), 1);
        assert_eq!(h.days[0].spend, spend(7, 3, 0, 0, 0.125, 1));
        assert_eq!(
            h.hours,
            h.days
                .iter()
                .map(|d| Bucket {
                    start: h.hours[0].start,
                    spend: d.spend.clone()
                })
                .collect::<Vec<_>>()
        );
        assert_eq!(
            h.models,
            [ModelSpend {
                provider: "grok".into(),
                model: "grok-4".into(),
                spend: spend(7, 3, 0, 0, 0.125, 1)
            }]
        );
        // Merged into one 10-minute sample: the later value wins; the ended window is not sampled.
        assert_eq!(h.limits.len(), 1);
        assert_eq!(
            (h.limits[0].window.as_str(), h.limits[0].used_pct),
            ("five_hour", 11.0)
        );
    }
}
