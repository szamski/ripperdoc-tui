//! The bars of `/usage`, from what ripd already reports: each limit window's use against the time
//! that has gone by in it (is the account burning faster than the window passes?), and the tokens
//! of the open thread by kind. Plain `█░` cells in lines, so they scroll with the text and every
//! terminal draws them, at 40 columns too. There is no history of usage over time in ripd; that is
//! a decision for later.
//!
//! The bar is Grok Build's allowance bar (`xai-grok-pager/src/views/usage_modal.rs`
//! `allowance_lines`, Apache-2.0): a filled part, a dim rest, the percentage after it.

use super::{theme as th, ui::fmt_tokens};
use ratatui::text::{Line, Span};
use rip_proto::{Limit, Usage};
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

pub(super) fn short(window: &str) -> String {
    match window {
        "five_hour" => "5h".into(),
        "seven_day" => "7d".into(),
        w => w.replace('_', " "),
    }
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
            label: "time".into(),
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

/// `█████░░░░░` of `w` cells: `pct` (0..100) of them filled in `fill`, the rest dim.
pub(super) fn meter(pct: f64, w: usize, fill: th::Role) -> Vec<Span<'static>> {
    let on = ((pct.clamp(0.0, 100.0) / 100.0) * w as f64).round() as usize;
    vec![
        Span::styled("█".repeat(on.min(w)), fill.fg()),
        Span::styled("░".repeat(w - on.min(w)), th::DIM.fg()),
    ]
}

/// `rows` as lines of `w` columns: `label ██████░░░░ text`, the labels and the texts aligned. A
/// bar is scaled to `max` (a percentage: 100), or to the biggest row.
pub(super) fn rows(rows: &[Row], w: usize, max: Option<u64>) -> Vec<Line<'static>> {
    let lw = rows.iter().map(|r| r.label.width()).max().unwrap_or(0);
    let tw = rows.iter().map(|r| r.text.width()).max().unwrap_or(0);
    let top = max.unwrap_or_else(|| rows.iter().map(|r| r.value).max().unwrap_or(1).max(1));
    // Label, blank, bar, blank, text.
    let bar = w.saturating_sub(lw + tw + 2).clamp(4, BAR);
    rows.iter()
        .map(|r| {
            let fill = match r.kind {
                Kind::Used => th::ACCENT,
                Kind::Ahead => th::WARNING,
                Kind::Time => th::MUTED,
                Kind::Tokens => th::SECONDARY,
            };
            let mut spans = vec![Span::styled(format!("{:<lw$} ", r.label), th::MUTED.fg())];
            spans.extend(meter(r.value as f64 * 100.0 / top as f64, bar, fill));
            spans.push(Span::styled(format!(" {:>tw$}", r.text), th::TEXT.fg()));
            Line::from(spans)
        })
        .collect()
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
        assert_eq!(rows, [("used", 90, Kind::Used), ("time", 80, Kind::Time)]);
        // 50% of a week used when 20% of it has gone by is ahead of time.
        let d = window_rows(&limit("seven_day", 50.0, 86400 * 7 * 8 / 10, now), now);
        assert_eq!(d[0].kind, Kind::Ahead);
        assert_eq!(d[1].value, 20);
        // A window of unknown length has no time bar.
        assert_eq!(window_rows(&limit("monthly", 30.0, 100, now), now).len(), 1);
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
        );
        assert!(text(&r[0]).width() <= 24, "{}", text(&r[0]));
    }
}
