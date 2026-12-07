//! Images in the results of tools (a screenshot of Playwright or of a simulator): the agent hands
//! them over as megabytes of base64 inside the result. Stored like that they would sit in SQLite and
//! travel to every client, so the bytes go to a file under `attachments/<thread>/` (removed with
//! the thread, like the files of a message) and the event keeps `{"type": "image", "path", "mime"}`.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::path::Path;

/// How deep in `content` an image block is looked for (ACP wraps it: `content[].content`).
const DEPTH: usize = 4;

/// Replace every image block of `v` by a reference to a file in `dir`. A block that cannot be
/// stored (not base64, not a PNG, JPEG, GIF or WebP, over the attachment limit, no space on the
/// disk) loses its data all the same: it stays as `{"type": "image", "mime"}` with no `path`.
pub fn store(dir: &Path, v: &mut Value) {
    walk(dir, v, DEPTH);
}

fn walk(dir: &Path, v: &mut Value, depth: usize) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| walk(dir, x, depth)),
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("image") => {
            // Claude: `source: {type: base64, media_type, data}`; ACP: `data`, `mimeType`.
            let whole = std::mem::take(v);
            let src = whole.get("source").unwrap_or(&whole);
            let mime = src["media_type"]
                .as_str()
                .or(src["mimeType"].as_str())
                .unwrap_or("image/*");
            *v = match src["data"].as_str().and_then(|d| save(dir, d)) {
                Some((path, mime)) => json!({"type": "image", "path": path, "mime": mime}),
                None => json!({"type": "image", "mime": mime}),
            };
        }
        Value::Object(o) if depth > 0 => o.values_mut().for_each(|x| walk(dir, x, depth - 1)),
        _ => {}
    }
}

fn save(dir: &Path, data: &str) -> Option<(String, &'static str)> {
    let bytes = STANDARD.decode(data.trim()).ok()?;
    if bytes.len() as u64 > super::MAX_ATTACHMENT {
        return None;
    }
    // The type comes from the bytes: what the agent says proves nothing.
    let mime = super::sniff_image(&bytes)?;
    let ext = mime.trim_start_matches("image/");
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("tool-{}.{ext}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&path, &bytes).ok()?;
    Some((path.display().to_string(), mime))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("hub-images-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_claude_image_becomes_a_file_and_the_data_is_gone() {
        let d = dir("claude");
        let mut c = json!([
            {"type": "text", "text": "shot"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": STANDARD.encode(PNG)}}
        ]);
        store(&d, &mut c);
        assert_eq!(c[0]["text"], "shot");
        assert_eq!(c[1]["mime"], "image/png");
        let path = c[1]["path"].as_str().unwrap();
        assert!(path.starts_with(d.to_str().unwrap()));
        assert_eq!(std::fs::read(path).unwrap(), PNG);
        assert!(!c.to_string().contains(&STANDARD.encode(PNG)));
    }

    #[test]
    fn an_acp_image_nested_in_a_content_block_is_found() {
        let d = dir("acp");
        let mut c = json!([{"type": "content", "content": {"type": "image", "data": STANDARD.encode(PNG), "mimeType": "image/jpeg"}}]);
        store(&d, &mut c);
        // The mime of the file is the one the bytes say, not the agent's.
        assert_eq!(c[0]["content"]["mime"], "image/png");
        assert!(c[0]["content"]["path"].as_str().unwrap().ends_with(".png"));
    }

    #[test]
    fn what_is_not_an_image_loses_its_data_and_gets_no_path() {
        let d = dir("bad");
        let mut c = json!([{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": STANDARD.encode(b"<html>")}}]);
        store(&d, &mut c);
        assert_eq!(c, json!([{"type": "image", "mime": "image/png"}]));
        assert!(!d.exists());
        let mut c = json!({"type": "image", "data": "%%%not base64%%%"});
        store(&d, &mut c);
        assert!(c.get("data").is_none() && c.get("path").is_none());
    }

    #[test]
    fn text_without_images_is_untouched() {
        let mut c = json!("plain output");
        store(&dir("none"), &mut c);
        assert_eq!(c, json!("plain output"));
    }

    #[tokio::test]
    async fn a_stored_tool_result_holds_the_path_not_the_base64() {
        let home = dir("hub");
        std::fs::create_dir_all(&home).unwrap();
        let hub = crate::hub::Hub::open(&home.join("ripd.db")).unwrap();
        let t = hub
            .create(rip_proto::CreateParams {
                provider: rip_proto::Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: home.to_string_lossy().into(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap();
        let b64 = STANDARD.encode(PNG);
        hub.emit(
            &t.id,
            rip_proto::EventKind::ToolResult,
            json!({"id": "t1", "content": [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": b64}}], "is_error": false}),
        )
        .unwrap();
        let ev = hub.events_from(&t.id, 1, 100).unwrap().pop().unwrap();
        let path = ev.payload["content"][0]["path"].as_str().unwrap();
        assert!(path.contains(&format!("attachments/{}/", t.id)));
        assert!(!ev.payload.to_string().contains(&b64));
    }
}
