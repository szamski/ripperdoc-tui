//! Routines (agent tasks on a schedule or from a webhook) and the resume of threads that failed on
//! a usage limit. One scheduler serves both: `start_scheduler` calls `tick(now)` every few
//! seconds, and `tick` is a plain method of the clock it is given, so tests run it on a fake one.
//! All state is in tables, so a restart (or a reload) loses nothing and fires nothing twice.

use super::{Eph, Hub, load, now_ms, save};
use crate::sched::{self, ZoneBox, local_offset};
use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{
    CreateParams, EventKind, Provider, SendMode, State,
    orch::ProviderChoice,
    routine::{
        Filter, FilterOp, Routine, RoutineAdd, RoutineEdit, RoutineWorktree, Schedule, ThreadMode,
        parse_iso,
    },
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, types::Type};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

pub const SCHEMA: &str = "
    -- Routines. Times are unix seconds; `schedule` is `rip_proto::routine::Schedule` and `worktree`
    -- (NULL = run in cwd) a `RoutineWorktree`, both as JSON.
    CREATE TABLE IF NOT EXISTS routines (
        id TEXT PRIMARY KEY, title TEXT NOT NULL, prompt TEXT NOT NULL, cwd TEXT NOT NULL,
        provider TEXT NOT NULL, model TEXT, permission_mode TEXT, schedule TEXT NOT NULL,
        thread_mode TEXT NOT NULL, thread TEXT, enabled INTEGER NOT NULL, next_run_at INTEGER,
        last_run_at INTEGER, last_status TEXT, run_count INTEGER NOT NULL DEFAULT 0, effort TEXT,
        worktree TEXT
    );
    -- One row per run, the key being its idempotency: `<routine>@<due time>` for a schedule,
    -- `<routine>#<dedupe key>` for a webhook. A thread listed here is the run of a routine.
    CREATE TABLE IF NOT EXISTS routine_runs (
        run_id TEXT PRIMARY KEY, routine TEXT NOT NULL, thread TEXT, ts INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS routine_runs_thread ON routine_runs (thread);
    -- A thread whose turn failed on a usage limit that resets at `reset_at` (unix seconds);
    -- `done` once the resume was sent or dropped. One row per thread: a newer failure replaces it.
    CREATE TABLE IF NOT EXISTS limit_resume (
        thread TEXT PRIMARY KEY, reset_at INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0
    );";

/// The schema, and the columns that tables made by an older ripd lack.
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    let cols = db
        .prepare("PRAGMA table_info(routines)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !cols.iter().any(|c| c == "effort") {
        db.execute("ALTER TABLE routines ADD COLUMN effort TEXT", [])?;
    }
    if !cols.iter().any(|c| c == "worktree") {
        db.execute("ALTER TABLE routines ADD COLUMN worktree TEXT", [])?;
    }
    Ok(())
}

/// What T3 Code's worker says too.
const RESUME_TEXT: &str = "Continue where you left off.";
/// A missed run is made up for only when it is less than this late.
const MAX_LATE: i64 = 3600;
/// A resume is dropped when the reset is longer ago than this.
const MAX_RESUME_LATE: i64 = 24 * 3600;
const TICK: Duration = Duration::from_secs(5);
/// Run records are kept this long (seconds), and pruned every `PRUNE_EVERY` ticks (an hour).
const RUN_KEEP: i64 = 30 * 24 * 3600;
const PRUNE_EVERY: u64 = 720;

fn name<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

fn de<T: DeserializeOwned>(col: usize, s: String) -> rusqlite::Result<T> {
    serde_json::from_str(&s)
        .or_else(|_| serde_json::from_value(Value::String(s)))
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(e)))
}

const COLS: &str = "id, title, prompt, cwd, provider, model, permission_mode, schedule, thread_mode, thread, enabled, next_run_at, last_run_at, last_status, run_count, effort, worktree";

fn routine_of(r: &rusqlite::Row) -> rusqlite::Result<Routine> {
    Ok(Routine {
        id: r.get(0)?,
        title: r.get(1)?,
        prompt: r.get(2)?,
        cwd: r.get(3)?,
        provider: de(4, r.get(4)?)?,
        model: r.get(5)?,
        permission_mode: r.get(6)?,
        schedule: de(7, r.get(7)?)?,
        thread_mode: de(8, r.get(8)?)?,
        thread: r.get(9)?,
        enabled: r.get(10)?,
        next_run_at: r.get(11)?,
        last_run_at: r.get(12)?,
        last_status: r.get(13)?,
        run_count: r.get::<_, i64>(14)? as u64,
        effort: r.get(15)?,
        worktree: r
            .get::<_, Option<String>>(16)?
            .map(|w| de(16, w))
            .transpose()?,
        tz: None,
        next_in_tz: None,
    })
}

fn store(db: &Connection, r: &Routine) -> Result<()> {
    db.execute(
        &format!("INSERT OR REPLACE INTO routines ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"),
        params![
            r.id, r.title, r.prompt, r.cwd, name(&r.provider), r.model, r.permission_mode,
            serde_json::to_string(&r.schedule)?, name(&r.thread_mode), r.thread, r.enabled,
            r.next_run_at, r.last_run_at, r.last_status, r.run_count as i64, r.effort,
            r.worktree.as_ref().map(serde_json::to_string).transpose()?
        ],
    )?;
    Ok(())
}

