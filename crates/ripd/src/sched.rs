//! When a routine runs next. Pure functions of a clock and of a time zone, the zone being the
//! function that gives the offset from UTC at a unix time, so DST is tested with a made-up zone.
//! The daemon uses a named zone (`zone("Europe/Warsaw")`, from the system's zoneinfo) or, when
//! none is named, the machine's (`local_offset`, from `localtime_r`).

mod tz;

use rip_proto::routine::{Schedule, civil_from_days, parse_hhmm, parse_iso, valid_tz_name};

/// Seconds that local time is ahead of UTC at the unix time `t`.
pub type Zone<'a> = &'a dyn Fn(i64) -> i64;

/// An owned zone, for the routines of one tick.
pub type ZoneBox = Box<dyn Fn(i64) -> i64 + Send + Sync>;

/// The zone named `name` (`None` or `local` = the machine's); an error says what is wrong with
/// the name.
pub fn zone(name: Option<&str>) -> Result<ZoneBox, String> {
    match name {
        None | Some("local") => Ok(Box::new(local_offset)),
        Some(n) if !valid_tz_name(n) => Err(format!("not a time zone name: {n}")),
        Some(n) => {
            let z = tz::load(n)?;
            Ok(Box::new(move |t| z.offset(t)))
        }
    }
}

/// `2026-12-07 08:00 +01:00` for the unix time `t` in `zone`.
pub fn format_in(t: i64, zone: Zone) -> String {
    let off = zone(t);
    let wall = t + off;
    let (y, m, d) = civil_from_days(wall.div_euclid(86_400));
    let s = wall.rem_euclid(86_400);
    let sign = if off < 0 { '-' } else { '+' };
    let o = off.abs();
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} {sign}{:02}:{:02}",
        s / 3600,
        s % 3600 / 60,
        o / 3600,
        o % 3600 / 60
    )
}

pub fn local_offset(t: i64) -> i64 {
    // SAFETY: `localtime_r` only writes into the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff
}

/// The instant at which the clocks of `zone` show `secs` seconds after midnight on local day `day`
/// (days since 1970-01-01). A time that happens twice (clocks go back) is the first; one that
/// never happens (clocks go forward) is shifted by the length of the gap, as Java and Temporal do.
fn at_local(day: i64, secs: i64, zone: Zone) -> i64 {
    let wall = day * 86_400 + secs;
    let before = wall - zone(wall - 86_400);
    let after = wall - zone(wall + 86_400);
    let ok = |t: i64| t + zone(t) == wall;
    match (ok(before), ok(after)) {
        (true, true) => before.min(after),
        (true, false) => before,
        (false, true) => after,
        (false, false) => before.max(after),
    }
}

/// The first `HH:MM` local time after `after` on one of `weekdays` (0 = Sunday; empty = every day).
fn next_fixed(after: i64, tod: i64, weekdays: &[u8], zone: Zone) -> Option<i64> {
    let today = (after + zone(after)).div_euclid(86_400);
    // A gap or a fall-back can push today's time behind `after`; a week and a day always has one.
    (today..today + 9)
        .filter(|d| weekdays.is_empty() || weekdays.contains(&((d + 4).rem_euclid(7) as u8)))
        .map(|d| at_local(d, tod, zone))
        .find(|t| *t > after)
}

/// An interval is at least a minute (`Schedule::check`), and never 0 even for a row edited by hand.
fn step(seconds: u64) -> i64 {
    seconds.clamp(60, i64::MAX as u64 / 2) as i64
}

/// The first run strictly after `after`; none for a webhook, or a `once` that is past.
pub fn next_run(s: &Schedule, after: i64, zone: Zone) -> Option<i64> {
    match s {
        Schedule::FixedTime {
            time_of_day,
            weekdays,
            ..
        } => next_fixed(
            after,
            parse_hhmm(time_of_day)?,
            weekdays.as_deref().unwrap_or(&[]),
            zone,
        ),
        Schedule::Interval { seconds } => Some(after + step(*seconds)),
        Schedule::Once { at } => parse_iso(at).filter(|t| *t > after),
        Schedule::Webhook { .. } => None,
    }
}

