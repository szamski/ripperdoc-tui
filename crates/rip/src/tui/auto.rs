//! Review mode: the autopilot of `rip demo`. It plays the person: types, presses keys and clicks
//! named targets of the screen through the same code the real keyboard and mouse use (`App::key`,
//! `App::mouse_event`), so what it shows is what a person would get. The steps come from a
//! scenario (`demo::script`); the agents' side is `demo::agent`.
//!
//! Two ways to play: on the terminal (`play`) with a caption bar in the last row, and without one
//! (`headless`): the screen is drawn into a `TestBackend` of a given size and a frame (text and
//! ANSI) is written per step, for acceptance evidence.
//!
//! Controls on the terminal: Space pauses and resumes, Right plays one step while paused, `+` and
//! `-` change the speed, `q` or ctrl+c quits. Other keys and the mouse are ignored, so a stray key
//! cannot throw the script off; while paused the mouse wheel scrolls (it changes nothing the
//! script depends on). With `--record` there is no caption bar and only `q` and ctrl+c act: the
//! whole terminal is the app, and a few seconds after the last step it ends by itself.

use super::{App, Hit, theme as th};
use crate::demo::script::{Person, Scenario};
use anyhow::{Result, bail};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    crossterm::event::{
        Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    layout::{Position, Rect},
    style::{Color, Modifier},
    text::{Line, Span},
    widgets::Paragraph,
};
use rip_proto::Provider;
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Speed factors of `+` and `-`.
const SPEEDS: [f32; 5] = [0.5, 1.0, 2.0, 4.0, 8.0];
/// A character of `type`, the pointer resting on a target before it is clicked, and the hold after
/// a step, at speed 1.
const CHAR: Duration = Duration::from_millis(40);
const HOVER: Duration = Duration::from_millis(500);
const HOLD: Duration = Duration::from_millis(900);
/// What a live step waits for in a fast run.
const LIVE_WAIT: Duration = Duration::from_secs(8);
/// `--record`: how long the last frame stays before the app ends.
const END: Duration = Duration::from_secs(3);

/// Where the frames of a headless run go.
pub struct Dump {
    dir: PathBuf,
    index: String,
}

enum Doing {
    /// The step has not started.
    Begin,
    /// Waiting for the text of `when` before acting (the instant it gives up at).
    When(Instant),
    /// Doing what the step does.
    Act,
    /// Typing: the characters left.
    Typing(Vec<char>),
    /// The pointer rests on a target; the click follows.
    Hovering(Position),
    /// Waiting for the text of `until` (the instant it gives up at).
    Until(Instant),
    /// The hold after the step; then the frame is written and the next step starts.
    Holding,
}

pub struct Auto {
    steps: Vec<Person>,
    /// The agent of the threads the person starts from now on.
    agent: String,
    exe: String,
    file: String,
    /// Index of the step being played; `steps.len()` once the script is over.
    i: usize,
    doing: Doing,
    due: Instant,
    paused: bool,
    /// A step is played (Right while paused), then the pause is back.
    once: bool,
    speed: usize,
    fast: bool,
    live_rex: bool,
    /// The screen is drawn since the last thing the autopilot did.
    fresh: bool,
    caption: String,
    screen: String,
    ansi: String,
    dump: Option<Dump>,
    /// Played without a terminal: what goes wrong fails the run instead of showing in the caption.
    headless: bool,
    /// `--record`: no caption bar, no controls but quit; the app ends `END` after the last step.
    record: bool,
    end: Option<Instant>,
}

impl Auto {
    /// What the app drew without the caption bar: a text a step waits for is never the caption.
    fn shown(&self) -> &str {
        if self.record {
            return &self.screen;
        }
        self.screen.rsplit_once('\n').map_or("", |(s, _)| s)
    }

    /// `--record` (see the module docs).
    pub fn recording(mut self, on: bool) -> Self {
        self.record = on;
        self
    }

