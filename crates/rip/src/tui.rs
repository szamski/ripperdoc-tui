//! Terminal UI: a pure ripd client. The thread list is polled once a second; the transcript of the
//! selected thread comes from one `events.subscribe` stream, replayed from the last cached `seq`.

use crate::conn::{Closer, Conn, grok};
use anyhow::Result;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::event::{self, Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph},
};
use rip_proto::{Decision, Event, EventKind, Provider, Role, State, Thread};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn run() -> Result<()> {
    let mut app = App::new(Conn::open()?)?;
    let mut term = ratatui::init();
    let res = app.run(&mut term);
    ratatui::restore();
    res
}

#[derive(PartialEq, Clone, Copy)]
enum Focus {
    List,
    Input,
}

/// New-thread form: provider, cwd, prompt.
struct Form {
    claude: bool,
    cwd: String,
    prompt: String,
    field: usize,
}

/// Net -> UI messages; `epoch` tells a stale stream from the current one.
enum Msg {
    Event(u64, Event),
    Closed(u64),
}

struct Sub {
    thread: String,
    epoch: u64,
    closer: Closer,
}

struct App {
    conn: Conn,
    threads: Vec<Thread>,
    list: ListState,
    events: HashMap<String, Vec<Event>>,
    answered: HashSet<String>,
    focus: Focus,
    input: String,
    form: Option<Form>,
    /// Transcript lines hidden below the viewport; 0 follows the tail.
    scroll: usize,
    status: String,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    sub: Option<Sub>,
    epoch: u64,
    quit: bool,
}

impl App {
    fn new(mut conn: Conn) -> Result<Self> {
        let threads = tree(conn.threads()?);
        let (tx, rx) = mpsc::channel();
        let mut list = ListState::default();
        list.select((!threads.is_empty()).then_some(0));
        Ok(Self {
            conn,
            threads,
            list,
            events: Default::default(),
            answered: Default::default(),
            focus: Focus::List,
            input: String::new(),
            form: None,
            scroll: 0,
            status: String::new(),
            tx,
            rx,
            sub: None,
            epoch: 0,
            quit: false,
        })
    }

