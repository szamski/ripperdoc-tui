//! Full-text search over what the user and the agents said. The index is an FTS5 table in its own
//! file (`search.db` next to `ripd.db`) and nothing but a cache of the event log: when it is
//! missing, damaged or of another version it is deleted and built again from the events, and the
//! event log is never written to by any of this.

use super::*;
use rip_proto::{SearchHit, SearchParams};

/// Bump when the table changes: an index of another version is rebuilt.
const VERSION: i64 = 2;
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 200;

pub struct Index {
    db: Connection,
    path: PathBuf,
    /// An insert failed: the next search rebuilds first.
    pub dirty: bool,
    /// Highest indexed `seq` of each thread, so nothing is indexed twice.
    mark: HashMap<String, i64>,
    /// `(cwd, project)` of the threads seen, for the filter by directory.
    meta: HashMap<String, (String, String)>,
}

fn create(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = OFF;")?;
    let v: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v != 0 && v != VERSION {
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(
             text, thread UNINDEXED, seq UNINDEXED, ts UNINDEXED, role UNINDEXED,
             cwd UNINDEXED, project UNINDEXED, raw UNINDEXED,
             tokenize = 'unicode61 remove_diacritics 2');
         CREATE TABLE IF NOT EXISTS idx (thread TEXT PRIMARY KEY, seq INTEGER NOT NULL);
         PRAGMA user_version = {VERSION};"
    ))?;
    let ok: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if ok != "ok" {
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.execute("INSERT INTO search (search) VALUES ('integrity-check')", [])?;
    Ok(db)
}

fn forget(path: &Path) {
    for ext in ["", "-wal", "-shm"] {
        let mut p = path.as_os_str().to_owned();
        p.push(ext);
        let _ = std::fs::remove_file(p);
    }
}

impl Index {
    /// Never fails: an index that cannot be had on disk lives in memory until the next start.
    pub fn open(path: &Path, main: &Connection) -> Self {
        let db = create(path).or_else(|e| {
            eprintln!("ripd: search index is unusable ({e}); building it again");
            forget(path);
            create(path)
        });
        let mut ix = Self {
            db: db.unwrap_or_else(|e| {
                eprintln!("ripd: search index in memory only: {e}");
                let db = Connection::open_in_memory().expect("in-memory sqlite");
                create_tables(&db);
                db
            }),
            path: path.into(),
            dirty: false,
            mark: HashMap::new(),
            meta: HashMap::new(),
        };
        ix.dirty = ix.load_marks().and_then(|()| ix.catch_up(main)).is_err();
        ix
    }

    fn load_marks(&mut self) -> rusqlite::Result<()> {
        self.mark = self
            .db
            .prepare("SELECT thread, seq FROM idx")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(())
    }

    /// Delete the index file and build it again from `main`'s events.
    pub fn rebuild(&mut self, main: &Connection) -> rusqlite::Result<()> {
        self.db = Connection::open_in_memory()?;
        forget(&self.path);
        self.db = create(&self.path)?;
        self.mark.clear();
        self.meta.clear();
        self.catch_up(main)?;
        self.dirty = false;
        Ok(())
    }

