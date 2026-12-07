//! Fix round 1: the agent processes (stderr, process groups, bad output), the ACP approval rules and
//! idle retire, and what an agent-made thread inherits and tells its creator. A real ripd with
//! scripts for `claude` and for an ACP agent; the scripts are written per test.

mod common;
use common::*;
use serde_json::{Value, json};
use std::{
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// Answers "reply to <message>" and logs its argv (once per process) and what it reads. The first
// words of a message pick a behavior: `flood` (300 KB of stderr first), `utf8` (a bad byte and a
// 70 MB line first), `die` (stderr, then exit), `stray` (exit, the background grandchild still holds stdout), `ask` (two approvals, the second only after the first),
// `hang` (never answers). `init` makes a background grandchild whose pid is logged.
const FAKE_CLAUDE: &str = r#"#!/bin/bash
here=$(dirname "$0")
echo "$*" >> "$here/claude.argv"
echo '{"type":"system","subtype":"init","session_id":"c1"}'
sleep 60 &
echo $! >> "$here/gc.pid"
while read -r l; do
  text=$(echo "$l" | sed 's/.*"content":"\([^"]*\)".*/\1/')
  echo "$text" >> "$here/claude.msgs"
  case "$text" in
    flood*) head -c 300000 /dev/zero | tr '\0' e >&2;;
    utf8*) printf '\377\376 not utf-8\n'; head -c 70000000 /dev/zero | tr '\0' x; printf '\n';;
    stray*) echo "stray-marker" >&2; exit 4;;
    die*) head -c 100000 /dev/zero | tr '\0' e >&2; echo "boom-marker" >&2; kill $!; exit 3;;
    hang*) read -r _;;
    ask*)
      for n in 1 2; do
        echo '{"type":"control_request","request_id":"a'$n'","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"tu'$n'","input":{"command":"make deploy"}}}'
        read -r resp
      done;;
  esac
  echo '{"type":"assistant","session_id":"c1","message":{"content":[{"type":"text","text":"reply to '"$text"'"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","session_id":"c1","permission_denials":[]}'
