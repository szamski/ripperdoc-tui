//! `rip routine`: scheduled agent tasks kept by ripd (`routine.*` methods).

use crate::conn::Conn;
use anyhow::{Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use rip_proto::routine::{Filter, FilterOp, Routine, Schedule, ThreadMode, parse_hhmm};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum RoutineCmd {
    /// Add a routine; its first run is the next time the schedule says.
    Add {
        /// Shown in the thread title of every run: "<title> · <date>".
        #[arg(long)]
        title: String,
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long, value_enum, default_value_t = Agent::Claude)]
        provider: Agent,
        /// claude `--model` of the routine's thread (claude only).
        #[arg(long)]
        model: Option<String>,
        /// Permission mode of the thread: default, acceptEdits, auto, plan or full-access.
        #[arg(long)]
        permission_mode: Option<String>,
        #[command(flatten)]
        when: When,
        #[command(flatten)]
        tree: Tree,
        /// Every run goes to this thread instead of a new one (ThreadId or prefix).
        #[arg(long = "continue", value_name = "THREAD")]
        keep: Option<String>,
        /// Add it switched off (`rip routine enable` later).
        #[arg(long)]
        disabled: bool,
        prompt: String,
    },
    /// List routines.
    Ls {
        #[arg(long)]
        json: bool,
        /// This machine and every saved host, with a host column (an offline host is shown as
        /// offline); with --json each routine gets a "host" field.
        #[arg(long, conflicts_with = "host")]
        all_hosts: bool,
    },
    /// Delete a routine (the threads of its runs stay).
    Rm { id: String },
    /// Switch a routine on; its next run is counted from now.
    Enable { id: String },
    /// Switch a routine off.
    Disable { id: String },
    /// Run it now, besides its schedule; prints the thread.
    RunNow { id: String },
    /// Change what is given.
    Edit {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_enum)]
        provider: Option<Agent>,
        /// An empty value ("") clears it.
        #[arg(long)]
        model: Option<String>,
        /// An empty value ("") clears it.
        #[arg(long)]
        permission_mode: Option<String>,
        #[command(flatten)]
        when: When,
        #[command(flatten)]
        tree: Tree,
    },
    /// Bring in the scheduled tasks of a T3 Code `statev2.sqlite` (a path on the host of ripd),
    /// switched off, so nothing runs twice while T3 still runs them. Each is imported once.
    ImportT3 {
        path: PathBuf,
        /// The time zone T3 read its fixed times in (T3 does not store it; its server clock
        /// decides). Given to every imported `--at` routine. Default: `routine_tz` of ripd's
        /// config, else the local time of the host of ripd (TZ / /etc/localtime, UTC if unset).
        #[arg(long)]
        tz: Option<String>,
    },
}

#[derive(Clone, ValueEnum)]
pub enum Agent {
    Claude,
    Grok,
}

/// Where each run works. Without these, in the cwd itself.
#[derive(Args)]
pub struct Tree {
    /// Every run in a new git worktree off BASE_REF (default HEAD: what the repo of the cwd has
    /// checked out). Write `--worktree=main`; on `edit` it replaces the stored setting and
    /// `--worktree=` clears it.
    #[arg(long, value_name = "BASE_REF", num_args = 0..=1, require_equals = true, default_missing_value = "HEAD")]
    worktree: Option<String>,
    /// With --worktree: `git fetch origin` first and branch from origin/BASE_REF.
    #[arg(long, requires = "worktree")]
    from_origin: bool,
}

impl Tree {
    fn spec(&self) -> Option<Value> {
        self.worktree
            .as_ref()
            .map(|b| json!({"base": b, "from_origin": self.from_origin}))
    }
}

/// One of these says when (none on `edit`: the schedule stays).
#[derive(Args)]
pub struct When {
    /// Every day (or on --days) at HH:MM, in --tz (default: `routine_tz` of ripd's config, else
    /// the local time of the host of ripd).
    #[arg(long, value_name = "HH:MM", group = "when")]
    at: Option<String>,
    /// With --at: the time zone, an IANA name such as Europe/Warsaw.
    #[arg(long, requires = "at")]
    tz: Option<String>,
    /// With --at: weekdays, as 0-6 (0 = Sunday) or sun,mon,... separated by commas.
    #[arg(long, requires = "at", value_delimiter = ',')]
    days: Vec<String>,
    /// Every 90s, 30m, 6h or 1d (at least 60s).
    #[arg(long, value_name = "SPAN", group = "when")]
    every: Option<String>,
    /// Once, at an ISO time with offset: 2026-12-24T09:00:00+01:00.
    #[arg(long, value_name = "ISO", group = "when")]
    once: Option<String>,
    /// On `POST /hook/<id>` to the --ws listener of ripd (the token is the Bearer token).
    #[arg(long, group = "when")]
    webhook: bool,
    /// With --webhook: 'body.request_id startsWith x-' (ops: equals, notEquals, startsWith, in
    /// a|b|c, exists); repeatable, all must match.
    #[arg(long, requires = "webhook")]
    filter: Vec<String>,
    /// With --webhook: ignore a request whose key was seen: '{{body.request_id}}'.
    #[arg(long, requires = "webhook")]
    dedupe: Option<String>,
}

