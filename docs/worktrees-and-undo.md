# Worktrees and undo

## Worktrees

Give a thread its own git worktree and branch, so it can't trip over your checkout or over other threads:

```sh
rip thread new --provider claude --cwd ~/code/app --worktree "fix the flaky test"      # branch rip/<short id>
rip thread new --provider claude --cwd ~/code/app --worktree=login-fix "..."           # branch rip/login-fix
rip fork <thread> --worktree                                                           # a fork in its own worktree
rip worktree ls
```

- The worktree is `git worktree add -b rip/<name> $RIPPERDOC_HOME/worktrees/<repo>-<hash>/<name>`, created from the repository's `HEAD` (a routine can start from another ref, or from `origin`: `--worktree=BASE --from-origin`, see [routines.md](routines.md)). If `--cwd` is a subdirectory, the thread starts in the same subdirectory of the worktree.
- From the TUI, the branch chip on Home (or `/branch` in a thread) starts a thread in a worktree based on any local branch: the same `worktree` request with `base` set to that branch (a new name makes `rip/<name>` from the current branch). `c` there checks a branch out in the folder itself, only when the tree is clean and no thread of this machine runs in it.
- `--cwd` must be inside a git repository. An existing branch or path with that name is an error.
- Uncommitted files in your checkout are not carried over.
- Agents can create worktree threads too (`thread_create` with `worktree: true`).

### Automatic cleanup

Once an hour ripd sweeps the worktrees it created. A worktree is removed when its thread is not running, not waiting for an answer and has nothing queued, **and** one of these is true:

- its branch has commits and all of them are in the repository's main branch (`origin/HEAD`, else `main`/`master`). Squash and rebase merges are not recognised;
- the thread has had no activity for `worktree_ttl_days` days (Settings → "Worktree cleanup (days)": 0, 3, 8, 14 or 30; default 8; 0 = never remove automatically).

A worktree is **kept** if it has uncommitted or untracked files (git-ignored build output doesn't count), commits on no branch, or another thread working in it. The thread then gets one notice, such as `worktree kept: 2 uncommitted or untracked path(s)`.

After a removal, the thread shows `worktree removed: merged` (or `idle for 8+ days`) and is archived. Messages to it are refused because its directory is gone. The commits stay on the branch, or are already in main.

To clean up by hand, use `git worktree remove` and `git branch -d`. Deleting a thread (`rip rm`) also removes its worktree. That is refused while the worktree has uncommitted changes, and `--force` also deletes its git-ignored files.

## Snapshots

Before and after every turn, ripd snapshots the thread's directory into a hidden git repository under `$RIPPERDOC_HOME/snapshots/`. Your project's own `.git`, index, branches and stash are never touched.

- `.gitignore` decides what is saved. Untracked files over 2 MB and the ripperdoc home itself are left out.
- A directory that is `/`, `$HOME`, or contains more than 50,000 files is skipped.
- A turn is the number (from 1) of a user message in the thread.
- Turn snapshots off with `snapshots=off` (Settings → Threads). Nothing prunes the hidden repositories, so they grow over time.

## Diff view (`F3` or `/diff`)

The diff view shows everything the thread changed, starting with all turns together:

| Key | Action |
| --- | --- |
| `←` `→`, `[` `]` | previous / next turn (wraps around) |
| `Tab` / `n`, `Shift+Tab` / `p` | next / previous file |
| `Enter` / `Space` | fold or unfold a file |
| `↑↓` / `j` `k`, `PgUp` `PgDn` / `d`, `Home` / `End` | scroll |
| `u` | put the files back to before the turn shown |
| `Esc` / `q` | close |

Lines wrap to the screen width (`↳` marks a continuation) and are never cut.

## Undo

`/undo` opens the diff view on the newest turn. Press `u`, then `y`:

- This restores the files the agent changed since before that turn, which also undoes every later turn. Your own edits to other files are left alone.
- ripd first takes a `safety` snapshot of the current state.
- If you edited a file outside the agent after its last turn and the restore would overwrite it, ripd lists the conflicts and changes nothing. A second `y` overwrites them anyway.
- A busy thread is refused, so stop the turn first. The agent is not told about the restore.

From the shell:

```sh
rip snapshots list <thread>
rip snapshots diff <thread> 3            # what turn 3 changed (0 = everything)
rip snapshots restore <thread> 3         # undo turn 3 and everything after it
rip snapshots restore <thread> --tree <safety>   # undo the restore
rip snapshots restore <thread> 3 --force         # overwrite files edited outside the agent
```

## Fork

```sh
rip fork <thread>              # the whole conversation
rip fork <thread> --turn 4     # up to the end of turn 4
```

In the TUI: `/fork [TURN]`. A fork is a new thread with the same agent, directory and project, titled `<title> (fork)`. No agent can continue an old session from an earlier point, so the fork starts a new session, and its first message carries the history as context.

## Search

```sh
rip search "flaky test"
rip search "migration" --cwd ~/code/app --limit 5 --json
```

Every word has to match: whole words, ignoring case and accents, with the last word matched as a prefix. You get one hit per thread, best first. Only user and agent messages are indexed. The index (`$RIPPERDOC_HOME/search.db`) is only a cache, and it is rebuilt from the event log if it is missing or damaged.