/// The run after the one that was due at `due`, found at `now`: runs that were missed are not
/// made up for (the caller runs the due one once), and an interval keeps its rhythm.
pub fn advance(s: &Schedule, due: i64, now: i64, zone: Zone) -> Option<i64> {
    match s {
        Schedule::Interval { seconds } => {
            let step = step(*seconds);
            Some(due + step * ((now - due).max(0) / step + 1))
        }
        _ => next_run(s, now.max(due), zone),
    }
}

/// `2026-12-05` in the zone, for the title of a run.
pub fn local_date(t: i64, zone: Zone) -> String {
    let (y, m, d) = civil_from_days((t + zone(t)).div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rip_proto::routine::days_from_civil;

    fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60
    }

    /// Europe/Warsaw in 2026: UTC+1, UTC+2 from 01:00 UTC on Mar 29 to 01:00 UTC on Oct 25.
    fn warsaw(t: i64) -> i64 {
        if (utc(2026, 3, 29, 1, 0)..utc(2026, 10, 25, 1, 0)).contains(&t) {
            7200
        } else {
            3600
        }
    }

    fn at(h: &str, days: &[u8]) -> Schedule {
        Schedule::FixedTime {
            time_of_day: h.into(),
            weekdays: (!days.is_empty()).then(|| days.to_vec()),
            tz: None,
        }
    }

    #[test]
    fn a_fixed_time_keeps_its_wall_clock_across_dst() {
        let s = at("09:00", &[]);
        // Winter: 09:00 is 08:00 UTC; the night DST starts it is 07:00 UTC.
        let sat = utc(2026, 3, 28, 12, 0);
        assert_eq!(next_run(&s, sat, &warsaw), Some(utc(2026, 3, 29, 7, 0)));
        let sun = utc(2026, 3, 29, 7, 0);
        assert_eq!(next_run(&s, sun, &warsaw), Some(utc(2026, 3, 30, 7, 0)));
        assert_eq!(
            next_run(&s, utc(2026, 10, 24, 12, 0), &warsaw),
            Some(utc(2026, 10, 25, 8, 0))
        );
    }

    #[test]
    fn weekdays_pick_the_next_listed_day_and_the_same_day_if_still_ahead() {
        // 2026-12-05 is a Saturday (6); Mon and Wed.
        let s = at("07:30", &[1, 3]);
        let sat_noon = utc(2026, 12, 5, 11, 0);
        assert_eq!(
            next_run(&s, sat_noon, &warsaw),
            Some(utc(2026, 12, 7, 6, 30))
        );
        let mon_early = utc(2026, 12, 7, 5, 0);
        assert_eq!(
            next_run(&s, mon_early, &warsaw),
            Some(utc(2026, 12, 7, 6, 30))
        );
        // Exactly at the time is not "after".
        assert_eq!(
            next_run(&s, utc(2026, 12, 7, 6, 30), &warsaw),
            Some(utc(2026, 12, 9, 6, 30))
        );
        // Sunday only, asked on a Sunday after the time.
        assert_eq!(
            next_run(&at("07:30", &[0]), utc(2026, 12, 6, 12, 0), &warsaw),
            Some(utc(2026, 12, 13, 6, 30))
        );
    }

    #[test]
    fn a_time_the_clocks_skip_runs_when_the_gap_ends_and_a_repeated_one_runs_once() {
        // 02:30 does not exist on 2026-03-29 (02:00 -> 03:00): it runs at 03:30 local = 01:30 UTC.
        let s = at("02:30", &[]);
        let r = next_run(&s, utc(2026, 3, 28, 12, 0), &warsaw).unwrap();
        assert_eq!(r, utc(2026, 3, 29, 1, 30));
        assert_eq!(next_run(&s, r, &warsaw), Some(utc(2026, 3, 30, 0, 30)));
        // 02:30 happens twice on 2026-10-25: the first (00:30 UTC), and the next run is tomorrow's,
        // not the second 02:30.
        let first = next_run(&s, utc(2026, 10, 24, 12, 0), &warsaw).unwrap();
        assert_eq!(first, utc(2026, 10, 25, 0, 30));
        assert_eq!(next_run(&s, first, &warsaw), Some(utc(2026, 10, 26, 1, 30)));
    }

    #[test]
    fn intervals_keep_their_rhythm_and_skip_what_was_missed() {
        let s = Schedule::Interval { seconds: 3600 };
        assert_eq!(next_run(&s, 1000, &warsaw), Some(4600));
        // Due at 1000, found at 1000 + 2.5 intervals late: next is the one after the current slot.
        assert_eq!(
            advance(&s, 1000, 1000 + 9000, &warsaw),
            Some(1000 + 3 * 3600)
        );
        assert_eq!(advance(&s, 1000, 1005, &warsaw), Some(4600));
    }

    #[test]
    fn once_runs_only_while_ahead_and_webhooks_have_no_time() {
        let s = Schedule::Once {
            at: "2026-12-24T09:00:00+01:00".into(),
        };
        assert_eq!(
            next_run(&s, utc(2026, 12, 1, 0, 0), &warsaw),
            Some(utc(2026, 12, 24, 8, 0))
        );
        assert_eq!(next_run(&s, utc(2026, 12, 24, 8, 0), &warsaw), None);
        let hook = Schedule::Webhook {
            filters: vec![],
            dedupe: None,
            dedupe_ttl: None,
        };
        assert_eq!(next_run(&hook, 0, &warsaw), None);
    }

    #[test]
    fn the_title_date_is_the_local_one() {
        // 23:30 UTC on Dec 5 is already Dec 6 in Warsaw.
        assert_eq!(local_date(utc(2026, 12, 5, 23, 30), &warsaw), "2026-12-06");
    }

    /// R2-9: a stored interval of 0 (hand-edited database) neither divides by zero nor spins.
    #[test]
    fn an_interval_of_zero_is_a_minute() {
        let s = Schedule::Interval { seconds: 0 };
        assert_eq!(next_run(&s, 1000, &warsaw), Some(1060));
        assert_eq!(advance(&s, 1000, 1000 + 130, &warsaw), Some(1000 + 3 * 60));
    }

    /// R2-4: "08:00" read in Europe/Warsaw on a host whose own zone is UTC (the test names the
    /// zone, so the host's does not matter), across both DST changes of 2026.
    #[test]
    fn a_named_zone_decides_the_wall_clock_whatever_the_host_zone_is() {
        let Ok(z) = zone(Some("Europe/Warsaw")) else {
            eprintln!("no tzdata on this host, skipped");
            return;
        };
        let s = at("08:00", &[]);
        for (after, want) in [
            // Winter: 08:00 is 07:00 UTC (what T3 on the VPS recorded as last_run_at).
            (utc(2026, 12, 5, 8, 0), utc(2026, 12, 6, 7, 0)),
            (utc(2026, 12, 5, 6, 59), utc(2026, 12, 5, 7, 0)),
            // The day DST starts (Mar 29): 08:00 CEST is 06:00 UTC; the day before it is 07:00.
            (utc(2026, 3, 28, 7, 0), utc(2026, 3, 29, 6, 0)),
            (utc(2026, 3, 29, 6, 0), utc(2026, 3, 30, 6, 0)),
            // The day it ends (Oct 25): 08:00 CET is 07:00 UTC again.
            (utc(2026, 10, 24, 6, 0), utc(2026, 10, 25, 7, 0)),
        ] {
            assert_eq!(next_run(&s, after, &*z), Some(want), "{after}");
        }
        // The same wall clock in a zone ahead of UTC differs from UTC by the offset.
        let utc_zone = zone(Some("UTC")).unwrap();
        assert_eq!(
            next_run(&s, utc(2026, 12, 5, 0, 0), &*utc_zone),
            Some(utc(2026, 12, 5, 8, 0))
        );
        assert_eq!(
            format_in(utc(2026, 7, 1, 6, 0), &*z),
            "2026-07-01 08:00 +02:00"
        );
        assert!(zone(Some("Mars/Olympus")).is_err() && zone(Some("../x")).is_err());
    }
}
