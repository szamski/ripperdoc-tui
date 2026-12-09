# Routines

A routine is an agent task that `ripd` starts on a schedule or when a webhook arrives. Routines live in ripd's database, so a restart or a reload never loses one or fires one twice.

## Add one

```sh
rip routine add --title "Daily review" --cwd ~/code/app --at 07:30 --days mon,tue,wed,thu,fri \
  --model opus --permission-mode full-access "Review yesterday's commits"

rip routine add --title "Health check" --every 6h "Check the staging logs for errors"

rip routine add --title "Release" --once 2026-12-24T09:00:00+01:00 "Tag the release"
```

| Option | Meaning |
| --- | --- |
| `--title TEXT` | required; each run's thread is titled `<title> · <date>` |
| `--cwd DIR` | where it runs (default `.`); must exist on the ripd host |
| `--provider claude\|grok` | default `claude` |
| `--model NAME` | Claude only |
| `--permission-mode MODE` | `default`, `acceptEdits`, `auto`, `plan` or `full-access` |
| `--at HH:MM` | every day at that time, or only on `--days` |
| `--days LIST` | `mon,tue,…` or `0-6` (0 = Sunday), comma-separated |
| `--tz ZONE` | IANA zone for `--at`, e.g. `Europe/Warsaw` |
| `--every SPAN` | `90s`, `30m`, `6h`, `1d` (60 s minimum) |
| `--once ISO` | one run at an ISO time with an offset |
| `--webhook` | run on `POST /hook/<id>` (see below) |
| `--worktree[=BASE_REF]` | run each run in a new git worktree off `BASE_REF` (default `HEAD`); write the value with `=`, see [Worktree per run](#worktree-per-run) |
| `--from-origin` | with `--worktree`: `git fetch origin` first and branch from `origin/BASE_REF` |
| `--continue THREAD` | send every run to one existing thread instead of a new one |
| `--disabled` | add it switched off |

Time zone for `--at`: `--tz` if given, else `routine_tz=` in ripd's config file, else the local time of the ripd host (on a server that is often UTC). Daylight saving time is handled, using the host's `/usr/share/zoneinfo`.

A routine can only be switched on when its `cwd` exists and its agent is on ripd's `PATH`. A `--once` time in the past is refused.

**Permission mode matters for unattended runs.** In any mode other than `full-access`, a run stops at the first approval and waits for you. See [agents-and-permissions.md](agents-and-permissions.md#full-access-what-you-give-up) before choosing full access.

## Worktree per run

```sh
rip routine add --title "Dependency check" --at 07:00 --worktree=main --from-origin "Update outdated dependencies"
```

With `--worktree`, every run starts in a **new git worktree** of the repo of `--cwd`, made like the worktree of `rip thread new --worktree`: branch `rip/<short id>` under ripd's `worktrees/` directory, so two runs in the same minute never share one. The run's thread works there, and the usual [worktree cleanup](worktrees-and-undo.md) removes it later.

- `BASE_REF` is a branch, tag or commit; the default `HEAD` is what the repo has checked out. With `--from-origin`, ripd runs `git fetch origin` first and branches from `origin/BASE_REF` (a `BASE_REF` that already starts with `origin/` is used as it is). Without it, the worktree starts from the local ref as it is.
- Write the base with `=` (`--worktree=main`): a bare `--worktree` is `HEAD`, so the prompt after it is not taken for a base.
- If the fetch (120 s at most) or the worktree fails, for example because `cwd` is not a git repo or the ref does not exist, that run fails with the git message in `last_status` (`rip routine ls`). The schedule goes on.
- With `--continue`, the one thread is made at its first run, so it gets the worktree once.
- On `edit`, `--worktree=BASE_REF` replaces the stored setting (add `--from-origin` again if you want it); `--worktree=` clears it.

## Manage them

```sh
rip routine ls                       # next run shown in the routine's zone and in yours
rip routine ls --json
rip routine ls --all-hosts
rip routine run-now <id>             # run now, in addition to the schedule; prints the thread
rip routine disable <id>
rip routine enable <id>              # next run counted from now
rip routine edit <id> --at 08:00 --tz Europe/Warsaw
rip routine edit <id> --model ""     # an empty value clears model / permission mode
rip routine edit <id> --worktree=     # clears the worktree: runs use the cwd again
rip routine rm <id>                  # the threads of past runs stay
```

`edit` also takes `--title`, `--prompt`, `--cwd`, `--provider`, `--worktree`, `--from-origin` and every schedule option. `rip routine ls` shows the worktree setting at the end of the line. Run records older than 30 days are pruned.

To add a routine on another machine, use `--host NAME` (see [hosts.md](hosts.md#routines-on-a-chosen-host)). A routine fires on the ripd it belongs to.

## Webhooks

```sh
rip routine add --title "CI failed" --webhook \
  --filter 'body.status equals failed' --dedupe '{{body.run_id}}' \
  "CI run {{body.run_id}} failed. Look at {{body.url}} and propose a fix."
rip token --hook                     # the webhook token
```

A webhook is `POST /hook/<routine id>` on ripd's `--ws` listener, so ripd must run with `--ws` and be exposed as described in [hosts.md](hosts.md). The body can be up to 1 MiB.

Authentication uses the **webhook token**, not the master token:

```sh
curl -X POST "https://mini.example.ts.net:8443/hook/<routine-id>" \
  -H "Authorization: Bearer $HOOK_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"status":"failed","run_id":"42"}'
```

- The webhook token (`$RIPPERDOC_HOME/hook_token`) only opens `/hook/*`. The master token is refused there, and the webhook token is refused by the RPC, so a CI secret can never control the whole daemon.
- `?token=` in the URL works for senders that can't set headers. Prefer the header: a reverse proxy or `tailscale serve` may log URLs.
- To rotate the token, delete `hook_token` and restart ripd.
- The token never reaches the agent.

The prompt can quote the request: `{{request}}`, `{{body.x}}`, `{{headers.x}}`.

Filters (repeatable `--filter`; all must match): `equals`, `notEquals`, `startsWith`, `in a|b|c`, `exists`.
Example: `--filter 'body.ref startsWith refs/heads/release'`.

`--dedupe KEY` ignores a request whose key was seen before. A request whose run could not be started does not use up its key.

## Resume after a usage limit

When a turn fails on a usage limit, ripd waits for the reset time that Claude (or the rejected rate-limit window) reported, then sends "Continue where you left off." once. The thread shows `⏸ limit — resumes at 14:40`.

ripd only resumes a thread that is still where the limit left it. It skips threads you continued yourself, threads waiting for an answer, archived threads, and threads more than a day past the reset (for example, because ripd was down).

Turn it off with the Settings row "Resume after limit" (`auto_resume=off`). The waits are still shown, but nothing resumes. Turning it back on resumes whatever is still worth it.

## Importing T3 Code scheduled tasks

```sh
rip routine import-t3 ~/.t3/userdata/statev2.sqlite --tz Europe/Warsaw
```

This imports T3 Code's scheduled tasks **switched off**, so nothing runs twice while T3 still runs them. Check them with `rip routine ls`, then turn each one on with `rip routine enable <id>`.

- The path is a path on the ripd host. Each task is imported once.
- `--tz` is the zone T3 read its fixed times in. T3 doesn't store a zone, so pass the zone of the machine T3 ran on (an IANA name such as `Europe/Warsaw`). Without it, an imported `--at` routine uses `routine_tz` from ripd's config, else the local time of the ripd host, and the command prints a note.
- T3's `full-access` becomes `full-access`. `approval-required` becomes the default mode, so an unattended run will wait for approvals. Change that with `rip routine edit <id> --permission-mode ...`.
- `coalesceWindowSeconds` becomes the dedupe window. A reasoning effort is kept for Claude runs.
- A webhook filter that can't be read is replaced by one that matches nothing, with a note. That routine can't be enabled until you set its filters again with `rip routine edit <id> --webhook --filter ...`.
- T3's workspace strategy (`workspace_strategy_json`) becomes the worktree setting: `baseRef` is the base and `startFromOrigin` is `--from-origin`. A task without a worktree strategy, or from an older T3 without that column, runs in its `cwd`.

More on moving from T3: [migrating-from-t3.md](migrating-from-t3.md).
