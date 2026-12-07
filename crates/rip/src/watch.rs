//! `rip watch`: notifications without a TUI. It follows the thread list of one or every ripd and,
//! when a thread needs you, ends a turn or fails, tells the terminal it runs in. In Rex that is the
//! block status (OSC 7501, which Rex turns into a system notification per its own settings); in
//! any other terminal a macOS notification. Deciding is pure (`plan`, `Tracker`), delivering is
//! one place (`main loop`), so no notification is ever shown by a test.

use crate::{
    activity::{self, Phase},
    conn::{self, Conn, Target},
};
use anyhow::Result;
use rip_proto::{
    Provider, Role, State, Thread, home_dir,
    notify::{self, Cfg, Kind},
};
use serde_json::json;
use std::{collections::HashMap, io::Write, sync::mpsc, time::Duration};

/// What to do about one notification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Delivery {
    Nothing,
    /// Set the Rex block status; Rex notifies.
    Status(Phase),
    /// A macOS notification.
    System,
}

/// The settings say whether, the terminal says how. Inside Rex a second, system notification would
/// show every event twice.
pub fn plan(cfg: &Cfg, kind: Kind, in_rex: bool) -> Delivery {
    if !cfg.wants(kind) {
        Delivery::Nothing
    } else if in_rex {
        Delivery::Status(match kind {
            Kind::NeedsYou => Phase::Blocked,
            Kind::Done => Phase::Done,
            Kind::Error => Phase::Error,
        })
    } else {
        Delivery::System
    }
}

/// What one `thread` notification meant.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: Option<Kind>,
    /// The thread stopped waiting for the user (answered elsewhere) without ending its turn.
    pub resolved: bool,
}

/// The last state seen of each thread of one ripd.
#[derive(Default)]
pub struct Tracker(HashMap<String, State>);

impl Tracker {
    /// A (re)connection's list: the new truth, nothing to announce (a turn that ended while the
    /// connection was down is not told).
    pub fn snapshot(&mut self, list: &[Thread]) {
        self.0 = list.iter().map(|t| (t.id.clone(), t.state)).collect();
    }

    pub fn forget(&mut self, id: &str) {
        self.0.remove(id);
    }

    /// A thread changed. A thread never seen before has no change to speak of; a worker of an
    /// Orchestrate program is its coordinator's business.
    pub fn update(&mut self, t: &Thread) -> Change {
        let Some(was) = self.0.insert(t.id.clone(), t.state) else {
            return Change {
                kind: None,
                resolved: false,
            };
        };
        let kind = notify::kind_of(was, t.state).filter(|_| !matches!(t.role, Role::Worker { .. }));
        Change {
            kind,
            resolved: was == State::AwaitingApproval && t.state != State::AwaitingApproval,
        }
    }
}

/// Rex's id of the agent (its icon).
fn app_id(p: &Provider) -> String {
    match p {
        Provider::Claude { .. } => "claude-code".into(),
        Provider::Acp { command } => command
            .first()
            .map_or(String::new(), |c| c.rsplit('/').next().unwrap_or(c).into()),
    }
}

/// `title`, or `host: title` for a thread of another machine.
fn label(host: &Target, t: &Thread) -> String {
    let title = crate::thread_title(t);
    match host {
        Target::Local => title,
        h => format!("{}: {title}", h.label()),
    }
}

enum Msg {
    Up(String),
    Down(String, String),
    Changed(Target, Box<Thread>, Change),
}

