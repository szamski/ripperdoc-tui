//! Routines: agent tasks that ripd starts on a schedule or from a webhook (`routine.*` methods).

use crate::orch::ProviderChoice;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// When a routine runs. `fixed_time` is `HH:MM` in the time zone `tz` (an IANA name such as
/// `Europe/Warsaw`; none = the `routine_tz` of the config, else the local time of the machine ripd
/// runs on), on the listed weekdays (0 = Sunday .. 6 = Saturday; none = every day). The shapes and
/// field names (`timeOfDay`, `weekdays`, `filters`) are those of T3 Code's `scheduled_tasks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    FixedTime {
        #[serde(rename = "timeOfDay")]
        time_of_day: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weekdays: Option<Vec<u8>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
    Interval {
        seconds: u64,
    },
    /// ISO 8601 with an offset (`2026-12-24T09:00:00+01:00`).
    Once {
        at: String,
    },
    /// `POST /hook/<routine id>` on ripd's `--ws` listener. Every filter must match; `dedupe` is
    /// a key template (`{{body.request_id}}`): a request whose key was seen before is ignored,
    /// for `dedupe_ttl` seconds when that is set (T3's `coalesceWindowSeconds`), else for good.
    Webhook {
        #[serde(default)]
        filters: Vec<Filter>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dedupe: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dedupe_ttl: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilterOp {
    Equals,
    NotEquals,
    StartsWith,
    In,
    Exists,
}

/// `path` is `body.a.b`, `headers.x-event` (lower case) or `query.name`; values compare as text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    pub path: String,
    pub op: FilterOp,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub value: Value,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMode {
    /// Every run is a new thread.
    #[default]
    FreshSession,
    /// Every run goes to one thread (the first run starts it).
    Continue,
}

impl Schedule {
    /// What `routine.add`/`edit` accept; ripd never stores a schedule that fails this.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Schedule::FixedTime {
                time_of_day,
                weekdays,
                tz,
            } => {
                parse_hhmm(time_of_day).ok_or("timeOfDay must be HH:MM")?;
                if tz.as_deref().is_some_and(|t| !valid_tz_name(t)) {
                    return Err("tz is an IANA name such as Europe/Warsaw".into());
                }
                if weekdays.iter().flatten().any(|d| *d > 6) {
                    return Err("weekdays are 0 (Sunday) to 6 (Saturday)".into());
                }
            }
            Schedule::Interval { seconds } if *seconds < 60 => {
                return Err("an interval is at least 60 seconds".into());
            }
            Schedule::Interval { .. } => {}
            Schedule::Once { at } => {
                parse_iso(at)
                    .ok_or("at must be ISO 8601 with an offset, e.g. 2026-12-24T09:00:00+01:00")?;
            }
            Schedule::Webhook {
                filters, dedupe, ..
            } => {
                if filters.len() > 16 {
                    return Err("at most 16 filters".into());
                }
                for f in filters {
                    let root = f.path.split('.').next().unwrap_or("");
                    if !["body", "headers", "query"].contains(&root) {
                        return Err(format!(
                            "filter path must start with body, headers or query: {}",
                            f.path
                        ));
                    }
                    if f.op == FilterOp::In && !f.value.is_array() {
                        return Err("the in filter needs a list of values".into());
                    }
                }
                if dedupe.as_deref().is_some_and(|d| !d.contains("{{")) {
                    return Err("dedupe is a template such as {{body.request_id}}".into());
                }
            }
        }
        Ok(())
    }
}

/// A time zone name that is safe to look up as a file name: `Europe/Warsaw`, `UTC`, `Etc/GMT+1`.
pub fn valid_tz_name(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 64
        && !t.starts_with(['/', '.', '-'])
        && !t.contains("..")
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-/".contains(&b))
}

/// `09:30` -> seconds after midnight.
pub fn parse_hhmm(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    let ok = |t: &str, max: i64| {
        (t.len() == 2 && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse::<i64>().ok().filter(|n| *n < max))
            .flatten()
    };
    Some(ok(h, 24)? * 3600 + ok(m, 60)? * 60)
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date (year, month, day) of a day count since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `2026-12-24T09:00[:00[.5]]` with `Z` or `+01:00`, as unix seconds.
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let t = s.get(from..from + len)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    if b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || !matches!(b.get(10), Some(b'T' | b't'))
        || b.get(13) != Some(&b':')
    {
        return None;
    }
    let (y, mo, d, h, mi) = (num(0, 4)?, num(5, 2)?, num(8, 2)?, num(11, 2)?, num(14, 2)?);
    let mut i = 16;
    let mut sec = 0;
    if b.get(i) == Some(&b':') {
        sec = num(i + 1, 2)?;
        i += 3;
        if b.get(i) == Some(&b'.') {
            i += 1;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
    }
    let off = match s.get(i..)? {
        "Z" | "z" => 0,
        z if z.len() == 6 && matches!(z.as_bytes()[0], b'+' | b'-') && z.as_bytes()[3] == b':' => {
            let (zh, zm) = (z[1..3].parse::<i64>().ok()?, z[4..6].parse::<i64>().ok()?);
            if zh > 23 || zm > 59 {
                return None;
            }
            (zh * 3600 + zm * 60) * if z.starts_with('-') { -1 } else { 1 }
        }
        _ => return None,
    };
    let dim = [
        31,
        if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
            29
        } else {
            28
        },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&mo) || d < 1 || d > dim[mo as usize - 1] || h > 23 || mi > 59 || sec > 59
    {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - off)
}

