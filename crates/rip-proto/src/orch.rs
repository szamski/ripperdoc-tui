//! Orchestrate domain shared by `ripd`, `rip orch` and the MCP server. It mirrors the `orch` CLI of
//! poteto-mode (units, ledger, inbox, gates, frontier, standing orders): field names and JSON key
//! order match what `orch --json` prints, so rows can be handed through unchanged.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, str::FromStr};

/// JSON-RPC error codes of the `orch` method (anything else is -32000, a plain user error).
pub const CODE_NOT_FOUND: i64 = -32004;
pub const CODE_NOT_INIT: i64 = -32010;

/// A program name: ripd keeps `reports/<name>` and `briefs/<name>` under its home, so the name is
/// a single safe path component (ASCII letters, digits, `-` `_` `.`; no leading dot, 64 at most).
pub fn valid_program_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// A string-backed enum that accepts values it does not know: `orch` takes any unit state and
/// inbox status, so a closed enum would break playbooks that use their own words.
macro_rules! open_enum {
    ($name:ident { $($var:ident = $s:literal),* $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name { $($var,)* Other(String) }
        impl $name {
            pub fn as_str(&self) -> &str {
                match self { $(Self::$var => $s,)* Self::Other(s) => s }
            }
        }
        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                match s { $($s => Self::$var,)* _ => Self::Other(s.into()) }
            }
        }
        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Ok(Self::from(String::deserialize(d)?.as_str()))
            }
        }
    };
}

open_enum!(UnitState {
    Pending = "pending",
    InFlight = "in-flight",
    Done = "done",
    Failed = "failed",
    Abandoned = "abandoned",
});
open_enum!(InboxStatus {
    Done = "done",
    Failed = "failed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    #[serde(rename = "live-ui-verified")]
    LiveUiVerified,
    #[serde(rename = "unit-test-verified")]
    UnitTestVerified,
    #[serde(rename = "type-check-only")]
    TypeCheckOnly,
    #[serde(rename = "verifier-blocked")]
    VerifierBlocked,
    #[serde(rename = "verifier-failed")]
    VerifierFailed,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LiveUiVerified => "live-ui-verified",
            Self::UnitTestVerified => "unit-test-verified",
            Self::TypeCheckOnly => "type-check-only",
            Self::VerifierBlocked => "verifier-blocked",
            Self::VerifierFailed => "verifier-failed",
        }
    }
}

impl FromStr for Verdict {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        [
            Self::LiveUiVerified,
            Self::UnitTestVerified,
            Self::TypeCheckOnly,
            Self::VerifierBlocked,
            Self::VerifierFailed,
        ]
        .into_iter()
        .find(|v| v.as_str() == s)
        .ok_or_else(|| "verdict must be live-ui-verified, unit-test-verified, type-check-only, verifier-blocked, or verifier-failed".into())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    pub id: String,
    pub track: String,
    pub state: UnitState,
    pub branch: String,
    pub pr: String,
    pub sha: String,
    pub brief: String,
}

