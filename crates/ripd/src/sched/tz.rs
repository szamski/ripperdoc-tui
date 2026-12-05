//! IANA time zones from the system's TZif files (`/usr/share/zoneinfo/<name>`, RFC 8536), so a
//! routine can be read in `Europe/Warsaw` on a server whose own clock is UTC. Only what a schedule
//! needs: the offset from UTC at a unix time. The transitions of the file are used up to its last
//! one, and the POSIX rule of its footer (`CET-1CEST,M3.5.0,M10.5.0/3`) after that.
//! `localtime_r` is no help here: its zone is process-wide and read from `TZ` once.

use rip_proto::routine::{civil_from_days, days_from_civil, valid_tz_name};

const DIRS: &[&str] = &[
    "/usr/share/zoneinfo",
    "/usr/lib/zoneinfo",
    "/usr/share/lib/zoneinfo",
    "/var/db/timezone/zoneinfo",
];

pub struct Tz {
    /// Unix times of the transitions, and the type (offset in seconds, is DST) after each.
    times: Vec<i64>,
    idx: Vec<u8>,
    types: Vec<(i64, bool)>,
    rule: Option<Rule>,
}

/// A POSIX TZ rule: standard offset and, when DST exists, its offset and the instants it starts
/// and ends (offsets in seconds east of UTC).
#[derive(Debug, PartialEq)]
struct Rule {
    std: i64,
    dst: Option<(i64, Day, Day)>,
}

/// `Mm.w.d/time`: weekday `d` (0 = Sunday) number `w` (5 = last) of month `m`, at `time` seconds
/// of local clock time.
#[derive(Debug, PartialEq)]
struct Day {
    m: i64,
    w: i64,
    d: i64,
    time: i64,
}

impl Day {
    /// The unix time of this day in `year`, on a clock that is `off` seconds ahead of UTC.
    fn at(&self, year: i64, off: i64) -> i64 {
        let first = days_from_civil(year, self.m, 1);
        let wd = (first + 4).rem_euclid(7);
        let mut day = first + (self.d - wd).rem_euclid(7) + 7 * (self.w - 1);
        let (ny, nm) = if self.m == 12 {
            (year + 1, 1)
        } else {
            (year, self.m + 1)
        };
        if day >= days_from_civil(ny, nm, 1) {
            day -= 7;
        }
        day * 86_400 + self.time - off
    }
}

impl Rule {
    fn offset(&self, t: i64) -> i64 {
        let Some((dst, start, end)) = &self.dst else {
            return self.std;
        };
        let year = civil_from_days((t + self.std).div_euclid(86_400)).0;
        let (s, e) = (start.at(year, self.std), end.at(year, *dst));
        let in_dst = if s < e {
            (s..e).contains(&t)
        } else {
            !(e..s).contains(&t)
        };
        if in_dst { *dst } else { self.std }
    }
}

impl Tz {
    pub fn fixed(off: i64) -> Tz {
        Tz {
            times: vec![],
            idx: vec![],
            types: vec![(off, false)],
            rule: None,
        }
    }

    /// Seconds that the clocks of the zone are ahead of UTC at unix time `t`.
    pub fn offset(&self, t: i64) -> i64 {
        if let Some(r) = &self.rule
            && self.times.last().is_none_or(|last| t >= *last)
        {
            return r.offset(t);
        }
        match self.times.partition_point(|x| *x <= t) {
            // Before the first transition: the first standard-time type, as zic's readers do.
            0 => self.types.iter().find(|t| !t.1).unwrap_or(&self.types[0]).0,
            i => self.types[self.idx[i - 1] as usize].0,
        }
    }
}

/// The zone called `name` from the system's zoneinfo.
pub fn load(name: &str) -> Result<Tz, String> {
    if !valid_tz_name(name) {
        return Err(format!("not a time zone name: {name}"));
    }
    for d in DIRS {
        if let Ok(b) = std::fs::read(format!("{d}/{name}")) {
            return parse(&b).ok_or_else(|| format!("{d}/{name} is not a TZif file"));
        }
    }
    // A host without tzdata still knows UTC.
    if ["UTC", "Etc/UTC", "GMT", "Etc/GMT"].contains(&name) {
        return Ok(Tz::fixed(0));
    }
    Err(format!(
        "unknown time zone: {name} (no such file in /usr/share/zoneinfo; install tzdata)"
    ))
}