/// One target for ever: connect without starting a daemon, follow the list, and on a lost
/// connection try again with growing pauses.
fn follow(target: Target, tx: mpsc::Sender<Msg>) {
    let mut pause = Duration::from_millis(250);
    let mut was_up = None::<bool>;
    loop {
        let session = Conn::attach_to(&target).and_then(|mut c| {
            let list: Vec<Thread> =
                serde_json::from_value(c.call("threads.subscribe", json!({}))?)?;
            Ok((c, list))
        });
        match session {
            Ok((mut c, list)) => {
                if was_up != Some(true) {
                    let _ = tx.send(Msg::Up(target.label()));
                }
                pause = Duration::from_millis(250);
                let mut tracker = Tracker::default();
                tracker.snapshot(&list);
                while let Ok(Some(m)) = c.read() {
                    match m.method.as_deref() {
                        Some("thread") => {
                            if let Some(t) = m
                                .params
                                .and_then(|p| serde_json::from_value::<Thread>(p).ok())
                            {
                                let change = tracker.update(&t);
                                if tx
                                    .send(Msg::Changed(target.clone(), Box::new(t), change))
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Some("thread_removed") => {
                            if let Some(id) = m.params.as_ref().and_then(|p| p["thread"].as_str()) {
                                tracker.forget(id);
                            }
                        }
                        _ => {}
                    }
                }
                let _ = tx.send(Msg::Down(target.label(), "connection lost".into()));
                was_up = Some(false);
            }
            Err(e) => {
                // Said once per outage, not once per attempt.
                if was_up != Some(false) {
                    let _ = tx.send(Msg::Down(target.label(), format!("{e:#}")));
                }
                was_up = Some(false);
            }
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_secs(5));
    }
}

fn silenced() -> bool {
    std::env::var_os("RIPPERDOC_NO_NOTIFY").is_some_and(|v| !v.is_empty() && v != "0")
}

fn print_now(s: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

pub fn run(all_hosts: bool) -> Result<()> {
    let targets = if all_hosts {
        conn::all_targets()?
    } else {
        vec![conn::current()]
    };
    let names: Vec<_> = targets.iter().map(Target::label).collect();
    eprintln!("rip watch: following {}", names.join(", "));
    let (tx, rx) = mpsc::channel();
    for t in targets {
        let tx = tx.clone();
        std::thread::spawn(move || follow(t, tx));
    }
    drop(tx);
    let home = home_dir();
    let in_rex = notify::in_rex(std::env::var("TERM_PROGRAM").ok().as_deref());
    // The thread whose "needs you" status is showing, so answering it elsewhere clears it.
    let mut blocked: Option<(String, String)> = None;
    for m in rx {
        match m {
            Msg::Up(h) => eprintln!("rip watch: {h} online"),
            Msg::Down(h, why) => eprintln!("rip watch: {h} offline ({why})"),
            Msg::Changed(host, t, change) => {
                let key = (host.label(), t.id.clone());
                // Read each time, so a change in the TUI's Settings counts at once.
                let cfg = Cfg::read(&home);
                let Some(kind) = change.kind else {
                    if change.resolved && blocked.as_ref() == Some(&key) {
                        blocked = None;
                        if in_rex {
                            print_now(&activity::osc(Phase::Idle, "", "", ""));
                        }
                    }
                    continue;
                };
                let title = label(&host, &t);
                match plan(&cfg, kind, in_rex) {
                    Delivery::Nothing => {}
                    Delivery::Status(phase) => {
                        let n = notify::notice(kind, &title, &cfg);
                        blocked = (phase == Phase::Blocked).then_some(key);
                        print_now(&activity::osc(phase, &app_id(&t.provider), &title, &n.body));
                    }
                    Delivery::System if !silenced() => {
                        notify::system(&notify::notice(kind, &title, &cfg));
                    }
                    Delivery::System => {}
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, state: State, role: Role) -> Thread {
        serde_json::from_value(json!({
            "id": id, "project": "/p", "provider": {"claude": {"permission_mode": null}},
            "cwd": "/p/app", "state": state, "provider_session": null, "role": role,
            "title": "fix the build"
        }))
        .unwrap()
    }

    #[test]
    fn rex_gets_a_status_and_everyone_else_a_system_notification() {
        let all = Cfg::default();
        for (kind, phase) in [
            (Kind::NeedsYou, Phase::Blocked),
            (Kind::Done, Phase::Done),
            (Kind::Error, Phase::Error),
        ] {
            assert_eq!(plan(&all, kind, true), Delivery::Status(phase));
            assert_eq!(plan(&all, kind, false), Delivery::System);
        }
    }

    #[test]
    fn the_settings_silence_a_kind_whatever_the_terminal() {
        let only_needs = Cfg {
            done: false,
            error: false,
            ..Cfg::default()
        };
        assert_eq!(plan(&only_needs, Kind::Done, true), Delivery::Nothing);
        assert_eq!(plan(&only_needs, Kind::Error, false), Delivery::Nothing);
        assert_eq!(
            plan(&only_needs, Kind::NeedsYou, true),
            Delivery::Status(Phase::Blocked)
        );
        let off = Cfg {
            on: false,
            ..Cfg::default()
        };
        for k in [Kind::NeedsYou, Kind::Done, Kind::Error] {
            assert_eq!(plan(&off, k, true), Delivery::Nothing);
            assert_eq!(plan(&off, k, false), Delivery::Nothing);
        }
    }

    #[test]
    fn the_tracker_announces_transitions_not_snapshots() {
        let mut tr = Tracker::default();
        let plain = |s| thread("a", s, Role::Plain);
        tr.snapshot(&[plain(State::Running)]);
        // Running -> asks: needs you; answered elsewhere: resolved, nothing to announce.
        assert_eq!(
            tr.update(&plain(State::AwaitingApproval)),
            Change {
                kind: Some(Kind::NeedsYou),
                resolved: false
            }
        );
        assert_eq!(
            tr.update(&plain(State::Running)),
            Change {
                kind: None,
                resolved: true
            }
        );
        assert_eq!(
            tr.update(&plain(State::Idle)),
            Change {
                kind: Some(Kind::Done),
                resolved: false
            }
        );
        // A thread first seen as running says nothing, but its end does.
        let other = |s| thread("b", s, Role::Plain);
        assert_eq!(tr.update(&other(State::Running)).kind, None);
        assert_eq!(tr.update(&other(State::Failed)).kind, Some(Kind::Error));
        // A new connection forgets and announces nothing about what happened meanwhile.
        tr.snapshot(&[plain(State::Running)]);
        tr.forget("a");
        assert_eq!(tr.update(&plain(State::Idle)).kind, None);
    }

    #[test]
    fn workers_of_an_orchestrate_program_stay_quiet() {
        let worker = |s| {
            thread(
                "w",
                s,
                Role::Worker {
                    program: "p".into(),
                    parent: "c".into(),
                    unit: "u1".into(),
                },
            )
        };
        let mut tr = Tracker::default();
        tr.snapshot(&[worker(State::Running)]);
        assert_eq!(tr.update(&worker(State::Idle)).kind, None);
    }

    #[test]
    fn a_remote_thread_is_named_with_its_host() {
        let t = thread("a", State::Idle, Role::Plain);
        let box_ = Target::remote("mini", "ws://127.0.0.1:1", "t").unwrap();
        assert_eq!(label(&Target::Local, &t), "fix the build");
        assert_eq!(label(&box_, &t), "mini: fix the build");
        assert_eq!(app_id(&t.provider), "claude-code");
        assert_eq!(
            app_id(&Provider::Acp {
                command: vec!["/usr/bin/grok".into(), "agent".into()]
            }),
            "grok"
        );
    }
}
