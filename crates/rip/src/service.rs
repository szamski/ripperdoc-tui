//! `rip service`: ripd as a login service of this user, so a machine that is only ever reached
//! over `--ws` (a Mac mini, a VPS) has a daemon without anyone starting it. macOS: a launchd user
//! agent; elsewhere: a systemd `--user` unit. The files are generated from the current ripd binary
//! (the one next to this `rip`) and are plain text a user may read and edit.

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use rip_proto::{home_dir, socket_path};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Command,
};

const LABEL: &str = "dev.ripperdoc.ripd";
const UNIT: &str = "ripd.service";

#[derive(Subcommand)]
pub enum ServiceCmd {
    /// Write the service file and start it now and at every login (restarted when it dies).
    Install {
        /// Also listen for remote clients: ripd's `--ws` (loopback IP:PORT, expose it with
        /// `tailscale serve`).
        #[arg(long, value_name = "ADDR")]
        ws: Option<String>,
        #[command(flatten)]
        dry: Dry,
    },
    /// Stop the service and remove its file.
    Uninstall {
        #[command(flatten)]
        dry: Dry,
    },
    /// Is it installed, loaded, and does ripd answer.
    Status,
}

#[derive(Args)]
pub struct Dry {
    /// Print the file and the commands instead of writing and running anything.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Launchd,
    Systemd,
}

impl Kind {
    pub fn here() -> Self {
        if cfg!(target_os = "macos") {
            Kind::Launchd
        } else {
            Kind::Systemd
        }
    }

    pub fn file(self, user_home: &Path) -> PathBuf {
        match self {
            Kind::Launchd => user_home.join(format!("Library/LaunchAgents/{LABEL}.plist")),
            Kind::Systemd => user_home.join(format!(".config/systemd/user/{UNIT}")),
        }
    }
}

/// What ripd needs from the unit: where it is, where its data lives, the `--ws` address, and the
/// PATH its agents are found in (a login service gets a bare one, and `claude` / `grok` are not
/// in it).
pub struct Spec<'a> {
    pub ripd: &'a Path,
    pub home: &'a Path,
    pub ws: Option<&'a str>,
    pub path: &'a str,
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn launchd_plist(s: &Spec) -> String {
    let log = xml(&s.home.join("ripd.log").to_string_lossy());
    let args = std::iter::once(s.ripd.to_string_lossy().into_owned())
        .chain(
            s.ws.iter()
                .flat_map(|a| ["--ws".to_string(), a.to_string()]),
        )
        .map(|a| format!("    <string>{}</string>\n", xml(&a)))
        .collect::<String>();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>RIPPERDOC_HOME</key>
    <string>{home}</string>
    <key>PATH</key>
    <string>{path}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        home = xml(&s.home.to_string_lossy()),
        path = xml(s.path),
    )
}

/// A systemd word: quoted, with the characters it expands (`%` specifiers, `$` variables) doubled.
fn sd(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$")
    )
}

pub fn systemd_unit(s: &Spec) -> String {
    let mut exec = sd(&s.ripd.to_string_lossy());
    if let Some(ws) = s.ws {
        exec.push_str(&format!(" --ws {}", sd(ws)));
    }
    format!(
        "[Unit]\nDescription=ripperdoc daemon (ripd)\n\n[Service]\nExecStart={exec}\n\
         Environment={home}\nEnvironment={path}\nRestart=always\nRestartSec=3\n\
         StandardOutput=append:{log}\nStandardError=append:{log}\n\n\
         [Install]\nWantedBy=default.target\n",
        home = sd(&format!("RIPPERDOC_HOME={}", s.home.display())),
        path = sd(&format!("PATH={}", s.path)),
        log = s
            .home
            .join("ripd.log")
            .display()
            .to_string()
            .replace('%', "%%"),
    )
}

fn render(kind: Kind, s: &Spec) -> String {
    match kind {
        Kind::Launchd => launchd_plist(s),
        Kind::Systemd => systemd_unit(s),
    }
}

/// ripd rejects anything but loopback; say so before a service that cannot start is installed.
fn check_ws(ws: &str) -> Result<()> {
    let a: SocketAddr = ws
        .parse()
        .with_context(|| format!("--ws expects IP:PORT, got '{ws}'"))?;
    if !a.ip().is_loopback() {
        bail!(
            "--ws must be a loopback address, got {a}; expose it with `tailscale serve` (see docs/hosts.md)"
        );
    }
    Ok(())
}

/// The `ripd` next to this `rip`: a service must name one binary, not search PATH at login.
fn ripd_binary() -> Result<PathBuf> {
    let p = std::env::current_exe()?.with_file_name("ripd");
    if !p.exists() {
        bail!(
            "no ripd next to {} (install both: `brew install szamski/tap/ripperdoc`, the install script, or `cargo install --path crates/ripd --path crates/rip`)",
            p.display()
        );
    }
    Ok(stable(p, &std::env::var_os("PATH").unwrap_or_default()))
}

