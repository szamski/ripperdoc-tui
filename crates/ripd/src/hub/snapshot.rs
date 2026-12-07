//! Undo that does not depend on the agent: the working tree of a thread is snapshotted before and
//! after every turn into a hidden git repository under ripd's home (`snapshots/<cwd hash>`, used
//! as `--git-dir` with the thread's cwd as `--work-tree`). A snapshot is a git tree id; only
//! `add -A` and `write-tree` ever write to that repository and its own index. The project's `.git`,
//! index, branches and stash are never touched, and its `.gitignore` files decide what is saved.
//! Every tree a row refers to is also kept reachable by a ref of its own (`refs/snap/<tree>`),
//! which is all that stops `git prune` from taking an object that a row still needs; refs go
//! when no row wants their tree any more.

use super::*;
use rip_proto::{
    SnapshotDiff, SnapshotEntry, SnapshotFile, SnapshotRestoreParams, SnapshotRestored,
};
use std::collections::HashMap;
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
/// What no snapshot holds, said with every restore (the work tree keeps these as they are).
const NOT_COVERED: &str = "git-ignored files, files over 2 MB and the contents of nested git repositories are not part of snapshots: changes to them are neither undone nor restored";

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

/// A snapshot row: id, tree before, tree after.
type Row = (i64, String, Option<String>);

/// One path of a diff between two trees; `link` when either side is a nested repository (a gitlink).
struct Change {
    file: SnapshotFile,
    link: bool,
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

