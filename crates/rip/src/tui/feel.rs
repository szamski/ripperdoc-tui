//! What makes the TUI feel like a GUI app in a terminal that can do it: the pointer shape (OSC 22)
//! and a highlight under the pointer, clickable footer hints, a scrollbar that drags, links
//! (`links.rs`), one atomic frame (DEC 2026), the tab's progress (OSC 9;4) and desktop
//! notifications (OSC 777). Every sequence is gated by [`Caps`] (what the terminal is known to
//! understand) so another terminal never sees a byte of it, and everything has a keyboard equivalent
//! elsewhere (the keys of `keys.rs`).

use super::{
    App, Hit, Overlay, Screen, diff,
    links::{self, Ctx, Target},
    theme as th,
};
use crate::activity::Phase;
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Position, Rect},
    style::Modifier,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU8, AtomicU32, Ordering},
    time::{Duration, Instant},
};

/// What the terminal is known to do. A terminal that is not listed gets none of the sequences that
/// it might print as text or take for something else (OSC 22 and OSC 9;4: iTerm2 reads `OSC 9` as
/// a notification), while the ones every terminal ignores are on unless it is a dumb one.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Caps {
    /// DEC 2026: a frame is applied at once.
    pub sync: bool,
    /// OSC 8 hyperlinks.
    pub links: bool,
    /// OSC 22 pointer shape.
    pub pointer: bool,
    /// OSC 9;4 tab progress.
    pub progress: bool,
    /// OSC 777 desktop notification, where `osascript` cannot do it (not macOS: a remote host).
    pub notify: bool,
}

impl Caps {
    pub fn detect() -> Self {
        Self::from_env(|k| std::env::var(k).ok())
    }

    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| env(k).unwrap_or_default();
        let (term, prog) = (get("TERM"), get("TERM_PROGRAM"));
        if term.is_empty() || matches!(term.as_str(), "dumb" | "linux" | "vt100" | "vt220") {
            return Self::default();
        }
        let modern = matches!(prog.as_str(), "rex" | "ghostty")
            || ["ghostty", "kitty", "foot", "wezterm"]
                .iter()
                .any(|t| term.contains(t));
        Self {
            sync: true,
            links: prog != "Apple_Terminal",
            pointer: modern && !term.contains("wezterm"),
            progress: matches!(prog.as_str(), "rex" | "ghostty")
                || term.contains("ghostty")
                || !get("WT_SESSION").is_empty(),
            notify: !cfg!(target_os = "macos"),
        }
    }
}

/// What the terminal has been told, kept apart from `App` because the panic hook and the exit path
/// (which have no `App`) put it back.
static LIVE: AtomicU8 = AtomicU8::new(0);
/// Counts the resets: whatever was told before one has to be told again.
static EPOCH: AtomicU32 = AtomicU32::new(0);

const L_SYNC: u8 = 1;
const L_POINTER: u8 = 2;
const L_PROGRESS: u8 = 4;
const L_NOTIFY: u8 = 8;

pub(super) fn enable(c: Caps) {
    let bits = [
        (c.sync, L_SYNC),
        (c.pointer, L_POINTER),
        (c.progress, L_PROGRESS),
        (c.notify, L_NOTIFY),
    ]
    .iter()
    .fold(0, |b, (on, bit)| if *on { b | bit } else { b });
    LIVE.store(bits, Ordering::Relaxed);
}

/// What puts the terminal back: the end of a frame, the pointer as the shell has it, no progress.
pub(super) fn reset() -> String {
    let live = LIVE.load(Ordering::Relaxed);
    EPOCH.fetch_add(1, Ordering::Relaxed);
    let mut s = String::new();
    if live & L_SYNC != 0 {
        s.push_str("\x1b[?2026l");
    }
    if live & L_POINTER != 0 {
        s.push_str(&pointer("text"));
    }
    if live & L_PROGRESS != 0 {
        s.push_str(&progress(Phase::Idle));
    }
    s
}

