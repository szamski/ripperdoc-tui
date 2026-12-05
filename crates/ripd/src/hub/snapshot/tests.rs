//! The undo's safety rules, on a `Hub` driven without an agent: each "turn" is the snapshot before,
//! a user message, an edit made by the test, and the snapshot after, the way `start_turn` does them.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

const DAY: i64 = 86_400;

struct Rig {
    root: PathBuf,
    hub: Arc<Hub>,
    proj: PathBuf,
}

impl Rig {
    async fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("snap-{name}-{}", uuid::Uuid::new_v4()));
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let root = root.canonicalize().unwrap();
        Self {
            hub: Hub::open(&root.join("ripd.db")).unwrap(),
            proj: root.join("proj"),
            root,
        }
    }

    async fn thread(&self) -> String {
        self.hub
            .create(rip_proto::CreateParams {
                provider: Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd: self.proj.display().to_string(),
                prompt: None,
                worktree: None,
                parent: None,
            })
            .await
            .unwrap()
            .id
    }

    fn shadow(&self) -> Shadow {
        Shadow::new(&self.root, &self.proj.display().to_string()).unwrap()
    }

    /// One turn of thread `id`; `edit` is what the agent does to the work tree.
    async fn turn(&self, id: &str, edit: impl FnOnce(&Path)) {
        let tree = self.hub.snap_before(id, false).await.unwrap();
        self.hub
            .emit(id, EventKind::UserMsg, json!({"text": "go"}))
            .unwrap();
        let n = {
            let db = self.hub.db.lock().unwrap();
            self.hub.record_before(&db, id, &tree).unwrap();
            Hub::turn_count(&db, id).unwrap()
        };
        edit(&self.proj);
        self.hub.snapshot_after(id, n).await;
    }

    async fn restore(&self, id: &str, turn: u64, force: bool) -> Result<SnapshotRestored> {
        self.hub
            .snapshots_restore(SnapshotRestoreParams {
                thread: id.into(),
                turn: Some(turn),
                tree: None,
                force,
            })
            .await
    }

    fn rows(&self, id: &str) -> Vec<SnapshotEntry> {
        self.hub.snapshots_list(id).unwrap()
    }

    async fn git(&self, args: &[&str]) -> Result<String> {
        let o = self.shadow().run(args).await?;
        Ok(String::from_utf8_lossy(&o).trim().to_string())
    }

    /// The trees that have a ref.
    async fn anchored(&self) -> HashSet<String> {
        self.git(&["for-each-ref", "--format=%(refname)", "refs/snap"])
            .await
            .unwrap()
            .lines()
            .map(|l| l.trim_start_matches("refs/snap/").to_string())
            .collect()
    }

    /// Makes every object in the hidden repository `days` old.
    fn age_objects(&self, days: i64) {
        fn walk(dir: &Path, at: std::time::SystemTime) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, at);
                } else {
                    std::fs::File::open(&p).unwrap().set_modified(at).unwrap();
                }
            }
        }
        let at = std::time::SystemTime::now() - Duration::from_secs(days as u64 * 86_400);
        walk(&self.shadow().git_dir.join("objects"), at);
    }

    /// Re-dates the ref of `tree` (what a snapshot of it `days` ago would have left).
    async fn age_ref(&self, tree: &str, days: i64) {
        let at = format!("@{} +0000", now_ms() / 1000 - days * DAY);
        let c = Command::new("git")
            .arg("--git-dir")
            .arg(self.shadow().git_dir)
            .args(["commit-tree", tree, "-m", "old"])
            .envs([
                ("GIT_AUTHOR_NAME", "t"),
                ("GIT_AUTHOR_EMAIL", "t@t"),
                ("GIT_COMMITTER_NAME", "t"),
                ("GIT_COMMITTER_EMAIL", "t@t"),
            ])
            .env("GIT_COMMITTER_DATE", at)
            .output()
            .unwrap();
        let c = String::from_utf8(c.stdout).unwrap();
        self.git(&["update-ref", &format!("refs/snap/{tree}"), c.trim()])
            .await
            .unwrap();
    }
}

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