    /// `exe` and `file`: how an agent of this scenario is started (`rip demo-agent FILE AGENT`).
    /// `fast`: no pauses at all (`RIPPERDOC_DEMO_FAST`). `live_rex`: commands go through Rex panes.
    pub fn new(
        sc: &Scenario,
        exe: String,
        file: String,
        fast: bool,
        live_rex: bool,
    ) -> Result<Self> {
        for (i, p) in sc.person.iter().enumerate() {
            if let Some(k) = &p.key
                && let Err(e) = parse_key(k)
            {
                bail!("person step {}: {e}", i + 1);
            }
        }
        Ok(Self {
            steps: sc.person.clone(),
            agent: sc.agent.clone(),
            exe,
            file,
            i: 0,
            doing: Doing::Begin,
            due: Instant::now(),
            paused: false,
            once: false,
            speed: 1,
            fast,
            live_rex,
            fresh: false,
            caption: String::new(),
            screen: String::new(),
            ansi: String::new(),
            dump: None,
            headless: false,
            record: false,
            end: None,
        })
    }

    /// The agent of a thread the person starts: this scenario's script.
    pub fn provider(&self) -> Provider {
        Provider::Acp {
            command: vec![
                self.exe.clone(),
                "demo-agent".into(),
                self.file.clone(),
                self.agent.clone(),
            ],
        }
    }

    fn done(&self) -> bool {
        self.i >= self.steps.len()
    }

    /// `d` for the viewer (typing, the pointer, the hold after a step): none when nobody looks.
    fn view(&self, d: Duration) -> Instant {
        self.after(if self.headless { Duration::ZERO } else { d })
    }

    /// `d` at the current speed; nothing when `fast`.
    fn after(&self, d: Duration) -> Instant {
        let d = if self.fast {
            Duration::ZERO
        } else {
            d.div_f32(SPEEDS[self.speed])
        };
        Instant::now() + d
    }

    fn bar(&self, width: u16) -> Line<'static> {
        let state = if self.done() {
            "done  q quit".to_string()
        } else if self.paused {
            "paused  space play  → step  q quit".to_string()
        } else {
            format!("{}×  space pause  +/- speed  q quit", SPEEDS[self.speed])
        };
        let head = if self.done() {
            format!(" the script is over: {}", self.caption)
        } else {
            format!(
                " step {}/{}: {}",
                self.i + 1,
                self.steps.len(),
                self.caption
            )
        };
        let room = (width as usize).saturating_sub(state.chars().count() + 3);
        let head: String = head.chars().take(room).collect();
        let pad = (width as usize).saturating_sub(head.chars().count() + state.chars().count() + 1);
        Line::from(vec![
            Span::raw(head),
            Span::raw(" ".repeat(pad)),
            Span::raw(state),
            Span::raw(" "),
        ])
        .style(th::BG.on(th::ACCENT).add_modifier(Modifier::BOLD))
    }
}

// ---- the App side -------------------------------------------------------------------------------

impl App {
    /// The screen with the caption bar in its last row: the app is drawn one row shorter, into a
    /// buffer of its own, so no footer or prompt is hidden under the bar.
    pub(super) fn draw(&mut self, f: &mut ratatui::Frame) {
        let area = f.area();
        let Some(bar) = self
            .auto
            .as_ref()
            .filter(|a| !a.record)
            .map(|a| a.bar(area.width))
        else {
            return self.draw_plain(f);
        };
        if area.height < 5 {
            return self.draw_plain(f);
        }
        let inner = Rect::new(0, 0, area.width, area.height - 1);
        let mut t = Terminal::new(TestBackend::new(inner.width, inner.height))
            .expect("a test backend cannot fail");
        let _ = t.draw(|g| self.draw_plain(g));
        let src = t.backend().buffer();
        for y in 0..inner.height {
            for x in 0..inner.width {
                f.buffer_mut()[(x, y)] = src[(x, y)].clone();
            }
        }
        f.render_widget(
            Paragraph::new(bar),
            Rect::new(0, area.height - 1, area.width, 1),
        );
    }

