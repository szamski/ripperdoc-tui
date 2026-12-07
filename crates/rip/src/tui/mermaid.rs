//! ```` ```mermaid ```` blocks of an agent's message: `mmdc` (mermaid-cli) renders them to a PNG on
//! a thread of its own, the file is cached by the hash of the diagram and shown as a picture
//! ([`super::image`]). Nothing waits for it: until the PNG exists, and without `mmdc`, in a
//! terminal that cannot show pictures or when `mmdc` fails, the block stays the code it was, with
//! one line that says why.

use super::{image, theme as th};
use ratatui::text::Line;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// `mmdc` starts a browser: more than this and the diagram is given up.
const TIMEOUT: Duration = Duration::from_secs(60);

/// What the block shows.
pub(super) enum Shown {
    /// The picture, in place of the code.
    Image(Vec<Line<'static>>),
    /// The code, and a line under it when there is something to say.
    Code(Option<Line<'static>>),
}

fn dir() -> PathBuf {
    rip_proto::home_dir().join("cache").join("mermaid")
}

/// File name (without extension) of a diagram's picture: the text and everything else that
/// changes the picture, hashed.
pub(super) fn key(code: &str) -> String {
    let mut h = Sha256::new();
    // The version names the `mmdc` options below: change them, change it.
    h.update("v1 dark\0");
    h.update(code.as_bytes());
    h.finalize()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `mmdc` on the `PATH` (`RIPPERDOC_MMDC` names another program), found once.
fn tool() -> Option<&'static Path> {
    static TOOL: OnceLock<Option<PathBuf>> = OnceLock::new();
    TOOL.get_or_init(|| {
        if let Some(p) = std::env::var_os("RIPPERDOC_MMDC") {
            return Some(p.into());
        }
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join("mmdc"))
            .find(|p| p.is_file())
    })
    .as_deref()
}

/// Whether the fenced block `src` (a block's source, fences included) has its closing fence: a
/// message still streaming does not, and its half diagram is not worth a render.
pub(super) fn closed(src: &str) -> bool {
    let mut lines = src.trim_end().lines();
    lines.next();
    lines
        .next_back()
        .map(str::trim_start)
        .is_some_and(|l| l.starts_with("```") || l.starts_with("~~~"))
}

/// Diagrams being rendered, so a second look at the same one starts nothing.
fn inflight() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn line(text: &str) -> Line<'static> {
    Line::styled(format!("mermaid · {text}"), th::MUTED.fg().italic())
}

/// What the block `code` of width `w` shows now. `done`: the fence was closed.
pub(super) fn show(code: &str, done: bool, w: usize) -> Shown {
    if !image::enabled() || !done {
        return Shown::Code(None);
    }
    let Some(tool) = tool() else {
        return Shown::Code(Some(line(
            "install mmdc to see this as a diagram (npm i -g @mermaid-js/mermaid-cli)",
        )));
    };
    let k = key(code);
    let png = dir().join(format!("{k}.png"));
    if png.is_file() {
        return Shown::Image(image::block(&png, "diagram", w));
    }
    if dir().join(format!("{k}.err")).is_file() {
        return Shown::Code(Some(line("mmdc could not render this diagram")));
    }
    if inflight().lock().unwrap().insert(k.clone()) {
        let (tool, code) = (tool.to_path_buf(), code.to_string());
        std::thread::spawn(move || {
            let ok = render(&dir(), &tool, &code, &k);
            if !ok {
                let _ = std::fs::write(dir().join(format!("{k}.err")), "failed");
            }
            inflight().lock().unwrap().remove(&k);
            // The lines of the message that holds it are made again.
            image::bump();
        });
    }
    Shown::Code(Some(line("rendering the diagram…")))
}

/// `mmdc -i <k>.mmd -o <k>.png`: written next to its place and moved into it, so a half file is
/// never read. Gives up after `TIMEOUT`.
pub(super) fn render(d: &Path, tool: &Path, code: &str, k: &str) -> bool {
    if std::fs::create_dir_all(d).is_err() {
        return false;
    }
    let (input, tmp, out) = (
        d.join(format!("{k}.mmd")),
        d.join(format!("{k}.tmp.png")),
        d.join(format!("{k}.png")),
    );
    let ok = std::fs::write(&input, code).is_ok()
        && Command::new(tool)
            .arg("-i")
            .arg(&input)
            .arg("-o")
            .arg(&tmp)
            .args([
                "-t",
                "dark",
                "-b",
                "transparent",
                "-s",
                "2",
                "-w",
                "900",
                "-q",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok_and(|mut c| {
                let start = Instant::now();
                loop {
                    match c.try_wait() {
                        Ok(Some(s)) => break s.success(),
                        Ok(None) if start.elapsed() < TIMEOUT => {
                            std::thread::sleep(Duration::from_millis(100))
                        }
                        _ => {
                            let _ = c.kill();
                            let _ = c.wait();
                            break false;
                        }
                    }
                }
            })
        && std::fs::rename(&tmp, &out).is_ok();
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&tmp);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_follows_the_diagram_and_the_look() {
        let (a, b) = (key("graph TD; A-->B"), key("graph TD; A-->C"));
        assert_eq!(a, key("graph TD; A-->B"));
        assert_ne!(a, b);
        assert_eq!(a.len(), 24);
    }

    #[test]
    fn only_a_closed_fence_is_rendered() {
        assert!(closed("```mermaid\ngraph TD\n```\n"));
        assert!(closed("  ~~~mermaid\ngraph TD\n  ~~~"));
        assert!(!closed("```mermaid\ngraph TD\n"));
        assert!(!closed("```mermaid\n"));
    }

    #[test]
    fn without_graphics_the_block_stays_code_with_no_hint() {
        // Graphics are off in a test unless it turns them on.
        assert!(matches!(show("graph TD", true, 40), Shown::Code(None)));
    }
}