fn be(b: &[u8]) -> Option<i64> {
    let n = b.len();
    let v = b.iter().fold(0u64, |a, x| a << 8 | *x as u64);
    // Sign-extend from `n` bytes.
    Some(((v << (64 - 8 * n)) as i64) >> (64 - 8 * n))
}

/// `(version, [isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt])` of the header at `pos`.
fn header(b: &[u8], pos: usize) -> Option<(u8, [usize; 6])> {
    let h = b.get(pos..pos + 44)?;
    if &h[..4] != b"TZif" {
        return None;
    }
    let mut c = [0; 6];
    for (i, c) in c.iter_mut().enumerate() {
        *c = be(&h[20 + 4 * i..24 + 4 * i])? as usize;
    }
    Some((h[4], c))
}

fn parse(b: &[u8]) -> Option<Tz> {
    let (ver, c) = header(b, 0)?;
    let (mut pos, mut tsize, mut c) = (0, 4, c);
    if ver >= b'2' {
        // Skip the 32-bit block: the 64-bit one that follows is the same data, wider.
        let [isut, isstd, leap, time, typ, chr] = c;
        pos = 44 + time * 4 + time + typ * 6 + chr + leap * 8 + isstd + isut;
        c = header(b, pos)?.1;
        tsize = 8;
    }
    let [isut, isstd, leap, time, typ, chr] = c;
    let mut p = pos + 44;
    let times = (0..time)
        .map(|i| be(b.get(p + i * tsize..p + (i + 1) * tsize)?))
        .collect::<Option<Vec<_>>>()?;
    p += time * tsize;
    let idx = b.get(p..p + time)?.to_vec();
    p += time;
    let types = (0..typ)
        .map(|i| {
            let t = b.get(p + i * 6..p + i * 6 + 6)?;
            Some((be(&t[..4])?, t[4] != 0))
        })
        .collect::<Option<Vec<_>>>()?;
    if types.is_empty() || idx.iter().any(|i| *i as usize >= types.len()) {
        return None;
    }
    p += typ * 6 + chr + leap * (tsize + 4) + isstd + isut;
    let rule = (tsize == 8 && b.get(p) == Some(&b'\n'))
        .then(|| {
            let end = b[p + 1..].iter().position(|c| *c == b'\n')?;
            parse_posix(std::str::from_utf8(&b[p + 1..p + 1 + end]).ok()?)
        })
        .flatten();
    Some(Tz {
        times,
        idx,
        types,
        rule,
    })
}

/// `CET-1CEST,M3.5.0,M10.5.0/3`. Only the `Mm.w.d` form of the rules (what every current zone
/// uses); anything else is no rule, and the zone then stays on its last transition.
fn parse_posix(s: &str) -> Option<Rule> {
    let mut c = Cur {
        s: s.as_bytes(),
        i: 0,
    };
    c.name()?;
    let std = -c.offset()?;
    if c.eof() {
        return Some(Rule { std, dst: None });
    }
    c.name()?;
    let dst = if c.eof() || c.peek() == Some(b',') {
        std + 3600
    } else {
        -c.offset()?
    };
    // No rules after the DST name: POSIX leaves it to the system (US rules).
    let (start, end) = if c.eof() {
        (c.rule("M3.2.0")?, c.rule("M11.1.0")?)
    } else {
        c.eat(b',')?;
        let start = c.rule_here()?;
        c.eat(b',')?;
        (start, c.rule_here()?)
    };
    c.eof().then_some(Rule {
        std,
        dst: Some((dst, start, end)),
    })
}

struct Cur<'a> {
    s: &'a [u8],
    i: usize,
}