    /// The first area of the last frame that a click on `name` would hit. `name` is a target
    /// (`allow`, `stop`, `copy`, `key:ID` ...), optionally followed by `:N` for the Nth one on
    /// screen from the top (counting from 0).
    pub(super) fn hit_named(&self, name: &str) -> Option<(Rect, Hit)> {
        let (base, nth) = match name.rsplit_once(':') {
            Some((b, n)) if n.parse::<usize>().is_ok() => (b, n.parse().unwrap_or(0)),
            _ => (name, 0),
        };
        let mut found: Vec<(Rect, Hit)> = self
            .hits
            .borrow()
            .iter()
            .filter(|(_, h)| target_name(h).is_some_and(|n| n == base))
            .copied()
            .collect();
        found.sort_by_key(|(r, _)| (r.y, r.x));
        found.get(nth).copied()
    }

    /// Move the pointer over a target (what the hover light shows) and return where a click will
    /// land: a cell of the target that really hits it.
    fn point_at(&mut self, name: &str) -> Option<Position> {
        let (r, hit) = self.hit_named(name)?;
        let y = r.y;
        let at = [r.width / 2, 1, 0, r.width.saturating_sub(1)]
            .into_iter()
            .map(|dx| Position::new(r.x + dx.min(r.width.saturating_sub(1)), y))
            .find(|p| self.hit_at(*p) == Some(hit))?;
        self.fx.at = Some(at);
        self.hover = Some(hit);
        self.dirty = true;
        Some(at)
    }

    fn press(&mut self, k: KeyEvent) {
        self.key(k);
        self.dirty = true;
    }