    fn meta(&mut self, main: &Connection, thread: &str) -> Option<(String, String)> {
        if let Some(m) = self.meta.get(thread) {
            return Some(m.clone());
        }
        let m: (String, String) = main
            .query_row(
                "SELECT json_extract(data, '$.cwd'), json_extract(data, '$.project') FROM threads WHERE id = ?1",
                [thread],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        self.meta.insert(thread.into(), m.clone());
        Some(m)
    }

    /// Index one message; one that is already in (by `seq`) is skipped.
    pub fn add(
        &mut self,
        main: &Connection,
        (thread, seq, ts): (&str, u64, i64),
        role: &str,
        text: &str,
    ) -> rusqlite::Result<()> {
        let seq = seq as i64;
        if self.mark.get(thread).is_some_and(|m| *m >= seq) {
            return Ok(());
        }
        let Some((cwd, project)) = self.meta(main, thread) else {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        };
        self.db.execute(
            "INSERT INTO search (text, thread, seq, ts, role, cwd, project, raw) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![fold(text), thread, seq, ts, role, cwd, project, text],
        )?;
        self.db.execute(
            "INSERT INTO idx (thread, seq) VALUES (?1, ?2) ON CONFLICT (thread) DO UPDATE SET seq = excluded.seq",
            params![thread, seq],
        )?;
        self.mark.insert(thread.into(), seq);
        Ok(())
    }

    /// Index every message of `main` the index has not seen yet (all of them for a new index).
    fn catch_up(&mut self, main: &Connection) -> rusqlite::Result<()> {
        let mut st = main.prepare(
            "SELECT thread, seq, ts, kind, payload FROM events
              WHERE kind IN ('user_msg', 'agent_text') ORDER BY thread, seq",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        self.db.execute_batch("BEGIN")?;
        let done = (|| {
            for row in rows {
                let (thread, seq, ts, kind, payload) = row?;
                if self.mark.get(&thread).is_some_and(|m| *m >= seq) {
                    continue;
                }
                let text = serde_json::from_str::<Value>(&payload)
                    .ok()
                    .and_then(|p| p["text"].as_str().map(String::from))
                    .filter(|t| !t.trim().is_empty());
                if let Some(text) = text {
                    let role = if kind == "user_msg" { "user" } else { "agent" };
                    self.add(main, (&thread, seq as u64, ts), role, &text)?;
                }
            }
            Ok(())
        })();
        match done {
            Ok(()) => self.db.execute_batch("COMMIT"),
            Err(e) => {
                let _ = self.db.execute_batch("ROLLBACK");
                self.mark.clear();
                let _ = self.load_marks();
                Err(e)
            }
        }
    }

    /// Forget a deleted thread.
    pub fn remove(&mut self, thread: &str) {
        for sql in [
            "DELETE FROM search WHERE thread = ?1",
            "DELETE FROM idx WHERE thread = ?1",
        ] {
            if self.db.execute(sql, [thread]).is_err() {
                self.dirty = true;
            }
        }
        self.mark.remove(thread);
        self.meta.remove(thread);
    }

    /// Best matches first, at most `limit * 20` rows (see `Hub::search`).
    fn query(&self, fts: &str, cwd: Option<&str>, rows: u32) -> rusqlite::Result<Vec<SearchHit>> {
        let mut st = self.db.prepare(
            "SELECT thread, seq, ts, role, snippet(search, 0, '«', '»', '…', 16), bm25(search), raw
               FROM search
              WHERE search MATCH ?1
                AND (?2 IS NULL OR cwd = ?2 OR project = ?2
                     OR substr(cwd, 1, length(?2) + 1) = ?2 || '/'
                     OR substr(project, 1, length(?2) + 1) = ?2 || '/')
              ORDER BY bm25(search) LIMIT ?3",
        )?;
        st.query_map(params![fts, cwd, rows], |r| {
            // Title and cwd are the thread's, filled in by the caller.
            Ok(SearchHit {
                thread_id: r.get(0)?,
                title: None,
                cwd: String::new(),
                seq: r.get::<_, i64>(1)? as u64,
                ts: r.get(2)?,
                role: r.get(3)?,
                snippet: unfold(&r.get::<_, String>(4)?, &r.get::<_, String>(6)?),
                // bm25 is smaller for a better match.
                score: -r.get::<_, f64>(5)?,
            })
        })?
        .collect()
    }
}

fn create_tables(db: &Connection) {
    let _ = db.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(
             text, thread UNINDEXED, seq UNINDEXED, ts UNINDEXED, role UNINDEXED,
             cwd UNINDEXED, project UNINDEXED, raw UNINDEXED,
             tokenize = 'unicode61 remove_diacritics 2');
         CREATE TABLE IF NOT EXISTS idx (thread TEXT PRIMARY KEY, seq INTEGER NOT NULL);",
    );
}

/// Letters that unicode61's `remove_diacritics` leaves alone (a stroke is no diacritic): `ł` is
/// indexed and searched as `l`, so `zazolc` finds `zażółć`. One char for one char, which is what
/// lets `unfold` give the snippet its real letters back.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ł' => 'l',
            'Ł' => 'L',
            'ø' => 'o',
            'Ø' => 'O',
            'đ' => 'd',
            'Đ' => 'D',
            c => c,
        })
        .collect()
}