impl Cur<'_> {
    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, b: u8) -> Option<()> {
        (self.peek() == Some(b)).then(|| self.i += 1)
    }

    /// `CET` or `<+03>`.
    fn name(&mut self) -> Option<()> {
        let from = self.i;
        if self.eat(b'<').is_some() {
            while self.peek()? != b'>' {
                self.i += 1;
            }
            self.i += 1;
        } else {
            while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                self.i += 1;
            }
        }
        (self.i - from >= 3).then_some(())
    }

    fn num(&mut self) -> Option<i64> {
        let from = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[from..self.i])
            .ok()?
            .parse()
            .ok()
    }

    /// `[+-]hh[:mm[:ss]]` in seconds.
    fn offset(&mut self) -> Option<i64> {
        let sign = match self.peek()? {
            b'-' => {
                self.i += 1;
                -1
            }
            b'+' => {
                self.i += 1;
                1
            }
            _ => 1,
        };
        let mut t = self.num()? * 3600;
        for unit in [60, 1] {
            if self.eat(b':').is_none() {
                break;
            }
            t += self.num()? * unit;
        }
        Some(sign * t)
    }

    fn rule_here(&mut self) -> Option<Day> {
        self.eat(b'M')?;
        let m = self.num()?;
        self.eat(b'.')?;
        let w = self.num()?;
        self.eat(b'.')?;
        let d = self.num()?;
        let time = if self.eat(b'/').is_some() {
            self.offset()?
        } else {
            7200
        };
        ((1..=12).contains(&m) && (1..=5).contains(&w) && (0..=6).contains(&d)).then_some(Day {
            m,
            w,
            d,
            time,
        })
    }

    fn rule(&mut self, text: &str) -> Option<Day> {
        Cur {
            s: text.as_bytes(),
            i: 0,
        }
        .rule_here()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60
    }

    #[test]
    fn a_posix_rule_switches_at_the_instants_europe_warsaw_does() {
        let r = parse_posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        // 2026: DST from 01:00 UTC on Mar 29 to 01:00 UTC on Oct 25.
        for (t, want) in [
            (utc(2026, 3, 29, 0, 59) + 59, 3600),
            (utc(2026, 3, 29, 1, 0), 7200),
            (utc(2026, 10, 25, 0, 59) + 59, 7200),
            (utc(2026, 10, 25, 1, 0), 3600),
            (utc(2026, 12, 5, 12, 0), 3600),
            (utc(2026, 7, 1, 0, 0), 7200),
            // The last Sunday is the 25th in October 2026 but the 26th in 2025.
            (utc(2025, 10, 26, 0, 59) + 59, 7200),
            (utc(2025, 10, 26, 1, 0), 3600),
        ] {
            assert_eq!(r.offset(t), want, "{t}");
        }
        // Southern hemisphere (DST over New Year), a zone with a name in angle brackets.
        let s = parse_posix("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(s.offset(utc(2026, 1, 15, 0, 0)), 39_600);
        assert_eq!(s.offset(utc(2026, 7, 15, 0, 0)), 36_000);
        assert_eq!(parse_posix("<+0330>-3:30").unwrap().std, 12_600);
        assert_eq!(parse_posix("EST5EDT,J1,J2"), None);
    }

    /// The real file of the host, on a host whose own zone is anything (this does not read `TZ`).
    #[test]
    fn europe_warsaw_from_the_system_file_in_the_past_the_present_and_beyond_its_transitions() {
        let Ok(z) = load("Europe/Warsaw") else {
            eprintln!("no tzdata on this host, skipped");
            return;
        };
        for (t, want) in [
            (utc(2026, 3, 29, 0, 59) + 59, 3600),
            (utc(2026, 3, 29, 1, 0), 7200),
            (utc(2026, 10, 25, 1, 0), 3600),
            (utc(2026, 12, 5, 0, 0), 3600),
            (utc(2027, 6, 1, 0, 0), 7200),
            // Past the 2037 end of a "fat" file, and before the zone had DST at all.
            (utc(2050, 7, 1, 0, 0), 7200),
            (utc(2050, 1, 1, 0, 0), 3600),
            (utc(1990, 7, 1, 0, 0), 7200),
            (utc(1960, 1, 1, 0, 0), 3600),
        ] {
            assert_eq!(z.offset(t), want, "{t}");
        }
        assert_eq!(load("UTC").unwrap().offset(utc(2026, 7, 1, 0, 0)), 0);
        assert!(load("Mars/Olympus").is_err());
        assert!(load("../../etc/passwd").is_err());
    }
}
