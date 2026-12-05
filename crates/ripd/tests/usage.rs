//! Stage 17A: what a Claude turn used (tokens, cost, context, environmental estimate), the rate-limit
//! windows, compaction and API retries reach subscribers of `threads.subscribe` and survive in the
//! store. The fake `claude` is a shell script that reports what claude 2.1.337 reports (the lines of
//! a recorded haiku-5-5 turn, plus the compaction and retry messages from the SDK documentation).

use rip_proto::Rpc;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

// The window ends an hour from now, so the test does not rot: ended windows are dropped.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in
*--no-session-persistence*) echo '"T"'; exit 0;;
esac
echo '{"type":"system","subtype":"init","session_id":"c1","model":"claude-haiku-5-5"}'
while read -r l; do
  reset=$(( $(date +%s) + 3600 ))
  echo '{"type":"assistant","session_id":"c1","parent_tool_use_id":null,"message":{"model":"claude-haiku-5-5","content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":92369,"cache_read_input_tokens":14270,"output_tokens":4}}}'
  echo '{"type":"system","subtype":"status","status":"compacting","session_id":"c1"}'
  echo '{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":168000},"session_id":"c1"}'
  echo '{"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"retry_delay_ms":3500,"error_status":429,"error":"rate_limit","session_id":"c1"}'
  echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":'$reset',"rateLimitType":"five_hour","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":0.75,"resetsAt":'$reset',"status":"allowed"},"seven_day":{"utilization":0.18,"resetsAt":1,"status":"allowed"}}}}'
  echo '{"type":"result","subtype":"success","is_error":false,"session_id":"c1","permission_denials":[],"total_cost_usd":0.0930935,"modelUsage":{"claude-haiku-5-5":{"inputTokens":2,"outputTokens":1000,"cacheReadInputTokens":14270,"cacheCreationInputTokens":92369,"costUSD":0.0930935,"contextWindow":1000000}},"model_usage_since_last_result":{"claude-haiku-5-5":{"inputTokens":2,"outputTokens":1000,"cacheReadInputTokens":14270,"cacheCreationInputTokens":92369,"costUSD":0.0930935,"contextWindow":1000000}}}'
