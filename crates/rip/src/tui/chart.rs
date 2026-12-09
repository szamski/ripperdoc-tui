//! The bars of `/usage`, from what ripd already reports: each limit window's use against the time
//! that has gone by in it (is the account burning faster than the window passes?), and the tokens
//! of the open thread by kind. Plain `▆▂` cells in lines, so they scroll with the text and every
//! terminal draws them, at 40 columns too. The history (`usage.history` of ripd) is drawn the same
//! way: a bar per day, a sparkline of the last 24 hours (the eight block heights of ratatui's
//! `Sparkline`, as text so it scrolls), a bar per model and a sparkline of each limit window's use
//! over its period. Grok Build has no such chart (its usage modal is the allowance bar only).
//!
//! The bar is Grok Build's allowance bar (`xai-grok-pager/src/views/usage_modal.rs`
//! `allowance_lines`, Apache-2.0): a filled part, a dim rest, the percentage after it.

use super::{
    theme as th,
    ui::{clip, fmt_tokens},
};
use ratatui::{
    symbols::bar::NINE_LEVELS as BARS,
    text::{Line, Span},
};
use rip_proto::{Limit, Usage, usage::History, usage::LimitSample};
use unicode_width::UnicodeWidthStr;

/// One bar's worth: the label and the value with the text it shows.
pub(super) struct Row {
    pub label: String,
    pub value: u64,
    pub text: String,
    /// Which colour role: the use of a window that runs ahead of time, the rest.
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Used,
    Ahead,
    Time,
    Tokens,
}

/// Seconds a window lasts, by its name (`five_hour`, `seven_day`, `seven_day_opus`).
fn length(window: &str) -> Option<i64> {
    if window.contains("five_hour") {
        Some(5 * 3600)
    } else if window.contains("seven_day") {
        Some(7 * 86400)
    } else {
        None
    }
}

/// What a window is called in `/usage`: Claude Code's own names for the limits (`five_hour` the
/// 5-hour limit, `seven_day` the weekly one, `seven_day_opus` / `_sonnet` / `_overage_included`
/// the weekly limit of that model, `overage` the usage credit).
pub(super) fn short(window: &str) -> String {
    match window {
        "five_hour" => "Session (5h)".into(),
        "seven_day" => "Weekly · all models".into(),
        "overage" => "Usage credit".into(),
        w => match w.strip_prefix("seven_day_") {
            Some(m) => format!("Weekly · {}", model(m)),
            None => capital(&w.replace('_', " ")),
        },
    }
}

/// [`short`] for the header, where every column counts: `5h`, `week`, the model, `credit`.
pub(super) fn tag(window: &str) -> String {
    match window {
        "five_hour" => "5h".into(),
        "seven_day" => "week".into(),
        "overage" => "credit".into(),
        w => w
            .strip_prefix("seven_day_")
            .map_or_else(|| w.replace('_', " "), model),
    }
}

