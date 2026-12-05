//! `rip archive`, `rip unarchive` and `rip rm`: what ripd's `thread.archive`, `thread.unarchive`
//! and `thread.delete` do, for a thread named by id or unique prefix.

use crate::conn::Conn;
use anyhow::{Result, anyhow, bail};
use serde_json::json;
use std::io::{BufRead, IsTerminal, Write};

pub fn archive(thread: &str, on: bool) -> Result<()> {
    let mut c = Conn::open()?;
    let id = c.resolve(thread)?;
    c.call(
        if on {
            "thread.archive"
        } else {
            "thread.unarchive"
        },
        json!({"thread": id}),
    )?;
    println!("{id}  {}", if on { "archived" } else { "unarchived" });
    Ok(())
}

/// Delete after a yes (`--yes` skips the question; without a terminal it is required).
pub fn rm(thread: &str, yes: bool, force: bool) -> Result<()> {
    let mut c = Conn::open()?;
    let id = c.resolve(thread)?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("refusing to delete {id} without a terminal to ask on; pass --yes");
        }
        let title = c
            .threads()?
            .iter()
            .find(|t| t.id == id)
            .map(|t| {
                crate::ls_json_row(t)["title"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .unwrap_or_default();
        eprint!("delete thread {id} \"{title}\" and its history? [y/N] ");
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("{id}  kept");
            return Ok(());
        }
    }
    let d = c
        .call("thread.delete", json!({"thread": id, "force": force}))
        .map_err(|e| match e.downcast_ref::<crate::conn::RpcFail>() {
            Some(f) if f.code == rip_proto::CODE_NEEDS_FORCE => {
                anyhow!(
                    "{}; nothing deleted. Pass --force to delete them",
                    f.message
                )
            }
            _ => e,
        })?;
    println!(
        "{id}  deleted (worktree: {}, branch: {})",
        d["worktree"].as_str().unwrap_or("none"),
        d["branch"].as_str().unwrap_or("none")
    );
    Ok(())
}
