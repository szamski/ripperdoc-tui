//! `rip reload` and the MCP `reload` tool: build the binaries that run, install them over the
//! running ones, then ask ripd to restart in place once its turns are done. The build happens in
//! the client, so ripd never needs a toolchain, and a failed build restarts nothing.

use crate::conn::Conn;
use anyhow::{Context, Result, anyhow, bail};
use rip_proto::DaemonState;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

/// The ripperdoc checkout containing `dir`: `RIPPERDOC_REPO` if set, else the nearest parent that
/// holds the `ripd` and `rip` crates. `None` when there is none.
pub fn find_repo(dir: &Path) -> Result<Option<PathBuf>> {
    if let Some(r) = std::env::var_os("RIPPERDOC_REPO").filter(|r| !r.is_empty()) {
        let r = PathBuf::from(r);
        return if is_repo(&r) {
            Ok(Some(r))
        } else {
            bail!(
                "RIPPERDOC_REPO {} has no crates/ripd and crates/rip",
                r.display()
            )
        };
    }
    Ok(dir.ancestors().find(|d| is_repo(d)).map(Path::to_path_buf))
}

fn is_repo(d: &Path) -> bool {
    ["ripd", "rip"].iter().all(|c| {
        std::fs::read_to_string(d.join("crates").join(c).join("Cargo.toml"))
            .is_ok_and(|t| t.contains(&format!("name = \"{c}\"")))
    })
}

/// Whether to build, as `--build` / `--no-build` (or the MCP argument) say; unset means "when we
/// are in the repo".
pub fn plan(build: Option<bool>, dir: &Path) -> Result<Option<PathBuf>> {
    match (build, find_repo(dir)?) {
        (Some(false), _) | (None, None) => Ok(None),
        (_, Some(repo)) => Ok(Some(repo)),
        (Some(true), None) => bail!(
            "not inside the ripperdoc repository ({}); cd into it or set RIPPERDOC_REPO",
            dir.display()
        ),
    }
}

/// The directory above `bin/` of the running `rip`: installing there replaces the binaries in use.
/// `reload` is the development loop of a `cargo install`ed (or install-script) ripperdoc; it never
/// writes into a Homebrew Cellar, which brew owns.
fn install_root() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if exe
        .canonicalize()
        .is_ok_and(|r| r.components().any(|c| c.as_os_str() == "Cellar"))
    {
        bail!(
            "{} is installed by Homebrew; reload rebuilds a `cargo install`ed ripperdoc. Use `brew upgrade ripperdoc` there, or `cargo install --locked --path crates/rip && cargo install --locked --path crates/ripd` from a checkout and run that rip",
            exe.display()
        );
    }
    let bin = exe
        .parent()
        .filter(|b| b.file_name().is_some_and(|n| n == "bin"));
    bin.and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            anyhow!(
                "{} is not in a bin/ directory, so there is nothing to install over",
                exe.display()
            )
        })
}

/// `cargo install` of ripd, then rip. `capture` keeps cargo's output (MCP: stdout is the protocol)
/// and puts its tail in the error.
pub fn build(repo: &Path, capture: bool) -> Result<()> {
    let root = install_root()?;
    for krate in ["crates/ripd", "crates/rip"] {
        let mut cmd = Command::new("cargo");
        cmd.args(["install", "--locked", "--force", "--path", krate, "--root"])
            .arg(&root)
            .current_dir(repo)
            .stdin(Stdio::null());
        if !capture {
            let st = cmd.status().context("running cargo")?;
            if !st.success() {
                bail!("cargo install {krate} failed ({st}); nothing was restarted");
            }
            continue;
        }
        let out = cmd.output().context("running cargo")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let lines: Vec<&str> = err.lines().collect();
            let tail = lines[lines.len().saturating_sub(40)..].join("\n");
            bail!(
                "cargo install {krate} failed ({}); nothing was restarted\n{tail}",
                out.status
            );
        }
    }
    Ok(())
}

/// `daemon.reload`; returns the `boot` of the daemon asked, to tell the new one from it.
pub fn request(conn: &mut Conn, timeout: Option<u64>, force: bool) -> Result<(DaemonState, i64)> {
    let v = conn.call(
        "daemon.reload",
        json!({"timeout_secs": timeout, "force": force}),
    )?;
    Ok((state(&v), v["boot"].as_i64().unwrap_or(0)))
}

fn state(v: &Value) -> DaemonState {
    DaemonState {
        draining: v["draining"].as_bool().unwrap_or(false),
        active_turns: v["active_turns"].as_u64().unwrap_or(0),
        error: v["error"].as_str().map(String::from),
    }
}

/// Wait until the daemon that had `boot` is replaced (its successor answers with another boot) or
/// reports that it gave up. Reconnects through the gap of the exec; `progress` hears the number of
/// turns still awaited.
pub fn wait(boot: i64, mut progress: impl FnMut(u64)) -> Result<()> {
    let mut seen = u64::MAX;
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let Ok(v) = Conn::attach().and_then(|mut c| c.call("daemon.status", json!({}))) else {
            continue;
        };
        let st = state(&v);
        if v["boot"].as_i64() != Some(boot) {
            return Ok(());
        }
        if let Some(e) = st.error.filter(|_| !st.draining) {
            bail!("{e}");
        }
        if st.active_turns != seen {
            seen = st.active_turns;
            progress(seen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_is_the_nearest_parent_with_both_crates() {
        let d = std::env::temp_dir().join(format!("rip-repo-{}", std::process::id()));
        for c in ["ripd", "rip"] {
            std::fs::create_dir_all(d.join("crates").join(c)).unwrap();
            std::fs::write(
                d.join("crates").join(c).join("Cargo.toml"),
                format!("[package]\nname = \"{c}\"\n"),
            )
            .unwrap();
        }
        let sub = d.join("crates/rip/src");
        std::fs::create_dir_all(&sub).unwrap();
        // Not touching the process environment: RIPPERDOC_REPO is only read when set.
        if std::env::var_os("RIPPERDOC_REPO").is_none() {
            assert_eq!(find_repo(&sub).unwrap(), Some(d.clone()));
            assert_eq!(find_repo(&std::env::temp_dir()).unwrap(), None);
            assert_eq!(plan(None, &std::env::temp_dir()).unwrap(), None);
            assert_eq!(plan(Some(false), &sub).unwrap(), None);
            assert!(plan(Some(true), &std::env::temp_dir()).is_err());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
