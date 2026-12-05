//! Terminal UI: a pure ripd client with one column, so it works in a phone-sized terminal. Home
//! (logo, menu, prompt), a full-screen thread view and full-screen overlays (resume picker, T3
//! import, Orchestrate form). The thread list comes from one `threads.subscribe` stream, the
//! transcript of the open thread from one `events.subscribe` stream replayed from the last cached
//! `seq`. Both streams reconnect on their own, so a ripd restart only shows as "disconnected".

mod activity;
mod ask;
mod attach;
pub(crate) mod chat;
mod complete;
mod edit;
mod icons;
pub(crate) mod logo;
mod md;
mod model;
mod settings;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ask;
#[cfg(test)]
mod tests_complete;
#[cfg(test)]
mod tests_life;
#[cfg(test)]
mod tests_md;
#[cfg(test)]
mod tests_r1;
#[cfg(test)]
mod tests_r2;
mod theme;
mod tools;
pub(crate) mod ui;

use crate::conn::{Closer, Conn, grok, grok_full_access};
use crate::resume;
use anyhow::Result;
use ratatui::{
    DefaultTerminal,
    crossterm::{
        event::{
            self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture,
            EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, Event as Term, KeyCode,
            KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, MouseButton,
            MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
        },
        execute,
        terminal::supports_keyboard_enhancement,
    },
    layout::{Position, Rect},
};
use rip_proto::{
    Activity, AgentCommands, DaemonState, Decision, Event, EventKind, Limit, Provider, QueueState,
    Role, State, T3Imported, T3Thread, Thread, Usage,
    orch::{CoordinatorParams, ProviderChoice},
    pending_approvals,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub fn run(thread: Option<String>) -> Result<()> {
    let mut app = App::new(Conn::open()?);
    app.mode = state::read_mode(&app.home).unwrap_or_else(|| "default".into());
    app.exe = state::Stamp::now();
    // The view saved before a hot-reload exec wins: it is the more recent state.
    match (state::take_view(), thread) {
        (None, Some(t)) => app.open_flag(&t),
        (view, _) => app.restore_view(view),
    }
    app.mouse = state::read_mouse(&app.home);
    app.tools_open = state::read_tools(&app.home);
    app.load_settings();
    app.default_model = state::claude_default_model();
    catch_signals();
    let mut term = init(app.mouse);
    let res = app.run(&mut term);
    restore();
    // Only a user's quit: a lost terminal (an error here) or SIGHUP/SIGTERM must keep the record.
    let sig = SIGNAL.load(Ordering::Relaxed);
    if res.is_ok() && sig == 0 {
        resume::clear();
    }
    if sig != 0 {
        // As the shell would see it had the signal killed us.
        std::process::exit(128 + sig);
    }
    res
}

/// The signal (SIGTERM, SIGHUP) that asked us to end; the main loop sees it within a tick, the
/// terminal is put back by the normal exit path, and the resume record stays.
static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    // A second one means the loop is stuck (a blocked call): give up at once.
    if SIGNAL.swap(sig, Ordering::Relaxed) != 0 {
        // SAFETY: `_exit` is async-signal-safe.
        unsafe { libc::_exit(128 + sig) };
    }
}

fn catch_signals() {
    for sig in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only touches an atomic and may call `_exit`.
        unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
    }
}

/// Bracketed paste makes a pasted brief arrive as one event, newlines and all, instead of as keys
/// (where every newline would send it). Mouse capture turns the wheel (and a finger drag, where
/// the terminal maps it to the wheel) into scroll events; the price is that selecting text needs
/// shift or option, hence the `ctrl+g` switch. Keyboard enhancement (kitty protocol, level 1) is
/// what lets shift+enter differ from enter; terminals without it keep alt+enter and ctrl+j.
fn init(mouse: bool) -> DefaultTerminal {
    let term = ratatui::init();
    // Keep the title the terminal had (pushed on its title stack) to put it back at the end.
    print_now("\x1b[22;0t");
    let _ = execute!(std::io::stdout(), EnableBracketedPaste, EnableFocusChange);
    if mouse {
        let _ = execute!(std::io::stdout(), EnableMouseCapture);
    }
    if supports_keyboard_enhancement().unwrap_or(false) {
        let _ = execute!(
            std::io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
        ENHANCED.store(true, Ordering::Relaxed);
    }
    // ratatui's panic hook leaves the alternate screen and raw mode; the rest (mouse, paste and
    // focus reporting, the kitty flags, the title, the Rex status) would stay on the shell after.
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_modes();
            prev(info)
        }));
    });
    term
}

/// The keyboard flags `init` pushed are still on the terminal's stack.
static ENHANCED: AtomicBool = AtomicBool::new(false);

fn pop_enhancement() {
    if ENHANCED.swap(false, Ordering::Relaxed) {
        let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    }
}

/// Everything `init` switched on, off again (but the alternate screen and raw mode: ratatui's).
fn restore_modes() {
    pop_enhancement();
    let _ = execute!(
        std::io::stdout(),
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange
    );
    print_now("\x1b[23;0t\x1b]7501;state=clear\x1b\\");
}

fn restore() {
    restore_modes();
    ratatui::restore();
}

fn print_now(s: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// `RIPPERDOC_NO_ANIM=1` turns the logo animation off whatever the settings say.
fn no_anim() -> bool {
    std::env::var_os("RIPPERDOC_NO_ANIM").is_some_and(|v| !v.is_empty() && v != "0")
}

fn local_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// A scroll offset that every transcript is clamped below: the top.
const TOP: usize = usize::MAX / 4;

/// Lines per wheel notch (and per arrow press): a phone needs more than one to get anywhere.
const STEP: usize = 3;

#[derive(PartialEq, Clone, Copy, Debug)]
enum Screen {
    Home,
    Thread,
}

/// A full-screen layer over Home or the thread view; it owns the keyboard while open.
enum Overlay {
    Picker(Picker),
    Import(Import),
    Orch(OrchForm),
    Settings(settings::Settings),
    Model(model::Pick),
}

#[derive(Default)]
struct Picker {
    filter: String,
    sel: usize,
    /// Archived threads are listed too (tab).
    archived: bool,
    /// A delete waits for a yes (ctrl+d): the thread's id.
    confirm: Option<String>,
    /// What ripd said a delete would take along (git-ignored files): the yes then forces it.
    ignored: Option<String>,
    /// Only the threads that wait for an answer (the "N need you" chip).
    need: bool,
}

/// `marked` holds T3 thread ids; the rows themselves are `App::t3`.
#[derive(Default)]
struct Import {
    sel: usize,
    marked: HashSet<String>,
}

/// Orchestrate form: slug, provider, prompt (`field` 0, 1, 2).
struct OrchForm {
    slug: String,
    claude: bool,
    prompt: String,
    field: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    New,
    Resume,
    Orch,
    Import(usize),
    Quit,
}

/// What a click on a recorded area does (see `App::click`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    /// A row of the home menu.
    Menu(usize),
    /// A row of the resume picker (index in the filtered list).
    Pick(usize),
    /// A row of the import list (index in `App::t3`).
    Import(usize),
    /// A tool group or subagent line of the transcript.
    Tools,
    /// The agent / model / permission mode caption.
    Mode,
    Input,
    Allow,
    Deny,
    /// The `[stop]` of the status line above the prompt.
    Stop,
    /// Allow and remember the rule (asks first).
    Always,
    /// Deny and say why (asks for the reason first).
    Why,
    /// Send what `Choice` asks about, or turn it down.
    Confirm,
    Cancel,
    /// The `[×]` of the settings layer.
    SettingsClose,
    /// A row of the scrollbar (0 = top): the view jumps to that place of the thread.
    Bar(usize),
    /// The "N need you" chip: the picker, filtered to those threads.
    Need,
    /// The agent and model in the caption of a thread's prompt.
    Model,
    /// An option (row, index) of the agent layer, and its `[ Switch ]`.
    ModelOpt(usize, usize),
    ModelApply,
    /// A row of the settings layer (position among the visible ones).
    SettingsRow(usize),
    /// One of the pending approvals listed above the prompt.
    Approval(usize),
    /// An option row (or "Other", past the last option) of the question card.
    AskOpt(usize),
    /// The card's next / submit button, and its skip button.
    AskNext,
    AskSkip,
}

/// An approval answer in the making: the one that needs more than a key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Choice {
    /// The rule that will be saved is on screen, waiting for a yes.
    Always,
    /// The prompt takes the reason for the deny.
    Reason,
}

/// Net -> UI messages; `epoch` tells a stale transcript stream from the current one.
enum Msg {
    /// The whole thread list, on every (re)connect.
    Snapshot(Vec<Thread>),
    Thread(Box<Thread>),
    /// A thread was deleted.
    Removed(String),
    /// ripd is reloading, or just gave up on it.
    Daemon(DaemonState),
    Down,
    Event(u64, Event),
    /// A piece of the message being written (`kind`: text, thinking, tool_input); never stored.
    Delta(u64, String, String, String),
    /// What a thread is doing now, `None` once its turn is over.
    Activity(String, Option<Box<Activity>>),
    /// What a thread has used, whole, whenever it changes.
    Usage(String, Box<Usage>),
    /// The rate-limit windows of every provider, whole, whenever they change.
    Limits(Vec<Limit>),
    /// The queue of a thread, whole, whenever it changes.
    Queue(u64, String, QueueState),
    /// The slash commands, skills and MCP servers of a thread's agent, whole, when they change.
    Commands(u64, String, AgentCommands),
    /// A thread a usage limit stopped: when it resets (unix seconds; `None` once that is over) and
    /// whether ripd continues it by itself.
    Resume(u64, String, Option<i64>, bool),
}

const PAUSE: Duration = Duration::from_millis(250);
/// ~20 fps, only while the logo moves.
const FRAME: Duration = Duration::from_millis(50);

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

fn activity(m: rip_proto::Rpc) -> Option<Msg> {
    let p = m.params?;
    let a = serde_json::from_value::<Option<Activity>>(p["activity"].clone()).ok()?;
    Some(Msg::Activity(p["thread"].as_str()?.into(), a.map(Box::new)))
}

fn usage(m: rip_proto::Rpc) -> Option<Msg> {
    let p = m.params?;
    let u = serde_json::from_value(p["usage"].clone()).ok()?;
    Some(Msg::Usage(p["thread"].as_str()?.into(), Box::new(u)))
}

fn limits(m: rip_proto::Rpc) -> Option<Msg> {
    let l = serde_json::from_value(m.params?["limits"].clone()).ok()?;
    Some(Msg::Limits(l))
}

fn delta(epoch: u64, m: rip_proto::Rpc) -> Option<Msg> {
    let p = m.params?;
    let s = |k: &str| p[k].as_str().map(String::from);
    Some(Msg::Delta(epoch, s("thread")?, s("kind")?, s("text")?))
}