/// A desktop notification through the terminal, when `osascript` cannot be (see `Caps::notify`):
/// the text is already one line without `;` or controls (`notify::notice`).
pub(super) fn osc_notify(n: &rip_proto::notify::Notice) -> Option<String> {
    (LIVE.load(Ordering::Relaxed) & L_NOTIFY != 0)
        .then(|| format!("\x1b]777;notify;{};{}\x1b\\", n.title, n.body))
}

/// The terminal will show the open thread's own notices from its status (title and progress),
/// so the TUI sends only those of other threads.
pub(super) fn osc_notify_on() -> bool {
    LIVE.load(Ordering::Relaxed) & L_NOTIFY != 0
}

pub(super) fn pointer(shape: &str) -> String {
    format!("\x1b]22;{shape}\x1b\\")
}

/// The progress of the tab for what the open thread does: a bar that does not know how far it is
/// while a turn runs, the warning colour while it waits for an answer, the error colour after a
/// failure, nothing otherwise (OSC 9;4: 3 indeterminate, 4 warning, 2 error, 0 off).
pub(super) fn progress(phase: Phase) -> String {
    let (state, value) = match phase {
        Phase::Working => (3, 0),
        Phase::Blocked | Phase::Asking => (4, 100),
        Phase::Error => (2, 100),
        Phase::Idle | Phase::Done => (0, 0),
    };
    if state == 0 {
        "\x1b]9;4;0\x1b\\".into()
    } else {
        format!("\x1b]9;4;{state};{value}\x1b\\")
    }
}

/// The scroll offset (rows above the end of the thread) that a point `row` of a scrollbar `h` rows
/// tall stands for (the top is the start of the thread); the thread is `total` rows long.
pub(super) fn bar_scroll(row: usize, h: usize, total: usize) -> usize {
    let h = h.max(2);
    let max = total.saturating_sub(h);
    max * (h - 1).saturating_sub(row.min(h - 1)) / (h - 1)
}

/// First row and length of the thumb of a scrollbar `h` rows tall (`total` > `h` rows of thread, the
/// view `scroll` rows above its end).
pub(super) fn bar_thumb(total: usize, h: usize, scroll: usize) -> (usize, usize) {
    let thumb = (h * h / total).clamp(1, h);
    let top = (total - h - scroll.min(total - h)) * (h - thumb) / (total - h);
    (top, thumb)
}

/// Where the hints of a footer sit (column, width), as `ui::hints` lays them out in `w` columns.
pub(super) fn hint_cells(items: &[(&str, &str)], w: usize) -> Vec<(u16, u16)> {
    let mut out = vec![];
    let mut used = 0;
    for (i, (k, d)) in items.iter().enumerate() {
        let sep = if i > 0 { 3 } else { 0 };
        let item = unicode_width::UnicodeWidthStr::width(*k)
            + 1
            + unicode_width::UnicodeWidthStr::width(*d);
        if used + sep + item > w {
            break;
        }
        out.push(((used + sep) as u16, item as u16));
        used += sep + item;
    }
    out
}

/// A hint of a footer that a click runs (the ones the keys of a context do outright).
fn key_clickable(id: &str) -> bool {
    matches!(
        id,
        "send"
            | "stop"
            | "steer"
            | "home"
            | "help"
            | "mouse"
            | "tools"
            | "mode"
            | "home_mode"
            | "threads"
            | "sidebar"
            | "quit"
            | "home_agent"
            | "home_import"
            | "home_orch"
            | "always_yes"
            | "reason_send"
            | "cancel"
    )
}

/// Does what is in `path` exist? Asked again after a few seconds (a file may appear), but not on
/// every frame.
#[derive(Default)]
pub(super) struct Exists(RefCell<HashMap<PathBuf, (Instant, bool)>>);