    /// A click; on a row of the transcript (a band, a tool call) a double click: the first selects
    /// it, the second opens it, as the person would.
    fn click_at(&mut self, at: Position) {
        let rows = matches!(self.hit_at(at), Some(Hit::Tool(_) | Hit::Fold(_)));
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ]
        .repeat(1 + usize::from(rows))
        {
            self.mouse_event(MouseEvent {
                kind,
                column: at.x,
                row: at.y,
                modifiers: KeyModifiers::NONE,
            });
        }
        self.dirty = true;
    }

    /// Called after every frame: what the screen says now.
    pub(super) fn auto_drawn(&mut self, buf: &Buffer) {
        if let Some(a) = &mut self.auto {
            a.screen = text(buf);
            if a.dump.is_some() {
                a.ansi = ansi(buf);
            }
            a.fresh = true;
        }
    }

    /// The script is over (a headless run ends here).
    pub(super) fn auto_over(&self) -> bool {
        self.auto.as_ref().is_some_and(Auto::done)
    }

    /// The autopilot takes the keyboard. The orchestrate form defaults to the agent of the
    /// session, whose `grok` is the demo's shim: the session's agent is that one.
    pub(super) fn set_auto(&mut self, a: Auto) {
        self.claude = false;
        self.new_agent = Some(a.provider());
        self.auto = Some(a);
    }

    /// What a real key or mouse event does while the autopilot plays; `true`: it goes on to the
    /// app (the wheel of a paused script and what is not input).
    pub(super) fn auto_input(&mut self, ev: &Term) -> bool {
        let Some(a) = self.auto.as_mut() else {
            return true;
        };
        match ev {
            Term::Key(k) if k.kind == KeyEventKind::Press => {
                match k.code {
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.quit = true
                    }
                    KeyCode::Char('q') => self.quit = true,
                    // Recording: nothing the viewer cannot see changes the pace.
                    _ if a.record => {}
                    KeyCode::Char(' ') => {
                        a.paused = !a.paused;
                        a.once = false;
                    }
                    KeyCode::Right if a.paused => {
                        a.once = true;
                        a.paused = false;
                    }
                    KeyCode::Char('+' | '=') => a.speed = (a.speed + 1).min(SPEEDS.len() - 1),
                    KeyCode::Char('-') => a.speed = a.speed.saturating_sub(1),
                    _ => {}
                }
                self.dirty = true;
                false
            }
            Term::Key(_) | Term::Paste(_) => false,
            Term::Mouse(m) => {
                a.paused
                    && matches!(
                        m.kind,
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                    )
            }
            _ => true,
        }
    }

    /// One look at the script: do what is due. `Err`: a headless run found something wrong (a
    /// target that is not on screen, a text that never came).
    pub(super) fn auto_tick(&mut self) -> Result<()> {
        let Some(mut a) = self.auto.take() else {
            return Ok(());
        };
        let r = self.tick(&mut a);
        self.auto = Some(a);
        r
    }

    fn tick(&mut self, a: &mut Auto) -> Result<()> {
        if a.done() && a.record {
            // The last frame stays a moment, then the app ends.
            let end = *a.end.get_or_insert_with(|| Instant::now() + END);
            self.quit |= Instant::now() >= end;
        }
        // Typing and holding stop at a pause; waiting for text goes on (it is only a look).
        let waiting = matches!(a.doing, Doing::Until(_) | Doing::When(_));
        if a.done() || (a.paused && !waiting) || Instant::now() < a.due {
            return Ok(());
        }
        let step = a.steps[a.i].clone();
        // What is only on screen at the agent's own pace (a thought band, a hover) may be missed in
        // a fast run (its pauses are a fifth): such a step waits for it all the same, but briefly,
        // and a text or target that never shows does not fail the run.
        let skip = a.fast && step.live;
        let wait = step.until.is_some();
        let doing = std::mem::replace(&mut a.doing, Doing::Begin);
        a.doing = match doing {
            Doing::Begin => {
                a.fresh = false;
                if !step.caption.is_empty() {
                    a.caption = step.caption.clone();
                }
                if step.rex && !a.live_rex {
                    a.caption += "  (no Rex here: the commands run without panes)";
                }
                match step.when {
                    Some(_) => Doing::When(Instant::now() + patience(a, &step)),
                    None => Doing::Act,
                }
            }
            Doing::When(deadline) => {
                let want = step.when.clone().unwrap_or_default();
                if a.fresh && a.shown().contains(&want) {
                    Doing::Act
                } else if Instant::now() > deadline {
                    gave_up(a, &step, "when", &want)?;
                    Doing::Act
                } else {
                    a.due = Instant::now() + Duration::from_millis(30);
                    self.dirty = true;
                    Doing::When(deadline)
                }
            }
            Doing::Act => {
                if let Some(t) = &step.typed {
                    Doing::Typing(t.chars().rev().collect())
                } else if let Some(k) = &step.key {
                    // Validated when the script was loaded.
                    if let Ok(k) = parse_key(k) {
                        self.press(k);
                    }
                    after_action(a, wait)
                } else if let Some(name) = &step.click {
                    match self.point_at(name) {
                        Some(at) => {
                            a.due = a.view(HOVER);
                            Doing::Hovering(at)
                        }
                        None => {
                            if !skip {
                                gave_up(a, &step, "click", name)?;
                            }
                            after_action(a, wait)
                        }
                    }
                } else {
                    if let Some(n) = &step.agent {
                        a.agent = n.clone();
                        self.new_agent = Some(a.provider());
                    }
                    after_action(a, wait)
                }
            }
            Doing::Typing(mut left) => match left.pop() {
                Some(c) => {
                    self.press(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
                    a.due = a.view(CHAR);
                    Doing::Typing(left)
                }
                None => after_action(a, wait),
            },
            Doing::Hovering(at) => {
                self.click_at(at);
                after_action(a, wait)
            }
            Doing::Until(deadline) => {
                let want = step.until.clone().unwrap_or_default();
                if a.fresh && a.shown().contains(&want) {
                    hold(a)
                } else if Instant::now() > deadline {
                    gave_up(a, &step, "until", &want)?;
                    hold(a)
                } else {
                    // A look every so often is enough.
                    a.due = Instant::now() + Duration::from_millis(30);
                    Doing::Until(deadline)
                }
            }
            Doing::Holding => {
                // The frame of the step is the one drawn after everything it did.
                if !a.fresh {
                    self.dirty = true;
                    a.doing = Doing::Holding;
                    return Ok(());
                }
                if let Some(d) = &mut a.dump {
                    write_frame(d, a.i + 1, &a.caption, &a.screen, &a.ansi)?;
                }
                a.i += 1;
                a.due = Instant::now();
                if std::mem::take(&mut a.once) {
                    a.paused = true;
                }
                Doing::Begin
            }
        };
        Ok(())
    }
}