fn queue(epoch: u64, m: rip_proto::Rpc) -> Option<Msg> {
    let p = m.params?;
    let q = serde_json::from_value(p["queue"].clone()).ok()?;
    Some(Msg::Queue(epoch, p["thread"].as_str()?.into(), q))
}

fn commands(epoch: u64, m: rip_proto::Rpc) -> Option<Msg> {
    let p = m.params?;
    let c = serde_json::from_value(p.clone()).ok()?;
    Some(Msg::Commands(epoch, p["thread"].as_str()?.into(), c))
}

fn resume(epoch: u64, m: rip_proto::Rpc) -> Option<Msg> {
    let p = m.params?;
    Some(Msg::Resume(
        epoch,
        p["thread"].as_str()?.into(),
        p["reset_at"].as_i64(),
        p["auto"].as_bool().unwrap_or(true),
    ))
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
                let msg = match m.method.as_deref() {
                    Some("thread") => decode(m, "thread").map(|t| Msg::Thread(Box::new(t))),
                    Some("thread_removed") => m
                        .params
                        .and_then(|p| p["thread"].as_str().map(|t| Msg::Removed(t.into()))),
                    Some("daemon") => decode(m, "daemon").map(Msg::Daemon),
                    Some("activity") => activity(m),
                    Some("usage") => usage(m),
                    Some("limits") => limits(m),
                    _ => None,
                };
                if let Some(msg) = msg
                    && tx.send(msg).is_err()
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
                let msg = match m.method.as_deref() {
                    Some("delta") => delta(epoch, m),
                    Some("queue") => queue(epoch, m),
                    Some("commands") => commands(epoch, m),
                    Some("resume") => resume(epoch, m),
                    _ => decode::<Event>(m, "event").map(|ev| {
                        next = ev.seq + 1;
                        Msg::Event(epoch, ev)
                    }),
                };
                if let Some(msg) = msg
                    && tx.send(msg).is_err()
                {
                    break;
                }
            }
            true
        },
        || true,
    )
}

/// A `thread.send` that is shown before it is made: on failure the text and chips go back to the prompt.
struct Job {
    thread: String,
    text: String,
    files: Vec<PathBuf>,
    raw: String,
    chips: Vec<PathBuf>,
    /// `thread.send` mode: `queue` for a thread in a turn, `steer` for ctrl+s, else `auto`.
    mode: &'static str,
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
    events: HashMap<String, Vec<Event>>,
    /// Text and thinking streaming in per thread (ripd stores a message only when it is whole).
    live: HashMap<String, chat::Live>,
    /// What each running thread is doing, as ripd last said.
    act: HashMap<String, chat::Act>,
    /// What each thread has used, as ripd last said, and the rate-limit windows of the providers.
    usage: HashMap<String, Usage>,
    limits: Vec<Limit>,
    /// The context a running thread had when its turn began (`None`: not told yet), for the
    /// tokens the turn has added since.
    turn_base: HashMap<String, Option<u64>>,
    /// Show the energy estimate of a thread (setting `eco`).
    eco: bool,
    /// The message just sent to a thread, until ripd has stored it.
    sent: HashMap<String, chat::Sent>,
    /// The transcript of a thread as lines, per width.
    chat: HashMap<String, chat::Cache>,
    /// The send Enter just started, run after the next frame has shown it.
    job: Option<Job>,
    /// Tenth of a second since start while something spins; the spinner frame.
    tick: u64,
    /// (thread, seq) of approval requests this TUI already answered.
    answered: HashSet<(String, u64)>,
    /// Index into the open thread's pending approvals.
    req: usize,
    /// Set while the chosen approval is answered with a rule or a reason.
    choice: Option<Choice>,
    /// The card of the chosen request when it is an `AskUserQuestion` (see `card_now`).
    ask: Option<ask::Card>,
    /// Notifications decided on, delivered by the main loop (`deliver`).
    notices: Vec<rip_proto::notify::Notice>,
    /// Running in Rex (`TERM_PROGRAM=rex`): it reports the open thread's status itself.
    in_rex: bool,
    connected: bool,
    screen: Screen,
    /// The thread of the thread view; may be missing from `threads` for a moment after creation.
    current: Option<String>,
    overlay: Option<Overlay>,
    /// Selected row of the home menu.
    menu: usize,
    input: String,
    /// Byte offset of the cursor in `input` (see `cursor()`); `usize::MAX` is the end.
    cursor: usize,
    /// Images waiting to go with the next message (`/attach`, a pasted path, ctrl+v); image paths
    /// typed into the text count too, see `found`.
    attached: Vec<PathBuf>,
    /// Provider of the next new thread (claude or grok).
    claude: bool,
    /// Permission mode of the next new Claude thread; kept in the config file.
    mode: String,
    /// Model and effort of the next new Claude thread (`None`: claude's own default); the layer
    /// of ctrl+p on Home sets them, for this session.
    new_model: Option<String>,
    new_effort: Option<String>,
    /// The next new thread gets a git worktree of its own (this session; the layer of ctrl+p on
    /// Home).
    new_worktree: bool,
    /// The ripperdoc home: config file and clipboard images.
    home: PathBuf,
    /// ripd is draining for a reload: how many turns it still waits for.
    drain: Option<u64>,
    /// Our binary as it was when we started; a different file on disk means a reload.
    exe: Option<state::Stamp>,
    /// Look at the binary now rather than at the next tick (we just reconnected).
    exe_check: bool,
    /// Transcript lines hidden below the viewport; 0 follows the tail.
    scroll: usize,
    /// Height of the transcript viewport at the last draw, for page-sized scrolling.
    view_h: usize,
    /// (thread, line count) at the last draw: lines that arrive while the user reads history
    /// move `scroll` along, so the view stays on the same text.
    anchor: (String, usize),
    /// Line count when the view was last at the bottom, and so what `↓ N new` counts from.
    bottom: usize,
    /// Queued messages per thread, as ripd last said (only the open thread's stream tells).
    queue: HashMap<String, QueueState>,
    /// Threads waiting for a usage limit to reset: (reset in unix seconds, ripd continues them).
    limit_hold: HashMap<String, (i64, bool)>,
    /// What each thread's agent offers (`/` and `$` completion), as ripd last said.
    agent_cmds: HashMap<String, AgentCommands>,
    /// Prompt completion: selection and listings, and the popup of the frame being drawn.
    comp: complete::State,
    pop: Option<complete::Popup>,
    /// Esc was pressed once on a working thread; the next one stops the agent.
    armed: bool,
    /// Tool groups and subagent blocks are shown in full; `ctrl+t` in a thread, kept in the config.
    tools_open: bool,
    /// Local clock minus ripd's, from the last `activity` (0 on one machine).
    skew: i64,
    /// A fixed clock (unix ms) for tests.
    now_ms: Option<i64>,
    /// The model of the user's own claude settings: what a new Claude thread starts with.
    default_model: Option<String>,
    /// The last title / status sequence written to the terminal.
    osc: String,
    /// The status last told to Rex; `Done` stays until the user does something.
    phase: activity::Phase,
    /// The user stopped the turn: it ends as `idle`, not `done`.
    interrupted: bool,
    /// Clickable areas of the last frame, topmost last.
    hits: RefCell<Vec<(Rect, Hit)>>,
    /// Lines per wheel notch and arrow press in a thread (Settings).
    scroll_lines: usize,
    /// Enter on a working thread steers instead of queueing (Settings).
    steer: bool,
    /// Wheel and touch scrolling (mouse capture); `ctrl+g` switches it and the config keeps it.
    mouse: bool,
    /// The terminal still has to be told about a change of `mouse`.
    mouse_sync: bool,
    status: String,
    cwd: String,
    branch: Option<String>,
    /// `t3.list` of `cwd`: what the import overlay shows.
    t3: Vec<T3Thread>,
    anim: bool,
    /// The terminal window has the keyboard focus (the prompt is dimmed without it).
    focus: bool,
    /// What is under the pointer, by the hitboxes of the last frame.
    hover: Option<Hit>,
    /// The logo frame last drawn (see `logo::frame`): a new one asks for a redraw.
    glitch: u32,
    /// Seconds since start, set before each draw; fixed at 0 without animation.
    t: f32,
    dirty: bool,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    sub: Option<Sub>,
    epoch: u64,
    quit: bool,
}

