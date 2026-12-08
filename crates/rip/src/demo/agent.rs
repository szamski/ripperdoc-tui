//! The scripted agent of `rip demo`: a minimal ACP agent (JSON-RPC on stdio, like any other) that
//! plays the next scene of its script for every prompt it gets. The script is an `[agents.NAME]`
//! of a scenario file (`script.rs`).

use super::script::{Scenario, Step};
use crate::conn::Conn;
use anyhow::{Context, Result, bail};
use rip_proto::{Provider, Role, Rpc};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::Duration,
};

/// `RIPPERDOC_DEMO_FAST`: every pause is a fifth. Not none: a thought, a spinner or a turn that
/// lasts no time at all leaves nothing for a frame to show (no `Thought for`, no turn summary).
const FAST: u64 = 5;

/// The model the scripted turns report their usage under.
const MODEL: &str = "grok-4.7-build";

/// What it says once the script has run out.
fn closing() -> Vec<Step> {
    vec![
        Step::Think("Nothing else is scripted for this thread.".into()),
        Step::Say(
            "Noted. That is everything I have prepared for this thread, so I will stop here. \
             Open another thread to see more agents at work.\n"
                .into(),
        ),
    ]
}

/// `rip demo-agent <scenario file> <agent>`: ACP on stdio, in the directory the thread works in.
/// `@auto` (the `grok` shim of an orchestrate scenario) picks the script by the thread's role in
/// ripd: `coordinator`, `worker-<unit>` or `worker`.
pub fn run(file: &str, agent: &str) -> Result<()> {
    let text = fs::read_to_string(file).with_context(|| format!("reading {file}"))?;
    let sc = Scenario::parse(&text)?;
    let name = if agent == "@auto" {
        by_role(&sc)?
    } else {
        agent.to_string()
    };
    let ctx = Ctx {
        file: file.into(),
        rx: rx_for_this_thread(),
    };
    serve(
        &sc.scenes(&name)?,
        &std::env::current_dir()?,
        if std::env::var_os("RIPPERDOC_DEMO_FAST").is_some() {
            FAST
        } else {
            1
        },
        ctx,
        BufReader::new(std::io::stdin()),
        std::io::stdout(),
    );
    Ok(())
}

/// The thread this agent works for: ripd names its `rx` window file after it.
fn my_thread() -> Result<String> {
    let f = std::env::var("RIPPERDOC_RX_WINDOW_FILE").context("not started by ripd")?;
    Path::new(&f)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .context("no thread id")
}

fn by_role(sc: &Scenario) -> Result<String> {
    let me = my_thread()?;
    let t = Conn::open()?
        .threads()?
        .into_iter()
        .find(|t| t.id == me)
        .context("ripd does not know this thread")?;
    let unit = match t.role {
        Role::Coordinator { .. } => return Ok("coordinator".into()),
        Role::Worker { unit, .. } => unit,
        Role::Plain => bail!("`@auto` is for coordinators and workers"),
    };
    let own = format!("worker-{unit}");
    Ok(if sc.agents.contains_key(&own) {
        own
    } else {
        "worker".into()
    })
}

/// `rx` for the commands of this thread: only when the person's Rex window is known to ripd (the
/// session file holds its block) and `rip demo` found `rx` (`RIPPERDOC_DEMO_RX`). Without a
/// client block `rx` would open a Rex session of its own, which a demo must never do.
fn rx_for_this_thread() -> Option<PathBuf> {
    let rx = PathBuf::from(std::env::var_os("RIPPERDOC_DEMO_RX").filter(|v| !v.is_empty())?);
    let file = std::env::var_os("RIPPERDOC_RX_SESSION_FILE")?;
    fs::read_to_string(file)
        .is_ok_and(|s| !s.trim().is_empty())
        .then_some(rx)
}

/// What the player needs to know about its surroundings.
pub struct Ctx {
    /// The scenario file: a child thread's agent reads its script from it too.
    pub file: String,
    /// Run `run` steps through this `rx`; `None`: plainly with `sh`.
    pub rx: Option<PathBuf>,
}