fn write(dir: &Path, name: &str, text: &str) {
    let p = dir.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn sh(dir: &Path, cmd: &str) {
    let o = Command::new("sh")
        .args(["-c", cmd])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{cmd}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn nested_repo(dir: &Path, name: &str) {
    sh(
        dir,
        &format!(
            "git init -q {name} && cd {name} && echo kept > n.txt && git add n.txt \
             && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m n && echo wip > uncommitted.txt"
        ),
    );
}

#[tokio::test]
async fn retention_never_takes_an_object_a_live_row_needs() {
    // The file is stable for a month: its blob is old and a later snapshot only reuses it. When
    // the agent edits the file, the old state is referenced by its row alone.
    let r = Rig::new("keep").await;
    let id = r.thread().await;
    write(&r.proj, "f.txt", "v1\n");
    r.turn(&id, |p| {
        r.age_objects(40);
        write(p, "f.txt", "v2\n");
    })
    .await;
    r.hub.prune_snapshots().await;
    let got = r.restore(&id, 1, false).await.unwrap();
    assert!(got.restored, "{got:?}");
    assert_eq!(read(r.proj.join("f.txt")).as_deref(), Some("v1\n"));
    // ...and the restore's own safety snapshot survives the next retention just as well.
    r.age_objects(40);
    r.hub.prune_snapshots().await;
    let undone = r
        .hub
        .snapshots_restore(SnapshotRestoreParams {
            thread: id.clone(),
            turn: None,
            tree: Some(got.safety),
            force: false,
        })
        .await
        .unwrap();
    assert_eq!(
        read(r.proj.join("f.txt")).as_deref(),
        Some("v2\n"),
        "{undone:?}"
    );
}

#[tokio::test]
async fn retention_forgets_old_rows_and_what_only_they_wanted() {
    let r = Rig::new("forget").await;
    let id = r.thread().await;
    write(&r.proj, "old.txt", "only in the first state\n");
    r.turn(&id, |p| {
        std::fs::remove_file(p.join("old.txt")).unwrap();
        write(p, "a.txt", "1\n");
    })
    .await;
    r.turn(&id, |p| write(p, "a.txt", "2\n")).await;
    let rows = r.rows(&id);
    let first = rows[0].before.clone();
    // Row 1 is 40 days old, and so is everything that only it holds.
    r.hub
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE snapshots SET ts = ?1 WHERE id = ?2",
            params![now_ms() - 40 * DAY * 1000, rows[0].id as i64],
        )
        .unwrap();
    r.age_ref(&first, 40).await;
    r.age_objects(40);
    r.hub.prune_snapshots().await;

    assert_eq!(r.rows(&id).len(), 1);
    assert!(r.git(&["cat-file", "-e", &first]).await.is_err());
    assert!(!r.anchored().await.contains(&first));
    // The young row is whole: back to a=1.
    let got = r.restore(&id, 2, false).await.unwrap();
    assert!(got.restored);
    assert_eq!(read(r.proj.join("a.txt")).as_deref(), Some("1\n"));
}

#[tokio::test]
async fn rows_from_before_there_were_refs_get_one_or_are_dropped() {
    let r = Rig::new("migrate").await;
    let id = r.thread().await;
    write(&r.proj, "keep.txt", "k\n");
    r.turn(&id, |p| write(p, "a.txt", "1\n")).await;
    r.turn(&id, |p| write(p, "a.txt", "2\n")).await;
    r.turn(&id, |p| write(p, "ghost.txt", "ghost\n")).await;
    r.turn(&id, |p| write(p, "ghost.txt", "other\n")).await;
    // As a database of an older ripd: no refs, and one blob that its retention already took.
    for name in r.anchored().await {
        r.git(&["update-ref", "-d", &format!("refs/snap/{name}")])
            .await
            .unwrap();
    }
    let ghost = {
        let o = Command::new("sh")
            .current_dir(&r.proj)
            .args(["-c", "printf 'ghost\\n' | git hash-object --stdin"])
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    };
    std::fs::remove_file(
        r.shadow()
            .git_dir
            .join("objects")
            .join(&ghost[..2])
            .join(&ghost[2..]),
    )
    .unwrap();
    // A row of a work tree that is not there at all.
    r.hub
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO snapshots (thread, kind, turn, before, ts) VALUES (?1, 'turn', 9, ?2, ?3)",
            params![id, "0".repeat(40), now_ms()],
        )
        .unwrap();
    assert_eq!(r.rows(&id).len(), 5);
    r.hub.prune_snapshots().await;

    // Rows 3 and 4 name the tree with the missing blob, row 5 a tree that never was.
    let left: Vec<u64> = r.rows(&id).iter().filter_map(|e| e.turn).collect();
    assert_eq!(left, [1, 2]);
    let anchored = r.anchored().await;
    for e in r.rows(&id) {
        assert!(anchored.contains(&e.before), "no ref for {}", e.before);
    }
    // Retention afterwards leaves them whole.
    r.age_objects(40);
    r.hub.prune_snapshots().await;
    assert!(r.restore(&id, 1, false).await.unwrap().restored);
}

