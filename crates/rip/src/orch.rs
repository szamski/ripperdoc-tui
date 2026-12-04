//! `rip orch`: the `orch` CLI of poteto-mode (same commands, options, output and exit codes), backed
//! by ripd's SQLite instead of plain files. The program is named by the last component of
//! `--store`/`ORCH_STORE` (`~/.claude/orchestrate/<slug>`), so a playbook only swaps the command.
//! Output formatting lives here and is shared with the MCP tools.

use crate::conn::{Conn, RpcFail};
use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use rip_proto::orch::*;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::path::{Component, Path, PathBuf};

const DISPLAY_LIMIT: usize = 4;

#[derive(Args)]
pub struct OrchArgs {
    /// Store directory (or ORCH_STORE); its last component names the program.
    #[arg(long, global = true, env = "ORCH_STORE")]
    store: Option<String>,
    /// Print complete rows as JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Accepted for compatibility: ripd serializes all writes, so there is no lock to steal.
    #[arg(long, global = true)]
    force: bool,
    #[command(subcommand)]
    cmd: Option<OrchCmd>,
}

#[derive(Subcommand)]
enum OrchCmd {
    /// Initialize the program.
    Init,
    /// Manage work units.
    #[command(subcommand)]
    Unit(UnitCmd),
    /// Manage verification records.
    #[command(subcommand)]
    Ledger(LedgerCmd),
    /// Manage agent pointers.
    #[command(subcommand)]
    Inbox(InboxCmd),
    /// Manage decision gates.
    #[command(subcommand)]
    Gate(GateCmd),
    /// Manage the Graphite stack frontier.
    #[command(subcommand)]
    Frontier(FrontierCmd),
    /// Summarize units, ledger and gates.
    Status,
    /// Manage standing orders.
    #[command(subcommand)]
    Standing(StandingCmd),
    /// Write a program's store files (TSV/JSON, as `orch` keeps them) into a directory.
    Export { slug: String, dir: PathBuf },
    /// Start the coordinator thread of a program.
    Coordinator {
        slug: String,
        #[arg(long, value_enum, default_value = "claude")]
        provider: Prov,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// claude only: passed to `claude --permission-mode`.
        #[arg(long)]
        permission_mode: Option<String>,
        prompt: String,
    },
}

#[derive(Clone, ValueEnum)]
enum Prov {
    Claude,
    Grok,
}

#[derive(Subcommand)]
enum UnitCmd {
    Add {
        id: String,
        #[arg(long)]
        track: String,
        #[arg(long)]
        brief: Option<String>,
    },
    Set {
        id: String,
        #[arg(long)]
        state: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, value_parser = positive)]
        pr: Option<u64>,
        #[arg(long)]
        sha: Option<String>,
    },
    Get {
        id: String,
    },
    List {
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        track: Option<String>,
    },
    Counts,
}

#[derive(Subcommand)]
enum LedgerCmd {
    Record {
        #[arg(value_parser = positive)]
        pr: u64,
        sha: String,
        verdict: String,
        #[arg(long)]
        evidence: String,
        #[arg(long)]
        verifier: Option<String>,
    },
    Check {
        #[arg(value_parser = positive)]
        pr: u64,
        sha: String,
    },
    Summary,
}

#[derive(Subcommand)]
enum InboxCmd {
    Push {
        agent: String,
        unit: String,
        status: String,
        #[arg(long)]
        report: Option<String>,
    },
    Drain {
        /// Read without draining.
        #[arg(long)]
        peek: bool,
    },
    Count,
}

#[derive(Subcommand)]
enum GateCmd {
    Park {
        id: String,
        #[arg(long)]
        question: String,
        #[arg(long)]
        options: String,
        #[arg(long)]
        default: String,
    },
    List,
    Resolve {
        id: String,
        #[arg(long)]
        answer: String,
    },
}