/// The model of a `seven_day_<model>` window: `overage_included` is the Fable limit.
fn model(m: &str) -> String {
    match m {
        "overage_included" => "Fable".into(),
        m => capital(&m.replace('_', " ")),
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// The widest the filled-and-empty part of a bar gets.
const BAR: usize = 30;

/// The use and the time gone by of one window (`now` in unix seconds): two rows, or one when the
/// window's length is not known.
pub(super) fn window_rows(l: &Limit, now: i64) -> Vec<Row> {
    let used = l.used_pct.clamp(0.0, 100.0);
    let gone = length(&l.window)
        .map(|len| (100.0 * (1.0 - (l.resets_at - now) as f64 / len as f64)).clamp(0.0, 100.0));
    // A window that is used up faster than it passes is shown in the warning colour.
    let kind = if gone.is_some_and(|g| used > g + 10.0) {
        Kind::Ahead
    } else {
        Kind::Used
    };
    let mut rows = vec![Row {
        label: "used".into(),
        value: used.round() as u64,
        text: format!("{used:.0}%"),
        kind,
    }];
    if let Some(g) = gone {
        rows.push(Row {
            label: "elapsed".into(),
            value: g.round() as u64,
            text: format!("{g:.0}%"),
            kind: Kind::Time,
        });
    }
    rows
}

/// The tokens of a thread by kind. A kind at 0 is left out: the agent does not report it (or has
/// not yet), and an empty bar would say it used none.
pub(super) fn token_rows(u: &Usage) -> Vec<Row> {
    [
        ("input", u.input_tokens),
        ("output", u.output_tokens),
        ("cache read", u.cache_read_tokens),
        ("cache write", u.cache_write_tokens),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(label, n)| Row {
        label: label.into(),
        value: n,
        text: fmt_tokens(n),
        kind: Kind::Tokens,
    })
    .collect()
}

/// The glyphs of a bar and of its track: the lower part of the cell, not all of it, so the bars of
/// two rows under each other have a gap between them instead of merging into one block (a block
/// element fills its part of the cell exactly, in the terminals the TUI is made for); the track is
/// a thin line under where the bar goes on.
const LEVEL: &str = "▆";
const TRACK: &str = "▂";

/// `▆▆▆▆▂▂▂▂▂▂` of `w` cells: `pct` (0..100) of them in `fill`, the rest the track, dim.
pub(super) fn meter(pct: f64, w: usize, fill: th::Role) -> Vec<Span<'static>> {
    let on = ((pct.clamp(0.0, 100.0) / 100.0) * w as f64).round() as usize;
    vec![
        Span::styled(LEVEL.repeat(on.min(w)), fill.fg()),
        Span::styled(TRACK.repeat(w - on.min(w)), th::BORDER_FOCUS.fg()),
    ]
}

/// `rows` as lines of `w` columns: `label ▆▆▆▆▂▂▂▂  text`, the labels and the texts aligned. A
/// bar is scaled to `max` (a percentage: 100), or to the biggest row. The label column is `label_w`
/// at least.
pub(super) fn rows(rows: &[Row], w: usize, max: Option<u64>, label_w: usize) -> Vec<Line<'static>> {
    let lw = rows
        .iter()
        .map(|r| r.label.width())
        .max()
        .unwrap_or(0)
        .max(label_w);
    let tw = rows.iter().map(|r| r.text.width()).max().unwrap_or(0);
    let top = max.unwrap_or_else(|| rows.iter().map(|r| r.value).max().unwrap_or(1).max(1));
    // Label, blank, bar, two blanks, text.
    let bar = w.saturating_sub(lw + tw + 3).clamp(4, BAR);
    rows.iter()
        .map(|r| {
            let fill = match r.kind {
                Kind::Used | Kind::Tokens => th::ACCENT,
                Kind::Ahead => th::WARNING,
                Kind::Time => th::SECONDARY,
            };
            // The use of a window says in its own colour how it stands.
            let text = match r.kind {
                Kind::Used | Kind::Ahead => fill,
                _ => th::SECONDARY,
            };
            let mut spans = vec![Span::styled(format!("{:<lw$} ", r.label), th::MUTED.fg())];
            // A quiet day (a kind that is never 0 otherwise) has no bar, only its dash.
            if r.value == 0 && r.kind == Kind::Tokens {
                spans.push(Span::raw(" ".repeat(bar)));
            } else {
                spans.extend(meter(r.value as f64 * 100.0 / top as f64, bar, fill));
            }
            spans.push(Span::styled(format!("  {:>tw$}", r.text), text.fg()));
            Line::from(spans)
        })
        .collect()
}

/// `opus-5.5` for `claude-opus-5-5`: the id without the vendor, the version dotted.
pub(super) fn short_model(id: &str) -> String {
    let id = id.strip_prefix("claude-").unwrap_or(id);
    let b: Vec<char> = id.chars().collect();
    b.iter()
        .enumerate()
        .map(|(i, c)| {
            let digits = i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit();
            if *c == '-' && digits && b[i + 1].is_ascii_digit() {
                '.'
            } else {
                *c
            }
        })
        .collect()
}

/// When a window that ends at `at` resets, as `now` sees it: the time of day within a day, else
/// the weekday (`14:20`, `Mon`), in the zone `tz` seconds east of UTC.
pub(super) fn reset_at(at: i64, now: i64, tz: i32) -> String {
    let local = at + i64::from(tz);
    if at - now < 86400 {
        let s = local.rem_euclid(86400);
        format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
    } else {
        const WEEK: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        WEEK[civil(at, tz).0].into()
    }
}

// ---- history ------------------------------------------------------------------------------------

/// How many days the day bars show.
pub(super) const DAYS: i64 = 14;
/// Cells of the sparkline of the last 24 hours: one an hour.
pub(super) const HOURS: usize = 24;
/// The models listed before `+N more`.
const MODELS: usize = 5;

