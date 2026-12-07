//! Telling the user a thread needs them. The decision (which transition, which setting, is the
//! user already looking, WHO tells them) and the wording are pure, so they are tested without a
//! notification ever being shown; only [`system`] and the callers' own printing deliver anything.
//!
//! One sender, never two ([`sender`]): with `RIPPERDOC_NO_NOTIFY` (demos, tests, verification
//! runs) nobody. With a Rex server running, Rex: a status record per thread (OSC 7501 with an
//! `id`, written by `rip watch`; the open TUI writes its own thread's status) and Rex decides, by
//! the user's settings, what a `blocked`, `done` or `error` becomes (tab, notification, badge,
//! sound) on every client. ripd keeps one hidden `rip watch` in a Rex session for the threads no
//! TUI shows, so it sends no `osascript` then. Only without Rex it is `osascript` (macOS): by ripd
//! for a thread nobody follows, by the TUI for a thread of a window the user is not looking at.

use crate::{State, config_value};
use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::Stdio,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// An approval or a question waits for an answer.
    NeedsYou,
    /// A turn ended.
    Done,
    /// A turn failed.
    Error,
}

/// The settings (config keys `notify`, `notify_sound`, `notify_needs`, `notify_done`,
/// `notify_error`; each `on`/`off`, all on unless the file says otherwise).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cfg {
    pub on: bool,
    pub sound: bool,
    pub needs: bool,
    pub done: bool,
    pub error: bool,
}

impl Default for Cfg {
    fn default() -> Self {
        Self {
            on: true,
            sound: true,
            needs: true,
            done: true,
            error: true,
        }
    }
}

impl Cfg {
    pub fn read(home: &Path) -> Self {
        let on = |k| config_value(home, k).is_none_or(|v| v != "off");
        Self {
            on: on("notify"),
            sound: on("notify_sound"),
            needs: on("notify_needs"),
            done: on("notify_done"),
            error: on("notify_error"),
        }
    }

    pub fn wants(&self, kind: Kind) -> bool {
        self.on
            && match kind {
                Kind::NeedsYou => self.needs,
                Kind::Done => self.done,
                Kind::Error => self.error,
            }
    }
}

/// What a state change means for the user, if anything: a new wait for them, or the end of a turn.
pub fn kind_of(was: State, now: State) -> Option<Kind> {
    match (was, now) {
        (State::AwaitingApproval, State::AwaitingApproval) => None,
        (_, State::AwaitingApproval) => Some(Kind::NeedsYou),
        (State::Running | State::AwaitingApproval, State::Idle) => Some(Kind::Done),
        (State::Running | State::AwaitingApproval, State::Failed) => Some(Kind::Error),
        _ => None,
    }
}

/// Send it? The setting allows it and the user is not already looking at the thread.
pub fn decide(cfg: &Cfg, kind: Kind, focused: bool) -> bool {
    !focused && cfg.wants(kind)
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub sound: bool,
}

/// One line without controls (an OSC ends at one) or `;` (it separates the fields), at most 100
/// characters: thread titles come from prompts.
fn plain(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == ';' { ',' } else { c })
        .take(100)
        .collect()
}

pub fn notice(kind: Kind, label: &str, cfg: &Cfg) -> Notice {
    Notice {
        title: format!("ripperdoc · {}", plain(label)),
        body: match kind {
            Kind::NeedsYou => "needs your approval or answer",
            Kind::Done => "finished",
            Kind::Error => "failed",
        }
        .into(),
        sound: cfg.sound,
    }
}

/// Who tells the user about a thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sender {
    /// Nobody here: switched off, or Rex's hidden `rip watch` does it for this process.
    Silent,
    /// This process, as status records of the Rex terminal it runs in.
    Records,
    /// This process, with `osascript`.
    System,
}

/// `no_notify`: `RIPPERDOC_NO_NOTIFY` or a harness; `in_rex`: the process writes into a Rex
/// terminal; `rex_up`: a Rex server runs (and with it ripd's hidden `rip watch`).
pub fn sender(no_notify: bool, in_rex: bool, rex_up: bool) -> Sender {
    if no_notify {
        Sender::Silent
    } else if in_rex {
        Sender::Records
    } else if rex_up {
        Sender::Silent
    } else {
        Sender::System
    }
}

/// `RIPPERDOC_NO_NOTIFY` is set (not empty, not `0`): demos, tests and verification runs.
pub fn no_notify() -> bool {
    std::env::var_os("RIPPERDOC_NO_NOTIFY").is_some_and(|v| !v.is_empty() && v != "0")
}

/// A Rex server is listening on this machine (its socket answers; nothing is started). The
/// location is the macOS one, elsewhere there is no `osascript` to replace anyway.
pub fn rex_up() -> bool {
    std::env::var_os("HOME").is_some_and(|h| listening(&rex_socket(Path::new(&h))))
}

fn rex_socket(home: &Path) -> PathBuf {
    home.join("Library/Application Support/rex/server.sock")
}

