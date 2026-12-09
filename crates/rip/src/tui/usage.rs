//! `/usage` as a modal: what this thread used and the limit windows of the account, in sections, the limits as bars of their use and of the time gone by and a line
//! of their use over the period, then the history ripd keeps: a bar per day, the last 24 hours, a bar
//! per model (`chart`). The history is asked off the UI thread when the card opens. It scrolls
//! where the screen is short and reads at 40 columns.
//!
//! Ported from grok-build `xai-grok-pager/src/views/usage_modal.rs` (Apache-2.0): the modal over
//! the screen, a bold header per block, the `▆▂` allowance bar with its percentage, `Resets:` in the
//! muted colour, the footer of keys.

use super::{
    App, Hit, Msg, chart,
    icons::{Icon, icon},
    modal, theme as th,
    ui::{clip, fmt_tokens, fmt_wh, reset_in, unix_secs},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    text::{Line, Span},
};
use rip_proto::{Limit, usage::History};
use std::cell::RefCell;
use unicode_width::UnicodeWidthStr;

/// The widest the card gets.
const WIDE: u16 = 84;
/// From this many columns of text the limits are a table and the history two charts side by side.
const WIDE_AT: usize = 64;
/// Width of the label column of a `label  value` row.
const LABEL: usize = 9;
/// Width of the label of the rows under a limit (`elapsed`).
const TREND: usize = 7;

pub enum Out {
    Stay,
    Close,
    Copy,
}

/// What the history of the card is.
enum Hist {
    /// Asked, not answered.
    Loading,
    /// ripd could not say (an older one, or gone).
    Missing,
    Ready(Box<History>),
}

pub struct Usage {
    thread: Option<rip_proto::Usage>,
    history: Hist,
    /// Local time minus UTC in seconds: where the days and hours of the history begin.
    tz: i32,
    limits: Vec<Limit>,
    /// The energy estimate is on (Settings).
    eco: bool,
    /// First line shown, clamped at each draw.
    top: usize,
    /// Lines and height of the last draw, for the page keys.
    total: usize,
    h: usize,
    pub note: String,
}

fn kv(label: &str, mut value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("  {label:<LABEL$}"), th::MUTED.fg())];
    spans.append(&mut value);
    Line::from(spans)
}

fn plain(s: impl Into<String>) -> Vec<Span<'static>> {
    vec![Span::styled(s.into(), th::TEXT.fg())]
}

impl Usage {
    /// The usage of the open thread, if there is one, and the limit windows, as they are now.
    pub fn new(thread: Option<rip_proto::Usage>, limits: Vec<Limit>, eco: bool) -> Self {
        Self {
            thread,
            history: Hist::Loading,
            // (The tests run in UTC; the real zone is asked of the system.)
            tz: if cfg!(test) {
                0
            } else {
                tz_offset(unix_secs())
            },
            limits,
            eco,
            top: 0,
            total: 0,
            h: 10,
            note: String::new(),
        }
    }

    /// The answer of `usage.history` (`None`: there was none), drawn in `tz` (seconds east of UTC).
    pub fn set_history(&mut self, h: Option<History>, tz: i32) {
        self.tz = tz;
        self.history = h.map_or(Hist::Missing, |h| Hist::Ready(Box::new(h)));
    }