impl Exists {
    fn get(&self, p: &Path) -> bool {
        let mut m = self.0.borrow_mut();
        if let Some((at, yes)) = m.get(p)
            && at.elapsed() < Duration::from_secs(4)
        {
            return *yes;
        }
        if m.len() > 4096 {
            m.clear();
        }
        let yes = p.exists();
        m.insert(p.to_path_buf(), (Instant::now(), yes));
        yes
    }
}

#[derive(Default)]
pub(super) struct Fx {
    pub caps: Caps,
    /// The pointer, as the last motion report said.
    pub at: Option<Position>,
    shape: (&'static str, u32),
    prog: (Phase, u32, Option<Instant>),
    /// The links of the last frame, and the one a press went down on (to open on release).
    pub links: Vec<(Rect, Target)>,
    pub press: Option<(usize, Position)>,
    /// The button went down on the scrollbar: its drag moves the view.
    pub drag: bool,
    /// Column, first row and height of the scrollbar of the last frame.
    pub bar: Option<(u16, u16, u16)>,
    exists: Exists,
}

/// How the pointer shows what a hit area is (`None`: the area paints its own, or none). A list row
/// is lifted across its width, a text button or a link brightens and is underlined, a chip of the
/// header gets a pill (see the helpers in `theme`).
fn hover_look(h: &Hit) -> Option<th::Look> {
    match h {
        Hit::Pick(_)
        | Hit::Import(_)
        | Hit::Fold(_)
        | Hit::ViewFold(_)
        | Hit::Queued(_)
        | Hit::Approval(_)
        | Hit::AskOpt(_)
        | Hit::SettingsRow(_)
        | Hit::Orch(_)
        | Hit::ModelOpt(..)
        | Hit::Allow
        | Hit::Deny
        | Hit::Always
        | Hit::Why
        | Hit::Confirm
        | Hit::Cancel
        | Hit::Diff(diff::Act::File(_)) => Some(th::hover_row),
        Hit::Usage | Hit::Need | Hit::Bottom => Some(th::hover_pill),
        Hit::Tool(_)
        | Hit::Copy(_)
        | Hit::Open(_)
        | Hit::Thread(_)
        | Hit::Url(_)
        | Hit::Mode
        | Hit::Model
        | Hit::Key(_)
        | Hit::Hint
        | Hit::SettingsClose
        | Hit::AskNext
        | Hit::AskSkip
        | Hit::ModelApply
        | Hit::Diff(_) => Some(th::hover_text),
        // Rows that paint their own lift (`RowState::Hover`), the pointer's own widgets, `[stop]`
        // (red by itself) and pictures.
        Hit::Menu(_)
        | Hit::Recent(_)
        | Hit::ModalRow(_)
        | Hit::Row(_)
        | Hit::Side(_)
        | Hit::SideProg(_)
        | Hit::SideHead(_)
        | Hit::Panel(_)
        | Hit::Stop
        | Hit::Input
        | Hit::Bar(_)
        | Hit::Image(_) => None,
    }
}

/// Ghostty drops a progress report it has not heard of for 15 seconds.
const KEEP: Duration = Duration::from_secs(8);

impl App {
    /// After the frame is drawn, before it is flushed: the scrollbar, the links, the highlight under
    /// the pointer.
    pub(super) fn fx_pass(&mut self, f: &mut Frame) {
        let full = f.area();
        self.fx.bar = {
            let hits = self.hits.borrow();
            let top = hits.iter().find(|(_, h)| *h == Hit::Bar(0));
            let n = hits
                .iter()
                .filter(|(_, h)| matches!(h, Hit::Bar(_)))
                .count();
            top.map(|(r, _)| (r.x, r.y, n as u16))
        };
        let mut found = match self.link_area(full) {
            Some(area) => self.find_links(f.buffer_mut(), area),
            None => vec![],
        };
        // Pictures are cells the terminal draws itself: no link or highlight touches them.
        let pics: Vec<Rect> = self
            .hits
            .borrow()
            .iter()
            .filter(|(_, h)| matches!(h, Hit::Image(_)))
            .map(|(r, _)| *r)
            .collect();
        found.retain(|(r, _)| !pics.iter().any(|p| p.intersects(*r)));
        self.fx.links = found;
        // The row, button or link under the pointer.
        let at = self.fx.at.filter(|_| self.mouse);
        if let Some(at) = at {
            if let Some((r, _)) = self.fx.links.iter().find(|(r, _)| r.contains(at)) {
                f.buffer_mut()
                    .set_style(*r, th::LINK.fg().add_modifier(Modifier::UNDERLINED));
            } else if let Some((r, look)) = self
                .hits
                .borrow()
                .iter()
                .rev()
                .find(|(r, _)| r.contains(at))
                .and_then(|(r, h)| hover_look(h).map(|l| (*r, l)))
            {
                look(f.buffer_mut(), r);
            }
        }
        if self.fx.caps.links {
            for (r, t) in &self.fx.links {
                if let Target::Url(u) = t {
                    for x in r.x..r.right() {
                        links::apply(f.buffer_mut(), x, r.y, 1, u);
                    }
                }
            }
        }
    }

