---
name: ripperdoc-setup
description: Guided, interactive setup, configuration and troubleshooting of Ripperdoc (the `rip` / `ripd` agent orchestrator). Use when the user asks to set up, configure, install or fix ripperdoc, after a first run, when `rip doctor` reports problems, or to wire up Rex, hosts, the login service, notifications, themes or a T3 Code import.
---

# Ripperdoc setup

You configure Ripperdoc **together with the user**. The user decides; you run the checks and
propose the changes.

## Rules

- Ask before every change, one at a time. Show the exact command or the exact line first, say what
  it changes, then wait for a yes. A question gets two or three concrete options with a
  recommendation.
- Read-only commands (`rip doctor`, `rip ls`, `rip host ls`, `rip service status`,
  `rip service install --dry-run`, `rip routine ls`) need no question.
- Never print a token (`rip token`, `rip token --hook`, `$RIPPERDOC_HOME/token`, `hook_token`) into
  the chat; pipe it to where it goes.
- Never start an agent session to test things. Never edit the Rex config, a service file or the
  user's shell profile without an explicit yes for that edit.
- Skip what the user does not use: no Rex section without Rex, no hosts section for one machine.
  "Not now" is a fine answer; note it and move on.
- Keep the user's pace: after each step say what was done in one line.

Paths: the ripperdoc home is `$RIPPERDOC_HOME`, else `$XDG_DATA_HOME/ripperdoc`, else `~/.local/share/ripperdoc`.
The config is the file `config` in it. All keys and values: [references/config-keys.md](references/config-keys.md).

## 1. Check the install

Run `rip doctor` (`rip doctor --json` if you want to parse it). Each line is `✓` ok, `!` warning
or `✗` failure, with a one-line fix under it. Read the result to the user in short: what is fine,
what needs a decision. If `rip` is not found at all: offer `brew install szamski/tap/ripperdoc` or
`curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/install.sh | sh` (ask which;
the script puts both binaries in `~/.cargo/bin`, make sure it is on PATH). Only for a development
setup ask where the repository is checked out and run `cargo install --locked --path crates/ripd` and
`cargo install --locked --path crates/rip` there.

## 2. Fix the findings

Go through every `✗` first, then every `!`. Use the troubleshooting table at the end. Fixes that
only run a command from the table still need a yes; fixes you cannot do for the user (log in to
Claude Code, install a font) you explain. Do not chase optional findings (grok, Rex, a login
service, a Nerd Font) the user did not ask for.

## 3. Preferences