impl When {
    fn schedule(&self) -> Result<Option<Schedule>> {
        Ok(if let Some(at) = &self.at {
            if parse_hhmm(at).is_none() {
                bail!("--at expects HH:MM");
            }
            let days = self
                .days
                .iter()
                .map(|d| weekday(d))
                .collect::<Result<Vec<_>>>()?;
            Some(Schedule::FixedTime {
                time_of_day: at.clone(),
                weekdays: (!days.is_empty()).then_some(days),
                tz: self.tz.clone(),
            })
        } else if let Some(every) = &self.every {
            Some(Schedule::Interval {
                seconds: span(every)?,
            })
        } else if let Some(at) = &self.once {
            Some(Schedule::Once { at: at.clone() })
        } else if self.webhook {
            Some(Schedule::Webhook {
                filters: self
                    .filter
                    .iter()
                    .map(|f| filter(f))
                    .collect::<Result<_>>()?,
                dedupe: self.dedupe.clone(),
                dedupe_ttl: None,
            })
        } else {
            None
        })
    }
}

fn weekday(s: &str) -> Result<u8> {
    let names = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    match s.trim().to_lowercase().as_str() {
        d if d.len() == 1 && d.as_bytes()[0] >= b'0' && d.as_bytes()[0] <= b'6' => {
            Ok(d.as_bytes()[0] - b'0')
        }
        d => names
            .iter()
            .position(|n| d.starts_with(n))
            .map(|i| i as u8)
            .ok_or_else(|| anyhow::anyhow!("unknown weekday '{s}'")),
    }
}

fn span(s: &str) -> Result<u64> {
    let unit = s.chars().last().unwrap_or(' ');
    let n: u64 = s[..s.len().saturating_sub(1)]
        .parse()
        .map_err(|_| anyhow::anyhow!("--every expects 90s, 30m, 6h or 1d"))?;
    Ok(n * match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => bail!("--every expects 90s, 30m, 6h or 1d"),
    })
}

fn filter(s: &str) -> Result<Filter> {
    let mut p = s.splitn(3, ' ');
    let (Some(path), Some(op)) = (p.next(), p.next()) else {
        bail!("a filter is 'PATH OP VALUE', e.g. 'body.request_id startsWith x-'");
    };
    let op: FilterOp = serde_json::from_value(json!(op))
        .map_err(|_| anyhow::anyhow!("unknown filter op '{op}'"))?;
    let value = match (op, p.next()) {
        (FilterOp::Exists, _) => Value::Null,
        (FilterOp::In, Some(v)) => json!(v.split('|').collect::<Vec<_>>()),
        (_, Some(v)) => json!(v),
        (_, None) => bail!("filter '{s}' needs a value"),
    };
    Ok(Filter {
        path: path.into(),
        op,
        value,
    })
}

/// The routine an id (or a unique prefix of one) names.
fn resolve(c: &mut Conn, id: &str) -> Result<String> {
    let all: Vec<Routine> = serde_json::from_value(c.call("routine.list", json!({}))?)?;
    let hits: Vec<_> = all.iter().filter(|r| r.id.starts_with(id)).collect();
    match &hits[..] {
        [one] => Ok(one.id.clone()),
        [] => bail!("no routine matches '{id}' (see `rip routine ls`)"),
        _ => match hits.iter().find(|r| r.id == id) {
            Some(r) => Ok(r.id.clone()),
            None => bail!("'{id}' matches several routines"),
        },
    }
}

