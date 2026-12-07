//! `rip rx-home APP WINDOW OWNER LOG`: the status pane the `rx` shell wrapper keeps at the top of a
//! Rex window. `rx` appends `S <id> <epoch> <command>` when a command starts, `E <id> <epoch> <rc>`
//! when it ends and, for a failed one, `X <id> <epoch> <base64 last line>` to LOG (older logs
//! without `X` work too). The pane shows who it is, what the agent is doing now, a rule with the
//! counts and the history, newest first (see `draw`).
//!
//! With `--client BLOCK` it is instead the Lineage pane of the rip client's window (see
//! `lineage`): all threads of that client share one log, and the pane lives as long as that block.
//!
//! The pane closes when nobody has run a command for the idle time of the setting
//! `rx_close_idle_mins` (read on every tick, so a change reaches open panes; 0 = never; without the
//! key `--idle-exit SECS` is the fallback, then 10 minutes), `DONE_GRACE` seconds after the OWNER
//! pid (the agent) is gone, or at once on `q` / `ctrl+c`.

mod label;
mod lineage;

use crate::tui::{
    chat::{SPIN, duration},
    theme as th,
    ui::clip,
};
use anyhow::{Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD};
use ratatui::{
    Frame,
    crossterm::event::{self, Event as Term, KeyCode, KeyEventKind, KeyModifiers},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use std::{
    collections::HashMap,
    io::Write,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use unicode_width::UnicodeWidthStr;

/// The setting (`$RIPPERDOC_HOME/config`) and its default, in minutes.
pub const CLOSE_KEY: &str = "rx_close_idle_mins";
pub const DEFAULT_CLOSE_MINS: u64 = 10;
/// Seconds an exited agent's pane stays (`DONE`) before it closes.
const DONE_GRACE: i64 = 15;
/// Under this many seconds the countdown turns yellow.
const WARN: i64 = 60;

/// One command of the log; `end` is `(epoch, exit code)` once its `E` line is in.
#[derive(Clone, Debug, PartialEq)]
pub struct Cmd {
    pub id: String,
    pub start: i64,
    pub text: String,
    pub end: Option<(i64, i32)>,
    /// The last line of its output, when `rx` logged one (`X`).
    pub err: Option<String>,
    /// The thread that ran it and its title then, when `rx` logged one (`T <id> <epoch> THREAD
    /// TITLE`, only in the shared window of a rip client).
    pub thread: Option<(String, String)>,
}

/// Control characters (a stray ESC in a command) must never reach the terminal.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// The commands of a log in order of appearance. Lenient: a line that is not a well-formed
/// `S`/`E`/`X`/`T` is skipped, an `E`, `X` or `T` of an unknown id is ignored, they may come before their
/// `S`, and the last line is ignored while it has no newline yet (rx is still writing it).
pub fn parse(log: &str) -> Vec<Cmd> {
    let done = log.rfind('\n').map_or("", |i| &log[..i]);
    let (mut cmds, mut ends, mut errs, mut tags) =
        (vec![], HashMap::new(), HashMap::new(), HashMap::new());
    for line in done.lines() {
        let mut p = line.splitn(4, ' ');
        let (kind, id) = (p.next(), p.next());
        let Some(at) = p.next().and_then(|t| t.parse::<i64>().ok()) else {
            continue;
        };
        match (kind, id) {
            (Some("S"), Some(id)) => cmds.push(Cmd {
                id: id.into(),
                start: at,
                text: clean(p.next().unwrap_or("")),
                end: None,
                err: None,
                thread: None,
            }),
            (Some("E"), Some(id)) => {
                if let Some(rc) = p.next().and_then(|r| r.trim().parse().ok()) {
                    ends.insert(id, (at, rc));
                }
            }
            (Some("X"), Some(id)) => {
                let text = p
                    .next()
                    .and_then(|b| STANDARD.decode(b.trim()).ok())
                    .map(|b| clean(&String::from_utf8_lossy(&b)))
                    .filter(|t| !t.is_empty());
                if let Some(t) = text {
                    errs.insert(id, t.chars().take(300).collect::<String>());
                }
            }
            (Some("T"), Some(id)) => {
                let r = p.next().unwrap_or("");
                let (t, title) = r.split_once(' ').unwrap_or((r, ""));
                if !t.is_empty() {
                    tags.insert(id, (clean(t), clean(title)));
                }
            }
            _ => {}
        }
    }
    for c in &mut cmds {
        c.end = ends.get(c.id.as_str()).copied();
        c.err = errs.remove(c.id.as_str());
        c.thread = tags.remove(c.id.as_str());
    }
    cmds
}

/// What the pane says the agent is up to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// A command has no `E` line yet.
    Running,
    /// Nothing runs and the newest finished command failed.
    Failed,
    Idle,
    /// The agent (owner pid) is gone.
    Done,
}

/// The newest finished command (latest end; the later line wins a tie).
fn last_done(cmds: &[Cmd]) -> Option<&Cmd> {
    cmds.iter()
        .filter(|c| c.end.is_some())
        .max_by_key(|c| c.end.map(|e| e.0))
        .and_then(|best| {
            let at = best.end.map(|e| e.0);
            cmds.iter().rev().find(|c| c.end.map(|e| e.0) == at)
        })
}

pub fn phase(cmds: &[Cmd], gone: bool) -> Phase {
    if gone {
        Phase::Done
    } else if cmds.iter().any(|c| c.end.is_none()) {
        Phase::Running
    } else if last_done(cmds).is_some_and(|c| c.end.is_some_and(|e| e.1 != 0)) {
        Phase::Failed
    } else {
        Phase::Idle
    }
}

/// How long to wait before closing an idle pane: the setting if it holds a number of minutes
/// (0 = never), else the flag, else the default.
pub fn close_after(cfg: Option<&str>, flag: Option<u64>) -> Option<u64> {
    match cfg
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|m| *m <= 10_080)
    {
        Some(0) => None,
        Some(m) => Some(m * 60),
        None => flag.or(Some(DEFAULT_CLOSE_MINS * 60)),
    }
}