Set them in the TUI Settings (`rip`, then `F2` or `/settings`), or write the line yourself after a
yes (replacing the key's line; the first line of a key wins, so never append a second one):

```sh
f="${RIPPERDOC_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/ripperdoc}/config"
{ grep -v '^ *KEY *=' "$f" 2>/dev/null; echo KEY=VALUE; } > "$f.tmp" && mv "$f.tmp" "$f"
```

Ask, in this order (skip any the user has no opinion on; the defaults are sensible):

1. **Default permission mode** for new threads, `permission_mode`:
   - `default`: Claude asks before anything that changes things. Safest; recommended to start.
   - `acceptEdits`: file edits go through, other tools still ask.
   - `plan`: the agent plans and does not change anything until you approve.
   - `auto`: Claude Code's own auto mode.
   - `full-access`: nothing is ever asked (Claude runs as `bypassPermissions`, grok with
     `--always-approve`). The agent can run any command and change any file as you. Only for
     repositories and machines where that is acceptable; say so plainly and do not recommend it
     as a default. `shift+tab` changes the mode per thread anyway.
2. **Theme**, `theme`: `ripperdoc` (default: the palette of the design, true colour) or `terminal` (only your terminal's
   own colours, readable in any emulator theme) or a fixed palette (`groknight`, `tokyo-night`, `gruvbox-dark`,
   `catppuccin-mocha`, `catppuccin-latte`, `nord`, `dracula`, `rose-pine`, `solarized-dark`,
   `solarized-light`, `one-dark`, `kanagawa`, `everforest`, `cyberpunk`; they look best on a
   truecolor terminal, `doctor` says whether yours is). Related: `icons` (`unicode`, `nerd`,
   `ascii`), `color` (`auto`, `truecolor`, `256`, `16`).
3. **Notifications**: `notify` on/off, then `notify_needs` (an approval or a question waits),
   `notify_done` (a turn ended), `notify_error`, `notify_sound`. Inside Rex it notifies by itself.
4. **Window auto-close**, `rx_close_idle_mins` (Rex agent windows): `0` never, or `5`, `10`
   (default), `15`, `30`, `60` idle minutes.
5. **Worktree cleanup**, `worktree_ttl_days`: ripd removes a thread's clean worktree once its
   branch is merged or it was idle this long. `8` is the default, `0` never; dirty worktrees always
   stay. Optionally `auto_archive_days` (default `7`, `0` never) for finished threads.

## 4. Rex (only when `rip doctor` shows Rex, or the user uses it)

Two optional pieces, both from the repository's `contrib/rex/`. Ask where the repository is.

- **Key mode** (`ripperdoc.lua`: new thread, thread picker, `rip watch` from the keyboard). Show the
  line for the user's Rex config (`~/.config/rex/init.lua`, or `$REX_CONFIG`):

  ```lua
  dofile(os.getenv("HOME") .. "/PATH/TO/ripperdoc-tui/contrib/rex/ripperdoc.lua")
  ```

  Offer to append it **only with an explicit yes**, show the file's end afterwards, then run
  `rex config reload`. The key that opens the mode is `ENTER_KEY` at the top of the lua file
  (default `cmd+shift+r`); mention it, do not change it unasked.
- **`rx` wrapper** (agents' commands run in a Rex window with a live status pane):
  `install -m755 /PATH/TO/ripperdoc-tui/contrib/rex/rx ~/.local/bin/rx` after a yes, and check
  `~/.local/bin` is on PATH (`rip doctor` checks `rx`).

## 5. Other machines (hosts)

Only if the user runs ripd elsewhere (a Mac mini, a VPS). On **that** machine ripd must listen on
loopback and be exposed by Tailscale, which terminates TLS:

```sh
rip service install --ws 127.0.0.1:7878        # ripd at login, with the WebSocket listener
tailscale serve --bg --https=8443 http://127.0.0.1:7878
```

`--ws` only binds loopback. The token that `rip token` prints there is **full control of that
host** (it starts agents in any directory): hand it over without printing it:

```sh
ssh HOST rip token | rip host add NAME wss://HOST.TAILNET.ts.net:8443 --token-file -
```

`rip host add` checks it once and says `ok` or `offline` (an offline host is still saved; a rejected
token is not). Then `rip host ls`, `rip --host NAME ls`, `rip ls --all-hosts`. Without Tailscale:
`ssh -L 7878:127.0.0.1:7878 HOST` and a `ws://127.0.0.1:7878` URL. `rip host rm NAME` forgets one.

## 6. Run ripd at login

`rip service install --dry-run` prints the launchd agent (macOS) or systemd user unit and the
commands; show it, explain it, then `rip service install` after a yes (add `--ws ADDR` for a
machine others reach). `rip service status` checks it; `rip service uninstall` removes it. Without
a service ripd still starts on the first `rip`; the service matters for a machine that is only ever
reached remotely.

## 7. Routines and T3 Code

Only when `rip doctor` found `~/.t3` or the user asks.

- Threads: from a project directory `rip import t3 --list`; `rip import t3 N ...` or `--all` brings
  them in, `--all-projects --all` the whole history. Each is imported once and keeps its T3 title.
- Routines (scheduled tasks): `rip routine import-t3 ~/.t3/userdata/statev2.sqlite --tz ZONE`
  (the path is on the machine of ripd; `--tz` is the zone T3's fixed times were in). They arrive
  **disabled**, so nothing runs twice while T3 still runs them. Show `rip routine ls`, then, for
  each one the user wants and only after it is off in T3: `rip routine enable ID`. One at a time.
- Webhook routines need ripd with `--ws` and the webhook token: `rip token --hook` (pipe it to the
  sender, do not print it).
- New routines: `rip routine add --title T --at 07:45 [--tz Z] [--cwd DIR] "prompt"` (also
  `--every 6h`, `--once ISO`, `--webhook`); `rip routine --help` for the rest.

## 8. Finish

Run `rip doctor` again. Summarise in a few lines: what was changed (files, commands), what was
skipped on purpose, what still shows `!` and why that is fine. Offer to open `rip` (it is the
user's terminal: tell them the command, do not run the TUI).

## Troubleshooting: doctor finding to fix

| Finding | Meaning and fix |
|---|---|
| `ripd ... binary is not next to rip or on PATH` (✗) | Reinstall both: `brew upgrade ripperdoc` or the curl one-liner above; from a checkout `cargo install --locked --path crates/ripd`, then the same for `crates/rip`. |
| `rip X but the running ripd is Y` (!) | A stale daemon after an upgrade. After a yes: `rip reload --no-build` (waits for running turns, then restarts ripd on the binaries on disk). Reinstall both binaries first when they differ. |
| `... is not writable` / `cannot be created` (✗) | `$RIPPERDOC_HOME` is not yours: `ls -ld` it, `chmod u+w`, or set `RIPPERDOC_HOME` to a directory you own. |
| claude is not on PATH (✗) | Install Claude Code, run `claude` once to log in, put its directory on PATH (GUI-launched terminals have a shorter PATH than your shell). |
| claude --version failed (!) | Run it yourself; update or reinstall Claude Code. Doctor never starts a session. |
| `git` missing (!) | Worktrees, the diff view and the branch header need it; macOS: `xcode-select --install`. |
| `COLORTERM is ...` (!) | Not a truecolor terminal: use one, or `export COLORTERM=truecolor` if yours is, or set `color=256`/`16`; `theme=terminal` needs no truecolor. |
| Nerd Font hint | Not detectable. `printf '\ue0a0 \uf121\n'` should show two icons, not boxes; boxes: keep `icons=unicode`. |
| `rx` wrapper missing (!) | Section 4: install `contrib/rex/rx` onto PATH. |
| `does not load ripperdoc.lua` / no Rex config (!) | Section 4: the `dofile` line, then `rex config reload`. |
| `host NAME is offline` (!) | Is the host awake and on the tailnet (`tailscale status`)? Does its ripd run with `--ws` (`rip service status` there)? Is `tailscale serve` still set up? `rip host ls` re-probes. |
| `host NAME rejected the token` (✗) | The token changed: section 5, `rip host add NAME URL --token-file -` again (replaces the saved one). |
| `host NAME ... ripd X, this rip is Y` (!) | Update rip and ripd on that host to the same version. |
| `webhook routine(s) but no hook_token yet` (!) | ripd never ran with `--ws`: `rip service install --ws 127.0.0.1:7878` (or `ripd --ws ...`), then `rip token --hook`. |
| `ripd` not running (✓) | Fine: the next `rip` starts it. `~/.local/share/ripperdoc/ripd.log` explains a start that fails. |

If a fix does not clear the finding, run `rip doctor` once more, read its new line, and tell the
user what you see before trying anything else. Do not retry the same fix.