    /// Where links are looked for: the transcript, or the text layers.
    fn link_area(&self, full: Rect) -> Option<Rect> {
        if self.pane_open() || self.imgview.is_some() {
            return None;
        }
        match (&self.overlay, self.screen) {
            (Some(Overlay::Diff(_) | Overlay::Viewer(_) | Overlay::Rows(_)), _) => Some(full),
            (None, Screen::Thread) => Some(self.chat_at.0),
            _ => None,
        }
    }

    fn find_links(&self, buf: &Buffer, area: Rect) -> Vec<(Rect, Target)> {
        let cwd = self
            .cur()
            .filter(|t| self.host_of(&t.id).is_none())
            .map(|t| PathBuf::from(&t.cwd));
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let exists = |p: &Path| self.fx.exists.get(p);
        let thread = |id: &str| {
            let mut m = self.raw.iter().filter(|t| {
                super::hosts::bare(&t.id).starts_with(id) && self.current.as_ref() != Some(&t.id)
            });
            match (m.next(), m.next()) {
                (Some(t), None) => Some(t.id.clone()),
                _ => None,
            }
        };
        let cx = Ctx {
            cwd: cwd.as_deref(),
            home: home.as_deref(),
            exists: &exists,
            thread: &thread,
        };
        links::scan(buf, area, &cx, 300)
    }

    pub(super) fn link_at(&self, at: Position) -> Option<usize> {
        self.fx.links.iter().position(|(r, _)| r.contains(at))
    }

    /// The pointer went down on a link: it opens when the button comes up on it without having
    /// selected anything.
    pub(super) fn link_press(&mut self, at: Position) {
        self.fx.press = self.link_at(at).map(|i| (i, at));
    }

    pub(super) fn link_release(&mut self, at: Position) {
        let Some((i, from)) = self.fx.press.take() else {
            return;
        };
        if self.sel.is_none() && self.link_at(at) == Some(i) && at.y == from.y {
            self.open_link(i);
        }
    }

    fn open_link(&mut self, i: usize) {
        match self.fx.links.get(i).map(|(_, t)| t.clone()) {
            Some(Target::Thread(id)) => self.open_thread(id),
            Some(Target::Url(u)) if links::allowed(&u) => {
                // The browser or editor of this machine; over ssh it is the terminal's to open
                // (the link is an OSC 8 one, a modifier-click).
                if crate::conn::current().is_remote() || ssh_session() {
                    self.status = "open it with the terminal: cmd/ctrl+click".into();
                } else if let Err(e) = open_url(&u) {
                    self.status = format!("cannot open the link: {e}");
                }
            }
            _ => {}
        }
    }