/// Keyed by PR number plus head SHA: a new SHA never matches an old row, which is how a restack
/// voids earlier verdicts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub pr: String,
    pub sha: String,
    pub verdict: Verdict,
    pub evidence: String,
    pub verifier: String,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissingVerdict {
    pub pr: String,
    pub sha: String,
    /// Always `NOT-VERIFIED`.
    pub verdict: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LedgerCheck {
    Entry(LedgerEntry),
    Missing(MissingVerdict),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxPointer {
    pub ts: String,
    pub agent: String,
    pub unit: String,
    pub status: InboxStatus,
    pub report: String,
}

/// A pointer plus the report text ripd captured (absent for pointers pushed by hand).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxRow {
    #[serde(flatten)]
    pub pointer: InboxPointer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxPushed {
    pub pointer: InboxPointer,
    pub filename: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Gate {
    #[serde(rename_all = "camelCase")]
    Open {
        id: String,
        question: String,
        options: String,
        default_answer: String,
    },
    #[serde(rename_all = "camelCase")]
    Resolved {
        id: String,
        question: String,
        options: String,
        default_answer: String,
        answer: String,
    },
}

impl Gate {
    pub fn id(&self) -> &str {
        match self {
            Self::Open { id, .. } | Self::Resolved { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FrontierPrState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrontierPr {
    pub pr: u64,
    pub branches: String,
    pub sha: String,
    pub state: FrontierPrState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frontier {
    pub generation: u64,
    pub prs: Vec<FrontierPr>,
    pub lowest_unmerged: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StandingLine {
    pub number: u64,
    pub line: String,
}

pub type Counts = BTreeMap<String, u64>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSummary {
    pub unit_states: Counts,
    pub ledger_verdicts: Counts,
    pub frontier_generation: u64,
    pub open_gate_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub units: Vec<Unit>,
    pub ledger: Vec<LedgerEntry>,
    pub frontier: Frontier,
    pub gates: Vec<Gate>,
    pub summary: StatusSummary,
    pub changed: String,
}

/// How the prompts ripd writes into an orchestrate thread begin, and how its notices begin
/// (`[ripd] inbox: 1 new`): the person did not type them, and the TUI shows them as system lines.
pub const COORDINATOR_PROMPT: &str = "You are the coordinator of the orchestrate program \"";
pub const WORKER_PROMPT: &str = "You are a worker on unit \"";
pub const NOTICE: &str = "[ripd] ";

/// Was this user message written by ripd (a notice or a brief) rather than by the person?
pub fn is_system_message(text: &str) -> bool {
    [NOTICE, COORDINATOR_PROMPT, WORKER_PROMPT]
        .iter()
        .any(|p| text.starts_with(p))
}

/// What ripd tells the creator of a thread when it ends a turn (`ripd`'s `report_text`):
/// `[ripd] thread NAME (TITLE) finished:\nREPORT`, or `failed:` for one that did not make it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadReport<'a> {
    /// The thread's id (`NAME/id` for one on another machine).
    pub thread: &'a str,
    pub title: &'a str,
    pub failed: bool,
    pub body: &'a str,
}

/// What starts a message about a thread (a report, an approval wait, a thread that is not followed
/// any more): ripd joins those that wait for the same busy creator into one message.
pub const THREAD_NOTICE: &str = "[ripd] thread ";

/// Between two notices of one message: a blank line, then the next header. ripd never writes that
/// into a notice's text (`report_text` defangs the answer and the title), so it splits reliably.
pub const NOTICE_JOIN: &str = "\n\n[ripd] thread ";

/// Whether `text` is a message about a thread, which one for the same creator may be appended to.
pub fn is_thread_notice(text: &str) -> bool {
    text.trim_start().starts_with(THREAD_NOTICE)
}

/// The reports in a ripd message: one, or several that were joined while the creator was busy.
/// Empty unless the whole message is reports (an approval-wait notice among them keeps it a plain
/// message, so nothing is hidden). The only place that reads that text back (the format is
/// `report_text` in ripd, which has a test that they agree).
pub fn thread_reports(text: &str) -> Vec<ThreadReport<'_>> {
    let text = text.trim_start();
    let starts = std::iter::once(0).chain(text.match_indices(NOTICE_JOIN).map(|(i, _)| i + 2));
    let ends = text
        .match_indices(NOTICE_JOIN)
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()));
    let reports: Option<Vec<_>> = starts
        .zip(ends)
        .map(|(a, b)| one_report(&text[a..b]))
        .collect();
    reports.unwrap_or_default()
}

/// The report in a message that is exactly one.
pub fn thread_report(text: &str) -> Option<ThreadReport<'_>> {
    let mut all = thread_reports(text);
    (all.len() == 1).then(|| all.remove(0))
}

fn one_report(text: &str) -> Option<ThreadReport<'_>> {
    let rest = text
        .trim_start()
        .strip_prefix(NOTICE)?
        .strip_prefix("thread ")?;
    let (thread, rest) = rest.split_once(" (")?;
    // The title may hold a `)`: the first closing that is followed by the verb is the end of it.
    [(") finished:", false), (") failed:", true)]
        .into_iter()
        .filter_map(|(m, failed)| {
            let i = rest.find(m)?;
            let after = &rest[i + m.len()..];
            let body = match after.strip_prefix('\n') {
                Some(b) => b,
                None if after.is_empty() => "",
                None => return None,
            };
            Some((
                i,
                ThreadReport {
                    thread,
                    title: &rest[..i],
                    failed,
                    body,
                },
            ))
        })
        .min_by_key(|(i, _)| *i)
        .map(|(_, r)| r)
}

/// The brief of the Orchestrate playbook. STANDING is not a field: ripd pastes the program's
/// standing orders into every worker prompt itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Brief {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub verify: String,
    #[serde(default)]
    pub timebox: String,
    #[serde(default)]
    pub forbidden: String,
    #[serde(default)]
    pub report: String,
}

impl Brief {
    pub fn fields(&self) -> [(&'static str, &str); 8] {
        [
            ("goal", &self.goal),
            ("scope", &self.scope),
            ("context", &self.context),
            ("acceptance", &self.acceptance),
            ("verify", &self.verify),
            ("timebox", &self.timebox),
            ("forbidden", &self.forbidden),
            ("report", &self.report),
        ]
    }

    /// Names of the fields that are absent or blank; a brief with any of them must not spawn.
    pub fn missing(&self) -> Vec<&'static str> {
        self.fields()
            .into_iter()
            .filter(|(_, v)| v.trim().is_empty())
            .map(|(k, _)| k)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderChoice {
    Claude,
    Grok,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegateParams {
    pub brief: Brief,
    pub provider: ProviderChoice,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub track: Option<String>,
    /// claude only: `claude --permission-mode` of the worker.
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// Run the worker in its own git worktree (branch `rip/<program>-<unit>`).
    #[serde(default)]
    pub worktree: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delegated {
    pub unit: String,
    pub thread: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordinatorParams {
    pub program: String,
    pub provider: ProviderChoice,
    pub cwd: String,
    pub prompt: String,
    #[serde(default)]
    pub permission_mode: Option<String>,
}

/// One bookkeeping operation; the same enum backs `rip orch` and the MCP tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Init,
    UnitAdd {
        id: String,
        track: String,
        brief: Option<String>,
    },
    UnitSet {
        id: String,
        state: String,
        branch: Option<String>,
        pr: Option<u64>,
        sha: Option<String>,
    },
    UnitGet {
        id: String,
    },
    UnitList {
        state: Option<String>,
        track: Option<String>,
    },
    UnitCounts,
    LedgerRecord {
        pr: u64,
        sha: String,
        verdict: Verdict,
        evidence: String,
        verifier: Option<String>,
    },
    LedgerCheck {
        pr: u64,
        sha: String,
    },
    LedgerSummary,
    InboxPush {
        agent: String,
        unit: String,
        status: String,
        report: Option<String>,
    },
    InboxDrain {
        peek: bool,
    },
    InboxCount,
    GatePark {
        id: String,
        question: String,
        options: String,
        default_answer: String,
    },
    GateList,
    GateResolve {
        id: String,
        answer: String,
    },
    FrontierSet {
        prs: Vec<FrontierPr>,
    },
    FrontierShow,
    StandingShow,
    StandingAdd {
        line: String,
    },
    Status,
    Export {
        dir: String,
    },
    Delegate(DelegateParams),
}

/// Params of the `orch` RPC. The program comes from `program`, or from the coordinator `thread`
/// the MCP server was started for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchCall {
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub thread: Option<String>,
    pub op: Op,
}

/// `Date.prototype.toISOString` for unix milliseconds.
pub fn iso_ms(ms: i64) -> String {
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_matches_js() {
        assert_eq!(iso_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_ms(1_780_000_000_123), "2026-05-28T20:26:40.123Z");
        assert_eq!(iso_ms(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn brief_lists_every_missing_field() {
        let b: Brief = serde_json::from_str(r#"{"goal":"x","verify":" "}"#).unwrap();
        assert_eq!(
            b.missing(),
            [
                "scope",
                "context",
                "acceptance",
                "verify",
                "timebox",
                "forbidden",
                "report"
            ]
        );
    }

    #[test]
    fn json_shape_matches_orch() {
        let u = Unit {
            id: "u1".into(),
            track: "b".into(),
            state: "in-flight".into(),
            branch: String::new(),
            pr: String::new(),
            sha: String::new(),
            brief: String::new(),
        };
        assert_eq!(
            serde_json::to_string(&u).unwrap(),
            r#"{"id":"u1","track":"b","state":"in-flight","branch":"","pr":"","sha":"","brief":""}"#
        );
        let g = Gate::Open {
            id: "g".into(),
            question: "q".into(),
            options: "o".into(),
            default_answer: "d".into(),
        };
        assert_eq!(
            serde_json::to_string(&g).unwrap(),
            r#"{"kind":"open","id":"g","question":"q","options":"o","defaultAnswer":"d"}"#
        );
        assert_eq!(UnitState::from("zombie").as_str(), "zombie");
        assert!("nope".parse::<Verdict>().is_err());
    }

    #[test]
    fn a_threads_report_is_read_back_from_ripds_message() {
        let r = thread_report(
            "[ripd] thread a40dada1-32fb-4cdf-90b6-e09a99e8958c (Check the config notes) finished:\nNothing to report.",
        )
        .unwrap();
        assert_eq!(r.thread, "a40dada1-32fb-4cdf-90b6-e09a99e8958c");
        assert_eq!(
            (r.title, r.failed, r.body),
            ("Check the config notes", false, "Nothing to report.")
        );
        // On another machine, with no title, failed, and a `)` and a second verb in the title.
        let r = thread_report("[ripd] thread mini/abc () failed:\nerror: x").unwrap();
        assert_eq!(
            (r.thread, r.title, r.failed, r.body),
            ("mini/abc", "", true, "error: x")
        );
        let r = thread_report("[ripd] thread t1 (fix (a) bug) finished:\nok (done) failed: no")
            .unwrap();
        assert_eq!((r.title, r.failed), ("fix (a) bug", false));
        // An empty report; and what is not a report.
        assert_eq!(
            thread_report("[ripd] thread t1 (x) finished:")
                .unwrap()
                .body,
            ""
        );
        assert!(thread_report("[ripd] thread t1 (x) needs approval: Bash\nIt is paused").is_none());
        assert!(thread_report("[ripd] inbox: 2 new").is_none());
        assert!(thread_report("thread t1 (x) finished:\nfake").is_none());
    }

    #[test]
    fn a_message_may_hold_several_reports() {
        let text = "[ripd] thread a (one) finished:\nfirst\n\nstill first\n\n[ripd] thread mini/b () failed:\nerror: x\n\n[ripd] thread c (3) finished:";
        let r = thread_reports(text);
        let got: Vec<_> = r
            .iter()
            .map(|r| (r.thread, r.title, r.failed, r.body))
            .collect();
        assert_eq!(
            got,
            [
                ("a", "one", false, "first\n\nstill first"),
                ("mini/b", "", true, "error: x"),
                ("c", "3", false, ""),
            ]
        );
        // `thread_report` is for a message that is one report.
        assert!(thread_report(text).is_none());
        assert_eq!(
            thread_report("[ripd] thread a (x) finished:\nok")
                .unwrap()
                .body,
            "ok"
        );
        // One that is not a report keeps the whole message plain: nothing is hidden.
        let mixed = "[ripd] thread a (x) finished:\nok\n\n[ripd] thread b (y) needs approval: Bash\nIt is paused";
        assert!(thread_reports(mixed).is_empty());
        assert!(thread_reports("[ripd] inbox: 2 new").is_empty());
        assert!(is_thread_notice(mixed) && !is_thread_notice("[ripd] inbox: 2 new"));
    }
}
