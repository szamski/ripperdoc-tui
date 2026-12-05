//! The snapshots' hidden git repository does not pick up what the user's own git configuration
//! does to their repositories: hooks (a global `core.hooksPath`), `init.templateDir`, end-of-line
//! conversion. One test: it sets `GIT_CONFIG_GLOBAL` for this whole process (which ripd inherits).

mod common;
use common::*;
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, process::Command};

#[test]
fn the_users_global_git_config_does_not_reach_the_snapshot_repository() {
    let root = dir("hostile");
    let home = root.join("home");
    let hooks = root.join("hooks");
    let template = root.join("template");
    let log = root.join("hooks.log");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::create_dir_all(template.join("hooks")).unwrap();
    // Every hook says where it ran.
    let script = format!("#!/bin/sh\necho \"$PWD $GIT_DIR\" >> {}\n", log.display());
    for dir in [&hooks, &template.join("hooks")] {
        for name in [
            "post-checkout",
            "reference-transaction",
            "post-index-change",
        ] {
            let p = dir.join(name);
            std::fs::write(&p, &script).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let config = root.join("gitconfig");
    std::fs::write(
        &config,
        format!(
            "[core]\n\tautocrlf = true\n\thooksPath = {}\n[init]\n\ttemplateDir = {}\n",
            hooks.display(),
            template.display()
        ),
    )
    .unwrap();
    // SAFETY: the only test of this file, and nothing runs yet that reads the environment.
    unsafe { std::env::set_var("GIT_CONFIG_GLOBAL", &config) };

    // The control: this configuration does make git run those hooks in a repository named so.
    let ctl = root.join("snapshots/ctl");
    std::fs::create_dir_all(&ctl).unwrap();
    for args in [
        &["init", "-q", "--bare"][..],
        &["update-ref", "refs/x", "HEAD"][..],
    ] {
        Command::new("git")
            .arg("--git-dir")
            .arg(&ctl)
            .args(args)
            .output()
            .unwrap();
    }
    let ran = |needle: &str| {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains(needle))
            .count()
    };
    assert!(ran("snapshots/ctl") > 0, "the hooks do not run at all");

    let _d = start(&home);
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    // Bytes that autocrlf = true would turn into CRLF on the way out.
    std::fs::write(proj.join("lf.txt"), "a\nb\n").unwrap();
    let t = create(&home, &proj);
    turn(&home, &t, "rm:lf.txt");
    until("the snapshot after the turn", || {
        call(&home, "snapshots.list", json!({"thread": t}))[0]["after"]
            .is_string()
            .then_some(())
    });
    let r = call(&home, "snapshots.restore", json!({"thread": t, "turn": 1}));
    assert_eq!(r["restored"], true, "{r}");
    assert_eq!(std::fs::read(proj.join("lf.txt")).unwrap(), b"a\nb\n");

    // No hook ran in ripd's repository (not on snapshot, ref update or checkout), and none was copied into it.
    assert_eq!(ran(&format!("{}/snapshots/proj", home.display())), 0);
    assert_eq!(ran(&home.display().to_string()), 0);
    let repo = std::fs::read_dir(home.join("snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(!repo.path().join("hooks").exists());
}