    fn run(&mut self, term: &mut DefaultTerminal) -> Result<()> {
        let mut last_tick = Instant::now() - Duration::from_secs(1);
        while !self.quit {
            if last_tick.elapsed() >= Duration::from_secs(1) {
                last_tick = Instant::now();
                self.refresh();
            }
            while let Ok(m) = self.rx.try_recv() {
                self.net(m);
            }
            term.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(100))?
                && let Term::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                self.key(k);
            }
        }
        Ok(())
    }

    fn selected(&self) -> Option<&Thread> {
        self.list.selected().and_then(|i| self.threads.get(i))
    }

    fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        match self.conn.call(method, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.status = format!("{e:#}");
                // The daemon may have died; reopening starts it again.
                if let Ok(c) = Conn::open() {
                    self.conn = c;
                }
                None
            }
        }
    }

    /// Poll the thread list (keeping the selection on the same thread) and keep the stream alive.
    fn refresh(&mut self) {
        let keep = self.selected().map(|t| t.id.clone());
        match self.conn.threads() {
            Ok(ts) => {
                self.threads = tree(ts);
                let i = keep.and_then(|id| self.threads.iter().position(|t| t.id == id));
                self.list
                    .select(i.or((!self.threads.is_empty()).then_some(0)));
            }
            Err(e) => {
                self.status = format!("{e:#}");
                if let Ok(c) = Conn::open() {
                    self.conn = c;
                }
            }
        }
        self.subscribe();
    }

    /// Make the stream follow the selected thread, replaying only what the cache lacks.
    fn subscribe(&mut self) {
        let Some(id) = self.selected().map(|t| t.id.clone()) else {
            return;
        };
        if self.sub.as_ref().is_some_and(|s| s.thread == id) {
            return;
        }
        if let Some(old) = self.sub.take() {
            old.closer.shutdown();
        }
        self.epoch += 1;
        let from = self.events.get(&id).map_or(0, |e| e.len() as u64) + 1;
        let opened = Conn::open().and_then(|mut c| {
            c.call("events.subscribe", json!({"thread": id, "from_seq": from}))?;
            Ok(c)
        });
        let mut c = match opened {
            Ok(c) => c,
            Err(e) => {
                self.status = format!("{e:#}");
                return;
            }
        };
        let Ok(closer) = c.closer() else { return };
        let (epoch, tx) = (self.epoch, self.tx.clone());
        std::thread::spawn(move || {
            while let Ok(Some(m)) = c.read() {
                if m.method.as_deref() == Some("event")
                    && let Ok(ev) = serde_json::from_value(m.params.unwrap_or_default())
                    && tx.send(Msg::Event(epoch, ev)).is_err()
                {
                    return;
                }
            }
            let _ = tx.send(Msg::Closed(epoch));
        });
        self.sub = Some(Sub {
            thread: id,
            epoch,
            closer,
        });
    }

    fn net(&mut self, m: Msg) {
        match m {
            Msg::Closed(g) if self.sub.as_ref().is_some_and(|s| s.epoch == g) => self.sub = None,
            Msg::Event(g, ev) if self.sub.as_ref().is_some_and(|s| s.epoch == g) => {
                let cache = self.events.entry(ev.thread.clone()).or_default();
                if ev.seq != cache.len() as u64 + 1 {
                    return;
                }
                if ev.kind == EventKind::StateChanged
                    && let Ok(s) = serde_json::from_value(ev.payload["state"].clone())
                    && let Some(t) = self.threads.iter_mut().find(|t| t.id == ev.thread)
                {
                    t.state = s;
                }
                cache.push(ev);
            }
            _ => {}
        }
    }

    /// The request to answer: the newest approval request of the selected thread, if it waits.
    fn pending(&self) -> Option<&Event> {
        let t = self.selected()?;
        if t.state != State::AwaitingApproval {
            return None;
        }
        self.events.get(&t.id)?.iter().rev().find(|e| {
            e.kind == EventKind::ApprovalRequest
                && !self
                    .answered
                    .contains(e.payload["request_id"].as_str().unwrap_or_default())
        })
    }

    fn key(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.form.is_some() {
            return self.form_key(k);
        }
        let h = 10;
        match k.code {
            KeyCode::PageUp => self.scroll += h,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(h),
            KeyCode::Tab => {
                self.focus = if self.focus == Focus::List {
                    Focus::Input
                } else {
                    Focus::List
                }
            }
            KeyCode::Char(c @ ('a' | 'd')) if self.input.is_empty() && self.pending().is_some() => {
                self.answer(if c == 'a' {
                    Decision::Allow
                } else {
                    Decision::Deny
                });
            }
            KeyCode::Enter => {
                if self.input.is_empty() {
                    self.focus = Focus::Input;
                } else {
                    self.send();
                }
            }
            _ if self.focus == Focus::Input => match k.code {
                KeyCode::Esc => self.focus = Focus::List,
                KeyCode::Backspace => {
                    self.input.pop();
                }
                KeyCode::Char(c) => self.input.push(c),
                _ => {}
            },
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('n') => {
                let cwd = std::env::current_dir().unwrap_or_default();
                self.form = Some(Form {
                    claude: true,
                    cwd: cwd.display().to_string(),
                    prompt: String::new(),
                    field: 2,
                });
            }
            KeyCode::Char('j') | KeyCode::Down => self.step(1),
            KeyCode::Char('k') | KeyCode::Up => self.step(-1),
            _ => {}
        }
    }

    fn step(&mut self, d: isize) {
        if self.threads.is_empty() {
            return;
        }
        let i = self.list.selected().unwrap_or(0) as isize + d;
        self.list
            .select(Some(i.clamp(0, self.threads.len() as isize - 1) as usize));
        self.scroll = 0;
        self.subscribe();
    }

    fn send(&mut self) {
        let Some(id) = self.selected().map(|t| t.id.clone()) else {
            self.status = "no thread selected (n creates one)".into();
            return;
        };
        let text = std::mem::take(&mut self.input);
        if self
            .call("thread.send", json!({"thread": id, "text": text}))
            .is_some()
        {
            self.scroll = 0;
            self.status.clear();
        } else {
            self.input = text;
        }
    }

    fn answer(&mut self, decision: Decision) {
        let (Some(id), Some(rid)) = (
            self.selected().map(|t| t.id.clone()),
            self.pending()
                .and_then(|e| e.payload["request_id"].as_str().map(String::from)),
        ) else {
            return;
        };
        let p = json!({"thread": id, "request_id": rid, "decision": decision});
        if self.call("approval.respond", p).is_some() {
            self.answered.insert(rid);
            self.status.clear();
        }
    }

    fn form_key(&mut self, k: KeyEvent) {
        let Some(f) = self.form.as_mut() else { return };
        match k.code {
            KeyCode::Esc => self.form = None,
            KeyCode::Tab | KeyCode::Down => f.field = (f.field + 1) % 3,
            KeyCode::BackTab | KeyCode::Up => f.field = (f.field + 2) % 3,
            KeyCode::Enter => {
                let f = self.form.take().unwrap();
                let provider = if f.claude {
                    // Explicit: the user's own default mode (e.g. auto) would never ask.
                    Provider::Claude {
                        permission_mode: Some("default".into()),
                    }
                } else {
                    grok()
                };
                let prompt = (!f.prompt.is_empty()).then_some(f.prompt);
                let p = json!({"provider": provider, "cwd": f.cwd, "prompt": prompt});
                if let Some(t) = self.call("thread.create", p) {
                    self.refresh();
                    let i = self.threads.iter().position(|x| x.id == t["id"]);
                    self.list.select(i);
                    self.scroll = 0;
                    self.subscribe();
                }
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if f.field == 0 => {
                f.claude = !f.claude
            }
            KeyCode::Backspace => {
                match f.field {
                    1 => f.cwd.pop(),
                    2 => f.prompt.pop(),
                    _ => None,
                };
            }
            KeyCode::Char(c) => match f.field {
                1 => f.cwd.push(c),
                2 => f.prompt.push(c),
                _ => {}
            },
            _ => {}
        }
    }

    fn draw(&mut self, f: &mut Frame) {
        let [main, input, help] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(f.area());
        let [side, chat] =
            Layout::horizontal([Constraint::Length(34), Constraint::Fill(1)]).areas(main);

        let items: Vec<ListItem> = self.threads.iter().map(thread_item).collect();
        let focused = |on: bool| Style::new().fg(if on { Color::Cyan } else { Color::DarkGray });
        f.render_stateful_widget(
            List::new(items)
                .block(
                    Block::bordered()
                        .title(" threads ")
                        .border_style(focused(self.focus == Focus::List)),
                )
                .highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
            side,
            &mut self.list,
        );

        let title = self.selected().map_or(" - ".to_string(), |t| {
            format!(" {} {} ", &t.id[..8], provider_name(&t.provider))
        });
        let lines = self.transcript(chat.width.saturating_sub(2) as usize);
        let h = chat.height.saturating_sub(2) as usize;
        self.scroll = self.scroll.min(lines.len().saturating_sub(h));
        let end = lines.len() - self.scroll;
        f.render_widget(
            Paragraph::new(Text::from(lines[end.saturating_sub(h)..end].to_vec()))
                .block(Block::bordered().title(title)),
            chat,
        );

        let waiting = self.pending().is_some();
        f.render_widget(
            Paragraph::new(self.input.as_str()).block(
                Block::bordered()
                    .title(if waiting {
                        " approval pending: a = allow, d = deny "
                    } else {
                        " message "
                    })
                    .border_style(focused(self.focus == Focus::Input)),
            ),
            input,
        );
        if self.focus == Focus::Input && self.form.is_none() {
            f.set_cursor_position((
                input.x
                    + 1
                    + self
                        .input
                        .chars()
                        .count()
                        .min((input.width as usize).saturating_sub(3)) as u16,
                input.y + 1,
            ));
        }

        let hint = if self.form.is_some() {
            "Tab field | Space provider | Enter create | Esc cancel"
        } else {
            "j/k select | Enter send | n new | a/d allow/deny | Tab focus | PgUp/PgDn scroll | q quit"
        };
        let line = if self.status.is_empty() {
            Line::from(hint).dark_gray()
        } else {
            Line::from(self.status.as_str()).red()
        };
        f.render_widget(line, help);

        if let Some(form) = &self.form {
            let area = centered(f.area(), 100, 5);
            f.render_widget(Clear, area);
            let row = |i: usize, label: &str, val: &str| {
                let s = if i == form.field {
                    Style::new().fg(Color::Cyan)
                } else {
                    Style::new()
                };
                // Long values show their tail, where typing happens.
                let room = (area.width as usize).saturating_sub(12);
                let n = val.chars().count();
                let val = if n > room {
                    format!("…{}", val.chars().skip(n - room + 1).collect::<String>())
                } else {
                    val.to_string()
                };
                Line::from(vec![
                    Span::styled(format!("{label:<9}"), s.bold()),
                    Span::styled(val, s),
                ])
            };
            f.render_widget(
                Paragraph::new(vec![
                    row(
                        0,
                        "provider",
                        if form.claude {
                            "< claude >"
                        } else {
                            "< grok >"
                        },
                    ),
                    row(1, "cwd", &form.cwd),
                    row(2, "prompt", &form.prompt),
                ])
                .block(Block::bordered().title(" new thread ")),
                area,
            );
        }
    }

    /// Events -> display lines. AgentText chunks are glued into one message here, not in the DB.
    fn transcript(&self, w: usize) -> Vec<Line<'static>> {
        let Some(t) = self.selected() else {
            return vec![Line::from("no threads yet: press n")];
        };
        let pending = self.pending().map(|e| e.seq);
        let mut out: Vec<Line> = vec![];
        let mut agent = String::new();
        for ev in self.events.get(&t.id).into_iter().flatten() {
            if ev.kind != EventKind::AgentText && !agent.is_empty() {
                wrap(&mut out, &std::mem::take(&mut agent), w, Style::new());
            }
            let p = &ev.payload;
            match ev.kind {
                EventKind::AgentText => agent.push_str(p["text"].as_str().unwrap_or_default()),
                EventKind::UserMsg => {
                    out.push(Line::default());
                    wrap(
                        &mut out,
                        &format!("> {}", p["text"].as_str().unwrap_or_default()),
                        w,
                        Style::new().fg(Color::Cyan).bold(),
                    );
                }
                EventKind::ToolCall => out.push(cut(
                    format!("  * {} {}", flat(&p["name"]), brief(&p["input"])),
                    w,
                    Style::new().fg(Color::Yellow).dim(),
                )),
                EventKind::ToolResult => {
                    let bad = p["is_error"] == true;
                    out.push(cut(
                        format!(
                            "    {} {}",
                            if bad { "x" } else { "->" },
                            flat(&p["content"])
                        ),
                        w,
                        if bad {
                            Style::new().fg(Color::Red).dim()
                        } else {
                            Style::new().dark_gray()
                        },
                    ));
                }
                EventKind::Error => wrap(
                    &mut out,
                    &format!("error: {}", flat(&p["message"])),
                    w,
                    Style::new().fg(Color::Red),
                ),
                EventKind::Info => wrap(
                    &mut out,
                    &flat(&p["message"]),
                    w,
                    Style::new().dark_gray().italic(),
                ),
                EventKind::ApprovalRequest => {
                    let tc = &p["tool_call"];
                    let what = format!("{} {}", flat(&tc["title"]), brief(&tc["rawInput"]));
                    if Some(ev.seq) == pending {
                        let hl = Style::new().fg(Color::Black).bg(Color::Yellow).bold();
                        out.push(Line::default());
                        out.push(cut(format!(" APPROVAL NEEDED: {what}"), w, hl));
                        out.push(Line::styled(
                            format!(" {}  (a = allow, d = deny)", options(&p["options"])),
                            hl,
                        ));
                    } else {
                        out.push(cut(
                            format!("  ? {what}"),
                            w,
                            Style::new().fg(Color::Yellow).dim(),
                        ));
                    }
                }
                EventKind::StateChanged => {}
            }
        }
        wrap(&mut out, &agent, w, Style::new());
        out
    }
}

