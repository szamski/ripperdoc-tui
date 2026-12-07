//! A scrollable text layer: `/help`, the full output of a turn's tools, `/usage`. Esc closes it,
//! `y` copies all of it to the clipboard (OSC 52, which also works over ssh; Rex ignores it, so
//! `copy_out` hands the text to the clipboard tool of the machine too). The
//! layer that lists things to act on (`/queue`, `/undo`, `/search`) is `lists`.

use super::{
    App, Hit, Overlay, STEP,
    icons::{Icon, icon},
    keys, lists, theme as th,
    ui::{bar, clip, fit, fmt_tokens, fmt_wh, reset_in, unix_secs, wrap},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};
use rip_proto::{EventKind, is_whole};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// What a layer keeps of a tool's output, and what a copy sends (terminals cap an OSC 52).
const MAX_OUT: usize = 20_000;
const MAX_COPY: usize = 70_000;

pub(super) struct Viewer {
    pub title: String,
    pub text: String,
    /// First row shown (of the wrapped text), clamped at each draw.
    pub top: usize,
    /// Rows and height at the last draw, for the page keys.
    total: usize,
    h: usize,
    pub note: String,
    /// Bars above the text (`/usage`).
    pub chart: Option<super::chart::Data>,
}

impl Viewer {
    pub fn new(title: &str, text: String) -> Self {
        Self {
            title: title.into(),
            text,
            top: 0,
            total: 0,
            h: 10,
            note: String::new(),
            chart: None,
        }
    }

    fn max(&self) -> usize {
        self.total.saturating_sub(self.h)
    }
}

/// The OSC 52 sequence that puts `text` on the clipboard of the terminal (cut at what terminals
/// accept, on a char boundary).
pub(super) fn osc52(text: &str) -> String {
    let mut end = text.len().min(MAX_COPY);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("\x1b]52;c;{}\x07", STANDARD.encode(&text[..end]))
}

/// A line of a layer is a heading when it starts at the left edge.
fn heading(l: &str) -> bool {
    !l.is_empty() && !l.starts_with(' ')
}

/// A line of the transcript that opens a message of the user: `❯` first.
pub(super) fn is_user_line(l: &Line) -> bool {
    let mark = icon(Icon::Prompt);
    l.spans
        .iter()
        .find(|s| !s.content.trim().is_empty())
        .is_some_and(|s| s.content.trim() == mark)
}

/// Where in `lines` the user's messages start.
pub(super) fn turn_rows<'a>(lines: impl Iterator<Item = &'a Line<'static>>) -> Vec<usize> {
    lines
        .enumerate()
        .filter(|(_, l)| is_user_line(l))
        .map(|(i, _)| i)
        .collect()
}

/// The clipboard tools, the first one that starts wins.
const TOOLS: [(&str, &[&str]); 3] = [
    ("pbcopy", &[]),
    ("wl-copy", &[]),
    ("xclip", &["-selection", "clipboard"]),
];

/// How long a clipboard tool may take before it is killed.
const TOOL_WAIT: Duration = Duration::from_secs(2);

/// A tool of this machine only makes sense where the terminal is on it: not over ssh, not when
/// `RIPPERDOC_NO_CLIPBOARD=1`, and never in a test (it would overwrite the clipboard of whoever
/// runs `cargo test`).
pub(super) fn tool_ok(test: bool, var: impl Fn(&str) -> Option<String>) -> bool {
    !test
        && var("RIPPERDOC_NO_CLIPBOARD").as_deref() != Some("1")
        && var("SSH_CONNECTION").is_none()
        && var("SSH_TTY").is_none()
}

