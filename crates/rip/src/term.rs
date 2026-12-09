//! A terminal shared between agent and human: the `terminal_*` tools of `rip mcp` and `rip share`.
//! Who may do what is `rip_proto::term` (own jobs freely, a terminal the user shared to read,
//! typing into it asked by the tool itself, through ripd's approval card, in every permission mode). The terminal itself is
//! Rex's: `rex capture` and `rex send` / `send-key`, with the block checked first, so an agent
//! reaches no block that is neither its job nor shared with it.

use crate::conn::Conn;
use anyhow::{Result, bail};
use rip_proto::term::{self, Access};
use serde_json::{Value, json};
use std::{path::Path, process::Command};

type Map = serde_json::Map<String, Value>;

/// Text one `terminal_send` types, and the keys it presses after it.
const MAX_TEXT: usize = 4096;
const MAX_KEYS: usize = 16;
/// How many finished jobs without a terminal `terminal_list` names.
const LOGS: usize = 5;
/// Rows `terminal_read` returns by default and at most; and the characters it cuts at.
const ROWS: usize = 40;
const MAX_ROWS: usize = 1000;
const MAX_CHARS: usize = 20_000;

pub const INSTRUCTIONS: &str = "terminal_list shows the terminals you can reach: your own background jobs (commands you ran through rx; start a long-running one with `rx --bg LABEL 'COMMAND'`, it prints the block id and runs in a split beside the user's TUI; stop it with `rx --stop LABEL|BLOCK` when you are done with it, and do not leave servers running) and terminals the user shared with you (`rip share`). terminal_read {block, rows} returns the tail of a terminal's screen. terminal_send {block, text, keys} types into it: text goes in as it is, with no newline, and keys (\"enter\", \"ctrl+c\", ...) are pressed after it. That lets you drive a REPL or a debugger in your own jobs: start it, send a line and press enter, read the screen. The user can take a job's terminal over in the drawer (Ctrl+Shift+t), so read before you type. Typing into a terminal the user shared waits for their approval: if they refuse, or do not answer within ten minutes, you get an error and nothing is typed. A short command rx ran in its own process, or one whose window is closed, has no terminal: terminal_list names the last of them as log:ID and terminal_read gives its output, typing is refused. Any other block is refused.";

