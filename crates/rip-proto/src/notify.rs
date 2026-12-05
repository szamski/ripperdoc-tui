//! Telling the user a thread needs them. The decision (which transition, which setting, is the
//! user already looking) and the wording are pure, so they are tested without a notification ever
//! being shown; only [`system`] and the callers' own printing deliver anything.
//!
//! Delivery: inside Rex (`TERM_PROGRAM=rex`) nothing is sent here, because Rex already turns the
//! `blocked`, `idle` and `error` states of OSC 7501 (the TUI's status) into system notifications;
//! an OSC 777 on top would show each twice. Everywhere else it is `osascript` (macOS).

use crate::{State, config_value};
use std::{path::Path, process::Stdio};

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
}
