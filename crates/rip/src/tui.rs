//! Terminal UI: a pure ripd client. The thread list comes from one `threads.subscribe` stream, the
//! transcript of the selected thread from one `events.subscribe` stream replayed from the last
//! cached `seq`. Both streams reconnect on their own, so a ripd restart only shows as "disconnected".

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
use rip_proto::{Decision, Event, EventKind, Provider, Role, State, Thread, pending_approvals};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

pub fn run() -> Result<()> {
    let mut app = App::new(Conn::open()?);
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

/// Net -> UI messages; `epoch` tells a stale transcript stream from the current one.
enum Msg {
    /// The whole thread list, on every (re)connect.
    Snapshot(Vec<Thread>),
    Thread(Thread),
    Down,
    Event(u64, Event),
}

const PAUSE: Duration = Duration::from_millis(250);

/// A subscription on its own connection, reopened with growing pauses until stopped. Reopening
/// never starts a daemon: whoever restarts ripd may want different flags.
struct Stream {
    stop: Arc<AtomicBool>,
    open: Arc<Mutex<Option<Closer>>>,
}

impl Stream {
    /// `session` runs on each new connection and returns whether it got subscribed; `down` runs
    /// after each lost attempt and returns false once nobody listens any more.
    fn spawn(
        mut session: impl FnMut(Conn) -> bool + Send + 'static,
        down: impl Fn() -> bool + Send + 'static,
    ) -> Self {
        let s = Self {
            stop: Arc::default(),
            open: Arc::default(),
        };
        let (stop, open) = (s.stop.clone(), s.open.clone());
        std::thread::spawn(move || {
            let mut pause = PAUSE;
            while !stop.load(Ordering::Relaxed) {
                if let Ok(c) = Conn::attach() {
                    *open.lock().unwrap() = c.closer().ok();
                    // `stop()` may have run before the closer was stored.
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if session(c) {
                        pause = PAUSE;
                    }
                }
                open.lock().unwrap().take();
                if stop.load(Ordering::Relaxed) || !down() {
                    return;
                }
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(5));
            }
        });
        s
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(c) = self.open.lock().unwrap().take() {
            c.shutdown();
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(m: rip_proto::Rpc, method: &str) -> Option<T> {
    (m.method.as_deref() == Some(method))
        .then(|| serde_json::from_value(m.params.unwrap_or_default()).ok())
        .flatten()
}

fn threads_stream(tx: mpsc::Sender<Msg>) -> Stream {
    let down = tx.clone();
    Stream::spawn(
        move |mut c| {
            let Ok(list) = c
                .call("threads.subscribe", json!({}))
                .and_then(|v| Ok(serde_json::from_value::<Vec<Thread>>(v)?))
            else {
                return false;
            };
            if tx.send(Msg::Snapshot(list)).is_err() {
                return true;
            }
            while let Ok(Some(m)) = c.read() {
                if let Some(t) = decode(m, "thread")
                    && tx.send(Msg::Thread(t)).is_err()
                {
                    break;
                }
            }
            true
        },
        move || down.send(Msg::Down).is_ok(),
    )
}

/// Resumes after the last event it passed on, so a reconnect repeats nothing and skips nothing.
fn events_stream(tx: mpsc::Sender<Msg>, epoch: u64, thread: String, mut next: u64) -> Stream {
    Stream::spawn(
        move |mut c| {
            if c.call(
                "events.subscribe",
                json!({"thread": thread, "from_seq": next}),
            )
            .is_err()
            {
                return false;
            }
            while let Ok(Some(m)) = c.read() {
                if let Some(ev) = decode::<Event>(m, "event") {
                    next = ev.seq + 1;
                    if tx.send(Msg::Event(epoch, ev)).is_err() {
                        break;
                    }
                }
            }
            true
        },
        || true,
    )
}

struct Sub {
    thread: String,
    epoch: u64,
    stream: Stream,
}

struct App {
    conn: Conn,
    /// Threads as ripd lists them; `threads` is the same in display order.
    raw: Vec<Thread>,
    threads: Vec<Thread>,
    list: ListState,
    events: HashMap<String, Vec<Event>>,
    /// (thread, seq) of approval requests this TUI already answered.
    answered: std::collections::HashSet<(String, u64)>,
    /// Index into the selected thread's pending approvals.
    req: usize,
    connected: bool,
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
    fn new(conn: Conn) -> Self {
        let (tx, rx) = mpsc::channel();
        // Lives as long as the process: the UI exits by returning from `main`.
        threads_stream(tx.clone());
        Self {
            conn,
            raw: vec![],
            threads: vec![],
            list: ListState::default(),
            events: Default::default(),
            answered: Default::default(),
            req: 0,
            connected: true,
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
        }
    }

    fn run(&mut self, term: &mut DefaultTerminal) -> Result<()> {
        while !self.quit {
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
                // The daemon may have restarted; the next call then goes through.
                if let Ok(c) = Conn::attach() {
                    self.conn = c;
                }
                None
            }
        }
    }

    /// Store a thread (new or changed) and keep the selection on the same thread.
    fn upsert(&mut self, t: Thread) {
        match self.raw.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = t,
            None => self.raw.push(t),
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let keep = self.selected().map(|t| t.id.clone());
        self.threads = tree(self.raw.clone());
        let i = keep.and_then(|id| self.threads.iter().position(|t| t.id == id));
        self.list
            .select(i.or((!self.threads.is_empty()).then_some(0)));
        self.subscribe();
    }

    /// Make the transcript stream follow the selected thread, replaying only what the cache lacks.
    fn subscribe(&mut self) {
        let Some(id) = self.selected().map(|t| t.id.clone()) else {
            return;
        };
        if self.sub.as_ref().is_some_and(|s| s.thread == id) {
            return;
        }
        if let Some(old) = self.sub.take() {
            old.stream.stop();
        }
        self.epoch += 1;
        let from = self.events.get(&id).map_or(0, |e| e.len() as u64) + 1;
        self.sub = Some(Sub {
            stream: events_stream(self.tx.clone(), self.epoch, id.clone(), from),
            thread: id,
            epoch: self.epoch,
        });
    }

    fn net(&mut self, m: Msg) {
        match m {
            Msg::Snapshot(list) => {
                if !self.connected {
                    // Calls made on the old connection would fail once more.
                    if let Ok(c) = Conn::attach() {
                        self.conn = c;
                    }
                    self.status.clear();
                }
                self.connected = true;
                self.raw = list;
                self.rebuild();
            }
            Msg::Thread(t) => self.upsert(t),
            Msg::Down => self.connected = false,
            Msg::Event(g, ev) if self.sub.as_ref().is_some_and(|s| s.epoch == g) => {
                let cache = self.events.entry(ev.thread.clone()).or_default();
                // The stream resumes from the cache's end, so anything else is a stray.
                if ev.seq == cache.len() as u64 + 1 {
                    cache.push(ev);
                }
            }
            Msg::Event(..) => {}
        }
    }

    /// Approval requests of the selected thread that wait for an answer, oldest first.
    fn pending(&self) -> Vec<&Event> {
        let Some(t) = self.selected() else {
            return vec![];
        };
        let evs = self.events.get(&t.id).map_or(&[][..], Vec::as_slice);
        pending_approvals(evs)
            .into_iter()
            .filter(|e| !self.answered.contains(&(t.id.clone(), e.seq)))
            .collect()
    }

    /// The pending request `a`/`d` answer: the one picked with `[`/`]`.
    fn chosen(&self) -> Option<&Event> {
        let p = self.pending();
        p.get(self.req.min(p.len().saturating_sub(1))).copied()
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
            KeyCode::Char(c @ ('a' | 'd')) if self.input.is_empty() && self.chosen().is_some() => {
                self.answer(if c == 'a' {
                    Decision::Allow
                } else {
                    Decision::Deny
                });
            }
            KeyCode::Char('[' | ']') | KeyCode::Left | KeyCode::Right
                if self.input.is_empty() && !self.pending().is_empty() =>
            {
                let last = self.pending().len() - 1;
                let at = self.req.min(last);
                self.req = if matches!(k.code, KeyCode::Char('[') | KeyCode::Left) {
                    at.saturating_sub(1)
                } else {
                    (at + 1).min(last)
                };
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
        self.req = 0;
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
        let (Some(id), Some((seq, rid))) = (
            self.selected().map(|t| t.id.clone()),
            self.chosen().map(|e| {
                (
                    e.seq,
                    e.payload["request_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
            }),
        ) else {
            return;
        };
        let p = json!({"thread": id, "request_id": rid, "decision": decision});
        if self.call("approval.respond", p).is_some() {
            self.answered.insert((id, seq));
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
                if let Some(t) = self
                    .call("thread.create", p)
                    .and_then(|t| serde_json::from_value::<Thread>(t).ok())
                {
                    let id = t.id.clone();
                    self.upsert(t);
                    self.list
                        .select(self.threads.iter().position(|x| x.id == id));
                    self.scroll = 0;
                    self.req = 0;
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
        let pend: Vec<(u64, String)> = self
            .pending()
            .iter()
            .map(|e| (e.seq, approval_what(&e.payload)))
            .collect();
        let sel = self.req.min(pend.len().saturating_sub(1));
        let [main, waiting, input, help] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(if pend.is_empty() {
                0
            } else {
                pend.len().min(4) as u16 + 2
            }),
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
                        .title(if self.connected {
                            " threads "
                        } else {
                            " threads (disconnected) "
                        })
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

        if !pend.is_empty() {
            // The window of at most four rows that keeps the picked request in view.
            let first = (sel + 1).saturating_sub(4);
            let lines: Vec<Line> = pend
                .iter()
                .enumerate()
                .skip(first)
                .take(4)
                .map(|(i, (_, what))| {
                    let st = if i == sel {
                        Style::new().add_modifier(Modifier::REVERSED)
                    } else {
                        Style::new().fg(Color::Yellow)
                    };
                    Line::styled(format!(" {}/{} {what}", i + 1, pend.len()), st)
                })
                .collect();
            f.render_widget(
                Paragraph::new(lines).block(
                    Block::bordered()
                        .title(" pending approvals ")
                        .border_style(Style::new().fg(Color::Yellow)),
                ),
                waiting,
            );
        }
        f.render_widget(
            Paragraph::new(self.input.as_str()).block(
                Block::bordered()
                    .title(if pend.is_empty() {
                        " message ".to_string()
                    } else {
                        format!(
                            " approval {}/{}: a = allow, d = deny, [ ] or arrows pick ",
                            sel + 1,
                            pend.len()
                        )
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
            "j/k select | Enter send | n new | a/d allow/deny | [ ] pick request | Tab focus | PgUp/PgDn scroll | q quit"
        };
        let line = if !self.connected {
            Line::from("disconnected: reconnecting to ripd...")
                .red()
                .bold()
        } else if self.status.is_empty() {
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
        let pending = self.chosen().map(|e| e.seq);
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
                    let what = approval_what(p);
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

fn approval_what(p: &Value) -> String {
    let tc = &p["tool_call"];
    format!("{} {}", flat(&tc["title"]), brief(&tc["rawInput"])).replace('\n', " ")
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