/// How long a step waits for its `when` or `until` text: `within` (default 60 s); a live step of a
/// fast run (see `Person::live`) only a few seconds, as it may never show.
fn patience(a: &Auto, step: &Person) -> Duration {
    if a.fast && step.live {
        LIVE_WAIT
    } else {
        Duration::from_secs(step.within.unwrap_or(60))
    }
}

/// A step could not do what it says: a headless run fails with the screen it looked at, on a
/// terminal the caption says so and the script goes on.
fn gave_up(a: &mut Auto, step: &Person, what: &str, want: &str) -> Result<()> {
    let m = match what {
        "click" => format!(
            "step {}: nothing to click named '{want}' on screen",
            a.i + 1
        ),
        _ => format!(
            "step {}: the screen never showed '{want}' ({what}, {}s)",
            a.i + 1,
            step.within.unwrap_or(60)
        ),
    };
    if a.headless && !(a.fast && step.live) {
        bail!("{m}\n{}", a.screen);
    }
    a.caption = format!("{} ({m})", a.caption);
    Ok(())
}

/// What comes after the action of a step: wait for its text, or hold.
fn after_action(a: &mut Auto, wait: bool) -> Doing {
    // The app needs a pass of its loop to show what the action did.
    a.fresh = false;
    if wait {
        a.due = Instant::now();
        Doing::Until(Instant::now() + patience(a, &a.steps[a.i]))
    } else {
        hold(a)
    }
}

fn hold(a: &mut Auto) -> Doing {
    a.due = match a.steps[a.i].wait {
        Some(ms) => a.after(Duration::from_millis(ms)),
        None => a.view(HOLD),
    };
    Doing::Holding
}

/// The name a scenario clicks a hit area by (`None`: not offered).
fn target_name(h: &Hit) -> Option<String> {
    Some(
        match h {
            Hit::Menu(_) => "menu",
            Hit::Recent(_) => "recent",
            Hit::Pick(_) => "pick",
            Hit::Import(_) => "import",
            Hit::Image(_) => "image",
            Hit::Tool(_) => "tool",
            Hit::Fold(_) => "fold",
            Hit::Copy(_) => "copy",
            Hit::ViewFold(_) => "view-fold",
            Hit::Open(_) => "open",
            Hit::Thread(_) => "thread",
            Hit::Queued(_) => "queued",
            Hit::Mode => "mode",
            Hit::Input => "input",
            Hit::Bottom => "bottom",
            Hit::Allow => "allow",
            Hit::Deny => "deny",
            Hit::Stop => "stop",
            Hit::Always => "always",
            Hit::Why => "why",
            Hit::Confirm => "confirm",
            Hit::Cancel => "cancel",
            Hit::SettingsClose => "settings-close",
            Hit::Need => "need",
            Hit::Hint => "hint",
            Hit::Model => "model",
            Hit::ModalRow(_) => "modal",
            Hit::Usage => "usage",
            Hit::ModelApply => "model-apply",
            Hit::Approval(_) => "approval",
            Hit::Row(_) => "row",
            Hit::AskOpt(_) => "ask-option",
            Hit::AskNext => "ask-next",
            Hit::AskSkip => "ask-skip",
            Hit::Orch(_) | Hit::OrchRow(_) => "orch",
            Hit::Side(_) => "side",
            Hit::SideProg(_) => "side-program",
            Hit::SideHead(_) => "side-section",
            Hit::Panel(_) => "panel",
            Hit::Key(k) => return Some(format!("key:{k}")),
            _ => return None,
        }
        .into(),
    )
}