fn find(db: &Connection, id: &str) -> Result<Routine> {
    db.query_row(
        &format!("SELECT {COLS} FROM routines WHERE id = ?1"),
        [id],
        routine_of,
    )
    .optional()?
    .ok_or_else(|| anyhow!("no such routine: {id}"))
}

fn secs() -> i64 {
    now_ms() / 1000
}

/// The filter a T3 import puts where one of T3's was not understood: it matches nothing, so the
/// routine can never fire without the filter it lost. `routine_ready` refuses to enable it until
/// `routine.edit` has replaced the schedule.
fn unparsed_filter() -> Filter {
    Filter {
        path: "body".into(),
        op: FilterOp::In,
        value: json!([]),
    }
}

fn has_unparsed(s: &Schedule) -> bool {
    matches!(s, Schedule::Webhook { filters, .. } if filters.contains(&unparsed_filter()))
}

/// A `once` in the past would be stored enabled with no next run: it would never fire and never
/// say why.
fn not_past(s: &Schedule) -> Result<()> {
    match s {
        Schedule::Once { at } if parse_iso(at).is_some_and(|t| t <= secs()) => {
            bail!("the once time {at} is in the past; give a time ahead of now")
        }
        _ => Ok(()),
    }
}

fn mode_ok(m: &Option<String>) -> Result<()> {
    if m.as_deref().is_some_and(|m| !super::switch::valid_mode(m)) {
        bail!("invalid permission mode");
    }
    Ok(())
}

fn model_ok(m: &Option<String>) -> Result<()> {
    if m.as_deref().is_some_and(|m| !super::switch::valid_model(m)) {
        bail!("invalid model");
    }
    Ok(())
}

/// A worktree setting as `routine.add`/`edit` store it: an empty base means none.
fn worktree_ok(w: Option<RoutineWorktree>) -> Result<Option<RoutineWorktree>> {
    match w {
        Some(w) if w.base.is_empty() => Ok(None),
        Some(w) => super::check_base_ref(&w.base).map(|()| Some(w)),
        None => Ok(None),
    }
}

/// Why `provider` cannot run on this host, given `agents.installed`.
fn agent_missing(provider: ProviderChoice, installed: &Value) -> Result<()> {
    let program = name(&provider);
    if installed[&program] != json!(true) {
        bail!(
            "{program} is not installed (not on the PATH of ripd), so this routine could not run"
        );
    }
    Ok(())
}

/// What a routine's thread runs: its agent, model and permission mode (`full-access` is the TUI's
/// own name for it; claude gets `bypassPermissions`, grok `--always-approve`).
fn run_provider(r: &Routine) -> Provider {
    match r.provider {
        ProviderChoice::Claude => Provider::Claude {
            permission_mode: r.permission_mode.clone(),
            model: r.model.clone(),
            effort: r.effort.clone(),
        },
        ProviderChoice::Grok => {
            let full = r.permission_mode.as_deref() == Some(rip_proto::FULL_ACCESS);
            let always = ["--always-approve"].into_iter().filter(|_| full);
            Provider::Acp {
                command: ["grok", "agent"]
                    .into_iter()
                    .chain(always)
                    .chain(["stdio"])
                    .map(String::from)
                    .collect(),
            }
        }
    }
}

// ---- webhook requests ---------------------------------------------------------------------

/// `body.a.b`, `headers.x-event`, `query.n` in `{body, headers, query}` (array items by index).
fn lookup<'a>(ctx: &'a Value, path: &str) -> Option<&'a Value> {
    let mut v = ctx;
    for seg in path.split('.') {
        v = match v {
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => v.get(seg)?,
        };
    }
    Some(v)
}

/// Text of a scalar; objects and lists have none (a filter can only ask whether they exist).
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}

fn matches(f: &Filter, ctx: &Value) -> bool {
    let found = lookup(ctx, &f.path).filter(|v| !v.is_null());
    let text = found.and_then(scalar);
    let want = scalar(&f.value);
    match f.op {
        FilterOp::Exists => found.is_some(),
        FilterOp::Equals => text.is_some() && text == want,
        FilterOp::NotEquals => text != want,
        FilterOp::StartsWith => {
            matches!((&text, &want), (Some(t), Some(w)) if t.starts_with(w.as_str()))
        }
        FilterOp::In => text.is_some_and(|t| {
            f.value
                .as_array()
                .is_some_and(|l| l.iter().filter_map(scalar).any(|w| w == t))
        }),
    }
}