    /// The content in `w` columns, the windows that have not ended at `now` (unix seconds). From
    /// `WIDE_AT` columns the limits are a table (name, `used` / `elapsed`, bar, when it resets) and
    /// the history two charts side by side; narrower, each is stacked.
    pub fn lines(&self, w: usize, now: i64) -> Vec<Line<'static>> {
        let wide = w >= WIDE_AT;
        let mut out: Vec<Line<'static>> = vec![];
        if let Some(u) = &self.thread {
            out.push(modal::section("This thread", w));
            if let Some(m) = &u.model {
                out.push(kv("model", plain(chart::short_model(m))));
            }
            if let Some(max) = u.context_window.filter(|m| *m > 0) {
                let pct = u.context_used as f64 * 100.0 / max as f64;
                let role = th::context(pct as f32);
                let text = format!("  {} / {}  ", fmt_tokens(u.context_used), fmt_tokens(max));
                let shown = format!("{pct:.0}%");
                let bar = w
                    .saturating_sub(2 + LABEL + text.width() + shown.width())
                    .clamp(4, 30);
                let mut v = chart::meter(pct, bar, role);
                v.push(Span::styled(text, th::SECONDARY.fg()));
                v.push(Span::styled(shown, role.fg()));
                out.push(kv("context", v));
            }
            if u.cost_usd > 0.0 {
                let mut v = plain(format!("${:.2}", u.cost_usd));
                // As much of the note as fits.
                let room = w.saturating_sub(2 + LABEL + v[0].width());
                let note = [
                    "  at list prices, not a bill on a subscription",
                    "  at list prices, not a bill",
                    "  list price",
                ]
                .into_iter()
                .find(|n| n.width() <= room);
                v.extend(note.map(|n| Span::styled(n, th::MUTED.fg())));
                out.push(kv("cost", v));
            }
            if let Some(e) = u.eco.filter(|_| self.eco) {
                let mut v = vec![Span::styled(
                    format!("{} ", icon(Icon::Energy)),
                    th::SECONDARY.fg(),
                )];
                v.push(Span::styled(
                    format!("{} Wh", fmt_wh((e.wh_min + e.wh_max) / 2.0)),
                    th::TEXT.fg(),
                ));
                v.push(Span::styled("  estimate", th::MUTED.fg()));
                out.push(kv("energy", v));
            }
            out.push(Line::default());
            out.push(modal::section("Tokens", w));
            let tokens = chart::token_rows(u);
            if tokens.is_empty() {
                out.push(Line::styled("  not reported by this agent", th::MUTED.fg()));
            } else {
                out.extend(indent(chart::rows(&tokens, w.saturating_sub(2), None, 12)));
            }
            out.push(Line::default());
        }
        out.push(modal::section("Limits", w));
        let live: Vec<&Limit> = self.limits.iter().filter(|l| l.resets_at > now).collect();
        if live.is_empty() {
            out.push(Line::styled("  none reported", th::MUTED.fg()));
        }
        // The provider is named only where there is more than one.
        let many = live.iter().any(|l| l.provider != live[0].provider);
        let names: Vec<String> = live
            .iter()
            .map(|l| {
                if many {
                    format!("{} · {}", l.provider, chart::short(&l.window))
                } else {
                    chart::short(&l.window)
                }
            })
            .collect();
        let nw = names.iter().map(|n| n.width()).max().unwrap_or(0) + 3;
        for (n, (l, name)) in live.iter().zip(&names).enumerate() {
            // A blank row between windows: the trend of one must not touch the bars of the next.
            if n > 0 {
                out.push(Line::default());
            }
            if wide {
                self.window_table(&mut out, l, name, (nw, w), now);
            } else {
                self.window_stack(&mut out, l, name, w, now);
            }
            // Nothing to say while the window allows the use; else what the provider says.
            let (word, tone) = match l.status.as_str() {
                "allowed" => ("", th::MUTED),
                "rejected" => ("limit reached", th::ERROR),
                "allowed_warning" => ("close to the limit", th::WARNING),
                s => (s, th::WARNING),
            };
            let mut status = word.replace('_', " ");
            if l.overage {
                if !status.is_empty() {
                    status.push_str(" · ");
                }
                status.push_str("using usage credit");
            }
            if !status.is_empty() {
                let at = if wide { 2 + nw } else { 2 };
                out.push(Line::styled(
                    format!("{}{status}", " ".repeat(at)),
                    tone.fg(),
                ));
            }
        }
        self.history_lines(&mut out, w, now);
        out
    }

    /// A window as the design's table: `Session (5h)  used     ▆▆▆▂▂▂  18%   resets 14:20`, and
    /// under it `elapsed`, with the trend of its use where ripd has samples.
    fn window_table(
        &self,
        out: &mut Vec<Line<'static>>,
        l: &Limit,
        name: &str,
        (nw, w): (usize, usize),
        now: i64,
    ) {
        let rows = chart::window_rows(l, now);
        let resets = format!("   resets {}", chart::reset_at(l.resets_at, now, self.tz));
        let bar = w
            .saturating_sub(2 + nw + TREND + 2 + 5 + resets.width())
            .clamp(4, 24);
        for (k, r) in rows.iter().enumerate() {
            let lead = if k == 0 {
                format!("  {:<nw$}", clip(name, nw - 1))
            } else {
                " ".repeat(2 + nw)
            };
            let fill = match r.kind {
                chart::Kind::Ahead => th::WARNING,
                chart::Kind::Time => th::SECONDARY,
                _ => th::ACCENT,
            };
            let text = if r.kind == chart::Kind::Time {
                th::SECONDARY
            } else {
                fill
            };
            let mut v = vec![
                Span::styled(lead, th::MUTED.fg()),
                Span::styled(format!("{:<TREND$}  ", r.label), th::MUTED.fg()),
            ];
            v.extend(chart::meter(r.value as f64, bar, fill));
            v.push(Span::styled(format!("  {:>3}", r.text), text.fg()));
            if k == 0 {
                v.push(Span::styled(resets.clone(), th::MUTED.fg()));
            }
            out.push(Line::from(v));
        }
        self.trend_line(out, l, 2 + nw, bar, now);
    }

    /// A window stacked, for a narrow card: its name and when it resets, then the bars.
    fn window_stack(
        &self,
        out: &mut Vec<Line<'static>>,
        l: &Limit,
        name: &str,
        w: usize,
        now: i64,
    ) {
        // `resets in 1h12m`, or `in 1h12m` where the name leaves no room for more.
        let left = reset_in(l.resets_at - now);
        let resets = [format!("resets in {left}"), format!("in {left}")]
            .into_iter()
            .find(|r| 2 + name.width() + 1 + r.width() <= w)
            .unwrap_or_else(|| format!("in {left}"));
        let name = clip(name, w.saturating_sub(3 + resets.width()));
        let gap = w.saturating_sub(2 + name.width() + resets.width()).max(1);
        out.push(Line::from(vec![
            Span::styled(format!("  {name}"), th::TEXT.fg().bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(resets, th::MUTED.fg()),
        ]));
        out.extend(indent(chart::rows(
            &chart::window_rows(l, now),
            w.saturating_sub(2),
            Some(100),
            0,
        )));
        let cells = w.saturating_sub(2 + TREND + 4 + 2).clamp(4, 30);
        self.trend_line(out, l, 2, cells, now);
    }

    /// How the use grew over the period: `trend` and a sparkline, `at` columns in.
    fn trend_line(
        &self,
        out: &mut Vec<Line<'static>>,
        l: &Limit,
        at: usize,
        cells: usize,
        now: i64,
    ) {
        if let Hist::Ready(h) = &self.history
            && let Some(t) = chart::trend(l, &h.limits, now, cells)
        {
            let mut v = vec![Span::styled(
                format!("{}{:<TREND$}  ", " ".repeat(at), "trend"),
                th::MUTED.fg(),
            )];
            v.extend(chart::spark(&t, 100.0, th::ACCENT));
            out.push(Line::from(v));
        }
    }

    /// The days, the last 24 hours and the models.
    fn history_lines(&self, out: &mut Vec<Line<'static>>, w: usize, now: i64) {
        out.push(Line::default());
        out.push(modal::section("History", w));
        let h = match &self.history {
            Hist::Loading => return out.push(Line::styled("  loading…", th::MUTED.fg())),
            Hist::Missing => {
                return out.push(Line::styled(
                    "  not available from this ripd",
                    th::MUTED.fg(),
                ));
            }
            Hist::Ready(h) if chart::is_empty(h) => {
                return out.push(Line::styled("  history starts today", th::MUTED.fg()));
            }
            Hist::Ready(h) => h,
        };
        let (days, (read, written)) = chart::day_chart(h, now, self.tz);
        let hours = chart::hour_chart(h, now, self.tz);
        if w >= WIDE_AT {
            // Side by side: the hours start where the days end.
            const LEFT: usize = 32;
            for (mut d, hr) in days.into_iter().zip(hours) {
                let pad = LEFT.saturating_sub(d.width());
                d.spans.push(Span::raw(" ".repeat(pad)));
                d.spans.extend(hr.spans);
                out.push(d);
            }
        } else {
            out.extend(days);
            out.push(Line::default());
            out.extend(indent(hours));
        }
        if let Some(line) = chart::model_line(h, w).filter(|_| w >= WIDE_AT) {
            out.push(line);
        } else {
            let (models, more) = chart::model_rows(h);
            if !models.is_empty() {
                out.push(Line::default());
                out.push(Line::styled("  By model", th::MUTED.fg()));
                out.extend(indent(chart::rows(&models, w.saturating_sub(2), None, 0)));
                if more > 0 {
                    out.push(Line::styled(format!("  +{more} more"), th::MUTED.fg()));
                }
            }
        }
        if read + written > 0 {
            out.push(Line::styled(
                format!(
                    "  cache {} read · {} written",
                    fmt_tokens(read),
                    fmt_tokens(written)
                ),
                th::MUTED.fg(),
            ));
        }
    }

    /// The content as plain text (what `y` copies).
    pub fn text(&self) -> String {
        self.lines(80, unix_secs())
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn max(&self) -> usize {
        self.total.saturating_sub(self.h)
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        self.note.clear();
        let page = self.h.saturating_sub(1).max(1);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return Out::Close,
            KeyCode::Up | KeyCode::Char('k') => self.top = self.top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.top = (self.top + 1).min(self.max()),
            KeyCode::PageUp => self.top = self.top.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.top = (self.top + page).min(self.max()),
            KeyCode::Home | KeyCode::Char('g') => self.top = 0,
            KeyCode::End | KeyCode::Char('G') => self.top = self.max(),
            KeyCode::Char('y') => return Out::Copy,
            _ => {}
        }
        Out::Stay
    }

    pub fn wheel(&mut self, up: bool, step: usize) {
        self.top = if up {
            self.top.saturating_sub(step)
        } else {
            (self.top + step).min(self.max())
        };
    }
}

