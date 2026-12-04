//! Several clients that find no ripd all start one at the same moment: exactly one survives and
//! every client reaches it. Needs the `ripd` binary next to `rip` (`cargo test --workspace`).

use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn concurrent_autostarts_leave_one_daemon() {
    let home = std::env::temp_dir().join(format!("rip-auto-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let rip = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rip"));
        c.arg("ls")
            .env("RIPPERDOC_HOME", &home)
            .env("OSC7577_TOKEN", "tokentokentokentokentoken")
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        c
    };
    let clients: Vec<_> = (0..6).map(|_| rip().spawn().unwrap()).collect();
    for c in clients {
        let out = c.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let log = std::fs::read_to_string(home.join("ripd.log")).unwrap();
    assert_eq!(log.matches("ripd listening").count(), 1, "{log}");

    // The daemon outlives the clients that started it, and a later client reuses it.
    assert!(rip().status().unwrap().success());
    let log = std::fs::read_to_string(home.join("ripd.log")).unwrap();
    assert_eq!(log.matches("ripd listening").count(), 1, "{log}");

    let pid = std::fs::read_to_string(home.join("ripd.lock")).unwrap();
    // The clients had the terminal's Rex resume token; the daemon (and so the agents it starts)
    // must not have got it. `ps eww` shows the environment where the OS allows it.
    let env = Command::new("ps")
        .args(["eww", "-p", pid.trim()])
        .output()
        .unwrap();
    let env = String::from_utf8_lossy(&env.stdout);
    if env.contains("RIPPERDOC_HOME=") {
        assert!(!env.contains("OSC7577_TOKEN"), "{env}");
    }
    let _ = Command::new("kill").arg(pid.trim()).status();
    std::thread::sleep(Duration::from_millis(300));
    let _ = std::fs::remove_dir_all(&home);
}
