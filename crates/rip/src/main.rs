use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use rip_proto::{Decision, Event, EventKind, Provider, Rpc, Thread, socket_path};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Client for the ripd agent orchestrator")]
enum Cli {
    /// Run the daemon in the foreground (same as the `ripd` binary).
    Daemon,
    /// Manage threads.
    #[command(subcommand)]
    Thread(ThreadCmd),
    /// Send a message to an idle thread.
    Send { thread: String, text: String },
    /// List threads.
    Ls,
    /// Replay a thread's events from --from (inclusive), then follow live. Ctrl-C to stop.
    Tail {
        thread: String,
        #[arg(long, default_value_t = 0)]
        from: u64,
        /// Print raw event JSON, one per line.
        #[arg(long)]
        json: bool,
    },
    /// Answer a pending approval request.
    Approve {
        thread: String,
        request_id: String,
        decision: Dec,
    },
}

#[derive(Subcommand)]
enum ThreadCmd {
    /// Create a thread; the optional prompt starts the first turn.
    New {
        #[arg(long)]
        provider: Prov,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// claude only: passed to `claude --permission-mode`.
        #[arg(long)]
        permission_mode: Option<String>,
        prompt: Option<String>,
        /// acp only: the agent command, after `--`.
        #[arg(last = true)]
        command: Vec<String>,
    },
}

#[derive(Clone, ValueEnum)]
enum Prov {
    Claude,
    Grok,
    Acp,
}

#[derive(Clone, ValueEnum)]
enum Dec {
    Allow,
    Deny,
}

struct Conn {
    r: BufReader<UnixStream>,
    w: UnixStream,
    next_id: u64,
}

impl Conn {
    fn open() -> Result<Self> {
        let w = UnixStream::connect(socket_path()).with_context(|| {
            format!(
                "cannot reach ripd at {} (start it with `rip daemon`)",
                socket_path().display()
            )
        })?;
        Ok(Self {
            r: BufReader::new(w.try_clone()?),
            w,
            next_id: 1,
        })
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.w,
            "{}",
            serde_json::to_string(&Rpc::request(id, method, params))?
        )?;
        loop {
            let m = self
                .read()?
                .ok_or_else(|| anyhow!("ripd closed the connection"))?;
            if m.id == Some(json!(id)) {
                return match m.error {
                    Some(e) => bail!("{}", e.message),
                    None => Ok(m.result.unwrap_or(Value::Null)),
                };
            }
        }
    }

    fn read(&mut self) -> Result<Option<Rpc>> {
        let mut line = String::new();
        Ok(if self.r.read_line(&mut line)? == 0 {
            None
        } else {
            Some(serde_json::from_str(&line)?)
        })
    }

    /// Accepts any unique id prefix.
    fn resolve(&mut self, prefix: &str) -> Result<String> {
        let threads: Vec<Thread> = serde_json::from_value(self.call("thread.list", json!({}))?)?;
        let mut hits = threads.into_iter().filter(|t| t.id.starts_with(prefix));
        match (hits.next(), hits.next()) {
            (Some(t), None) => Ok(t.id),
            (None, _) => bail!("no thread matches '{prefix}'"),
            _ => bail!("'{prefix}' matches several threads"),
        }
    }
}

fn main() -> Result<()> {
    match Cli::parse() {
        Cli::Daemon => {
            let ripd = std::env::current_exe()?.with_file_name("ripd");
            Err(anyhow!(std::process::Command::new(&ripd).exec()))
                .with_context(|| format!("exec {}", ripd.display()))
        }
        Cli::Thread(ThreadCmd::New {
            provider,
            cwd,
            permission_mode,
            prompt,
            command,
        }) => {
            let provider = match provider {
                Prov::Claude => Provider::Claude { permission_mode },
                Prov::Grok => Provider::Acp {
                    command: ["grok", "agent", "stdio"].map(String::from).to_vec(),
                },
                Prov::Acp => Provider::Acp { command },
            };
            let cwd = cwd.map_or_else(std::env::current_dir, |p| p.canonicalize())?;
            let t = Conn::open()?.call(
                "thread.create",
                json!({"provider": provider, "cwd": cwd, "prompt": prompt}),
            )?;
            println!("{}", t["id"].as_str().unwrap_or_default());
            Ok(())
        }
        Cli::Send { thread, text } => {
            let mut c = Conn::open()?;
            let id = c.resolve(&thread)?;
            c.call("thread.send", json!({"thread": id, "text": text}))?;
            Ok(())
        }
        Cli::Ls => {
            let threads: Vec<Thread> =
                serde_json::from_value(Conn::open()?.call("thread.list", json!({}))?)?;
            for t in threads {
                let provider = match &t.provider {
                    Provider::Claude { .. } => "claude".to_string(),
                    Provider::Acp { command } => format!("acp:{}", command.join(" ")),
                };
                println!(
                    "{}  {:<17} {}  {}",
                    &t.id[..8],
                    serde_json::to_value(t.state)?.as_str().unwrap_or("?"),
                    t.cwd,
                    provider
                );
            }
            Ok(())
        }
        Cli::Tail { thread, from, json } => {
            let mut c = Conn::open()?;
            let id = c.resolve(&thread)?;
            c.call("events.subscribe", json!({"thread": id, "from_seq": from}))?;
            while let Some(m) = c.read()? {
                if m.method.as_deref() == Some("event") {
                    let params = m.params.unwrap_or_default();
                    if json {
                        emit(&format!("{params}\n"));
                    } else {
                        emit(&render(&serde_json::from_value(params)?));
                    }
                }
            }
            Ok(())
        }
        Cli::Approve {
            thread,
            request_id,
            decision,
        } => {
            let mut c = Conn::open()?;
            let id = c.resolve(&thread)?;
            let decision = match decision {
                Dec::Allow => Decision::Allow,
                Dec::Deny => Decision::Deny,
            };
            c.call(
                "approval.respond",
                json!({"thread": id, "request_id": request_id, "decision": decision}),
            )?;
            Ok(())
        }
    }
}

/// Write and flush; a closed pipe (`rip tail | head`) ends the process quietly.
fn emit(s: &str) {
    let mut o = std::io::stdout().lock();
    if o.write_all(s.as_bytes()).and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

fn render(ev: &Event) -> String {
    let p = &ev.payload;
    let s = |k: &str| p[k].as_str().map_or_else(|| p[k].to_string(), String::from);
    let cut = |s: String| {
        if s.chars().count() > 300 {
            format!("{}…", s.chars().take(300).collect::<String>())
        } else {
            s
        }
    };
    match ev.kind {
        EventKind::UserMsg => format!("\n> {}\n", s("text")),
        EventKind::AgentText => s("text"),
        EventKind::ToolCall => format!("\n[tool {}] {}\n", s("name"), cut(p["input"].to_string())),
        EventKind::ToolResult => format!(
            "[{}] {}\n",
            if p["is_error"] == true {
                "tool error"
            } else {
                "tool result"
            },
            cut(p["content"].to_string())
        ),
        EventKind::ApprovalRequest => format!(
            "\n[approval needed, request_id={}] {}\n",
            s("request_id"),
            cut(p["tool_call"].to_string())
        ),
        EventKind::StateChanged => format!("\n[state: {}]\n", s("state")),
        EventKind::Error => format!("\n[error] {}\n", s("message")),
    }
}