/// Seconds left before an idle pane closes; `None` while a command runs. The idle time counts from
/// the later of the start of the pane (`born`) and the end of the last command: a log left over from
/// a window of the same name that closed long ago must not close the new pane at once. The pane
/// closes when this goes below zero, i.e. when more than `idle` seconds have passed.
pub fn idle_left(cmds: &[Cmd], now: i64, born: i64, idle: u64) -> Option<i64> {
    if cmds.iter().any(|c| c.end.is_none()) {
        return None;
    }
    let since = cmds
        .iter()
        .filter_map(|c| c.end)
        .map(|e| e.0)
        .max()
        .map_or(born, |e| e.max(born));
    Some(idle as i64 - (now - since))
}

/// The tones of the pane. The default is the terminal's own ANSI palette; the cyberpunk theme gets
/// the brand's.
pub struct Palette {
    ok: Style,
    fail: Style,
    run: Style,
    fg: Style,
    muted: Style,
    dim: Style,
    mark1: Style,
    mark2: Style,
    attn: Style,
}

impl Palette {
    pub fn ansi() -> Self {
        let c = |c: Color| Style::new().fg(c);
        Self {
            ok: c(Color::Green),
            fail: c(Color::Red),
            run: c(Color::Cyan),
            fg: Style::new(),
            muted: Style::new().add_modifier(Modifier::DIM),
            dim: c(Color::DarkGray),
            mark1: c(Color::Magenta),
            mark2: c(Color::Yellow),
            attn: c(Color::Yellow),
        }
    }

    pub fn brand() -> Self {
        th::scoped(th::Theme::Cyberpunk, || {
            let c = |r: th::Role| Style::new().fg(r.color());
            Self {
                ok: c(th::OK),
                fail: c(th::ERROR),
                run: c(th::ACCENT),
                fg: c(th::TEXT),
                muted: c(th::MUTED),
                dim: c(th::DIM),
                mark1: c(th::ERROR),
                mark2: c(th::BRAND),
                attn: c(th::WARNING),
            }
        })
    }
}