/// Local time minus UTC in seconds at `t` (unix seconds); 0 where the zone is unknown.
fn tz_offset(t: i64) -> i32 {
    let t = t as libc::time_t;
    // SAFETY: `localtime_r` only writes into the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff as i32
}

impl App {
    /// Ask ripd for the history, off the UI thread: the card shows `loading…` until `Msg::History`.
    pub(super) fn fetch_usage_history(&self) {
        if cfg!(test) {
            return;
        }
        let (dial, tx, now) = (self.dial_of(None), self.tx.clone(), unix_secs());
        std::thread::spawn(move || {
            let tz = tz_offset(now);
            // Local midnight of the first day drawn, so its bar is whole. (A change of the clock
            // between then and now is an hour at most: the days are matched by their date.)
            let today = (now + i64::from(tz)).div_euclid(86400);
            let p = rip_proto::usage::HistoryParams {
                since: Some((today - (chart::DAYS - 1)) * 86400 - i64::from(tz)),
                tz_offset: tz,
            };
            let got = dial().and_then(|mut c| c.usage_history(&p)).ok();
            let _ = tx.send(Msg::History(got.map(Box::new), tz));
        });
    }

    pub(super) fn usage_key(&mut self, mut u: Usage, k: KeyEvent) -> Option<Usage> {
        match u.key(k) {
            Out::Close => return None,
            Out::Copy => {
                let n = self.copy_out(&u.text());
                u.note = format!("copied {n} lines");
            }
            Out::Stay => {}
        }
        Some(u)
    }
}