    /// The shape the pointer should have where it is: a hand over what a click does, the text
    /// cursor over the prompt and the transcript (they select), the arrow elsewhere.
    pub(super) fn pointer_shape(&self) -> &'static str {
        let Some(at) = self.fx.at else {
            return "default";
        };
        if self.fx.drag || self.link_at(at).is_some() {
            return "pointer";
        }
        match self.hit_at(at) {
            Some(Hit::Input) => "text",
            Some(_) => "pointer",
            None if self.screen == Screen::Thread
                && self.overlay.is_none()
                && self.chat_at.0.contains(at) =>
            {
                "text"
            }
            None => "default",
        }
    }

    /// Tell the terminal the pointer shape, when it changed (or was reset).
    pub(super) fn pointer_sync(&mut self) {
        if !self.fx.caps.pointer || !self.mouse {
            return;
        }
        let want = (self.pointer_shape(), EPOCH.load(Ordering::Relaxed));
        if want != self.fx.shape {
            self.fx.shape = want;
            super::print_now(&pointer(want.0));
        }
    }

    /// The tab's progress follows the open thread; told again before the terminal forgets it.
    pub(super) fn progress_sync(&mut self) {
        if !self.fx.caps.progress {
            return;
        }
        let epoch = EPOCH.load(Ordering::Relaxed);
        if self.fx.prog.1 != epoch {
            // A reset cleared it: nothing is shown now.
            self.fx.prog = (Phase::Idle, epoch, None);
        }
        let want = progress(self.phase);
        let active = !matches!(self.phase, Phase::Idle | Phase::Done);
        let keep = active && self.fx.prog.2.is_none_or(|t| t.elapsed() >= KEEP);
        if want != progress(self.fx.prog.0) || keep {
            super::print_now(&want);
            self.fx.prog = (self.phase, epoch, Some(Instant::now()));
        }
    }

    /// A drag on the scrollbar: the view goes to the row of the pointer.
    pub(super) fn bar_drag(&mut self, row: u16) {
        let Some((_, y, h)) = self.fx.bar else { return };
        let r = row.saturating_sub(y).min(h.saturating_sub(1)) as usize;
        self.scroll = bar_scroll(r, self.view_h.max(2), self.anchor.1);
    }

    pub(super) fn bar_press(&mut self, at: Position) {
        self.fx.drag = matches!(self.hit_at(at), Some(Hit::Bar(_)));
    }

    /// The hints of a footer that a click runs get areas of their own.
    pub(super) fn foot_hits(
        &self,
        foot: Rect,
        ids: &[&'static str],
        items: &[(&str, &str)],
        w: usize,
    ) {
        for (id, (x, cw)) in ids.iter().zip(hint_cells(items, w)) {
            if key_clickable(id) {
                self.hit(Rect::new(foot.x + x, foot.y, cw, 1), Hit::Key(id));
            }
        }
    }

    /// A click on a footer hint does what the key does.
    pub(super) fn key_act(&mut self, id: &str) {
        match id {
            "send" => self.key(super::key_of(ratatui::crossterm::event::KeyCode::Enter)),
            "stop" if self.stoppable() => self.interrupt(),
            "steer" => self.send_mode(Some(self.other_mode())),
            "home" if self.screen == Screen::Thread => self.go_home(),
            "help" => self.open_help(),
            "mouse" => self.toggle_mouse(),
            "history" => self.open_history(),
            "tools" => self.toggle_tools(),
            "mode" | "home_mode" => self.open_mode(),
            "threads" => self.open_picker(),
            "sidebar" => self.side_toggle(),
            "panel" if self.screen == Screen::Thread => self.panel_toggle(),
            "quit" => self.quit = true,
            "home_agent" => self.open_model(),
            "home_import" => self.open_import(),
            "home_orch" => self.open_orch(),
            "always_yes" | "reason_send" => self.confirm_choice(),
            "cancel" => self.cancel_choice(),
            _ => {}
        }
    }
}

fn ssh_session() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some()
}