/// Nothing recorded yet.
pub(super) fn is_empty(h: &History) -> bool {
    h.days.is_empty() && h.hours.is_empty() && h.models.is_empty() && h.limits.is_empty()
}

/// Weekday (0 is Sunday) and day of the month of a unix second at `tz` seconds east of UTC.
fn civil(ts: i64, tz: i32) -> (usize, i64) {
    let days = (ts + i64::from(tz)).div_euclid(86400);
    // Howard Hinnant's `civil_from_days`, for the day of the month.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    (
        (days + 4).rem_euclid(7) as usize,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

/// Input and output tokens: what the bars count (the cache is far bigger and says less).
fn io(s: &rip_proto::usage::Spend) -> u64 {
    s.input + s.output
}

/// One row for each of the last `DAYS` days up to the day of `now` (a quiet day is an empty bar),
/// and the cache reads and writes of those days.
pub(super) fn day_rows(h: &History, now: i64, tz: i32) -> (Vec<Row>, (u64, u64)) {
    let today = (now + i64::from(tz)).div_euclid(86400);
    let mut cache = (0, 0);
    let rows = (0..DAYS)
        .map(|k| {
            let day = today - (DAYS - 1 - k);
            let mut n = 0;
            for b in h
                .days
                .iter()
                .filter(|b| (b.start + i64::from(tz)).div_euclid(86400) == day)
            {
                n += io(&b.spend);
                cache = (cache.0 + b.spend.cache_read, cache.1 + b.spend.cache_write);
            }
            const WEEK: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            let (wd, d) = civil(day * 86400, 0);
            Row {
                label: if k == DAYS - 1 {
                    "today".into()
                } else {
                    format!("{} {d:>2}", WEEK[wd])
                },
                value: n,
                text: if n == 0 { "–".into() } else { fmt_tokens(n) },
                kind: Kind::Tokens,
            }
        })
        .collect();
    (rows, cache)
}

/// The block that stands for `v` of `max` (`1..=8` eighths), nothing for 0.
fn block(v: f64, max: f64) -> &'static str {
    let all = [
        BARS.one_eighth,
        BARS.one_quarter,
        BARS.three_eighths,
        BARS.half,
        BARS.five_eighths,
        BARS.three_quarters,
        BARS.seven_eighths,
        BARS.full,
    ];
    let i = ((v / max.max(f64::MIN_POSITIVE)) * 8.0)
        .ceil()
        .clamp(1.0, 8.0) as usize;
    all[i - 1]
}

/// A sparkline: a cell for each value, scaled to `max`. `None` is a cell with nothing to say (not
/// yet, or before anything was known), 0 a dim low line, anything else its height, at least a
/// notch above the dim one so the quiet hours and the busy ones read apart.
pub(super) fn spark(values: &[Option<f64>], max: f64, fill: th::Role) -> Vec<Span<'static>> {
    values
        .iter()
        .map(|v| match v {
            None => Span::raw(" "),
            Some(v) if *v <= 0.0 => Span::styled(BARS.one_eighth, th::DIM.fg()),
            Some(v) => {
                let mut b = block(*v, max);
                if b == BARS.one_eighth {
                    b = BARS.one_quarter;
                }
                Span::styled(b, fill.fg())
            }
        })
        .collect()
}

/// The input and output tokens of each of the last `HOURS` hours up to the hour of `now`, and
/// their sum.
pub(super) fn hour_cells(h: &History, now: i64, tz: i32) -> (Vec<Option<f64>>, u64) {
    let this = (now + i64::from(tz)).div_euclid(3600);
    let mut total = 0;
    let cells = (0..HOURS as i64)
        .map(|k| {
            let hour = this - (HOURS as i64 - 1 - k);
            let n: u64 = h
                .hours
                .iter()
                .filter(|b| (b.start + i64::from(tz)).div_euclid(3600) == hour)
                .map(|b| io(&b.spend))
                .sum();
            total += n;
            Some(n as f64)
        })
        .collect();
    (cells, total)
}