/// Fill the `{{body.x}}`, `{{headers.x}}`, `{{query.x}}`, `{{body}}` and `{{request}}` of
/// `template`. A placeholder with nothing behind it is an error when `strict` (a dedupe key must
/// not silently be empty), and empty text otherwise.
fn render(template: &str, ctx: &Value, strict: bool) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once("{{") {
        let (expr, after) = tail.split_once("}}").ok_or("unclosed {{")?;
        out.push_str(head);
        let expr = expr.trim();
        let value = match expr {
            "request" => Some(ctx),
            _ => lookup(ctx, expr).filter(|v| !v.is_null()),
        };
        match value {
            Some(v) => out.push_str(&scalar(v).unwrap_or_else(|| v.to_string())),
            None if strict => return Err(format!("{{{{{expr}}}}} is not in the request")),
            None => {}
        }
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

/// What a webhook request does to a routine.
#[derive(Debug, PartialEq)]
enum Plan {
    /// A filter did not match.
    Ignore,
    /// Run it; with this idempotency key when the routine dedupes.
    Run(Option<String>),
}

fn plan(schedule: &Schedule, ctx: &Value) -> Result<Plan, String> {
    let Schedule::Webhook {
        filters, dedupe, ..
    } = schedule
    else {
        return Err("this routine is not a webhook".into());
    };
    if !filters.iter().all(|f| matches(f, ctx)) {
        return Ok(Plan::Ignore);
    }
    let key = dedupe
        .as_deref()
        .map(|t| render(t, ctx, true))
        .transpose()?;
    Ok(Plan::Run(key))
}

/// How a webhook request ended, for the HTTP answer.
pub enum Hook {
    Started { run: String, thread: String },
    Ignored,
    Duplicate,
}

/// (HTTP status, message)
pub type HookErr = (u16, String);

impl Hub {
    /// The one scheduler: routines and limit resumes, every few seconds, for as long as ripd lives.
    pub fn start_scheduler(self: &Arc<Self>) {
        let hub = self.clone();
        tokio::spawn(async move {
            for n in 0u64..=u64::MAX {
                // Each fire and resume is a task of its own: a slow one (a worktree, an agent
                // that starts slowly) must not hold the rest back.
                hub.tick_spawn(secs());
                if n % PRUNE_EVERY == 0 {
                    hub.prune_runs(secs());
                }
                tokio::time::sleep(TICK).await;
            }
        });
    }

    /// Everything that is due at `now` (unix seconds), once, and done when `tick` returns. Safe
    /// to call as often as you like. Tests run the scheduler on a fake clock with this.
    #[cfg(test)]
    pub async fn tick(self: &Arc<Self>, now: i64) {
        for job in self.tick_spawn(now) {
            let _ = job.await;
        }
    }

    /// Starts what is due at `now`, each as its own task (the compare-and-set on `next_run_at`
    /// and on `limit_resume` keeps a task that is still running from being started twice).
    fn tick_spawn(self: &Arc<Self>, now: i64) -> Vec<tokio::task::JoinHandle<()>> {
        let due: Vec<Routine> = {
            let db = self.db.lock().unwrap();
            db.prepare(&format!(
                "SELECT {COLS} FROM routines WHERE enabled = 1 AND next_run_at <= ?1 ORDER BY next_run_at"
            ))
            .and_then(|mut st| st.query_map([now], routine_of)?.collect::<rusqlite::Result<_>>())
            .unwrap_or_default()
        };
        let mut jobs: Vec<_> = due
            .into_iter()
            .map(|r| {
                let hub = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = hub.fire(&r, now).await {
                        eprintln!("ripd: routine {}: {e:#}", r.id);
                    }
                })
            })
            .collect();
        jobs.extend(self.resume_due(now));
        jobs
    }

    /// Run records older than `RUN_KEEP` go: they only guard against a repeat, and nothing repeats
    /// that late. A webhook's dedupe keys that are meant to last (`dedupe` without a shorter
    /// `dedupe_ttl`) stay.
    pub(crate) fn prune_runs(&self, now: i64) {
        let r = self.db.lock().unwrap().execute(
            "DELETE FROM routine_runs WHERE ts < ?1 AND NOT (run_id LIKE '%#%' AND routine IN (
                SELECT id FROM routines WHERE json_extract(schedule, '$.dedupe') IS NOT NULL
                   AND (json_extract(schedule, '$.dedupe_ttl') IS NULL
                        OR json_extract(schedule, '$.dedupe_ttl') >= ?2)))",
            params![now - RUN_KEEP, RUN_KEEP],
        );
        if let Err(e) = r {
            eprintln!("ripd: pruning routine runs: {e}");
        }
    }

    async fn fire(self: &Arc<Self>, r: &Routine, now: i64) -> Result<()> {
        let Some(due) = r.next_run_at else {
            return Ok(());
        };
        let zone = self.zone_or_local(&r.schedule);
        let next = sched::advance(&r.schedule, due, now, &*zone);
        // Compare-and-set on the due time: whoever moves it owns this run.
        let claimed = self.db.lock().unwrap().execute(
            "UPDATE routines SET next_run_at = ?1, enabled = ?2 WHERE id = ?3 AND next_run_at = ?4",
            params![next, next.is_some(), r.id, due],
        )?;
        if claimed == 0 {
            return Ok(());
        }
        if now - due > MAX_LATE {
            eprintln!("ripd: routine {} skipped: {}s late", r.id, now - due);
            return Ok(());
        }
        self.start_run(r, &format!("{}@{due}", r.id), r.prompt.clone(), now)
            .await
            .map(|_| ())
    }

    /// Start one run unless `run_id` ran before; its thread, or none for a repeat.
    async fn start_run(
        self: &Arc<Self>,
        r: &Routine,
        run_id: &str,
        prompt: String,
        now: i64,
    ) -> Result<Option<String>> {
        let fresh = self.db.lock().unwrap().execute(
            "INSERT OR IGNORE INTO routine_runs (run_id, routine, ts) VALUES (?1, ?2, ?3)",
            params![run_id, r.id, now],
        )?;
        if fresh == 0 {
            return Ok(None);
        }
        let done = self.run(r, run_id, prompt, now).await;
        let status = match &done {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("error: {e:#}"),
        };
        self.db.lock().unwrap().execute(
            "UPDATE routines SET last_run_at = ?1, last_status = ?2, run_count = run_count + 1 WHERE id = ?3",
            params![now, status, r.id],
        )?;
        done.map(Some)
    }

    /// The thread of the run, started with `prompt`: a new one titled `<routine> · <date>`, or the
    /// routine's own when it keeps one.
    async fn run(
        self: &Arc<Self>,
        r: &Routine,
        run_id: &str,
        prompt: String,
        now: i64,
    ) -> Result<String> {
        let kept = match (&r.thread_mode, &r.thread) {
            (ThreadMode::Continue, Some(t)) if self.thread(t).is_ok() => Some(t.clone()),
            _ => None,
        };
        let id = match kept {
            Some(id) => id,
            None => {
                let t = self
                    .create(CreateParams {
                        provider: run_provider(r),
                        cwd: r.cwd.clone(),
                        prompt: None,
                        worktree: r.worktree.as_ref().map(|w| rip_proto::WorktreeSpec {
                            name: None,
                            base: Some(w.base.clone()),
                            from_origin: w.from_origin,
                        }),
                        parent: None,
                    })
                    .await?;
                let zone = self.zone_or_local(&r.schedule);
                let title = format!("{} · {}", r.title, sched::local_date(now, &*zone));
                self.set_routine_title(&t.id, title)?;
                if r.thread_mode == ThreadMode::Continue {
                    self.db.lock().unwrap().execute(
                        "UPDATE routines SET thread = ?1 WHERE id = ?2",
                        params![t.id, r.id],
                    )?;
                }
                t.id
            }
        };
        self.db.lock().unwrap().execute(
            "UPDATE routine_runs SET thread = ?1 WHERE run_id = ?2",
            params![id, run_id],
        )?;
        self.send(&id, prompt, vec![], SendMode::Auto).await?;
        Ok(id)
    }

    fn set_routine_title(&self, id: &str, title: String) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut t = load(&db, id)?;
        t.title = Some(title);
        save(&db, &t)?;
        let _ = self.changes.send(t);
        Ok(())
    }

    // ---- RPC ----------------------------------------------------------------------------------

    /// The time zone `s` is read in: its own, else the config's `routine_tz`, else none (the
    /// machine's local time).
    fn tz_name(&self, s: &Schedule) -> Option<String> {
        match s {
            Schedule::FixedTime { tz: Some(t), .. } => Some(t.clone()),
            _ => rip_proto::config_value(&self.home, "routine_tz"),
        }
        .filter(|t| !t.is_empty())
    }

    /// The zone of `s`, or why it cannot be had (an unknown name, no tzdata on this host).
    fn zone_for(&self, s: &Schedule) -> Result<ZoneBox> {
        let name = self.tz_name(s);
        sched::zone(name.as_deref()).map_err(|e| anyhow!("time zone: {e}"))
    }

    /// For the scheduler: a zone that went missing since the routine was added (tzdata removed)
    /// is reported, and the machine's time is used rather than not running at all.
    fn zone_or_local(&self, s: &Schedule) -> ZoneBox {
        self.zone_for(s).unwrap_or_else(|e| {
            eprintln!("ripd: {e:#}; using the local time");
            Box::new(local_offset)
        })
    }

    /// What a routine needs to run at all: a directory to run in, its agent on `PATH`, a time zone
    /// that exists, and a webhook that still has every filter it was given.
    fn routine_ready(&self, r: &Routine) -> Result<()> {
        if has_unparsed(&r.schedule) {
            bail!(
                "a filter of the T3 import was not understood, so this webhook would fire without it: replace the filters with `rip routine edit {} --webhook --filter ...`",
                r.id
            );
        }
        if r.cwd.is_empty() {
            bail!(
                "routine {} has no cwd: set one with `rip routine edit {} --cwd DIR`",
                r.id,
                r.id
            );
        }
        if !std::path::Path::new(&r.cwd).is_dir() {
            bail!("cwd is not a directory: {}", r.cwd);
        }
        // Unit tests run without agents on PATH; the integration tests (a fake claude) cover this.
        if !cfg!(test) {
            agent_missing(r.provider, &super::agents_installed())?;
        }
        let _ = self.zone_for(&r.schedule)?;
        Ok(())
    }

    /// `r` as the client should see it: with its time zone and next run in it.
    fn decorate(&self, mut r: Routine) -> Routine {
        let zone = self.zone_or_local(&r.schedule);
        r.tz = Some(self.tz_name(&r.schedule).unwrap_or_else(|| "local".into()));
        r.next_in_tz = r.next_run_at.map(|t| sched::format_in(t, &*zone));
        r
    }

    pub fn routine_add(&self, p: RoutineAdd) -> Result<Routine> {
        if p.title.trim().is_empty() || p.prompt.trim().is_empty() {
            bail!("a routine needs a title and a prompt");
        }
        if !std::path::Path::new(&p.cwd).is_dir() {
            bail!("cwd is not a directory: {}", p.cwd);
        }
        mode_ok(&p.permission_mode)?;
        model_ok(&p.model)?;
        p.schedule.check().map_err(|e| anyhow!(e))?;
        let worktree = worktree_ok(p.worktree)?;
        if let Some(t) = &p.thread {
            self.thread(t)?;
        }
        let mut r = Routine {
            id: uuid::Uuid::new_v4().to_string()[..8].into(),
            title: p.title.trim().into(),
            prompt: p.prompt,
            cwd: p.cwd,
            provider: p.provider,
            model: p.model,
            permission_mode: p.permission_mode,
            schedule: p.schedule,
            thread_mode: p.thread_mode,
            worktree,
            thread: p.thread.filter(|_| p.thread_mode == ThreadMode::Continue),
            enabled: p.enabled,
            next_run_at: None,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            effort: None,
            tz: None,
            next_in_tz: None,
        };
        // A time zone that does not exist is an error even for a routine added switched off.
        let zone = self.zone_for(&r.schedule)?;
        if r.enabled {
            not_past(&r.schedule)?;
            self.routine_ready(&r)?;
            r.next_run_at = sched::next_run(&r.schedule, secs(), &*zone);
        }
        store(&self.db.lock().unwrap(), &r)?;
        Ok(self.decorate(r))
    }

    pub fn routine_list(&self) -> Result<Vec<Routine>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("SELECT {COLS} FROM routines ORDER BY title, id"))?;
        let all: Vec<Routine> = st
            .query_map([], routine_of)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(all.into_iter().map(|r| self.decorate(r)).collect())
    }

    pub fn routine_remove(&self, id: &str) -> Result<()> {
        match self
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM routines WHERE id = ?1", [id])?
        {
            0 => bail!("no such routine: {id}"),
            _ => Ok(()),
        }
    }

    pub fn routine_enable(&self, id: &str, enabled: bool) -> Result<Routine> {
        let db = self.db.lock().unwrap();
        let mut r = find(&db, id)?;
        if enabled {
            not_past(&r.schedule)?;
            self.routine_ready(&r)?;
        }
        r.enabled = enabled;
        // Enabling starts from now: what was missed while it was off is not made up for.
        let zone = self.zone_or_local(&r.schedule);
        r.next_run_at = enabled
            .then(|| sched::next_run(&r.schedule, secs(), &*zone))
            .flatten();
        store(&db, &r)?;
        Ok(self.decorate(r))
    }

    pub fn routine_edit(&self, p: RoutineEdit) -> Result<Routine> {
        let db = self.db.lock().unwrap();
        let mut r = find(&db, &p.id)?;
        if let Some(v) = p.title {
            r.title = v;
        }
        if let Some(v) = p.prompt {
            r.prompt = v;
        }
        if let Some(v) = p.cwd {
            if !std::path::Path::new(&v).is_dir() {
                bail!("cwd is not a directory: {v}");
            }
            r.cwd = v;
        }
        r.provider = p.provider.unwrap_or(r.provider);
        // An empty model or mode clears it; none leaves it.
        if let Some(v) = p.model {
            r.model = Some(v).filter(|v| !v.is_empty());
        }
        if let Some(v) = p.permission_mode {
            r.permission_mode = Some(v).filter(|v| !v.is_empty());
        }
        mode_ok(&r.permission_mode)?;
        model_ok(&r.model)?;
        if let Some(m) = p.thread_mode {
            r.thread_mode = m;
            if m != ThreadMode::Continue {
                r.thread = None;
            }
        }
        // An empty base clears the worktree; none leaves it.
        if let Some(w) = p.worktree {
            r.worktree = worktree_ok(Some(w))?;
        }
        let rescheduled = p.schedule.is_some();
        if let Some(s) = p.schedule {
            s.check().map_err(|e| anyhow!(e))?;
            r.schedule = s;
        }
        if r.title.trim().is_empty() || r.prompt.trim().is_empty() {
            bail!("a routine needs a title and a prompt");
        }
        let zone = self.zone_for(&r.schedule)?;
        if r.enabled {
            if rescheduled {
                not_past(&r.schedule)?;
            }
            self.routine_ready(&r)?;
        }
        if rescheduled {
            r.next_run_at = r
                .enabled
                .then(|| sched::next_run(&r.schedule, secs(), &*zone))
                .flatten();
        }
        store(&db, &r)?;
        Ok(self.decorate(r))
    }

    /// `routine.run`: now, on top of the schedule, even when the routine is disabled.
    pub async fn routine_run_now(self: &Arc<Self>, id: &str) -> Result<Value> {
        let r = find(&self.db.lock().unwrap(), id)?;
        let run = format!("{}!{}", r.id, uuid::Uuid::new_v4());
        let thread = self.start_run(&r, &run, r.prompt.clone(), secs()).await?;
        Ok(json!({"run": run, "thread": thread}))
    }

    /// `POST /hook/<id>`: `ctx` is `{body, headers, query}` of the request.
    pub async fn webhook(self: &Arc<Self>, id: &str, ctx: Value) -> Result<Hook, HookErr> {
        let r = find(&self.db.lock().unwrap(), id).map_err(|e| (404, format!("{e:#}")))?;
        if !r.enabled {
            return Err((409, "routine is disabled".into()));
        }
        let key = match plan(&r.schedule, &ctx).map_err(|e| (422, e))? {
            Plan::Ignore => return Ok(Hook::Ignored),
            Plan::Run(key) => key,
        };
        let run = format!(
            "{}#{}",
            r.id,
            key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
        );
        // The request goes into the prompt: where the template puts it, or after the text.
        let prompt = if r.prompt.contains("{{") {
            render(&r.prompt, &ctx, false).map_err(|e| (422, e))?
        } else {
            format!("{}\n\nWebhook request:\n{}", r.prompt, ctx["body"])
        };
        let now = secs();
        // A key older than the dedupe window (T3's coalesceWindowSeconds) no longer blocks.
        if let Schedule::Webhook {
            dedupe_ttl: Some(ttl),
            ..
        } = &r.schedule
        {
            self.db
                .lock()
                .unwrap()
                .execute(
                    "DELETE FROM routine_runs WHERE run_id = ?1 AND ts <= ?2",
                    params![run, now - *ttl as i64],
                )
                .map_err(|e| (500, format!("{e:#}")))?;
        }
        match self.start_run(&r, &run, prompt, now).await {
            Ok(Some(thread)) => Ok(Hook::Started { run, thread }),
            Ok(None) => Ok(Hook::Duplicate),
            Err(e) => {
                // The run was not made, so its key must not stay burnt: the sender's retry is
                // the same request and has to run.
                let _ = self
                    .db
                    .lock()
                    .unwrap()
                    .execute("DELETE FROM routine_runs WHERE run_id = ?1", [&run]);
                Err((500, format!("{e:#}")))
            }
        }
    }

    // ---- T3 Code ------------------------------------------------------------------------------

    /// `routine.import_t3`: the `scheduled_tasks` of a T3 Code `statev2.sqlite`, read-only, as
    /// disabled routines (so nothing fires twice while T3 still runs them). Each task is imported
    /// once, under the id `t3-<task id>`; the paths to run in come from `projection_projects`.
    ///
    /// `tz` is the zone T3 read its `fixed_time` schedules in (T3 does not store one); an
    /// unknown zone is an error before anything is imported.
    pub fn routine_import_t3(&self, path: &str, tz: Option<&str>) -> Result<Value> {
        if let Some(tz) = tz {
            let _ = sched::zone(Some(tz)).map_err(|e| anyhow!("--tz: {e}"))?;
        }
        let src = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {path}"))?;
        let cols: Vec<String> = src
            .prepare("PRAGMA table_info(scheduled_tasks)")?
            .query_map([], |r| r.get(1))?
            .collect::<rusqlite::Result<_>>()?;
        if cols.is_empty() {
            bail!("{path} has no scheduled_tasks table (is it a T3 Code statev2.sqlite?)");
        }
        // Columns an older T3 may not have read as NULL.
        let col = |c: &str| {
            if cols.iter().any(|x| x == c) {
                c.to_string()
            } else {
                "NULL".into()
            }
        };
        let has_projects = src
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE name = 'projection_projects'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        let sql = format!(
            "SELECT task_id, title, prompt, schedule_json, project_id, {}, {}, {}, {}, {}, {}, {} FROM scheduled_tasks ORDER BY title",
            col("thread_mode"),
            col("model_selection_json"),
            col("runtime_mode"),
            col("run_count"),
            col("last_run_at"),
            col("last_run_status"),
            col("workspace_strategy_json")
        );
        let mut st = src.prepare(&sql)?;
        let rows = st
            .query_map([], |r| {
                let s = |i: usize| r.get::<_, Option<String>>(i);
                Ok((
                    s(0)?.unwrap_or_default(),
                    s(1)?.unwrap_or_default(),
                    s(2)?.unwrap_or_default(),
                    s(3)?.unwrap_or_default(),
                    s(4)?.unwrap_or_default(),
                    s(5)?,
                    s(6)?,
                    s(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    s(9)?,
                    s(10)?,
                    s(11)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let (mut imported, mut skipped, mut notes) = (vec![], 0, vec![]);
        let mut fixed_without_tz = false;
        let db = self.db.lock().unwrap();
        for (
            task,
            title,
            prompt,
            schedule,
            project,
            mode,
            model,
            runtime,
            count,
            last,
            status,
            strategy,
        ) in rows
        {
            let id = format!("t3-{task}");
            let sched: Value = serde_json::from_str(&schedule).unwrap_or(Value::Null);
            let Some((schedule, lost)) = t3_schedule(&sched, tz) else {
                notes.push(format!(
                    "{title}: schedule not understood ({})",
                    sched["type"]
                ));
                skipped += 1;
                continue;
            };
            if let Some(what) = lost {
                notes.push(format!(
                    "{title}: webhook filter not understood ({what}); the routine matches nothing and cannot be enabled until you set its filters (`rip routine edit`)"
                ));
            }
            if matches!(schedule, Schedule::FixedTime { tz: None, .. }) {
                fixed_without_tz = true;
            }
            if runtime.as_deref() == Some("approval-required") {
                notes.push(format!(
                    "{title}: T3 asked for approval; runs here use the default permission mode and wait for an answer when nobody is attached (see `rip routine edit --permission-mode`)"
                ));
            }
            let cwd = if has_projects {
                src.query_row(
                    "SELECT workspace_root FROM projection_projects WHERE project_id = ?1",
                    [&project],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            } else {
                None
            };
            if cwd.is_none() {
                notes.push(format!(
                    "{title}: project {project} not found, set --cwd with `rip routine edit`"
                ));
            }
            let sel: Value = model
                .and_then(|m| serde_json::from_str(&m).ok())
                .unwrap_or(Value::Null);
            let who = sel["instanceId"]
                .as_str()
                .or(sel["provider"].as_str())
                .unwrap_or("");
            let r = Routine {
                id,
                title,
                prompt,
                cwd: cwd.unwrap_or_default(),
                provider: if who.contains("grok") {
                    ProviderChoice::Grok
                } else {
                    ProviderChoice::Claude
                },
                model: sel["model"].as_str().map(String::from),
                permission_mode: match runtime.as_deref() {
                    Some("auto-accept-edits") => Some("acceptEdits".into()),
                    Some("auto") => Some("auto".into()),
                    Some("full-access") => Some(rip_proto::FULL_ACCESS.into()),
                    Some("approval-required") => Some("default".into()),
                    _ => None,
                },
                schedule,
                thread_mode: if mode.as_deref() == Some("continue") {
                    ThreadMode::Continue
                } else {
                    ThreadMode::FreshSession
                },
                worktree: t3_worktree(strategy.as_deref()),
                thread: None,
                enabled: false,
                next_run_at: None,
                last_run_at: last.as_deref().and_then(parse_iso),
                last_status: status,
                run_count: count.unwrap_or(0).max(0) as u64,
                effort: if who.contains("grok") {
                    None
                } else {
                    t3_effort(&sel)
                },
                tz: None,
                next_in_tz: None,
            };
            let new = db.execute(
                "INSERT OR IGNORE INTO routines (id, title, prompt, cwd, provider, schedule, thread_mode, enabled) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
                params![r.id, r.title, r.prompt, r.cwd, name(&r.provider), serde_json::to_string(&r.schedule)?, name(&r.thread_mode)],
            )?;
            if new == 0 {
                skipped += 1;
                continue;
            }
            store(&db, &r)?;
            imported.push(json!({"id": r.id, "title": r.title}));
        }
        if fixed_without_tz {
            notes.push("fixed-time schedules are read in the local time of this host unless the config has routine_tz; T3 does not store its zone, so pass --tz (e.g. Europe/Warsaw) if its clock was not this host's".into());
        }
        Ok(json!({"imported": imported, "skipped": skipped, "notes": notes}))
    }

    // ---- limit resume -------------------------------------------------------------------------

    pub fn auto_resume_on(&self) -> bool {
        rip_proto::config_value(&self.home, "auto_resume").as_deref() != Some("off")
    }

    fn resume_eph(&self, thread: &str, reset_at: Option<i64>) -> Eph {
        Eph {
            thread: thread.into(),
            method: "resume",
            params: json!({"thread": thread, "reset_at": reset_at, "auto": self.auto_resume_on()}),
        }
    }

    /// `thread`'s turn failed on a usage limit that resets at `reset_at` (unix seconds): the
    /// scheduler continues it then. The same reset is recorded once, so a resume that is already
    /// sent is never sent again for it; a reset that has passed is not worth waiting for.
    pub fn limit_hit(&self, thread: &str, reset_at: i64) -> Result<()> {
        if reset_at <= secs() {
            return Ok(());
        }
        let db = self.db.lock().unwrap();
        let known: Option<i64> = db
            .query_row(
                "SELECT reset_at FROM limit_resume WHERE thread = ?1",
                [thread],
                |r| r.get(0),
            )
            .optional()?;
        if known == Some(reset_at) {
            return Ok(());
        }
        db.execute(
            "INSERT OR REPLACE INTO limit_resume (thread, reset_at, done) VALUES (?1, ?2, 0)",
            params![thread, reset_at],
        )?;
        let _ = self.eph.send(self.resume_eph(thread, Some(reset_at)));
        Ok(())
    }

    /// The latest reset among the windows of `provider` that are rejected now: when a failed turn
    /// of a thread of that provider names none. Another provider's windows say nothing about it.
    pub fn rejected_reset(&self, provider: &str) -> Option<i64> {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT MAX(resets_at) FROM limits WHERE provider = ?2 AND status = 'rejected' AND resets_at > ?1",
                params![secs(), provider],
                |r| r.get(0),
            )
            .ok()
            .flatten()
    }

    /// The wait of `thread`, as a subscriber that just arrived should see it.
    pub fn resume_eph_for(&self, thread: &str) -> Option<Eph> {
        let reset: i64 = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT reset_at FROM limit_resume WHERE thread = ?1 AND done = 0",
                [thread],
                |r| r.get(0),
            )
            .optional()
            .ok()??;
        Some(self.resume_eph(thread, Some(reset)))
    }

    /// One task per thread whose limit has reset (its `send` can be slow).
    fn resume_due(self: &Arc<Self>, now: i64) -> Vec<tokio::task::JoinHandle<()>> {
        // Off: the rows wait, and switching it on resumes what is still worth it.
        if !self.auto_resume_on() {
            return vec![];
        }
        let due: Vec<(String, i64)> = {
            let db = self.db.lock().unwrap();
            db.prepare(
                "SELECT thread, reset_at FROM limit_resume WHERE done = 0 AND reset_at <= ?1",
            )
            .and_then(|mut st| {
                st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .unwrap_or_default()
        };
        due.into_iter()
            .map(|(id, reset)| {
                let hub = self.clone();
                tokio::spawn(async move { hub.resume_one(&id, reset, now).await })
            })
            .collect()
    }

    async fn resume_one(self: &Arc<Self>, id: &str, reset: i64, now: i64) {
        // Only a thread that is still where the limit left it: not busy, not waiting for an
        // answer, not continued by the user, not archived (a `send` would bring it back).
        let wanted = now - reset <= MAX_RESUME_LATE
            && self
                .thread(id)
                .is_ok_and(|t| t.state == State::Failed && t.archived_at.is_none());
        let claimed = self.db.lock().unwrap().execute(
            "UPDATE limit_resume SET done = 1 WHERE thread = ?1 AND reset_at = ?2 AND done = 0",
            params![id, reset],
        );
        if !matches!(claimed, Ok(1)) {
            return;
        }
        let _ = self.eph.send(self.resume_eph(id, None));
        if !wanted {
            return;
        }
        let _ = self.emit(
            id,
            EventKind::Info,
            json!({"message": "usage limit reset: continuing"}),
        );
        // Starting the turn also lifts the pause a failed turn put on the thread's queue.
        if let Err(e) = self
            .send(id, RESUME_TEXT.into(), vec![], SendMode::Auto)
            .await
        {
            let _ = self.emit(
                id,
                EventKind::Error,
                json!({"message": format!("resume after the limit failed: {e:#}")}),
            );
        }
    }
}

/// T3's `workspace_strategy_json`: `{"type":"worktree","baseRef":"main","startFromOrigin":true}`.
/// Any other type (or none) runs in the project directory.
fn t3_worktree(strategy: Option<&str>) -> Option<RoutineWorktree> {
    let v: Value = serde_json::from_str(strategy?).ok()?;
    (v["type"] == "worktree").then_some(())?;
    let base = v["baseRef"]
        .as_str()
        .filter(|b| !b.is_empty())
        .unwrap_or("HEAD");
    super::check_base_ref(base).ok()?;
    Some(RoutineWorktree {
        base: base.into(),
        from_origin: v["startFromOrigin"].as_bool().unwrap_or(false),
    })
}

/// The reasoning effort in T3's `model_selection_json`, if it is one `claude --effort` takes: an
/// `options` list of `{id, value}` or object of `id: value` (`effort` / `reasoningEffort`), or the
/// key at the top level.
fn t3_effort(sel: &Value) -> Option<String> {
    let is = |k: &str| k == "effort" || k == "reasoningEffort";
    let from_list = sel["options"].as_array().and_then(|l| {
        l.iter()
            .find(|o| o["id"].as_str().is_some_and(is))
            .map(|o| &o["value"])
    });
    let from_map = sel["options"]
        .as_object()
        .and_then(|m| m.iter().find(|(k, _)| is(k)).map(|(_, v)| v));
    from_list
        .or(from_map)
        .or(Some(&sel["effort"]).filter(|v| !v.is_null()))
        .or(Some(&sel["reasoningEffort"]).filter(|v| !v.is_null()))
        .and_then(Value::as_str)
        .filter(|e| rip_proto::CLAUDE_EFFORTS.contains(e))
        .map(String::from)
}

/// A T3 `schedule_json` as ours, in the zone `tz`, and what of a webhook's filters was not
/// understood. A filter that does not parse is never dropped silently: it becomes a filter that
/// matches nothing (`unparsed_filter`), so the routine cannot fire without it.
fn t3_schedule(v: &Value, tz: Option<&str>) -> Option<(Schedule, Option<String>)> {
    let mut lost = vec![];
    let s = match v["type"].as_str()? {
        "fixed_time" => Schedule::FixedTime {
            time_of_day: v["timeOfDay"].as_str()?.into(),
            weekdays: v["weekdays"].as_array().map(|d| {
                d.iter()
                    .filter_map(|d| d.as_u64().map(|d| d as u8))
                    .collect()
            }),
            tz: tz.map(String::from),
        },
        "interval" => Schedule::Interval {
            seconds: (v["everyMs"].as_u64()? / 1000).max(60),
        },
        "once" => Schedule::Once {
            at: v["runAt"].as_str()?.into(),
        },
        "webhook" => {
            let mut filters = vec![];
            let given = match &v["filters"] {
                Value::Null => vec![],
                Value::Array(a) => a.clone(),
                other => vec![other.clone()],
            };
            for f in given {
                let one = serde_json::from_value::<Filter>(f.clone())
                    .ok()
                    .filter(|f| {
                        Schedule::Webhook {
                            filters: vec![f.clone()],
                            dedupe: None,
                            dedupe_ttl: None,
                        }
                        .check()
                        .is_ok()
                    });
                match one {
                    Some(f) => filters.push(f),
                    None => lost.push(f.to_string()),
                }
            }
            if !lost.is_empty() {
                filters.push(unparsed_filter());
            }
            Schedule::Webhook {
                filters,
                dedupe: v["dedupe"]["replayKey"].as_str().map(String::from),
                dedupe_ttl: v["dedupe"]["coalesceWindowSeconds"]
                    .as_u64()
                    .filter(|t| *t > 0),
            }
        }
        _ => return None,
    };
    s.check()
        .ok()
        .map(|_| (s, (!lost.is_empty()).then(|| lost.join(", "))))
}

#[cfg(test)]
mod tests;