#[derive(Subcommand)]
enum FrontierCmd {
    /// Discover the Graphite stack (`gt`) and set the frontier.
    Set {
        /// Repository directory (or ORCH_REPO).
        #[arg(long, env = "ORCH_REPO")]
        repo: Option<String>,
        /// Optional expected pull request order pin.
        #[arg(long, value_name = "n,...")]
        prs: Option<String>,
    },
    Show,
}

#[derive(Subcommand)]
enum StandingCmd {
    Show,
    Add { line: String },
}

fn positive(s: &str) -> std::result::Result<u64, String> {
    s.parse::<u64>()
        .ok()
        .filter(|n| !s.starts_with('0') && !s.starts_with('+') && (1..1 << 53).contains(n))
        .ok_or_else(|| "must be a positive integer".into())
}

// ---- failure -> exit code (orch: user 1, not found 2) ----------------------------------------

enum Fail {
    /// Exit 1 with the usage text.
    Usage(String),
    User(String),
    NotFound(String),
    /// Exit 2 with a normal stdout answer (`ledger check` on an unknown PR+SHA).
    Answer {
        compact: String,
        json: String,
    },
}

type R<T> = std::result::Result<T, Fail>;

fn user<E: std::fmt::Display>(e: E) -> Fail {
    Fail::User(format!("{e:#}"))
}

fn print(s: &str) {
    print!(
        "{}",
        if s.ends_with('\n') {
            s.into()
        } else {
            format!("{s}\n")
        }
    );
}

fn emit<T: serde::Serialize>(json: bool, value: &T, compact: impl FnOnce() -> String) -> R<()> {
    print(&if json {
        serde_json::to_string_pretty(value).map_err(user)?
    } else {
        compact()
    });
    Ok(())
}

pub fn exit_code(a: OrchArgs) -> i32 {
    let json = a.json;
    match exec(a) {
        Ok(()) => 0,
        Err(Fail::Usage(m)) => {
            eprintln!("error: {m}\nUsage: rip orch [--store <dir>] [--json] [--force] <command>");
            1
        }
        Err(Fail::User(m)) => {
            eprintln!("error: {m}");
            1
        }
        Err(Fail::NotFound(m)) => {
            eprintln!("error: {m}");
            2
        }
        Err(Fail::Answer { compact, json: j }) => {
            print(if json { &j } else { &compact });
            2
        }
    }
}