fn centered(a: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(a.width);
    let h = h.min(a.height);
    Rect::new(a.x + (a.width - w) / 2, a.y + (a.height - h) / 2, w, h)
}

fn provider_name(p: &Provider) -> String {
    match p {
        Provider::Claude { .. } => "claude".into(),
        Provider::Acp { command } => command
            .first()
            .map_or("acp".into(), |c| c.rsplit('/').next().unwrap_or(c).into()),
    }
}

/// Workers right after their coordinator; a worker whose coordinator is gone stays where it was.
fn tree(threads: Vec<Thread>) -> Vec<Thread> {
    let worker_of = |t: &Thread| match &t.role {
        Role::Worker { parent, .. } => Some(parent.clone()),
        _ => None,
    };
    let is_child = |t: &Thread| worker_of(t).is_some_and(|p| threads.iter().any(|c| c.id == p));
    let mut out = Vec::with_capacity(threads.len());
    for t in threads.iter().filter(|t| !is_child(t)) {
        out.push(t.clone());
        out.extend(
            threads
                .iter()
                .filter(|w| worker_of(w).as_ref() == Some(&t.id))
                .cloned(),
        );
    }
    out
}

fn thread_item(t: &Thread) -> ListItem<'static> {
    let (name, color) = match t.state {
        State::Idle => ("idle", Color::Green),
        State::Running => ("running", Color::Yellow),
        State::AwaitingApproval => ("approval", Color::Magenta),
        State::Failed => ("failed", Color::Red),
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let mut cwd = match t.cwd.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => t.cwd.clone(),
    };
    let n = cwd.chars().count();
    if n > 30 {
        cwd = format!("…{}", cwd.chars().skip(n - 29).collect::<String>());
    }
    // A worktree's path is long and says little; its branch is what identifies it.
    if let Some(w) = &t.worktree {
        cwd = format!("worktree {}", w.branch);
    }
    let marker = match t.role {
        Role::Plain => "",
        Role::Coordinator { .. } => "C ",
        Role::Worker { .. } => "  W ",
    };
    ListItem::new(Text::from(vec![
        Line::from(vec![
            Span::raw(format!(
                "{marker}{} {:<7} ",
                &t.id[..8],
                provider_name(&t.provider)
            )),
            Span::styled(name, Style::new().fg(color).bold()),
        ]),
        Line::styled(
            format!(
                "{}  {cwd}",
                if matches!(t.role, Role::Worker { .. }) {
                    "  "
                } else {
                    ""
                }
            ),
            Style::new().dark_gray(),
        ),
    ]))
}

