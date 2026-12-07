//! `rip setup`: the guided-setup skill for Claude Code (`contrib/skills/ripperdoc-setup`), compiled
//! into the binary so an installed `rip` (Homebrew, the install script, cargo) can install it without the repository.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use std::path::{Path, PathBuf};

const NAME: &str = "ripperdoc-setup";

/// (path inside the skill directory, its content).
const FILES: [(&str, &str); 2] = [
    (
        "SKILL.md",
        include_str!("../../../contrib/skills/ripperdoc-setup/SKILL.md"),
    ),
    (
        "references/config-keys.md",
        include_str!("../../../contrib/skills/ripperdoc-setup/references/config-keys.md"),
    ),
];

#[derive(Subcommand)]
pub enum SetupCmd {
    /// Install the `ripperdoc-setup` skill into Claude Code: ask Claude "set up ripperdoc" and it
    /// walks you through the configuration, asking before every change. Refuses to overwrite a
    /// copy that differs from this version (edited, or from an older rip) without --force.
    Skill {
        /// The skills directory (default ~/.claude/skills); the skill goes into DIR/ripperdoc-setup.
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Overwrite a copy that differs.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    /// Every file was written (`updated`: some were there before).
    Written { updated: bool },
    /// The copy on disk is already this version.
    Current,
}

/// Writes the skill into `dir/ripperdoc-setup`. Nothing is written when a file would be replaced
/// by different content and `force` is off.
pub fn install(dir: &Path, force: bool) -> Result<Installed> {
    let root = dir.join(NAME);
    let differs: Vec<&str> = FILES
        .iter()
        .filter(|(rel, text)| std::fs::read_to_string(root.join(rel)).is_ok_and(|old| old != *text))
        .map(|(rel, _)| *rel)
        .collect();
    if !differs.is_empty() && !force {
        bail!(
            "{} differs from this rip's version ({}); it is either edited or older: `rip setup skill --force` overwrites it",
            root.display(),
            differs.join(", ")
        );
    }
    let missing = FILES.iter().any(|(rel, _)| !root.join(rel).exists());
    if differs.is_empty() && !missing {
        return Ok(Installed::Current);
    }
    for (rel, text) in FILES {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap_or(&root))
            .with_context(|| format!("creating {}", root.display()))?;
        // Whole file or nothing, like the config: a reader never sees half of it.
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(Installed::Written {
        updated: !differs.is_empty(),
    })
}

const CHECKLIST: &str = "\
ripperdoc setup
  1. rip doctor                 check this install: what works, what to fix
  2. rip setup skill            install the guided-setup skill into ~/.claude/skills
  3. ask Claude Code:           \"set up ripperdoc\"
Later, on your own:
  rip service install --dry-run     run ripd at login
  rip host add NAME ws://...        use another machine's ripd
  rip import t3 --list              bring in T3 Code threads
";

pub fn run(cmd: Option<SetupCmd>) -> Result<()> {
    let Some(SetupCmd::Skill { dir, force }) = cmd else {
        print!("{CHECKLIST}");
        return Ok(());
    };
    let dir = match dir {
        Some(d) => d,
        None => PathBuf::from(
            std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .context("HOME is not set: pass --dir")?,
        )
        .join(".claude/skills"),
    };
    let at = dir.join(NAME);
    match install(&dir, force)? {
        Installed::Current => println!("{} is already up to date", at.display()),
        Installed::Written { updated } => println!(
            "{} {}",
            if updated { "updated" } else { "installed" },
            at.display()
        ),
    }
    println!(
        "Use it: open Claude Code (restart it if it was running) and ask \"set up ripperdoc\"."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rip-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_skill_is_what_claude_code_loads() {
        let (_, skill) = FILES[0];
        let head: Vec<&str> = skill.lines().take(4).collect();
        assert_eq!(head[0], "---");
        assert_eq!(head[1], "name: ripperdoc-setup");
        assert!(head[2].starts_with("description: "), "{head:?}");
        assert!(skill.lines().count() <= 250);
    }

    #[test]
    fn install_writes_every_file_and_then_is_current() {
        let d = tmp("fresh");
        assert_eq!(
            install(&d, false).unwrap(),
            Installed::Written { updated: false }
        );
        for (rel, text) in FILES {
            assert_eq!(
                std::fs::read_to_string(d.join(NAME).join(rel)).unwrap(),
                text
            );
        }
        assert_eq!(install(&d, false).unwrap(), Installed::Current);
    }

    #[test]
    fn a_modified_copy_is_kept_unless_forced() {
        let d = tmp("edited");
        install(&d, false).unwrap();
        let skill = d.join(NAME).join("SKILL.md");
        std::fs::write(&skill, "my own notes\n").unwrap();
        let e = install(&d, false).unwrap_err().to_string();
        assert!(e.contains("SKILL.md") && e.contains("--force"), "{e}");
        assert_eq!(std::fs::read_to_string(&skill).unwrap(), "my own notes\n");
        assert_eq!(
            install(&d, true).unwrap(),
            Installed::Written { updated: true }
        );
        assert_eq!(std::fs::read_to_string(&skill).unwrap(), FILES[0].1);
    }

    #[test]
    fn a_missing_file_is_restored_without_force() {
        let d = tmp("partial");
        install(&d, false).unwrap();
        std::fs::remove_file(d.join(NAME).join("references/config-keys.md")).unwrap();
        assert_eq!(
            install(&d, false).unwrap(),
            Installed::Written { updated: false }
        );
    }
}