fn field(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

pub fn tools() -> Vec<Value> {
    let block = field("A block id from terminal_list (block:...).");
    vec![
        json!({
            "name": "terminal_list",
            "description": "The terminals you can reach: your own background jobs (block, state, command) and the terminals the user shared with you.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "terminal_read",
            "description": "The tail of a terminal's screen and scrollback (trailing blank lines removed).",
            "inputSchema": {"type": "object", "properties": {
                "block": block,
                "rows": {"type": "integer", "description": format!("How many last rows (default {ROWS}, at most {MAX_ROWS}).")},
            }, "required": ["block"]}
        }),
        json!({
            "name": "terminal_send",
            "description": "Type into a terminal: text first (sent as it is, no newline is added), then keys. Free in your own jobs; in a terminal the user shared, the user is asked first.",
            "inputSchema": {"type": "object", "properties": {
                "block": block,
                "text": field(&format!("Text to type, at most {MAX_TEXT} bytes. No newline is added: press the key \"enter\".")),
                "keys": {"type": "array", "items": {"type": "string"}, "description": format!("Keys to press after the text, at most {MAX_KEYS}: enter, ctrl+c, ctrl+d, up, tab, escape, ...")},
            }, "required": ["block"]}
        }),
    ]
}

/// One line of the error of `rex`, which follows it with its usage text.
fn rex(args: &[&str]) -> Result<String, String> {
    let out = Command::new("rex")
        .args(["--timeout", "5s"])
        .args(args)
        .output()
        .map_err(|e| format!("cannot run rex: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(err.lines().next().unwrap_or("rex failed").to_string())
}

/// The block named in `a`, if the thread may reach it; its Rex session when it is the thread's own
/// job (the tools pass it to `rex`, a shared block is found by its id alone).
fn reach(rx: &Path, home: &Path, thread: &str, a: &Map) -> Result<(String, Access), String> {
    let block = a
        .get("block")
        .and_then(Value::as_str)
        .filter(|b| !b.is_empty())
        .ok_or("block is required")?;
    if block.starts_with(LOG) {
        return Err(format!(
            "{block} has no terminal to type into: that command ended (terminal_read shows its output)"
        ));
    }
    match term::access(rx, home, thread, block) {
        Access::Foreign => Err(format!(
            "{block} is not one of your jobs or a terminal shared with you (terminal_list shows what you can reach)"
        )),
        acc => Ok((block.into(), acc)),
    }
}

/// What a job that has no terminal is called: the output file `rx` kept of it.
const LOG: &str = "log:";

/// The last rows of the output file of the thread's own job `id` (a command `rx` ran in its own
/// process, or one whose window is closed).
fn read_log(rx: &Path, thread: &str, id: &str, rows: usize) -> Result<String, String> {
    let own = term::jobs_of(rx, thread).iter().any(|j| j.id == id);
    let plain = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !own || !plain {
        return Err(format!(
            "{LOG}{id} is not one of your jobs (terminal_list shows what you can reach)"
        ));
    }
    let text = std::fs::read_to_string(rx.join("out").join(format!("{id}.log"))).map_err(|_| {
        format!("{LOG}{id}: its output is gone (rx keeps it for days, not for ever)")
    })?;
    let lines: Vec<&str> = text.lines().collect();
    Ok(tail(&lines[lines.len().saturating_sub(rows)..].join("\n")))
}

/// At most `MAX_CHARS` of the end of `text`.
fn tail(text: &str) -> String {
    let n = text.chars().count();
    if n > MAX_CHARS {
        text.chars().skip(n - MAX_CHARS).collect()
    } else {
        text.to_string()
    }
}

fn state(j: &term::Job) -> String {
    match (j.end, j.rc) {
        (Some(_), Some(rc)) => format!("exited {rc}"),
        (Some(_), None) => "ended".into(),
        // SAFETY: signal 0 only asks whether the process exists.
        (None, _) if j.pid != 0 && unsafe { libc::kill(j.pid as libc::pid_t, 0) } == 0 => {
            "running".into()
        }
        _ => "cut short".into(),
    }
}

fn list(rx: &Path, home: &Path, thread: &str) -> String {
    let jobs = term::jobs_of(rx, thread);
    let what = |j: &term::Job| {
        if j.label.is_empty() {
            j.cmd.clone()
        } else {
            j.label.clone()
        }
    };
    let mut rows: Vec<String> = jobs
        .iter()
        .filter(|j| j.terminal())
        .map(|j| format!("{}  your job, {}  {}", j.block, state(j), what(j)))
        .collect();
    // The newest that ran in `rx` itself or whose window is gone: no terminal, but their output.
    let ended: Vec<&term::Job> = jobs.iter().filter(|j| !j.terminal()).collect();
    rows.extend(ended[ended.len().saturating_sub(LOGS)..].iter().map(|j| {
        format!(
            "{LOG}{}  your job, {}, no terminal (terminal_read gives its output)  {}",
            j.id,
            state(j),
            what(j)
        )
    }));
    rows.extend(
        term::shared(home, thread)
            .iter()
            .map(|b| format!("{b}  shared by the user")),
    );
    if rows.is_empty() {
        "(none: your jobs show up here once you run a command; the user shares a terminal with `rip share`)".into()
    } else {
        rows.join("\n")
    }
}

fn read(rx: &Path, home: &Path, thread: &str, a: &Map) -> Result<String, String> {
    let rows = a
        .get("rows")
        .and_then(Value::as_u64)
        .map_or(ROWS, |r| (r as usize).clamp(1, MAX_ROWS));
    if let Some(id) = a
        .get("block")
        .and_then(Value::as_str)
        .and_then(|b| b.strip_prefix(LOG))
    {
        return read_log(rx, thread, id, rows);
    }
    let (block, acc) = reach(rx, home, thread, a)?;
    let mut args = vec!["capture", "-b", &block, "--trim"];
    if let Access::Own { session } = &acc {
        args.extend(["-s", session]);
    }
    let screen = rex(&args)?;
    let lines: Vec<&str> = screen.lines().collect();
    Ok(tail(&lines[lines.len().saturating_sub(rows)..].join("\n")))
}

/// A key as Rex writes it (`enter`, `ctrl+c`, `[Slash]`); anything else is not one.
fn valid_key(k: &str) -> bool {
    (1..=32).contains(&k.len())
        && !k.starts_with('-')
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-_[]".contains(c))
}

/// `ask` puts a question to the user through ripd (`approval.ask`) and says whether they allowed
/// it; it is called only for a terminal that is not the thread's own job.
fn send(
    rx: &Path,
    home: &Path,
    thread: &str,
    a: &Map,
    ask: &mut dyn FnMut(Value) -> Result<bool, String>,
) -> Result<String, String> {
    let text = a.get("text").and_then(Value::as_str).unwrap_or_default();
    let keys: Vec<&str> = match a.get("keys") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(k)) => k
            .iter()
            .map(|k| k.as_str().ok_or("keys are strings"))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("keys is a list of strings".into()),
    };
    if text.is_empty() && keys.is_empty() {
        return Err("text or keys is required".into());
    }
    if text.len() > MAX_TEXT || keys.len() > MAX_KEYS || !keys.iter().all(|k| valid_key(k)) {
        return Err(format!(
            "text is at most {MAX_TEXT} bytes and keys at most {MAX_KEYS} names like enter or ctrl+c"
        ));
    }
    let (block, acc) = reach(rx, home, thread, a)?;
    // The user's terminal: they are asked here, before anything is typed, whatever the thread's
    // permission mode (a bypassing CLI never asks for a tool by itself).
    if acc == Access::Shared && !ask(Value::Object(a.clone()))? {
        return Err(format!("the user did not allow typing into {block}"));
    }
    let mut base = vec!["-b", block.as_str()];
    if let Access::Own { session } = &acc {
        base.extend(["-s", session]);
    }
    if !text.is_empty() {
        let args: Vec<&str> = ["send"]
            .into_iter()
            .chain(base.clone())
            .chain(["--", text])
            .collect();
        rex(&args)?;
    }
    if !keys.is_empty() {
        let args: Vec<&str> = ["send-key"].into_iter().chain(base).chain(keys).collect();
        rex(&args)?;
    }
    Ok(format!("sent to {block}; terminal_read shows the result"))
}

/// A `terminal_*` tool call of `thread`; `conn` opens a connection to ripd for the question that
/// typing into a shared terminal asks.
pub fn call(
    thread: &str,
    name: &str,
    a: &Map,
    conn: impl Fn() -> Result<Conn>,
) -> Result<String, String> {
    let (rx, home) = (term::rx_dir(), rip_proto::home_dir());
    let mut ask = |input: Value| {
        let params = json!({"thread": thread, "tool": term::SEND, "input": input});
        let r = conn()
            .and_then(|mut c| c.call("approval.ask", params))
            .map_err(|e| format!("could not ask the user: {e:#}"))?;
        Ok(r["allow"] == true)
    };
    match name {
        "terminal_list" => Ok(list(&rx, &home, thread)),
        "terminal_read" => read(&rx, &home, thread, a),
        "terminal_send" => send(&rx, &home, thread, a, &mut ask),
        _ => Err(format!("unknown tool: {name}")),
    }
}

/// `rip share [--thread ID] [--stop]`, run in the Rex terminal to share (it is `$REX_BLOCK`).
pub fn share_cmd(thread: Option<String>, stop: bool) -> Result<()> {
    let home = rip_proto::home_dir();
    let block = std::env::var("REX_BLOCK").unwrap_or_default();
    if !term::valid_block(&block) {
        bail!("run `rip share` in the Rex terminal you want to share (REX_BLOCK is not set)");
    }
    if stop {
        let n = term::unshare(&home, &block)?;
        println!("stopped sharing this terminal ({n} thread(s))");
        return Ok(());
    }
    let mut conn = Conn::open()?;
    let id = match thread {
        Some(t) => conn.resolve(&t)?,
        None => conn
            .threads()?
            .into_iter()
            .filter(|t| t.archived_at.is_none())
            .max_by_key(|t| t.updated_at)
            .map(|t| t.id)
            .ok_or_else(|| anyhow::anyhow!("no thread to share with"))?,
    };
    term::share(&home, &id, &block)?;
    println!(
        "sharing this terminal with thread {id}: the agent can read it (terminal_read); typing into it asks you first. `rip share --stop` ends it"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args(v: Value) -> Map {
        v.as_object().unwrap().clone()
    }

    fn world(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let d = std::env::temp_dir().join(format!("rip-term-tools-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("rx")).unwrap();
        fs::write(
            d.join("rx/jobs-1"),
            "S\ta\t1\t0\ts\tblock:own\t\tT\t/w\trx · make\tmake\nE\ta\t2\t0\n",
        )
        .unwrap();
        term::share(&d.join("home"), "T", "block:shared").unwrap();
        (d.join("rx"), d.join("home"))
    }

    #[test]
    fn the_list_names_own_jobs_and_shared_terminals() {
        let (rx, home) = world("list");
        let l = list(&rx, &home, "T");
        assert!(
            l.contains("block:own  your job, exited 0  rx · make"),
            "{l}"
        );
        assert!(l.contains("block:shared  shared by the user"), "{l}");
        assert!(list(&rx, &home, "other").starts_with("(none"));
    }

    #[test]
    fn a_command_without_a_terminal_is_read_from_its_log_and_never_typed_into() {
        let (rx, home) = world("log");
        // One that ran in `rx` itself (no session, no block) and left its output.
        fs::write(
            rx.join("jobs-2"),
            "S\tl1\t1\t0\t\t\t\tT\t/w\trx · ls\tls\nE\tl1\t2\t0\n",
        )
        .unwrap();
        fs::create_dir_all(rx.join("out")).unwrap();
        fs::write(rx.join("out/l1.log"), "a\nb\nc\n").unwrap();
        let l = list(&rx, &home, "T");
        assert!(l.contains("log:l1  your job, exited 0, no terminal"), "{l}");
        assert!(
            !l.contains("\n  your job") && !l.starts_with("  your job"),
            "{l}"
        );
        let r =
            |b: &str, rows: u64| read(&rx, &home, "T", &args(json!({"block": b, "rows": rows})));
        assert_eq!(r("log:l1", 2).unwrap(), "b\nc");
        // Another thread's job, a path and a missing file are errors, not reads.
        assert!(read(&rx, &home, "other", &args(json!({"block": "log:l1"}))).is_err());
        assert!(
            r("log:../l1", 5)
                .unwrap_err()
                .contains("not one of your jobs")
        );
        assert!(r("log:l2", 5).is_err());
        fs::remove_file(rx.join("out/l1.log")).unwrap();
        assert!(r("log:l1", 5).unwrap_err().contains("output is gone"));
        let e = send(
            &rx,
            &home,
            "T",
            &args(json!({"block": "log:l1", "text": "x"})),
            &mut |_| Ok(true),
        )
        .unwrap_err();
        assert!(e.contains("no terminal to type into"), "{e}");
    }

    #[test]
    fn arguments_are_checked_before_anything_reaches_rex() {
        let (rx, home) = world("args");
        let r = |v: Value| read(&rx, &home, "T", &args(v)).unwrap_err();
        assert!(r(json!({})).contains("block is required"));
        // Not known: refused, and `--help` is not taken for a block.
        assert!(r(json!({"block": "block:other"})).contains("not one of your jobs"));
        assert!(r(json!({"block": "--help"})).contains("not one of your jobs"));
        // Whatever fails here fails before the user is asked.
        let asked = std::cell::Cell::new(0);
        let s = |v: Value| {
            send(&rx, &home, "T", &args(v), &mut |_| {
                asked.set(asked.get() + 1);
                Ok(false)
            })
            .unwrap_err()
        };
        assert!(s(json!({"block": "block:own"})).contains("text or keys"));
        assert!(
            s(json!({"block": "block:own", "text": "x".repeat(MAX_TEXT + 1)})).contains("at most")
        );
        assert!(s(json!({"block": "block:own", "keys": ["enter; rm"]})).contains("at most"));
        assert!(s(json!({"block": "block:own", "keys": "enter"})).contains("list of strings"));
        // A block that is neither mine nor shared is refused before the card.
        assert!(s(json!({"block": "block:x", "text": "a"})).contains("not one of your jobs"));
        assert_eq!(asked.get(), 0);
        // A shared one asks once, with what would be typed, and a no stops it before rex.
        let seen = std::cell::RefCell::new(Value::Null);
        let e = send(
            &rx,
            &home,
            "T",
            &args(json!({"block": "block:shared", "text": "a", "keys": ["enter"]})),
            &mut |v| {
                *seen.borrow_mut() = v;
                Ok(false)
            },
        )
        .unwrap_err();
        assert!(e.contains("did not allow"), "{e}");
        assert_eq!(seen.borrow()["text"], "a");
        assert!(
            valid_key("ctrl+c")
                && valid_key("[Slash]")
                && !valid_key("")
                && !valid_key("a b")
                && !valid_key("-h")
        );
    }

    #[test]
    fn every_tool_is_listed_with_a_schema() {
        let names: Vec<_> = tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["terminal_list", "terminal_read", "terminal_send"]);
        assert!(tools().iter().all(|t| t["inputSchema"]["type"] == "object"));
    }
}
