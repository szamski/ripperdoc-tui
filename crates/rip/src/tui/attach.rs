//! What the prompt does with files: image paths in the text, `/attach`, dragged paths and the
//! macOS clipboard. ripd copies and sniffs whatever is sent; this only finds the files.

use std::{
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
};

const IMAGES: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

pub fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGES.contains(&e.to_ascii_lowercase().as_str()))
}

/// The client's guess for `Attachment.mime`; ripd decides for itself.
pub fn mime(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

pub struct Token {
    /// Bytes of the word in the text, quotes and escapes included.
    pub range: Range<usize>,
    pub value: String,
}

/// Words as a shell reads them, which is how a terminal pastes a dragged file: a backslash takes
/// the next character literally (`my\ file.png`), quotes group (`'my file.png'`).
pub fn tokens(s: &str) -> Vec<Token> {
    let mut out = vec![];
    let mut cur: Option<(usize, String)> = None;
    let mut quote: Option<char> = None;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (None, c) if c.is_whitespace() => {
                if let Some((start, value)) = cur.take() {
                    out.push(Token {
                        range: start..i,
                        value,
                    });
                }
            }
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => {
                cur.get_or_insert((i, String::new()));
                quote = Some(c);
            }
            (q, '\\') if q != Some('\'') => {
                let (_, v) = cur.get_or_insert((i, String::new()));
                if let Some((_, next)) = chars.next() {
                    v.push(next);
                }
            }
            _ => cur.get_or_insert((i, String::new())).1.push(c),
        }
    }
    if let Some((start, value)) = cur {
        out.push(Token {
            range: start..s.len(),
            value,
        });
    }
    out
}

/// The existing file `word` names (`~/` and paths relative to `cwd` understood), with symlinks
/// resolved: ripd takes regular files only.
pub fn resolve(word: &str, cwd: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let p = match word.strip_prefix("~/") {
        Some(rest) if !home.is_empty() => Path::new(&home).join(rest),
        _ => Path::new(cwd).join(word),
    };
    p.canonicalize().ok().filter(|p| p.is_file())
}

/// How a path is written into a message.
pub fn quoted(p: &Path) -> String {
    let s = p.display().to_string();
    if s.contains(char::is_whitespace) {
        format!("'{s}'")
    } else {
        s
    }
}

/// Save the clipboard's image as a PNG in `dir`. `None` when the clipboard holds no image, or
/// this is not a Mac. (`osascript` is what ships with macOS; no new dependency.)
pub fn clipboard_image(dir: &Path) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let file = dir.join(format!("clip-{ms}.png"));
    let path = file
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let open = format!("set h to open for access POSIX file \"{path}\" with write permission");
    let mut cmd = Command::new("osascript");
    for line in [
        "try",
        "set d to (the clipboard as «class PNGf»)",
        "on error",
        "return \"none\"",
        "end try",
        &open,
        "set eof h to 0",
        "write d to h",
        "close access h",
        "return \"ok\"",
    ] {
        cmd.args(["-e", line]);
    }
    let out = cmd.output().ok()?;
    if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "ok" {
        return Some(file);
    }
    let _ = std::fs::remove_file(&file);
    None
}

pub fn clipboard_text() -> Option<String> {
    let out = Command::new("pbpaste").output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        .filter(|t| !t.is_empty())
}