fn options(o: &Value) -> String {
    o.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x["name"].as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Hard-wrap at `w` chars, keeping the message's own newlines.
fn wrap(out: &mut Vec<Line<'static>>, text: &str, w: usize, style: Style) {
    if text.is_empty() {
        return;
    }
    for l in text.split('\n') {
        let cs: Vec<char> = l.chars().collect();
        if cs.is_empty() {
            out.push(Line::default());
        }
        for c in cs.chunks(w.max(1)) {
            out.push(Line::styled(c.iter().collect::<String>(), style));
        }
    }
}

fn cut(s: String, w: usize, style: Style) -> Line<'static> {
    let s = s.replace('\n', " ");
    let s = if s.chars().count() > w {
        format!(
            "{}…",
            s.chars().take(w.saturating_sub(1)).collect::<String>()
        )
    } else {
        s
    };
    Line::styled(s, style)
}

/// Text of a payload value: plain strings, ACP/Claude content blocks, else compact JSON.
fn flat(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(flat).collect::<Vec<_>>().join(" "),
        Value::Object(o) => o
            .get("text")
            .or_else(|| o.get("content"))
            .map_or_else(|| v.to_string(), flat),
        _ => v.to_string(),
    }
}

/// One-line summary of a tool input: its command or path when it has one.
fn brief(input: &Value) -> String {
    ["command", "file_path", "path", "pattern", "url"]
        .iter()
        .find_map(|k| input[k].as_str())
        .map_or_else(|| flat(input), String::from)
}