pub struct View<'a> {
    pub window: &'a str,
    pub app: &'a str,
    pub cmds: &'a [Cmd],
    /// Unix seconds.
    pub now: i64,
    /// Offset of local time from UTC, seconds (for the clock times).
    pub tz: i64,
    /// Start of the pane.
    pub born: i64,
    /// Animation step: the spinner frame.
    pub tick: u64,
    pub pal: &'a Palette,
    /// The idle close in seconds (`None`: never) and what is left of it.
    pub idle: Option<u64>,
    pub left: Option<i64>,
    /// Seconds until the pane closes after the agent is gone.
    pub grace: Option<i64>,
    /// `$HOME`, shown as `~` in directories.
    pub home: &'a str,
}

type Seg = (String, Style);

fn seg(t: impl Into<String>, s: Style) -> Seg {
    (t.into(), s)
}

fn width(segs: &[Seg]) -> usize {
    segs.iter().map(|(t, _)| t.width()).sum()
}

/// One row of `w` columns: `left`, a fill, `right`; the left is cut with an ellipsis when they
/// do not fit together, the right is dropped when it alone does not fit.
fn row(w: usize, left: Vec<Seg>, right: Vec<Seg>, fill: &str, fill_style: Style) -> Line<'static> {
    let right = if width(&right) >= w { vec![] } else { right };
    let r = width(&right);
    let mut out = vec![];
    let mut room = w.saturating_sub(r + 1);
    for (t, s) in left {
        if room == 0 {
            break;
        }
        let t = if t.width() > room { clip(&t, room) } else { t };
        room = room.saturating_sub(t.width());
        out.push((t, s));
    }
    let gap = w.saturating_sub(width(&out) + r);
    out.push((fill.repeat(gap), fill_style));
    out.extend(right);
    Line::from(
        out.into_iter()
            .filter(|(t, _)| !t.is_empty())
            .map(|(t, s)| Span::styled(t, s))
            .collect::<Vec<_>>(),
    )
}

