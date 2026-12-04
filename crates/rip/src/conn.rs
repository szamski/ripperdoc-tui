//! Blocking JSON-RPC connection to ripd. Opening one starts the daemon if it is not running.

use anyhow::{Context, Result, anyhow, bail};
use rip_proto::{Provider, Rpc, Thread, home_dir, socket_path};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// An error answer from ripd; the code tells `rip orch` which exit code it maps to.
#[derive(Debug)]
pub struct RpcFail {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcFail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcFail {}

pub fn grok() -> Provider {
    Provider::Acp {
        command: ["grok", "agent", "stdio"].map(String::from).to_vec(),
    }
}

/// Like tmux starting its server: detached, output to `ripd.log` in the ripperdoc home.
fn start_daemon() -> Result<()> {
    let home = home_dir();
    fs::create_dir_all(&home)?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("ripd.log"))?;
    let sibling = std::env::current_exe()?.with_file_name("ripd");
    let ripd = if sibling.exists() {
        sibling
    } else {
        "ripd".into()
    };
    // ponytail: own process group shields it from terminal Ctrl-C; a real setsid needs libc.
    Command::new(&ripd)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {}", ripd.display()))?;
    Ok(())
}

fn connect() -> Result<UnixStream> {
    let sock = socket_path();
    if let Ok(s) = UnixStream::connect(&sock) {
        return Ok(s);
    }
    start_daemon()?;
    let t = Instant::now();
    loop {
        match UnixStream::connect(&sock) {
            Ok(s) => return Ok(s),
            Err(e) if t.elapsed() > Duration::from_secs(5) => {
                bail!(
                    "started ripd but cannot reach {}: {e} (see ripd.log)",
                    sock.display()
                )
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

pub struct Conn {
    r: BufReader<UnixStream>,
    w: UnixStream,
    next_id: u64,
}

impl Conn {
    pub fn open() -> Result<Self> {
        Self::on(connect()?)
    }

    /// Connect to a socket that must already be served (no daemon autostart).
    pub fn open_at(sock: &Path) -> Result<Self> {
        let w = UnixStream::connect(sock)
            .with_context(|| format!("connecting to {}", sock.display()))?;
        Self::on(w)
    }

    fn on(w: UnixStream) -> Result<Self> {
        Ok(Self {
            r: BufReader::new(w.try_clone()?),
            w,
            next_id: 1,
        })
    }

    /// A handle that can `shutdown()` this connection from another thread, unblocking `read`.
    pub fn closer(&self) -> Result<UnixStream> {
        Ok(self.w.try_clone()?)
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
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
                    Some(e) => Err(RpcFail {
                        code: e.code,
                        message: e.message,
                    }
                    .into()),
                    None => Ok(m.result.unwrap_or(Value::Null)),
                };
            }
        }
    }

    pub fn read(&mut self) -> Result<Option<Rpc>> {
        let mut line = String::new();
        Ok(if self.r.read_line(&mut line)? == 0 {
            None
        } else {
            Some(serde_json::from_str(&line)?)
        })
    }

    pub fn threads(&mut self) -> Result<Vec<Thread>> {
        Ok(serde_json::from_value(
            self.call("thread.list", json!({}))?,
        )?)
    }

    /// Accepts any unique id prefix.
    pub fn resolve(&mut self, prefix: &str) -> Result<String> {
        let mut hits = self
            .threads()?
            .into_iter()
            .filter(|t| t.id.starts_with(prefix));
        match (hits.next(), hits.next()) {
            (Some(t), None) => Ok(t.id),
            (None, _) => bail!("no thread matches '{prefix}'"),
            _ => bail!("'{prefix}' matches several threads"),
        }
    }
}