// ---- keys ---------------------------------------------------------------------------------------

/// `enter`, `esc`, `tab`, `ctrl+s`, `ctrl+shift+o`, `shift+tab`, `pgup`, `f2`, `a` ...
pub fn parse_key(s: &str) -> Result<KeyEvent, String> {
    let mut mods = KeyModifiers::NONE;
    let mut rest = s;
    while let Some((m, r)) = rest
        .split_once('+')
        .filter(|(m, r)| !m.is_empty() && !r.is_empty())
    {
        mods |= match m.to_ascii_lowercase().as_str() {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return Err(format!("unknown modifier '{m}' in key '{s}'")),
        };
        rest = r;
    }
    let code = match rest.to_ascii_lowercase().as_str() {
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "tab" if mods.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "backspace" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "pgup" | "pageup" => KeyCode::PageUp,
        "pgdn" | "pagedown" => KeyCode::PageDown,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        f if f.len() > 1
            && f.starts_with('f')
            && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            KeyCode::F(f[1..].parse().unwrap_or(1))
        }
        _ if rest.chars().count() == 1 => {
            let c = rest.chars().next().unwrap_or(' ');
            if mods.contains(KeyModifiers::SHIFT) && c.is_ascii_alphabetic() {
                KeyCode::Char(c.to_ascii_uppercase())
            } else {
                KeyCode::Char(c)
            }
        }
        _ => return Err(format!("unknown key '{s}'")),
    };
    Ok(KeyEvent::new(code, mods))
}

// ---- frames -------------------------------------------------------------------------------------