/// `Last 14 days`, a bar two cells wide for each day (today's in the accent of keys) and the
/// initial of its weekday under it; the cache of those days is returned with the lines.
pub(super) fn day_chart(h: &History, now: i64, tz: i32) -> (Vec<Line<'static>>, (u64, u64)) {
    let (days, cache) = day_rows(h, now, tz);
    let today = (now + i64::from(tz)).div_euclid(86400);
    let max = days.iter().map(|r| r.value).max().unwrap_or(0) as f64;
    let (mut bars, mut names) = (vec![Span::raw("  ")], vec![Span::raw("  ")]);
    for (k, r) in days.iter().enumerate() {
        let last = k as i64 == DAYS - 1;
        let fill = if last { th::MARK } else { th::ACCENT };
        for s in spark(&[Some(r.value as f64)], max, fill) {
            bars.push(Span::styled(s.content.repeat(2), s.style));
        }
        let wd = civil((today - (DAYS - 1 - k as i64)) * 86400, 0).0;
        let initial = ["S", "M", "T", "W", "T", "F", "S"][wd];
        names.push(Span::styled(
            format!("{initial} "),
            if last { th::MARK } else { th::MUTED }.fg(),
        ));
    }
    let head = Line::styled(format!("  Last {DAYS} days"), th::MUTED.fg());
    (vec![head, Line::from(bars), Line::from(names)], cache)
}

/// `Last 24 hours · 31K tokens`, a bar for each hour and the hour of the day under every sixth.
pub(super) fn hour_chart(h: &History, now: i64, tz: i32) -> Vec<Line<'static>> {
    let (cells, total) = hour_cells(h, now, tz);
    let max = cells.iter().flatten().fold(0.0, |m: f64, v| m.max(*v));
    let this = (now + i64::from(tz)).div_euclid(3600);
    let mut axis = vec![' '; HOURS + 1];
    for k in 0..HOURS - 1 {
        let hour = (this - (HOURS - 1 - k) as i64).rem_euclid(24);
        if hour % 6 == 0 {
            for (i, c) in format!("{hour:02}").chars().enumerate() {
                axis[k + i] = c;
            }
        }
    }
    vec![
        Line::styled(
            format!("Last 24 hours · {} tokens", fmt_tokens(total)),
            th::MUTED.fg(),
        ),
        Line::from(spark(&cells, max, th::ACCENT)),
        Line::styled(axis.into_iter().collect::<String>(), th::MUTED.fg()),
    ]
}

/// `by model  opus-5.5 ██████████ 72%   sonnet-5.5 ███ 21%`: each model's share of the input and
/// output, its bar scaled to the biggest, as many as fit in `w`.
pub(super) fn model_line(h: &History, w: usize) -> Option<Line<'static>> {
    let all: Vec<_> = h.models.iter().filter(|m| io(&m.spend) > 0).collect();
    let (total, top) = (
        all.iter().map(|m| io(&m.spend)).sum::<u64>(),
        all.iter().map(|m| io(&m.spend)).max()?,
    );
    let series = [th::ACCENT, th::ATTENTION, th::MARK, th::OK, th::SECONDARY];
    let mut spans = vec![Span::styled("  by model  ", th::MUTED.fg())];
    let mut used = spans[0].width();
    for (i, m) in all.iter().take(MODELS).enumerate() {
        let n = io(&m.spend);
        let cells = ((n * 10 + top / 2) / top).clamp(1, 10) as usize;
        let (name, pct) = (
            clip(&short_model(&m.model), 18),
            format!(" {}%", (n * 100 + total / 2) / total),
        );
        let gap = if i > 0 { "   " } else { "" };
        let need = gap.width() + name.width() + 1 + cells + pct.width();
        if used + need > w {
            break;
        }
        used += need;
        spans.push(Span::raw(format!("{gap}{name} ")));
        spans.push(Span::styled(
            "█".repeat(cells),
            series[i % series.len()].fg(),
        ));
        spans.push(Span::styled(pct, th::SECONDARY.fg()));
    }
    (spans.len() > 1).then(|| Line::from(spans))
}

/// A bar for each of the biggest models by input and output, and how many more there are.
pub(super) fn model_rows(h: &History) -> (Vec<Row>, usize) {
    let rows = h
        .models
        .iter()
        .filter(|m| io(&m.spend) > 0)
        .take(MODELS)
        .map(|m| Row {
            label: clip(&m.model, 18),
            value: io(&m.spend),
            text: fmt_tokens(io(&m.spend)),
            kind: Kind::Tokens,
        })
        .collect();
    let more = h.models.iter().filter(|m| io(&m.spend) > 0).count();
    (rows, more.saturating_sub(MODELS))
}

