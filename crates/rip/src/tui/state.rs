//! What the TUI keeps outside its process: the config file (default permission mode), the stamp
//! of its own binary, and the view it saves to exec a newer `rip` without losing the prompt.

use rip_proto::home_dir;
use serde_json::{Value, json};
use std::{
    io,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// `shift+tab` walks this ring.
pub const MODES: [&str; 5] = ["default", "acceptEdits", "auto", "plan", "full-access"];

pub fn next_mode(cur: &str) -> &'static str {
    let i = MODES.iter().position(|m| *m == cur);
    MODES[i.map_or(0, |i| (i + 1) % MODES.len())]
}

/// `key=value` of the config file (`#` comments).
fn read_key(home: &Path, key: &str) -> Option<String> {
    rip_proto::config_value(home, key)
}

/// Sets `key`, keeping every other line of the file.
pub fn write_key(home: &Path, key: &str, value: &str) -> io::Result<()> {
    rip_proto::write_config(home, key, value)
}

/// The marker of the one-time first-run hint on Home.
const WELCOMED: &str = "welcomed";

/// Has the first-run hint been seen (dismissed, or the TUI quit once)?
pub fn welcomed(home: &Path) -> bool {
    home.join(WELCOMED).exists()
}

pub fn set_welcomed(home: &Path) -> io::Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::write(home.join(WELCOMED), "")
}

/// The mode of new threads until the config says otherwise (`permission_mode`). Grok has no `auto`:
/// a grok thread asks about everything unless the mode is full-access (`App::mode`).
pub const DEFAULT_MODE: &str = rip_proto::DEFAULT_MODE;

pub fn read_mode(home: &Path) -> Option<String> {
    read_key(home, "permission_mode").filter(|m| MODES.contains(&m.as_str()))
}

/// The mode a new thread starts in: the saved one, else [`DEFAULT_MODE`].
pub fn new_thread_mode(home: &Path) -> String {
    read_mode(home).unwrap_or_else(|| DEFAULT_MODE.into())
}

pub fn write_mode(home: &Path, mode: &str) -> io::Result<()> {
    write_key(home, "permission_mode", mode)
}

/// Mouse capture (wheel and touch scrolling); on unless the config says `mouse=off`.
pub fn read_mouse(home: &Path) -> bool {
    read_key(home, "mouse").is_none_or(|v| v != "off")
}

pub fn write_mouse(home: &Path, on: bool) -> io::Result<()> {
    write_key(home, "mouse", if on { "on" } else { "off" })
}

/// Tool groups and subagent blocks shown in full; collapsed unless the config says `tools=open`.
pub fn read_tools(home: &Path) -> bool {
    read_key(home, "tools").is_some_and(|v| v == "open")
}

pub fn write_tools(home: &Path, open: bool) -> io::Result<()> {
    write_key(home, "tools", if open { "open" } else { "collapsed" })
}

/// The `model` of the user's own claude settings (read only): what a new Claude thread starts
/// with. `None` when there is none, and the CLI picks.
pub fn claude_default_model() -> Option<String> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".claude/settings.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    v["model"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(String::from)
}

/// Where clipboard images wait to be sent.
pub fn attachments_dir(home: &Path) -> PathBuf {
    home.join("attachments")
}

/// Identity of the running executable's file: a new build replaces it (new inode, time or size).
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct Stamp {
    mtime: Option<SystemTime>,
    ino: u64,
    len: u64,
}

impl Stamp {
    pub fn now() -> Option<Self> {
        let m = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
        Some(Self {
            mtime: m.modified().ok(),
            ino: m.ino(),
            len: m.len(),
        })
    }

    /// The file at our path is not the one this process was started from. A missing file (the
    /// moment between remove and copy) is not a change.
    pub fn changed(&self) -> bool {
        Self::now().is_some_and(|n| n != *self)
    }
}

/// The part of the view that survives an exec: the open thread (`None` = Home), the unsent text
/// and chips, the home menu row and the provider choice.
#[derive(Debug, PartialEq)]
pub struct View {
    pub thread: Option<String>,
    pub input: String,
    pub attached: Vec<PathBuf>,
    pub menu: usize,
    pub claude: bool,
}

impl View {
    fn to_json(&self) -> Value {
        json!({"thread": self.thread, "input": self.input, "attached": self.attached,
               "menu": self.menu, "claude": self.claude})
    }

    fn from_json(v: &Value) -> Self {
        Self {
            thread: v["thread"].as_str().map(String::from),
            input: v["input"].as_str().unwrap_or_default().into(),
            attached: v["attached"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(PathBuf::from))
                .collect(),
            menu: v["menu"].as_u64().unwrap_or(0) as usize,
            claude: v["claude"].as_bool().unwrap_or(true),
        }
    }
}

/// One file per TUI process: the exec keeps the pid, so the new image finds exactly its own.
fn view_path() -> PathBuf {
    home_dir().join(format!("tui-state-{}.json", std::process::id()))
}

pub fn save_view(v: &View) -> io::Result<()> {
    std::fs::create_dir_all(home_dir())?;
    let tmp = view_path().with_extension("tmp");
    std::fs::write(&tmp, v.to_json().to_string())?;
    std::fs::rename(tmp, view_path())
}

/// The view saved before the exec that started this process; the file is removed.
pub fn take_view() -> Option<View> {
    let text = std::fs::read_to_string(view_path()).ok()?;
    let _ = std::fs::remove_file(view_path());
    Some(View::from_json(&serde_json::from_str(&text).ok()?))
}

/// Become the `rip` on disk, same arguments and environment. Returns only on failure.
pub fn exec_self() -> io::Error {
    match std::env::current_exe() {
        Ok(exe) => {
            let mut cmd = std::process::Command::new(exe);
            cmd.args(std::env::args_os().skip(1));
            crate::resume::keep_for_exec(&mut cmd).exec()
        }
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_cycle_through_the_five() {
        assert_eq!(next_mode("default"), "acceptEdits");
        assert_eq!(next_mode("acceptEdits"), "auto");
        assert_eq!(next_mode("auto"), "plan");
        assert_eq!(next_mode("plan"), "full-access");
        assert_eq!(next_mode("full-access"), "default");
        assert_eq!(next_mode("bypassPermissions"), "default");
    }

    #[test]
    fn a_new_thread_starts_in_auto_unless_the_config_says_otherwise() {
        let home = std::env::temp_dir().join(format!("rip-mode-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert!(MODES.contains(&DEFAULT_MODE));
        assert_eq!(new_thread_mode(&home), "auto");
        for (cfg, want) in [
            ("permission_mode=default\n", "default"),
            ("permission_mode=plan\n", "plan"),
            ("permission_mode=nonsense\n", "auto"),
        ] {
            std::fs::write(home.join("config"), cfg).unwrap();
            assert_eq!(new_thread_mode(&home), want, "{cfg}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn view_survives_json() {
        let v = View {
            thread: Some("t-1".into()),
            input: "half a\nmessage ".into(),
            attached: vec!["/tmp/a b.png".into()],
            menu: 2,
            claude: false,
        };
        assert_eq!(View::from_json(&v.to_json()), v);
    }
}
