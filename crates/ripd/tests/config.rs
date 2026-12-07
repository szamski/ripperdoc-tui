//! `config.get` / `config.set` on a real ripd: the round trip, and the whitelist that keeps a
//! client (a remote one included) from writing anything else into the config file.

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    process::{Child, Command},
    time::{Duration, Instant},
};

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// One answer per request: `Ok(result)` or `Err(message)`.
fn call(
    c: &mut (BufReader<UnixStream>, UnixStream),
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    writeln!(
        c.1,
        "{}",
        serde_json::to_string(&Rpc::request(id, method, params)).unwrap()
    )
    .unwrap();
    let mut l = String::new();
    c.0.read_line(&mut l).unwrap();
    let m: Rpc = serde_json::from_str(&l).unwrap();
    match m.error {
        Some(e) => Err(e.message),
        None => Ok(m.result.unwrap()),
    }
}

#[test]
fn config_set_round_trip_and_whitelist() {
    let home = std::env::temp_dir().join(format!("rd-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // A TUI key already in the file must survive a `config.set` of another key.
    std::fs::write(home.join("config"), "mouse=off\n").unwrap();
    let _d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", &home)
            .spawn()
            .unwrap(),
    );
    let sock = home.join("ripd.sock");
    let t = Instant::now();
    let w = loop {
        match UnixStream::connect(&sock) {
            Ok(w) => break w,
            Err(_) => {
                assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let mut c = (BufReader::new(w.try_clone().unwrap()), w);

    assert_eq!(
        call(&mut c, 1, "config.get", Value::Null).unwrap(),
        json!({"auto_title": "on", "snapshots": "on", "eco_mix": "auto", "auto_archive_days": "7", "auto_resume": "on", "worktree_ttl_days": "8", "rx_wrap": "on"})
    );
    call(
        &mut c,
        2,
        "config.set",
        json!({"key": "auto_title", "value": "off"}),
    )
    .unwrap();
    assert_eq!(
        call(&mut c, 3, "config.get", Value::Null).unwrap(),
        json!({"auto_title": "off", "snapshots": "on", "eco_mix": "auto", "auto_archive_days": "7", "auto_resume": "on", "worktree_ttl_days": "8", "rx_wrap": "on"})
    );
    let file = std::fs::read_to_string(home.join("config")).unwrap();
    assert_eq!(file, "mouse=off\nauto_title=off\n");
    // The electricity mix of the eco estimate is one of the daemon's keys too.
    call(
        &mut c,
        4,
        "config.set",
        json!({"key": "eco_mix", "value": "POL"}),
    )
    .unwrap();
    assert_eq!(
        call(&mut c, 5, "config.get", Value::Null).unwrap()["eco_mix"],
        "POL"
    );
    let file = std::fs::read_to_string(home.join("config")).unwrap();
    assert_eq!(file, "mouse=off\nauto_title=off\neco_mix=POL\n");

    // Not whitelisted, or not an allowed value, or not even strings: refused, file untouched.
    for (i, p) in [
        json!({"key": "mouse", "value": "on"}),
        json!({"key": "../x", "value": "on"}),
        json!({"key": "auto_title\nx", "value": "on"}),
        json!({"key": "auto_title", "value": "maybe"}),
        json!({"key": "auto_title", "value": "on\nmouse=on"}),
        json!({"key": "auto_title", "value": 1}),
        json!({"key": "auto_title"}),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            call(&mut c, 10 + i as u64, "config.set", p.clone()).is_err(),
            "{p} was accepted"
        );
    }
    assert_eq!(std::fs::read_to_string(home.join("config")).unwrap(), file);
    let _ = std::fs::remove_dir_all(&home);
}
