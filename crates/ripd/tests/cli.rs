//! `ripd --help` and `--version` print and exit 0 without starting the daemon or touching the home.

use std::process::Command;

fn run(arg: &str) -> (bool, String, std::path::PathBuf) {
    let home = std::env::temp_dir().join(format!("ripd-cli-{}-{}", std::process::id(), arg.len()));
    let _ = std::fs::remove_dir_all(&home);
    let out = Command::new(env!("CARGO_BIN_EXE_ripd"))
        .arg(arg)
        .env("RIPPERDOC_HOME", &home)
        .env_remove("RIPPERDOC_WS")
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        home,
    )
}

#[test]
fn version_and_help_exit_zero_and_start_nothing() {
    let (ok, out, home) = run("--version");
    assert!(
        ok && out.trim() == concat!("ripd ", env!("CARGO_PKG_VERSION")),
        "{out}"
    );
    assert!(!home.exists(), "--version created the home");
    let (ok, out, home) = run("--help");
    assert!(
        ok && out.contains("usage: ripd [--ws 127.0.0.1:PORT]"),
        "{out}"
    );
    assert!(!home.exists(), "--help created the home");
    // Anything else is still refused, and says where to look.
    let home = std::env::temp_dir().join(format!("ripd-cli-bad-{}", std::process::id()));
    let out = Command::new(env!("CARGO_BIN_EXE_ripd"))
        .arg("--nope")
        .env("RIPPERDOC_HOME", &home)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ripd --help"));
    let _ = std::fs::remove_dir_all(&home);
}