/// `ripd` under the first absolute `path` directory that holds this very file, else `ripd` itself.
/// Linux reports the versioned file behind Homebrew's `bin/ripd` symlink as the running binary, and
/// that file is gone after an upgrade; the symlink is not.
fn stable(ripd: PathBuf, path: &std::ffi::OsStr) -> PathBuf {
    let Ok(real) = ripd.canonicalize() else {
        return ripd;
    };
    std::env::split_paths(path)
        .map(|d| d.join("ripd"))
        .find(|c| c.is_absolute() && c.canonicalize().is_ok_and(|r| r == real))
        .unwrap_or(ripd)
}

fn user_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME is not set"))
}

fn uid() -> u32 {
    // SAFETY: getuid never fails and has no arguments.
    unsafe { libc::getuid() }
}

/// The commands that load and unload the file, as (program, args).
fn load_cmds(kind: Kind, file: &Path) -> Vec<Vec<String>> {
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    match kind {
        Kind::Launchd => vec![vec![
            "launchctl".into(),
            "bootstrap".into(),
            format!("gui/{}", uid()),
            file.display().to_string(),
        ]],
        Kind::Systemd => vec![
            s(&["systemctl", "--user", "daemon-reload"]),
            s(&["systemctl", "--user", "enable", "--now", UNIT]),
        ],
    }
}

fn unload_cmds(kind: Kind) -> Vec<Vec<String>> {
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    match kind {
        Kind::Launchd => vec![vec![
            "launchctl".into(),
            "bootout".into(),
            format!("gui/{}/{LABEL}", uid()),
        ]],
        Kind::Systemd => vec![s(&["systemctl", "--user", "disable", "--now", UNIT])],
    }
}

fn exec(cmd: &[String], must: bool) -> Result<()> {
    let out = Command::new(&cmd[0]).args(&cmd[1..]).output();
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) if must => bail!(
            "{}: {}",
            cmd.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) if must => Err(e).with_context(|| cmd.join(" ")),
        _ => Ok(()),
    }
}