/// `0:21`, `3:12`, `1:02:03`.
fn clock(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn dur(secs: i64) -> String {
    duration(Duration::from_secs(secs.max(0) as u64))
}

fn hhmm(epoch: i64, tz: i64) -> String {
    let s = (epoch + tz).rem_euclid(86_400);
    format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
}

/// Ten cells, `▰` for what is left of `total`.
fn bar(left: i64, total: i64) -> String {
    let n = if total <= 0 {
        0
    } else {
        ((left.clamp(0, total) * 10 + total - 1) / total) as usize
    };
    format!("{}{}", "▰".repeat(n), "▱".repeat(10 - n))
}

/// `15m` or `1h` for the setting in seconds.
fn mins(secs: u64) -> String {
    if secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else {
        format!("{}m", secs.div_ceil(60))
    }
}

fn chip(v: &View, ph: Phase, compact: bool, last_rc: i32) -> Vec<Seg> {
    let p = v.pal;
    let first = v.cmds.iter().map(|c| c.start).min().unwrap_or(v.born);
    let last_end = last_done(v.cmds)
        .and_then(|c| c.end)
        .map_or(v.born, |e| e.0);
    match (ph, compact) {
        (Phase::Running, false) => vec![
            seg("● RUNNING ", p.run.add_modifier(Modifier::BOLD)),
            seg(format!("{} ", dur(v.now - first)), p.run),
        ],
        (Phase::Running, true) => vec![
            seg("● RUN ", p.run.add_modifier(Modifier::BOLD)),
            seg(clock(v.now - first), p.run),
        ],
        (Phase::Idle, false) => vec![
            seg("○ IDLE ", p.muted.add_modifier(Modifier::BOLD)),
            seg(format!("{} ", dur(v.now - last_end.max(v.born))), p.muted),
        ],
        (Phase::Idle, true) => vec![
            seg("○ IDLE ", p.muted.add_modifier(Modifier::BOLD)),
            seg(clock(v.now - last_end.max(v.born)), p.muted),
        ],
        (Phase::Failed, false) => vec![
            seg("✕ LAST CMD FAILED ", p.fail.add_modifier(Modifier::BOLD)),
            seg(format!("{} ago ", dur(v.now - last_end)), p.fail),
        ],
        (Phase::Failed, true) => vec![
            seg("✕ FAIL ", p.fail.add_modifier(Modifier::BOLD)),
            seg(last_rc.to_string(), p.fail),
        ],
        (Phase::Done, false) => vec![
            seg("■ DONE ", p.attn.add_modifier(Modifier::BOLD)),
            seg(format!("{} ", dur(last_end - first)), p.attn),
        ],
        (Phase::Done, true) => vec![seg("■ DONE", p.attn.add_modifier(Modifier::BOLD))],
    }
}

/// The pane, top to bottom: the identity row (mark, window title, app and the state chip), what is
/// happening now, a rule with the counts and the idle-close setting, then the history, newest first.
/// At under 80 columns the chip is short and the directory and time columns are gone.
pub fn draw(f: &mut Frame, v: &View) {
    let (w, h) = (f.area().width as usize, f.area().height as usize);
    let compact = w < 80;
    let p = v.pal;
    let bold = Modifier::BOLD;
    let ph = phase(v.cmds, v.grace.is_some());
    let last = last_done(v.cmds);
    let last_rc = last.and_then(|c| c.end).map_or(0, |e| e.1);
    let label_of = |c: &Cmd| label::label(&c.text, v.home);
    let mut rows: Vec<Line> = vec![];

    // Row 0: identity and state.
    let mut left = if compact {
        vec![seg("▞ ", p.mark1.add_modifier(bold))]
    } else {
        vec![
            seg(" ▞ ", p.mark1.add_modifier(bold)),
            seg("RIPPERDOC", p.mark2.add_modifier(bold)),
            seg("  ", p.dim),
        ]
    };
    left.push(seg(clean(v.window), p.fg.add_modifier(bold)));
    let mut right = vec![];
    if !compact {
        right.push(seg(format!("{} · ", clean(v.app)), p.muted));
    }
    right.extend(chip(v, ph, compact, last_rc));
    rows.push(row(w, left, right, " ", p.dim));

    // Row 1: now.
    let (mut left, mut right): (Vec<Seg>, Vec<Seg>) = (vec![], vec![]);
    let lead = |s: &str, st: Style| {
        seg(
            if compact {
                format!("{s} ")
            } else {
                format!(" {s} ")
            },
            st,
        )
    };
    match ph {
        Phase::Running => {
            let c = v.cmds.iter().rev().find(|c| c.end.is_none());
            let l = c.map(&label_of).unwrap_or_default();
            left.push(lead(
                SPIN[v.tick as usize % SPIN.len()],
                p.run.add_modifier(bold),
            ));
            left.push(seg(l.label.clone(), p.fg.add_modifier(bold)));
            if let (false, Some(ctx)) = (compact, &l.ctx) {
                left.push(seg(format!("   in {ctx}"), p.dim));
            }
            let live = c.map_or(0, |c| v.now - c.start);
            right.push(seg(
                if compact {
                    clock(live)
                } else {
                    format!("{} ", clock(live))
                },
                p.run,
            ));
        }
        Phase::Idle => {
            left.push(lead("○", p.muted));
            left.push(seg("waiting for the agent", p.muted));
            if let (false, Some(c)) = (compact, last) {
                let (l, e) = (label_of(c), c.end.unwrap_or((0, 0)));
                left.push(seg("   last ", p.dim));
                left.push(seg(l.label, p.muted));
                left.push(seg(format!(" ✓ {}", dur(e.0 - c.start)), p.muted));
            }
            if let (Some(l), Some(total)) = (v.left, v.idle) {
                let st = if l < WARN { p.attn } else { p.muted };
                if compact {
                    right.push(seg(format!("closes {}", short_left(l)), st));
                } else {
                    right.push(seg(format!("auto-close in {} ", dur(l)), st));
                    right.push(seg(format!("{} ", bar(l, total as i64)), st));
                }
            }
        }
        Phase::Failed => {
            let c = last;
            let l = c.map(&label_of).unwrap_or_default();
            let e = c.and_then(|c| c.end).unwrap_or((0, last_rc));
            let secs = c.map_or(0, |c| e.0 - c.start);
            left.push(lead("✕", p.fail.add_modifier(bold)));
            left.push(seg(l.label.clone(), p.fg.add_modifier(bold)));
            if !compact {
                let more = c
                    .and_then(|c| c.err.clone())
                    .or_else(|| l.ctx.as_ref().map(|x| format!("in {x}")));
                let mut t = format!("   exit {} · {}", e.1, dur(secs));
                if let Some(m) = more {
                    t.push_str(&format!(" · {m}"));
                }
                left.push(seg(t, p.fail));
                right.push(seg(format!("{} ", hhmm(e.0, v.tz)), p.dim));
            } else {
                right.push(seg(dur(secs), p.fail));
            }
        }
        Phase::Done => {
            let first = v.cmds.iter().map(|c| c.start).min().unwrap_or(v.born);
            let end = last.and_then(|c| c.end).map_or(first, |e| e.0);
            left.push(lead("■", p.attn.add_modifier(bold)));
            left.push(seg("agent exited", p.fg.add_modifier(bold)));
            if !compact {
                let n = v.cmds.len();
                left.push(seg(
                    format!(
                        "   {n} command{} in {}",
                        if n == 1 { "" } else { "s" },
                        dur(end - first)
                    ),
                    p.muted,
                ));
            }
            let g = v.grace.unwrap_or(0);
            if compact {
                right.push(seg(format!("closing {g}s"), p.attn.add_modifier(bold)));
            } else {
                right.push(seg(format!("closing in {g}s "), p.attn.add_modifier(bold)));
                right.push(seg(format!("{} ", bar(g, DONE_GRACE)), p.attn));
            }
        }
    }
    rows.push(row(w, left, right, " ", p.dim));

    // Row 2: the rule with the counts and the setting.
    let (ok, bad) = v
        .cmds
        .iter()
        .filter_map(|c| c.end)
        .fold(
            (0, 0),
            |(o, b), e| if e.1 == 0 { (o + 1, b) } else { (o, b + 1) },
        );
    let mut right = vec![
        seg(format!(" ✓ {ok} "), p.ok),
        seg(format!("✕ {bad} "), if bad > 0 { p.fail } else { p.muted }),
    ];
    if !compact {
        let setting = v.idle.map_or("idle-close off".to_string(), |s| {
            format!("{} idle-close", mins(s))
        });
        right.push(seg(format!("· {setting} "), p.dim));
    }
    rows.push(row(w, vec![seg(" ", p.dim)], right, "─", p.dim));

    // The history, newest first (what is running is in the row above).
    let fit = h.saturating_sub(rows.len());
    let shown: Vec<&Cmd> = v
        .cmds
        .iter()
        .rev()
        .filter(|c| c.end.is_some())
        .take(fit)
        .collect();
    if v.cmds.is_empty() {
        rows.push(Line::styled(" no commands yet", p.dim));
    }
    for c in shown {
        let (at, rc) = c.end.unwrap_or((c.start, 0));
        let l = label_of(c);
        let fail = rc != 0;
        let icon = if fail {
            format!("✕{rc}")
        } else {
            "✓".into()
        };
        let ic = if fail {
            p.fail.add_modifier(bold)
        } else {
            p.ok
        };
        let text = if fail {
            p.fg.add_modifier(bold)
        } else {
            p.muted
        };
        let time = dur(at - c.start);
        let mut left = if compact {
            vec![
                seg(format!("{} ", icon.chars().next().unwrap_or(' ')), ic),
                seg(format!("{time:>3} "), p.muted),
            ]
        } else {
            vec![
                seg("  ", p.dim),
                seg(format!("{icon:<4}"), ic),
                seg(format!("{time:>5}  "), p.muted),
            ]
        };
        left.push(seg(l.label.clone(), text));
        let mut right = vec![];
        if !compact {
            let place = label::place(&l);
            if !place.is_empty() {
                left.push(seg(format!("  {place}"), p.dim));
            }
            right.push(seg(format!("{} ", hhmm(at, v.tz)), p.dim));
        }
        rows.push(row(w, left, right, " ", p.dim));
    }
    rows.truncate(h);
    f.render_widget(Paragraph::new(rows), f.area());
}

/// `10m` or `42s`: what is left, short.
fn short_left(secs: i64) -> String {
    if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{}s", secs.max(0))
    }
}