/// Pipe `text` to the clipboard tool, off the UI thread (a tool that hangs is killed after
/// `TOOL_WAIT`). A missing tool is silent. Whether a tool is tried at all is the return value.
pub(super) fn pipe_out(text: &str) -> bool {
    if !tool_ok(cfg!(test), |k| std::env::var(k).ok()) {
        return false;
    }
    let text = text.to_owned();
    std::thread::spawn(move || {
        for (tool, args) in TOOLS {
            let Ok(mut child) = Command::new(tool)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                continue;
            };
            // Written apart: a tool that does not read blocks the write, not the wait.
            let stdin = child.stdin.take();
            let bytes = text.clone();
            std::thread::spawn(move || stdin.map(|mut i| i.write_all(bytes.as_bytes())));
            let start = Instant::now();
            while child.try_wait().is_ok_and(|s| s.is_none()) {
                if start.elapsed() > TOOL_WAIT {
                    let _ = child.kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.wait();
            return;
        }
    });
    true
}

impl App {
    /// Put `text` on the clipboard: the terminal's (OSC 52, at the next frame) and, on this
    /// machine, the system's. Returns the number of lines.
    pub(super) fn copy_out(&mut self, text: &str) -> usize {
        self.emit.push(osc52(text));
        pipe_out(text);
        text.lines().count()
    }

    /// `/copy`: the last reply of the agent (what it wrote after the last message of the user).
    pub(super) fn copy_last(&mut self) {
        let Some(text) = self.last_reply() else {
            self.status = "no reply to copy yet".into();
            return;
        };
        let n = self.copy_out(&text);
        self.status = format!("copied {n} lines");
    }

    fn last_reply(&self) -> Option<String> {
        let evs = self.events.get(self.current.as_ref()?)?;
        let end = evs.iter().rposition(|e| e.kind == EventKind::AgentText)?;
        let start = evs[..=end]
            .iter()
            .rposition(|e| !matches!(e.kind, EventKind::AgentText | EventKind::StateChanged))
            .map_or(0, |i| i + 1);
        let mut text = String::new();
        for e in evs[start..=end]
            .iter()
            .filter(|e| e.kind == EventKind::AgentText)
        {
            if !text.is_empty() && is_whole(&e.payload) {
                text.push_str("\n\n");
            }
            text.push_str(e.payload["text"].as_str().unwrap_or_default());
        }
        Some(text).filter(|t| !t.trim().is_empty())
    }

    pub(super) fn open_help(&mut self) {
        self.overlay = Some(Overlay::Viewer(Viewer::new("Keys", keys::help_text())));
    }

    /// `/usage`: this thread's tokens, cost and context, and the limit windows of the account.
    pub(super) fn open_usage(&mut self) {
        let mut t = String::new();
        if let Some(u) = self.current.as_ref().and_then(|id| self.usage.get(id)) {
            t.push_str("This thread\n");
            if let Some(m) = &u.model {
                t.push_str(&format!("  model    {m}\n"));
            }
            if let Some(max) = u.context_window.filter(|m| *m > 0) {
                t.push_str(&format!(
                    "  context  {} / {} ({:.0}%)\n",
                    fmt_tokens(u.context_used),
                    fmt_tokens(max),
                    u.context_used as f64 * 100.0 / max as f64
                ));
            }
            t.push_str(&format!(
                "  tokens   in {} · out {} · cache read {} · written {}\n",
                fmt_tokens(u.input_tokens),
                fmt_tokens(u.output_tokens),
                fmt_tokens(u.cache_read_tokens),
                fmt_tokens(u.cache_write_tokens)
            ));
            if u.cost_usd > 0.0 {
                t.push_str(&format!(
                    "  cost     ${:.2} at list prices (not a bill on a subscription)\n",
                    u.cost_usd
                ));
            }
            if let Some(e) = u.eco.filter(|_| self.eco) {
                t.push_str(&format!(
                    "  energy   ~{} Wh (estimate)\n",
                    fmt_wh((e.wh_min + e.wh_max) / 2.0)
                ));
            }
            t.push('\n');
        }
        t.push_str("Limits\n");
        let now = unix_secs();
        let mut any = false;
        for l in self.limits.iter().filter(|l| l.resets_at > now) {
            any = true;
            t.push_str(&format!(
                "  {} {}  {:.0}% used · resets in {} · {}{}\n",
                l.provider,
                l.window.replace('_', " "),
                l.used_pct,
                reset_in(l.resets_at - now),
                l.status.replace('_', " "),
                if l.overage { " · overage" } else { "" }
            ));
        }
        if !any {
            t.push_str("  none reported\n");
        }
        let mut v = Viewer::new("Usage", t);
        let d = super::chart::data(
            &self.limits,
            self.current.as_ref().and_then(|id| self.usage.get(id)),
            super::chart::now(),
        );
        v.chart = Some(d).filter(|d| super::chart::height(d) > 0);
        self.overlay = Some(Overlay::Viewer(v));
    }

    /// The tool calls and results of the turn that holds line `at` of the transcript (the last
    /// turn without one), in full: what the folded lines only hint at.
    pub(super) fn open_output(&mut self, at: Option<usize>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let evs = self.events.get(&id).map_or(&[][..], Vec::as_slice);
        let users: Vec<usize> = evs
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == EventKind::UserMsg)
            .map(|(i, _)| i)
            .collect();
        let turn = match at {
            Some(line) => self.turns.iter().filter(|r| **r <= line).count().max(1),
            None => users.len(),
        }
        .min(users.len());
        let from = if turn == 0 { 0 } else { users[turn - 1] };
        let to = users.get(turn).copied().unwrap_or(evs.len());
        let mut text = String::new();
        for e in &evs[from..to] {
            let sub = if e.payload["parent"].is_null() {
                ""
            } else {
                "  "
            };
            match e.kind {
                EventKind::ToolCall => {
                    let name = super::ui::flat(&e.payload["name"]);
                    let arg = super::ui::brief(&e.payload["input"]);
                    text.push_str(&format!("{sub}▸ {name}  {}\n", arg.replace('\n', " ")));
                }
                EventKind::ToolResult => {
                    let bad = e.payload["is_error"] == true;
                    let body = super::ui::flat(&e.payload["content"]);
                    if bad {
                        text.push_str(&format!("{sub}  (failed)\n"));
                    }
                    text.push_str(&indented(&body, sub));
                    text.push('\n');
                }
                _ => {}
            }
        }
        if text.is_empty() {
            self.status = "no tool output in this turn".into();
            return;
        }
        self.overlay = Some(Overlay::Viewer(Viewer::new(
            &format!("Tools · turn {}", turn.max(1)),
            text,
        )));
    }

    pub(super) fn viewer_key(&mut self, mut v: Viewer, k: KeyEvent) -> Option<Viewer> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = v.h.saturating_sub(1).max(1);
        let half = (v.h / 2).max(1);
        v.note.clear();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return None,
            KeyCode::Up | KeyCode::Char('k') => v.top = v.top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => v.top = (v.top + 1).min(v.max()),
            KeyCode::PageUp => v.top = v.top.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => v.top = (v.top + page).min(v.max()),
            KeyCode::Char('u') if ctrl => v.top = v.top.saturating_sub(half),
            KeyCode::Char('d') if ctrl => v.top = (v.top + half).min(v.max()),
            KeyCode::Home | KeyCode::Char('g') => v.top = 0,
            KeyCode::End | KeyCode::Char('G') => v.top = v.max(),
            KeyCode::Char('y') => {
                let n = self.copy_out(&v.text);
                v.note = format!("copied {n} lines");
            }
            _ => {}
        }
        Some(v)
    }

    /// The wheel moves the layer that is open.
    pub(super) fn viewer_wheel(&mut self, v: &mut Viewer, up: bool) {
        v.top = if up {
            v.top.saturating_sub(STEP)
        } else {
            (v.top + STEP).min(v.max())
        };
    }

    /// Both text and list layers are full screens with a title bar and a row of hints.
    pub(super) fn draw_pane(&mut self, f: &mut Frame) {
        let area = f.area();
        f.render_widget(Clear, area);
        th::wash(f.buffer_mut(), area);
        self.pop = None;
        self.view_h = area.height.saturating_sub(4) as usize;
        let [head, body, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let w = area.width as usize;
        match self.overlay.take() {
            Some(Overlay::Viewer(mut v)) => {
                // The charts go above the text when the screen has room for both.
                let body = match v.chart.as_ref().map(|d| (super::chart::height(d), d)) {
                    Some((h, d)) if body.height >= h + 10 => {
                        let [top, rest] =
                            Layout::vertical([Constraint::Length(h + 1), Constraint::Fill(1)])
                                .areas(body);
                        super::chart::draw(f.buffer_mut(), top, d);
                        rest
                    }
                    _ => body,
                };
                let rows = rows_of(&v.text, w.saturating_sub(2));
                (v.total, v.h) = (rows.len(), body.height as usize);
                v.top = v.top.min(v.max());
                let right = format!("{}/{}", (v.top + v.h).min(v.total), v.total);
                head_row(f, self, head, &v.title, &right);
                let shown: Vec<Line> = rows
                    .into_iter()
                    .skip(v.top)
                    .take(v.h)
                    .map(|(head, t)| {
                        let st = if head {
                            th::SECONDARY.fg().bold()
                        } else {
                            th::TEXT.fg()
                        };
                        Line::from(vec![Span::raw(" "), Span::styled(t, st)])
                    })
                    .collect();
                f.render_widget(Paragraph::new(shown), body);
                let line = if v.note.is_empty() {
                    let opts = [
                        "↑↓ PgUp PgDn scroll · y copy · esc close",
                        "↑↓ scroll · y copy · esc",
                        "esc close",
                    ];
                    Line::styled(
                        format!(" {}", fit(&opts, w.saturating_sub(1))),
                        th::MUTED.fg(),
                    )
                } else {
                    Line::styled(
                        format!(" {}", clip(&v.note, w.saturating_sub(1))),
                        th::OK.fg(),
                    )
                };
                f.render_widget(line, foot);
                self.overlay = Some(Overlay::Viewer(v));
            }
            Some(Overlay::Rows(r)) => {
                let r = lists::draw(self, f, r, head, body, foot);
                self.overlay = Some(Overlay::Rows(r));
            }
            o => self.overlay = o,
        }
    }

    /// Whether a layer of this file is open: the screen under it stays as it was.
    pub(super) fn pane_open(&self) -> bool {
        matches!(self.overlay, Some(Overlay::Viewer(_) | Overlay::Rows(_)))
    }
}

