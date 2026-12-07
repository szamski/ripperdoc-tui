//! Orchestrate bookkeeping on SQLite, a port of poteto-mode's `orch` store (store.ts): same
//! validations, state transitions and wording. SQLite is the source of truth; `export` writes the
//! plain TSV/JSON files `orch` keeps, for postmortems. Every call runs under the hub's single db
//! lock, so `orch`'s store lock has no counterpart here (`--force` is accepted and does nothing).

use anyhow::Result;
use rip_proto::orch::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{fmt, path::Path};

#[derive(Debug)]
pub enum OrchError {
    /// Exit code 1 in `orch`.
    User(String),
    /// A read or write on a program that was never `init`ed.
    NotInit(String),
    /// Exit code 2 in `orch`.
    NotFound(String),
}

impl fmt::Display for OrchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User(m) | Self::NotFound(m) => f.write_str(m),
            Self::NotInit(p) => write!(f, "program {p} is not initialized; run orch init"),
        }
    }
}

impl std::error::Error for OrchError {}

pub fn user(m: impl Into<String>) -> anyhow::Error {
    OrchError::User(m.into()).into()
}

fn not_found(m: String) -> anyhow::Error {
    OrchError::NotFound(m).into()
}

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS programs (slug TEXT PRIMARY KEY, coordinator TEXT, summary TEXT);
CREATE TABLE IF NOT EXISTS units (
    program TEXT NOT NULL, id TEXT NOT NULL, track TEXT NOT NULL, state TEXT NOT NULL,
    branch TEXT NOT NULL DEFAULT '', pr TEXT NOT NULL DEFAULT '', sha TEXT NOT NULL DEFAULT '',
    brief TEXT NOT NULL DEFAULT '', thread TEXT, PRIMARY KEY (program, id)
);
CREATE TABLE IF NOT EXISTS ledger (
    program TEXT NOT NULL, pr TEXT NOT NULL, sha TEXT NOT NULL, verdict TEXT NOT NULL,
    evidence TEXT NOT NULL, verifier TEXT NOT NULL, ts TEXT NOT NULL, PRIMARY KEY (program, pr, sha)
);
CREATE TABLE IF NOT EXISTS inbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT, program TEXT NOT NULL, ts TEXT NOT NULL,
    agent TEXT NOT NULL, unit TEXT NOT NULL, status TEXT NOT NULL, report TEXT NOT NULL,
    text TEXT, dedupe TEXT UNIQUE, announced INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS gates (
    program TEXT NOT NULL, id TEXT NOT NULL, open INTEGER NOT NULL, question TEXT NOT NULL,
    options TEXT NOT NULL, default_answer TEXT NOT NULL, answer TEXT, PRIMARY KEY (program, id)
);
CREATE TABLE IF NOT EXISTS frontier (program TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS standing (
    program TEXT NOT NULL, number INTEGER NOT NULL, line TEXT NOT NULL, PRIMARY KEY (program, number)
);
";

pub fn now_iso() -> String {
    iso_ms(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64),
    )
}

// ---- validation (store.ts: requiredCell / requiredLine / positiveInteger) ----------------

fn cell(v: &str, label: &str) -> Result<String> {
    let c = v.replace(['\t', '\n', '\r'], " ");
    if c.trim().is_empty() {
        return Err(user(format!("{label} must not be empty")));
    }
    Ok(c)
}

fn line(v: &str, label: &str) -> Result<String> {
    let c = v.replace(['\n', '\r'], " ").trim().to_string();
    if c.is_empty() {
        return Err(user(format!("{label} must not be empty")));
    }
    Ok(c)
}

fn positive(n: u64, label: &str) -> Result<u64> {
    if n < 1 {
        return Err(user(format!("{label} must be a positive integer")));
    }
    Ok(n)
}

fn opt_cell(v: &Option<String>, label: &str) -> Result<Option<String>> {
    v.as_deref().map(|v| cell(v, label)).transpose()
}

pub fn need(db: &Connection, program: &str) -> Result<()> {
    let found: Option<i64> = db
        .query_row("SELECT 1 FROM programs WHERE slug = ?1", [program], |r| {
            r.get(0)
        })
        .optional()?;
    found
        .map(|_| ())
        .ok_or_else(|| OrchError::NotInit(program.into()).into())
}

// ---- readers ---------------------------------------------------------------------------

fn conv(i: usize, msg: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, msg.into())
}

const UNIT_COLS: &str = "id, track, state, branch, pr, sha, brief";