/// Hand a URL to the system's opener, without waiting for it.
fn open_url(url: &str) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut c = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = c.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn capabilities_follow_the_terminal() {
        let rex = Caps::from_env(env(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "rex")]));
        assert!(rex.sync && rex.links && rex.pointer && rex.progress);
        let ghostty = Caps::from_env(env(&[("TERM", "xterm-ghostty")]));
        assert!(ghostty.pointer && ghostty.progress);
        // Unknown terminals get the sequences every terminal ignores, and not the others.
        let xterm = Caps::from_env(env(&[("TERM", "xterm-256color")]));
        assert!(xterm.sync && xterm.links && !xterm.pointer && !xterm.progress);
        let iterm = Caps::from_env(env(&[
            ("TERM", "xterm-256color"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]));
        assert!(
            !iterm.progress,
            "iTerm2 would read OSC 9;4 as a notification"
        );
        let apple = Caps::from_env(env(&[
            ("TERM", "xterm-256color"),
            ("TERM_PROGRAM", "Apple_Terminal"),
        ]));
        assert!(apple.sync && !apple.links);
        for t in ["dumb", "linux", ""] {
            assert_eq!(Caps::from_env(env(&[("TERM", t)])), Caps::default(), "{t}");
        }
        assert!(Caps::from_env(env(&[("TERM", "xterm"), ("WT_SESSION", "1")])).progress);
    }

    #[test]
    fn progress_maps_the_phase_of_the_thread() {
        assert_eq!(progress(Phase::Working), "\x1b]9;4;3;0\x1b\\");
        assert_eq!(progress(Phase::Blocked), "\x1b]9;4;4;100\x1b\\");
        assert_eq!(progress(Phase::Asking), progress(Phase::Blocked));
        assert_eq!(progress(Phase::Error), "\x1b]9;4;2;100\x1b\\");
        for p in [Phase::Idle, Phase::Done] {
            assert_eq!(progress(p), "\x1b]9;4;0\x1b\\");
        }
        assert_eq!(pointer("pointer"), "\x1b]22;pointer\x1b\\");
    }

    #[test]
    fn dragging_the_bar_maps_rows_to_offsets_from_the_end() {
        // 10 rows of bar over 110 rows of thread: the top row is the start (offset 100), the
        // bottom row the end (0), evenly between, and a drag past either end clamps.
        assert_eq!(bar_scroll(0, 10, 110), 100);
        assert_eq!(bar_scroll(9, 10, 110), 0);
        assert_eq!(bar_scroll(99, 10, 110), 0);
        let mid = bar_scroll(4, 10, 110);
        assert!((50..=60).contains(&mid), "{mid}");
        let ys: Vec<_> = (0..10).map(|r| bar_scroll(r, 10, 110)).collect();
        assert!(ys.windows(2).all(|w| w[0] > w[1]), "{ys:?}");
        // A thread that fits has nothing to scroll; a bar of one row does not divide by zero.
        assert_eq!(bar_scroll(3, 10, 8), 0);
        assert_eq!(bar_scroll(0, 1, 50), bar_scroll(0, 2, 50));
    }

    #[test]
    fn hint_cells_follow_the_footer_line() {
        let items = [("Esc", "home"), ("?", "help"), ("Ctrl+q", "quit")];
        let line = super::super::ui::hints(&items, 80);
        let text: Vec<char> = line.spans.iter().flat_map(|s| s.content.chars()).collect();
        let cells = hint_cells(&items, 80);
        assert_eq!(cells.len(), 3);
        for ((x, w), want) in cells.iter().zip(["Esc:home", "?:help", "Ctrl+q:quit"]) {
            let got: String = text[*x as usize..(*x + *w) as usize].iter().collect();
            assert_eq!(got, want);
        }
        // What does not fit is not there, in the line or in the cells.
        assert_eq!(hint_cells(&items, 17).len(), 2);
        assert_eq!(hint_cells(&items, 5).len(), 0);
    }
}