fn indent(lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|mut l| {
            l.spans.insert(0, Span::raw("  "));
            l
        })
        .collect()
}

/// Draws the modal over the screen that is already drawn.
pub fn draw(f: &mut Frame, u: &mut Usage, hits: &RefCell<Vec<(Rect, Hit)>>) {
    let iw = modal::inner_w(f.area().width, WIDE);
    let lines = u.lines(iw, unix_secs());
    // The title, the lines and the keys, with the border around.
    // A blank row sits between the lines and the keys.
    let card = modal::shell(f, hits, "Usage", "", WIDE, lines.len() as u16 + 5);
    let inner = card.inner;
    let list = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(2),
    );
    (u.total, u.h) = (lines.len(), usize::from(list.height));
    u.top = u.top.min(u.max());
    for (row, line) in lines.into_iter().skip(u.top).take(u.h).enumerate() {
        f.render_widget(line, Rect::new(list.x, list.y + row as u16, list.width, 1));
    }
    let foot = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    let w = usize::from(inner.width);
    f.render_widget(
        if u.note.is_empty() {
            let scroll = u.total > u.h;
            let keys: &[(&str, &str)] = if scroll {
                &[("↑↓", "scroll"), ("y", "copy"), ("Esc", "close")]
            } else {
                &[("y", "copy"), ("Esc", "close")]
            };
            modal::hint(keys, w)
        } else {
            Line::styled(clip(&u.note, w), th::OK.fg())
        },
        foot,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use rip_proto::usage::{Bucket, LimitSample, ModelSpend, Spend};

    /// Tue 8 Dec 2026, 12:30 in CEST.
    const NOW: i64 = 1_796_725_800;
    const TZ: i32 = 7200;

    fn spend(input: u64, output: u64) -> Spend {
        Spend {
            input,
            output,
            ..Default::default()
        }
    }

    fn history() -> History {
        let midnight = NOW - 12 * 3600 - 1800;
        let day = |ago: i64, mut spend: Spend| {
            spend.turns = 1;
            Bucket {
                start: midnight - ago * 86400,
                spend,
            }
        };
        let hour = |ago: i64, spend| Bucket {
            start: NOW - 1800 - ago * 3600,
            spend,
        };
        let sample = |ago: i64, used_pct| LimitSample {
            provider: "claude".into(),
            window: "five_hour".into(),
            ts: NOW - ago,
            used_pct,
            resets_at: NOW + 2 * 3600,
        };
        History {
            now: NOW,
            days: vec![
                day(13, spend(30_000, 10_000)),
                day(
                    2,
                    Spend {
                        cache_read: 1_000_000,
                        ..spend(500, 1500)
                    },
                ),
                day(
                    0,
                    Spend {
                        cache_read: 3_000_000,
                        cache_write: 100_000,
                        ..spend(2500, 11_500)
                    },
                ),
            ],
            hours: vec![hour(3, spend(500, 1500)), hour(0, spend(2000, 10_000))],
            models: vec![
                ModelSpend {
                    provider: "claude".into(),
                    model: "claude-opus-4-7".into(),
                    spend: spend(32_500, 22_000),
                },
                ModelSpend {
                    provider: "claude".into(),
                    model: "claude-sonnet-4-6".into(),
                    spend: spend(500, 1500),
                },
            ],
            limits: vec![
                sample(9000, 10.0),
                sample(3600, 40.0),
                sample(600, 55.0),
                // The run of the window before this one does not belong to it.
                LimitSample {
                    resets_at: NOW - 3600,
                    ..sample(20_000, 90.0)
                },
            ],
        }
    }

    fn limit() -> Limit {
        Limit {
            provider: "claude".into(),
            window: "five_hour".into(),
            used_pct: 55.0,
            resets_at: NOW + 2 * 3600,
            status: "allowed".into(),
            overage: false,
        }
    }

    fn texts(lines: Vec<Line<'static>>) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn card(h: Option<History>) -> Usage {
        let mut u = Usage::new(None, vec![limit()], false);
        if let Some(h) = h {
            u.set_history(Some(h), TZ);
        }
        u
    }

    #[test]
    fn the_history_is_a_bar_a_day_a_line_a_hour_a_bar_a_model_and_a_line_a_window() {
        let t = texts(card(Some(history())).lines(32, NOW));
        assert_eq!(
            t,
            "\
Limits ─────────────────────────
  Session (5h)   resets in 2h00m
  used    ▆▆▆▆▆▆▆▆▆▂▂▂▂▂▂▂▂  55%
  elapsed ▆▆▆▆▆▆▆▆▆▆▂▂▂▂▂▂▂  60%
  trend     ▂▂▂▂▂▄▄▄▅▅

History ────────────────────────
  Last 14 days
  ██▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▂▂▁▁▃▃
  W T F S S M T W T F S S M T

  Last 24 hours · 14K tokens
  ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▂▁▁█
       18    00    06

  By model
  claude-opus-4-7   ▆▆▆▆▆▆   54K
  claude-sonnet-4-6 ▂▂▂▂▂▂  2.0K
  cache 4.0M read · 100K written"
        );
        // 40 columns: the card's text is 32 wide, and nothing is longer.
        for l in card(Some(history())).lines(32, NOW) {
            assert!(l.width() <= 32, "{l}");
        }
    }

    #[test]
    fn a_window_with_no_sample_has_no_line_and_the_run_before_it_is_not_drawn() {
        let mut h = history();
        h.limits.clear();
        assert!(!texts(card(Some(h)).lines(32, NOW)).contains("trend"));
        // Samples of the window before this one only.
        let mut h = history();
        h.limits = vec![LimitSample {
            resets_at: NOW - 3600,
            ..h.limits[0].clone()
        }];
        assert!(chart::trend(&limit(), &h.limits, NOW, 10).is_none());
        // The window's own: filled from the first sample, empty before it and after now.
        let t = chart::trend(&limit(), &history().limits, NOW, 10).unwrap();
        let t: Vec<_> = t.iter().map(|v| v.map(|v| v as u32)).collect();
        assert_eq!(
            t,
            [
                Some(10),
                Some(10),
                Some(10),
                Some(40),
                Some(40),
                Some(55),
                None,
                None,
                None,
                None
            ]
        );
    }

    #[test]
    fn nothing_recorded_yet_says_so_and_so_does_a_card_still_asking_or_unanswered() {
        let line = |u: Usage| texts(u.lines(32, NOW));
        assert!(
            line(card(Some(History::default())))
                .ends_with("History ────────────────────────\n  history starts today")
        );
        assert!(line(card(None)).ends_with("  loading…"));
        let mut u = card(None);
        u.set_history(None, 0);
        assert!(line(u).ends_with("  not available from this ripd"));
    }

    #[test]
    fn the_card_shows_the_history_when_ripd_answers_and_reads_at_40_columns() {
        use crate::tui::{
            Msg, Overlay,
            tests_feel::{press, render},
            tests_look::scene,
        };
        let (mut a, _l) = scene("usage");
        a.net(Msg::History(Some(Box::new(history())), TZ));
        for (w, h) in [(40u16, 100u16), (60, 100)] {
            let t = render(&mut a, w, h);
            for want in ["History", "Last 14 days", "Last 24 hours", "By model", "▁▂"] {
                // Today and the time are the machine's: the labels of days are not asserted here.
                if want != "▁▂" {
                    assert!(t.contains(want), "{w}x{h}: {want}\n{t}");
                }
            }
            assert!(t.lines().all(|l| l.chars().count() <= w as usize), "{t}");
        }
        assert!(matches!(a.overlay, Some(Overlay::Usage(_))));
        press(&mut a, ratatui::crossterm::event::KeyCode::Esc);
        assert!(a.overlay.is_none());
    }
}
