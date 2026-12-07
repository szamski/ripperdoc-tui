//! Stage 19C: `AskUserQuestion` end to end on a real ripd with a fake `claude` (it asks through
//! `can_use_tool` and logs the `control_response` it gets back), and ripd's own notification for a
//! thread nobody is attached to (a fake `osascript` first in PATH logs instead of showing one).

mod common;
use common::*;
use serde_json::{Value, json};
use std::{
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};

const FAKE_CLAUDE: &str = r#"#!/bin/bash
echo '{"type":"system","subtype":"init","session_id":"c1"}'
n=0
while read -r l; do
  n=$((n+1))
  echo '{"type":"control_request","request_id":"q'$n'","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tu'$n'","input":{"questions":[{"question":"Which format?","header":"Format","multiSelect":false,"options":[{"label":"Summary","description":"short"},{"label":"Detailed","description":"long"}]},{"question":"Which parts?","header":"Parts","multiSelect":true,"options":[{"label":"Intro","description":""},{"label":"Outro","description":""}]}]}}}'
  read -r resp
  echo "$resp" >> "$(dirname "$0")/claude.resp"
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"thanks"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
done
"#;

const FAKE_OSASCRIPT: &str =
    "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/osascript.log\"\n";

/// Logs its arguments; `ls --json` lists the session `rip-jobs` (and `window ls` the watch window)
/// once `new` (or `window new`) was run.
const FAKE_REX: &str = r#"#!/bin/sh
d=$(dirname "$0")
printf '%s\n' "$*" >> "$d/rex.log"
case "$*" in
  *" ls --json"*) if [ -f "$d/rex.session" ]; then echo '{"sessions":[{"label":"rip-jobs","session_id":"session:1"}]}'; else echo '{"sessions":[]}'; fi ;;
  *" window ls "*) if [ -f "$d/rex.window" ]; then echo '{"windows":[{"label":"rip · attention"}]}'; else echo '{"windows":[{"label":"rip-jobs"}]}'; fi ;;
  *" window new "*) touch "$d/rex.window" ;;
  *" new "*) touch "$d/rex.session" "$d/rex.window" ;;
esac
"#;

/// The daemon, and the socket of a "Rex server" it can find when the test wants one.
struct Daemon(
    Child,
    Option<(std::os::unix::net::UnixListener, std::path::PathBuf)>,
);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        if let Some((_, h)) = &self.1 {
            let _ = std::fs::remove_dir_all(h);
        }
    }
}

/// `notify`: let ripd notify (a daemon started by cargo test is otherwise quiet; it then sees a
/// `HOME` of its own, so the Rex of the machine is not there). `rex`: and a Rex server runs.
fn start_daemon(home: &Path, config: &str, notify: bool, rex: bool) -> Daemon {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, body) in [
        ("claude", FAKE_CLAUDE),
        ("osascript", FAKE_OSASCRIPT),
        ("rex", FAKE_REX),
    ] {
        let p = bin.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(home.join("config"), format!("auto_title=off\n{config}")).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ripd"));
    cmd.env("RIPPERDOC_HOME", home).env("PATH", path);
    let mut socket = None;
    if notify {
        // A socket path is short (SUN_LEN), so a `HOME` with Rex's socket in it is under /tmp.
        let h = if rex {
            std::path::PathBuf::from(format!("/tmp/rh{}-{}", std::process::id(), nanos()))
        } else {
            home.to_path_buf()
        };
        cmd.env_remove("CARGO_MANIFEST_DIR")
            .env_remove("RIPPERDOC_NO_NOTIFY")
            .env("HOME", &h)
            .env("RIPPERDOC_REX_BIN", bin.join("rex"));
        if rex {
            let dir = h.join("Library/Application Support/rex");
            std::fs::create_dir_all(&dir).unwrap();
            let l = std::os::unix::net::UnixListener::bind(dir.join("server.sock")).unwrap();
            socket = Some((l, h));
        }
    }
    let d = Daemon(cmd.spawn().unwrap(), socket);
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    d
}

fn state(home: &Path, thread: &str) -> String {
    let evs = events(home, thread);
    evs.iter()
        .rfind(|e| e["kind"] == "state_changed")
        .map_or("", |e| e["payload"]["state"].as_str().unwrap())
        .into()
}

