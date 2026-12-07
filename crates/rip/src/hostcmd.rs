//! `rip host`: the machines whose ripd this one can reach (`$RIPPERDOC_HOME/hosts`), and the
//! merged thread list over all of them (`rip ls --all-hosts`).

use crate::conn::{self, Conn, Target, TokenRejected};
use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;
use rip_proto::{
    Thread, home_dir,
    hosts::{self, Host},
};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};

#[derive(Subcommand)]
pub enum HostCmd {
    /// Save a host: the ripd of another machine, reached over WebSocket (`ripd --ws` behind
    /// `tailscale serve`). Takes the token from --token / RIPPERDOC_TOKEN or --token-file, connects
    /// once to check it and says ok or offline; a rejected token is not saved, an offline host is.
    /// Adding an existing name replaces it. Then: `rip --host NAME ls`, `rip ls --all-hosts`.
    Add {
        /// Lowercase letters, digits and `-`; `local` (this machine) is taken.
        name: String,
        /// ws://host[:port] or wss://host[:port]
        url: String,
        /// File holding the token (`-` reads stdin); keeps it out of the process list.
        #[arg(long, value_name = "FILE")]
        token_file: Option<PathBuf>,
    },
    /// This machine and every saved host: online or offline, and the version of its ripd.
    Ls,
    /// Forget a saved host (nothing on that machine changes).
    Rm { name: String },
}

/// The version `daemon.status` reports (`None` from a ripd that predates it).
fn version(c: &mut Conn) -> Result<Option<String>> {
    let v = c.call("daemon.status", json!({}))?;
    Ok(v["version"].as_str().map(String::from))
}

fn token_from(token: Option<&str>, file: Option<&PathBuf>) -> Result<String> {
    match (token.filter(|t| !t.is_empty()), file) {
        (Some(_), Some(_)) => {
            bail!("give the token once: --token (or RIPPERDOC_TOKEN) or --token-file")
        }
        (Some(t), None) => Ok(t.into()),
        (None, Some(f)) => {
            let mut s = String::new();
            if f.as_os_str() == "-" {
                std::io::stdin().read_to_string(&mut s)?;
            } else {
                s = std::fs::read_to_string(f)
                    .with_context(|| format!("reading {}", f.display()))?;
            }
            Ok(s.trim().into())
        }
        (None, None) => bail!(
            "the host's token is needed: --token-file FILE, or RIPPERDOC_TOKEN (`rip token` on that machine prints it)"
        ),
    }
}

pub fn run(cmd: HostCmd, token: Option<&str>) -> Result<()> {
    let home = home_dir();
    match cmd {
        HostCmd::Add {
            name,
            url,
            token_file,
        } => {
            let host = Host::new(&name, &url, &token_from(token, token_file.as_ref())?)
                .map_err(|e| anyhow!(e))?;
            let probe = Target::from_host(&host)
                .and_then(|t| Conn::attach_to(&t))
                .and_then(|mut c| version(&mut c));
            if let Err(e) = &probe
                && e.downcast_ref::<TokenRejected>().is_some()
            {
                bail!("not saved: {e:#}");
            }
            let replaced = hosts::add(&home, host).map_err(|e| anyhow!(e))?;
            let verb = if replaced { "updated" } else { "saved" };
            match probe {
                Ok(v) => println!(
                    "ok       {name}  {verb}  ripd {}",
                    v.as_deref().unwrap_or("(version unknown)")
                ),
                Err(e) => println!("offline  {name}  {verb} anyway: {e:#}"),
            }
        }
        HostCmd::Ls => {
            let saved = hosts::load(&home).map_err(|e| anyhow!(e))?;
            let targets = conn::targets_of(&saved)?;
            let out = conn::on_each(&targets, false, version);
            for ((t, r), url) in out.iter().zip(
                [String::new()]
                    .into_iter()
                    .chain(saved.iter().map(|h| h.url.clone())),
            ) {
                let (state, v) = match r {
                    Ok(v) => (
                        "online".to_string(),
                        v.clone().unwrap_or_else(|| "?".into()),
                    ),
                    Err(e) => (format!("offline ({e:#})"), "-".into()),
                };
                println!("{:<12} {:<9} {:<28} {}", t.label(), v, url, state);
            }
        }
        HostCmd::Rm { name } => {
            if !hosts::remove(&home, &name).map_err(|e| anyhow!(e))? {
                bail!("no saved host '{name}' (see `rip host ls`)");
            }
        }
    }
    Ok(())
}

/// `rip ls --all-hosts`: the threads of this machine and every saved host as one list, newest
/// first, with the host in the first column. A host that does not answer is a line saying so (and a
/// note on stderr with `--json`, whose stdout stays an array of threads, each with a `host`).
pub fn ls_all(json: bool, archived: bool) -> Result<()> {
    let mut rows: Vec<(String, Thread)> = Vec::new();
    let mut offline: Vec<(String, String)> = Vec::new();
    for (t, r) in conn::threads_everywhere()? {
        match r {
            Ok(list) => rows.extend(
                list.into_iter()
                    .filter(|x| archived || x.archived_at.is_none())
                    .map(|x| (t.label(), x)),
            ),
            Err(e) => offline.push((t.label(), format!("{e:#}"))),
        }
    }
    rows.sort_by_key(|(_, t)| std::cmp::Reverse(t.updated_at));
    if json {
        let out: Vec<Value> = rows
            .iter()
            .map(|(h, t)| {
                let mut row = crate::ls_json_row(t);
                row["host"] = json!(h);
                row
            })
            .collect();
        for (h, why) in &offline {
            eprintln!("host {h}: offline ({why})");
        }
        println!("{}", serde_json::to_string(&out)?);
        return Ok(());
    }
    let w = rows
        .iter()
        .map(|(h, _)| h.len())
        .chain(offline.iter().map(|(h, _)| h.len()))
        .max()
        .unwrap_or(0);
    for (h, t) in &rows {
        println!("{h:<w$}  {}", crate::ls_line(t)?);
    }
    for (h, why) in &offline {
        println!("{h:<w$}  offline  ({why})");
    }
    Ok(())
}