/// How full the window of `l` was over its period, `w` cells from its start to its end (a window
/// of unknown length: from its first sample to `now`): the last sample at or before the end of each
/// cell, nothing before the first sample or after `now`. `None` when there is no sample of this
/// run of the window.
pub(super) fn trend(
    l: &Limit,
    samples: &[LimitSample],
    now: i64,
    w: usize,
) -> Option<Vec<Option<f64>>> {
    let s: Vec<&LimitSample> = samples
        .iter()
        .filter(|s| s.provider == l.provider && s.window == l.window && s.resets_at == l.resets_at)
        .collect();
    let first = s.first()?.ts;
    let (from, to) = match length(&l.window) {
        Some(len) => (l.resets_at - len, l.resets_at),
        None => (first, now.max(first + 1)),
    };
    let mut at = 0;
    let mut cur = None;
    Some(
        (0..w as i64)
            .map(|i| {
                let (start, end) = (
                    from + (to - from) * i / w as i64,
                    from + (to - from) * (i + 1) / w as i64,
                );
                while at < s.len() && s[at].ts <= end {
                    cur = Some(s[at].used_pct);
                    at += 1;
                }
                cur.filter(|_| start < now)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit(window: &str, used: f64, resets_in: i64, now: i64) -> Limit {
        Limit {
            provider: "claude".into(),
            window: window.into(),
            used_pct: used,
            resets_at: now + resets_in,
            status: "allowed".into(),
            overage: false,
        }
    }

    #[test]
    fn a_window_gets_its_use_and_the_time_gone_by() {
        let now = 1_000_000;
        // 1h of the 5h window is left: 80% of it has gone by; 90% is used, ahead of the time.
        let d = window_rows(&limit("five_hour", 90.0, 3600, now), now);
        let rows: Vec<_> = d
            .iter()
            .map(|r| (r.label.as_str(), r.value, r.kind))
            .collect();
        assert_eq!(
            rows,
            [("used", 90, Kind::Used), ("elapsed", 80, Kind::Time)]
        );
        // 50% of a week used when 20% of it has gone by is ahead of time.
        let d = window_rows(&limit("seven_day", 50.0, 86400 * 7 * 8 / 10, now), now);
        assert_eq!(d[0].kind, Kind::Ahead);
        assert_eq!(d[1].value, 20);
        // A window of unknown length has no time bar.
        assert_eq!(window_rows(&limit("monthly", 30.0, 100, now), now).len(), 1);
    }

    #[test]
    fn windows_are_named_as_claude_code_names_them() {
        for (w, long, tag_) in [
            ("five_hour", "Session (5h)", "5h"),
            ("seven_day", "Weekly · all models", "week"),
            ("seven_day_opus", "Weekly · Opus", "Opus"),
            ("seven_day_sonnet", "Weekly · Sonnet", "Sonnet"),
            ("seven_day_overage_included", "Weekly · Fable", "Fable"),
            ("overage", "Usage credit", "credit"),
        ] {
            assert_eq!((short(w).as_str(), tag(w).as_str()), (long, tag_), "{w}");
        }
        assert_eq!(short("monthly"), "Monthly");
    }

    #[test]
    fn tokens_by_kind() {
        let u = Usage {
            input_tokens: 12,
            output_tokens: 3400,
            cache_read_tokens: 1_200_000,
            cache_write_tokens: 0,
            ..Default::default()
        };
        let d = token_rows(&u);
        // Cache write is 0: not reported, so not drawn as an empty bar.
        assert_eq!(d.len(), 3);
        assert_eq!(d[2].value, 1_200_000);
        assert!(token_rows(&Usage::default()).is_empty());
    }

    #[test]
    fn a_bar_fills_its_share_and_never_overflows() {
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        let r = rows(
            &[Row {
                label: "used".into(),
                value: 50,
                text: "50%".into(),
                kind: Kind::Used,
            }],
            40,
            Some(100),
            0,
        );
        let t = text(&r[0]);
        assert_eq!(t.matches('█').count(), t.matches('░').count(), "{t}");
        assert!(t.width() <= 40 && t.ends_with("50%"), "{t}");
        // 40 columns, a long label, a value beyond the scale: still within the width.
        let r = rows(
            &[Row {
                label: "cache write".into(),
                value: 900,
                text: "1.2M".into(),
                kind: Kind::Tokens,
            }],
            24,
            Some(100),
            0,
        );
        assert!(text(&r[0]).width() <= 24, "{}", text(&r[0]));
    }
}