#[tokio::test]
async fn deleting_a_thread_drops_its_refs_but_not_those_another_thread_still_wants() {
    let r = Rig::new("refs").await;
    let (a, b) = (r.thread().await, r.thread().await);
    r.turn(&a, |p| write(p, "a.txt", "1\n")).await;
    r.turn(&b, |p| write(p, "b.txt", "1\n")).await;
    let (ra, rb) = (r.rows(&a), r.rows(&b));
    assert_eq!(r.anchored().await.len(), 3);
    let hub = r.hub.clone();
    hub.delete(&a, false).await.unwrap();
    // `a` started from the empty tree; `b` started where `a` ended.
    let want: HashSet<String> = [rb[0].before.clone(), rb[0].after.clone().unwrap()].into();
    assert_eq!(r.anchored().await, want);
    assert!(!want.contains(&ra[0].before));
    let left: i64 = r
        .hub
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE thread = ?1",
            [&a],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_nested_repository_is_reported_and_never_claimed_restored_or_removed() {
    let r = Rig::new("nested").await;
    let id = r.thread().await;
    write(&r.proj, "a.txt", "a\n");
    nested_repo(&r.proj, "sub");
    // Another checkout of the project, as agents make them: not part of anything.
    write(&r.proj, ".claude/worktrees/w1/.git", "gitdir: /nowhere\n");
    write(&r.proj, ".claude/worktrees/w1/f.txt", "w\n");
    r.turn(&id, |p| {
        sh(p, "rm -rf sub a.txt");
        nested_repo(p, "fresh");
    })
    .await;
    let d = r.hub.snapshots_diff(&id, 1).await.unwrap();
    assert!(
        d.files.iter().all(|f| !f.path.starts_with(".claude")),
        "{:?}",
        d.files
    );

    // The agent deleted `sub`, whose files no snapshot has: no restore of the rest unless forced.
    let got = r.restore(&id, 1, false).await.unwrap();
    assert!(!got.restored, "{got:?}");
    assert_eq!(
        got.skipped,
        ["fresh", "sub"].map(String::from).to_vec().tap_sorted()
    );
    assert!(
        got.warnings
            .iter()
            .any(|w| w.contains("sub") && w.contains("nested"))
    );
    assert!(!r.proj.join("a.txt").exists() && !r.proj.join("sub").exists());

    let got = r.restore(&id, 1, true).await.unwrap();
    assert!(got.restored, "{got:?}");
    let files: Vec<&str> = got.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["a.txt"]);
    assert_eq!(read(r.proj.join("a.txt")).as_deref(), Some("a\n"));
    // `sub` is still gone, `fresh` (made by the agent) is untouched, with its history and its work.
    assert!(!r.proj.join("sub").exists());
    assert!(r.proj.join("fresh/.git").exists() && r.proj.join("fresh/uncommitted.txt").exists());
}

trait Sorted {
    fn tap_sorted(self) -> Self;
}
impl Sorted for Vec<String> {
    fn tap_sorted(mut self) -> Self {
        self.sort();
        self
    }
}

#[tokio::test]
async fn restore_removes_before_it_puts_back_when_a_directory_and_a_link_swap() {
    let r = Rig::new("swap").await;
    let id = r.thread().await;
    let outside = r.root.join("outside");
    write(&outside, "o.txt", "outside\n");
    write(&r.proj, "d/f.txt", "in d\n");
    write(&r.proj, "p", "a file\n");
    // The agent turns the directory into a link out of the project, and the file into a directory.
    r.turn(&id, |p| {
        std::fs::remove_dir_all(p.join("d")).unwrap();
        symlink(&outside, p.join("d")).unwrap();
        std::fs::remove_file(p.join("p")).unwrap();
        write(p, "p/x.txt", "x\n");
    })
    .await;
    let got = r.restore(&id, 1, false).await.unwrap();
    assert!(got.restored, "{got:?}");
    assert!(r.proj.join("d").symlink_metadata().unwrap().is_dir());
    assert_eq!(read(r.proj.join("d/f.txt")).as_deref(), Some("in d\n"));
    assert_eq!(read(r.proj.join("p")).as_deref(), Some("a file\n"));
    // Nothing went through the link.
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    // The restore is on record, and the next one has nothing to complain about.
    assert_eq!(r.rows(&id).last().unwrap().kind, "restore");
    let again = r.restore(&id, 1, false).await.unwrap();
    assert!(again.restored && again.conflicts.is_empty(), "{again:?}");
}