done
"#;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("us-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn script(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(home: &Path) -> Daemon {
    script(&home.join("bin"), "claude", FAKE_CLAUDE);
    let path = format!(
        "{}:{}",
        home.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let sock = home.join("ripd.sock");
    let _ = std::fs::remove_file(&sock);
    let d = Daemon(
        Command::new(env!("CARGO_BIN_EXE_ripd"))
            .env("RIPPERDOC_HOME", home)
            .env("PATH", path)
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(&sock).is_err() {
        assert!(t.elapsed() < Duration::from_secs(10), "ripd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    d
}

struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    id: u64,
}

impl Client {
    fn connect(home: &Path) -> Self {
        let w = UnixStream::connect(home.join("ripd.sock")).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        Self {
            r: BufReader::new(w.try_clone().unwrap()),
            w,
            id: 0,
        }
    }
    fn read(&mut self) -> Rpc {
        let mut l = String::new();
        assert!(self.r.read_line(&mut l).unwrap() > 0, "connection closed");
        serde_json::from_str(&l).unwrap()
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let line = serde_json::to_string(&Rpc::request(self.id, method, params)).unwrap();
        writeln!(self.w, "{line}").unwrap();
        loop {
            let m = self.read();
            if m.id == Some(json!(self.id)) {
                assert!(m.error.is_none(), "{method}: {:?}", m.error);
                return m.result.unwrap();
            }
        }
    }
    /// Notifications until `done` says so; the ones `keep` selects, with their params.
    fn collect(
        &mut self,
        keep: &[&str],
        mut done: impl FnMut(&str, &Value) -> bool,
    ) -> Vec<(String, Value)> {
        let t = Instant::now();
        let mut out = vec![];
        loop {
            assert!(t.elapsed() < Duration::from_secs(12), "timed out: {out:?}");
            let m = self.read();
            let (Some(method), Some(p)) = (m.method, m.params) else {
                continue;
            };
            if keep.contains(&method.as_str()) {
                let stop = done(&method, &p);
                out.push((method, p));
                if stop {
                    return out;
                }
            }
        }
    }
}

#[test]
fn a_claude_turn_reports_usage_limits_compaction_and_retries() {
    let home = dir("turn");
    std::fs::write(home.join("config"), "auto_title=off\n").unwrap();
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let _daemon = start(&home);
    let mut c = Client::connect(&home);
    let id = c.call(
        "thread.create",
        json!({"provider": {"claude": {"permission_mode": "default"}}, "cwd": cwd}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Subscribed before the turn, so the live notifications are all seen.
    let mut sub = Client::connect(&home);
    sub.call("threads.subscribe", json!({}));
    c.call("thread.send", json!({"thread": id, "text": "reply ok"}));
    let seen = sub.collect(&["activity", "usage", "limits"], |m, p| {
        m == "activity" && p["activity"].is_null()
    });

    // Compaction and the retry show as the activity, in the order the CLI reported them.
    let acts: Vec<(String, Option<String>)> = seen
        .iter()
        .filter(|(m, p)| m == "activity" && !p["activity"].is_null())
        .map(|(_, p)| {
            (
                p["activity"]["status"].as_str().unwrap().to_string(),
                p["activity"]["detail"].as_str().map(String::from),
            )
        })
        .collect();
    let pos = |s: &str| {
        acts.iter()
            .position(|(a, _)| a == s)
            .unwrap_or_else(|| panic!("no {s} in {acts:?}"))
    };
    assert!(pos("compacting") < pos("retrying"));
    assert_eq!(
        acts[pos("retrying")].1.as_deref(),
        Some("attempt 2/10 · rate_limit · in 4s")
    );

    // The final usage: tokens of the turn, cost, the context of the call, the window, and an
    // environmental estimate for 1000 output tokens of haiku-5-5.
    let u = seen
        .iter()
        .rev()
        .find(|(m, _)| m == "usage")
        .map(|(_, p)| p["usage"].clone())
        .expect("a usage notification");
    assert_eq!(u["provider"], "claude");
    assert_eq!(u["model"], "claude-haiku-5-5");
    assert_eq!(
        [
            &u["input_tokens"],
            &u["output_tokens"],
            &u["cache_read_tokens"],
            &u["cache_write_tokens"],
            &u["context_used"],
            &u["context_window"]
        ],
        [2, 1000, 14270, 92369, 2 + 14270 + 92369, 1_000_000]
    );
    assert!((u["cost_usd"].as_f64().unwrap() - 0.0930935).abs() < 1e-9);
    let wh = (
        u["eco"]["wh_min"].as_f64().unwrap(),
        u["eco"]["wh_max"].as_f64().unwrap(),
    );
    assert!(
        (0.0559..0.0560).contains(&wh.0) && (0.1494..0.1495).contains(&wh.1),
        "{wh:?}"
    );

    // Only the window that has not ended is reported; utilization is a percentage.
    let l = seen.iter().rev().find(|(m, _)| m == "limits").unwrap().1["limits"].clone();
    let l = l.as_array().unwrap();
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(
        (
            &l[0]["provider"],
            &l[0]["window"],
            &l[0]["used_pct"],
            &l[0]["status"],
            &l[0]["overage"]
        ),
        (
            &json!("claude"),
            &json!("five_hour"),
            &json!(75.0),
            &json!("allowed"),
            &json!(false)
        )
    );

    // The compaction is in the thread's log too.
    let mut ev = Client::connect(&home);
    ev.call("events.subscribe", json!({"thread": id, "from_seq": 1}));
    let info = ev.collect(&["event"], |_, p| {
        p["kind"] == "info"
            && p["payload"]["message"]
                .as_str()
                .unwrap()
                .contains("compacted")
    });
    assert_eq!(
        info.last().unwrap().1["payload"]["message"],
        "conversation compacted (auto, from 168000 tokens)"
    );

    // Stored: a subscriber that arrives later gets the same usage and limits at once.
    let mut late = Client::connect(&home);
    late.call("threads.subscribe", json!({}));
    let mut have = (false, false);
    let again = late.collect(&["usage", "limits"], |m, _| {
        *if m == "usage" {
            &mut have.0
        } else {
            &mut have.1
        } = true;
        have.0 && have.1
    });
    assert!(again.iter().any(|(m, p)| m == "usage" && p["usage"] == u));
    assert!(
        again
            .iter()
            .any(|(m, p)| m == "limits" && p["limits"].as_array().unwrap() == l)
    );
}