pub fn run(cmd: ServiceCmd) -> Result<()> {
    let kind = Kind::here();
    let file = kind.file(&user_home()?);
    match cmd {
        ServiceCmd::Install { ws, dry } => {
            if let Some(ws) = &ws {
                check_ws(ws)?;
            }
            let (ripd, home) = (ripd_binary()?, home_dir());
            let path = std::env::var("PATH").unwrap_or_default();
            let text = render(
                kind,
                &Spec {
                    ripd: &ripd,
                    home: &home,
                    ws: ws.as_deref(),
                    path: &path,
                },
            );
            if dry.dry_run {
                eprintln!("# would write {}", file.display());
                print!("{text}");
                for c in load_cmds(kind, &file) {
                    eprintln!("# would run: {}", c.join(" "));
                }
                return Ok(());
            }
            std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
            std::fs::write(&file, text)?;
            // A reinstall replaces the loaded one.
            for c in unload_cmds(kind) {
                exec(&c, false)?;
            }
            for c in load_cmds(kind, &file) {
                exec(&c, true)?;
            }
            println!(
                "installed {} (ripd {}, home {})",
                file.display(),
                ripd.display(),
                home.display()
            );
            println!(
                "the PATH of this shell is baked in, so the service finds `claude` and `grok`; reinstall after moving them"
            );
            if let Some(ws) = &ws {
                println!(
                    "websocket on ws://{ws}; the token is `rip token`; expose it with `tailscale serve`"
                );
            }
            if kind == Kind::Systemd {
                println!("so it runs without a login session: loginctl enable-linger $USER");
            }
            println!(
                "a ripd already running from a terminal holds the lock: stop it, the service retries on its own"
            );
        }
        ServiceCmd::Uninstall { dry } => {
            if dry.dry_run {
                for c in unload_cmds(kind) {
                    eprintln!("# would run: {}", c.join(" "));
                }
                eprintln!("# would remove {}", file.display());
                return Ok(());
            }
            for c in unload_cmds(kind) {
                exec(&c, false)?;
            }
            match std::fs::remove_file(&file) {
                Ok(()) => println!("removed {}", file.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!("not installed ({} does not exist)", file.display())
                }
                Err(e) => return Err(e).with_context(|| file.display().to_string()),
            }
        }
        ServiceCmd::Status => {
            if !file.exists() {
                println!("not installed ({} does not exist)", file.display());
                return Ok(());
            }
            let loaded = match kind {
                Kind::Launchd => Command::new("launchctl")
                    .args(["print", &format!("gui/{}/{LABEL}", uid())])
                    .output(),
                Kind::Systemd => Command::new("systemctl")
                    .args(["--user", "is-active", UNIT])
                    .output(),
            }
            .is_ok_and(|o| o.status.success());
            let up = std::os::unix::net::UnixStream::connect(socket_path()).is_ok();
            println!(
                "installed {}\nloaded: {}\nripd answers on {}: {}",
                file.display(),
                if loaded { "yes" } else { "no" },
                socket_path().display(),
                if up { "yes" } else { "no" }
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec<'a>(ws: Option<&'a str>) -> Spec<'a> {
        Spec {
            ripd: Path::new("/opt/rip d/ripd"),
            home: Path::new("/home/u/.local/share/ripperdoc"),
            ws,
            path: "/usr/bin:/home/u/.local/bin",
        }
    }

    #[test]
    fn the_launchd_agent_keeps_ripd_alive_with_its_home_path_and_log() {
        let p = launchd_plist(&spec(Some("127.0.0.1:7878")));
        for want in [
            "<string>dev.ripperdoc.ripd</string>",
            "<string>/opt/rip d/ripd</string>\n    <string>--ws</string>\n    <string>127.0.0.1:7878</string>",
            "<key>RIPPERDOC_HOME</key>\n    <string>/home/u/.local/share/ripperdoc</string>",
            "<key>PATH</key>\n    <string>/usr/bin:/home/u/.local/bin</string>",
            "<key>RunAtLoad</key>\n  <true/>",
            "<key>KeepAlive</key>\n  <true/>",
            "<key>StandardErrorPath</key>\n  <string>/home/u/.local/share/ripperdoc/ripd.log</string>",
        ] {
            assert!(p.contains(want), "missing {want:?} in\n{p}");
        }
        assert!(!launchd_plist(&spec(None)).contains("--ws"));
    }

    #[test]
    fn the_plist_escapes_what_xml_would_read_as_markup() {
        let s = Spec {
            ripd: Path::new("/a&b/<ripd>"),
            home: Path::new("/h"),
            ws: None,
            path: "/x:/y&z",
        };
        let p = launchd_plist(&s);
        assert!(
            p.contains("/a&amp;b/&lt;ripd&gt;") && p.contains("/y&amp;z"),
            "{p}"
        );
    }

    #[test]
    fn the_systemd_unit_restarts_always_and_quotes_its_words() {
        let u = systemd_unit(&spec(Some("127.0.0.1:7878")));
        for want in [
            "ExecStart=\"/opt/rip d/ripd\" --ws \"127.0.0.1:7878\"\n",
            "Environment=\"RIPPERDOC_HOME=/home/u/.local/share/ripperdoc\"\n",
            "Environment=\"PATH=/usr/bin:/home/u/.local/bin\"\n",
            "Restart=always\n",
            "StandardOutput=append:/home/u/.local/share/ripperdoc/ripd.log\n",
            "WantedBy=default.target",
        ] {
            assert!(u.contains(want), "missing {want:?} in\n{u}");
        }
        // Specifiers and variables are not expanded behind the user's back.
        let s = Spec {
            ripd: Path::new("/x/100%/ripd"),
            home: Path::new("/h"),
            ws: None,
            path: "/a:$HOME",
        };
        let u = systemd_unit(&s);
        assert!(
            u.contains("\"/x/100%%/ripd\"") && u.contains("PATH=/a:$$HOME"),
            "{u}"
        );
    }

    #[test]
    fn files_live_where_the_service_manager_looks() {
        let h = Path::new("/Users/me");
        assert_eq!(
            Kind::Launchd.file(h),
            Path::new("/Users/me/Library/LaunchAgents/dev.ripperdoc.ripd.plist")
        );
        assert_eq!(
            Kind::Systemd.file(h),
            Path::new("/Users/me/.config/systemd/user/ripd.service")
        );
    }

    #[test]
    fn the_commands_load_and_unload_without_touching_anything_else() {
        let f = Path::new("/p/x.plist");
        let up = load_cmds(Kind::Launchd, f);
        assert_eq!(up.len(), 1);
        assert_eq!(up[0][..2], ["launchctl", "bootstrap"]);
        assert_eq!(up[0][3], "/p/x.plist");
        assert!(unload_cmds(Kind::Launchd)[0][2].ends_with("/dev.ripperdoc.ripd"));
        let sd = load_cmds(Kind::Systemd, f);
        assert_eq!(
            sd[1],
            ["systemctl", "--user", "enable", "--now", "ripd.service"]
        );
    }

    #[test]
    fn the_unit_names_the_package_manager_symlink_not_the_versioned_file() {
        let d = std::env::temp_dir().join(format!("rip-stable-{}", std::process::id()));
        let (cellar, bin) = (d.join("Cellar/ripperdoc/1.0/bin"), d.join("bin"));
        std::fs::create_dir_all(&cellar).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let real = cellar.join("ripd");
        std::fs::write(&real, "").unwrap();
        std::os::unix::fs::symlink(&real, bin.join("ripd")).unwrap();
        let path = std::env::join_paths(["/nonexistent".into(), bin.clone()]).unwrap();
        assert_eq!(stable(real.clone(), &path), bin.join("ripd"));
        // Not on PATH (or only as a relative entry): the file itself.
        assert_eq!(stable(real.clone(), "/nonexistent".as_ref()), real);
        assert_eq!(stable(real.clone(), "bin".as_ref()), real);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn ws_must_be_loopback_ip_and_port() {
        assert!(check_ws("127.0.0.1:7878").is_ok());
        assert!(check_ws("[::1]:7878").is_ok());
        assert!(check_ws("0.0.0.0:7878").is_err());
        assert!(check_ws("example.com:1").is_err());
        assert!(check_ws("7878").is_err());
    }
}