/// The cells of a buffer as lines of text, trailing spaces cut.
pub fn text(buf: &Buffer) -> String {
    let a = buf.area;
    (0..a.height)
        .map(|y| {
            (0..a.width)
                .map(|x| buf[(a.x + x, a.y + y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sgr(c: Color, fg: bool) -> String {
    let (base, bright) = if fg { (30, 90) } else { (40, 100) };
    let n = |i: u8| format!("{}", base + i as u16);
    match c {
        Color::Reset => (if fg { "39" } else { "49" }).into(),
        Color::Black => n(0),
        Color::Red => n(1),
        Color::Green => n(2),
        Color::Yellow => n(3),
        Color::Blue => n(4),
        Color::Magenta => n(5),
        Color::Cyan => n(6),
        Color::Gray => n(7),
        Color::DarkGray => format!("{}", bright),
        Color::LightRed => format!("{}", bright + 1),
        Color::LightGreen => format!("{}", bright + 2),
        Color::LightYellow => format!("{}", bright + 3),
        Color::LightBlue => format!("{}", bright + 4),
        Color::LightMagenta => format!("{}", bright + 5),
        Color::LightCyan => format!("{}", bright + 6),
        Color::White => format!("{}", bright + 7),
        Color::Indexed(i) => format!("{};5;{i}", if fg { 38 } else { 48 }),
        Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", if fg { 38 } else { 48 }),
    }
}

/// The buffer with its colours and modifiers as ANSI escape sequences (`cat` it in a terminal).
pub fn ansi(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = String::new();
    for y in 0..a.height {
        let mut last = (Color::Reset, Color::Reset, Modifier::empty());
        let mut line = String::new();
        for x in 0..a.width {
            let c = &buf[(a.x + x, a.y + y)];
            let now = (c.fg, c.bg, c.modifier);
            if now != last {
                let mut codes = vec!["0".to_string()];
                for (m, code) in [
                    (Modifier::BOLD, "1"),
                    (Modifier::DIM, "2"),
                    (Modifier::ITALIC, "3"),
                    (Modifier::UNDERLINED, "4"),
                    (Modifier::REVERSED, "7"),
                    (Modifier::CROSSED_OUT, "9"),
                ] {
                    if c.modifier.contains(m) {
                        codes.push(code.into());
                    }
                }
                codes.push(sgr(c.fg, true));
                codes.push(sgr(c.bg, false));
                let _ = write!(line, "\x1b[{}m", codes.join(";"));
                last = now;
            }
            line.push_str(c.symbol());
        }
        out += line.trim_end_matches(' ');
        out += "\x1b[0m\n";
    }
    out
}

fn slug(caption: &str) -> String {
    let s: String = caption
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let s: Vec<&str> = s.split('-').filter(|w| !w.is_empty()).take(6).collect();
    s.join("-")
}

fn write_frame(d: &mut Dump, n: usize, caption: &str, text: &str, ansi: &str) -> Result<()> {
    let name = format!("{n:02}-{}", slug(caption));
    std::fs::write(d.dir.join(format!("{name}.txt")), text)?;
    std::fs::write(d.dir.join(format!("{name}.ansi")), ansi)?;
    let _ = writeln!(d.index, "{n:02}  {name}  {caption}");
    Ok(())
}

// ---- playing ------------------------------------------------------------------------------------

/// `rip demo NAME --headless --dump DIR`: the scenario without a terminal. Writes `NN-caption.txt`
/// and `.ansi` per step, `final.txt` and `.ansi`, and `index.txt`; fails when a step cannot be
/// played, with the screen it was looking at.
pub fn headless(mut auto: Auto, size: (u16, u16), dir: &Path, limit: Duration) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    auto.headless = true;
    auto.dump = Some(Dump {
        dir: dir.into(),
        index: String::new(),
    });
    let mut app = super::start_app(None)?;
    app.anim = false;
    app.set_auto(auto);
    app.begin();
    let mut term = Terminal::new(TestBackend::new(size.0, size.1))?;
    let start = Instant::now();
    let draw = |app: &mut App, term: &mut Terminal<TestBackend>| -> Result<()> {
        app.t = 0.0;
        let b = term.draw(|f| app.draw(f))?.buffer.clone();
        app.auto_drawn(&b);
        app.dirty = false;
        Ok(())
    };
    let res = loop {
        while let Ok(m) = app.rx.try_recv() {
            app.net(m);
            app.dirty = true;
        }
        if app.expire() | app.orch_poll() | app.panel_poll() {
            app.dirty = true;
        }
        if app.spinning() {
            let t = (start.elapsed().as_millis() / 100) as u64;
            if t != app.tick {
                (app.tick, app.dirty) = (t, true);
            }
        }
        if let Err(e) = app.auto_tick() {
            break Err(e);
        }
        if app.dirty {
            draw(&mut app, &mut term)?;
        }
        if app.job.is_some() {
            app.run_job();
            app.dirty = true;
        }
        if app.auto_over() {
            break Ok(());
        }
        if start.elapsed() > limit {
            break Err(anyhow::anyhow!(
                "the scenario did not finish within {}s",
                limit.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // Whatever happened, the last screen and the index are evidence.
    draw(&mut app, &mut term)?;
    if let Some(a) = app.auto.take()
        && let Some(d) = a.dump
    {
        std::fs::write(dir.join("final.txt"), &a.screen)?;
        std::fs::write(dir.join("final.ansi"), ansi(term.backend().buffer()))?;
        std::fs::write(dir.join("index.txt"), d.index)?;
    }
    res
}

/// `rip demo NAME`: the TUI with the autopilot at the keyboard.
pub fn play(auto: Auto) -> Result<()> {
    super::run_with(None, Some(auto))
}
