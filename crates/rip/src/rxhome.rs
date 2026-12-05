//! `rip rx-home APP WINDOW OWNER LOG`: the status pane the `rx` shell wrapper keeps at the top of a
//! Rex window. `rx` appends `S <id> <epoch> <command>` when a command starts and
//! `E <id> <epoch> <rc>` when it ends to LOG; this pane lists the last commands that fit, newest at
//! the bottom: spinner and live time while running, then a tick or a cross with the duration. It
//! exits when the OWNER pid (the agent) is gone, or on `q` / `ctrl+c`. With `--idle-exit SECS` it
//! also exits once no command has run for SECS seconds (`closing in 42s` shows in the last minute).

use crate::tui::{
    chat::{SPIN, duration},
    logo::{neon_rgb, paint, truecolor},
    ui::clip,
};
use anyhow::{Result, anyhow};
use ratatui::{
    Frame,
    crossterm::event::{self, Event as Term, KeyCode, KeyEventKind, KeyModifiers},
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use std::{
    collections::HashMap,
    io::Write,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// One command of the log; `end` is `(epoch, exit code)` once its `E` line is in.
#[derive(Debug, PartialEq)]
pub struct Cmd {
    pub id: String,
    pub start: i64,
    pub text: String,
    pub end: Option<(i64, i32)>,
}

/// Control characters (a stray ESC in a command) must never reach the terminal.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// The commands of a log in order of appearance. Lenient: a line that is not a well-formed `S`/`E`
/// is skipped, an `E` of an unknown id is ignored, an `E` may come before its `S`, and the last
/// line is ignored while it has no newline yet (rx is still writing it).
pub fn parse(log: &str) -> Vec<Cmd> {
    let done = log.rfind('\n').map_or("", |i| &log[..i]);
    let (mut cmds, mut ends) = (vec![], HashMap::new());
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
            }),
            (Some("E"), Some(id)) => {
                if let Some(rc) = p.next().and_then(|r| r.trim().parse().ok()) {
                    ends.insert(id, (at, rc));
                }
            }
            _ => {}
        }
    }
    for c in &mut cmds {
        c.end = ends.get(c.id.as_str()).copied();
    }
    cmds
}

pub struct View<'a> {
    pub window: &'a str,
    pub app: &'a str,
    pub owner: &'a str,
    pub cmds: &'a [Cmd],
    /// Unix seconds.
    pub now: i64,
    /// Animation step: spinner frame and gradient drift.
    pub tick: u64,
    pub truecolor: bool,
    /// Seconds until the idle exit, once it is under a minute away.
    pub closing: Option<i64>,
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

const MARK: &str = "╶┤ RIPPERDOC ├╴";
const HEADER: usize = 2;
/// ` `, 4 for the icon (`✕127`), ` `, 5 for the duration (`2m05s`), 2 spaces.
const PREFIX: usize = 13;

fn header(v: &View, w: usize) -> [Line<'static>; HEADER] {
    let mut top = vec![];
    let mut room = w;
    if w >= MARK.chars().count() + 6 {
        for (x, c) in MARK.chars().enumerate() {
            let rgb = neon_rgb(x, 0, v.tick as f32 * 0.4);
            top.push(Span::styled(
                c.to_string(),
                Style::new().fg(paint(rgb, v.truecolor)).bold(),
            ));
        }
        top.push(Span::raw("  "));
        room = w.saturating_sub(MARK.chars().count() + 2);
    }
    top.push(Span::styled(
        clip(&clean(v.window), room),
        Style::new().bold(),
    ));
    let sub = format!("{} · pid {}", clean(v.app), clean(v.owner));
    let note = v
        .closing
        .map_or(String::new(), |s| format!(" · closing in {s}s"));
    [
        Line::from(top),
        Line::from(vec![
            Span::styled(
                clip(&sub, w.saturating_sub(note.chars().count())),
                Style::new().dark_gray(),
            ),
            Span::styled(clip(&note, w), Style::new().fg(Color::Yellow).dim()),
        ]),
    ]
}

/// ` ✓    12s  cargo test`: the same colours as the thread view (cyan running, green done, red
/// failed; the program bold and dim, its arguments dark grey).
fn row(c: &Cmd, v: &View, w: usize) -> Line<'static> {
    let (icon, color, secs) = match c.end {
        None => (
            SPIN[v.tick as usize % SPIN.len()].to_string(),
            Color::Cyan,
            v.now - c.start,
        ),
        Some((at, 0)) => ("✓".into(), Color::Green, at - c.start),
        Some((at, rc)) => (format!("✕{rc}"), Color::Red, at - c.start),
    };
    let time = duration(Duration::from_secs(secs.max(0) as u64));
    let text = clip(&c.text, w.saturating_sub(PREFIX));
    let (prog, args) = text.split_once(' ').unwrap_or((&text, ""));
    Line::from(vec![
        Span::styled(format!(" {icon:<4}"), Style::new().fg(color).bold()),
        Span::styled(format!(" {time:>5}  "), Style::new().dark_gray()),
        Span::styled(prog.to_string(), Style::new().bold().dim()),
        Span::styled(
            if args.is_empty() {
                String::new()
            } else {
                format!(" {args}")
            },
            Style::new().dark_gray(),
        ),
    ])
}

