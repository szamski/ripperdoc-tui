//! What belongs to the prompt besides its text: a draft per thread, the undo stack and the kill
//! ring of the line editor, and the history of sent messages that Alt+h searches (`lists`).

use super::{App, Screen, edit, forget_clips};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rip_proto::EventKind;
use std::{collections::HashSet, path::PathBuf};

/// Prompts kept (the stack of a thread's prompt, the history file).
const KEEP: usize = 100;

/// What was in a prompt when its thread (or Home) was left.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Draft {
    pub input: String,
    pub cursor: usize,
    pub chips: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct Editor {
    /// (text, cursor) before each edit, newest last.
    pub undo: Vec<(String, usize)>,
    /// What the last ctrl+w / ctrl+u / ctrl+k / alt+d cut.
    pub kill: String,
    /// The last edit was a letter typed: the next letter joins it in one undo step.
    typing: bool,
}

/// The messages of the history file, newest first (one JSON string a line).
fn read_file(home: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(home.join("history"))
        .unwrap_or_default()
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<String>(l).ok())
        .take(KEEP)
        .collect()
}

impl App {
    /// The key of the prompt on screen in `drafts`: the open thread, or Home.
    fn draft_key(&self) -> String {
        match (self.screen, &self.current) {
            (Screen::Thread, Some(id)) => id.clone(),
            _ => String::new(),
        }
    }

    /// The prompt on screen is put aside for the thread (or Home) it belongs to, and the prompt
    /// is empty. Call before `screen` / `current` change.
    pub(super) fn stash_draft(&mut self) {
        let key = self.draft_key();
        let chips = std::mem::take(&mut self.attached);
        let input = std::mem::take(&mut self.input);
        self.cursor = usize::MAX;
        self.ed.undo.clear();
        if input.is_empty() && chips.is_empty() {
            self.drafts.remove(&key);
        } else {
            let cursor = input.len();
            self.drafts.insert(
                key,
                Draft {
                    input,
                    cursor,
                    chips,
                },
            );
        }
    }

    /// The draft of the thread (or Home) now on screen comes back. Call after they changed.
    pub(super) fn restore_draft(&mut self) {
        if let Some(d) = self.drafts.remove(&self.draft_key()) {
            self.input = d.input;
            self.cursor = d.cursor;
            self.attached = d.chips;
        }
    }

    /// The prompt as it is now can be brought back with ctrl+z.
    pub(super) fn checkpoint(&mut self) {
        let now = (self.input.clone(), self.cursor());
        self.push_undo(now);
    }

    fn push_undo(&mut self, state: (String, usize)) {
        if self.ed.undo.last().is_some_and(|s| s.0 == state.0) {
            return;
        }
        self.ed.undo.push(state);
        if self.ed.undo.len() > KEEP {
            self.ed.undo.remove(0);
        }
    }

    /// ctrl+z: the prompt as it was before the last edit. Nothing to undo says so.
    pub(super) fn undo(&mut self) {
        self.ed.typing = false;
        match self.ed.undo.pop() {
            Some((text, at)) => {
                self.input = text;
                self.cursor = at;
            }
            None => self.status = "nothing to undo".into(),
        }
    }

    /// ctrl+y: what was cut last, at the cursor.
    pub(super) fn yank(&mut self) {
        if !self.ed.kill.is_empty() {
            let k = self.ed.kill.clone();
            self.insert(&k);
        }
    }

    /// A key of the line editor, with its undo step: a run of letters is one step, anything
    /// else that changes the text is its own.
    pub(super) fn edit_key(&mut self, k: KeyEvent) {
        let before = (self.input.clone(), self.cursor());
        let mut kill = String::new();
        edit::apply_kill(&mut self.input, &mut self.cursor, k, &mut kill);
        if !kill.is_empty() {
            self.ed.kill = kill;
        }
        if self.input == before.0 {
            self.ed.typing = false;
            return;
        }
        let letter = match k.code {
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                Some(c)
            }
            _ => None,
        };
        if !(self.ed.typing && letter.is_some_and(|c| !c.is_whitespace())) {
            self.push_undo(before);
        }
        self.ed.typing = letter.is_some();
    }

    /// Everything a thread's own messages and then those sent elsewhere, newest first, each once,
    /// with where it was sent (`this thread · 10:39`; the history file does not say for the rest).
    pub(super) fn history_list(&self) -> Vec<(String, String)> {
        let mine = self
            .current
            .as_ref()
            .and_then(|id| self.events.get(id))
            .into_iter()
            .flatten()
            .rev()
            .filter(|e| e.kind == EventKind::UserMsg)
            .filter_map(|e| {
                let text = e.payload["text"].as_str()?.to_string();
                let at = super::chat::clock(e.ts).map_or(String::new(), |c| format!(" · {c}"));
                Some((text, format!("this thread{at}")))
            });
        let mut seen = HashSet::new();
        mine.chain(
            read_file(&self.home)
                .into_iter()
                .map(|t| (t, String::new())),
        )
        .filter(|(t, _)| !t.trim().is_empty() && seen.insert(t.clone()))
        .take(KEEP)
        .collect()
    }

    /// A message went out: the history file keeps it for the next session, any thread.
    pub(super) fn remember(&self, text: &str) {
        use std::io::Write;
        let text = text.trim();
        if text.is_empty() || text.starts_with('/') {
            return;
        }
        let Ok(line) = serde_json::to_string(text) else {
            return;
        };
        let _ = std::fs::create_dir_all(&self.home);
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("history"))
            .and_then(|mut f| writeln!(f, "{line}"));
    }

    /// ctrl+c with something in the prompt: the text goes (ctrl+z brings it back); when only
    /// chips are left, they go. `false` when the prompt was empty.
    pub(super) fn clear_prompt(&mut self) -> bool {
        if !self.input.is_empty() {
            self.checkpoint();
            self.input.clear();
            self.cursor = usize::MAX;
            true
        } else if !self.attached.is_empty() {
            let chips = std::mem::take(&mut self.attached);
            forget_clips(&self.home, &chips);
            true
        } else {
            false
        }
    }
}