/// The title bar of a layer, with a `[×]` that closes it (a phone has no Esc under the thumb).
pub(super) fn head_row(f: &mut Frame, app: &App, head: Rect, title: &str, right: &str) {
    let w = head.width as usize;
    f.render_widget(bar(title, right, w), head);
    let x = head.right().saturating_sub(4);
    f.render_widget(
        Line::styled("[×]", th::MUTED.fg()),
        Rect::new(x, head.y, 3.min(head.width), 1),
    );
    app.hits.borrow_mut().push((
        Rect::new(x, head.y, 3.min(head.width), 1),
        Hit::SettingsClose,
    ));
}

/// `text` as rows of `w` columns; each says whether its line is a heading.
fn rows_of(text: &str, w: usize) -> Vec<(bool, String)> {
    let mut out = vec![];
    for l in text.lines() {
        if l.trim().is_empty() {
            out.push((false, String::new()));
            continue;
        }
        let mut rows: Vec<Line<'static>> = vec![];
        wrap(&mut rows, l, w, Style::new(), "");
        let head = heading(l);
        out.extend(rows.into_iter().map(|r| {
            let t: String = r.spans.iter().map(|s| s.content.as_ref()).collect();
            (head, t)
        }));
    }
    out
}

/// `body` cut at what a layer keeps, each line under `lead` and two spaces.
fn indented(body: &str, lead: &str) -> String {
    let cut: String = if body.len() > MAX_OUT {
        let mut end = MAX_OUT;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n… {} more bytes", &body[..end], body.len() - end)
    } else {
        body.to_string()
    };
    cut.lines()
        .map(|l| format!("{lead}  {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}