/// The turn ended early: the client cancelled it, or went away.
enum Stop {
    Cancelled,
    Gone,
}

struct Player<'a, W: Write> {
    out: W,
    rx: Receiver<Rpc>,
    cwd: &'a Path,
    /// Every pause is `ms / pace`; 0 drops them (the tests).
    pace: u64,
    ctx: Ctx,
    /// Tool calls so far; their ids.
    calls: u64,
    /// The ACP session updates are sent for: the thread's, or that of the subagent being played.
    session: String,
    /// Subagents so far (their ids).
    subs: u64,
    /// Words said or thought in this turn, and the context the script last reported.
    words: u64,
    used: u64,
}

/// Answers the handshake, and plays `scenes[n]` for the n-th prompt (then the closing). Returns
/// when the client closes its end. `pace`: see `Player`.
fn serve<R: BufRead + Send + 'static, W: Write>(
    scenes: &[Vec<Step>],
    cwd: &Path,
    pace: u64,
    ctx: Ctx,
    input: R,
    out: W,
) {
    // A reader thread, so a `session/cancel` is seen while a scene sleeps.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in input.lines().map_while(Result::ok) {
            if let Ok(m) = serde_json::from_str::<Rpc>(&line)
                && tx.send(m).is_err()
            {
                break;
            }
        }
    });
    let mut p = Player {
        out,
        rx,
        cwd,
        pace,
        ctx,
        calls: 0,
        session: "demo".into(),
        subs: 0,
        words: 0,
        used: 0,
    };
    let closing = closing();
    let mut turn = 0;
    while let Ok(m) = p.rx.recv() {
        let (Some(method), Some(id)) = (m.method.as_deref(), m.id.clone()) else {
            continue; // a notification (`session/cancel` between turns) or a stray response
        };
        let reply = match method {
            "initialize" => Rpc::ok(id, json!({"protocolVersion": 1, "agentCapabilities": {}})),
            "session/new" => Rpc::ok(id, json!({"sessionId": "demo"})),
            "session/prompt" => {
                let scene = scenes.get(turn).unwrap_or(&closing);
                turn += 1;
                p.words = 0;
                let stop = match p.play(scene).and_then(|()| p.usage()) {
                    Ok(()) => "end_turn",
                    Err(Stop::Cancelled) => "cancelled",
                    Err(Stop::Gone) => return,
                };
                Rpc::ok(id, json!({"stopReason": stop}))
            }
            _ => Rpc::err(id, -32601, format!("{method} is not supported")),
        };
        if p.send(&reply).is_err() {
            return;
        }
    }
}

fn text(out: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": out}}])
}