/// `path.resolve`: absolute and lexically normalized, symlinks untouched.
fn resolve(p: &str) -> PathBuf {
    let mut out = PathBuf::new();
    let abs = Path::new(p).is_absolute();
    let full = if abs {
        PathBuf::from(p)
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

// ---- RPC ---------------------------------------------------------------------------------------

pub struct Client {
    conn: Conn,
    program: Option<String>,
    thread: Option<String>,
}

impl Client {
    pub fn new(conn: Conn, program: Option<String>, thread: Option<String>) -> Self {
        Self {
            conn,
            program,
            thread,
        }
    }

    pub fn call<T: DeserializeOwned>(&mut self, op: Op) -> Result<T> {
        let call = OrchCall {
            program: self.program.clone(),
            thread: self.thread.clone(),
            op,
        };
        Ok(serde_json::from_value(
            self.conn.call("orch", serde_json::to_value(call)?)?,
        )?)
    }
}

/// An RPC error as the `orch` CLI would have worded it.
fn failure(e: anyhow::Error, store: &str) -> Fail {
    match e.downcast_ref::<RpcFail>() {
        Some(f) if f.code == CODE_NOT_FOUND => Fail::NotFound(f.message.clone()),
        Some(f) if f.code == CODE_NOT_INIT => Fail::User(format!(
            "store is not initialized at {store}; run orch init"
        )),
        _ => user(e),
    }
}

// ---- shared formatting (store.ts / orch.ts) --------------------------------------------------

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

pub fn unit_line(u: &Unit) -> String {
    [
        u.id.as_str(),
        &u.track,
        u.state.as_str(),
        &u.branch,
        &u.pr,
        &u.sha,
        &u.brief,
    ]
    .join("\t")
}

pub fn pointer_line(p: &InboxPointer) -> String {
    [&p.ts, &p.agent, &p.unit, p.status.as_str(), &p.report].join("\t")
}

pub fn gate_line(g: &Gate) -> String {
    match g {
        Gate::Open {
            id,
            question,
            options,
            default_answer,
        }
        | Gate::Resolved {
            id,
            question,
            options,
            default_answer,
            ..
        } => [id, question, options, default_answer]
            .map(String::as_str)
            .join("\t"),
    }
}

pub fn standing_line(s: &StandingLine) -> String {
    format!("{}. {}", s.number, s.line)
}

pub fn frontier_line(f: &Frontier) -> String {
    let prs = if f.prs.is_empty() {
        "none".to_string()
    } else {
        f.prs
            .iter()
            .map(|p| {
                let state = serde_json::to_value(p.state)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                format!("{}#{}@{}:{state}", p.branches, p.pr, p.sha)
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "generation={} prs={prs} lowest-unmerged={}",
        f.generation,
        f.lowest_unmerged.map_or("none".into(), |n| n.to_string())
    )
}

pub fn status_lines(r: &StatusReport) -> String {
    let ids = &r.summary.open_gate_ids;
    let more = if ids.len() > DISPLAY_LIMIT {
        format!(",+{} more", ids.len() - DISPLAY_LIMIT)
    } else {
        String::new()
    };
    let shown: Vec<_> = ids.iter().take(DISPLAY_LIMIT).cloned().collect();
    format!(
        "counts: units={}; states={}; ledger={}\nchanged: {}\ngates open: {}{}",
        r.units.len(),
        count_line(&r.summary.unit_states),
        count_line(&r.summary.ledger_verdicts),
        r.changed,
        ids.len(),
        if shown.is_empty() {
            String::new()
        } else {
            format!("; ids={}{more}", shown.join(","))
        }
    )
}

/// `compactRows`: the first `limit` rows, then a count of the rest.
pub fn compact_rows<T>(
    rows: &[T],
    f: impl Fn(&T) -> String,
    empty: &str,
    limit: Option<usize>,
) -> String {
    if rows.is_empty() {
        return empty.into();
    }
    let n = limit.unwrap_or(rows.len());
    let mut lines: Vec<String> = rows.iter().take(n).map(f).collect();
    if rows.len() > n {
        lines.push(format!("... {} more; use --json", rows.len() - n));
    }
    lines.join("\n")
}

// ---- commands ---------------------------------------------------------------------------------

fn exec(a: OrchArgs) -> R<()> {
    let json = a.json;
    // Commands that name their program themselves do not need a store.
    match a.cmd {
        Some(OrchCmd::Export { slug, dir }) => {
            let dir = resolve(&dir.display().to_string());
            let mut c = Client::new(Conn::open().map_err(user)?, Some(slug), None);
            c.call::<serde_json::Value>(Op::Export {
                dir: dir.display().to_string(),
            })
            .map_err(|e| failure(e, ""))?;
            return emit(json, &json!({"dir": dir}), || {
                format!("exported {}", dir.display())
            });
        }
        Some(OrchCmd::Coordinator {
            slug,
            provider,
            cwd,
            permission_mode,
            prompt,
        }) => {
            let cwd = cwd
                .map_or_else(std::env::current_dir, |p| p.canonicalize())
                .map_err(user)?;
            let p = CoordinatorParams {
                program: slug,
                provider: match provider {
                    Prov::Claude => ProviderChoice::Claude,
                    Prov::Grok => ProviderChoice::Grok,
                },
                cwd: cwd.display().to_string(),
                prompt,
                permission_mode,
            };
            let t = Conn::open()
                .and_then(|mut c| c.call("orch.coordinator", serde_json::to_value(p)?))
                .map_err(user)?;
            let id = t["id"].as_str().unwrap_or_default();
            return emit(json, &t, || id.to_string());
        }
        _ => {}
    }

    let Some(store) = a.store.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Err(Fail::Usage("set --store <dir> or ORCH_STORE".into()));
    };
    let store = resolve(store);
    let store_s = store.display().to_string();
    let program = store
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| Fail::User(format!("cannot name a program after {store_s}")))?;
    let Some(cmd) = a.cmd else {
        return Err(Fail::Usage("a valid command is required".into()));
    };
    let mut c = Client::new(Conn::open().map_err(user)?, Some(program), None);
    let mut op = |op: Op| {
        c.call::<serde_json::Value>(op)
            .map_err(|e| failure(e, &store_s))
    };
    macro_rules! go {
        ($op:expr, $t:ty) => {
            serde_json::from_value::<$t>(op($op)?).map_err(user)?
        };
    }

    match cmd {
        OrchCmd::Export { .. } | OrchCmd::Coordinator { .. } => unreachable!(),
        OrchCmd::Init => {
            op(Op::Init)?;
            emit(json, &json!({"store": store_s}), || {
                format!("initialized {store_s}")
            })
        }
        OrchCmd::Unit(UnitCmd::Add { id, track, brief }) => {
            let u = go!(Op::UnitAdd { id, track, brief }, Unit);
            emit(json, &u, || unit_line(&u))
        }
        OrchCmd::Unit(UnitCmd::Set {
            id,
            state,
            branch,
            pr,
            sha,
        }) => {
            let u = go!(
                Op::UnitSet {
                    id,
                    state,
                    branch,
                    pr,
                    sha
                },
                Unit
            );
            emit(json, &u, || unit_line(&u))
        }
        OrchCmd::Unit(UnitCmd::Get { id }) => {
            let u = go!(Op::UnitGet { id }, Unit);
            emit(json, &u, || unit_line(&u))
        }
        OrchCmd::Unit(UnitCmd::List { state, track }) => {
            let rows = go!(Op::UnitList { state, track }, Vec<Unit>);
            emit(json, &rows, || {
                compact_rows(&rows, unit_line, "(no units)", Some(DISPLAY_LIMIT))
            })
        }
        OrchCmd::Unit(UnitCmd::Counts) => {
            let c = go!(Op::UnitCounts, Counts);
            emit(json, &c, || count_line(&c))
        }
        OrchCmd::Ledger(LedgerCmd::Record {
            pr,
            sha,
            verdict,
            evidence,
            verifier,
        }) => {
            let verdict: Verdict = verdict.parse().map_err(Fail::User)?;
            let r = go!(
                Op::LedgerRecord {
                    pr,
                    sha,
                    verdict,
                    evidence,
                    verifier
                },
                LedgerEntry
            );
            emit(json, &r, || {
                format!("{}\t{}\t{}", r.pr, r.sha, r.verdict.as_str())
            })
        }
        OrchCmd::Ledger(LedgerCmd::Check { pr, sha }) => {
            match go!(Op::LedgerCheck { pr, sha }, LedgerCheck) {
                LedgerCheck::Entry(e) => emit(json, &e, || e.verdict.as_str().into()),
                LedgerCheck::Missing(m) => Err(Fail::Answer {
                    compact: m.verdict.clone(),
                    json: serde_json::to_string_pretty(&m).map_err(user)?,
                }),
            }
        }
        OrchCmd::Ledger(LedgerCmd::Summary) => {
            let c = go!(Op::LedgerSummary, Counts);
            emit(json, &c, || count_line(&c))
        }
        OrchCmd::Inbox(InboxCmd::Push {
            agent,
            unit,
            status,
            report,
        }) => {
            let r = go!(
                Op::InboxPush {
                    agent,
                    unit,
                    status,
                    report
                },
                InboxPushed
            );
            emit(json, &r.pointer, || {
                format!(
                    "{}\t{}\t{}",
                    r.pointer.unit,
                    r.pointer.status.as_str(),
                    r.filename
                )
            })
        }
        OrchCmd::Inbox(InboxCmd::Drain { peek }) => {
            let rows: Vec<InboxPointer> = go!(Op::InboxDrain { peek }, Vec<InboxRow>)
                .into_iter()
                .map(|r| r.pointer)
                .collect();
            emit(json, &rows, || {
                compact_rows(&rows, pointer_line, "(empty)", None)
            })
        }
        OrchCmd::Inbox(InboxCmd::Count) => {
            let n = go!(Op::InboxCount, u64);
            emit(json, &json!({"count": n}), || n.to_string())
        }
        OrchCmd::Gate(GateCmd::Park {
            id,
            question,
            options,
            default,
        }) => {
            let g = go!(
                Op::GatePark {
                    id,
                    question,
                    options,
                    default_answer: default
                },
                Gate
            );
            emit(json, &g, || format!("{}\topen", g.id()))
        }
        OrchCmd::Gate(GateCmd::List) => {
            let rows = go!(Op::GateList, Vec<Gate>);
            emit(json, &rows, || {
                compact_rows(&rows, gate_line, "(no open gates)", Some(DISPLAY_LIMIT))
            })
        }
        OrchCmd::Gate(GateCmd::Resolve { id, answer }) => {
            let g = go!(Op::GateResolve { id, answer }, Gate);
            emit(json, &g, || {
                let a = match &g {
                    Gate::Resolved { answer, .. } => answer.as_str(),
                    Gate::Open { .. } => "",
                };
                format!("{}\tresolved\t{a}", g.id())
            })
        }
        OrchCmd::Frontier(FrontierCmd::Show) => {
            let f = go!(Op::FrontierShow, Frontier);
            emit(json, &f, || frontier_line(&f))
        }
        OrchCmd::Frontier(FrontierCmd::Set { repo, prs }) => {
            let Some(repo) = repo.filter(|r| !r.trim().is_empty()) else {
                return Err(Fail::Usage("set --repo <dir> or ORCH_REPO".into()));
            };
            let pin = prs.as_deref().map(parse_pr_list).transpose()?;
            // Same order as orch: an uninitialized program is reported before bad arguments.
            op(Op::FrontierShow)?;
            let repo = resolve(repo.replace(['\n', '\r'], " ").trim());
            if let Some(pin) = &pin
                && (1..pin.len()).any(|i| pin[..i].contains(&pin[i]))
            {
                return Err(Fail::User("--prs must not contain duplicates".into()));
            }
            let found = crate::gt::resolve_frontier(&repo).map_err(Fail::User)?;
            if let Some(pin) = &pin {
                let actual: Vec<u64> = found.iter().map(|p| p.pr).collect();
                crate::gt::validate_pin(&actual, pin).map_err(Fail::User)?;
            }
            let f = go!(Op::FrontierSet { prs: found }, Frontier);
            emit(json, &f, || frontier_line(&f))
        }
        OrchCmd::Status => {
            let r = go!(Op::Status, StatusReport);
            emit(json, &r, || status_lines(&r))
        }
        OrchCmd::Standing(StandingCmd::Show) => {
            let rows = go!(Op::StandingShow, Vec<StandingLine>);
            emit(json, &rows, || {
                compact_rows(
                    &rows,
                    standing_line,
                    "(no standing orders)",
                    Some(DISPLAY_LIMIT),
                )
            })
        }
        OrchCmd::Standing(StandingCmd::Add { line }) => {
            let s = go!(Op::StandingAdd { line }, StandingLine);
            emit(json, &s, || standing_line(&s))
        }
    }
}

fn parse_pr_list(s: &str) -> R<Vec<u64>> {
    let bad = |m: &str| {
        Fail::User(format!(
            "option '--prs <n,...>' argument '{s}' is invalid. {m}."
        ))
    };
    if s.split(',').any(str::is_empty) {
        return Err(bad("requires a comma-separated PR list"));
    }
    s.split(',')
        .map(|p| positive(p).map_err(|m| bad(&m)))
        .collect()
}