fn unit_row(r: &rusqlite::Row) -> rusqlite::Result<Unit> {
    Ok(Unit {
        id: r.get(0)?,
        track: r.get(1)?,
        state: r.get::<_, String>(2)?.as_str().into(),
        branch: r.get(3)?,
        pr: r.get(4)?,
        sha: r.get(5)?,
        brief: r.get(6)?,
    })
}

pub fn units(db: &Connection, program: &str) -> Result<Vec<Unit>> {
    let mut st = db.prepare(&format!(
        "SELECT {UNIT_COLS} FROM units WHERE program = ?1 ORDER BY rowid"
    ))?;
    Ok(st
        .query_map([program], unit_row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn ledger_row(r: &rusqlite::Row) -> rusqlite::Result<LedgerEntry> {
    Ok(LedgerEntry {
        pr: r.get(0)?,
        sha: r.get(1)?,
        verdict: r
            .get::<_, String>(2)?
            .parse()
            .map_err(|e: String| conv(2, e))?,
        evidence: r.get(3)?,
        verifier: r.get(4)?,
        ts: r.get(5)?,
    })
}

const LEDGER_COLS: &str = "pr, sha, verdict, evidence, verifier, ts";

fn ledger(db: &Connection, program: &str) -> Result<Vec<LedgerEntry>> {
    let mut st = db.prepare(&format!(
        "SELECT {LEDGER_COLS} FROM ledger WHERE program = ?1 ORDER BY rowid"
    ))?;
    Ok(st
        .query_map([program], ledger_row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn gates(db: &Connection, program: &str) -> Result<Vec<Gate>> {
    let mut st = db.prepare("SELECT id, open, question, options, default_answer, answer FROM gates WHERE program = ?1 ORDER BY rowid")?;
    let rows = st.query_map([program], |r| {
        let (id, question, options, default_answer) = (r.get(0)?, r.get(2)?, r.get(3)?, r.get(4)?);
        Ok(if r.get::<_, i64>(1)? == 1 {
            Gate::Open {
                id,
                question,
                options,
                default_answer,
            }
        } else {
            Gate::Resolved {
                id,
                question,
                options,
                default_answer,
                answer: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            }
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn frontier(db: &Connection, program: &str) -> Result<Frontier> {
    let data: String = db.query_row(
        "SELECT data FROM frontier WHERE program = ?1",
        [program],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&data)?)
}

pub fn standing(db: &Connection, program: &str) -> Result<Vec<StandingLine>> {
    let mut st =
        db.prepare("SELECT number, line FROM standing WHERE program = ?1 ORDER BY number")?;
    let rows = st.query_map([program], |r| {
        Ok(StandingLine {
            number: r.get::<_, i64>(0)? as u64,
            line: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn inbox_rows(db: &Connection, program: &str) -> Result<Vec<(i64, InboxRow)>> {
    let mut st = db.prepare("SELECT id, ts, agent, unit, status, report, text FROM inbox WHERE program = ?1 ORDER BY id")?;
    let rows = st.query_map([program], |r| {
        Ok((
            r.get(0)?,
            InboxRow {
                pointer: InboxPointer {
                    ts: r.get(1)?,
                    agent: r.get(2)?,
                    unit: r.get(3)?,
                    status: r.get::<_, String>(4)?.as_str().into(),
                    report: r.get(5)?,
                },
                text: r.get(6)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn counts<'a>(values: impl Iterator<Item = &'a str>) -> Counts {
    let mut c = Counts::new();
    for v in values {
        *c.entry(v.into()).or_default() += 1;
    }
    c
}

fn summarize(u: &[Unit], l: &[LedgerEntry], f: &Frontier, g: &[Gate]) -> StatusSummary {
    let mut open_gate_ids: Vec<String> = g
        .iter()
        .filter(|g| matches!(g, Gate::Open { .. }))
        .map(|g| g.id().to_string())
        .collect();
    open_gate_ids.sort();
    StatusSummary {
        unit_states: counts(u.iter().map(|u| u.state.as_str())),
        ledger_verdicts: counts(l.iter().map(|l| l.verdict.as_str())),
        frontier_generation: f.generation,
        open_gate_ids,
    }
}

fn changed(before: Option<&StatusSummary>, after: &StatusSummary) -> String {
    let Some(before) = before else {
        return "first render".into();
    };
    let mut out = vec![];
    for (label, old, new) in [
        ("units", &before.unit_states, &after.unit_states),
        ("ledger", &before.ledger_verdicts, &after.ledger_verdicts),
    ] {
        let names: std::collections::BTreeSet<_> = old.keys().chain(new.keys()).collect();
        for name in names {
            let (o, n) = (old.get(name).unwrap_or(&0), new.get(name).unwrap_or(&0));
            if o != n {
                out.push(format!("{label} {name} {o}->{n}"));
            }
        }
    }
    if before.frontier_generation != after.frontier_generation {
        out.push(format!(
            "frontier generation {}->{}",
            before.frontier_generation, after.frontier_generation
        ));
    }
    if before.open_gate_ids != after.open_gate_ids {
        out.push(format!(
            "open gates {}->{}",
            before.open_gate_ids.len(),
            after.open_gate_ids.len()
        ));
    }
    if out.is_empty() {
        "no derived changes".into()
    } else {
        out.join("; ")
    }
}

// ---- writers used by ops and by the hub --------------------------------------------------

/// Insert a unit; the caller has validated the cells.
pub fn unit_insert(
    db: &Connection,
    program: &str,
    (id, track, state, brief): (&str, &str, &str, &str),
    thread: Option<&str>,
) -> Result<Unit> {
    if db
        .query_row(
            "SELECT 1 FROM units WHERE program = ?1 AND id = ?2",
            [program, id],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
    {
        return Err(user(format!("unit {id} already exists")));
    }
    db.execute(
        "INSERT INTO units (program, id, track, state, brief, thread) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![program, id, track, state, brief, thread],
    )?;
    Ok(Unit {
        id: id.into(),
        track: track.into(),
        state: state.into(),
        branch: String::new(),
        pr: String::new(),
        sha: String::new(),
        brief: brief.into(),
    })
}

/// `dedupe` makes a push idempotent (ripd uses worker thread + the seq of the event that ended
/// the turn); `None` is a hand push. Returns `None` when the entry already exists.
pub fn inbox_insert(
    db: &Connection,
    program: &str,
    p: (&str, &str, &str, &str),
    text: Option<&str>,
    dedupe: Option<&str>,
) -> Result<Option<InboxPushed>> {
    let (agent, unit, status, report) = p;
    let ts = now_iso();
    let n = db.execute(
        "INSERT OR IGNORE INTO inbox (program, ts, agent, unit, status, report, text, dedupe) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![program, ts, agent, unit, status, report, text, dedupe],
    )?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(InboxPushed {
        pointer: InboxPointer {
            ts: ts.clone(),
            agent: agent.into(),
            unit: unit.into(),
            status: status.into(),
            report: report.into(),
        },
        filename: format!(
            "{}-ripd-{}.tsv",
            ts.replace([':', '.'], "-"),
            db.last_insert_rowid()
        ),
    }))
}

/// The program name, as a directory name of ripd's `reports/` and `briefs/` (see
/// `rip_proto::orch::valid_program_name`); every way of naming a new program goes through here.
pub fn slug(v: &str) -> Result<String> {
    let v = line(v, "program")?;
    if !rip_proto::orch::valid_program_name(&v) {
        return Err(user(format!(
            "program name {v:?} is not allowed: use 1-64 letters, digits, - _ . (no leading dot, no slashes)"
        )));
    }
    Ok(v)
}

pub fn track(t: Option<String>) -> Result<String> {
    cell(t.as_deref().unwrap_or("main"), "track")
}

/// The unit id a delegation asked for, or the next free `u<N>`.
pub fn unit_id(db: &Connection, program: &str, id: Option<String>) -> Result<String> {
    if let Some(id) = id {
        return cell(&id, "unit id");
    }
    let existing = units(db, program)?;
    Ok((existing.len() + 1..)
        .map(|n| format!("u{n}"))
        .find(|id| existing.iter().all(|u| &u.id != id))
        .unwrap())
}

fn to<T: serde::Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

/// Run one op against `program`. `Delegate` spawns a thread and is handled by the hub.
pub fn run(db: &Connection, program: &str, op: Op) -> Result<Value> {
    if matches!(op, Op::Init) {
        let tx = db.unchecked_transaction()?;
        db.execute(
            "INSERT OR IGNORE INTO programs (slug) VALUES (?1)",
            [program],
        )?;
        db.execute(
            "INSERT OR IGNORE INTO frontier (program, data) VALUES (?1, ?2)",
            params![
                program,
                serde_json::to_string(&Frontier {
                    generation: 0,
                    prs: vec![],
                    lowest_unmerged: None
                })?
            ],
        )?;
        tx.commit()?;
        return Ok(json!({}));
    }
    need(db, program)?;
    match op {
        Op::Init | Op::Delegate(_) => unreachable!(),
        Op::UnitAdd { id, track, brief } => {
            let (id, track) = (cell(&id, "unit id")?, cell(&track, "track")?);
            let brief = opt_cell(&brief, "brief")?.unwrap_or_default();
            to(unit_insert(
                db,
                program,
                (&id, &track, "pending", &brief),
                None,
            )?)
        }
        Op::UnitSet {
            id,
            state,
            branch,
            pr,
            sha,
        } => {
            let id = cell(&id, "unit id")?;
            let state = cell(&state, "state")?;
            let old = units(db, program)?
                .into_iter()
                .find(|u| u.id == id)
                .ok_or_else(|| not_found(format!("unit {id} not found")))?;
            let branch = opt_cell(&branch, "branch")?.unwrap_or(old.branch);
            let pr = match pr {
                Some(n) => positive(n, "PR")?.to_string(),
                None => old.pr,
            };
            let sha = opt_cell(&sha, "SHA")?.unwrap_or(old.sha);
            db.execute(
                "UPDATE units SET state = ?3, branch = ?4, pr = ?5, sha = ?6 WHERE program = ?1 AND id = ?2",
                params![program, id, state, branch, pr, sha],
            )?;
            to(Unit {
                id,
                track: old.track,
                state: state.as_str().into(),
                branch,
                pr,
                sha,
                brief: old.brief,
            })
        }
        Op::UnitGet { id } => {
            let id = cell(&id, "unit id")?;
            to(units(db, program)?
                .into_iter()
                .find(|u| u.id == id)
                .ok_or_else(|| not_found(format!("unit {id} not found")))?)
        }
        Op::UnitList { state, track } => {
            let state = opt_cell(&state, "state")?;
            let track = opt_cell(&track, "track")?;
            to(units(db, program)?
                .into_iter()
                .filter(|u| {
                    state.as_deref().is_none_or(|s| u.state.as_str() == s)
                        && track.as_deref().is_none_or(|t| u.track == t)
                })
                .collect::<Vec<_>>())
        }
        Op::UnitCounts => {
            let u = units(db, program)?;
            to(counts(u.iter().map(|u| u.state.as_str())))
        }
        Op::LedgerRecord {
            pr,
            sha,
            verdict,
            evidence,
            verifier,
        } => {
            let pr = positive(pr, "PR")?.to_string();
            let sha = cell(&sha, "SHA")?;
            let evidence = cell(&evidence, "evidence")?;
            let verifier = opt_cell(&verifier, "verifier")?.unwrap_or_default();
            let ts = now_iso();
            db.execute(
                "INSERT INTO ledger (program, pr, sha, verdict, evidence, verifier, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (program, pr, sha) DO UPDATE SET verdict = excluded.verdict, evidence = excluded.evidence, verifier = excluded.verifier, ts = excluded.ts",
                params![program, pr, sha, verdict.as_str(), evidence, verifier, ts],
            )?;
            to(LedgerEntry {
                pr,
                sha,
                verdict,
                evidence,
                verifier,
                ts,
            })
        }
        Op::LedgerCheck { pr, sha } => {
            let pr = positive(pr, "PR")?.to_string();
            let sha = cell(&sha, "SHA")?;
            let row = db
                .query_row(
                    &format!("SELECT {LEDGER_COLS} FROM ledger WHERE program = ?1 AND pr = ?2 AND sha = ?3"),
                    params![program, pr, sha],
                    ledger_row,
                )
                .optional()?;
            to(match row {
                Some(e) => LedgerCheck::Entry(e),
                None => LedgerCheck::Missing(MissingVerdict {
                    pr,
                    sha,
                    verdict: "NOT-VERIFIED".into(),
                }),
            })
        }
        Op::LedgerSummary => {
            let l = ledger(db, program)?;
            to(counts(l.iter().map(|l| l.verdict.as_str())))
        }
        Op::InboxPush {
            agent,
            unit,
            status,
            report,
        } => {
            let (agent, unit, status) = (
                cell(&agent, "agent")?,
                cell(&unit, "unit")?,
                cell(&status, "status")?,
            );
            let report = opt_cell(&report, "report")?.unwrap_or_default();
            to(inbox_insert(
                db,
                program,
                (&agent, &unit, &status, &report),
                None,
                None,
            )?)
        }
        Op::InboxDrain { peek } => {
            let tx = db.unchecked_transaction()?;
            let rows = inbox_rows(db, program)?;
            if !peek {
                db.execute("DELETE FROM inbox WHERE program = ?1", [program])?;
            }
            tx.commit()?;
            to(rows.into_iter().map(|(_, r)| r).collect::<Vec<_>>())
        }
        Op::InboxCount => to(inbox_rows(db, program)?.len()),
        Op::GatePark {
            id,
            question,
            options,
            default_answer,
        } => {
            let id = line(&id, "gate id")?;
            let question = line(&question, "question")?;
            let options = line(&options, "options")?;
            let default_answer = line(&default_answer, "default")?;
            db.execute(
                "INSERT INTO gates (program, id, open, question, options, default_answer) VALUES (?1, ?2, 1, ?3, ?4, ?5)
                 ON CONFLICT (program, id) DO UPDATE SET open = 1, question = excluded.question, options = excluded.options, default_answer = excluded.default_answer, answer = NULL",
                params![program, id, question, options, default_answer],
            )?;
            to(Gate::Open {
                id,
                question,
                options,
                default_answer,
            })
        }
        Op::GateList => to(gates(db, program)?
            .into_iter()
            .filter(|g| matches!(g, Gate::Open { .. }))
            .collect::<Vec<_>>()),
        Op::GateResolve { id, answer } => {
            let id = line(&id, "gate id")?;
            let old = gates(db, program)?
                .into_iter()
                .find(|g| g.id() == id)
                .ok_or_else(|| not_found(format!("gate {id} not found")))?;
            let answer = line(&answer, "answer")?;
            db.execute(
                "UPDATE gates SET open = 0, answer = ?3 WHERE program = ?1 AND id = ?2",
                params![program, id, answer],
            )?;
            let (Gate::Open {
                question,
                options,
                default_answer,
                ..
            }
            | Gate::Resolved {
                question,
                options,
                default_answer,
                ..
            }) = old;
            to(Gate::Resolved {
                id,
                question,
                options,
                default_answer,
                answer,
            })
        }
        Op::FrontierSet { prs } => {
            let value = Frontier {
                generation: frontier(db, program)?.generation + 1,
                lowest_unmerged: prs
                    .iter()
                    .find(|p| p.state == FrontierPrState::Open)
                    .map(|p| p.pr),
                prs,
            };
            db.execute(
                "UPDATE frontier SET data = ?2 WHERE program = ?1",
                params![program, serde_json::to_string(&value)?],
            )?;
            to(value)
        }
        Op::FrontierShow => to(frontier(db, program)?),
        Op::StandingShow => to(standing(db, program)?),
        Op::StandingAdd { line: l } => {
            let item = StandingLine {
                number: standing(db, program)?.len() as u64 + 1,
                line: line(&l, "standing order")?,
            };
            db.execute(
                "INSERT INTO standing (program, number, line) VALUES (?1, ?2, ?3)",
                params![program, item.number as i64, item.line],
            )?;
            to(item)
        }
        Op::Status => {
            let r = status_report(db, program)?;
            db.execute(
                "UPDATE programs SET summary = ?2 WHERE slug = ?1",
                params![program, serde_json::to_string(&r.summary)?],
            )?;
            to(r)
        }
        Op::Export { dir } => {
            export(db, program, Path::new(&dir))?;
            to(json!({}))
        }
    }
}

fn status_report(db: &Connection, program: &str) -> Result<StatusReport> {
    let (units, ledger, frontier, gates) = (
        units(db, program)?,
        ledger(db, program)?,
        frontier(db, program)?,
        gates(db, program)?,
    );
    let summary = summarize(&units, &ledger, &frontier, &gates);
    let before: Option<String> = db.query_row(
        "SELECT summary FROM programs WHERE slug = ?1",
        [program],
        |r| r.get(0),
    )?;
    let before: Option<StatusSummary> = before.and_then(|s| serde_json::from_str(&s).ok());
    Ok(StatusReport {
        changed: changed(before.as_ref(), &summary),
        units,
        ledger,
        frontier,
        gates,
        summary,
    })
}

// ---- export: the plain files `orch` keeps ---------------------------------------------------

/// A spreadsheet reads a leading = + - or @ as a formula, so such a cell gets one more '.
fn clean_cell(v: &str) -> String {
    let c = v.replace(['\t', '\n', '\r'], " ");
    if c.starts_with(['\'', '=', '+', '-', '@']) {
        format!("'{c}")
    } else {
        c
    }
}

fn tsv(header: &str, rows: &[Vec<String>]) -> String {
    let body: Vec<String> = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| clean_cell(c))
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect();
    format!(
        "{header}\n{}{}",
        body.join("\n"),
        if body.is_empty() { "" } else { "\n" }
    )
}

fn md(v: &str) -> String {
    v.replace(['\t', '\n', '\r'], " ")
        .replace('\\', "\\\\")
        .replace('|', "\\|")
}

fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return "(none)".into();
    }
    let mut out = vec![
        format!("| {} |", headers.join(" | ")),
        format!("| {} |", vec!["---"; headers.len()].join(" | ")),
    ];
    out.extend(rows.iter().map(|r| {
        format!(
            "| {} |",
            r.iter().map(|c| md(c)).collect::<Vec<_>>().join(" | ")
        )
    }));
    out.join("\n")
}

pub fn count_line(c: &Counts) -> String {
    if c.is_empty() {
        "none".into()
    } else {
        c.iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn unit_cells(u: &Unit) -> Vec<String> {
    [
        &u.id,
        &u.track,
        u.state.as_str(),
        &u.branch,
        &u.pr,
        &u.sha,
        &u.brief,
    ]
    .map(String::from)
    .to_vec()
}

fn ledger_cells(l: &LedgerEntry) -> Vec<String> {
    [
        &l.pr,
        &l.sha,
        l.verdict.as_str(),
        &l.evidence,
        &l.verifier,
        &l.ts,
    ]
    .map(String::from)
    .to_vec()
}

fn render_gates(rows: &[Gate]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let blocks: Vec<String> = rows
        .iter()
        .map(|g| match g {
            Gate::Open {
                id,
                question,
                options,
                default_answer,
            } => format!(
                "## {id}\n\n- Status: open\n- Question: {question}\n- Options: {options}\n- Default: {default_answer}"
            ),
            Gate::Resolved {
                id,
                question,
                options,
                default_answer,
                answer,
            } => format!(
                "## {id}\n\n- Status: resolved\n- Question: {question}\n- Options: {options}\n- Default: {default_answer}\n- Answer: {answer}"
            ),
        })
        .collect();
    format!("# Gates\n\n{}\n", blocks.join("\n\n"))
}

fn status_markdown(r: &StatusReport) -> Result<String> {
    let f = &r.frontier;
    let gate_rows: Vec<Vec<String>> = r
        .gates
        .iter()
        .map(|g| match g {
            Gate::Open {
                id,
                question,
                options,
                default_answer,
            } => vec![id, "open", question, options, default_answer, ""],
            Gate::Resolved {
                id,
                question,
                options,
                default_answer,
                answer,
            } => vec![id, "resolved", question, options, default_answer, answer],
        })
        .map(|r| r.into_iter().map(String::from).collect())
        .collect();
    Ok(format!(
        "# Orchestrate status\n\nGenerated: {}\n\n## Units\n\nStates: {}\n\n{}\n\n## Verification ledger\n\nVerdicts: {}\n\n{}\n\n## Frontier\n\nGeneration: {}\nLowest unmerged: {}\n\n{}\n\n## Gates\n\n{}\n\n<!-- orch-summary {} -->\n",
        now_iso(),
        count_line(&r.summary.unit_states),
        table(
            &["ID", "Track", "State", "Branch", "PR", "SHA", "Brief"],
            &r.units.iter().map(unit_cells).collect::<Vec<_>>()
        ),
        count_line(&r.summary.ledger_verdicts),
        table(
            &["PR", "SHA", "Verdict", "Evidence", "Verifier", "Timestamp"],
            &r.ledger.iter().map(ledger_cells).collect::<Vec<_>>()
        ),
        f.generation,
        f.lowest_unmerged.map_or("none".into(), |n| n.to_string()),
        table(
            &["Branch", "PR", "SHA", "State"],
            &f.prs
                .iter()
                .map(|p| vec![
                    p.branches.clone(),
                    p.pr.to_string(),
                    p.sha.clone(),
                    serde_json::to_value(p.state)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default()
                ])
                .collect::<Vec<_>>()
        ),
        table(
            &["ID", "Status", "Question", "Options", "Default", "Answer"],
            &gate_rows
        ),
        serde_json::to_string(&r.summary)?,
    ))
}

fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Write the store files of `orch` (units.tsv, ledger.tsv, inbox/*.tsv, gates.md, preferences.md,
/// frontier.json, status.md) into `dir`. Export only: nothing is ever read back.
pub fn export(db: &Connection, program: &str, dir: &Path) -> Result<()> {
    if !dir.is_absolute() {
        return Err(user("export directory must be an absolute path"));
    }
    let r = status_report(db, program)?;
    std::fs::create_dir_all(dir.join("inbox"))?;
    for e in std::fs::read_dir(dir.join("inbox"))?.flatten() {
        if e.path().extension().is_some_and(|x| x == "tsv") {
            std::fs::remove_file(e.path())?;
        }
    }
    write_atomic(
        &dir.join("units.tsv"),
        &tsv(
            "id\ttrack\tstate\tbranch\tpr\tsha\tbrief",
            &r.units.iter().map(unit_cells).collect::<Vec<_>>(),
        ),
    )?;
    write_atomic(
        &dir.join("ledger.tsv"),
        &tsv(
            "pr\tsha\tverdict\tevidence\tverifier\tts",
            &r.ledger.iter().map(ledger_cells).collect::<Vec<_>>(),
        ),
    )?;
    for (id, row) in inbox_rows(db, program)? {
        let p = &row.pointer;
        let name = format!("{}-ripd-{id}.tsv", p.ts.replace([':', '.'], "-"));
        let cells = [&p.ts, &p.agent, &p.unit, p.status.as_str(), &p.report];
        let row = cells.map(clean_cell).join("\t");
        write_atomic(&dir.join("inbox").join(name), &format!("{row}\n"))?;
    }
    write_atomic(&dir.join("gates.md"), &render_gates(&r.gates))?;
    let prefs: Vec<String> = standing(db, program)?
        .iter()
        .map(|s| format!("{}. {}\n", s.number, s.line))
        .collect();
    write_atomic(&dir.join("preferences.md"), &prefs.concat())?;
    let fr = if r.frontier.generation == 0 {
        "{}\n".to_string()
    } else {
        // The file keeps orch's own key order, which differs from `frontier show --json`.
        #[derive(serde::Serialize)]
        struct Pr<'a> {
            branches: &'a str,
            pr: u64,
            state: FrontierPrState,
            sha: &'a str,
        }
        let prs: Vec<_> = r
            .frontier
            .prs
            .iter()
            .map(|p| Pr {
                branches: &p.branches,
                pr: p.pr,
                state: p.state,
                sha: &p.sha,
            })
            .collect();
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct File<'a> {
            generation: u64,
            prs: Vec<Pr<'a>>,
            lowest_unmerged: Option<u64>,
        }
        let f = File {
            generation: r.frontier.generation,
            prs,
            lowest_unmerged: r.frontier.lowest_unmerged,
        };
        format!("{}\n", serde_json::to_string_pretty(&f)?)
    };
    write_atomic(&dir.join("frontier.json"), &fr)?;
    write_atomic(&dir.join("status.md"), &status_markdown(&r)?)?;
    Ok(())
}

fn numbered(standing: &[StandingLine]) -> String {
    if standing.is_empty() {
        return "(none)".into();
    }
    standing
        .iter()
        .map(|s| format!("{}. {}", s.number, s.line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The prompt a worker starts with: the brief in the playbook's shape, with the program's
/// standing orders pasted in, so a worker never needs the coordinator chat.
pub fn render_prompt(program: &str, unit: &str, b: &Brief, standing: &[StandingLine]) -> String {
    let mut out = format!(
        "You are a worker on unit \"{unit}\" of the orchestrate program \"{program}\". A coordinator wrote this brief; it cannot answer questions, so act on it as written and end with a final message in the REPORT shape.\n"
    );
    for (name, value) in b.fields() {
        out.push_str(&format!("\n{}\n{}\n", name.to_uppercase(), value.trim()));
    }
    out.push_str(&format!("\nSTANDING\n{}\n", numbered(standing)));
    out
}

/// First message of a coordinator thread, ahead of the user's own prompt. Only ever sent once:
/// later turns (wakes, resumes) continue the same conversation.
pub fn render_coordinator_prompt(program: &str, standing: &[StandingLine], task: &str) -> String {
    format!(
        "You are the coordinator of the orchestrate program \"{program}\", run by ripd. Your tools are mcp__ripd__* (delegate, inbox_drain, unit_set, ledger_record, ledger_check, gate_open, status, standing). Workers report on their own; ripd sends you a message when new inbox entries arrive. After every inbox_drain, set the state of each reported unit with unit_set, and when a unit has a PR and a SHA, record the verdict with ledger_record. Follow the standing orders; workers get them in their briefs too.\n\nSTANDING\n{}\n\nTASK\n{}\n",
        numbered(standing),
        task.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db
    }

    fn call(db: &Connection, op: Op) -> Result<Value> {
        run(db, "p", op)
    }

    /// The TUI shows what ripd writes into a thread as system lines, by how it begins.
    #[test]
    fn the_prompts_ripd_writes_are_system_messages_to_the_tui() {
        use rip_proto::orch::is_system_message;
        assert!(is_system_message(&render_coordinator_prompt(
            "p",
            &[],
            "task"
        )));
        assert!(is_system_message(&render_prompt(
            "p",
            "u",
            &Brief::default(),
            &[]
        )));
        assert!(!is_system_message("fix the build"));
    }

    #[test]
    fn units_keep_orch_semantics() {
        let db = db();
        assert!(
            call(&db, Op::UnitCounts)
                .unwrap_err()
                .to_string()
                .contains("not initialized")
        );
        call(&db, Op::Init).unwrap();
        let add = |id: &str| Op::UnitAdd {
            id: id.into(),
            track: "t".into(),
            brief: None,
        };
        call(&db, add("u1")).unwrap();
        assert_eq!(
            call(&db, add("u1")).unwrap_err().to_string(),
            "unit u1 already exists"
        );
        assert_eq!(
            call(&db, add(" ")).unwrap_err().to_string(),
            "unit id must not be empty"
        );
        let set = |id: &str, pr| Op::UnitSet {
            id: id.into(),
            state: "done".into(),
            branch: None,
            pr,
            sha: None,
        };
        assert!(matches!(
            call(&db, set("nope", None)).unwrap_err().downcast_ref(),
            Some(OrchError::NotFound(_))
        ));
        assert_eq!(
            call(&db, set("u1", Some(0))).unwrap_err().to_string(),
            "PR must be a positive integer"
        );
        let u: Unit = serde_json::from_value(call(&db, set("u1", Some(7))).unwrap()).unwrap();
        assert_eq!((u.state.as_str(), u.pr.as_str()), ("done", "7"));
    }

    #[test]
    fn ledger_is_keyed_by_pr_and_sha() {
        let db = db();
        call(&db, Op::Init).unwrap();
        let rec = |sha: &str, verdict| Op::LedgerRecord {
            pr: 5,
            sha: sha.into(),
            verdict,
            evidence: "e".into(),
            verifier: None,
        };
        call(&db, rec("aaa", Verdict::TypeCheckOnly)).unwrap();
        call(&db, rec("aaa", Verdict::UnitTestVerified)).unwrap();
        let check = |sha: &str| -> LedgerCheck {
            serde_json::from_value(
                call(
                    &db,
                    Op::LedgerCheck {
                        pr: 5,
                        sha: sha.into(),
                    },
                )
                .unwrap(),
            )
            .unwrap()
        };
        assert!(
            matches!(check("aaa"), LedgerCheck::Entry(e) if e.verdict == Verdict::UnitTestVerified)
        );
        // A new head SHA does not inherit the old verdict.
        assert!(matches!(check("bbb"), LedgerCheck::Missing(m) if m.verdict == "NOT-VERIFIED"));
        let c: Counts = serde_json::from_value(call(&db, Op::LedgerSummary).unwrap()).unwrap();
        assert_eq!(count_line(&c), "unit-test-verified=1");
    }

    #[test]
    fn program_names_are_single_path_components() {
        for bad in [
            "",
            "  ",
            ".",
            "..",
            "../x",
            "a/b",
            "a\\b",
            ".hidden",
            "a b",
            "é",
            &"x".repeat(65),
        ] {
            assert!(slug(bad).is_err(), "{bad:?}");
        }
        for ok in ["main", "p-1_2.x", &"x".repeat(64)] {
            assert_eq!(slug(ok).unwrap(), ok);
        }
    }

    #[test]
    fn inbox_push_is_idempotent_and_drain_empties() {
        let db = db();
        call(&db, Op::Init).unwrap();
        assert!(
            inbox_insert(&db, "p", ("w", "u1", "done", "r"), Some("t"), Some("k"))
                .unwrap()
                .is_some()
        );
        assert!(
            inbox_insert(&db, "p", ("w", "u1", "done", "r"), Some("t"), Some("k"))
                .unwrap()
                .is_none()
        );
        let peek = call(&db, Op::InboxDrain { peek: true }).unwrap();
        assert_eq!(peek.as_array().unwrap().len(), 1);
        assert_eq!(call(&db, Op::InboxCount).unwrap(), json!(1));
        assert_eq!(
            call(&db, Op::InboxDrain { peek: false })
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(call(&db, Op::InboxCount).unwrap(), json!(0));
    }

    #[test]
    fn status_reports_changes_between_renders() {
        let db = db();
        call(&db, Op::Init).unwrap();
        call(
            &db,
            Op::GatePark {
                id: "g".into(),
                question: "q".into(),
                options: "a,b".into(),
                default_answer: "a".into(),
            },
        )
        .unwrap();
        let st = |db: &Connection| -> StatusReport {
            serde_json::from_value(call(db, Op::Status).unwrap()).unwrap()
        };
        assert_eq!(st(&db).changed, "first render");
        assert_eq!(st(&db).changed, "no derived changes");
        call(
            &db,
            Op::GateResolve {
                id: "g".into(),
                answer: "b".into(),
            },
        )
        .unwrap();
        assert_eq!(st(&db).changed, "open gates 1->0");
    }
}