    /// For what only touches refs and objects: the work tree is never looked at.
    fn bare(git_dir: PathBuf) -> Self {
        Self {
            work: git_dir.clone(),
            git_dir,
            skip: None,
        }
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
            // For `commit-tree`, whatever the user's config says.
            .env("GIT_AUTHOR_NAME", "ripd")
            .env("GIT_AUTHOR_EMAIL", "ripd@localhost")
            .env("GIT_COMMITTER_NAME", "ripd")
            .env("GIT_COMMITTER_EMAIL", "ripd@localhost")
            // No hook of the user's (global `core.hooksPath`) runs in our repository.
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
            ])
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
                // (Creating HEAD runs `reference-transaction` hooks too.) An empty template: no
                // sample hooks, nothing from the user's `init.templateDir`.
                .args(["-c", "core.hooksPath=/dev/null"])
                .args(["init", "-q", "--bare", "--template="])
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
        // Other checkouts of the project (agents' worktrees) are repositories of their own, and
        // ripd's own home, `worktrees/` included, is never part of anything.
        let mut lines: Vec<String> = vec!["**/.claude/worktrees/".into()];
        lines.extend(self.skip.iter().map(|s| exclude_line(s)));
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
        // A line of `info/exclude` cannot name a path with a line break: that one is added and taken
        // out of the index again.
        let (odd, big): (Vec<String>, Vec<String>) = paths
            .iter()
            .filter(|p| {
                std::fs::symlink_metadata(self.work.join(p))
                    .is_ok_and(|m| m.is_file() && m.len() > MAX_FILE)
            })
            .map(|p| p.to_string())
            .partition(|p| p.contains(['\n', '\r']));
        if !big.is_empty() {
            self.write_exclude(&big)?;
        }
        self.run(&["add", "-A"]).await?;
        if !odd.is_empty() {
            let nul: Vec<u8> = odd
                .iter()
                .flat_map(|p| [p.as_bytes(), b"\0"].concat())
                .collect();
            self.run_in(
                &[
                    "rm",
                    "-q",
                    "--cached",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                nul,
            )
            .await?;
        }
        Ok(Some(self.write_tree().await?))
    }

    /// The index as a tree, kept reachable.
    async fn write_tree(&self) -> Result<String> {
        let tree = String::from_utf8_lossy(&self.run(&["write-tree"]).await?)
            .trim()
            .to_string();
        self.anchor(&tree).await?;
        Ok(tree)
    }

    /// `refs/snap/<tree>` -> a commit of `tree`, made now (its date says how long the tree has
    /// been wanted). A failure fails the snapshot: a row must not rest on an unprotected tree.
    async fn anchor(&self, tree: &str) -> Result<()> {
        let commit = self
            .run(&["commit-tree", tree, "-m", "ripd snapshot"])
            .await?;
        let commit = String::from_utf8_lossy(&commit).trim().to_string();
        self.run(&["update-ref", &format!("refs/snap/{tree}"), &commit])
            .await?;
        Ok(())
    }

    /// Keeps the trees in `live` and lets go of the other anchored ones that no snapshot has
    /// asked for since `before` (unix seconds). Returns the trees in `live` whose objects are gone.
    async fn retain(&self, live: &HashSet<String>, before: i64) -> Result<HashSet<String>> {
        let out = self
            .run(&[
                "for-each-ref",
                "--format=%(refname)%09%(committerdate:unix)",
                "refs/snap",
            ])
            .await?;
        let mut anchored = HashSet::new();
        let mut drop = String::new();
        for line in String::from_utf8_lossy(&out).lines() {
            let Some((name, at)) = line.split_once('\t') else {
                continue;
            };
            let tree = name.trim_start_matches("refs/snap/");
            anchored.insert(tree.to_string());
            if !live.contains(tree) && at.parse::<i64>().is_ok_and(|at| at < before) {
                drop += &format!("delete {name}\n");
            }
        }
        if !drop.is_empty() {
            self.run_in(&["update-ref", "--stdin"], drop.into_bytes())
                .await?;
        }
        // A tree without a ref predates them: anchor it if all of it is still there.
        let mut gone = HashSet::new();
        for tree in live.iter().filter(|t| !anchored.contains(*t)) {
            let broken = !is_tree_id(tree)
                || self
                    .run(&["rev-list", "--objects", "--missing=print", tree])
                    .await
                    .map_or(true, |o| {
                        String::from_utf8_lossy(&o)
                            .lines()
                            .any(|l| l.starts_with('?'))
                    });
            if broken {
                gone.insert(tree.clone());
            } else {
                self.anchor(tree).await?;
            }
        }
        Ok(gone)
    }

    async fn files(&self, from: &str, to: &str) -> Result<Vec<SnapshotFile>> {
        Ok(self
            .changes(from, to)
            .await?
            .into_iter()
            .map(|c| c.file)
            .collect())
    }

    async fn changes(&self, from: &str, to: &str) -> Result<Vec<Change>> {
        let out = self
            .run(&["diff-tree", "-r", "-z", "--raw", "--no-renames", from, to])
            .await?;
        // `:<old mode> <new mode> <old id> <new id> <status>` NUL path NUL
        let mut parts = out
            .split(|b| *b == 0)
            .map(|p| String::from_utf8_lossy(p).into_owned());
        let mut changes = vec![];
        while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let [old, new, _, _, status] = f[..] else {
                continue;
            };
            changes.push(Change {
                file: SnapshotFile {
                    status: if status == "A" || status == "D" {
                        status.into()
                    } else {
                        "M".into()
                    },
                    path,
                },
                link: old == "160000" || new == "160000",
            });
        }
        Ok(changes)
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

    /// The snapshot rows (id, before, after) of every thread, by the hidden repository their
    /// thread's cwd maps to. Rows of a thread whose cwd is gone belong to no repository.
    fn rows_by_repo(&self) -> Result<HashMap<PathBuf, Vec<Row>>> {
        let rows: Vec<(i64, String, String, Option<String>)> = {
            let db = self.db.lock().unwrap();
            let mut st = db.prepare("SELECT id, thread, before, after FROM snapshots")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut repo_of: HashMap<String, Option<PathBuf>> = HashMap::new();
        let mut out: HashMap<PathBuf, Vec<_>> = HashMap::new();
        for (id, thread, before, after) in rows {
            let dir = repo_of.entry(thread.clone()).or_insert_with(|| {
                let t = self.thread(&thread).ok()?;
                Some(Shadow::new(&self.home, &t.cwd)?.git_dir)
            });
            if let Some(dir) = dir {
                out.entry(dir.clone())
                    .or_default()
                    .push((id, before, after));
            }
        }
        Ok(out)
    }

    /// The hidden repository a cwd uses, while the directory still exists.
    pub(super) fn snapshot_dir(&self, cwd: &str) -> Option<PathBuf> {
        Some(Shadow::new(&self.home, cwd)?.git_dir)
    }

    /// The trees the rows of a thread name.
    pub(super) fn snapshot_trees(&self, db: &Connection, id: &str) -> Result<HashSet<String>> {
        let mut st = db.prepare("SELECT before, after FROM snapshots WHERE thread = ?1")?;
        let mut out = HashSet::new();
        for r in st.query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })? {
            let (before, after) = r?;
            out.extend([Some(before), after].into_iter().flatten());
        }
        Ok(out)
    }

    /// After a thread's rows are gone: the refs of its `trees` that no other row wants go too (the
    /// objects with the next retention pass), and the whole repository when `whole` (its work
    /// tree is gone) and nothing else uses it.
    pub(super) async fn forget_snapshots(&self, dir: PathBuf, trees: HashSet<String>, whole: bool) {
        let Ok(mut rows) = self.rows_by_repo() else {
            return;
        };
        let live: HashSet<String> = rows
            .remove(&dir)
            .into_iter()
            .flatten()
            .flat_map(|(_, before, after)| [Some(before), after])
            .flatten()
            .collect();
        let _g = self.snap_lock.lock().await;
        if whole && live.is_empty() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let stale: String = trees
            .difference(&live)
            .filter(|t| is_tree_id(t))
            .map(|t| format!("delete refs/snap/{t}\n"))
            .collect();
        if !stale.is_empty()
            && let Err(e) = Shadow::bare(dir.clone())
                .run_in(&["update-ref", "--stdin"], stale.into_bytes())
                .await
        {
            eprintln!("ripd: dropping snapshot refs of {}: {e:#}", dir.display());
        }
    }

    /// Retention, once at start: the rows older than `KEEP_DAYS` go, and so do the objects of
    /// our hidden repositories (`<home>/snapshots/*`, never a project's own) that no row wants.
    /// A row's trees are kept reachable by refs (rows from before there were refs get theirs now;
    /// a row whose objects are gone is dropped, with a line in the log). Waits for a snapshot in flight.
    pub async fn prune_snapshots(&self) {
        let cutoff = now_ms() - KEEP_DAYS * 86_400_000;
        {
            let db = self.db.lock().unwrap();
            // The second: left behind by a thread deleted before its rows went with it.
            for r in [
                db.execute("DELETE FROM snapshots WHERE ts < ?1", [cutoff]),
                db.execute(
                    "DELETE FROM snapshots WHERE thread NOT IN (SELECT id FROM threads)",
                    [],
                ),
            ] {
                if let Err(e) = r {
                    eprintln!("ripd: pruning the snapshot rows: {e}");
                }
            }
        }
        // Without knowing what the rows want nothing is let go.
        let mut rows = match self.rows_by_repo() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("ripd: reading the snapshot rows: {e:#}");
                return;
            }
        };
        let dirs: Vec<PathBuf> = std::fs::read_dir(self.home.join("snapshots"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|d| d.path())
            .filter(|d| d.join("HEAD").is_file())
            .collect();
        for dir in &dirs {
            let _g = self.snap_lock.lock().await;
            let mine = rows.remove(dir).unwrap_or_default();
            let live: HashSet<String> = mine
                .iter()
                .flat_map(|(_, before, after)| [Some(before.clone()), after.clone()])
                .flatten()
                .collect();
            let sh = Shadow::bare(dir.clone());
            match tokio::time::timeout(TIMEOUT, sh.retain(&live, cutoff / 1000)).await {
                Ok(Ok(gone)) => self.drop_rows(
                    mine.iter().filter(|(_, b, a)| {
                        gone.contains(b) || a.as_ref().is_some_and(|a| gone.contains(a))
                    }),
                    dir,
                ),
                Ok(Err(e)) => {
                    eprintln!("ripd: snapshot refs of {}: {e:#}", dir.display());
                    continue;
                }
                Err(_) => {
                    eprintln!("ripd: snapshot refs of {} timed out", dir.display());
                    continue;
                }
            }
            let prune = tokio::process::Command::new("git")
                .arg("--git-dir")
                .arg(dir)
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
        // Rows of a repository that is not there any more have nothing to restore from.
        for (dir, rows) in rows {
            self.drop_rows(rows.iter(), &dir);
        }
    }

    fn drop_rows<'a>(&self, rows: impl Iterator<Item = &'a Row>, dir: &Path) {
        let db = self.db.lock().unwrap();
        for (id, before, _) in rows {
            eprintln!(
                "ripd: snapshot {id} ({}): its files are gone from {}; row dropped",
                &before[..before.len().min(12)],
                dir.display()
            );
            let _ = db.execute("DELETE FROM snapshots WHERE id = ?1", [id]);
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
    /// work tree as it is now. Turn 0 is everything since the thread's first snapshot: from the
    /// state before its first turn to where its newest turn or restore left the files.
    pub async fn snapshots_diff(&self, id: &str, turn: u64) -> Result<SnapshotDiff> {
        let e = if turn == 0 {
            let all = self.snapshots_list(id)?;
            let first = all
                .iter()
                .find(|e| e.kind == "turn")
                .ok_or_else(|| anyhow!("no snapshots for this thread"))?;
            SnapshotEntry {
                after: all.last().and_then(|e| e.after.clone()),
                ..first.clone()
            }
        } else {
            self.turn_entry(id, turn)?
        };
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
        // Waiting is over: a turn without its end snapshot (still being taken, or it failed)
        // would make "what the agent left" its start, and the restore would report success
        // while putting back nothing, or part of it.
        if self
            .snapshots_list(&p.thread)?
            .last()
            .is_some_and(|e| e.kind == "turn" && e.after.is_none())
        {
            bail!("the snapshot of the last turn is not finished; try again");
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
        let (links, files): (Vec<Change>, Vec<Change>) = sh
            .changes(&safety, &target)
            .await?
            .into_iter()
            .filter(|c| mine.contains(&c.file.path))
            .partition(|c| c.link);
        let files: Vec<SnapshotFile> = files.into_iter().map(|c| c.file).collect();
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
        // A nested repository is not in a snapshot, only the commit it was at: nothing here puts
        // one back (or takes one away), and one that is gone stops the restore.
        let mut warnings = vec![NOT_COVERED.to_string()];
        for c in &links {
            warnings.push(format!(
                "{}: nested git repository, {}",
                c.file.path,
                match c.file.status.as_str() {
                    "A" => "deleted since, and its files are not in any snapshot",
                    "D" => "created since, left alone",
                    _ => "at another commit, left alone",
                }
            ));
        }
        let skipped: Vec<String> = links.iter().map(|c| c.file.path.clone()).collect();
        let lost = links.iter().any(|c| c.file.status == "A");
        if (!conflicts.is_empty() || lost) && !p.force {
            return Ok(SnapshotRestored {
                restored: false,
                conflicts,
                files: vec![],
                safety,
                skipped,
                warnings,
            });
        }
        if files.is_empty() {
            return Ok(SnapshotRestored {
                restored: true,
                conflicts,
                files,
                safety,
                skipped,
                warnings,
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
        // The index is `safety` right now; these two keep it equal to the work tree. What goes
        // is removed first: a directory that became a file (or a link) has to be out of the way
        // before what was in it, or the other way round, can be put back.
        let (put, gone) = (nul(false), nul(true));
        let done: Result<()> = async {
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
            Ok(())
        }
        .await;
        // What is in the work tree now, whether or not everything went through.
        let after = match &done {
            Ok(()) => sh.write_tree().await?,
            Err(_) => match sh.snapshot().await {
                Ok(Some(tree)) => tree,
                _ => safety.clone(),
            },
        };
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO snapshots (thread, kind, turn, before, after, ts) VALUES (?1, 'restore', ?2, ?3, ?4, ?5)",
            params![p.thread, turn.map(|t| t as i64), safety, after, now_ms()],
        )?;
        if let Err(e) = done {
            let message = format!(
                "restore stopped halfway ({e}); the files are as they are now; undo what was done with the snapshot {safety}"
            );
            self.append(&db, &p.thread, EventKind::Info, json!({"message": message}))?;
            bail!("{message}");
        }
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
            skipped,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests;
