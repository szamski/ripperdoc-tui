//! `rip demo`: the real TUI on a scripted conversation, for screen recordings.
//!
//! Nothing here touches the TUI or ripd. `rip demo` starts a ripd of its own in a throwaway
//! ripperdoc home and gives it three threads whose agent is `rip demo-agent <scenario>`: a
//! minimal ACP agent (JSON-RPC on stdio, like any other) that plays the next scripted scene for
//! every prompt it gets. The scripts are plain data below.

use crate::conn::Conn;
use anyhow::{Context, Result};
use rip_proto::{Provider, Rpc, State};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

// ---- scripts ----------------------------------------------------------------------------------

enum Step {
    /// Streamed word by word, as the agent's thinking or its answer.
    Think(&'static str),
    Say(&'static str),
    /// Pause, in milliseconds.
    Wait(u64),
    /// Tokens in the agent's context (the meter of the thread).
    Used(u64),
    /// A tool call: its name (`Bash`, `Read`, `Grep` ...), the argument shown next to it, its output.
    Tool(&'static str, &'static str, &'static str),
    /// A tool call that really changes a file of the project: `from` replaced by `to`, or the
    /// file created with `to` when `from` is empty. The turn's diff then shows it.
    Edit {
        path: &'static str,
        from: &'static str,
        to: &'static str,
    },
    /// A tool call that waits for the person's decision, then plays one of the two continuations.
    Ask {
        name: &'static str,
        arg: &'static str,
        allowed: &'static [Step],
        denied: &'static [Step],
    },
}
use Step::*;

type Scene = &'static [Step];

/// The scenes of a thread: the first runs on its first prompt, the next on the next prompt the
/// person types, and so on.
fn script(name: &str) -> Option<&'static [Scene]> {
    Some(match name {
        "ratelimit" => RATELIMIT,
        "billing" => BILLING,
        "review" => REVIEW,
        _ => return None,
    })
}

/// What it says once the script has run out.
const CLOSING: Scene = &[
    Think("Nothing else is scripted for this thread."),
    Say(
        "Noted. That is everything I have prepared for this thread, so I will stop here. Open \
         another thread to see more agents at work.\n",
    ),
];

/// A long answer that streams with tool calls and edits.
static RATELIMIT: &[Scene] = &[
    &[
        Think(
            "The API has no throttling at all, so one noisy client can starve everybody else. \
             Before I pick a place for a limiter I want to see how the server mounts its routes.",
        ),
        Tool(
            "Grep",
            "app.use",
            "src/server.js:6:app.use(express.json());\nsrc/server.js:7:app.use(\"/users\", users);\nsrc/server.js:8:app.use(\"/billing\", billing);",
        ),
        Tool("Read", "src/server.js", "Read 11 lines"),
        Tool("Read", "package.json", "Read 14 lines"),
        Used(21_400),
        Say(
            "Two routers sit behind `express.json()`, so a single limiter mounted right after the \
             body parser covers every route. I will write a small fixed-window limiter keyed by \
             client IP, so there is no new dependency to review.\n\n",
        ),
        Wait(1200),
        Edit {
            path: "src/middleware/rateLimit.js",
            from: "",
            to: "// Fixed-window rate limiter keyed by client IP.
export function rateLimit({ windowMs, max }) {
  const hits = new Map();

  return (req, res, next) => {
    const now = Date.now();
    const entry = hits.get(req.ip);

    if (!entry || now >= entry.resetAt) {
      hits.set(req.ip, { count: 1, resetAt: now + windowMs });
      return next();
    }

    if (++entry.count > max) {
      res.set(\"Retry-After\", String(Math.ceil((entry.resetAt - now) / 1000)));
      return res.status(429).json({ error: \"rate limit exceeded\" });
    }
    next();
  };
}
",
        },
        Edit {
            path: "src/server.js",
            from: "import { billing } from \"./routes/billing.js\";",
            to: "import { billing } from \"./routes/billing.js\";\nimport { rateLimit } from \"./middleware/rateLimit.js\";",
        },
        Edit {
            path: "src/server.js",
            from: "app.use(express.json());",
            to: "app.use(express.json());\napp.use(rateLimit({ windowMs: 60_000, max: 100 }));",
        },
        Used(34_800),
        Wait(1500),
        Say(
            "Now a test for what matters: requests under the limit pass, the next one gets a \
             `429` with `Retry-After`.\n\n",
        ),
        Edit {
            path: "test/rateLimit.test.js",
            from: "",
            to: "import test from \"node:test\";
import assert from \"node:assert/strict\";
import { rateLimit } from \"../src/middleware/rateLimit.js\";

function call(limiter, ip = \"10.0.0.1\") {
  const res = {
    headers: {},
    set(k, v) { this.headers[k] = v; },
    status(code) { this.code = code; return this; },
    json() {},
  };
  let passed = false;
  limiter({ ip }, res, () => (passed = true));
  return { passed, res };
}

test(\"lets requests under the limit through\", () => {
  const limiter = rateLimit({ windowMs: 1000, max: 2 });
  assert.ok(call(limiter).passed);
  assert.ok(call(limiter).passed);
});

test(\"answers 429 with Retry-After once the limit is hit\", () => {
  const limiter = rateLimit({ windowMs: 1000, max: 1 });
  call(limiter);
  const { passed, res } = call(limiter);
  assert.equal(passed, false);
  assert.equal(res.code, 429);
  assert.ok(res.headers[\"Retry-After\"]);
});
",
        },
        Tool(
            "Bash",
            "node --test test/rateLimit.test.js",
            "✔ lets requests under the limit through\n✔ answers 429 with Retry-After once the limit is hit\nℹ tests 2\nℹ pass 2\nℹ fail 0",
        ),
        Used(41_900),
        Wait(1500),
        Tool(
            "Bash",
            "git diff --stat",
            " src/middleware/rateLimit.js | 20 ++++++++++++++++++++\n src/server.js | 3 ++-\n test/rateLimit.test.js | 31 +++++++++++++++++++++++++++++++\n 3 files changed, 53 insertions(+), 1 deletion(-)",
        ),
        Wait(1000),
        Say(
            "Done. Every route now sits behind a limit of 100 requests per minute per IP:\n\n\
             - `src/middleware/rateLimit.js`: the limiter, answers `429` with `Retry-After`\n\
             - `src/server.js`: mounted right after `express.json()`\n\
             - `test/rateLimit.test.js`: under the limit and over it\n\n\
             The counters live in memory, so with several instances behind a load balancer each \
             one counts on its own. A shared store such as Redis would be the next step.\n",
        ),
    ],
    &[
        Think(
            "A hardcoded limit is awkward to tune per environment. An environment variable that \
             defaults to the current value keeps today's behaviour.",
        ),
        Edit {
            path: "src/server.js",
            from: "app.use(rateLimit({ windowMs: 60_000, max: 100 }));",
            to: "app.use(\n  rateLimit({\n    windowMs: 60_000,\n    max: Number(process.env.RATE_LIMIT_MAX ?? 100),\n  }),\n);",
        },
        Say(
            "The limit now comes from `RATE_LIMIT_MAX` and still defaults to 100 per minute, so \
             nothing changes until you set it.\n",
        ),
    ],
];

/// Stops at an approval request.
static BILLING: &[Scene] = &[
    &[
        Think(
            "The failing test is about rounding in the invoice total. I will read the test first, \
             then the function it exercises.",
        ),
        Tool("Read", "test/billing.test.js", "Read 6 lines"),
        Tool("Read", "src/routes/billing.js", "Read 13 lines"),
        Used(17_300),
        Say(
            "The test expects `6.14` for one 4.99 item with 23% VAT, and `invoiceTotal` rounds \
             with `Math.floor`. I want to run the suite to confirm that is the actual failure \
             before I touch anything.\n\n",
        ),
        Ask {
            name: "Bash",
            arg: "npm test",
            allowed: &[
                Tool(
                    "Bash",
                    "npm test",
                    "✖ adds VAT and rounds to the nearest cent\n  AssertionError: 6.13 !== 6.14\nℹ tests 1\nℹ pass 0\nℹ fail 1",
                ),
                Used(24_100),
                Say(
                    "Confirmed: 4.99 × 1.23 = 6.1377, and flooring gives 6.13. The total should \
                     round to the nearest cent.\n\n",
                ),
                Edit {
                    path: "src/routes/billing.js",
                    from: "Math.floor(net * (1 + TAX_RATE) * 100) / 100",
                    to: "Math.round(net * (1 + TAX_RATE) * 100) / 100",
                },
                Tool(
                    "Bash",
                    "npm test",
                    "✔ adds VAT and rounds to the nearest cent\nℹ tests 1\nℹ pass 1\nℹ fail 0",
                ),
                Used(29_600),
                Say("Fixed. `invoiceTotal` now uses `Math.round`, and the billing test passes.\n"),
            ],
            denied: &[Say(
                "Understood, I will not run anything. Reading the code is enough to be fairly \
                 sure: `invoiceTotal` uses `Math.floor`, so 4.99 with VAT comes out as 6.13 \
                 instead of 6.14.\n\nSwitching it to `Math.round` should fix the test. Want me \
                 to make that change?\n",
            )],
        },
    ],
    &[
        Think(
            "An empty invoice should total 0. `reduce` starts from 0, but nothing pins that \
             down yet.",
        ),
        Edit {
            path: "test/billing.test.js",
            from: "test(\"adds VAT",
            to: "test(\"an invoice without items totals zero\", () => {\n  assert.equal(invoiceTotal([]), 0);\n});\n\ntest(\"adds VAT",
        },
        Tool(
            "Bash",
            "node --test test/billing.test.js",
            "✔ an invoice without items totals zero\nℹ tests 2\nℹ pass 2\nℹ fail 0",
        ),
        Say("Added a test for the empty invoice; it passes with the current code.\n"),
    ],
];

/// Short, and over before the TUI opens.
static REVIEW: &[Scene] = &[
    &[
        Think("A look at what the last commit brought in, then at the code that is exposed."),
        Tool(
            "Bash",
            "git show --stat --format=%s HEAD",
            "Initial commit\n\n README.md | 3 +++\n package.json | 14 ++++++++++++++\n src/routes/billing.js | 13 +++++++++++++\n src/routes/users.js | 15 +++++++++++++++\n src/server.js | 10 ++++++++++\n test/billing.test.js | 6 ++++++\n 6 files changed, 61 insertions(+)",
        ),
        Tool("Read", "src/routes/users.js", "Read 15 lines"),
        Used(14_200),
        Say(
            "Two things in `src/routes/users.js` I would fix before the release:\n\n\
             1. **`POST /users` stores the request body as it is.** A client can set any field, \
             `admin: true` included. Pick the fields you accept and answer `400` when `email` is \
             missing.\n\
             2. **IDs come from `db.size + 1`.** They collide as soon as a user is deleted. A \
             counter or `crypto.randomUUID()` avoids that.\n\n\
             `billing.js` has the rounding bug the failing test already points at. `server.js` \
             is fine; it has no rate limiting yet, but that is a separate change.\n",
        ),
    ],
    &[
        Think("The first point is the one that can be abused, so I will fix that one."),
        Edit {
            path: "src/routes/users.js",
            from: "  const id = String(db.size + 1);\n  db.set(id, { id, ...req.body });",
            to: "  const { email, name } = req.body;\n  if (!email) return res.status(400).json({ error: \"email is required\" });\n  const id = String(db.size + 1);\n  db.set(id, { id, email, name });",
        },
        Say(
            "`POST /users` now keeps only `email` and `name`, and answers `400` without an \
             email. I left the ID scheme alone; say the word and I will switch to \
             `crypto.randomUUID()`.\n",
        ),
    ],
];

// ---- the agent --------------------------------------------------------------------------------

/// `rip demo-agent <scenario>`: ACP on stdio, in the directory the thread works in.
pub fn agent(scenario: &str) -> Result<()> {
    let scenes = script(scenario).with_context(|| format!("unknown demo scenario '{scenario}'"))?;
    let fast = std::env::var_os("RIPPERDOC_DEMO_FAST").is_some();
    serve(
        scenes,
        &std::env::current_dir()?,
        fast,
        BufReader::new(std::io::stdin()),
        std::io::stdout(),
    );
    Ok(())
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
    fast: bool,
    /// Tool calls so far; their ids.
    calls: u64,
}

/// Answers the handshake, and plays `scenes[n]` for the n-th prompt (then `CLOSING`). Returns when
/// the client closes its end. `fast` drops every pause.
fn serve<R: BufRead + Send + 'static, W: Write>(
    scenes: &[Scene],
    cwd: &Path,
    fast: bool,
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
        fast,
        calls: 0,
    };
    let mut turn = 0;
    while let Ok(m) = p.rx.recv() {
        let (Some(method), Some(id)) = (m.method.as_deref(), m.id.clone()) else {
            continue; // a notification (`session/cancel` between turns) or a stray response
        };
        let reply = match method {
            "initialize" => Rpc::ok(id, json!({"protocolVersion": 1, "agentCapabilities": {}})),
            "session/new" => Rpc::ok(id, json!({"sessionId": "demo"})),
            "session/prompt" => {
                let scene = scenes.get(turn).copied().unwrap_or(CLOSING);
                turn += 1;
                let stop = match p.play(scene) {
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
            json!({"sessionId": "demo", "update": u}),
        ))
    }

    fn pause(&mut self, ms: u64) -> Result<(), Stop> {
        if self.fast {
            return Ok(());
        }
        match self.rx.recv_timeout(Duration::from_millis(ms)) {
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => Err(Stop::Gone),
            Ok(m) if m.method.as_deref() == Some("session/cancel") => Err(Stop::Cancelled),
            Ok(_) => Ok(()),
        }
    }

    fn stream(&mut self, kind: &str, text: &str, ms_per_word: u64) -> Result<(), Stop> {
        for word in text.split_inclusive(' ') {
            self.update(json!({"sessionUpdate": kind, "content": {"type": "text", "text": word}}))?;
            self.pause(ms_per_word)?;
        }
        Ok(())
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
        self.calls += 1;
        let id = format!("call-{}", self.calls);
        let (kind, key) = tool_kind(name);
        self.update(
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": name,
            "kind": kind, "status": "in_progress", "rawInput": {key: arg}}),
        )?;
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
        self.update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": out}}]}),
        )
    }

    fn play(&mut self, steps: &[Step]) -> Result<(), Stop> {
        for step in steps {
            match step {
                Think(t) => self.stream("agent_thought_chunk", t, 40)?,
                Say(t) => self.stream("agent_message_chunk", t, 55)?,
                Wait(ms) => self.pause(*ms)?,
                Used(n) => self
                    .update(json!({"sessionUpdate": "usage_update", "used": n, "size": 200_000}))?,
                Tool(name, arg, out) => self.tool(name, arg, out, None)?,
                Edit { path, from, to } => {
                    self.tool("Edit", path, &format!("Updated {path}"), Some((from, to)))?
                }
                Ask {
                    name,
                    arg,
                    allowed,
                    denied,
                } => {
                    let allow = self.ask(name, arg)?;
                    self.play(if allow { allowed } else { denied })?;
                }
            }
        }
        Ok(())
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
        _ => ("read", "file_path"),
    }
}

// ---- `rip demo` -------------------------------------------------------------------------------

const PROJECT: [(&str, &str); 6] = [
    (
        "README.md",
        "# acme-api\n\nPublic REST API for Acme: users and billing.\n",
    ),
    (
        "package.json",
        "{\n  \"name\": \"acme-api\",\n  \"version\": \"2.4.0\",\n  \"private\": true,\n  \"type\": \"module\",\n  \"scripts\": {\n    \"start\": \"node src/server.js\",\n    \"test\": \"node --test\"\n  },\n  \"dependencies\": {\n    \"express\": \"^4.21.0\"\n  }\n}\n",
    ),
    (
        "src/server.js",
        "import express from \"express\";\nimport { users } from \"./routes/users.js\";\nimport { billing } from \"./routes/billing.js\";\n\nconst app = express();\napp.use(express.json());\napp.use(\"/users\", users);\napp.use(\"/billing\", billing);\n\napp.listen(process.env.PORT ?? 3000);\n",
    ),
    (
        "src/routes/users.js",
        "import { Router } from \"express\";\n\nexport const users = Router();\nconst db = new Map();\n\nusers.post(\"/\", (req, res) => {\n  const id = String(db.size + 1);\n  db.set(id, { id, ...req.body });\n  res.status(201).json(db.get(id));\n});\n\nusers.get(\"/:id\", (req, res) => {\n  const user = db.get(req.params.id);\n  if (!user) return res.sendStatus(404);\n  res.json(user);\n});\n",
    ),
    (
        "src/routes/billing.js",
        "import { Router } from \"express\";\n\nconst TAX_RATE = 0.23;\n\nexport function invoiceTotal(items) {\n  const net = items.reduce((sum, i) => sum + i.price * i.qty, 0);\n  return Math.floor(net * (1 + TAX_RATE) * 100) / 100;\n}\n\nexport const billing = Router();\nbilling.post(\"/invoice\", (req, res) => {\n  res.json({ total: invoiceTotal(req.body.items) });\n});\n",
    ),
    (
        "test/billing.test.js",
        "import test from \"node:test\";\nimport assert from \"node:assert/strict\";\nimport { invoiceTotal } from \"../src/routes/billing.js\";\n\ntest(\"adds VAT and rounds to the nearest cent\", () => {\n  assert.equal(invoiceTotal([{ price: 4.99, qty: 1 }]), 6.14);\n});\n",
    ),
];

/// The threads, oldest first so the one that streams ends up on top: its first prompt (which is
/// also its title, `auto_title` being off) and its script.
const THREADS: [(&str, &str); 3] = [
    ("Review the code before we release", "review"),
    ("Fix the failing billing test", "billing"),
    ("Add rate limiting to the public API", "ratelimit"),
];

/// A small git repository to be the threads' directory.
fn write_project(dir: &Path) -> Result<()> {
    for (path, text) in PROJECT {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap_or(dir))?;
        fs::write(file, text)?;
    }
    let git = |args: &[&str]| -> Result<()> {
        let ok = Command::new("git")
            .args(["-c", "user.name=Acme Dev", "-c", "user.email=dev@acme.test"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .context("running git")?
            .status
            .success();
        anyhow::ensure!(ok, "git {} failed", args.join(" "));
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["add", "-A"])?;
    git(&["commit", "-q", "-m", "Initial commit"])
}

/// Everything before the TUI: the home, the project, ripd (started by the client's autostart,
/// which finds the home through `RIPPERDOC_HOME`) and the threads.
fn prepare(root: &Path) -> Result<()> {
    let (home, project) = (root.join("home"), root.join("acme-api"));
    fs::create_dir_all(&home)?;
    // No `claude` call to title the threads: the first prompt is the title.
    fs::write(home.join("config"), "auto_title=off\n")?;
    fs::create_dir_all(&project)?;
    write_project(&project)?;
    // SAFETY: still single-threaded here (`main` has started none), and ripd and the TUI read
    // these after.
    unsafe {
        std::env::set_var("RIPPERDOC_HOME", &home);
        // The scripted agents stay up for the whole recording, and the demo's threads are no
        // reason for a desktop notification or a window in the person's Rex.
        std::env::set_var("RIPPERDOC_IDLE_SECS", "86400");
        std::env::set_var("RIPPERDOC_NO_NOTIFY", "1");
        std::env::remove_var("REX_BLOCK");
    }
    let exe = std::env::current_exe()?.display().to_string();
    let cwd = project.canonicalize()?;
    // The TUI shows (and starts new threads in) the directory it runs in: the sample project, not
    // the repository the person typed `rip demo` in.
    std::env::set_current_dir(&cwd)?;
    let mut c = Conn::open()?;
    for (i, (prompt, scenario)) in THREADS.into_iter().enumerate() {
        let provider = Provider::Acp {
            command: vec![exe.clone(), "demo-agent".into(), scenario.into()],
        };
        let t = c.call(
            "thread.create",
            json!({"provider": provider, "cwd": cwd, "prompt": prompt}),
        )?;
        // The first thread is the short one: let it finish before the others start, so the list
        // opens with one done, one streaming and one waiting for approval.
        if i == 0 {
            let id = t["id"].as_str().unwrap_or_default();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(30)
                && !c
                    .threads()?
                    .iter()
                    .any(|t| t.id == id && t.state == State::Idle)
            {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Ok(())
}

/// Stop the ripd of the demo home (its pid is in the lock file it holds) and remove the home.
fn cleanup(root: &Path) {
    let pid = fs::read_to_string(root.join("home/ripd.lock"))
        .ok()
        .and_then(|s| s.trim().parse::<libc::pid_t>().ok())
        .filter(|p| *p > 1);
    if let Some(pid) = pid {
        // SAFETY: plain syscalls on the pid ripd wrote for itself in a home this process made.
        // ripd is a child of ours (the autostart), so waitpid is what tells it is gone.
        unsafe {
            let gone = || match libc::waitpid(pid, &mut 0, libc::WNOHANG) {
                0 => false,
                -1 => libc::kill(pid, 0) != 0,
                _ => true,
            };
            libc::kill(pid, libc::SIGTERM);
            for _ in 0..100 {
                if gone() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !gone() {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut 0, 0);
            }
        }
    }
    let _ = fs::remove_dir_all(root);
}

pub fn run() -> Result<()> {
    // Short, because the home holds a unix socket (104 bytes at most on macOS).
    let root = PathBuf::from(format!("/tmp/rip-demo-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    eprintln!("preparing the demo ...");
    // ponytail: a SIGTERM/SIGHUP on `rip` ends it inside `tui::run` (exit), so then ripd and
    // the directory stay; `rm -rf /tmp/rip-demo-*` and kill that ripd is the cleanup.
    let res = prepare(&root).and_then(|()| crate::tui::run(None));
    cleanup(&root);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    /// The client side of an agent running on a thread of this test.
    struct Client {
        r: BufReader<UnixStream>,
        w: UnixStream,
        dir: PathBuf,
        id: u64,
    }

    impl Client {
        fn new(scenario: &str, name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rip-demo-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            write_project(&dir).unwrap();
            let (a, b) = UnixStream::pair().unwrap();
            let (scenes, cwd) = (script(scenario).unwrap(), dir.clone());
            let out = a.try_clone().unwrap();
            std::thread::spawn(move || serve(scenes, &cwd, true, BufReader::new(a), out));
            let mut c = Self {
                r: BufReader::new(b.try_clone().unwrap()),
                w: b,
                dir,
                id: 0,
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

    #[test]
    fn every_thread_has_a_script() {
        for (_, scenario) in THREADS {
            assert!(
                script(scenario).is_some_and(|s| !s.is_empty()),
                "{scenario}"
            );
        }
    }
}
