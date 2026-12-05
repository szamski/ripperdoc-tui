//! Undo that does not depend on the agent: the working tree of a thread is snapshotted before and
//! after every turn into a hidden git repository under ripd's home (`snapshots/<cwd hash>`, used
//! as `--git-dir` with the thread's cwd as `--work-tree`). A snapshot is a git tree id; only
//! `add -A` and `write-tree` ever write to that repository and its own index. The project's `.git`,
//! index, branches and stash are never touched, and its `.gitignore` files decide what is saved.

use super::*;
use rip_proto::{
    SnapshotDiff, SnapshotEntry, SnapshotFile, SnapshotRestoreParams, SnapshotRestored,
};
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A cwd with more files than this (not ignored by git) is not worth a snapshot per turn.
const MAX_FILES: usize = 50_000;
/// Untracked files above this size are left out, like a build artefact nobody wants back.
const MAX_FILE: u64 = 2 * 1024 * 1024;
const DIFF_MAX: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(120);
/// Snapshots older than this are forgotten: their rows, and the trees nothing refers to.
const KEEP_DAYS: i64 = 30;

fn fnv64(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A line of `info/exclude` that matches exactly this path (relative to the work tree).
fn exclude_line(path: &str) -> String {
    let mut s = String::from("/");
    for c in path.chars() {
        if "\\*?[]!# ".contains(c) {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

struct Shadow {
    git_dir: PathBuf,
    work: PathBuf,
    /// ripd's own home when it lies inside the work tree: it is never part of a snapshot.
    skip: Option<String>,
}

impl Shadow {
    /// `None` for a cwd that is not worth snapshotting: not a directory, or the root or home.
    fn new(home: &Path, cwd: &str) -> Option<Self> {
        let work = Path::new(cwd).canonicalize().ok()?;
        let too_broad = work == Path::new("/")
            || std::env::var_os("HOME")
                .and_then(|h| Path::new(&h).canonicalize().ok())
                .is_some_and(|h| h == work);
        if !work.is_dir() || too_broad {
            return None;
        }
        let name = work
            .file_name()
            .map_or_else(|| "root".into(), |n| slugify(&n.to_string_lossy()));
        let git_dir = home.join("snapshots").join(format!(
            "{name}-{:016x}",
            fnv64(&work.display().to_string())
        ));
        let skip = home
            .canonicalize()
            .ok()
            .and_then(|h| h.strip_prefix(&work).ok().map(|r| r.display().to_string()))
            .filter(|r| !r.is_empty());
        Some(Self {
            git_dir,
            work,
            skip,
        })
    }

    fn cmd(&self) -> tokio::process::Command {
        let mut c = tokio::process::Command::new("git");
        // What the user's shell exports for their own repository must not redirect ours.
        for v in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
        ] {
            c.env_remove(v);
        }
        c.env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            // Bytes in, the same bytes out: no end-of-line or sparse-checkout setting of the user.
            .args(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false"])
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.sparseCheckout=false",
            ])
            .args(["-c", "core.quotePath=false", "-c", "gc.auto=0"])
            .arg("--literal-pathspecs")
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.work)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        c
    }

    async fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.run_in(args, vec![]).await
    }

    async fn run_in(&self, args: &[&str], input: Vec<u8>) -> Result<Vec<u8>> {
        let mut child = self
            .cmd()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("running git")?;
        let mut stdin = child.stdin.take().context("git stdin")?;
        // Fed meanwhile: git may fill its output pipe before it has read all of its input.
        let feed = tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
        });
        let o = child.wait_with_output().await.context("running git")?;
        let _ = feed.await;
        if !o.status.success() {
            bail!(
                "git {}: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&o.stderr).trim()
            );
        }
        Ok(o.stdout)
    }

    async fn ensure(&self) -> Result<()> {
        if !self.git_dir.join("HEAD").exists() {
            std::fs::create_dir_all(&self.git_dir)?;
            let o = tokio::process::Command::new("git")
                .args(["init", "-q", "--bare"])
                .arg(&self.git_dir)
                .stdin(Stdio::null())
                .output()
                .await
                .context("running git")?;
            if !o.status.success() {
                bail!("git init: {}", String::from_utf8_lossy(&o.stderr).trim());
            }
            // Unreferenced trees are all there is to a snapshot: nothing may prune them.
            self.run(&["config", "gc.pruneExpire", "never"]).await?;
        }
        let info = self.git_dir.join("info");
        std::fs::create_dir_all(&info)?;
        // Beats the project's .gitattributes: no filter (LFS, ...) runs and nothing is converted.
        std::fs::write(info.join("attributes"), "* -text -filter -ident\n")?;
        Ok(())
    }

    fn write_exclude(&self, big: &[String]) -> Result<()> {
        let mut lines: Vec<String> = self.skip.iter().map(|s| exclude_line(s)).collect();
        lines.extend(big.iter().map(|p| exclude_line(p)));
        Ok(std::fs::write(
            self.git_dir.join("info/exclude"),
            lines.join("\n") + "\n",
        )?)
    }

    /// The tree id of the work tree as it is now; `None` when it has too many files.
    async fn snapshot(&self) -> Result<Option<String>> {
        self.ensure().await?;
        self.write_exclude(&[])?;
        let list = self
            .run(&[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .await?;
        let paths: Vec<&str> = list
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .filter_map(|p| std::str::from_utf8(p).ok())
            .collect();
        if paths.len() > MAX_FILES {
            return Ok(None);
        }
        let big: Vec<String> = paths
            .iter()
            .filter(|p| {
                std::fs::symlink_metadata(self.work.join(p))
                    .is_ok_and(|m| m.is_file() && m.len() > MAX_FILE)
            })
            .map(|p| p.to_string())
            .collect();
        if !big.is_empty() {
            self.write_exclude(&big)?;
        }
        self.run(&["add", "-A"]).await?;
        let tree = self.run(&["write-tree"]).await?;
        Ok(Some(String::from_utf8_lossy(&tree).trim().to_string()))
    }

    async fn files(&self, from: &str, to: &str) -> Result<Vec<SnapshotFile>> {
        let out = self
            .run(&[
                "diff-tree",
                "-r",
                "-z",
                "--name-status",
                "--no-renames",
                from,
                to,
            ])
            .await?;
        let mut parts = out
            .split(|b| *b == 0)
            .map(|p| String::from_utf8_lossy(p).into_owned());
        let mut files = vec![];
        while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            files.push(SnapshotFile {
                status: if status == "A" || status == "D" {
                    status
                } else {
                    "M".into()
                },
                path,
            });
        }
        Ok(files)
    }

    /// The unified diff, read up to `DIFF_MAX` bytes (then git is stopped).
    async fn diff(&self, from: &str, to: &str) -> Result<(String, bool)> {
        let mut child = self
            .cmd()
            .args([
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-renames",
            ])
            .args([from, to])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("running git")?;
        let mut buf = vec![];
        let mut out = child.stdout.take().context("git stdout")?;
        (&mut out)
            .take(DIFF_MAX as u64 + 1)
            .read_to_end(&mut buf)
            .await?;
        let truncated = buf.len() > DIFF_MAX;
        if truncated {
            let _ = child.kill().await;
            buf.truncate(DIFF_MAX);
        }
        let _ = child.wait().await;
        Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
    }
}