fn listening(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

/// The terminal is Rex, which notifies from the thread status itself.
pub fn in_rex(term_program: Option<&str>) -> bool {
    term_program == Some("rex")
}

/// `osascript` arguments. The text goes in as `argv`, never into the script, so nothing in a
/// thread's title can end a string and run code.
pub fn osascript(n: &Notice) -> Vec<String> {
    let mut show = "display notification (item 2 of argv) with title (item 1 of argv)".to_string();
    if n.sound {
        show.push_str(" sound name \"Glass\"");
    }
    ["-e", "on run argv", "-e", &show, "-e", "end run", "--"]
        .into_iter()
        .map(String::from)
        .chain([n.title.clone(), n.body.clone()])
        .collect()
}

/// Show it with `osascript`, without waiting for it. macOS only; elsewhere the spawn fails and
/// nothing is shown.
pub fn system(n: &Notice) {
    if let Ok(mut c) = std::process::Command::new("osascript")
        .args(osascript(n))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        // Reaped off the caller's thread, so no zombie is left behind.
        std::thread::spawn(move || {
            let _ = c.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use State::*;

    #[test]
    fn transitions_name_what_the_user_cares_about() {
        assert_eq!(kind_of(Running, AwaitingApproval), Some(Kind::NeedsYou));
        assert_eq!(kind_of(Idle, AwaitingApproval), Some(Kind::NeedsYou));
        // A second request in the same wait is not a new one.
        assert_eq!(kind_of(AwaitingApproval, AwaitingApproval), None);
        assert_eq!(kind_of(Running, Idle), Some(Kind::Done));
        assert_eq!(kind_of(AwaitingApproval, Idle), Some(Kind::Done));
        assert_eq!(kind_of(Running, Failed), Some(Kind::Error));
        assert_eq!(kind_of(Idle, Running), None);
        assert_eq!(kind_of(Failed, Idle), None);
        assert_eq!(kind_of(AwaitingApproval, Running), None);
    }

    #[test]
    fn focus_event_and_settings_decide() {
        let all = Cfg::default();
        for k in [Kind::NeedsYou, Kind::Done, Kind::Error] {
            // Looking at it: never. Away: whatever the settings allow.
            assert!(!decide(&all, k, true), "{k:?}");
            assert!(decide(&all, k, false), "{k:?}");
            assert!(!decide(&Cfg { on: false, ..all }, k, false), "{k:?}");
        }
        let only_needs = Cfg {
            done: false,
            error: false,
            ..all
        };
        assert!(decide(&only_needs, Kind::NeedsYou, false));
        assert!(!decide(&only_needs, Kind::Done, false));
        assert!(!decide(&only_needs, Kind::Error, false));
        assert!(!decide(
            &Cfg {
                needs: false,
                ..all
            },
            Kind::NeedsYou,
            false
        ));
        // The sound is not part of the decision.
        assert!(decide(
            &Cfg {
                sound: false,
                ..all
            },
            Kind::Done,
            false
        ));
    }

    #[test]
    fn the_config_file_sets_each_switch() {
        let home = std::env::temp_dir().join(format!("rp-notify-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(Cfg::read(&home), Cfg::default());
        std::fs::write(
            home.join("config"),
            "notify_sound=off\nnotify_done=off\nmouse=off\n",
        )
        .unwrap();
        let c = Cfg::read(&home);
        assert!(c.on && c.needs && c.error && !c.sound && !c.done);
        std::fs::write(home.join("config"), "notify=off\n").unwrap();
        assert!(!Cfg::read(&home).on);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_text_cannot_break_an_osc_or_a_script() {
        let n = notice(
            Kind::NeedsYou,
            "fix;it\x1b]0;pwned\x07\n\"; do shell script \"x",
            &Cfg::default(),
        );
        // The script is fixed text; the title is only an argument.
        let args = osascript(&n);
        assert!(
            args.iter().take(7).all(|a| !a.contains("shell")),
            "{args:?}"
        );
        assert_eq!(args[7], n.title);
        assert_eq!(args[8], "needs your approval or answer");
        assert!(args[3].ends_with("sound name \"Glass\""));
        let mute = osascript(&Notice {
            sound: false,
            ..n.clone()
        });
        assert!(!mute[3].contains("sound"));
    }

    #[test]
    fn rex_is_told_apart() {
        assert!(in_rex(Some("rex")));
        assert!(!in_rex(Some("Apple_Terminal")));
        assert!(!in_rex(None));
    }

    #[test]
    fn wording_follows_the_kind() {
        let c = Cfg::default();
        let body = |k| notice(k, "t", &c).body;
        assert_eq!(body(Kind::Done), "finished");
        assert_eq!(body(Kind::Error), "failed");
        assert!(
            notice(Kind::Done, "my thread", &c)
                .title
                .ends_with("my thread")
        );
    }

    #[test]
    fn one_sender_whatever_the_terminal() {
        use Sender::*;
        // (no_notify, in_rex, rex_up) -> who
        for (flags, who) in [
            ((true, true, true), Silent),
            ((true, false, false), Silent),
            ((false, true, true), Records),
            ((false, true, false), Records),
            // Outside Rex with a Rex server: its hidden watch tells, not this process.
            ((false, false, true), Silent),
            // No Rex at all: the system notification.
            ((false, false, false), System),
        ] {
            assert_eq!(sender(flags.0, flags.1, flags.2), who, "{flags:?}");
        }
    }

    #[test]
    fn rex_is_up_when_its_socket_answers() {
        let dir = std::env::temp_dir().join(format!("rp-rexsock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("server.sock");
        assert!(!listening(&sock));
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert!(listening(&sock));
        drop(l);
        // A socket file nobody listens on is a Rex that is gone.
        assert!(!listening(&sock));
        assert!(rex_socket(Path::new("/h")).ends_with("rex/server.sock"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