fn epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Seconds east of UTC at `epoch`, local time.
fn tz_offset(epoch: i64) -> i64 {
    let t = epoch as libc::time_t;
    // SAFETY: `localtime_r` fills the zeroed `tm` we own; `t` is a plain value.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    #[allow(clippy::useless_conversion)] // c_long is 32 bits on some targets
    i64::from(tm.tm_gmtoff)
}

/// `kill(pid, 0)`: EPERM still means the process exists.
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the pid exists; `owner` is validated to be > 1.
    let ok = unsafe { libc::kill(pid, 0) } == 0;
    ok || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// OSC 7501 is read by Rex: a name with `;`, `:` or controls could add fields or end the sequence.
fn osc_app(app: &str) -> String {
    app.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

pub fn run(
    app: &str,
    window: &str,
    owner: &str,
    log: &Path,
    idle: Option<u64>,
    client: Option<&str>,
) -> Result<()> {
    let owner = match owner {
        "none" => None,
        o => Some(
            o.parse::<i32>()
                .ok()
                .filter(|p| *p > 1)
                .ok_or_else(|| anyhow!("rx-home: OWNER must be a pid or `none`"))?,
        ),
    };
    print!("\x1b]7501;state=idle:app={}\x1b\\", osc_app(app));
    std::io::stdout().flush()?;
    // The block goes to `rex` as an argument: only a block id.
    if client.is_some_and(|c| !c.starts_with("block:")) {
        return Err(anyhow!("rx-home: --client must be a Rex block id"));
    }
    let mut term = ratatui::try_init()?;
    let res = match client {
        Some(c) => lineage::event_loop(&mut term, c, log),
        None => event_loop(&mut term, app, window, owner, log, idle),
    };
    ratatui::restore();
    res
}

fn event_loop(
    term: &mut ratatui::DefaultTerminal,
    app: &str,
    window: &str,
    owner: Option<i32>,
    log: &Path,
    flag: Option<u64>,
) -> Result<()> {
    let start = Instant::now();
    let (born, home) = (epoch(), std::env::var("HOME").unwrap_or_default());
    let cfg_home = rip_proto::home_dir();
    let mut gone_at: Option<i64> = None;
    loop {
        let now = epoch();
        if owner.is_some_and(|p| !alive(p)) {
            gone_at.get_or_insert(now);
        }
        let grace = gone_at.map(|g| DONE_GRACE - (now - g));
        if grace.is_some_and(|g| g < 0) {
            return Ok(());
        }
        let text = std::fs::read(log).unwrap_or_default();
        let cmds = parse(&String::from_utf8_lossy(&text));
        // The settings are read on every tick: a change reaches the panes that are open.
        let idle = close_after(
            rip_proto::config_value(&cfg_home, CLOSE_KEY).as_deref(),
            flag,
        );
        let left = idle.and_then(|i| idle_left(&cmds, now, born, i));
        if left.is_some_and(|l| l < 0) {
            return Ok(());
        }
        let pal = if rip_proto::config_value(&cfg_home, "theme").as_deref() == Some("cyberpunk") {
            Palette::brand()
        } else {
            Palette::ansi()
        };
        let view = View {
            window,
            app,
            cmds: &cmds,
            now,
            tz: tz_offset(now),
            born,
            tick: start.elapsed().as_millis() as u64 / 200,
            pal: &pal,
            idle,
            left,
            grace,
            home: &home,
        };
        term.draw(|f| draw(f, &view))?;
        // Faster while something runs (spinner, live time), slow when idle.
        let wait = if cmds.iter().any(|c| c.end.is_none()) {
            Duration::from_millis(200)
        } else {
            Duration::from_secs(1)
        };
        if quit_within(wait)? {
            return Ok(());
        }
    }
}

/// Waits up to `wait` for input; true on `q` or ctrl+c. A resize ends the wait early (redraw).
fn quit_within(wait: Duration) -> Result<bool> {
    let deadline = Instant::now() + wait;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if !event::poll(left)? {
            break;
        }
        match event::read()? {
            Term::Key(k)
                if k.kind == KeyEventKind::Press
                    && (k.code == KeyCode::Char('q')
                        || (k.code == KeyCode::Char('c')
                            && k.modifiers.contains(KeyModifiers::CONTROL))) =>
            {
                return Ok(true);
            }
            Term::Resize(..) => break,
            _ => {}
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
