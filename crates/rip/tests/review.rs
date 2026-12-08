//! Review mode: `rip demo tour --headless` plays the real TUI against a real ripd on a scripted
//! agent and dumps a frame per step. Needs the `ripd` binary next to `rip` (`cargo test --workspace`).

use std::{fs, process::Command};

#[test]
fn tour_plays_headless_and_dumps_its_frames() {
    let dir = std::env::temp_dir().join(format!("rip-review-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let out = Command::new(env!("CARGO_BIN_EXE_rip"))
        .args(["demo", "tour", "--headless", "--dump"])
        .arg(&dir)
        .env("RIPPERDOC_DEMO_FAST", "1")
        .env_remove("REX_BLOCK")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");

    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_default();
    let index = read("index.txt");
    let frames: Vec<String> = index
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(|slug| read(&format!("{slug}.txt")))
        .collect();
    assert!(frames.len() >= 5, "{index}");
    // Home before anything was typed, with the caption bar on the last row.
    assert!(frames[0].contains("New thread"), "{}", frames[0]);
    assert!(frames[0].contains("step 1/"), "{}", frames[0]);
    let all = frames.join("\n");
    assert!(all.contains("why is the build slow"), "{all}");
    assert!(all.contains("[Copy]"), "{all}");
    // The turn's whole life is in the frames, though the run is fast: the thought band (step 4
    // waits for it), the toast of the copy next to the hints, and under the answer the summary
    // line with the usage the scripted agent reported (model, time, rate).
    assert!(frames[3].contains("Thought for"), "{}", frames[3]);
    assert!(
        frames[5].contains("✓ Copied 2 lines") && frames[5].contains("Ctrl+t:expand tools"),
        "{}",
        frames[5]
    );
    let last = read("final.txt");
    assert!(last.contains("Explored"), "{last}");
    assert!(last.contains("Done. The index"), "{last}");
    assert!(last.contains("Thought for"), "{last}");
    assert!(
        last.lines()
            .any(|l| l.contains("grok-4.7-build · ") && l.contains(" tok/s")),
        "{last}"
    );
    let _ = fs::remove_dir_all(&dir);
}