/// `snippet` was cut from `fold(raw)` (and marked with «», …); the same cut of `raw`.
fn unfold(snippet: &str, raw: &str) -> String {
    let plain: String = snippet.chars().filter(|c| !"«»…".contains(*c)).collect();
    let Some(at) = fold(raw).find(&plain) else {
        return snippet.into();
    };
    let mut src = raw.chars().skip(fold(raw)[..at].chars().count());
    snippet
        .chars()
        .map(|c| {
            if "«»…".contains(c) {
                c
            } else {
                src.next().unwrap_or(c)
            }
        })
        .collect()
}

/// Every word of the user's text is a phrase (so no FTS operator or punctuation of theirs can
/// break the query), the last one also a prefix, and all of them have to match.
fn fts_query(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split_whitespace()
        .map(|w| format!("\"{}\"", fold(w).replace('"', "\"\"")))
        .collect();
    let (last, _) = words.split_last()?;
    let mut out = words[..words.len() - 1].join(" ");
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(last);
    out.push('*');
    Some(out)
}

impl Hub {
    /// Index a message that was just appended; `db` is the event log's connection, held by the caller.
    pub(super) fn index_event(&self, db: &Connection, ev: &Event) {
        let role = match ev.kind {
            EventKind::UserMsg => "user",
            EventKind::AgentText => "agent",
            _ => return,
        };
        let Some(text) = ev.payload["text"].as_str().filter(|t| !t.trim().is_empty()) else {
            return;
        };
        let mut ix = self.search.lock().unwrap();
        if ix.add(db, (&ev.thread, ev.seq, ev.ts), role, text).is_err() {
            ix.dirty = true;
        }
    }

    /// `search`: the threads whose messages match `query` (every word, the last as a prefix),
    /// best first, each with its best message. Words are matched whole, ignoring case and accents.
    pub fn search(&self, p: SearchParams) -> Result<Vec<SearchHit>> {
        let Some(fts) = fts_query(&p.query) else {
            return Ok(vec![]);
        };
        let limit = p.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let cwd = p
            .cwd
            .as_deref()
            .map(|c| c.trim_end_matches('/'))
            .filter(|c| !c.is_empty());
        // Several messages of one thread can match; the rows are cut after they are grouped by thread.
        let rows = limit * 20;
        let mut raw = None;
        for attempt in 0..2 {
            if attempt == 1 || self.search.lock().unwrap().dirty {
                let main = self.db.lock().unwrap();
                self.search.lock().unwrap().rebuild(&main)?;
            }
            match self.search.lock().unwrap().query(&fts, cwd, rows) {
                Ok(r) => {
                    raw = Some(r);
                    break;
                }
                Err(e) if attempt == 1 => return Err(e.into()),
                // The index is a cache: whatever went wrong with it, build it again.
                Err(_) => {}
            }
        }
        let mut seen = HashSet::new();
        let mut hits = vec![];
        for mut hit in raw.unwrap_or_default() {
            if hits.len() == limit as usize {
                break;
            }
            if !seen.insert(hit.thread_id.clone()) {
                continue;
            }
            let Ok(t) = self.thread(&hit.thread_id) else {
                continue;
            };
            (hit.title, hit.cwd) = (t.title, t.cwd);
            hits.push(hit);
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_fold_and_the_snippet_keeps_the_real_letters() {
        // Only the letters with a stroke: the rest is the tokenizer's (`remove_diacritics`).
        assert_eq!(fold("zażółć Łódź ørsted đ"), "zażólć Lódź orsted d");
        let raw = "dziś zażółć gęślą jaźń";
        assert_eq!(
            unfold("…dziś «zażólć» gęślą…", raw),
            "…dziś «zażółć» gęślą…"
        );
        assert_eq!(unfold("«gone»", raw), "«gone»");
    }

    #[test]
    fn the_query_is_always_valid_fts() {
        assert_eq!(fts_query("foo bar"), Some("\"foo\" \"bar\"*".into()));
        assert_eq!(fts_query(" a\"b "), Some("\"a\"\"b\"*".into()));
        assert_eq!(fts_query("   "), None);
        let db = Connection::open_in_memory().unwrap();
        create_tables(&db);
        for q in ["--", "a OR", "(", "\"", "x:y", "NEAR(a b)", "*", "ł ą"] {
            let f = fts_query(q).unwrap();
            let r: rusqlite::Result<i64> = db.query_row(
                "SELECT count(*) FROM search WHERE search MATCH ?1",
                [&f],
                |r| r.get(0),
            );
            assert!(r.is_ok(), "{q}: {r:?}");
        }
    }
}
