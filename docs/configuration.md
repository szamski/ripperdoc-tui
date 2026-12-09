# Configuration

## Where things live

Everything is kept in the **ripperdoc home**: `$RIPPERDOC_HOME`, else `$XDG_DATA_HOME/ripperdoc`, else `~/.local/share/ripperdoc` (also on macOS). The directory is chmod 700.

<a id="files"></a>

| File | What it is |
| --- | --- |
| `config` | settings, one `key=value` per line |
| `ripd.db` | SQLite: threads, events, queue, routines, rules, snapshots index |
| `ripd.sock` | the unix socket clients connect to |
| `ripd.lock` | held by the running ripd; a second ripd on the same home exits |
| `ripd.log` | the daemon's output |
| `token`, `hook_token` | WebSocket and webhook tokens (chmod 600; see [hosts.md](hosts.md#tokens)) |
| `hosts` | saved hosts, `NAME URL TOKEN` per line (chmod 600) |
| `search.db` | full-text index; a cache, rebuilt when missing |
| `snapshots/` | hidden git repositories for undo |
| `worktrees/` | worktrees made for threads |
| `attachments/` | copies of attached files (max 20 MB each) |

## The config file

The TUI writes `$RIPPERDOC_HOME/config` when you change something in Settings (`F2` or `/settings`). You can also edit it by hand. An invalid value counts as the default.

In Settings: `↑↓`/`j` `k` move, `Space`/`Enter`/`→` change a row, `←` goes back, `d` resets a row, `/` filters, and `Esc` closes. Changes apply at once.

| Key | Values | Default | Read by | Meaning |
| --- | --- | --- | --- | --- |
| `tools` | `collapsed`, `open` | `collapsed` | TUI | tool calls and subagents as one line each, or in full (`Ctrl+t`) |
| `anim` | `on`, `off` | `on` | TUI | the Home logo animation and the pulse of an approval or question card |
| `color` | `auto`, `truecolor`, `256`, `16` | `auto` | TUI | colour depth for the fixed themes (every theme but `terminal`); `auto` reads `COLORTERM` |
| `theme` | `ripperdoc`, `terminal`, `groknight`, `tokyo-night`, `gruvbox-dark`, `catppuccin-mocha`, `catppuccin-latte`, `nord`, `dracula`, `rose-pine`, `solarized-dark`, `solarized-light`, `one-dark`, `kanagawa`, `everforest`, `cyberpunk` | `ripperdoc` | TUI | see [Themes](#themes) |
| `icons` | `unicode`, `nerd`, `ascii` | `unicode` | TUI | `nerd` needs a Nerd Font; `RIP_ICONS` overrides |
| `agent_card` | `shown`, `hidden` | `shown` | TUI | the card with the agents at the right of a thread (`Ctrl+Shift+a`) |
| `mouse` | `on`, `off` | `on` | TUI | mouse capture (`Ctrl+g`) |
| `scroll_lines` | `1`-`10` | `3` | TUI | lines per wheel notch and per arrow press |
| `follow_up` | `steer`, `queue` | `steer` | TUI | what `Enter` does while the agent works (`Ctrl+s` does the other) |
| `permission_mode` | `default`, `acceptEdits`, `auto`, `plan`, `full-access` | `auto` | TUI | mode of new threads, including those agents make and `rip thread new` without a mode (Grok has no `auto` and asks about everything); existing threads and routines keep theirs |
| `agent` | `claude`, `grok` | `claude` | TUI | agent of new threads |
| `auto_title` | `on`, `off` | `on` | ripd | title a new thread from its first message (a short `claude` call using haiku) |
| `auto_resume` | `on`, `off` | `on` | ripd | continue a turn stopped by a usage limit at the reset |
| `snapshots` | `on`, `off` | `on` | ripd | snapshot the working tree around each turn (undo) |
| `auto_archive_days` | `0`, `1`, `3`, `7`, `14`, `30`, `90` | `7` | ripd | archive finished threads idle this long (0 = never); imported T3 threads are left alone |
| `worktree_ttl_days` | `0`, `3`, `8`, `14`, `30` | `8` | ripd | remove clean worktrees idle this long (0 = never) |
| `rx_wrap` | `on`, `off` | `on` | ripd | agents run shell commands through `rx` ([rex.md](rex.md#ripd-makes-agents-use-rx)); read when an agent process starts |
| `rx_close_idle_mins` | `0`, `5`, `10`, `15`, `30`, `60` | `10` | `rx` | close an agent's Rex window after this many idle minutes (0 = never) |
| `notify` | `on`, `off` | `on` | TUI, `rip watch`, ripd | notifications at all |
| `notify_sound` | `on`, `off` | `on` | TUI, `rip watch`, ripd | the Glass sound of macOS notifications (in Rex, Rex's own setting decides) |
| `notify_needs` | `on`, `off` | `on` | TUI, `rip watch`, ripd | an approval or question waits |
| `notify_done` | `on`, `off` | `on` | TUI, `rip watch`, ripd | a turn ended |
| `notify_error` | `on`, `off` | `on` | TUI, `rip watch`, ripd | a turn failed |
| `eco` | `on`, `off` | `on` | TUI | energy estimate in the header |
| `eco_mix` | `auto`, `USA`, `WOR`, `POL` | `auto` | ripd | electricity mix of the estimate: the provider's own, USA, world average, Poland |
| `routine_tz` | an IANA zone | unset | ripd | zone for `--at` routines without `--tz`; not in Settings, so edit the file |

Keys read by ripd (`auto_title`, `auto_resume`, `snapshots`, `auto_archive_days`, `worktree_ttl_days`, `eco_mix`, `rx_wrap`) are stored in **ripd's** config, on the machine running ripd. When the TUI is connected to a remote host, it changes them there. The other keys stay in the config of the machine running the TUI.

## Themes

`ripperdoc` (the default) is the palette of the design of the TUI window: a near-black violet ground, raised blocks, yellow for your own words, running work and the keys of an option, cyan for the prompt and context, green for "ok" and the energy estimate, magenta for what needs you (an approval, a thread that waits; its error colour too). `terminal` draws with your terminal's own colours: the default foreground, the ANSI palette, dim and bold. Never RGB, no fills, so every emulator theme, light or dark, stays readable, and Rex matches itself. The others are fixed palettes (RGB, reduced to 256 or 16 colours if the terminal can't show true colour, see `color`); change the `theme` setting in `/settings` (`F2`) and the screen follows at once. Home and the logo follow the theme too.

| Theme | Source of the colours |
| --- | --- |
| `ripperdoc` (default) | the Figma design of the TUI window (Landing & Docs) |
| `terminal` | your terminal's ANSI palette |
| `groknight` | Grok Build `groknight.rs` (neutral grey, TokyoNight accents) |
| `tokyo-night` | folke/tokyonight.nvim, night |
| `gruvbox-dark` | morhetz/gruvbox, dark, medium |
| `catppuccin-mocha`, `catppuccin-latte` (light) | catppuccin.com/palette |
| `nord` | nordtheme.com (muted text is nord3 lifted for contrast) |
| `dracula` | draculatheme.com/contribute |
| `rose-pine` | rosepinetheme.org/palette (main; the foam stands for "ok") |
| `solarized-dark`, `solarized-light` (light) | ethanschoonover.com/solarized |
| `one-dark` | Atom One Dark (muted text as in the VS Code port) |
| `kanagawa` | rebelot/kanagawa.nvim, wave |
| `everforest` | sainnhe/everforest, dark, medium |
| `cyberpunk` | the first neon look: `#111113` ground, cyan accent |

Themes are built in; there is no loading of terminal theme files.

## Environment variables

| Variable | Used by | Meaning |
| --- | --- | --- |
| `RIPPERDOC_HOME` | all | the ripperdoc home (see above) |
| `RIPPERDOC_REMOTE` | `rip` | same as `--remote URL` |
| `RIPPERDOC_TOKEN` | `rip` | token for `--remote` / `rip host add` (safer than `--token`) |
| `RIPPERDOC_WS` | `ripd` | same as `--ws 127.0.0.1:PORT` |
| `RIPPERDOC_IDLE_SECS` | `ripd` | seconds before an idle agent process is stopped (default 3600, the life of the prompt cache; it resumes on the next message) |
| `RIPPERDOC_T3_DB` | `ripd` | T3 Code database (default `~/.t3/userdata/statev2.sqlite`) |
| `CLAUDE_CONFIG_DIR` | `ripd` | where Claude session files are looked for when importing T3 threads (default `~/.claude`) |
| `RIPPERDOC_REPO` | `rip reload` | the ripperdoc repository to build from |
| `RIPPERDOC_RIP_BIN` | `ripd` | the `rip` binary ripd gives agents (default: the `rip` next to `ripd`) |
| `RIPPERDOC_NO_NOTIFY` | TUI, `rip watch`, ripd | any value other than empty or `0` silences all notifications: system ones and the status for Rex (`rip demo` and tests set it) |
| `RIPPERDOC_NO_ANIM` | TUI | still logo |
| `RIPPERDOC_REDUCED_MOTION` | TUI | still logo (`0` does not count) |
| `RIPPERDOC_SEXTANTS` | TUI | `1` draws the Home logo in sextants (U+1FB00..), `0` in quadrants; unset: sextants in Rex and Ghostty |
| `NO_COLOR` | TUI | still, bold, uncoloured logo |
| `TERM=dumb` | TUI | same as `NO_COLOR` for the logo |
| `COLORTERM` | TUI | `truecolor` / `24bit` enables true colour when `color=auto` |
| `RIP_ICONS` | TUI | `unicode`, `nerd` or `ascii`; overrides the `icons` setting |
| `VISUAL`, `EDITOR` | TUI | editor for `Ctrl+Shift+e` / `/edit` |
| `RIP_BIN` | `ripperdoc.lua`, `rip.lua` | the `rip` the Rex key mode and actions run (default `~/.local/bin/rip`) |
| `RX_SESSION`, `RX_REX`, `RX_LOCAL`, `RX_APP`, `RX_CALL`, `RX_MAX_WAIT`, `RX_LOG_*` | `rx` | see [rex.md](rex.md#the-rx-wrapper) |

ripd sets `RIPPERDOC_RX_SESSION`, `RIPPERDOC_RX_WINDOW`, `RIPPERDOC_RX_WINDOW_FILE`, `RIPPERDOC_RX_APP` and `RX_OWNER` for the agents it starts, so that `rx` names their jobs' blocks and files them by client. `RIPPERDOC_RX_SESSION_FILE` (the `REX_BLOCK` of the client that last wrote to the thread) is where `rx` finds the TUI to put a split beside; without that block the jobs go to windows of the session `rip-jobs` ([rex.md](rex.md#splits)).