pub fn draw(f: &mut Frame, v: &View) {
    let (w, h) = (f.area().width as usize, f.area().height as usize);
    let mut lines: Vec<Line> = header(v, w).into();
    let fit = h.saturating_sub(HEADER);
    let shown = &v.cmds[v.cmds.len().saturating_sub(fit)..];
    if shown.is_empty() {
        lines.push(Line::styled(" no commands yet", Style::new().dark_gray()));
    }
    lines.extend(shown.iter().map(|c| row(c, v, w)));
    f.render_widget(Paragraph::new(lines), f.area());
}

fn epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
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

pub fn run(app: &str, window: &str, owner: &str, log: &Path, idle: Option<u64>) -> Result<()> {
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
    let mut term = ratatui::try_init()?;
    let res = event_loop(&mut term, app, window, owner, log, idle);
    ratatui::restore();
    res
}

fn event_loop(
    term: &mut ratatui::DefaultTerminal,
    app: &str,
    window: &str,
    owner: Option<i32>,
    log: &Path,
    idle: Option<u64>,
) -> Result<()> {
    let (start, tc) = (Instant::now(), truecolor());
    let owner_s = owner.map_or("none".into(), |p| p.to_string());
    let born = epoch();
    loop {
        if owner.is_some_and(|p| !alive(p)) {
            return Ok(());
        }
        let text = std::fs::read(log).unwrap_or_default();
        let cmds = parse(&String::from_utf8_lossy(&text));
        let now = epoch();
        let left = idle.and_then(|i| idle_left(&cmds, now, born, i));
        if left.is_some_and(|l| l < 0) {
            return Ok(());
        }
        let view = View {
            window,
            app,
            owner: &owner_s,
            cmds: &cmds,
            now,
            tick: start.elapsed().as_millis() as u64 / 200,
            truecolor: tc,
            closing: left.filter(|l| *l < 60),
        };
        term.draw(|f| draw(f, &view))?;
        // Faster while something runs (spinner, live time), slow when idle.
        let wait = if cmds.iter().any(|c| c.end.is_none()) {
            Duration::from_millis(200)
        } else {
            Duration::from_secs(1)
        };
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
                    return Ok(());
                }
                Term::Resize(..) => break,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn cmd(id: &str, start: i64, text: &str, end: Option<(i64, i32)>) -> Cmd {
        Cmd {
            id: id.into(),
            start,
            text: text.into(),
            end,
        }
    }

    #[test]
    fn parse_pairs_starts_and_ends() {
        let log = "S 1.10 100 cargo test -p rip\nS 2.11 105 ls\nE 1.10 160 0\nE 2.11 106 2\nS 3.12 200 sleep 9\n";
        assert_eq!(
            parse(log),
            vec![
                cmd("1.10", 100, "cargo test -p rip", Some((160, 0))),
                cmd("2.11", 105, "ls", Some((106, 2))),
                cmd("3.12", 200, "sleep 9", None),
            ]
        );
    }

    #[test]
    fn parse_missing_or_empty_log_is_empty() {
        assert!(parse("").is_empty());
        let none = std::fs::read(Path::new("/nonexistent/rx-home.log")).unwrap_or_default();
        assert!(parse(&String::from_utf8_lossy(&none)).is_empty());
    }

    #[test]
    fn parse_ignores_the_partial_last_line() {
        assert!(parse("S 1.1 100 cargo te").is_empty());
        let c = parse("S 1.1 100 ls\nE 1.1 105");
        assert_eq!(c, vec![cmd("1.1", 100, "ls", None)]);
        // Once the newline lands the end counts.
        let c = parse("S 1.1 100 ls\nE 1.1 105 0\n");
        assert_eq!(c[0].end, Some((105, 0)));
    }

    #[test]
    fn parse_unknown_ids_and_garbage_are_skipped() {
        let log = "E 9.9 5 1\nnonsense\nS only-two\nS x notanumber cmd\nX 1 2 3\nS 1.1 100 ls\nE 1.1 abc\n\n";
        assert_eq!(parse(log), vec![cmd("1.1", 100, "ls", None)]);
    }

    #[test]
    fn parse_end_before_start_still_pairs() {
        let c = parse("E 1.1 150 3\nS 1.1 100 make\n");
        assert_eq!(c, vec![cmd("1.1", 100, "make", Some((150, 3)))]);
    }

    #[test]
    fn parse_keeps_command_spaces_and_strips_controls() {
        let c = parse("S 1.1 100 echo  a\x1b[31mb\tc\n");
        assert_eq!(c[0].text, "echo  a [31mb c");
    }

    fn render(cmds: &[Cmd], w: u16, h: u16) -> (Vec<String>, Terminal<TestBackend>) {
        render_closing(cmds, w, h, None)
    }

    fn render_closing(
        cmds: &[Cmd],
        w: u16,
        h: u16,
        closing: Option<i64>,
    ) -> (Vec<String>, Terminal<TestBackend>) {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let v = View {
            window: "Etap 11a",
            app: "claude-code",
            owner: "4242",
            cmds,
            now: 1000,
            tick: 0,
            truecolor: true,
            closing,
        };
        term.draw(|f| draw(f, &v)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows = (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect();
        (rows, term)
    }

    fn sample() -> Vec<Cmd> {
        vec![
            cmd("1", 900, "cargo fmt --check", Some((901, 0))),
            cmd(
                "2",
                910,
                "cargo clippy --workspace --all-targets -- -D warnings",
                Some((970, 101)),
            ),
            cmd("3", 980, "cargo test -p rip", None),
        ]
    }

    #[test]
    fn renders_at_40_cols() {
        let (rows, term) = render(&sample(), 40, 6);
        assert!(rows.iter().all(|r| r.chars().count() == 40));
        let t: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
        assert_eq!(t[0], "╶┤ RIPPERDOC ├╴  Etap 11a");
        assert_eq!(t[1], "claude-code · pid 4242");
        assert_eq!(t[2], " ✓       1s  cargo fmt --check");
        assert_eq!(t[3], " ✕101 1m00s  cargo clippy --workspace -…");
        assert_eq!(t[4], " ⠋      20s  cargo test -p rip");
        assert_eq!(t[5], "");
        let buf = term.backend().buffer();
        assert_eq!(buf[(1, 2)].fg, Color::Green);
        assert_eq!(buf[(1, 3)].fg, Color::Red);
        assert_eq!(buf[(1, 4)].fg, Color::Cyan);
        // The mark is a gradient, not one colour.
        assert_ne!(buf[(0, 0)].fg, buf[(5, 0)].fg);
    }

    #[test]
    fn renders_at_100_cols_and_keeps_the_newest_rows() {
        let many: Vec<Cmd> = (0..10)
            .map(|i| cmd(&i.to_string(), 900, &format!("step {i}"), Some((905, 0))))
            .collect();
        let (rows, _) = render(&many, 100, 5);
        assert_eq!(rows[0].trim_end(), "╶┤ RIPPERDOC ├╴  Etap 11a");
        assert_eq!(rows[1].trim_end(), "claude-code · pid 4242");
        // 3 rows fit under the header: the last three commands, newest at the bottom.
        assert_eq!(rows[2].trim_end(), " ✓       5s  step 7");
        assert_eq!(rows[4].trim_end(), " ✓       5s  step 9");
        let (rows, _) = render(&sample(), 100, 6);
        assert_eq!(
            rows[3].trim_end(),
            " ✕101 1m00s  cargo clippy --workspace --all-targets -- -D warnings"
        );
    }

    #[test]
    fn empty_log_and_tiny_panes_do_not_panic() {
        let (rows, _) = render(&[], 40, 4);
        assert_eq!(rows[2].trim_end(), " no commands yet");
        for (w, h) in [(1, 1), (8, 2), (16, 3), (40, 1)] {
            render(&sample(), w, h);
        }
    }

    #[test]
    fn idle_left_counts_from_the_last_end_or_the_start() {
        // Nothing ever ran: from the start of the pane.
        assert_eq!(idle_left(&[], 1000, 700, 900), Some(600));
        assert_eq!(idle_left(&[], 1601, 700, 900), Some(-1));
        // The newest end wins, not the last line.
        let done = [
            cmd("1", 900, "a", Some((950, 0))),
            cmd("2", 800, "b", Some((920, 1))),
        ];
        assert_eq!(idle_left(&done, 1000, 0, 900), Some(850));
        // A stale log (last end long before the pane started) counts from the pane's start.
        assert_eq!(idle_left(&done, 5000, 4990, 900), Some(890));
        assert_eq!(idle_left(&done, 1000, 940, 900), Some(850));
        // Exactly SECS ago is still open; one more second closes it.
        assert_eq!(idle_left(&done, 1850, 0, 900), Some(0));
        assert_eq!(idle_left(&done, 1851, 0, 900), Some(-1));
        // A running command (even an old one) keeps the pane open.
        let busy = [
            cmd("1", 100, "a", Some((110, 0))),
            cmd("2", 120, "sleep", None),
        ];
        assert_eq!(idle_left(&busy, 99999, 0, 900), None);
    }

    #[test]
    fn closing_note_shows_in_the_header_only_when_given() {
        let (rows, _) = render_closing(&sample(), 40, 4, Some(42));
        assert_eq!(
            rows[1].trim_end(),
            "claude-code · pid 4242 · closing in 42s"
        );
        let (rows, _) = render_closing(&sample(), 24, 4, Some(5));
        assert_eq!(rows[1].trim_end(), "claude-… · closing in 5s");
        let (rows, _) = render(&sample(), 40, 4);
        assert_eq!(rows[1].trim_end(), "claude-code · pid 4242");
    }

    #[test]
    fn osc_app_is_sanitised() {
        assert_eq!(osc_app("claude-code"), "claude-code");
        assert_eq!(osc_app("a;b:c\x1b\\d"), "abcd");
    }
}