impl<W: Write> Player<'_, W> {
    fn send(&mut self, m: &Rpc) -> Result<(), Stop> {
        let line = serde_json::to_string(m).map_err(|_| Stop::Gone)?;
        writeln!(self.out, "{line}")
            .and_then(|()| self.out.flush())
            .map_err(|_| Stop::Gone)
    }

    fn update(&mut self, u: Value) -> Result<(), Stop> {
        self.send(&Rpc::notification(
            "session/update",
            json!({"sessionId": self.session, "update": u}),
        ))
    }

    /// A subagent, as Grok announces it: spawned, its steps played in its own session (what it
    /// does goes to its block), finished with the tools it called.
    fn subagent(&mut self, desc: &str, steps: &[Step]) -> Result<(), Stop> {
        self.subs += 1;
        let id = format!("sub-{}", self.subs);
        let before = self.calls;
        self.send(&Rpc::notification(
            "_x.ai/session_notification",
            json!({"sessionId": "demo", "update": {"sessionUpdate": "subagent_spawned",
                "subagent_id": id, "child_session_id": id, "description": desc}}),
        ))?;
        let main = std::mem::replace(&mut self.session, id.clone());
        let played = self.play(steps);
        self.session = main;
        played?;
        self.send(&Rpc::notification(
            "_x.ai/session_notification",
            json!({"sessionId": "demo", "update": {"sessionUpdate": "subagent_finished",
                "subagent_id": id, "child_session_id": id, "status": "completed",
                "tool_calls": self.calls - before}}),
        ))
    }

    fn pause(&mut self, ms: u64) -> Result<(), Stop> {
        if self.pace == 0 {
            return Ok(());
        }
        match self.rx.recv_timeout(Duration::from_millis(ms / self.pace)) {
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => Err(Stop::Gone),
            Ok(m) if m.method.as_deref() == Some("session/cancel") => Err(Stop::Cancelled),
            Ok(_) => Ok(()),
        }
    }

    fn stream(&mut self, kind: &str, text: &str, ms_per_word: u64) -> Result<(), Stop> {
        for word in text.split_inclusive(' ') {
            self.words += 1;
            self.update(json!({"sessionUpdate": kind, "content": {"type": "text", "text": word}}))?;
            self.pause(ms_per_word)?;
        }
        Ok(())
    }

    /// A tool call is announced; `end` closes it.
    fn start(&mut self, name: &str, arg: &str) -> Result<String, Stop> {
        let (_, key) = tool_kind(name);
        self.start_with(name, json!({key: arg}))
    }

    fn start_with(&mut self, name: &str, raw: Value) -> Result<String, Stop> {
        self.calls += 1;
        let id = format!("call-{}", self.calls);
        let (kind, _) = tool_kind(name);
        self.update(
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": name,
            "kind": kind, "status": "in_progress", "rawInput": raw}),
        )?;
        Ok(id)
    }

    fn end(&mut self, id: &str, content: Value, failed: bool) -> Result<(), Stop> {
        let status = if failed { "failed" } else { "completed" };
        self.update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status,
            "content": content}),
        )
    }

    /// `Edit` is the only step that changes anything outside the conversation; a file that is not
    /// there (an earlier edit was cancelled) is skipped, the scene goes on.
    fn tool(
        &mut self,
        name: &str,
        arg: &str,
        out: &str,
        edit: Option<(&str, &str)>,
    ) -> Result<(), Stop> {
        // An edit carries its old and new text, as Grok's `search_replace` does: the TUI draws the diff.
        let id = match edit {
            Some((from, to)) => {
                let (_, key) = tool_kind(name);
                self.start_with(
                    name,
                    json!({key: arg, "old_string": from, "new_string": to}),
                )?
            }
            None => self.start(name, arg)?,
        };
        self.pause(1200)?;
        if let Some((from, to)) = edit {
            let file = self.cwd.join(arg);
            let text = if from.is_empty() {
                Some(to.to_string())
            } else {
                fs::read_to_string(&file)
                    .ok()
                    .map(|t| t.replacen(from, to, 1))
            };
            if let Some(text) = text {
                if let Some(dir) = file.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                let _ = fs::write(&file, text);
            }
        }
        self.end(&id, text(out), false)
    }

    /// A command that really runs, through `rx` (a background job in Rex) when there is one.
    fn run_command(&mut self, cmd: &str) -> Result<(), Stop> {
        let id = self.start("Bash", cmd)?;
        let mut c = match &self.ctx.rx {
            Some(rx) => {
                let mut c = Command::new(rx);
                // What `rip rx-hook` does for Claude: the id of the call, so the card finds its job.
                c.arg(cmd).env("RX_CALL", &id);
                c
            }
            None => {
                let mut c = Command::new("sh");
                c.args(["-c", cmd]);
                c
            }
        };
        let o = c
            .current_dir(self.cwd)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string());
        let (out, ok) = match o {
            Ok(o) => (
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                ),
                o.status.success(),
            ),
            Err(e) => (e, false),
        };
        self.end(&id, text(out.trim_end()), !ok)
    }

    /// A call to ripd for this thread (`thread.create`, `orch`): shown as a tool call.
    fn ripd(&mut self, name: &str, shown: &str, method: &str, params: Value) -> Result<(), Stop> {
        let id = self.start(name, shown)?;
        let r = Conn::open().and_then(|mut c| c.call(method, params));
        match r {
            Ok(v) => {
                let out = match (v["thread"].as_str(), v["id"].as_str()) {
                    (Some(t), _) | (None, Some(t)) => format!("thread {}", &t[..t.len().min(8)]),
                    _ => "ok".into(),
                };
                self.end(&id, text(&out), false)
            }
            Err(e) => self.end(&id, text(&format!("{e:#}")), true),
        }
    }

    /// A generated picture under ripd's attachments (where the TUI may read pictures from), as the
    /// result of a `Read`.
    fn image(&mut self, name: &str) -> Result<(), Stop> {
        let id = self.start("Read", name)?;
        self.pause(800)?;
        let dir = rip_proto::home_dir().join("attachments");
        let file = dir.join(Path::new(name).file_name().unwrap_or(name.as_ref()));
        let _ = fs::create_dir_all(&dir);
        // A few bars on a gradient: the same picture every time.
        let img = image::RgbImage::from_fn(640, 320, |x, y| {
            let bar = (x / 100) % 6;
            let top = 260 - (bar * 37 + 40) % 200;
            if x % 100 > 14 && y > top && y < 300 {
                [60 + 30 * bar as u8, 150, 220 - 25 * bar as u8].into()
            } else {
                [20 + (x / 8) as u8 % 40, 24, 48 + (y / 4) as u8 % 50].into()
            }
        });
        let ok = img.save(&file).is_ok();
        let content = json!([{"type": "content", "content": {"type": "image", "path": file,
            "mimeType": "image/png"}}]);
        self.end(&id, content, !ok)
    }

    fn play(&mut self, steps: &[Step]) -> Result<(), Stop> {
        let me = || my_thread().unwrap_or_default();
        for step in steps {
            match step {
                Step::Think(t) => self.stream("agent_thought_chunk", t, 40)?,
                Step::Say(t) => self.stream("agent_message_chunk", t, 55)?,
                Step::Wait(ms) => self.pause(*ms)?,
                Step::Used(n) => {
                    self.used = *n;
                    self.update(
                        json!({"sessionUpdate": "usage_update", "used": n, "size": 200_000}),
                    )?
                }
                Step::Tool { name, arg, out } => self.tool(name, arg, out, None)?,
                Step::Edit { path, from, to } => {
                    self.tool("Edit", path, &format!("Updated {path}"), Some((from, to)))?
                }
                Step::Ask {
                    name,
                    arg,
                    allowed,
                    denied,
                } => {
                    let allow = self.ask(name, arg)?;
                    self.play(if allow { allowed } else { denied })?;
                }
                Step::Run(cmd) => self.run_command(cmd)?,
                Step::Sub { desc, steps } => self.subagent(desc, steps)?,
                Step::Image(name) => self.image(name)?,
                Step::Child { agent, prompt } => {
                    let exe = std::env::current_exe().unwrap_or_default();
                    let provider = Provider::Acp {
                        command: vec![
                            exe.display().to_string(),
                            "demo-agent".into(),
                            self.ctx.file.clone(),
                            agent.clone(),
                        ],
                    };
                    let params = json!({"provider": provider, "cwd": self.cwd, "prompt": prompt,
                        "parent": me()});
                    self.ripd("thread_create", prompt, "thread.create", params)?
                }
                Step::Delegate { unit, goal } => {
                    let brief = [
                        "scope",
                        "context",
                        "acceptance",
                        "verify",
                        "timebox",
                        "forbidden",
                        "report",
                    ]
                    .map(|k| (k, "as the scripted demo goes"));
                    let mut b = json!({"goal": goal});
                    for (k, v) in brief {
                        b[k] = v.into();
                    }
                    let params = json!({"thread": me(), "op": {"op": "delegate", "brief": b,
                        "provider": "grok", "unit": unit, "cwd": self.cwd}});
                    self.ripd("delegate", goal, "orch", params)?
                }
                Step::Orch { op, args } => {
                    let mut call = json!({"op": op});
                    for (k, v) in args.as_object().into_iter().flatten() {
                        call[k] = v.clone();
                    }
                    let params = json!({"thread": me(), "op": call});
                    self.ripd("orch", op, "orch", params)?
                }
            }
        }
        Ok(())
    }

    /// What the turn cost, as Grok reports it when a turn ends (`turn_completed`): ripd turns it
    /// into the thread's usage, the per-turn summary line and `/usage`. About 1.3 tokens a word,
    /// the context the script reported as the prompt (most of it cached), list prices.
    fn usage(&mut self) -> Result<(), Stop> {
        let output = self.words * 13 / 10;
        let input = self.used.max(8_000);
        let cached = input * 7 / 10;
        let usd = (input - cached) as f64 * 3e-6 + cached as f64 * 3e-7 + output as f64 * 1.5e-5;
        let one = json!({"inputTokens": input, "outputTokens": output, "cachedReadTokens": cached,
            "cacheCreationTokens": 0, "costUsdTicks": (usd * 1e10) as u64});
        let mut usage = one.clone();
        usage["modelUsage"] = json!({ MODEL: one });
        self.send(&Rpc::notification(
            "_x.ai/session/update",
            json!({"sessionId": "demo", "update": {"sessionUpdate": "turn_completed", "usage": usage}}),
        ))
    }

    /// `session/request_permission`: true when the client picked an allow option.
    fn ask(&mut self, name: &str, arg: &str) -> Result<bool, Stop> {
        self.calls += 1;
        let (kind, key) = tool_kind(name);
        let id = 10_000 + self.calls;
        self.send(&Rpc::request(
            id,
            "session/request_permission",
            json!({"sessionId": "demo",
                "toolCall": {"toolCallId": format!("call-{}", self.calls), "title": name, "kind": kind, "rawInput": {key: arg}},
                "options": [
                    {"optionId": "allow", "name": "Allow once", "kind": "allow_once"},
                    {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
                    {"optionId": "reject", "name": "Deny", "kind": "reject_once"}]}),
        ))?;
        loop {
            let m = self.rx.recv().map_err(|_| Stop::Gone)?;
            if m.method.as_deref() == Some("session/cancel") {
                return Err(Stop::Cancelled);
            }
            if m.method.is_none() && m.id == Some(json!(id)) {
                let r = m.result.unwrap_or_default();
                return match r["outcome"]["outcome"].as_str() {
                    Some("selected") => Ok(r["outcome"]["optionId"]
                        .as_str()
                        .is_some_and(|o| o != "reject")),
                    _ => Err(Stop::Cancelled),
                };
            }
        }
    }
}

