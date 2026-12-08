# Troubleshooting

Start with:

```sh
rip doctor          # human-readable findings, each with a fix
rip doctor --json   # the same, for bug reports
```

The daemon log is `ripd.log` in the ripperdoc home (`~/.local/share/ripperdoc/ripd.log` unless `RIPPERDOC_HOME` or `XDG_DATA_HOME` is set):

```sh
tail -n 100 ~/.local/share/ripperdoc/ripd.log
```

## What `rip doctor` checks

`rip doctor` is read-only and prints one finding per check (`✓` ok, `!` warning, `✗` failure) with a fix underneath when there is one. `rip doctor --json` gives each finding an `id`, so this table is keyed by that id. The exit status is 1 only when a check failed. A first-run line on Home (`New here? rip setup skill · rip doctor`) points here; sample output is in [getting-started.md](getting-started.md#2-check-the-install).

| `id` | Level when it is not fine | What it means | Fix |
| --- | --- | --- | --- |
| `versions` | warn | `rip` and `ripd` differ: the running ripd, or, when ripd isn't running, the `ripd` binary (`ripd --version`) | reinstall both together (`brew upgrade ripperdoc`, the curl one-liner from [getting-started.md](getting-started.md), or from a checkout `cargo install --locked --path crates/rip --path crates/ripd`); `rip reload --no-build` restarts a running ripd on the new binary |
| `ripd` | fail | ripd isn't running and its binary is neither next to `rip` nor on `PATH` (if the binary is there, the next `rip` starts it and this is ok) | install both binaries: `brew install szamski/tap/ripperdoc`, the curl one-liner from [getting-started.md](getting-started.md), or `cargo install` from a checkout |
| `home` | fail | the ripperdoc home can't be created or written, or is a file | make it writable, or point `RIPPERDOC_HOME` at a directory you own |
| `claude` | fail or warn | `claude` isn't on `PATH` (fail), or `claude --version` failed (warn) | install Claude Code and run `claude` once to log in; make sure its directory is on `PATH` |
| `grok` | ok, with a tip | `grok` isn't on `PATH`; only `agent=grok` threads need it | install the grok CLI if you want them |
| `git` | warn | `git` isn't on `PATH`: worktrees, the diff view and the branch in the header need it | install git (macOS: `xcode-select --install`) |
| `rex` | ok | tells you whether you run inside Rex (informational) | none |
| `truecolor` | warn | `COLORTERM` isn't `truecolor` or `24bit`, so the logo and the `cyberpunk` theme approximate their colours | use a truecolor terminal, or `export COLORTERM=truecolor` if yours is one; Settings `color` picks 256 or 16 |
| `nerd-font` | ok, with a tip | a Nerd Font can't be detected from a program | `printf '\ue0a0 \uf121\n'` should show two icons; then set `icons` to `nerd`, else keep the default |
| `rx` | warn (only with Rex) | the `rx` wrapper isn't on `PATH` | `install -m755 contrib/rex/rx ~/.local/bin/rx` ([rex.md](rex.md)) |
| `rex-lua` | warn (only with Rex) | no Rex config, or it doesn't load `ripperdoc.lua` | add the `dofile(...)` line from the fix to your Rex `init.lua`, then `rex config reload` |
| `hosts` | fail | the saved hosts file can't be read | fix or remove the `hosts` file in the ripperdoc home ([hosts.md](hosts.md)) |
| `host:NAME` | warn or fail | one per saved host: offline or on another version (warn), or the token was rejected (fail) | check `tailscale status` and that its ripd runs with `--ws`; for a rejected token, `rip host add NAME URL --token-file FILE` with the token `rip token` prints there |
| `service` | ok, with a tip | whether the login service is installed; it is optional | `rip service install --dry-run` shows what it would do |
| `webhook` | warn | webhook routines exist but `hook_token` doesn't yet | run ripd with `--ws` (`rip service install --ws 127.0.0.1:7878`), then `rip token --hook` |
| `t3` | ok, with a tip | T3 Code data was found in `~/.t3` | `rip import t3 --list`; see [migrating-from-t3.md](migrating-from-t3.md) |

## Common problems

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `rip: command not found` | the install directory (`~/.cargo/bin`, or Homebrew's bin) is not on `PATH` | add it to your shell profile |
| TUI says "disconnected" | ripd stopped or is restarting | the TUI reconnects on its own; if not, check `ripd.log`; running any `rip` command starts a local ripd |
| `ripd is already running for … (pid N)` | a second ripd on the same home | expected: one ripd per home. Use the running one, or stop it first (`rip service uninstall` if it is a service) |
| A Claude thread fails at once | `claude` not on ripd's `PATH`, or not logged in | run `claude` in a terminal; if ripd is a service, reinstall it from a shell where `claude` works (`rip service install`) |
| Grok is missing from the agent list | `grok` not on ripd's `PATH` | install it, then restart ripd (`rip reload --no-build`) |
| Routine can't be enabled | its `cwd` doesn't exist on the ripd host, or its agent isn't on ripd's `PATH`, or its webhook filter was unreadable on import | fix the path or `PATH`; for imports, `rip routine edit <id> --webhook --filter ...` |
| Routine run stuck "waiting" | an unattended run hit an approval | answer it, or use `--permission-mode full-access` deliberately ([why that is risky](agents-and-permissions.md#full-access-what-you-give-up)) |
| `--ws must be a loopback address` | `ripd --ws 0.0.0.0:…` or a LAN IP | bind `127.0.0.1:PORT` and put `tailscale serve` or an SSH tunnel in front ([hosts.md](hosts.md)) |
| Remote host `offline` | the machine is asleep, ripd isn't running, or the proxy is down | `rip host ls`; on the host run `rip service status`; check `tailscale serve status` |
| Remote host token rejected | the token changed | `rip token` on the host, then `rip host add NAME URL --token-file …` again |
| Webhook returns 401 | master token used, or a wrong token | use `rip token --hook` |
| Thread says `worktree removed` | the hourly cleanup removed a merged or idle worktree | the commits are on the branch; see [worktrees-and-undo.md](worktrees-and-undo.md#automatic-cleanup); raise `worktree_ttl_days` or set it to `0` |
| `/undo` reports conflicts | you edited the files after the agent's last turn | review them; a second `y` overwrites |
| A thread vanished from the list | auto-archived after `auto_archive_days` | `Tab` in the picker shows archived threads; `rip unarchive <thread>` |
| No notifications | Rex is handling them, `notify=off`, or `RIPPERDOC_NO_NOTIFY` is set | in Rex, check Rex's notification settings; outside Rex, check the `notify*` settings |
| Can't select text | mouse capture is on | hold Shift (Option on macOS), or `Ctrl+g` |
| `Shift+Enter` sends instead of adding a line | the terminal doesn't report it | use `Alt+Enter` or `Ctrl+j` |

## Glyphs and colours

- **Boxes or question marks instead of icons**: you set `icons=nerd` without a Nerd Font. Switch back to `unicode` (the default) in Settings, or use `ascii` for minimal terminals. `RIP_ICONS` overrides the setting.
- **Colours look wrong or unreadable**: use `theme=terminal`. It uses only your terminal's palette. The default `ripperdoc` and the other themes are RGB, and on terminals without true colour you may need `color=256` or `color=16`.
- **Logo is plain text**: expected with `NO_COLOR`, `TERM=dumb` or `icons=ascii`.
- **Logo animation is distracting**: `anim=off`, or `RIPPERDOC_REDUCED_MOTION=1`.

## Restarting ripd without losing work

```sh
rip reload --no-build
```

ripd waits for running turns and pending approvals to finish, queues new messages, then restarts in place. Agent processes are restarted and resume their sessions. `--timeout SECS` gives up if turns don't end, and `--force` restarts at the deadline anyway (the running turns fail).
Inside the ripperdoc repository, `rip reload` first builds and installs, then restarts. See [architecture.md](architecture.md#reload).

## Still stuck

Open an issue with `rip doctor --json`, the versions involved, your terminal and OS, and the relevant lines of `ripd.log`. Remove any tokens first.