done
"#;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn start(home: &Path, env: &[(&str, &str)]) -> Daemon {
    script(&home.join("bin"), "claude", FAKE_CLAUDE);
    std::fs::write(home.join("config"), "auto_title=off\nsnapshots=off\n").unwrap();
    let path = format!(
        "{}:{}",
        home.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", home)
            .env("PATH", path)
            .envs(env.iter().copied())
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    d
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn gone_within(pid: &str, secs: u64) -> bool {
    let t = Instant::now();
    while alive(pid) {
        if t.elapsed() > Duration::from_secs(secs) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// The pids the fake logged, the last one.
fn grandchild(home: &Path) -> String {
    until("the grandchild's pid", || {
        let s = std::fs::read_to_string(home.join("bin/gc.pid")).ok()?;
        s.lines().last().map(String::from)
    })
}

fn state(home: &Path, thread: &str) -> String {
    events(home, thread)
        .iter()
        .rfind(|e| e["kind"] == "state_changed")
        .map_or("", |e| e["payload"]["state"].as_str().unwrap())
        .into()
}

fn state_is(home: &Path, thread: &str, want: &str) {
    until(want, || (state(home, thread) == want).then_some(()));
}

fn argv_lines(home: &Path) -> Vec<String> {
    std::fs::read_to_string(home.join("bin/claude.argv"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn create_with(
    home: &Path,
    cwd: &Path,
    provider: Value,
    parent: Option<&str>,
    prompt: &str,
) -> String {
    std::fs::create_dir_all(cwd).unwrap();
    let t = call(
        home,
        "thread.create",
        json!({"provider": provider, "cwd": cwd, "prompt": prompt, "parent": parent}),
    );
    t["id"].as_str().unwrap().to_string()
}

fn claude_with(mode: Option<&str>, model: Option<&str>, effort: Option<&str>) -> Value {
    json!({"claude": {"permission_mode": mode, "model": model, "effort": effort}})
}

#[test]
fn a_flood_of_stderr_does_not_hang_the_turn() {
    let root = dir("flood");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let id = create(&home, &root.join("proj"));
    // 300 KB is several pipes' worth: the turn only ends if stderr is read while the agent runs.
    turn(&home, &id, "flood");
    assert_eq!(state(&home, &id), "idle");
}

#[test]
fn the_end_of_stderr_is_in_the_failure_and_bounded() {
    let root = dir("die");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "die"}));
    state_is(&home, &id, "failed");
    let evs = events(&home, &id);
    let msg = evs
        .iter()
        .rfind(|e| e["kind"] == "error")
        .and_then(|e| e["payload"]["message"].as_str())
        .unwrap()
        .to_string();
    assert!(msg.contains("boom-marker"), "{msg}");
    assert!(msg.len() < 20_000, "{}", msg.len());
}

#[test]
fn bad_utf8_and_a_huge_line_do_not_end_the_session() {
    let root = dir("utf8");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let id = create(&home, &root.join("proj"));
    turn(&home, &id, "utf8");
    assert_eq!(state(&home, &id), "idle");
    let evs = events(&home, &id);
    assert!(
        texts(&evs, "agent_text")
            .iter()
            .any(|t| t == "reply to utf8"),
        "{evs:?}"
    );
    assert!(evs.iter().all(|e| e["kind"] != "error"), "{evs:?}");
    // And the same process takes the next message.
    turn(&home, &id, "again");
    assert_eq!(argv_lines(&home).len(), 1);
}

#[test]
fn an_idle_retire_ends_what_the_agent_started() {
    let root = dir("retire");
    let home = root.join("home");
    let _d = start(&home, &[("RIPPERDOC_IDLE_SECS", "1")]);
    let id = create(&home, &root.join("proj"));
    turn(&home, &id, "hi");
    let pid = grandchild(&home);
    assert!(alive(&pid));
    // Retired after a second without a turn: the agent and, with it, its background process.
    assert!(
        gone_within(&pid, 10),
        "grandchild {pid} survived the retire"
    );
}

#[test]
fn deleting_a_thread_ends_what_the_agent_started() {
    let root = dir("delete");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let id = create(&home, &root.join("proj"));
    turn(&home, &id, "hi");
    let pid = grandchild(&home);
    assert!(alive(&pid));
    call(&home, "thread.delete", json!({"thread": id}));
    assert!(
        gone_within(&pid, 10),
        "grandchild {pid} survived the delete"
    );
}

#[test]
fn a_thread_made_by_an_agent_works_like_its_creator_unless_told_otherwise() {
    let root = dir("inherit");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let proj = root.join("proj");
    let parent = create_with(
        &home,
        &proj,
        claude_with(Some("full-access"), Some("sonnet"), Some("high")),
        None,
        "p",
    );
    state_is(&home, &parent, "idle");
    let seen = |n: usize| argv_lines(&home).get(n).cloned().unwrap_or_default();
    // Nothing given: everything comes from the creator.
    let _a = create_with(
        &home,
        &proj,
        claude_with(None, None, None),
        Some(&parent),
        "a",
    );
    until("child a", || (argv_lines(&home).len() == 2).then_some(()));
    let a = seen(1);
    assert!(
        a.contains("--permission-mode bypassPermissions")
            && a.contains("--model sonnet")
            && a.contains("--effort high"),
        "{a}"
    );
    // What is given wins; the rest is inherited.
    let _b = create_with(
        &home,
        &proj,
        claude_with(Some("plan"), Some("opus"), None),
        Some(&parent),
        "b",
    );
    until("child b", || (argv_lines(&home).len() == 3).then_some(()));
    let b = seen(2);
    assert!(
        b.contains("--permission-mode plan")
            && b.contains("--model opus")
            && b.contains("--effort high"),
        "{b}"
    );
    // Not made by an agent: the model and effort stay the CLI's, the mode is the one new threads get.
    let _c = create_with(&home, &proj, claude_with(None, None, None), None, "c");
    until("thread c", || (argv_lines(&home).len() == 4).then_some(()));
    let c = seen(3);
    assert!(
        c.contains("--permission-mode auto") && !c.contains("--model") && !c.contains("--effort"),
        "{c}"
    );
}

#[test]
fn model_effort_and_mode_given_at_creation_are_the_first_turns() {
    let root = dir("first");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let _id = create_with(
        &home,
        &root.join("proj"),
        claude_with(Some("full-access"), Some("haiku"), Some("low")),
        None,
        "go",
    );
    until("the agent", || {
        (!argv_lines(&home).is_empty()).then_some(())
    });
    let a = argv_lines(&home)[0].clone();
    assert!(
        a.contains("--permission-mode bypassPermissions")
            && a.contains("--model haiku")
            && a.contains("--effort low"),
        "{a}"
    );
}

fn needs(home: &Path, thread: &str) -> Vec<String> {
    texts(&events(home, thread), "user_msg")
        .into_iter()
        .filter(|t| t.starts_with("[ripd] thread") && t.contains("needs approval"))
        .collect()
}

#[test]
fn a_thread_that_waits_for_approval_tells_its_creator_once_per_turn() {
    let root = dir("asking");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let proj = root.join("proj");
    let parent = create_with(&home, &proj, claude_with(None, None, None), None, "p");
    state_is(&home, &parent, "idle");
    let child = create_with(
        &home,
        &proj,
        claude_with(None, None, None),
        Some(&parent),
        "ask",
    );
    state_is(&home, &child, "awaiting_approval");
    let told = until("the creator told", || {
        let n = needs(&home, &parent);
        (!n.is_empty()).then_some(n)
    });
    assert!(
        told[0].contains(&child) && told[0].contains("make deploy"),
        "{told:?}"
    );
    // The second approval of the same turn is not told again.
    let respond = |rid: &str| {
        call(
            &home,
            "approval.respond",
            json!({"thread": child, "request_id": rid, "decision": "allow"}),
        )
    };
    respond("a1");
    until("the second approval", || {
        let asks = events(&home, &child)
            .iter()
            .filter(|e| e["kind"] == "approval_request")
            .count();
        (asks == 2 && state(&home, &child) == "awaiting_approval").then_some(())
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(needs(&home, &parent).len(), 1);
    respond("a2");
    state_is(&home, &child, "idle");
}

#[test]
fn a_child_lost_in_a_crash_is_reported_to_its_creator() {
    let root = dir("crash");
    let home = root.join("home");
    let mut d = start(&home, &[]);
    let proj = root.join("proj");
    // The creator is itself in a turn that the crash ends.
    let parent = create_with(&home, &proj, claude_with(None, None, None), None, "hang");
    state_is(&home, &parent, "running");
    let child = create_with(
        &home,
        &proj,
        claude_with(None, None, None),
        Some(&parent),
        "hang",
    );
    state_is(&home, &child, "running");
    // A kill, not a stop: nothing is cleaned up.
    d.0.kill().unwrap();
    d.0.wait().unwrap();
    let _d = start(&home, &[]);
    let told = until("the creator told of the loss", || {
        let m = texts(&events(&home, &parent), "user_msg")
            .into_iter()
            .filter(|t| t.starts_with("[ripd] thread") && t.contains("failed"))
            .collect::<Vec<_>>();
        (!m.is_empty()).then_some(m)
    });
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains(&child) && told[0].contains("restarted"),
        "{told:?}"
    );
}

// A fake ACP agent (ids as in e2e.rs: initialize=1, session/new=2, prompts 3 and 4). Each prompt
// asks permission to run a command; every answer is logged. `$$` goes to a file. The first prompt
// also starts a subagent that never ends.
const FAKE_ACP: &str = r#"#!/bin/bash
here=$(dirname "$0")
echo $$ >> "$here/acp.pid"
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
n=2
while read l; do
  n=$((n+1))
  if [ "$n" = 3 ]; then
    echo '{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"update":{"sessionUpdate":"subagent_spawned","subagent_id":"sa1","child_session_id":"cs1","description":"d"}}}'
  fi
  echo '{"jsonrpc":"2.0","id":9'$n',"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"t'$n'","title":"Run ls","kind":"execute","rawInput":{"command":"ls -la"}},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}'
  read resp
  echo "$resp" >> "$here/acp.resp"
  echo '{"jsonrpc":"2.0","id":'$n',"result":{"stopReason":"end_turn"}}'
done
"#;

fn acp_thread(home: &Path, root: &Path) -> String {
    let agent = script(&root.join("acp"), "agent", FAKE_ACP);
    std::fs::create_dir_all(root.join("proj")).unwrap();
    let t = call(
        home,
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": root.join("proj")}),
    );
    t["id"].as_str().unwrap().to_string()
}

#[test]
fn an_acp_agent_honors_always_allow_and_is_not_retired_with_a_subagent_running() {
    let root = dir("acp");
    let home = root.join("home");
    let _d = start(&home, &[("RIPPERDOC_IDLE_SECS", "1")]);
    let id = acp_thread(&home, &root);
    call(&home, "thread.send", json!({"thread": id, "text": "one"}));
    state_is(&home, &id, "awaiting_approval");
    let rid = events(&home, &id)
        .iter()
        .rfind(|e| e["kind"] == "approval_request")
        .map(|e| e["payload"]["request_id"].as_str().unwrap().to_string())
        .unwrap();
    call(
        &home,
        "approval.respond",
        json!({"thread": id, "request_id": rid, "decision": "allow", "always": true}),
    );
    state_is(&home, &id, "idle");
    assert!(
        events(&home, &id).iter().any(|e| e["kind"] == "info"
            && e["payload"]["message"] == "always allowed: Bash(ls:*)"),
        "{:?}",
        events(&home, &id)
    );
    // Well past the idle time, with a subagent still running: the agent is still there, and the
    // next request it makes is answered by the rule, not by the user.
    std::thread::sleep(Duration::from_millis(3500));
    let pids = std::fs::read_to_string(root.join("acp/acp.pid")).unwrap();
    assert_eq!(pids.lines().count(), 1, "a second agent was started");
    assert!(
        alive(pids.trim()),
        "the agent was retired with a subagent running"
    );
    call(&home, "thread.send", json!({"thread": id, "text": "two"}));
    let t = Instant::now();
    loop {
        let log = std::fs::read_to_string(root.join("acp/acp.resp")).unwrap_or_default();
        if log.lines().count() == 2 {
            assert!(
                log.lines().all(|l| l.contains(r#""optionId":"yes""#)),
                "{log}"
            );
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the rule did not answer: {log}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    state_is(&home, &id, "idle");
    assert!(
        events(&home, &id)
            .iter()
            .filter(|e| e["kind"] == "approval_request")
            .count()
            == 1
    );
}

#[test]
fn an_agent_that_exits_while_a_grandchild_holds_stdout_fails_the_turn() {
    let root = dir("stray");
    let home = root.join("home");
    let _d = start(&home, &[]);
    let id = create(&home, &root.join("proj"));
    call(&home, "thread.send", json!({"thread": id, "text": "stray"}));
    // The grandchild (`sleep 60`) keeps the pipe open: only the leader's end can finish the turn.
    state_is(&home, &id, "failed");
    let msg = events(&home, &id)
        .iter()
        .rfind(|e| e["kind"] == "error")
        .and_then(|e| e["payload"]["message"].as_str())
        .unwrap()
        .to_string();
    assert!(msg.contains("stray-marker"), "{msg}");
    assert!(
        gone_within(&grandchild(&home), 5),
        "the grandchild lives on"
    );

    // The same for an ACP agent: it leaves a `sleep` behind that holds stdout, and exits.
    let agent = script(
        &root.join("acp"),
        "agent",
        r#"#!/bin/bash
read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l
sleep 60 &
exit 2
"#,
    );
    let t = call(
        &home,
        "thread.create",
        json!({"provider": {"acp": {"command": [agent]}}, "cwd": root.join("proj")}),
    );
    let acp = t["id"].as_str().unwrap();
    call(&home, "thread.send", json!({"thread": acp, "text": "hi"}));
    state_is(&home, acp, "failed");
}

/// What a tool of `rip mcp` sends: `approval.ask` blocks until the user answers, so it runs on a
/// thread of its own.
fn ask(
    home: &Path,
    thread: &str,
    wait_secs: u64,
) -> std::thread::JoinHandle<Result<Value, String>> {
    let (home, thread) = (home.to_path_buf(), thread.to_string());
    std::thread::spawn(move || {
        try_call(
            &home,
            "approval.ask",
            json!({"thread": thread, "tool": "mcp__ripd__terminal_send",
                "input": {"block": "block:shared-1", "text": "ls"}, "wait_secs": wait_secs}),
        )
    })
}

fn pending_request(home: &Path, thread: &str) -> String {
    until("an approval request", || {
        (state(home, thread) == "awaiting_approval")
            .then(|| {
                events(home, thread)
                    .iter()
                    .rfind(|e| e["kind"] == "approval_request")
                    .map(|e| e["payload"]["request_id"].as_str().unwrap().to_string())
            })
            .flatten()
    })
}

#[test]
fn a_tool_asking_gets_the_usual_card_in_full_access_and_the_users_answer() {
    let root = dir("ask");
    let home = root.join("home");
    let _d = start(&home, &[]);
    // Full access: the CLI would never ask for this tool by itself.
    let id = create_with(
        &home,
        &root.join("proj"),
        claude_with(Some("full-access"), None, None),
        None,
        "hang",
    );
    until("the agent to hold the turn", || {
        std::fs::read_to_string(home.join("bin/claude.msgs"))
            .ok()
            .filter(|m| m.contains("hang"))
    });
    // Allow: one pending approval with the tool and its input, answered with the usual RPC.
    let allowed = ask(&home, &id, 30);
    let rid = pending_request(&home, &id);
    let req = events(&home, &id)
        .into_iter()
        .rfind(|e| e["kind"] == "approval_request")
        .unwrap();
    assert_eq!(
        req["payload"]["tool_call"]["title"],
        "mcp__ripd__terminal_send"
    );
    assert_eq!(req["payload"]["tool_call"]["rawInput"]["text"], "ls");
    call(
        &home,
        "approval.respond",
        json!({"thread": id, "request_id": rid, "decision": "allow", "always": true}),
    );
    assert_eq!(allowed.join().unwrap().unwrap(), json!({"allow": true}));
    state_is(&home, &id, "running");
    // "Always" saves nothing for it.
    assert_eq!(call(&home, "rules.list", json!({})), json!([]));
    // Deny.
    let denied = ask(&home, &id, 30);
    let rid = pending_request(&home, &id);
    call(
        &home,
        "approval.respond",
        json!({"thread": id, "request_id": rid, "decision": "deny"}),
    );
    assert_eq!(denied.join().unwrap().unwrap(), json!({"allow": false}));
    // No answer: an error, and the card is taken down (the thread is not left waiting).
    let silent = ask(&home, &id, 1);
    pending_request(&home, &id);
    let err = silent.join().unwrap().unwrap_err();
    assert!(err.contains("not answered"), "{err}");
    state_is(&home, &id, "running");
}
