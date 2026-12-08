//! A scrollable text layer: the full output of a turn's tools. Esc closes it,
//! `y` copies all of it to the clipboard (OSC 52, which also works over ssh; Rex ignores it, so
//! `copy_out` hands the text to the clipboard tool of the machine too). The
//! layer that lists things to act on (`/queue`, `/undo`, `/search`) is `lists`.

use super::{
    App, Hit, Overlay, STEP, lists, theme as th,
    toolview::{self, Rows},
    ui::{bar, clip, foot_hints, wrap},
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
use rip_proto::{Event, EventKind, is_whole};
use std::{
    collections::HashSet,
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
    /// What the layer draws instead of `text` (which is then what `y` copies): the events of an
    /// agent's work, laid out by `toolview`, with the rows kept for the width they were made for.
    pub src: Option<Vec<Event>>,
    rich: Option<(usize, Rows)>,
    /// The folds the person opened (`toolview` keys), and whether `e` opened all of them.
    open: HashSet<String>,
    all: bool,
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
            src: None,
            rich: None,
            open: HashSet::new(),
            all: false,
        }
    }

    /// The fold on row `row` of the rich rows, opened or closed.
    fn flip(&mut self, row: usize) {
        let key = self
            .rich
            .as_ref()
            .and_then(|(_, r)| r.folds.iter().find(|(i, _)| *i == row))
            .map(|(_, k)| k.clone());
        if let Some(k) = key {
            if !self.open.remove(&k) {
                self.open.insert(k);
            }
            self.rich = None;
        }
    }

    /// New contents: the text, and the agent's work to draw instead of it (`None`: draw the text).
    pub fn show(&mut self, text: String, src: Option<Vec<Event>>) {
        (self.text, self.src, self.rich) = (text, src, None);
    }

    fn max(&self) -> usize {
        self.total.saturating_sub(self.h)
    }

    /// The view shows the last row (a live layer then keeps following the text as it grows).
    pub fn at_end(&self) -> bool {
        self.total > 0 && self.top >= self.max()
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
        self.toast(format!("Copied {n} line{}", if n == 1 { "" } else { "s" }));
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
        self.overlay = Some(Overlay::List(super::modal::List::help()));
    }

    /// `/usage`: this thread's tokens, cost and context, and the limit windows of the account.
    pub(super) fn open_usage(&mut self) {
        let thread = self
            .current
            .as_ref()
            .and_then(|id| self.usage.get(id))
            .cloned();
        self.overlay = Some(Overlay::Usage(super::usage::Usage::new(
            thread,
            self.limits.clone(),
            self.eco,
        )));
        self.fetch_usage_history();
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
        let mut v = Viewer::new(&format!("Tools · turn {}", turn.max(1)), text);
        // What the layer draws: the calls and results of the turn (a subagent's keep their parent).
        v.src = Some(
            evs[from..to]
                .iter()
                .filter(|e| matches!(e.kind, EventKind::ToolCall | EventKind::ToolResult))
                .cloned()
                .collect(),
        );
        self.overlay = Some(Overlay::Viewer(v));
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
            // Every fold open, or every fold as it was.
            KeyCode::Char('e') if v.src.is_some() => {
                v.all = !v.all;
                v.rich = None;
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
                let inner = w.saturating_sub(2);
                let shown: Vec<Line> = if let Some(src) = &v.src {
                    if v.rich.as_ref().is_none_or(|(rw, _)| *rw != inner) {
                        v.rich = Some((inner, toolview::rows(src, inner, &v.open, v.all)));
                    }
                    let rows = v.rich.as_ref().map_or(&[][..], |(_, r)| &r.lines[..]);
                    (v.total, v.h) = (rows.len(), body.height as usize);
                    v.top = v.top.min(v.max());
                    // The fold rows in view are buttons.
                    for (r, _) in v.rich.iter().flat_map(|(_, r)| &r.folds) {
                        if (v.top..v.top + v.h).contains(r) {
                            let at = Rect::new(body.x, body.y + (r - v.top) as u16, body.width, 1);
                            self.hit(at, Hit::ViewFold(*r));
                        }
                    }
                    let rows = v.rich.as_ref().map_or(&[][..], |(_, r)| &r.lines[..]);
                    rows.iter()
                        .skip(v.top)
                        .take(v.h)
                        .map(|l| {
                            let mut spans = vec![Span::raw(" ")];
                            spans.extend(l.spans.iter().cloned());
                            Line::from(spans).style(l.style)
                        })
                        .collect()
                } else {
                    let rows = rows_of(&v.text, inner);
                    (v.total, v.h) = (rows.len(), body.height as usize);
                    v.top = v.top.min(v.max());
                    rows.into_iter()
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
                        .collect()
                };
                let right = format!("{}/{}", (v.top + v.h).min(v.total), v.total);
                head_row(f, self, head, &v.title, &right);
                f.render_widget(Paragraph::new(shown), body);
                let line = if v.note.is_empty() && v.src.is_some() {
                    foot_hints(
                        &[
                            ("Esc", "close"),
                            ("↑↓", "scroll"),
                            ("e", "unfold all"),
                            ("y", "copy"),
                        ],
                        w,
                    )
                } else if v.note.is_empty() {
                    foot_hints(&[("Esc", "close"), ("↑↓", "scroll"), ("y", "copy")], w)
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

    /// A click on a fold row of the layer.
    pub(super) fn view_fold(&mut self, row: usize) {
        if let Some(Overlay::Viewer(v)) = &mut self.overlay {
            v.flip(row);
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