impl App {
    fn new(conn: Conn) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            conn,
            raw: vec![],
            threads: vec![],
            events: Default::default(),
            live: Default::default(),
            act: Default::default(),
            usage: Default::default(),
            limits: vec![],
            turn_base: Default::default(),
            eco: true,
            sent: Default::default(),
            chat: Default::default(),
            job: None,
            tick: 0,
            answered: Default::default(),
            req: 0,
            choice: None,
            ask: None,
            notices: vec![],
            in_rex: rip_proto::notify::in_rex(std::env::var("TERM_PROGRAM").ok().as_deref()),
            connected: true,
            screen: Screen::Home,
            current: None,
            overlay: None,
            menu: 0,
            input: String::new(),
            cursor: usize::MAX,
            attached: vec![],
            claude: true,
            mode: "default".into(),
            new_model: None,
            new_effort: None,
            new_worktree: false,
            home: rip_proto::home_dir(),
            drain: None,
            exe: None,
            exe_check: false,
            scroll: 0,
            view_h: 10,
            anchor: Default::default(),
            bottom: 0,
            queue: Default::default(),
            limit_hold: Default::default(),
            agent_cmds: Default::default(),
            comp: Default::default(),
            pop: None,
            armed: false,
            tools_open: false,
            skew: 0,
            now_ms: None,
            default_model: None,
            osc: String::new(),
            phase: activity::Phase::Idle,
            interrupted: false,
            hits: RefCell::default(),
            scroll_lines: STEP,
            steer: false,
            mouse: true,
            mouse_sync: false,
            status: String::new(),
            cwd: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            branch: None,
            t3: vec![],
            anim: !no_anim(),
            focus: true,
            hover: None,
            glitch: 0,
            t: 0.0,
            dirty: true,
            tx,
            rx,
            sub: None,
            epoch: 0,
            quit: false,
        }
    }

    fn run(&mut self, term: &mut DefaultTerminal) -> Result<()> {
        self.branch = git_branch(&self.cwd);
        self.refresh_t3();
        // Lives as long as the process: the UI exits by returning from `main`.
        threads_stream(self.tx.clone());
        let start = Instant::now();
        let mut checked = Instant::now();
        while !self.quit && SIGNAL.load(Ordering::Relaxed) == 0 {
            self.report_resume();
            while let Ok(m) = self.rx.try_recv() {
                self.net(m);
                self.dirty = true;
            }
            for n in std::mem::take(&mut self.notices) {
                Self::deliver(&n);
            }
            // A remote connection that sits idle is pinged (and the server's pings answered).
            if !self.conn.keepalive()
                && let Ok(c) = Conn::attach()
            {
                self.conn = c;
            }
            if self.exe_check || checked.elapsed() >= Duration::from_secs(3) {
                (checked, self.exe_check) = (Instant::now(), false);
                if self.exe.as_ref().is_some_and(state::Stamp::changed) {
                    self.hot_reload(term);
                }
            }
            // The logo and the work spinners move; everywhere else a frame is drawn for an event.
            let moving = self.moving();
            if moving {
                // At rest the logo does not change: only a step of a glitch is worth a frame.
                let g = logo::frame(start.elapsed().as_secs_f32());
                if g != self.glitch {
                    (self.glitch, self.dirty) = (g, true);
                }
            }
            if self.spinning() {
                let t = (start.elapsed().as_millis() / 100) as u64;
                if t != self.tick {
                    (self.tick, self.dirty) = (t, true);
                }
            }
            if self.dirty {
                self.t = if self.anim {
                    start.elapsed().as_secs_f32()
                } else {
                    0.0
                };
                term.draw(|f| self.draw(f))?;
                self.dirty = false;
                let osc = self.osc();
                if osc != self.osc {
                    print_now(&osc);
                    self.osc = osc;
                }
            }
            if self.job.is_some() {
                self.run_job();
                self.dirty = true;
            }
            if std::mem::take(&mut self.mouse_sync) {
                let _ = if self.mouse {
                    execute!(std::io::stdout(), EnableMouseCapture)
                } else {
                    execute!(std::io::stdout(), DisableMouseCapture)
                };
            }
            if event::poll(if moving {
                FRAME
            } else {
                Duration::from_millis(100)
            })? {
                match event::read()? {
                    Term::Key(k) if k.kind == KeyEventKind::Press => {
                        self.key(k);
                        self.dirty = true;
                    }
                    // Motion reports (mouse capture sends them all) only move the hover.
                    Term::Mouse(m) if m.kind == MouseEventKind::Moved => {
                        let h = self.hit_at(Position::new(m.column, m.row));
                        if h != self.hover {
                            (self.hover, self.dirty) = (h, true);
                        }
                    }
                    Term::Mouse(m) if matches!(m.kind, MouseEventKind::Drag(_)) => {}
                    Term::FocusGained => (self.focus, self.dirty) = (true, true),
                    Term::FocusLost => (self.focus, self.dirty) = (false, true),
                    Term::Mouse(m) => {
                        self.mouse_event(m);
                        self.dirty = true;
                    }
                    Term::Paste(s) => {
                        self.paste(&s);
                        self.dirty = true;
                    }
                    Term::Resize(..) => self.dirty = true,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// `--thread`: open that thread, or say why not and stay home.
    fn open_flag(&mut self, prefix: &str) {
        match self.conn.resolve(prefix) {
            Ok(id) => self.open_thread(id),
            Err(e) => self.status = e.to_string(),
        }
    }

    /// Tells Rex how to reopen what is on screen (a no-op outside Rex, or when unchanged).
    fn report_resume(&self) {
        let open = (self.screen == Screen::Thread)
            .then_some(self.current.as_deref())
            .flatten();
        resume::sync(open.map(|id| (id, self.cur().map_or("", |t| t.cwd.as_str()))));
    }

    /// Back from an exec: the view the previous image saved.
    fn restore_view(&mut self, v: Option<state::View>) {
        let Some(v) = v else { return };
        self.set_input(v.input);
        self.attached = v.attached.into_iter().filter(|p| p.is_file()).collect();
        self.menu = v.menu;
        self.claude = v.claude;
        if let Some(id) = v.thread {
            self.screen = Screen::Thread;
            self.current = Some(id);
            self.subscribe();
        }
    }

    /// The `rip` on disk is not the one running: save the view, leave the terminal and become the
    /// new one, which restores the view. A failed exec leaves us running and says so.
    fn hot_reload(&mut self, term: &mut DefaultTerminal) {
        let Some(old) = self.exe.take() else { return };
        // A build may still be writing the file: only a stable one is executed.
        let before = state::Stamp::now();
        std::thread::sleep(Duration::from_millis(400));
        if before.is_none() || state::Stamp::now() != before {
            self.exe = Some(old);
            return;
        }
        let view = state::View {
            thread: (self.screen == Screen::Thread)
                .then(|| self.current.clone())
                .flatten(),
            input: self.input.clone(),
            attached: self.attached.clone(),
            menu: self.menu,
            claude: self.claude,
        };
        if let Err(e) = state::save_view(&view) {
            self.exe = before;
            self.status = format!("cannot reload, the view was not saved: {e}");
            return;
        }
        restore();
        let err = state::exec_self();
        *term = init(self.mouse);
        self.exe = before;
        self.status = format!("reload failed: {err}");
    }

    /// ripd's clock as far as we can tell (unix ms).
    fn ripd_now(&self) -> i64 {
        self.now_ms.unwrap_or_else(local_ms) - self.skew
    }

    /// Subagents of the open thread that are still running.
    fn agents_running(&self) -> usize {
        let evs = self
            .current
            .as_ref()
            .and_then(|id| self.events.get(id))
            .map_or(&[][..], Vec::as_slice);
        tools::subs(evs).running
    }

    fn toggle_tools(&mut self) {
        self.tools_open = !self.tools_open;
        if let Err(e) = state::write_tools(&self.home, self.tools_open) {
            self.status = format!("cannot save the choice: {e}");
        }
    }

    /// Title and Rex status of the terminal: the open thread's title and agent with what it is
    /// doing (`working`, `blocked` on an approval, `done` when a turn ended, `error`), `ripperdoc`
    /// and `idle` on Home. `done` stays until the user presses a key or clicks.
    fn osc(&mut self) -> String {
        use activity::Phase;
        let (title, app, raw, msg) = match (self.screen, self.cur()) {
            (Screen::Thread, Some(t)) => {
                let pending = self.pending();
                let (raw, msg) = if t.state == State::AwaitingApproval || !pending.is_empty() {
                    let what = pending.first().map(|e| ui::approval_what(&e.payload));
                    let asks = pending.first().is_some_and(|e| Self::is_question(e));
                    let (phase, lead) = if asks {
                        (Phase::Asking, "Waiting for your answer")
                    } else {
                        (Phase::Blocked, "Waiting for approval")
                    };
                    (phase, what.map_or(lead.into(), |w| format!("{lead}: {w}")))
                } else if self.busy(&t.id) {
                    (Phase::Working, self.doing_now(&t.id))
                } else if t.state == State::Failed {
                    let err = self
                        .events
                        .get(&t.id)
                        .and_then(|e| e.iter().rev().find(|e| e.kind == EventKind::Error));
                    let msg =
                        err.map_or("failed".into(), |e| ui::error_text(&e.payload["message"]));
                    (Phase::Error, msg)
                } else {
                    (Phase::Idle, String::new())
                };
                let app = match &t.provider {
                    Provider::Claude { .. } => "claude-code".to_string(),
                    p => ui::provider_name(p),
                };
                (self.label(t), app, raw, msg)
            }
            _ => (
                "ripperdoc".into(),
                String::new(),
                Phase::Idle,
                String::new(),
            ),
        };
        let (phase, msg) = match (raw, self.phase) {
            (Phase::Idle, Phase::Working | Phase::Blocked | Phase::Asking) if !self.interrupted => {
                (Phase::Done, "finished".into())
            }
            (Phase::Idle, Phase::Done) => (Phase::Done, "finished".into()),
            _ => (raw, msg),
        };
        if !matches!(phase, Phase::Working | Phase::Blocked | Phase::Asking) {
            self.interrupted = false;
        }
        self.phase = phase;
        activity::osc(phase, &app, &title, &msg)
    }

    /// The user acted: a finished turn counts as seen.
    fn seen(&mut self) {
        if self.phase == activity::Phase::Done {
            self.phase = activity::Phase::Idle;
        }
    }

    fn moving(&self) -> bool {
        self.anim && self.screen == Screen::Home && self.overlay.is_none()
    }

    /// The open thread, once ripd has told us about it.
    fn cur(&self) -> Option<&Thread> {
        let id = self.current.as_ref()?;
        self.threads.iter().find(|t| &t.id == id)
    }

    fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        match self.conn.call(method, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.status = format!("{e:#}");
                // The daemon may have restarted; the next call then goes through (ripd's own
                // refusal says nothing about the connection).
                if e.downcast_ref::<crate::conn::RpcFail>().is_none()
                    && let Ok(c) = Conn::attach()
                {
                    self.conn = c;
                }
                None
            }
        }
    }

    /// An unreadable or failing `t3.list` is just "nothing to import" here; `rip import t3` says why.
    fn refresh_t3(&mut self) {
        self.t3 = self
            .conn
            .call("t3.list", json!({"cwd": self.cwd}))
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
    }

    fn t3_new(&self) -> usize {
        self.t3
            .iter()
            .filter(|t| t.imported_thread.is_none())
            .count()
    }

    fn items(&self) -> Vec<Item> {
        let mut v = vec![Item::New, Item::Resume, Item::Orch];
        if self.t3_new() > 0 {
            v.push(Item::Import(self.t3_new()));
        }
        v.push(Item::Quit);
        v
    }

    /// Store a thread (new or changed).
    fn upsert(&mut self, t: Thread) {
        match self.raw.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = t,
            None => self.raw.push(t),
        }
        self.threads = tree(self.raw.clone());
    }

    /// A thread is gone (deleted here or elsewhere); the screen that showed it goes home.
    fn forget(&mut self, id: &str) {
        self.raw.retain(|t| t.id != id);
        self.threads = tree(self.raw.clone());
        self.events.remove(id);
        self.live.remove(id);
        self.act.remove(id);
        self.usage.remove(id);
        self.turn_base.remove(id);
        self.sent.remove(id);
        self.chat.remove(id);
        self.queue.remove(id);
        self.agent_cmds.remove(id);
        if self.current.as_deref() == Some(id) {
            self.go_home();
        }
    }

    /// Make the transcript stream follow the open thread, replaying only what the cache lacks.
    fn subscribe(&mut self) {
        let Some(id) = self.current.clone() else {
            if let Some(old) = self.sub.take() {
                old.stream.stop();
            }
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

    fn open_thread(&mut self, id: String) {
        self.screen = Screen::Thread;
        self.current = Some(id);
        self.overlay = None;
        self.input.clear();
        self.scroll = 0;
        self.req = 0;
        self.choice = None;
        self.phase = activity::Phase::Idle;
        self.status.clear();
        self.subscribe();
    }

    fn go_home(&mut self) {
        self.screen = Screen::Home;
        self.current = None;
        self.scroll = 0;
        self.phase = activity::Phase::Idle;
        self.subscribe();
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
                    self.refresh_t3();
                    // A reload of ripd usually comes with a new `rip`.
                    self.exe_check = true;
                }
                self.connected = true;
                self.drain = None;
                // ripd tells the activity of every running thread again right after this.
                self.act.clear();
                self.turn_base.clear();
                self.threads = tree(list.clone());
                self.raw = list;
            }
            Msg::Thread(t) => {
                if !matches!(t.state, State::Running | State::AwaitingApproval) {
                    self.act.remove(&t.id);
                    self.turn_base.remove(&t.id);
                }
                self.notify_change(&t);
                self.upsert(*t);
            }
            Msg::Removed(id) => self.forget(&id),
            Msg::Activity(id, Some(a)) => {
                self.skew = local_ms() - a.now;
                let ran = Duration::from_millis((a.now - a.since).max(0) as u64);
                let start = Instant::now().checked_sub(ran).unwrap_or_else(Instant::now);
                let act = chat::Act {
                    status: a.status,
                    detail: a.detail,
                    start,
                };
                if self.act.insert(id.clone(), act).is_none() {
                    let base = self.usage.get(&id).map(|u| u.context_used);
                    self.turn_base.insert(id, base);
                }
            }
            Msg::Activity(id, None) => {
                self.act.remove(&id);
                self.turn_base.remove(&id);
            }
            Msg::Usage(id, u) => {
                if let Some(b) = self.turn_base.get_mut(&id) {
                    b.get_or_insert(u.context_used);
                }
                self.usage.insert(id, *u);
            }
            Msg::Limits(l) => self.limits = l,
            Msg::Delta(g, thread, kind, text)
                if self.sub.as_ref().is_some_and(|s| s.epoch == g) =>
            {
                self.live.entry(thread).or_default().push(&kind, &text);
            }
            Msg::Delta(..) => {}
            Msg::Queue(g, thread, q) if self.sub.as_ref().is_some_and(|s| s.epoch == g) => {
                self.queue.insert(thread, q);
            }
            Msg::Queue(..) => {}
            Msg::Commands(g, thread, c) if self.sub.as_ref().is_some_and(|s| s.epoch == g) => {
                self.agent_cmds.insert(thread, c);
            }
            Msg::Commands(..) => {}
            Msg::Resume(g, thread, reset, auto)
                if self.sub.as_ref().is_some_and(|s| s.epoch == g) =>
            {
                match reset {
                    Some(r) => self.limit_hold.insert(thread, (r, auto)),
                    None => self.limit_hold.remove(&thread),
                };
            }
            Msg::Resume(..) => {}
            Msg::Daemon(d) => {
                self.drain = d.draining.then_some(d.active_turns);
                if let Some(e) = d.error.filter(|_| !d.draining) {
                    self.status = e;
                }
            }
            Msg::Down => self.connected = false,
            Msg::Event(g, ev) if self.sub.as_ref().is_some_and(|s| s.epoch == g) => {
                let cache = self.events.entry(ev.thread.clone()).or_default();
                // The stream resumes from the cache's end, so anything else is a stray.
                if ev.seq == cache.len() as u64 + 1 {
                    // The stored message is the whole of what was streaming in, or the turn is over.
                    match ev.kind {
                        EventKind::UserMsg => {
                            self.sent.remove(&ev.thread);
                        }
                        // A subagent's tool call is not the end of the main agent's message.
                        EventKind::AgentText | EventKind::ToolCall
                            if ev.payload["parent"].is_null() =>
                        {
                            self.live.remove(&ev.thread);
                        }
                        EventKind::StateChanged
                            if matches!(ev.payload["state"].as_str(), Some("idle" | "failed")) =>
                        {
                            self.live.remove(&ev.thread);
                            self.sent.remove(&ev.thread);
                        }
                        _ => {}
                    }
                    cache.push(ev);
                }
            }
            Msg::Event(..) => {}
        }
    }

    /// A thread changed state: if that needs the user (an approval, a question) or ends a turn,
    /// and the window is not the one they are looking at, queue a notification. Settings are read
    /// from the config file each time, so a change in Settings counts at once.
    fn notify_change(&mut self, t: &Thread) {
        use rip_proto::notify;
        let Some(was) = self.raw.iter().find(|x| x.id == t.id).map(|x| x.state) else {
            return;
        };
        if matches!(t.role, Role::Worker { .. }) {
            return;
        }
        let cfg = notify::Cfg::read(&self.home);
        // Inside Rex the open thread is already announced by the status OSC 7501 (blocked / idle /
        // error), and a second one would be a duplicate; the others are not in that status at
        // all, so they get the system notification.
        let open = self.screen == Screen::Thread && self.current.as_deref() == Some(&t.id);
        if let Some(kind) = notify::kind_of(was, t.state)
            && notify::decide(&cfg, kind, self.focus)
            && !(self.in_rex && open)
        {
            self.notices
                .push(notify::notice(kind, &self.label(t), &cfg));
        }
    }

    /// Show a notification with `osascript` (`RIPPERDOC_NO_NOTIFY` silences it, for tests).
    fn deliver(n: &rip_proto::notify::Notice) {
        if std::env::var_os("RIPPERDOC_NO_NOTIFY").is_some_and(|v| !v.is_empty() && v != "0") {
            return;
        }
        rip_proto::notify::system(n);
    }

    /// The request is an `AskUserQuestion`: it has `questions` to show as a card.
    fn is_question(e: &Event) -> bool {
        e.payload["questions"]
            .as_array()
            .is_some_and(|q| !q.is_empty())
    }

    /// The first request waiting is a question (what the terminal status says).
    fn asking(&self) -> bool {
        self.pending().first().is_some_and(|e| Self::is_question(e))
    }

    /// The card of the chosen request, made when it is a question and dropped when it is not (or
    /// is gone: answered elsewhere, turn over).
    fn card_now(&mut self) -> Option<&mut ask::Card> {
        let want = self.chosen().and_then(|e| {
            let qs = rip_proto::ask::parse(&e.payload["questions"])?;
            Some((e.seq, qs))
        });
        match (want, self.current.clone()) {
            (Some((seq, qs)), Some(thread)) => {
                if !self
                    .ask
                    .as_ref()
                    .is_some_and(|c| c.thread == thread && c.seq == seq)
                {
                    self.ask = Some(ask::Card::new(thread, seq, qs));
                }
            }
            _ => self.ask = None,
        }
        self.ask.as_mut()
    }

    /// What the card asked of us: send the answers, or skip (a deny with a reason).
    fn card_out(&mut self, out: ask::Out) {
        match out {
            ask::Out::Stay => {}
            ask::Out::Skip => {
                self.answer_with(Decision::Deny, false, Some("skipped the question".into()));
            }
            ask::Out::Submit(answers) => {
                let (Some(id), Some((seq, rid))) = (
                    self.current.clone(),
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
                let p = json!({"thread": id, "request_id": rid, "answers": answers});
                if self.call("approval.answer", p).is_some() {
                    self.answered.insert((id, seq));
                    self.status.clear();
                }
            }
        }
    }

    /// Approval requests of the open thread that wait for an answer, oldest first.
    fn pending(&self) -> Vec<&Event> {
        let Some(id) = &self.current else {
            return vec![];
        };
        let evs = self.events.get(id).map_or(&[][..], Vec::as_slice);
        pending_approvals(evs)
            .into_iter()
            .filter(|e| !self.answered.contains(&(id.clone(), e.seq)))
            .collect()
    }

    /// The pending request `a`/`d` answer: the one picked with `[`/`]`.
    fn chosen(&self) -> Option<&Event> {
        let p = self.pending();
        p.get(self.req.min(p.len().saturating_sub(1))).copied()
    }

    /// The answer in the making, dropped once its request is gone (answered elsewhere, turn over).
    fn choice_now(&mut self) -> Option<Choice> {
        if self.chosen().is_none() {
            self.choice = None;
        }
        self.choice
    }

    /// Always allow and a reason need the Claude adapter; other agents keep their own options.
    fn rich_approvals(&self) -> bool {
        matches!(
            self.cur().map(|t| &t.provider),
            Some(Provider::Claude { .. })
        )
    }

    /// The rule "always allow" would save for the chosen request.
    fn rule(&self) -> Option<String> {
        let tc = &self.chosen()?.payload["tool_call"];
        Some(rip_proto::rules::rule_for(
            tc["title"].as_str().unwrap_or_default(),
            &tc["rawInput"],
        ))
    }

    /// Start `c` for the chosen request (a reason is typed in the prompt, which is empty now).
    fn open_choice(&mut self, c: Choice) {
        if self.chosen().is_some() && self.rich_approvals() {
            self.choice = Some(c);
        }
    }

    /// Enter / the confirm button of a choice.
    fn confirm_choice(&mut self) {
        match self.choice_now() {
            Some(Choice::Always) => self.answer_with(Decision::Allow, true, None),
            Some(Choice::Reason) => {
                let why = self.input.trim().to_string();
                self.answer_with(Decision::Deny, false, Some(why).filter(|w| !w.is_empty()));
            }
            None => {}
        }
    }

    fn cancel_choice(&mut self) {
        if self.choice.take() == Some(Choice::Reason) {
            self.input.clear();
        }
    }

    /// What names a thread: T3 title, program, first prompt, worktree branch, directory.
    fn label(&self, t: &Thread) -> String {
        let text = match (&t.title, &t.imported_from, &t.role) {
            (Some(title), ..) => title.clone(),
            (_, Some(i), _) => i.title.clone(),
            (.., Role::Coordinator { program }) => format!("orchestrate {program}"),
            (.., Role::Worker { unit, .. }) => format!("worker {unit}"),
            _ => self
                .events
                .get(&t.id)
                .and_then(|e| e.iter().find(|e| e.kind == EventKind::UserMsg))
                .map(|e| ui::flat(&e.payload["text"]))
                .or_else(|| t.worktree.as_ref().map(|w| w.branch.clone()))
                .unwrap_or_else(|| t.cwd.rsplit('/').next().unwrap_or(&t.cwd).to_string()),
        };
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// How a thread that made another one is called; its short id when it is gone.
    fn parent_label(&self, id: &str) -> String {
        self.threads
            .iter()
            .find(|t| t.id == id)
            .map_or_else(|| id[..8.min(id.len())].to_string(), |t| self.label(t))
    }

    fn provider(&self) -> Provider {
        if self.claude {
            // Always explicit: the user's own default mode in claude's settings would win otherwise.
            Provider::Claude {
                permission_mode: Some(self.mode.clone()),
                model: self.new_model.clone(),
                effort: self.new_effort.clone(),
            }
        } else if self.mode == rip_proto::FULL_ACCESS {
            // The only mode grok has besides asking about everything.
            grok_full_access()
        } else {
            grok()
        }
    }

    /// The open thread is in a turn (or the message that starts one has just been sent).
    fn busy(&self, id: &str) -> bool {
        self.sent.contains_key(id)
            || self
                .threads
                .iter()
                .any(|t| t.id == id && matches!(t.state, State::Running | State::AwaitingApproval))
    }

    /// The thread view is showing a thread whose agent is working.
    fn stoppable(&self) -> bool {
        self.screen == Screen::Thread
            && self.overlay.is_none()
            && self.current.as_deref().is_some_and(|id| self.busy(id))
    }

    fn key(&mut self, k: KeyEvent) {
        self.seen();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let armed = std::mem::take(&mut self.armed);
        if ctrl && matches!(k.code, KeyCode::Char('c' | 'q')) {
            // While the agent works ctrl+c stops it instead of leaving; ctrl+q always leaves.
            if k.code == KeyCode::Char('c') && self.stoppable() {
                return self.interrupt();
            }
            self.quit = true;
            return;
        }
        if ctrl && k.code == KeyCode::Char('g') {
            return self.toggle_mouse();
        }
        if self.overlay.is_some() {
            return self.overlay_key(k);
        }
        if k.code == KeyCode::F(2) {
            return self.open_settings();
        }
        // A question owns the keyboard (what is typed is its "Other"); ctrl and alt keys still work.
        if self.screen == Screen::Thread
            && !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && let Some(c) = self.card_now()
        {
            let out = c.key(k);
            return self.card_out(out);
        }
        // The popup comes before everything below: Esc closes it (and is not the first half of
        // esc esc), ctrl+p / ctrl+n move in it.
        if self.complete_key(k) {
            return;
        }
        if k.code == KeyCode::Esc && armed && self.stoppable() {
            return self.interrupt();
        }
        match k.code {
            KeyCode::BackTab => return self.cycle_mode(),
            // A terminal that cannot tell shift+enter from enter still sends alt+enter as such.
            KeyCode::Enter
                if k.modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                self.insert("\n");
                return;
            }
            _ => {}
        }
        if ctrl && self.edit_chord(k) {
            return;
        }
        if ctrl {
            match k.code {
                KeyCode::Char('n') => {
                    self.create(None, &[]);
                }
                KeyCode::Home if self.screen == Screen::Thread => self.scroll = TOP,
                KeyCode::End if self.screen == Screen::Thread => self.scroll = 0,
                KeyCode::Char('j') => self.insert("\n"),
                KeyCode::Char('x') => {
                    if !self.drop_chip() && self.input.is_empty() && self.screen == Screen::Thread {
                        self.unqueue(false);
                    }
                }
                KeyCode::Char('v') => self.paste_clipboard(),
                KeyCode::Char('r') => self.open_picker(),
                KeyCode::Char('o') => self.open_orch(),
                KeyCode::Char('t') if self.screen == Screen::Thread => self.toggle_tools(),
                KeyCode::Char('t') => self.open_import(),
                KeyCode::Char('p') => self.open_model(),
                KeyCode::Char('s') if self.screen == Screen::Thread => self.send_with(true),
                KeyCode::Char('e') if self.screen == Screen::Thread => self.scroll = 0,
                KeyCode::Char('u') if self.screen == Screen::Thread => {
                    self.scroll += (self.view_h / 2).max(1)
                }
                KeyCode::Char('d') if self.screen == Screen::Thread => {
                    self.scroll = self.scroll.saturating_sub((self.view_h / 2).max(1))
                }
                _ => {}
            }
            return;
        }
        match self.screen {
            Screen::Home => self.home_key(k),
            Screen::Thread => self.thread_key(k),
        }
    }

    /// The ctrl chords of the line editor. ctrl+e and ctrl+u scroll a thread while its prompt is
    /// empty (there is nothing to edit then).
    fn edit_chord(&mut self, k: KeyEvent) -> bool {
        let scrolls = self.screen == Screen::Thread && self.input.is_empty();
        match k.code {
            KeyCode::Char('a' | 'b' | 'f' | 'w' | 'k') => {}
            KeyCode::Char('e' | 'u') if !scrolls => {}
            _ => return false,
        }
        self.type_into_input(k);
        true
    }

    /// What the prompt's last word asks to complete, for the open thread (or Home).
    fn popup(&mut self) -> Option<complete::Popup> {
        if self.choice == Some(Choice::Reason) {
            return None;
        }
        let thread = self
            .current
            .as_ref()
            .and_then(|id| self.threads.iter().find(|t| &t.id == id));
        let src = complete::Sources {
            agent: self.current.as_ref().and_then(|id| self.agent_cmds.get(id)),
            claude: thread.map_or(self.claude, |t| {
                matches!(t.provider, Provider::Claude { .. })
            }),
            thread: thread.is_some(),
            cwd: thread.map_or(self.cwd.as_str(), |t| t.cwd.as_str()),
            remote: crate::conn::remote_url().is_some(),
        };
        // The popup completes the last word: only while that is where the cursor is.
        if self.cursor() != self.input.len() {
            return None;
        }
        self.comp.popup(&self.input, &src)
    }

    /// A key while the completion popup is open; `false` leaves it to the prompt.
    fn complete_key(&mut self, k: KeyEvent) -> bool {
        let Some(p) = self.popup() else { return false };
        match self.comp.key(&p, &self.input, k) {
            complete::Act::Pass => false,
            complete::Act::Eat => true,
            complete::Act::Accept => {
                let done = p.accepted(&self.input);
                self.set_input(done);
                true
            }
        }
    }

    /// The cursor, always on a char boundary inside `input`.
    fn cursor(&self) -> usize {
        edit::clamp(&self.input, self.cursor)
    }

    /// The prompt becomes `s`, the cursor after it.
    fn set_input(&mut self, s: String) {
        self.cursor = usize::MAX;
        self.input = s;
    }

    /// Text at the cursor (typing, a paste).
    fn insert(&mut self, t: &str) {
        edit::insert(&mut self.input, &mut self.cursor, t);
    }

    /// Keys of the prompt: text, and the line editor (`edit::apply`); Alt/Ctrl chords are never text.
    fn type_into_input(&mut self, k: KeyEvent) {
        edit::apply(&mut self.input, &mut self.cursor, k);
    }

    fn home_key(&mut self, k: KeyEvent) {
        let n = self.items().len();
        match k.code {
            KeyCode::Up if self.input.is_empty() => self.menu = self.menu.saturating_sub(1),
            KeyCode::Down if self.input.is_empty() => self.menu = (self.menu + 1).min(n - 1),
            KeyCode::Esc => {
                self.input.clear();
                self.attached.clear();
            }
            KeyCode::Enter if self.input.is_empty() && self.attached.is_empty() => {
                let item = self.items()[self.menu.min(n - 1)];
                self.activate(item);
            }
            KeyCode::Enter => self.start(),
            _ => self.type_into_input(k),
        }
    }

    /// Enter on Home with a prompt: a new thread whose first message is the prompt. On failure the
    /// prompt and the chips are back in the input.
    fn start(&mut self) {
        if self.slash() {
            return;
        }
        let (text, files) = self.split_input();
        if text.is_empty() && files.is_empty() {
            return;
        }
        let (raw, chips) = (
            std::mem::take(&mut self.input),
            std::mem::take(&mut self.attached),
        );
        if !self.create(Some(text), &files) {
            self.set_input(raw);
            self.attached = chips;
        }
    }

    // ---- prompt: attachments, paste, mode ----------------------------------------------------

    /// Image paths in the text, by position: a word that names an existing image file.
    fn found(&self) -> Vec<(std::ops::Range<usize>, PathBuf)> {
        attach::tokens(&self.input)
            .into_iter()
            .filter(|t| attach::is_image(std::path::Path::new(&t.value)))
            .filter_map(|t| Some((t.range, attach::resolve(&t.value, &self.cwd)?)))
            .collect()
    }

    /// What Enter sends: the text without the image paths in it, and every image (chips first).
    fn split_input(&self) -> (String, Vec<PathBuf>) {
        let mut files = self.attached.clone();
        let (mut text, mut at) = (String::new(), 0);
        for (r, p) in self.found() {
            text.push_str(&self.input[at..r.start]);
            at = r.end + usize::from(self.input[r.end..].starts_with(' '));
            if !files.contains(&p) {
                files.push(p);
            }
        }
        text.push_str(&self.input[at..]);
        (text.trim().to_string(), files)
    }

    /// `/attach <path>...`: images become chips, any other file puts its path in the text, where
    /// the agent reads it from.
    fn slash(&mut self) -> bool {
        if self.input.trim() == "/settings" {
            self.input.clear();
            self.open_settings();
            return true;
        }
        if self.screen == Screen::Thread && self.input.trim() == "/queue clear" {
            self.input.clear();
            self.unqueue(true);
            return true;
        }
        let Some(rest) = self.input.trim_start().strip_prefix("/attach") else {
            return false;
        };
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return false;
        }
        let words = attach::tokens(rest);
        if words.is_empty() {
            self.status = "usage: /attach <path to a file or an image>".into();
            return true;
        }
        let (mut chips, mut text) = (vec![], String::new());
        for w in words {
            match attach::resolve(&w.value, &self.cwd) {
                Some(p) if attach::is_image(&p) => chips.push(p),
                Some(p) => text.push_str(&format!("{} ", attach::quoted(&p))),
                None => {
                    self.status = format!("no such file: {}", w.value);
                    return true;
                }
            }
        }
        for p in chips {
            if !self.attached.contains(&p) {
                self.attached.push(p);
            }
        }
        self.set_input(text);
        self.status.clear();
        true
    }

    /// A paste. A dragged file arrives as its path: an image becomes a chip, other files put the
    /// path in the text. Anything else is text, multi-line included.
    fn paste(&mut self, s: &str) {
        if self.overlay.is_some() {
            return;
        }
        if self.screen == Screen::Thread
            && let Some(c) = self.card_now()
        {
            return c.paste(s);
        }
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        let words = attach::tokens(s.trim());
        let files: Vec<PathBuf> = words
            .iter()
            .filter(|w| w.value.starts_with('/') || w.value.starts_with("~/"))
            .filter_map(|w| attach::resolve(&w.value, &self.cwd))
            .collect();
        if !s.trim().contains('\n') && !words.is_empty() && files.len() == words.len() {
            for p in files {
                if attach::is_image(&p) {
                    if !self.attached.contains(&p) {
                        self.attached.push(p);
                    }
                } else {
                    self.insert(&format!("{} ", attach::quoted(&p)));
                }
            }
        } else {
            self.insert(&s);
        }
    }

    /// ctrl+v: an image on the clipboard becomes a chip, otherwise its text is pasted. A terminal
    /// that already turns cmd+v into a paste never gets here for text.
    fn paste_clipboard(&mut self) {
        match attach::clipboard_image(&state::attachments_dir(&self.home)) {
            Some(p) => self.attached.push(p),
            None => {
                if let Some(t) = attach::clipboard_text() {
                    self.paste(&t);
                }
            }
        }
    }

    /// ctrl+x: remove the last chip; those typed into the text come after the added ones. False
    /// when there was none.
    fn drop_chip(&mut self) -> bool {
        if let Some((r, _)) = self.found().pop() {
            let end = r.end + usize::from(self.input[r.end..].starts_with(' '));
            self.input.replace_range(r.start..end, "");
            self.cursor = r.start;
        } else if let Some(p) = self.attached.pop() {
            forget_clips(&self.home, &[p]);
        } else {
            return false;
        }
        true
    }

    /// ctrl+x on an empty prompt takes the last queued message back into the prompt (its text and
    /// attachments); `/queue clear` drops all of them.
    fn unqueue(&mut self, all: bool) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let last = if all {
            None
        } else {
            self.queue.get(&id).and_then(|q| q.items.last()).cloned()
        };
        let params = json!({"thread": id, "all": all, "id": last.as_ref().map(|m| m.id)});
        if let Some(q) = self
            .call("queue.remove", params)
            .and_then(|v| serde_json::from_value::<rip_proto::QueueState>(v).ok())
        {
            self.queue.insert(id, q);
            if let Some(m) = last {
                self.input = m.text;
                self.cursor = self.input.len();
                self.attached
                    .extend(m.attachments.iter().map(|a| PathBuf::from(&a.path)));
            }
        }
    }

    /// Enter on an empty prompt while the queue is held: it goes on.
    fn resume_queue(&mut self) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if let Some(q) = self
            .call("queue.resume", json!({"thread": id}))
            .and_then(|v| serde_json::from_value(v).ok())
        {
            self.queue.insert(id, q);
        }
    }

    /// Stop the agent's turn; ripd goes Idle and holds the queue.
    fn interrupt(&mut self) {
        if let Some(id) = self.current.clone() {
            self.status.clear();
            self.interrupted = true;
            self.call("thread.interrupt", json!({"thread": id}));
        }
    }

    /// ctrl+g: wheel and touch scrolling on or off (selecting text then needs no shift/option).
    fn toggle_mouse(&mut self) {
        self.mouse = !self.mouse;
        self.mouse_sync = true;
        if let Err(e) = state::write_mouse(&self.home, self.mouse) {
            self.status = format!("cannot save the mouse setting: {e}");
        }
    }

    /// A left click does what was drawn under it (`hits`, recorded by the last frame); the wheel
    /// scrolls the transcript, or the list of an overlay.
    fn mouse_event(&mut self, m: MouseEvent) {
        let up = match m.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            MouseEventKind::Down(MouseButton::Left) => {
                return self.click(Position::new(m.column, m.row));
            }
            _ => return,
        };
        match self.overlay.take() {
            Some(Overlay::Picker(mut p)) => {
                let n = self.picked_in(&p).len().saturating_sub(1);
                p.sel = if up {
                    p.sel.saturating_sub(STEP)
                } else {
                    (p.sel + STEP).min(n)
                };
                self.overlay = Some(Overlay::Picker(p));
            }
            Some(Overlay::Import(mut i)) => {
                let n = self.t3.len().saturating_sub(1);
                i.sel = if up {
                    i.sel.saturating_sub(1)
                } else {
                    (i.sel + 1).min(n)
                };
                self.overlay = Some(Overlay::Import(i));
            }
            o => {
                self.overlay = o;
                if self.overlay.is_none() && self.screen == Screen::Thread {
                    self.scroll_by(up);
                }
            }
        }
    }

    /// What a click at `at` would hit: the topmost area of the last frame.
    fn hit_at(&self, at: Position) -> Option<Hit> {
        let hits = self.hits.borrow();
        hits.iter()
            .rev()
            .find(|(r, _)| r.contains(at))
            .map(|(_, h)| *h)
    }

    fn click(&mut self, at: Position) {
        self.seen();
        let hit = self.hit_at(at);
        match hit {
            None => {}
            Some(Hit::Menu(i)) => {
                self.menu = i;
                if let Some(item) = self.items().get(i).copied() {
                    self.activate(item);
                }
            }
            Some(Hit::Pick(i)) => {
                let id = match &self.overlay {
                    Some(Overlay::Picker(p)) => self.picked_in(p).get(i).map(|t| t.id.clone()),
                    _ => None,
                };
                if let Some(id) = id {
                    self.open_thread(id);
                }
            }
            // Like space on the row (Enter on one already imported, which opens it).
            Some(Hit::Import(i)) => {
                if let Some(Overlay::Import(mut m)) = self.overlay.take() {
                    m.sel = i;
                    let done = self.t3.get(i).is_some_and(|t| t.imported_thread.is_some());
                    let k = key_of(if done {
                        KeyCode::Enter
                    } else {
                        KeyCode::Char(' ')
                    });
                    self.overlay = self.import_key(m, k).map(Overlay::Import);
                }
            }
            Some(Hit::Tools) => self.toggle_tools(),
            Some(Hit::Bar(row)) => {
                let h = self.view_h.max(2);
                let max = self.anchor.1.saturating_sub(h);
                self.scroll = max * h.saturating_sub(1 + row) / (h - 1);
            }
            Some(Hit::Mode) => self.cycle_mode(),
            Some(Hit::Model) => self.open_model(),
            Some(Hit::ModelOpt(r, i)) => {
                if let Some(Overlay::Model(p)) = &mut self.overlay {
                    p.set(r, i);
                }
            }
            Some(Hit::ModelApply) => {
                if let Some(Overlay::Model(p)) = self.overlay.take() {
                    self.overlay = self.apply_model(p).map(Overlay::Model);
                }
            }
            Some(Hit::Stop) if self.stoppable() => self.interrupt(),
            Some(Hit::Stop) => {}
            Some(Hit::Need) => {
                self.open_picker();
                if let Some(Overlay::Picker(p)) = &mut self.overlay {
                    p.need = true;
                }
            }
            // The prompt always has the keyboard; in a thread a click on it also goes to the tail.
            Some(Hit::Input) => {
                self.armed = false;
                if self.screen == Screen::Thread {
                    self.scroll = 0;
                }
            }
            Some(Hit::Allow) => self.answer(Decision::Allow),
            Some(Hit::Deny) => self.answer(Decision::Deny),
            Some(Hit::Always) => self.open_choice(Choice::Always),
            Some(Hit::Why) => self.open_choice(Choice::Reason),
            Some(Hit::Confirm) => self.confirm_choice(),
            Some(Hit::Cancel) => self.cancel_choice(),
            Some(Hit::Approval(i)) => self.req = i,
            Some(h @ (Hit::AskOpt(_) | Hit::AskNext | Hit::AskSkip)) => {
                if let Some(c) = self.card_now() {
                    let out = c.click(h);
                    self.card_out(out);
                }
            }
            Some(Hit::SettingsClose) => self.overlay = None,
            Some(Hit::SettingsRow(i)) => {
                if let Some(Overlay::Settings(s)) = &mut self.overlay {
                    (s.sel, s.typing) = (i, false);
                }
            }
        }
    }

    fn scroll_by(&mut self, up: bool) {
        self.scroll = if up {
            self.scroll + self.scroll_lines
        } else {
            self.scroll.saturating_sub(self.scroll_lines)
        };
    }

    /// shift+tab: the next permission mode, for the next new thread (Home) or from the next turn
    /// of the open one (ripd restarts its claude then).
    fn cycle_mode(&mut self) {
        match self.screen {
            Screen::Home if self.claude => {
                self.mode = state::next_mode(&self.mode).into();
                if let Err(e) = state::write_mode(&self.home, &self.mode) {
                    self.status = format!("cannot save the mode: {e}");
                }
            }
            Screen::Thread => {
                let Some(t) = self.cur() else { return };
                let next = match &t.provider {
                    Provider::Claude {
                        permission_mode, ..
                    } => state::next_mode(permission_mode.as_deref().unwrap_or("default")),
                    // grok: asks about everything, or never asks.
                    p if p.full_access() => "default",
                    _ => rip_proto::FULL_ACCESS,
                };
                let id = t.id.clone();
                self.call(
                    "thread.configure",
                    json!({"thread": id, "permission_mode": next}),
                );
            }
            Screen::Home => {}
        }
    }

    fn activate(&mut self, item: Item) {
        match item {
            Item::New => {
                self.create(None, &[]);
            }
            Item::Resume => self.open_picker(),
            Item::Orch => self.open_orch(),
            Item::Import(_) => self.open_import(),
            Item::Quit => self.quit = true,
        }
    }

    /// `thread.create` params: mode, model and effort of the layer are in the provider, the only
    /// place ripd reads them from.
    fn create_params(&self, prompt: &Option<String>) -> Value {
        json!({"provider": self.provider(), "cwd": self.cwd, "prompt": prompt,
               "worktree": self.new_worktree.then(|| json!({}))})
    }

    /// A new thread in the current directory; with a prompt it starts the first turn. False when
    /// the thread could not be created. With images the thread is created first and the message
    /// sent to it, as `thread.create` takes no attachments.
    fn create(&mut self, prompt: Option<String>, files: &[PathBuf]) -> bool {
        let first = if files.is_empty() { &prompt } else { &None };
        let Some(t) = self
            .call("thread.create", self.create_params(first))
            .and_then(|t| serde_json::from_value::<Thread>(t).ok())
        else {
            return false;
        };
        let id = t.id.clone();
        self.upsert(t);
        self.open_thread(id.clone());
        if let Some(text) = prompt
            .as_ref()
            .filter(|t| !t.is_empty() || !files.is_empty())
        {
            let at = Instant::now();
            let chips = chip_names(files);
            self.sent.insert(
                id.clone(),
                chat::Sent {
                    text: text.clone(),
                    chips,
                    at,
                },
            );
        }
        if !files.is_empty() {
            let text = prompt.unwrap_or_default();
            if self.send_to(&id, &text, files, "auto") {
                forget_clips(&self.home, files);
            } else {
                // The thread is open; the message waits in its input for another Enter.
                self.sent.remove(&id);
                self.set_input(text);
                self.attached = files.to_vec();
            }
        }
        true
    }

    fn send_to(&mut self, id: &str, text: &str, files: &[PathBuf], mode: &str) -> bool {
        let files: Vec<Value> = files
            .iter()
            .map(|p| json!({"path": p, "mime": attach::mime(p)}))
            .collect();
        self.call(
            "thread.send",
            json!({"thread": id, "text": text, "attachments": files, "mode": mode}),
        )
        .is_some()
    }

    fn thread_key(&mut self, k: KeyEvent) {
        match (self.choice_now(), k.code) {
            (None, _) => {}
            (Some(_), KeyCode::Esc) | (Some(Choice::Always), KeyCode::Char('n')) => {
                return self.cancel_choice();
            }
            (Some(Choice::Reason), KeyCode::Enter) => return self.confirm_choice(),
            (Some(Choice::Reason), _) => return self.type_into_input(k),
            (Some(Choice::Always), KeyCode::Enter | KeyCode::Char('y' | 'A')) => {
                return self.confirm_choice();
            }
            // Nothing else answers or scrolls while the rule is up for a yes.
            (Some(Choice::Always), _) => return,
        }
        let h = self.view_h.saturating_sub(1).max(1);
        // Alt+up/down scroll even with text in the prompt; Alt+left/right jump a word in it.
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let paused = self
            .current
            .as_ref()
            .and_then(|id| self.queue.get(id))
            .is_some_and(|q| q.paused && !q.items.is_empty());
        match k.code {
            KeyCode::Esc => match self.current.as_deref() {
                // Twice: the first only arms the stop, so a stray Esc cannot kill a long turn.
                Some(id) if self.busy(id) => self.armed = true,
                _ => self.go_home(),
            },
            KeyCode::PageUp => self.scroll += h,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(h),
            KeyCode::End if self.input.is_empty() => self.scroll = 0,
            KeyCode::Home if self.input.is_empty() => self.scroll = TOP,
            KeyCode::Up if self.input.is_empty() || alt => self.scroll_by(true),
            KeyCode::Down if self.input.is_empty() || alt => self.scroll_by(false),
            KeyCode::Enter if paused && self.input.is_empty() && self.attached.is_empty() => {
                self.resume_queue()
            }
            // Shift is the longer way: a remembered rule, a reason for the deny.
            KeyCode::Char(c @ ('A' | 'D'))
                if self.input.is_empty() && self.chosen().is_some() && self.rich_approvals() =>
            {
                self.open_choice(if c == 'A' {
                    Choice::Always
                } else {
                    Choice::Reason
                });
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
            KeyCode::Enter if !self.input.is_empty() || !self.attached.is_empty() => {
                self.send_with(false)
            }
            _ => self.type_into_input(k),
        }
    }

    /// Enter (`steer`: ctrl+s). A thread in a turn queues the message, or with `steer` has the turn
    /// cut short for it; an idle one just starts a turn.
    fn send_with(&mut self, steer: bool) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if self.slash() {
            return;
        }
        let (text, files) = self.split_input();
        if text.is_empty() && files.is_empty() {
            return;
        }
        let (raw, chips) = (
            std::mem::take(&mut self.input),
            std::mem::take(&mut self.attached),
        );
        let busy = self.busy(&id);
        // Only a message that starts a turn is shown at once: a queued one shows in the queue line
        // and a steering one as soon as ripd stores it. The call itself runs after the next frame
        // (`run_job`).
        if !busy {
            self.sent.insert(
                id.clone(),
                chat::Sent {
                    text: text.clone(),
                    chips: chip_names(&files),
                    at: Instant::now(),
                },
            );
        }
        self.scroll = 0;
        self.status.clear();
        self.job = Some(Job {
            thread: id,
            text,
            files,
            raw,
            chips,
            mode: match (steer, busy) {
                (true, _) => "steer",
                (false, true) => self.enter_mode(),
                (false, false) => "auto",
            },
        });
    }

    /// What Enter does with a message for a thread in a turn.
    fn enter_mode(&self) -> &'static str {
        if self.steer { "steer" } else { "queue" }
    }

    /// The send the last frame showed. A failure takes the message off the screen again and puts
    /// it back in the prompt, with ripd's reason in the status line.
    fn run_job(&mut self) {
        let Some(j) = self.job.take() else { return };
        let ok = self.send_to(&j.thread, &j.text, &j.files, j.mode);
        self.job_done(j, ok);
    }

    fn job_done(&mut self, j: Job, ok: bool) {
        if ok {
            forget_clips(&self.home, &j.files);
        } else {
            self.sent.remove(&j.thread);
            self.set_input(j.raw);
            self.attached = j.chips;
        }
    }

    fn answer(&mut self, decision: Decision) {
        self.answer_with(decision, false, None);
    }

    /// Answer the chosen request; `always` saves its rule (allow), `reason` goes to the agent (deny).
    fn answer_with(&mut self, decision: Decision, always: bool, reason: Option<String>) {
        let (Some(id), Some((seq, rid))) = (
            self.current.clone(),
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
        let mut p = json!({"thread": id, "request_id": rid, "decision": decision});
        if always {
            p["always"] = json!(true);
        }
        if let Some(r) = reason {
            p["reason"] = json!(r);
        }
        if self.call("approval.respond", p).is_some() {
            self.answered.insert((id, seq));
            self.status.clear();
            if self.choice.take() == Some(Choice::Reason) {
                self.input.clear();
            }
        }
    }

    // ---- overlays ----------------------------------------------------------------------

    fn open_picker(&mut self) {
        self.status.clear();
        self.overlay = Some(Overlay::Picker(Picker::default()));
    }

    fn open_orch(&mut self) {
        self.status.clear();
        self.overlay = Some(Overlay::Orch(OrchForm {
            slug: String::new(),
            claude: self.claude,
            prompt: String::new(),
            field: 0,
        }));
    }

    fn open_import(&mut self) {
        self.status.clear();
        self.refresh_t3();
        if self.t3.is_empty() {
            self.status = "no T3 Code threads for this directory".into();
        } else {
            self.overlay = Some(Overlay::Import(Import::default()));
        }
    }

    /// Each handler gets its state by value and returns it to stay open, `None` to close.
    fn overlay_key(&mut self, k: KeyEvent) {
        let Some(o) = self.overlay.take() else { return };
        self.overlay = match o {
            Overlay::Picker(p) => self.picker_key(p, k).map(Overlay::Picker),
            Overlay::Import(i) => self.import_key(i, k).map(Overlay::Import),
            Overlay::Orch(f) => self.orch_key(f, k).map(Overlay::Orch),
            Overlay::Settings(s) => self.settings_key(s, k).map(Overlay::Settings),
            Overlay::Model(p) => self.model_key(p, k).map(Overlay::Model),
        };
    }

    // ---- agent and model ---------------------------------------------------------------

    /// ctrl+p in a thread: the layer that switches its agent, model and effort.
    fn open_model(&mut self) {
        let t = match self.screen {
            Screen::Home => None,
            Screen::Thread => match self.cur().cloned() {
                Some(t) => Some(t),
                None => return,
            },
        };
        self.status.clear();
        // ripd says which agents it can start; when it cannot be asked, both are offered.
        let on = self.call("agents.installed", Value::Null);
        let has = |a: &str| on.as_ref().is_none_or(|v| v[a].as_bool().unwrap_or(false));
        let installed = (has("claude"), has("grok"));
        self.status.clear();
        self.overlay = Some(Overlay::Model(match t {
            Some(t) => model::Pick::new(&t, installed),
            None => model::Pick::for_new(
                installed,
                self.claude,
                self.new_model.as_deref(),
                self.new_effort.as_deref(),
                (&self.mode, self.new_worktree),
                self.remote_dirs(),
                &self.cwd,
            ),
        }));
    }

    /// Over `--remote` the folders of ripd's threads, newest first (this machine's cwd is not on the
    /// host); empty locally.
    fn remote_dirs(&self) -> Vec<String> {
        if crate::conn::remote_url().is_none() {
            return vec![];
        }
        let mut all: Vec<&Thread> = self.raw.iter().collect();
        all.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        let mut dirs: Vec<String> = vec![];
        for d in all.iter().map(|t| &t.cwd).chain(std::iter::once(&self.cwd)) {
            if !d.is_empty() && !dirs.contains(d) {
                dirs.push(d.clone());
            }
        }
        dirs
    }

    fn model_key(&mut self, mut p: model::Pick, k: KeyEvent) -> Option<model::Pick> {
        match p.key(k) {
            model::Act::Close => None,
            model::Act::Apply => self.apply_model(p),
            model::Act::Stay => Some(p),
        }
    }

    /// Switch the thread (ripd refuses while a turn runs, and says so); `None` closes the layer.
    fn apply_model(&mut self, p: model::Pick) -> Option<model::Pick> {
        if p.for_next() {
            // Home: nothing to switch, the next new thread starts like this.
            let (agent, model, effort) = p.choice();
            self.claude = agent == ProviderChoice::Claude;
            (self.new_model, self.new_effort) = (model, effort);
            self.mode = p.mode();
            self.new_worktree = p.worktree();
            if let Some(d) = p.dir().filter(|d| *d != self.cwd) {
                self.cwd = d.to_string();
                self.branch = None;
            }
            if let Err(e) = state::write_mode(&self.home, &self.mode) {
                self.status = format!("cannot save the mode: {e}");
            }
            return None;
        }
        let t = self.threads.iter().find(|t| t.id == p.thread)?.clone();
        if self.busy(&t.id) {
            self.status = "a turn is running: stop it (ctrl+c), then switch".into();
            return Some(p);
        }
        if p.same_as(&t) {
            return None;
        }
        let (provider, model, effort) = p.choice();
        let sent = self.call(
            "thread.switch",
            json!({"thread": t.id, "provider": provider, "model": model, "effort": effort, "permission_mode": self.mode}),
        );
        match sent {
            Some(v) => {
                if let Ok(t) = serde_json::from_value(v) {
                    self.upsert(t);
                }
                None
            }
            None => Some(p),
        }
    }

    // ---- settings ----------------------------------------------------------------------

    fn open_settings(&mut self) {
        self.status.clear();
        let daemon = self.call("config.get", Value::Null);
        let values = settings::ROWS
            .iter()
            .map(|r| match &daemon {
                Some(d) if settings::remote(r.key) => d[r.key]
                    .as_str()
                    .filter(|v| r.valid(v))
                    .unwrap_or(r.default)
                    .into(),
                _ => settings::read(&self.home, r),
            })
            .collect();
        self.overlay = Some(Overlay::Settings(settings::Settings::new(values)));
    }

    fn settings_key(
        &mut self,
        mut s: settings::Settings,
        k: KeyEvent,
    ) -> Option<settings::Settings> {
        match s.key(k) {
            settings::Outcome::Close => return None,
            settings::Outcome::Set(key, value) => self.apply_setting(key, &value),
            settings::Outcome::Stay => {}
        }
        Some(s)
    }

    /// A setting changed in the overlay: it takes effect now and is saved, in ripd's config when
    /// ripd reads it, else in ours.
    fn apply_setting(&mut self, key: &str, value: &str) {
        self.status.clear();
        self.set_field(key, value);
        if settings::remote(key) {
            self.call("config.set", json!({"key": key, "value": value}));
        } else if let Err(e) = state::write_key(&self.home, key, value) {
            self.status = format!("cannot save the setting: {e}");
        }
    }

    /// What a value does to the running TUI (ripd's own keys do nothing here).
    fn set_field(&mut self, key: &str, v: &str) {
        match key {
            "tools" => self.tools_open = v == "open",
            "anim" => self.anim = v == "on" && !no_anim(),
            "color" => theme::set_mode(v),
            "icons" => icons::choose(v),
            "mouse" => {
                self.mouse_sync |= self.mouse != (v == "on");
                self.mouse = v == "on";
            }
            "scroll_lines" => self.scroll_lines = v.parse().unwrap_or(STEP),
            "follow_up" => self.steer = v == "steer",
            "permission_mode" => self.mode = v.into(),
            "agent" => self.claude = v != "grok",
            "eco" => self.eco = v == "on",
            _ => {}
        }
    }

    /// At start: every setting of this machine's config takes effect.
    fn load_settings(&mut self) {
        for r in settings::ROWS.iter().filter(|r| !settings::remote(r.key)) {
            self.set_field(r.key, &settings::read(&self.home, r));
        }
    }

    /// What the picker lists: the threads whose label, provider, state, id or directory contain
    /// every word of the filter (archived ones only when asked for), grouped by project (groups in
    /// the order their first thread appears, threads keeping their order inside a group, workers
    /// under their coordinator).
    fn picked_in(&self, p: &Picker) -> Vec<&Thread> {
        let words: Vec<String> = p.filter.split_whitespace().map(str::to_lowercase).collect();
        let needing: Vec<&str> = self.needing().iter().map(|t| t.id.as_str()).collect();
        let mut rows: Vec<&Thread> = self
            .threads
            .iter()
            .filter(|t| {
                if t.archived_at.is_some() && !p.archived {
                    return false;
                }
                if p.need && !needing.contains(&t.id.as_str()) {
                    return false;
                }
                let hay = format!(
                    "{} {} {} {}",
                    self.label(t),
                    ui::provider_name(&t.provider),
                    t.id,
                    t.cwd
                )
                .to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect();
        let mut projects: Vec<&str> = vec![];
        for t in &rows {
            if !projects.contains(&t.project.as_str()) {
                projects.push(&t.project);
            }
        }
        rows.sort_by_key(|t| projects.iter().position(|p| *p == t.project));
        rows
    }

    /// `thread.archive` / `thread.unarchive` on the selected thread.
    fn archive_thread(&mut self, id: &str, on: bool) {
        self.status.clear();
        let method = if on {
            "thread.archive"
        } else {
            "thread.unarchive"
        };
        if let Some(t) = self
            .call(method, json!({"thread": id}))
            .and_then(|v| serde_json::from_value::<Thread>(v).ok())
        {
            self.upsert(t);
        }
    }

    /// `thread.delete`; a refusal (a turn in flight, a worktree with uncommitted changes) is the
    /// status. A worktree with only git-ignored files comes back as what would go: that is `Some`,
    /// and the picker asks again, forcing it on a yes.
    fn delete_thread(&mut self, id: &str, force: bool) -> Option<String> {
        self.status.clear();
        match self
            .conn
            .call("thread.delete", json!({"thread": id, "force": force}))
        {
            Ok(_) => self.forget(id),
            Err(e) => match e.downcast_ref::<crate::conn::RpcFail>() {
                Some(f) if f.code == rip_proto::CODE_NEEDS_FORCE && !force => {
                    return Some(f.message.clone());
                }
                _ => {
                    self.status = format!("{e:#}");
                    // Only a lost connection is worth another one; a refusal came from ripd.
                    if e.downcast_ref::<crate::conn::RpcFail>().is_none()
                        && let Ok(c) = Conn::attach()
                    {
                        self.conn = c;
                    }
                }
            },
        }
        None
    }

    fn picker_key(&mut self, mut p: Picker, k: KeyEvent) -> Option<Picker> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // A delete waits for a y; any other key is a no.
        if let Some(id) = p.confirm.take() {
            let force = p.ignored.take().is_some();
            if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                if let Some(what) = self.delete_thread(&id, force) {
                    p.confirm = Some(id);
                    p.ignored = Some(what);
                }
                p.sel = p.sel.min(self.picked_in(&p).len().saturating_sub(1));
            }
            return Some(p);
        }
        let n = self.picked_in(&p).len();
        match k.code {
            KeyCode::Esc => return None,
            KeyCode::Char('r') if ctrl => return None,
            KeyCode::Char('u') if ctrl => p.filter.clear(),
            KeyCode::Tab => p.archived = !p.archived,
            KeyCode::Char('a') if ctrl => {
                if let Some((id, on)) = self
                    .picked_in(&p)
                    .get(p.sel)
                    .map(|t| (t.id.clone(), t.archived_at.is_none()))
                {
                    self.archive_thread(&id, on);
                }
            }
            KeyCode::Char('d') if ctrl => {
                p.confirm = self.picked_in(&p).get(p.sel).map(|t| t.id.clone());
            }
            KeyCode::Enter => {
                if let Some(id) = self.picked_in(&p).get(p.sel).map(|t| t.id.clone()) {
                    self.open_thread(id);
                    return None;
                }
            }
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => p.sel = p.sel.saturating_sub(self.view_h.max(1)),
            KeyCode::PageDown => p.sel = (p.sel + self.view_h.max(1)).min(n.saturating_sub(1)),
            KeyCode::Backspace => {
                p.filter.pop();
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                p.filter.push(c)
            }
            _ => {}
        }
        // The list shrinks while typing; the selection must stay on a row.
        p.sel = p.sel.min(self.picked_in(&p).len().saturating_sub(1));
        Some(p)
    }

    fn import_key(&mut self, mut m: Import, k: KeyEvent) -> Option<Import> {
        let n = self.t3.len();
        match k.code {
            KeyCode::Esc => return None,
            KeyCode::Up => m.sel = m.sel.saturating_sub(1),
            KeyCode::Down => m.sel = (m.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => m.sel = m.sel.saturating_sub(self.view_h.max(1)),
            KeyCode::PageDown => m.sel = (m.sel + self.view_h.max(1)).min(n.saturating_sub(1)),
            KeyCode::Char(' ') => {
                if let Some(t) = self.t3.get(m.sel).filter(|t| t.imported_thread.is_none())
                    && !m.marked.remove(&t.t3_thread_id)
                {
                    m.marked.insert(t.t3_thread_id.clone());
                }
            }
            KeyCode::Char('a') => {
                let free: Vec<&String> = self
                    .t3
                    .iter()
                    .filter(|t| t.imported_thread.is_none())
                    .map(|t| &t.t3_thread_id)
                    .collect();
                if free.iter().all(|id| m.marked.contains(*id)) {
                    m.marked.clear();
                } else {
                    m.marked = free.into_iter().cloned().collect();
                }
            }
            KeyCode::Enter => {
                // Nothing marked: act on the row under the cursor.
                let ids: Vec<String> = if m.marked.is_empty() {
                    match self.t3.get(m.sel) {
                        Some(t) => match &t.imported_thread {
                            Some(id) => {
                                self.open_thread(id.clone());
                                return None;
                            }
                            None => vec![t.t3_thread_id.clone()],
                        },
                        None => vec![],
                    }
                } else {
                    self.t3
                        .iter()
                        .filter(|t| m.marked.contains(&t.t3_thread_id))
                        .map(|t| t.t3_thread_id.clone())
                        .collect()
                };
                let done = self
                    .call("t3.import", json!({"cwd": self.cwd, "t3_thread_ids": ids}))
                    .and_then(|v| serde_json::from_value::<Vec<T3Imported>>(v).ok());
                if let Some(first) = done.and_then(|d| d.into_iter().next()) {
                    self.refresh_t3();
                    self.open_thread(first.thread_id);
                    return None;
                }
            }
            _ => {}
        }
        Some(m)
    }

    fn orch_key(&mut self, mut f: OrchForm, k: KeyEvent) -> Option<OrchForm> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => return None,
            KeyCode::Char('p') if ctrl => f.claude = !f.claude,
            KeyCode::Tab | KeyCode::Down => f.field = (f.field + 1) % 3,
            KeyCode::BackTab | KeyCode::Up => f.field = (f.field + 2) % 3,
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if f.field == 1 => {
                f.claude = !f.claude
            }
            KeyCode::Enter => {
                if f.slug.trim().is_empty() || f.prompt.trim().is_empty() {
                    self.status = "slug and prompt are required".into();
                } else {
                    let p = CoordinatorParams {
                        program: f.slug.trim().into(),
                        provider: if f.claude {
                            ProviderChoice::Claude
                        } else {
                            ProviderChoice::Grok
                        },
                        cwd: self.cwd.clone(),
                        prompt: f.prompt.clone(),
                        permission_mode: f.claude.then(|| "default".into()),
                    };
                    if let Some(t) = self
                        .call("orch.coordinator", json!(p))
                        .and_then(|t| serde_json::from_value::<Thread>(t).ok())
                    {
                        let id = t.id.clone();
                        self.upsert(t);
                        self.open_thread(id);
                        return None;
                    }
                }
            }
            KeyCode::Backspace => {
                match f.field {
                    0 => f.slug.pop(),
                    2 => f.prompt.pop(),
                    _ => None,
                };
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                match f.field {
                    0 => f.slug.push(c),
                    2 => f.prompt.push(c),
                    _ => {}
                }
            }
            _ => {}
        }
        Some(f)
    }
}

fn key_of(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// `[img: name]` for each image going with a message.
fn chip_names(files: &[PathBuf]) -> Vec<String> {
    files
        .iter()
        .map(|p| {
            let n = p
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            format!("[img: {n}]")
        })
        .collect()
}

/// Clipboard images are copied by ripd on send; our own copy is no use after that.
fn forget_clips(home: &std::path::Path, files: &[PathBuf]) {
    let dir = state::attachments_dir(home);
    for p in files {
        let ours = p.parent() == Some(dir.as_path())
            && p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("clip-"));
        if ours {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Current branch of `cwd`, if it is a checkout on one.
fn git_branch(cwd: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["-C", cwd, "branch", "--show-current"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !b.is_empty()).then_some(b)
}

/// Newest first (by last update), workers right after their coordinator; a worker whose
/// coordinator is gone stays where it was.
fn tree(mut threads: Vec<Thread>) -> Vec<Thread> {
    threads.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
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