#[tokio::test]
async fn a_restore_that_fails_halfway_is_on_record_and_the_next_one_starts_from_what_is_there() {
    let r = Rig::new("half").await;
    if String::from_utf8_lossy(&Command::new("id").arg("-u").output().unwrap().stdout).trim() == "0"
    {
        return; // root ignores the permissions this relies on
    }
    let id = r.thread().await;
    write(&r.proj, "keep.txt", "k\n");
    r.turn(&id, |p| {
        write(p, "ro/f.txt", "f\n");
        std::fs::set_permissions(p.join("ro"), std::fs::Permissions::from_mode(0o555)).unwrap();
    })
    .await;
    let e = r.restore(&id, 1, false).await.unwrap_err().to_string();
    assert!(e.contains("halfway") && e.contains("undo"), "{e}");
    let rows = r.rows(&id);
    assert_eq!(rows.last().unwrap().kind, "restore", "{rows:?}");
    let events = r.hub.events_from(&id, 1, u32::MAX).unwrap();
    assert!(events.iter().any(|ev| {
        ev.kind == EventKind::Info
            && ev.payload["message"]
                .as_str()
                .is_some_and(|m| m.contains("halfway"))
    }));
    std::fs::set_permissions(r.proj.join("ro"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let again = r.restore(&id, 1, false).await.unwrap();
    assert!(again.restored && again.conflicts.is_empty(), "{again:?}");
    assert!(!r.proj.join("ro/f.txt").exists());
}

#[tokio::test]
async fn a_file_name_with_a_line_break_does_not_exclude_other_files() {
    let r = Rig::new("lines").await;
    let id = r.thread().await;
    // Over the size limit, and its name would be two lines of `info/exclude`: `/x` and `y`.
    let big = std::fs::File::create(r.proj.join("x\ny")).unwrap();
    big.set_len(3_000_000).unwrap();
    write(&r.proj, "y", "small\n");
    write(&r.proj, "x", "small too\n");
    r.turn(&id, |_| ()).await;
    let tree = r.rows(&id)[0].before.clone();
    let listed = r
        .git(&["ls-tree", "-r", "--name-only", &tree])
        .await
        .unwrap();
    let mut names: Vec<&str> = listed.lines().collect();
    names.sort();
    assert_eq!(names, ["x", "y"], "{listed:?}");
}

#[tokio::test]
async fn a_restore_says_what_snapshots_do_not_cover() {
    let r = Rig::new("note").await;
    let id = r.thread().await;
    write(&r.proj, ".gitignore", "secret.env\n");
    sh(&r.proj, "git init -q");
    write(&r.proj, "secret.env", "KEY=1\n");
    r.turn(&id, |p| std::fs::remove_file(p.join("secret.env")).unwrap())
        .await;
    let got = r.restore(&id, 1, false).await.unwrap();
    assert!(got.restored && got.files.is_empty());
    assert!(!r.proj.join("secret.env").exists());
    assert!(
        got.warnings
            .iter()
            .any(|w| w.contains("git-ignored") && w.contains("2 MB")),
        "{:?}",
        got.warnings
    );
}

#[tokio::test]
async fn a_restore_refuses_while_the_snapshot_of_the_last_turn_is_not_finished() {
    let r = Rig::new("unfinished").await;
    let id = r.thread().await;
    r.turn(&id, |p| write(p, "a.txt", "a\n")).await;
    r.hub
        .db
        .lock()
        .unwrap()
        .execute("UPDATE snapshots SET after = NULL WHERE thread = ?1", [&id])
        .unwrap();
    let e = r.restore(&id, 1, false).await.unwrap_err().to_string();
    assert!(e.contains("not finished"), "{e}");
    assert!(r.proj.join("a.txt").exists(), "nothing was touched");
}