/// The ACP `kind` of a tool and the key its argument goes under in `rawInput` (what ripd's
/// `tool_label` shows next to the name).
fn tool_kind(name: &str) -> (&'static str, &'static str) {
    match name {
        "Bash" => ("execute", "command"),
        "Grep" | "Glob" => ("search", "pattern"),
        "Edit" | "Write" => ("edit", "file_path"),
        "thread_create" | "delegate" | "orch" => ("other", "description"),
        _ => ("read", "file_path"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{script::Scenario, write_project};
    use super::*;
    use std::os::unix::net::UnixStream;

    /// The client side of an agent running on a thread of this test.
    struct Client {
        r: BufReader<UnixStream>,
        w: UnixStream,
        dir: PathBuf,
        id: u64,
        /// What the tool calls of the prompts so far returned (their `content`, as JSON).
        tools: String,
        /// The `usage` of the last `turn_completed` the agent reported.
        usage: Value,
    }

    impl Client {
        fn new(scenario: &str, name: &str) -> Self {
            let text = super::super::script::builtin(scenario).unwrap();
            Self::with(text, name, None)
        }

        /// A scenario text, its commands run through `rx` when there is one.
        fn with(text: &str, name: &str, rx: Option<PathBuf>) -> Self {
            let dir = std::env::temp_dir().join(format!("rip-demo-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            write_project(&dir).unwrap();
            let (a, b) = UnixStream::pair().unwrap();
            let sc = Scenario::parse(text).unwrap();
            let (scenes, cwd) = (sc.scenes("main").unwrap(), dir.clone());
            let out = a.try_clone().unwrap();
            let ctx = Ctx {
                file: String::new(),
                rx,
            };
            std::thread::spawn(move || serve(&scenes, &cwd, 0, ctx, BufReader::new(a), out));
            let mut c = Self {
                r: BufReader::new(b.try_clone().unwrap()),
                w: b,
                dir,
                id: 0,
                tools: String::new(),
                usage: Value::Null,
            };
            c.call("initialize", json!({"protocolVersion": 1}));
            assert_eq!(
                c.call("session/new", json!({"cwd": "/"}))["sessionId"],
                "demo"
            );
            c
        }

        fn write(&mut self, m: &Rpc) {
            writeln!(self.w, "{}", serde_json::to_string(m).unwrap()).unwrap();
        }

        fn read(&mut self) -> Rpc {
            let mut l = String::new();
            assert!(self.r.read_line(&mut l).unwrap() > 0, "agent closed");
            serde_json::from_str(&l).unwrap()
        }

        fn call(&mut self, method: &str, params: Value) -> Value {
            self.id += 1;
            self.write(&Rpc::request(self.id, method, params));
            loop {
                let m = self.read();
                if m.id == Some(json!(self.id)) && m.method.is_none() {
                    return m.result.unwrap();
                }
            }
        }

        /// One prompt: what the agent said, with `decide` picking the option of an approval.
        fn prompt(&mut self, decide: &str) -> (String, Value) {
            self.id += 1;
            let id = self.id;
            self.write(&Rpc::request(
                id,
                "session/prompt",
                json!({"sessionId": "demo", "prompt": []}),
            ));
            let mut said = String::new();
            loop {
                let m = self.read();
                match (m.method.as_deref(), m.id) {
                    (Some("session/update"), None) => {
                        let u = &m.params.unwrap()["update"];
                        if u["sessionUpdate"] == "agent_message_chunk" {
                            said += u["content"]["text"].as_str().unwrap();
                        }
                        if u["sessionUpdate"] == "tool_call_update" {
                            self.tools += &u["content"].to_string();
                        }
                    }
                    (Some("_x.ai/session/update"), None) => {
                        let u = &m.params.unwrap()["update"];
                        if u["sessionUpdate"] == "turn_completed" {
                            self.usage = u["usage"].clone();
                        }
                    }
                    (Some("session/request_permission"), Some(ask)) => {
                        let options = m.params.unwrap()["options"].clone();
                        assert!(
                            options
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|o| o["optionId"] == decide)
                        );
                        self.write(&Rpc::ok(
                            ask,
                            json!({"outcome": {"outcome": "selected", "optionId": decide}}),
                        ));
                    }
                    (None, Some(i)) if i == json!(id) => return (said, m.result.unwrap()),
                    _ => {}
                }
            }
        }

        fn file(&self, path: &str) -> String {
            fs::read_to_string(self.dir.join(path)).unwrap()
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn an_allowed_approval_runs_the_command_and_fixes_the_file() {
        let mut c = Client::new("billing", "allow");
        let (said, done) = c.prompt("allow");
        assert_eq!(done["stopReason"], "end_turn");
        assert!(said.contains("Fixed."), "{said}");
        assert!(c.file("src/routes/billing.js").contains("Math.round"));
    }

    /// What a finished turn used reaches ripd as Grok's `turn_completed` does, so the summary line
    /// under the answer and `/usage` have numbers: tokens from what was said, the context the
    /// script reported as the prompt.
    #[test]
    fn a_finished_turn_reports_its_usage() {
        let mut c = Client::new("tour", "usage");
        let (said, done) = c.prompt("allow");
        assert_eq!(done["stopReason"], "end_turn");
        let m = &c.usage["modelUsage"]["grok-4.7-build"];
        assert_eq!(m["inputTokens"], 26_100, "{}", c.usage);
        let out = m["outputTokens"].as_u64().unwrap();
        // More than the words of the answer alone, as the thinking counts.
        assert!(out as usize > said.split_whitespace().count(), "{out}");
        assert!(
            m["costUsdTicks"].as_u64().unwrap() > 0 && m["cachedReadTokens"].as_u64().unwrap() > 0
        );
    }

    #[test]
    fn a_denied_approval_leaves_the_file_alone_and_each_prompt_plays_the_next_scene() {
        let mut c = Client::new("billing", "deny");
        let (said, done) = c.prompt("reject");
        assert_eq!(done["stopReason"], "end_turn");
        assert!(said.contains("Want me to make that change?"), "{said}");
        assert!(c.file("src/routes/billing.js").contains("Math.floor"));
        // The next prompt is the next scene (it edits the test), the one after it the closing.
        let (said, _) = c.prompt("allow");
        assert!(said.contains("empty invoice"), "{said}");
        assert!(c.file("test/billing.test.js").contains("totals zero"));
        let (said, done) = c.prompt("allow");
        assert_eq!(done["stopReason"], "end_turn");
        assert!(said.contains("everything I have prepared"), "{said}");
    }

    #[test]
    fn a_streaming_scene_really_edits_the_project() {
        let mut c = Client::new("ratelimit", "edit");
        let (said, done) = c.prompt("allow");
        assert_eq!(done["stopReason"], "end_turn");
        assert!(said.contains("Done."), "{said}");
        assert!(
            c.file("src/middleware/rateLimit.js")
                .contains("Retry-After")
        );
        assert!(c.file("src/server.js").contains("rateLimit({"));
    }

    /// The Rex path without Rex: a stand-in `rx` gets the command as its one argument, in the
    /// project, and what it prints is the tool result.
    #[test]
    fn a_run_step_goes_through_rx_when_there_is_one() {
        use std::os::unix::fs::PermissionsExt;
        let text = r#"
            title = "t"
            about = "a"
            [agents.main]
            [[agents.main.scene]]
            [[agents.main.scene.step]]
            run = "echo lint: clean"
            [[person]]
            caption = "c"
        "#;
        let rx = std::env::temp_dir().join(format!("rip-demo-fakerx-{}", std::process::id()));
        fs::write(
            &rx,
            "#!/bin/sh\necho \"rx[$#] $1 @ $(basename \"$PWD\")\"\n",
        )
        .unwrap();
        fs::set_permissions(&rx, fs::Permissions::from_mode(0o755)).unwrap();
        let mut c = Client::with(text, "rx", Some(rx.clone()));
        let (_, done) = c.prompt("allow");
        assert_eq!(done["stopReason"], "end_turn");
        let _ = fs::remove_file(&rx);
        let dir = c.dir.file_name().unwrap().to_str().unwrap().to_string();
        assert!(
            c.tools.contains(&format!("rx[1] echo lint: clean @ {dir}")),
            "{}",
            c.tools
        );
    }

    #[test]
    fn a_subagent_is_announced_plays_its_tools_in_its_own_session_and_is_finished() {
        let text = r#"
            title = "t"
            about = "a"
            [agents.main]
            [[agents.main.scene]]
            [[agents.main.scene.step]]
            subagent = "Count"
            [[agents.main.scene.step.steps]]
            tool = "Grep"
            arg = "x"
            out = "found"
            [[person]]
            caption = "c"
        "#;
        let mut c = Client::with(text, "sub", None);
        c.id += 1;
        let id = c.id;
        c.write(&Rpc::request(
            id,
            "session/prompt",
            json!({"sessionId": "demo", "prompt": []}),
        ));
        let mut seen = vec![];
        loop {
            let m = c.read();
            if m.id == Some(json!(id)) && m.method.is_none() {
                break;
            }
            if let Some(p) = m.params {
                let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
                seen.push(format!(
                    "{} {}",
                    s(&p["sessionId"]),
                    s(&p["update"]["sessionUpdate"])
                ));
            }
        }
        assert_eq!(
            seen[..4],
            [
                "demo subagent_spawned",
                "sub-1 tool_call",
                "sub-1 tool_call_update",
                "demo subagent_finished"
            ]
        );
    }
}