/// The question request of the thread, once it waits for it.
fn question(home: &Path, thread: &str) -> Value {
    until("a question", || {
        let evs = events(home, thread);
        let req = evs.into_iter().rfind(|e| e["kind"] == "approval_request")?;
        (state(home, thread) == "awaiting_approval").then_some(req["payload"].clone())
    })
}

fn answers(home: &Path) -> Vec<Value> {
    std::fs::read_to_string(home.join("bin/claude.resp"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn log(home: &Path) -> String {
    std::fs::read_to_string(home.join("bin/osascript.log")).unwrap_or_default()
}

#[test]
fn a_question_is_forwarded_answered_and_declined() {
    let root = dir("ask");
    let home = root.join("home");
    let _d = start_daemon(&home, "", false, false);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "go"}));

    // The request carries the questions next to the usual approval fields.
    let req = question(&home, &id);
    assert_eq!(req["tool_call"]["title"], "AskUserQuestion");
    assert_eq!(req["questions"][0]["header"], "Format");
    assert_eq!(req["questions"][1]["multiSelect"], true);
    assert_eq!(req["questions"][0]["options"][1]["label"], "Detailed");
    let rid = req["request_id"].as_str().unwrap();

    // Wrong shapes come back as errors and leave the question open.
    for (bad, why) in [
        (json!([["Summary"]]), "expected 2 answers"),
        (
            json!([["Summary", "Detailed"], ["Intro"]]),
            "takes one answer",
        ),
        (json!([["Summary"], []]), "no answer"),
    ] {
        let e = try_call(
            &home,
            "approval.answer",
            json!({"thread": id, "request_id": rid, "answers": bad}),
        )
        .unwrap_err();
        assert!(e.contains(why), "{e}");
    }
    // An allow cannot answer a question; it is told so and the question stays.
    call(
        &home,
        "approval.respond",
        json!({"thread": id, "request_id": rid, "decision": "allow"}),
    );
    until("the refusal", || {
        events(&home, &id)
            .iter()
            .any(|e| {
                e["kind"] == "error"
                    && e["payload"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("is a question")
            })
            .then_some(())
    });
    assert_eq!(state(&home, &id), "awaiting_approval");
    assert!(answers(&home).is_empty());

    call(
        &home,
        "approval.answer",
        json!({"thread": id, "request_id": rid,
               "answers": [["Detailed"], ["Intro", "something else"]]}),
    );
    until("idle", || (state(&home, &id) == "idle").then_some(()));
    let sent = answers(&home);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let r = &sent[0]["response"];
    assert_eq!(sent[0]["type"], "control_response");
    assert_eq!(r["request_id"], "q1");
    assert_eq!(r["response"]["behavior"], "allow");
    let input = &r["response"]["updatedInput"];
    assert_eq!(input["questions"][0]["question"], "Which format?");
    assert_eq!(
        input["answers"],
        json!({"Which format?": "Detailed", "Which parts?": "Intro, something else"})
    );
    // The transcript records what was answered.
    let evs = events(&home, &id);
    assert!(evs.iter().any(|e| e["kind"] == "info"
        && e["payload"]["message"] == "answered: Format: Detailed · Parts: Intro, something else"));

    // Skipping a question is a deny, with its reason.
    call(&home, "thread.send", json!({"thread": id, "text": "again"}));
    let rid = {
        let r = until("the second question", || {
            let evs = events(&home, &id);
            let reqs: Vec<_> = evs
                .iter()
                .filter(|e| e["kind"] == "approval_request")
                .collect();
            (reqs.len() == 2 && state(&home, &id) == "awaiting_approval").then(|| {
                reqs[1]["payload"]["request_id"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
        });
        assert_eq!(r, "q2");
        r
    };
    call(
        &home,
        "approval.respond",
        json!({"thread": id, "request_id": rid, "decision": "deny", "reason": "not now"}),
    );
    until("idle again", || {
        (answers(&home).len() == 2 && state(&home, &id) == "idle").then_some(())
    });
    let r = &answers(&home)[1]["response"]["response"];
    assert_eq!(r["behavior"], "deny");
    assert!(r["message"].as_str().unwrap().contains("not now"));
}

#[test]
fn a_thread_nobody_watches_notifies_once_per_event_and_obeys_the_settings() {
    let root = dir("notify");
    let home = root.join("home");
    let _d = start_daemon(&home, "notify_done=off\n", true, false);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "go"}));
    let req = question(&home, &id);
    until("the notification", || {
        (!log(&home).is_empty()).then_some(())
    });
    let text = log(&home);
    // One notification, for the wait, titled with the thread (its first prompt).
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.contains("ripperdoc · go") && text.contains("needs your approval or answer"),
        "{text}"
    );
    assert!(text.contains("sound name \"Glass\""), "{text}");

    call(
        &home,
        "approval.answer",
        json!({"thread": id, "request_id": req["request_id"], "answers": [["Summary"], ["Intro"]]}),
    );
    until("idle", || (state(&home, &id) == "idle").then_some(()));
    // `notify_done=off`: the end of the turn says nothing.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(log(&home).lines().count(), 1, "{}", log(&home));

    // A client on the thread list is a TUI that tells the user itself: ripd keeps quiet.
    let mut tui = Client::connect(&home);
    tui.try_call("threads.subscribe", json!({})).unwrap();
    call(&home, "thread.send", json!({"thread": id, "text": "again"}));
    question(&home, &id);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(log(&home).lines().count(), 1, "{}", log(&home));
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn rex_log(home: &Path) -> String {
    std::fs::read_to_string(home.join("bin/rex.log")).unwrap_or_default()
}

#[test]
fn with_rex_running_ripd_says_nothing_itself_and_keeps_one_watch_in_rex() {
    let root = dir("notify-rex");
    let home = root.join("home");
    let _d = start_daemon(&home, "", true, true);
    // At start: the hidden `rip watch` gets its session, once.
    until("the watch session", || {
        rex_log(&home).contains(" new ").then_some(())
    });
    let new = rex_log(&home)
        .lines()
        .find(|l| l.contains(" new "))
        .unwrap()
        .to_string();
    assert!(
        new.contains("new rip-jobs --window rip · attention --shell none --env RIPPERDOC_HOME -- ")
            && new.ends_with("rip watch --all-hosts"),
        "{new}"
    );
    // A background thread waits and ends its turn: Rex is told by that watch, not by ripd.
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "go"}));
    let req = question(&home, &id);
    call(
        &home,
        "approval.answer",
        json!({"thread": id, "request_id": req["request_id"], "answers": [["Summary"], ["Intro"]]}),
    );
    until("idle", || (state(&home, &id) == "idle").then_some(()));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(log(&home), "", "no osascript while Rex runs");
    // The session exists, so asking again starts no second watch.
    let news = |h: &Path| rex_log(h).lines().filter(|l| l.contains(" new ")).count();
    assert_eq!(news(&home), 1, "{}", rex_log(&home));
}

#[test]
fn the_watch_joins_the_session_rx_made_as_a_window_of_its_own() {
    let root = dir("notify-window");
    let home = root.join("home");
    // `rx` made `rip-jobs` first: the watch is a window in it, not a session.
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("bin/rex.session"), "").unwrap();
    let _d = start_daemon(&home, "", true, true);
    until("the watch window", || {
        rex_log(&home).contains(" window new ").then_some(())
    });
    let log = rex_log(&home);
    let line = log.lines().find(|l| l.contains(" window new ")).unwrap();
    assert!(
        line.contains("window new -s session:1 rip · attention --focus=false --shell none --env RIPPERDOC_HOME -- ")
            && line.ends_with("rip watch --all-hosts"),
        "{line}"
    );
    assert!(!log.lines().any(|l| l.contains(" new rip-jobs")), "{log}");
}

#[test]
fn quiet_means_nobody_not_even_a_watch() {
    let root = dir("notify-quiet");
    let home = root.join("home");
    // The harness default (RIPPERDOC_NO_NOTIFY / cargo test): no osascript and no Rex session.
    let _d = start_daemon(&home, "", false, false);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "go"}));
    question(&home, &id);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!((log(&home), rex_log(&home)), (String::new(), String::new()));
}
