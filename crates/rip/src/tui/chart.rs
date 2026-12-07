//! The charts of `/usage`, from what ripd already reports: each limit window's use against the
//! time that has gone by in it (is the account burning faster than the window passes?), and the
//! tokens of the open thread by kind. ratatui's own bars, so every terminal draws them, at 40
//! columns too. There is no history of usage over time in ripd; that is a decision for later.

use super::{
    theme as th,
    ui::{fmt_tokens, unix_secs},
};
use ratatui::{
    buffer::Buffer,
    layout::{Direction, Rect},
    text::Line,
    widgets::{Bar, BarChart, BarGroup, Widget},
};
use rip_proto::{Limit, Usage};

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

#[derive(Default)]
pub(super) struct Data {
    /// Two rows per window: use, then time gone by.
    pub windows: Vec<Row>,
    pub tokens: Vec<Row>,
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

fn short(window: &str) -> String {
    match window {
        "five_hour" => "5h".into(),
        "seven_day" => "7d".into(),
        w => w.replace('_', " "),
    }
}

/// The rows for `limits` (windows that have not ended) and `usage`; `now` in unix seconds.
pub(super) fn data(limits: &[Limit], usage: Option<&Usage>, now: i64) -> Data {
    let mut d = Data::default();
    for l in limits.iter().filter(|l| l.resets_at > now) {
        let used = l.used_pct.clamp(0.0, 100.0);
        let name = short(&l.window);
        let gone = length(&l.window)
            .map(|len| (100.0 * (1.0 - (l.resets_at - now) as f64 / len as f64)).clamp(0.0, 100.0));
        // A window that is used up faster than it passes is shown in the warning colour.
        let kind = if gone.is_some_and(|g| used > g + 10.0) {
            Kind::Ahead
        } else {
            Kind::Used
        };
        d.windows.push(Row {
            label: format!("{name} used"),
            value: used.round() as u64,
            text: format!("{used:.0}%"),
            kind,
        });
        if let Some(g) = gone {
            d.windows.push(Row {
                label: format!("{name} time"),
                value: g.round() as u64,
                text: format!("{g:.0}%"),
                kind: Kind::Time,
            });
        }
    }
    if let Some(u) = usage {
        for (label, n) in [
            ("input", u.input_tokens),
            ("output", u.output_tokens),
            ("cache read", u.cache_read_tokens),
            ("cache write", u.cache_write_tokens),
        ] {
            d.tokens.push(Row {
                label: label.into(),
                value: n,
                text: fmt_tokens(n),
                kind: Kind::Tokens,
            });
        }
    }
    d
}

/// The rows the charts need (titles included), or 0 when there is nothing to chart.
pub(super) fn height(d: &Data) -> u16 {
    let part = |n: usize| if n == 0 { 0 } else { n as u16 + 1 };
    part(d.windows.len()) + part(d.tokens.len())
}

fn bars(rows: &[Row], area: Rect, buf: &mut Buffer, max: Option<u64>) {
    let width = rows
        .iter()
        .map(|r| r.label.chars().count())
        .max()
        .unwrap_or(0);
    let bars: Vec<Bar> = rows
        .iter()
        .map(|r| {
            let color = match r.kind {
                Kind::Used => th::ACCENT,
                Kind::Ahead => th::WARNING,
                Kind::Time => th::MUTED,
                Kind::Tokens => th::SECONDARY,
            };
            Bar::default()
                .label(Line::styled(format!("{:>width$}", r.label), th::MUTED.fg()))
                .value(r.value)
                .text_value(r.text.clone())
                .style(color.fg())
                .value_style(th::TEXT.fg())
        })
        .collect();
    let mut chart = BarChart::default()
        .direction(Direction::Horizontal)
        .bar_width(1)
        .bar_gap(0)
        .data(BarGroup::default().bars(&bars));
    if let Some(m) = max {
        chart = chart.max(m);
    }
    chart.render(area, buf);
}

/// Draw the charts into `area` (`height(d)` rows or fewer, from the top).
pub(super) fn draw(buf: &mut Buffer, area: Rect, d: &Data) {
    let mut y = area.y;
    let mut part = |title: &str, rows: &[Row], max: Option<u64>| {
        if rows.is_empty() || y + 1 >= area.bottom() {
            return;
        }
        buf.set_stringn(
            area.x + 1,
            y,
            title,
            area.width as usize,
            th::SECONDARY.fg().bold(),
        );
        let h = (rows.len() as u16).min(area.bottom().saturating_sub(y + 1));
        bars(
            &rows[..h as usize],
            Rect::new(area.x + 1, y + 1, area.width.saturating_sub(2), h),
            buf,
            max,
        );
        y += 1 + h;
    };
    part("Limit windows: use and time gone by", &d.windows, Some(100));
    part("Tokens of this thread", &d.tokens, None);
}

/// The `now` the viewer charts at.
pub(super) fn now() -> i64 {
    unix_secs()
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
        let d = data(&[limit("five_hour", 90.0, 3600, now)], None, now);
        let rows: Vec<_> = d
            .windows
            .iter()
            .map(|r| (r.label.as_str(), r.value, r.kind))
            .collect();
        assert_eq!(
            rows,
            [("5h used", 90, Kind::Used), ("5h time", 80, Kind::Time)]
        );
        // 50% of a week used when 20% of it has gone by is ahead of time.
        let d = data(
            &[limit("seven_day", 50.0, 86400 * 7 * 8 / 10, now)],
            None,
            now,
        );
        assert_eq!(d.windows[0].kind, Kind::Ahead);
        assert_eq!(d.windows[1].value, 20);
    }

    #[test]
    fn ended_and_unknown_windows() {
        let now = 1_000_000;
        let d = data(
            &[
                limit("five_hour", 10.0, -5, now),
                limit("monthly", 30.0, 100, now),
            ],
            None,
            now,
        );
        // The ended one is gone; a window of unknown length has no time bar.
        assert_eq!(d.windows.len(), 1);
        assert_eq!(d.windows[0].label, "monthly used");
    }

    #[test]
    fn tokens_by_kind_and_the_height_they_need() {
        let u = Usage {
            input_tokens: 12,
            output_tokens: 3400,
            cache_read_tokens: 1_200_000,
            cache_write_tokens: 0,
            ..Default::default()
        };
        let d = data(&[], Some(&u), 0);
        assert_eq!(d.tokens.len(), 4);
        assert_eq!(d.tokens[2].value, 1_200_000);
        assert_eq!(height(&d), 5);
        assert_eq!(height(&Data::default()), 0);
    }

    #[test]
    fn it_draws_in_40_columns() {
        let now = 1_000_000;
        let d = data(&[limit("five_hour", 90.0, 3600, now)], None, now);
        let area = Rect::new(0, 0, 40, height(&d));
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &d);
        let text: String = (0..area.height)
            .map(|y| {
                (0..40)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        assert!(text.contains("5h used") && text.contains("90%"), "{text}");
        assert!(text.contains("5h time") && text.contains("80%"), "{text}");
    }
}
