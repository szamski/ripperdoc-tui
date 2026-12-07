//! The prompt as a line editor: a `String` and a cursor in it (a byte offset that always sits on a
//! char boundary). Pure functions, so the keys are tested without a terminal.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// `at` limited to the text and moved back onto a char boundary.
pub fn clamp(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

pub fn insert(s: &mut String, at: &mut usize, t: &str) {
    let i = clamp(s, *at);
    s.insert_str(i, t);
    *at = i + t.len();
}

fn prev(s: &str, at: usize) -> usize {
    s[..at].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next(s: &str, at: usize) -> usize {
    s[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

/// Start of the word before `at`: skips what is not a letter or digit, then the word itself.
fn word_back(s: &str, at: usize) -> usize {
    let mut i = at;
    while i > 0
        && !s[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        i = prev(s, i);
    }
    while i > 0
        && s[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        i = prev(s, i);
    }
    i
}

/// End of the word after `at`.
fn word_fwd(s: &str, at: usize) -> usize {
    let mut i = at;
    while i < s.len() && !s[i..].chars().next().is_some_and(char::is_alphanumeric) {
        i = next(s, i);
    }
    while i < s.len() && s[i..].chars().next().is_some_and(char::is_alphanumeric) {
        i = next(s, i);
    }
    i
}

/// Start and end of the line (between newlines) that holds `at`.
fn line_span(s: &str, at: usize) -> (usize, usize) {
    let start = s[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = s[at..].find('\n').map_or(s.len(), |i| at + i);
    (start, end)
}

/// A move to the line above (`up`) or below, keeping the column; on the first line it goes to the
/// start of the text, on the last to its end, like most editors.
fn vertical(s: &str, at: usize, up: bool) -> usize {
    let (start, end) = line_span(s, at);
    let col = s[start..at].width();
    let (from, to) = if up {
        if start == 0 {
            return 0;
        }
        line_span(s, start - 1)
    } else {
        if end == s.len() {
            return s.len();
        }
        line_span(s, end + 1)
    };
    let mut x = 0;
    for (i, c) in s[from..to].char_indices() {
        let w = c.width().unwrap_or(0);
        if x + w > col {
            return from + i;
        }
        x += w;
    }
    to
}

/// Removes `from..to`; the cursor goes to the start of the gap. A kill (`Some`) keeps what it cut
/// for `ctrl+y`.
fn cut(from: usize, to: usize, s: &mut String, kill: Option<&mut String>) -> usize {
    if let Some(k) = kill.filter(|_| from < to) {
        *k = s[from..to].to_string();
    }
    s.replace_range(from..to, "");
    from
}

/// Whether `at` is on the first line of `s`, or on its last.
pub fn on_first_line(s: &str, at: usize) -> bool {
    !s[..clamp(s, at)].contains('\n')
}

pub fn on_last_line(s: &str, at: usize) -> bool {
    !s[clamp(s, at)..].contains('\n')
}

/// Runs `editor` (a shell command, `$VISUAL` / `$EDITOR`) on a private file holding `text` and
/// returns what the file holds afterwards, without the final newline the editors add. Waits for
/// the editor, so the caller has to give the terminal back first.
pub fn run_editor(editor: &str, text: &str) -> std::io::Result<String> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "rip-prompt-{}-{}.md",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    // The prompt may hold anything: only this user reads the file.
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    f.write_all(text.as_bytes())?;
    drop(f);
    let ran = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status();
    let back = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    if !ran?.success() {
        return Err(std::io::Error::other(format!(
            "{editor} did not finish well"
        )));
    }
    Ok(back?.trim_end_matches('\n').to_string())
}

/// `apply_kill` for the tests, which have no kill ring.
#[cfg(test)]
pub fn apply(s: &mut String, at: &mut usize, k: KeyEvent) -> bool {
    apply_kill(s, at, k, &mut String::new())
}

/// Applies an editing key. `false` when the key is not one (the caller handles it); a plain
/// character is inserted. Alt chords that are not editing are never text. `kill` gets what
/// ctrl+w / ctrl+u / ctrl+k / alt+d cut.
pub fn apply_kill(s: &mut String, at: &mut usize, k: KeyEvent, kill: &mut String) -> bool {
    let m = k.modifiers;
    let (ctrl, alt) = (
        m.contains(KeyModifiers::CONTROL),
        m.contains(KeyModifiers::ALT),
    );
    let i = clamp(s, *at);
    *at = match (k.code, ctrl, alt) {
        // (Ctrl+b is the sidebar's, not "back".)
        (KeyCode::Left, false, false) => prev(s, i),
        (KeyCode::Right, false, false) | (KeyCode::Char('f'), true, false) => next(s, i),
        (KeyCode::Left, ..) | (KeyCode::Char('b'), false, true) => word_back(s, i),
        (KeyCode::Right, ..) | (KeyCode::Char('f'), false, true) => word_fwd(s, i),
        (KeyCode::Home, ..) | (KeyCode::Char('a'), true, false) => line_span(s, i).0,
        (KeyCode::End, ..) | (KeyCode::Char('e'), true, false) => line_span(s, i).1,
        (KeyCode::Up, false, false) => vertical(s, i, true),
        (KeyCode::Down, false, false) => vertical(s, i, false),
        (KeyCode::Backspace, false, false) => cut(prev(s, i), i, s, None),
        (KeyCode::Backspace, ..) | (KeyCode::Char('w'), true, false) => {
            cut(word_back(s, i), i, s, Some(kill))
        }
        (KeyCode::Delete, false, false) => cut(i, next(s, i), s, None),
        (KeyCode::Char('d'), false, true) => cut(i, word_fwd(s, i), s, Some(kill)),
        (KeyCode::Char('u'), true, false) => cut(line_span(s, i).0, i, s, Some(kill)),
        (KeyCode::Char('k'), true, false) => {
            let end = line_span(s, i).1;
            // At the end of a line it joins the next one.
            cut(i, if end == i { next(s, i) } else { end }, s, Some(kill))
        }
        (KeyCode::Char(c), false, false) => {
            let mut b = [0; 4];
            insert(s, at, c.encode_utf8(&mut b));
            return true;
        }
        _ => return false,
    };
    true
}

/// Display column of byte offset `at` within its line.
#[cfg(test)]
pub fn column(s: &str, at: usize) -> usize {
    let at = clamp(s, at);
    s[line_span(s, at).0..at].width()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn c(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }
    fn a(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }
    fn run(text: &str, at: usize, keys: &[KeyEvent]) -> (String, usize) {
        let (mut s, mut i) = (text.to_string(), at);
        for key in keys {
            apply(&mut s, &mut i, *key);
        }
        (s, i)
    }

    #[test]
    fn left_right_insert_and_delete_in_the_middle() {
        let (s, i) = run("helo", 4, &[k(KeyCode::Left), k(KeyCode::Char('l'))]);
        assert_eq!((s.as_str(), i), ("hello", 4));
        let (s, i) = run("hello", 2, &[k(KeyCode::Delete)]);
        assert_eq!((s.as_str(), i), ("helo", 2));
        let (s, i) = run("hello", 2, &[k(KeyCode::Backspace)]);
        assert_eq!((s.as_str(), i), ("hllo", 1));
        // The ends are walls.
        let (_, i) = run("ab", 0, &[k(KeyCode::Left)]);
        assert_eq!(i, 0);
        let (_, i) = run("ab", 2, &[k(KeyCode::Right)]);
        assert_eq!(i, 2);
    }

    #[test]
    fn diacritics_emoji_and_cjk_move_by_character() {
        let text = "zażółć 🦀 日本";
        let (s, i) = run(text, text.len(), &[k(KeyCode::Left)]);
        assert_eq!(&s[i..], "本");
        let (s, i) = run(text, text.len(), &[k(KeyCode::Left); 4]);
        assert_eq!(&s[i..], "🦀 日本");
        let (s, i) = run(text, 0, &[k(KeyCode::Right); 5]);
        assert_eq!(&s[..i], "zażół");
        let (s, i) = run(text, text.len(), &[k(KeyCode::Backspace); 3]);
        assert_eq!((s.as_str(), i), ("zażółć 🦀", "zażółć 🦀".len()));
        // A stale cursor in the middle of a char lands on a boundary.
        assert_eq!(clamp("ą", 1), 0);
    }

    #[test]
    fn words_home_end_and_kills() {
        let t = "one two  three";
        assert_eq!(run(t, t.len(), &[a(KeyCode::Left)]).1, 9);
        assert_eq!(run(t, t.len(), &[a(KeyCode::Left); 2]).1, 4);
        assert_eq!(run(t, 0, &[a(KeyCode::Right)]).1, 3);
        assert_eq!(run(t, 0, &[a(KeyCode::Right); 3]).1, t.len());
        // The option key of many terminals arrives as alt+b / alt+f.
        assert_eq!(run(t, t.len(), &[a(KeyCode::Char('b'))]).1, 9);
        assert_eq!(run(t, 4, &[a(KeyCode::Char('f'))]).1, 7);
        assert_eq!(run(t, 6, &[k(KeyCode::Home)]).1, 0);
        assert_eq!(run(t, 6, &[k(KeyCode::End)]).1, t.len());
        assert_eq!(run(t, 6, &[c('a')]).1, 0);
        assert_eq!(run(t, 6, &[c('e')]).1, t.len());
        let (s, i) = run(t, t.len(), &[c('w')]);
        assert_eq!((s.as_str(), i), ("one two  ", 9));
        let (s, i) = run(t, 7, &[c('u')]);
        assert_eq!((s.as_str(), i), ("  three", 0));
        let (s, i) = run(t, 3, &[c('k')]);
        assert_eq!((s.as_str(), i), ("one", 3));
        let (s, i) = run(t, 4, &[a(KeyCode::Char('d'))]);
        assert_eq!((s.as_str(), i), ("one   three", 4));
        let (s, _) = run("ab\ncd", 2, &[c('k')]);
        assert_eq!(s, "abcd");
    }

    #[test]
    fn up_and_down_move_between_lines_and_stop_at_the_ends() {
        let t = "abcdef\nxy\n日本語";
        // Down keeps the column, clamped to the shorter line.
        assert_eq!(run(t, 5, &[k(KeyCode::Down)]).1, 9);
        assert_eq!(run(t, 5, &[k(KeyCode::Down); 2]).1, 10 + "日".len());
        assert_eq!(run(t, 5, &[k(KeyCode::Down); 3]).1, t.len());
        // Up from the last line, then past the first line: the start of the text.
        assert_eq!(column(t, run(t, t.len(), &[k(KeyCode::Up)]).1), 2);
        assert_eq!(run(t, 3, &[k(KeyCode::Up)]).1, 0);
        // A cursor in the middle of a wide char never splits it.
        let (s, i) = run("日本\n語", 6, &[k(KeyCode::Up)]);
        assert!(s.is_char_boundary(i));
    }

    #[test]
    fn unknown_keys_are_left_to_the_caller() {
        let mut s = String::from("x");
        let mut i = 1;
        assert!(!apply(&mut s, &mut i, k(KeyCode::F(5))));
        assert!(!apply(&mut s, &mut i, a(KeyCode::Char('z'))));
        assert!(!apply(&mut s, &mut i, c('z')));
        assert!(apply(&mut s, &mut i, k(KeyCode::Char('ł'))));
        assert_eq!((s.as_str(), i), ("xł", 3));
    }

    #[test]
    fn kills_are_kept_for_the_yank_and_rows_are_told_apart() {
        let (mut s, mut i, mut kill) = ("one two three".to_string(), 13, String::new());
        apply_kill(&mut s, &mut i, c('w'), &mut kill);
        assert_eq!((s.as_str(), kill.as_str()), ("one two ", "three"));
        apply_kill(&mut s, &mut i, c('u'), &mut kill);
        assert_eq!((s.as_str(), kill.as_str()), ("", "one two "));
        assert!(on_first_line("a\nb", 1) && !on_first_line("a\nb", 2));
        assert!(on_last_line("a\nb", 2) && !on_last_line("a\nb", 1));
    }
}