/// Where each run of a routine starts: a new git worktree off `base` (a branch, tag or commit; `HEAD`
/// = what the repo of the routine's cwd has checked out). `from_origin`: fetch `origin` first and
/// branch from `origin/<base>`, as T3 Code's `startFromOrigin` does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineWorktree {
    pub base: String,
    #[serde(default)]
    pub from_origin: bool,
}

/// A routine as `routine.list` shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Routine {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub cwd: String,
    pub provider: ProviderChoice,
    /// claude `--model` of the routine's thread (claude only).
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// claude `--effort` of the routine's thread (claude only); set by the T3 import.
    #[serde(default)]
    pub effort: Option<String>,
    pub schedule: Schedule,
    pub thread_mode: ThreadMode,
    /// None = every run works in `cwd` itself.
    #[serde(default)]
    pub worktree: Option<RoutineWorktree>,
    /// The thread of a `continue` routine, once its first run started one.
    #[serde(default)]
    pub thread: Option<String>,
    pub enabled: bool,
    /// Unix seconds.
    #[serde(default)]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub last_status: Option<String>,
    pub run_count: u64,
    /// Filled in by `routine.list`/`add`/`edit`/`enable`, never stored: the time zone the
    /// schedule is read in (`local` = the machine of ripd) and the next run in it, `2026-12-07
    /// 08:00 +01:00`.
    #[serde(default)]
    pub tz: Option<String>,
    #[serde(default)]
    pub next_in_tz: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineAdd {
    pub title: String,
    pub prompt: String,
    pub cwd: String,
    #[serde(default = "claude")]
    pub provider: ProviderChoice,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    pub schedule: Schedule,
    #[serde(default)]
    pub thread_mode: ThreadMode,
    #[serde(default)]
    pub worktree: Option<RoutineWorktree>,
    /// Only with `continue`: the thread to keep using.
    #[serde(default)]
    pub thread: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn claude() -> ProviderChoice {
    ProviderChoice::Claude
}

fn yes() -> bool {
    true
}

/// `routine.edit`: what is given replaces what is stored; an empty `model`, `permission_mode` or
/// `worktree.base` clears it.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RoutineEdit {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub provider: Option<ProviderChoice>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub thread_mode: Option<ThreadMode>,
    #[serde(default)]
    pub worktree: Option<RoutineWorktree>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RoutineId {
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RoutineEnable {
    pub id: String,
    pub enabled: bool,
}

/// `routine.import_t3`: a T3 Code `statev2.sqlite` on the host of ripd.
#[derive(Debug, Serialize, Deserialize)]
pub struct RoutineImport {
    pub path: String,
    /// The time zone T3 read its `fixed_time` schedules in (T3 does not say): given to every
    /// imported one. None = the daemon's `routine_tz`, else its local time.
    #[serde(default)]
    pub tz: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_round_trip_and_iso_reads_offsets() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2026, 12, 5)), (2026, 12, 5));
        assert_eq!(civil_from_days(days_from_civil(2028, 2, 29)), (2028, 2, 29));
        let z = parse_iso("2026-12-24T09:00:00Z").unwrap();
        assert_eq!(parse_iso("2026-12-24T10:00+01:00"), Some(z));
        assert_eq!(parse_iso("2026-12-24T04:00:00.250-05:00"), Some(z));
        for bad in [
            "2026-12-24",
            "2026-02-30T00:00:00Z",
            "2026-12-24T09:00:00",
            "2026-12-24T25:00Z",
        ] {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }

    #[test]
    fn t3_schedule_shapes_parse_and_are_checked() {
        let s: Schedule =
            serde_json::from_str(r#"{"type":"fixed_time","timeOfDay":"07:30","weekdays":[1,2]}"#)
                .unwrap();
        assert_eq!(s.check(), Ok(()));
        let zoned: Schedule = serde_json::from_str(
            r#"{"type":"fixed_time","timeOfDay":"08:00","tz":"Europe/Warsaw"}"#,
        )
        .unwrap();
        assert_eq!(zoned.check(), Ok(()));
        for t in ["../etc/passwd", "/etc/x", "a b", ""] {
            assert!(!valid_tz_name(t), "{t}");
        }
        assert!(valid_tz_name("America/Argentina/Buenos_Aires") && valid_tz_name("Etc/GMT+1"));
        let bad: Schedule =
            serde_json::from_str(r#"{"type":"fixed_time","timeOfDay":"7:30"}"#).unwrap();
        assert!(bad.check().is_err());
        let hook: Schedule = serde_json::from_str(
            r#"{"type":"webhook","filters":[{"path":"body.request_id","op":"startsWith","value":"x-"}],"dedupe":"{{body.request_id}}"}"#,
        )
        .unwrap();
        assert_eq!(hook.check(), Ok(()));
        assert!(Schedule::Interval { seconds: 59 }.check().is_err());
    }
}