fn describe(r: &Routine) -> String {
    match &r.schedule {
        Schedule::FixedTime {
            time_of_day,
            weekdays,
            ..
        } => {
            let days = weekdays.as_ref().map_or(String::new(), |d| {
                format!(
                    " {}",
                    d.iter()
                        .map(|d| ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"][*d as usize % 7])
                        .collect::<Vec<_>>()
                        .join(",")
                )
            });
            format!("at {time_of_day}{days}")
        }
        Schedule::Interval { seconds } => format!("every {seconds}s"),
        Schedule::Once { at } => format!("once {at}"),
        Schedule::Webhook { .. } => format!("POST /hook/{}", r.id),
    }
}

/// Where a webhook's token is: `POST /hook/<id>` takes the webhook token, not the master one.
fn hook_hint(rs: &[Routine]) {
    if rs
        .iter()
        .any(|r| matches!(r.schedule, Schedule::Webhook { .. }))
    {
        println!("webhook auth: `rip token --hook` (Authorization: Bearer <token>, or ?token=)");
    }
}

/// `2026-12-07 07:45` in the local time of this machine, `-` for none.
fn local(t: Option<i64>) -> String {
    let Some(t) = t else { return "-".into() };
    let t = t as libc::time_t;
    // SAFETY: `localtime_r` only writes into the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return "-".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// The next run as ripd computed it, in the zone of the routine (`2026-12-07 08:00 +01:00
/// [Europe/Warsaw]`), then in this machine's time when that differs.
fn next(r: &Routine) -> String {
    let here = local(r.next_run_at);
    match (&r.next_in_tz, &r.tz) {
        (Some(t), Some(z)) if z != "local" && !t.starts_with(&here) => {
            format!("{t} [{z}] (here {here})")
        }
        (Some(t), Some(z)) if z != "local" => format!("{t} [{z}]"),
        _ => here,
    }
}

/// One routine of `rip routine ls`.
fn ls_line(r: &Routine) -> String {
    format!(
        "{:<8} {:<3} {:<28} {:<20} next {}  last {} {}  runs {}  {}{}",
        r.id,
        if r.enabled { "on" } else { "off" },
        r.title.chars().take(28).collect::<String>(),
        describe(r),
        next(r),
        local(r.last_run_at),
        r.last_status.as_deref().unwrap_or(""),
        r.run_count,
        r.cwd,
        r.worktree.as_ref().map_or(String::new(), |w| format!(
            "  worktree {}{}",
            w.base,
            if w.from_origin { " (from origin)" } else { "" }
        ))
    )
}

/// `rip routine ls --all-hosts`: the routines of this machine and every saved host (each lives
/// and fires on its own ripd), host first; a host that does not answer is shown as offline.
fn ls_all(json: bool) -> Result<()> {
    let mut rows: Vec<(String, Routine)> = Vec::new();
    let mut offline: Vec<(String, String)> = Vec::new();
    let targets = crate::conn::all_targets()?;
    for (t, r) in crate::conn::on_each(&targets, true, |c| {
        Ok(serde_json::from_value::<Vec<Routine>>(
            c.call("routine.list", json!({}))?,
        )?)
    }) {
        match r {
            Ok(list) => rows.extend(list.into_iter().map(|r| (t.label(), r))),
            Err(e) => offline.push((t.label(), format!("{e:#}"))),
        }
    }
    if json {
        let out: Vec<Value> = rows
            .iter()
            .map(|(h, r)| {
                let mut v = serde_json::to_value(r)?;
                v["host"] = json!(h);
                Ok(v)
            })
            .collect::<Result<_>>()?;
        for (h, why) in &offline {
            eprintln!("host {h}: offline ({why})");
        }
        println!("{}", serde_json::to_string(&out)?);
        return Ok(());
    }
    let w = rows
        .iter()
        .map(|(h, _)| h.len())
        .chain(offline.iter().map(|(h, _)| h.len()))
        .max()
        .unwrap_or(0);
    for (h, r) in &rows {
        println!("{h:<w$}  {}", ls_line(r));
    }
    for (h, why) in &offline {
        println!("{h:<w$}  offline  ({why})");
    }
    let all: Vec<Routine> = rows.into_iter().map(|(_, r)| r).collect();
    hook_hint(&all);
    Ok(())
}

pub fn run(cmd: RoutineCmd) -> Result<()> {
    if let RoutineCmd::Ls {
        json,
        all_hosts: true,
    } = cmd
    {
        return ls_all(json);
    }
    let mut c = Conn::open()?;
    match cmd {
        RoutineCmd::Add {
            title,
            cwd,
            provider,
            model,
            permission_mode,
            when,
            tree,
            keep,
            disabled,
            prompt,
        } => {
            let Some(schedule) = when.schedule()? else {
                bail!("when? one of --at, --every, --once, --webhook");
            };
            let thread = keep.as_deref().map(|t| c.resolve(t)).transpose()?;
            let r: Routine = serde_json::from_value(c.call(
                "routine.add",
                json!({"title": title, "prompt": prompt, "cwd": crate::conn::host_path(&cwd)?, "provider": provider.name(),
                    "model": model, "permission_mode": permission_mode, "schedule": schedule,
                    "worktree": tree.spec(),
                    "thread_mode": if thread.is_some() { ThreadMode::Continue } else { ThreadMode::FreshSession },
                    "thread": thread, "enabled": !disabled}),
            )?)?;
            println!("{}  {}  next {}", r.id, describe(&r), next(&r));
            hook_hint(std::slice::from_ref(&r));
        }
        RoutineCmd::Ls { json, .. } => {
            let all: Vec<Routine> = serde_json::from_value(c.call("routine.list", json!({}))?)?;
            if json {
                println!("{}", serde_json::to_string(&all)?);
            }
            for r in all.iter().filter(|_| !json) {
                println!("{}", ls_line(r));
            }
            if !json {
                hook_hint(&all);
            }
        }
        RoutineCmd::Rm { id } => {
            let id = resolve(&mut c, &id)?;
            c.call("routine.remove", json!({"id": id}))?;
        }
        RoutineCmd::Enable { id } => set_enabled(&mut c, &id, true)?,
        RoutineCmd::Disable { id } => set_enabled(&mut c, &id, false)?,
        RoutineCmd::RunNow { id } => {
            let id = resolve(&mut c, &id)?;
            let out = c.call("routine.run", json!({"id": id}))?;
            match out["thread"].as_str() {
                Some(t) => println!("{t}"),
                None => eprintln!("already ran"),
            }
        }
        RoutineCmd::Edit {
            id,
            title,
            prompt,
            cwd,
            provider,
            model,
            permission_mode,
            when,
            tree,
        } => {
            let id = resolve(&mut c, &id)?;
            let r: Routine = serde_json::from_value(c.call(
                "routine.edit",
                json!({"id": id, "title": title, "prompt": prompt, "cwd": cwd.map(|p| crate::conn::host_path(&p)).transpose()?,
                    "provider": provider.map(|p| p.name()), "model": model, "permission_mode": permission_mode,
                    "schedule": when.schedule()?, "worktree": tree.spec()}),
            )?)?;
            println!("{}  {}  next {}", r.id, describe(&r), next(&r));
        }
        RoutineCmd::ImportT3 { path, tz } => {
            let out = c.call("routine.import_t3", json!({"path": path, "tz": tz}))?;
            for r in out["imported"].as_array().into_iter().flatten() {
                println!(
                    "{}  {}  (off)",
                    r["id"].as_str().unwrap_or(""),
                    r["title"].as_str().unwrap_or("")
                );
            }
            for n in out["notes"].as_array().into_iter().flatten() {
                eprintln!("note: {}", n.as_str().unwrap_or(""));
            }
            eprintln!(
                "imported {}, skipped {}; they are off: `rip routine enable <id>` once T3 stops running them",
                out["imported"].as_array().map_or(0, Vec::len),
                out["skipped"]
            );
        }
    }
    Ok(())
}

fn set_enabled(c: &mut Conn, id: &str, enabled: bool) -> Result<()> {
    let id = resolve(c, id)?;
    let r: Routine =
        serde_json::from_value(c.call("routine.enable", json!({"id": id, "enabled": enabled}))?)?;
    if enabled {
        println!("{}  next {}", r.id, next(&r));
    }
    Ok(())
}

impl Agent {
    fn name(&self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Grok => "grok",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct T {
        #[command(flatten)]
        tree: Tree,
        prompt: Option<String>,
    }

    fn spec(args: &[&str]) -> (Option<Value>, Option<String>) {
        let t = T::try_parse_from([&["t"], args].concat()).unwrap();
        (t.tree.spec(), t.prompt)
    }

    #[test]
    fn worktree_takes_its_base_only_after_an_equals_sign() {
        assert_eq!(spec(&[]), (None, None));
        // A bare flag is HEAD, and the prompt after it stays the prompt.
        assert_eq!(
            spec(&["--worktree", "do it"]),
            (
                Some(json!({"base": "HEAD", "from_origin": false})),
                Some("do it".into())
            )
        );
        assert_eq!(
            spec(&["--worktree=main", "--from-origin"]).0,
            Some(json!({"base": "main", "from_origin": true}))
        );
        // Empty clears (the daemon reads an empty base as none).
        assert_eq!(
            spec(&["--worktree="]).0,
            Some(json!({"base": "", "from_origin": false}))
        );
        assert!(T::try_parse_from(["t", "--from-origin"]).is_err());
    }
}