fn is_tree_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Hub {
    fn snapshots_on(&self) -> bool {
        rip_proto::config_value(&self.home, "snapshots").as_deref() != Some("off")
    }

    fn shadow(&self, t: &Thread) -> Result<Shadow> {
        Shadow::new(&self.home, &t.cwd)
            .ok_or_else(|| anyhow!("cannot snapshot {} (not a directory, or too broad)", t.cwd))
    }

    /// Snapshot a thread's work tree just before a message starts a turn (`steer`: or goes into
    /// the one in flight), so the agent has not touched anything yet. `None` when snapshots are
    /// off, the message will not start a turn, or the directory is not worth it; a failure only
    /// costs the undo of that turn, never the turn.
    pub(super) async fn snap_before(&self, id: &str, steer: bool) -> Option<String> {
        if !self.snapshots_on() {
            return None;
        }
        let t = self.thread(id).ok()?;
        let busy = matches!(t.state, State::Running | State::AwaitingApproval);
        if busy && !steer {
            return None;
        }
        let sh = Shadow::new(&self.home, &t.cwd)?;
        let _g = self.snap_lock.lock().await;
        match tokio::time::timeout(TIMEOUT, sh.snapshot()).await {
            Ok(Ok(tree)) => tree,
            Ok(Err(e)) => {
                eprintln!("ripd: snapshot of {}: {e:#}", t.cwd);
                None
            }
            Err(_) => {
                eprintln!("ripd: snapshot of {} timed out", t.cwd);
                None
            }
        }
    }

    /// Number of the turn that the thread's newest user message started.
    fn turn_count(db: &Connection, id: &str) -> Result<u64> {
        let n: i64 = db.query_row(
            "SELECT COUNT(*) FROM events WHERE thread = ?1 AND kind = 'user_msg'",
            [id],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    /// The turn the thread just started has this tree as its state before; the turn before it,
    /// if it never got an end (a steer cut it short), ends here. Called with both locks of `start_turn`.
    pub(super) fn record_before(&self, db: &Connection, id: &str, tree: &str) -> Result<()> {
        let turn = Self::turn_count(db, id)?;
        db.execute(
            "UPDATE snapshots SET after = ?3 WHERE thread = ?1 AND kind = 'turn' AND turn < ?2 AND after IS NULL",
            params![id, turn as i64, tree],
        )?;
        db.execute(
            "INSERT INTO snapshots (thread, kind, turn, before, ts) VALUES (?1, 'turn', ?2, ?3, ?4)",
            params![id, turn as i64, tree, now_ms()],
        )?;
        Ok(())
    }

    /// `record_before` for a turn that already started, which it must not fail.
    pub(super) fn snap_recorded(&self, db: &Connection, id: &str, tree: Option<&str>) {
        if let Some(tree) = tree
            && let Err(e) = self.record_before(db, id, tree)
        {
            eprintln!("ripd: recording the snapshot of {id}: {e:#}");
        }
    }

    /// A turn ended: have its state after it taken in the background. Called under the db lock.
    pub(super) fn snap_after(&self, db: &Connection, id: &str) {
        if !self.snapshots_on() {
            return;
        }
        if let Ok(turn) = Self::turn_count(db, id) {
            self.snap_pending.fetch_add(1, Ordering::SeqCst);
            let _ = self.snap.send((id.into(), turn));
        }
    }

    /// The task behind `snap_after`.
    pub(super) async fn snapshot_after(&self, id: &str, turn: u64) {
        let open: Option<()> = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT 1 FROM snapshots WHERE thread = ?1 AND kind = 'turn' AND turn = ?2 AND after IS NULL",
                params![id, turn as i64],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten();
        let (Some(()), Ok(t)) = (open, self.thread(id)) else {
            return;
        };
        let Some(sh) = Shadow::new(&self.home, &t.cwd) else {
            return;
        };
        let tree = {
            let _g = self.snap_lock.lock().await;
            tokio::time::timeout(TIMEOUT, sh.snapshot()).await
        };
        match tree {
            Ok(Ok(Some(tree))) => {
                let _ = self.db.lock().unwrap().execute(
                    "UPDATE snapshots SET after = ?3 WHERE thread = ?1 AND kind = 'turn' AND turn = ?2 AND after IS NULL",
                    params![id, turn as i64, tree],
                );
            }
            Ok(Ok(None)) => {}
            Ok(Err(e)) => eprintln!("ripd: snapshot of {}: {e:#}", t.cwd),
            Err(_) => eprintln!("ripd: snapshot of {} timed out", t.cwd),
        }
    }

    /// Retention, once at start: the rows older than `KEEP_DAYS` go, and so do the objects of
    /// our hidden repositories (`<home>/snapshots/*`, never a project's own) that nothing
    /// refers to and nobody wrote or reused for as long. Waits for a snapshot in flight.
    pub async fn prune_snapshots(&self) {
        let cutoff = now_ms() - KEEP_DAYS * 86_400_000;
        if let Err(e) = self
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM snapshots WHERE ts < ?1", [cutoff])
        {
            eprintln!("ripd: pruning the snapshot rows: {e}");
        }
        let Ok(dirs) = std::fs::read_dir(self.home.join("snapshots")) else {
            return;
        };
        for dir in dirs.flatten().map(|d| d.path()) {
            if !dir.join("HEAD").is_file() {
                continue;
            }
            let _g = self.snap_lock.lock().await;
            let prune = tokio::process::Command::new("git")
                .arg("--git-dir")
                .arg(&dir)
                .args(["prune", &format!("--expire={KEEP_DAYS}.days.ago")])
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output();
            match tokio::time::timeout(TIMEOUT, prune).await {
                Ok(Ok(o)) if o.status.success() => {}
                Ok(Ok(o)) => eprintln!(
                    "ripd: pruning {}: {}",
                    dir.display(),
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
                Ok(Err(e)) => eprintln!("ripd: pruning {}: {e}", dir.display()),
                Err(_) => eprintln!("ripd: pruning {} timed out", dir.display()),
            }
        }
    }

    /// `snapshots.list`: oldest first.
    pub fn snapshots_list(&self, id: &str) -> Result<Vec<SnapshotEntry>> {
        let db = self.db.lock().unwrap();
        load(&db, id)?;
        let mut st = db.prepare(
            "SELECT id, kind, turn, before, after, ts FROM snapshots WHERE thread = ?1 ORDER BY id",
        )?;
        let rows = st.query_map([id], |r| {
            Ok(SnapshotEntry {
                id: r.get::<_, i64>(0)? as u64,
                kind: r.get(1)?,
                turn: r.get::<_, Option<i64>>(2)?.map(|t| t as u64),
                before: r.get(3)?,
                after: r.get(4)?,
                ts: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn turn_entry(&self, id: &str, turn: u64) -> Result<SnapshotEntry> {
        self.snapshots_list(id)?
            .into_iter()
            .rfind(|e| e.kind == "turn" && e.turn == Some(turn))
            .ok_or_else(|| anyhow!("no snapshot for turn {turn} of this thread"))
    }

    /// `snapshots.diff`: what the turn changed. A turn that has not ended is compared with the
    /// work tree as it is now.
    pub async fn snapshots_diff(&self, id: &str, turn: u64) -> Result<SnapshotDiff> {
        let e = self.turn_entry(id, turn)?;
        let sh = self.shadow(&self.thread(id)?)?;
        let _g = self.snap_lock.lock().await;
        let to = match e.after {
            Some(a) => a,
            None => tokio::time::timeout(TIMEOUT, sh.snapshot())
                .await
                .map_err(|_| anyhow!("snapshot timed out"))??
                .ok_or_else(|| anyhow!("too many files to snapshot"))?,
        };
        let files = sh.files(&e.before, &to).await?;
        let (diff, truncated) = sh.diff(&e.before, &to).await?;
        Ok(SnapshotDiff {
            turn,
            files,
            diff,
            truncated,
        })
    }

    /// `snapshots.restore`: the files the agent changed since the state before `turn` (or `tree`)
    /// go back to how they were then; the user's edits to other files stay. The current state is
    /// snapshotted first (`safety`, which undoes the restore). Files edited outside the agent
    /// after its last turn that the restore would overwrite are reported, and nothing is touched,
    /// unless `force`.
    pub async fn snapshots_restore(&self, p: SnapshotRestoreParams) -> Result<SnapshotRestored> {
        let t = self.thread(&p.thread)?;
        if matches!(t.state, State::Running | State::AwaitingApproval) {
            bail!("thread is busy ({:?})", t.state);
        }
        let known = self.snapshots_list(&p.thread)?;
        let (target, turn) = match (p.turn, &p.tree) {
            (Some(n), None) => (self.turn_entry(&p.thread, n)?.before, Some(n)),
            (None, Some(tree)) => {
                let ok = is_tree_id(tree)
                    && known
                        .iter()
                        .any(|e| e.before == *tree || e.after.as_deref() == Some(tree));
                if !ok {
                    bail!("not a snapshot of this thread: {tree}");
                }
                (tree.clone(), None)
            }
            _ => bail!("give exactly one of turn and tree"),
        };
        let sh = self.shadow(&t)?;
        // The snapshot after the turn that just ended says what the agent left behind.
        for _ in 0..500 {
            if self.snap_pending.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _g = self.snap_lock.lock().await;
        if matches!(
            self.thread(&p.thread)?.state,
            State::Running | State::AwaitingApproval
        ) {
            bail!("thread is busy");
        }
        let safety = tokio::time::timeout(TIMEOUT, sh.snapshot())
            .await
            .map_err(|_| anyhow!("snapshot timed out"))??
            .ok_or_else(|| anyhow!("too many files to snapshot"))?;
        // What the agent last left: the end of its newest turn (or restore), else its start.
        let known = self.snapshots_list(&p.thread)?;
        let Some(agent) = known
            .last()
            .map(|e| e.after.clone().unwrap_or_else(|| e.before.clone()))
        else {
            bail!("no snapshots for this thread");
        };
        // Only what the agent changed since the target is put back: the user's own edits to other
        // files stay. Of those, what was edited outside the agent after its last turn is a conflict.
        let mine: HashSet<String> = sh
            .files(&target, &agent)
            .await?
            .into_iter()
            .map(|f| f.path)
            .collect();
        let files: Vec<SnapshotFile> = sh
            .files(&safety, &target)
            .await?
            .into_iter()
            .filter(|f| mine.contains(&f.path))
            .collect();
        let outside: HashSet<String> = sh
            .files(&agent, &safety)
            .await?
            .into_iter()
            .map(|f| f.path)
            .collect();
        let conflicts: Vec<String> = files
            .iter()
            .filter(|f| outside.contains(&f.path))
            .map(|f| f.path.clone())
            .collect();
        if !conflicts.is_empty() && !p.force {
            return Ok(SnapshotRestored {
                restored: false,
                conflicts,
                files: vec![],
                safety,
            });
        }
        if files.is_empty() {
            return Ok(SnapshotRestored {
                restored: true,
                conflicts,
                files,
                safety,
            });
        }
        let nul = |deleted: bool| {
            let mut v: Vec<u8> = vec![];
            for f in files.iter().filter(|f| (f.status == "D") == deleted) {
                v.extend(f.path.as_bytes());
                v.push(0);
            }
            v
        };
        // The index is `safety` right now; these two keep it equal to the work tree.
        let (put, gone) = (nul(false), nul(true));
        if !put.is_empty() {
            sh.run_in(
                &[
                    "checkout",
                    &target,
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                put,
            )
            .await?;
        }
        if !gone.is_empty() {
            sh.run_in(
                &[
                    "rm",
                    "-q",
                    "-f",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                gone,
            )
            .await?;
        }
        let after = String::from_utf8_lossy(&sh.run(&["write-tree"]).await?)
            .trim()
            .to_string();
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO snapshots (thread, kind, turn, before, after, ts) VALUES (?1, 'restore', ?2, ?3, ?4, ?5)",
            params![p.thread, turn.map(|t| t as i64), safety, after, now_ms()],
        )?;
        let what = turn.map_or_else(
            || "an earlier snapshot".into(),
            |n| format!("before turn {n}"),
        );
        self.append(
            &db,
            &p.thread,
            EventKind::Info,
            json!({"message": format!("restored {} file(s) to how they were {what}", files.len())}),
        )?;
        Ok(SnapshotRestored {
            restored: true,
            conflicts,
            files,
            safety,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pruning_forgets_old_rows_and_unreferenced_objects_only() {
        let dir = std::env::temp_dir().join(format!("snap-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let repo = dir.join("snapshots/x-1");
        std::fs::create_dir_all(&repo).unwrap();
        std::process::Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&repo)
            .status()
            .unwrap();
        let object = |content: &str, age_days: u64| {
            let mut c = std::process::Command::new("git")
                .arg("--git-dir")
                .arg(&repo)
                .args(["hash-object", "-w", "--stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            std::io::Write::write_all(&mut c.stdin.take().unwrap(), content.as_bytes()).unwrap();
            let id = String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap();
            let id = id.trim();
            let path = repo.join("objects").join(&id[..2]).join(&id[2..]);
            let at = std::time::SystemTime::now() - Duration::from_secs(age_days * 86_400);
            // (Objects are read-only files; the owner may still set their times.)
            std::fs::File::open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
            path
        };
        let (old, young) = (object("old", 40), object("young", 5));
        {
            let db = hub.db.lock().unwrap();
            for (id, days) in [("old", 40), ("young", 5)] {
                db.execute(
                    "INSERT INTO snapshots (thread, kind, turn, before, ts) VALUES (?1, 'turn', 1, 'x', ?2)",
                    params![id, now_ms() - days * 86_400_000],
                )
                .unwrap();
            }
        }
        hub.prune_snapshots().await;
        assert!(!old.exists() && young.exists());
        let left: Vec<String> = hub
            .db
            .lock()
            .unwrap()
            .prepare("SELECT thread FROM snapshots")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(left, ["young"]);
    }
}
