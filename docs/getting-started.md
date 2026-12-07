# Getting started

## 1. Install

Prerequisites:

- `git`.
- The Claude Code CLI, `claude`, on your `PATH` and logged in. Run `claude` once in a terminal to check.
- Optional: `grok` for Grok threads, [Rex](https://www.superlogical.com/rex) for terminal integration, and a Nerd Font if you want `icons=nerd`.

Prebuilt binaries for macOS and Linux (Apple Silicon and Intel, x86_64 and arm64) come with every [GitHub release](https://github.com/szamski/ripperdoc-tui/releases/latest). They are not code-signed. You need both `ripd` and `rip`; `rip` starts the `ripd` that sits next to it, so keep the two binaries in the same directory.

Homebrew (macOS and Linux) installs both:

```sh
brew install szamski/tap/ripperdoc
```

The curl one-liner, without Homebrew or Rust, runs the `ripd` and `rip` installers of the latest release (`install.sh`). They put both in `~/.cargo/bin` (or `$CARGO_HOME/bin`) and add that directory to your `PATH` if it is missing:

```sh
curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/install.sh | sh
```

From source (ripperdoc is not on crates.io; this needs Rust 1.85 or newer with `cargo`, because the workspace uses edition 2024):

```sh
git clone https://github.com/szamski/ripperdoc-tui.git
cd ripperdoc-tui
cargo install --locked --path crates/ripd
cargo install --locked --path crates/rip
```

Both binaries land in `~/.cargo/bin` this way too.

## 2. Check the install

```sh
rip doctor
```

`rip doctor` checks the install and prints a fix under every finding that has one. It starts nothing and changes nothing: it only looks (it runs `claude --version`, and `ripd --version` when ripd isn't running). Exit status is 1 if anything failed, 0 otherwise (warnings are fine).
`rip doctor --json` prints the same findings as JSON, for scripts and bug reports: `{"ok": bool, "checks": [{"id", "level", "message", "fix"}]}`, with `level` one of `ok`, `warn`, `fail`.

Output on a clean machine (a Mac with Claude Code and git, outside Rex, ripd not started yet; the home directory is shown as `/home/me`):

```text
ripperdoc doctor
✓ rip 0.1.0 and the ripd binary 0.1.0 match (ripd is not running)
✓ ripd is not running; the next `rip` starts it (/home/me/.cargo/bin/ripd)
✓ /home/me/.local/share/ripperdoc will be created on first run
✓ claude 2.1.0 (Claude Code) (/usr/local/bin/claude)
✓ `grok` is not on PATH (optional: only the grok agent needs it)
    → install the grok CLI if you want `agent=grok` threads
✓ git found (/usr/bin/git)
✓ not running in Rex (optional integration)
✓ truecolor terminal (COLORTERM)
✓ Nerd Font cannot be detected from here (icons=unicode works without one)
    → check: `printf '\ue0a0 \uf121\n'` shows two icons, not boxes; then Settings `icons` = nerd
✓ `rx` wrapper not needed without Rex
✓ Rex key mode not needed without Rex
✓ no saved hosts
    → optional, other machines running ripd: `rip host add NAME ws://... --token-file FILE`
✓ no login service (ripd starts on first use)
    → optional, for a machine reached over --ws: `rip service install --dry-run`
✓ webhook routines not checked (ripd is not running)
✓ no T3 Code data

15 ok, 0 warning(s), 0 failure(s)
```

`✓` is fine, `!` is a warning and `✗` is a failure. A `→` line is the fix, and it also appears under a few `✓` lines as an optional tip. The same check inside Rex, on a machine without `claude` and without `COLORTERM`: the missing `claude` is the one failure (`✗`), the rest are warnings (`!`) and the exit status is 1:

```text
ripperdoc doctor
✓ rip 0.1.0 and the ripd binary 0.1.0 match (ripd is not running)
✓ ripd is not running; the next `rip` starts it (/home/me/.cargo/bin/ripd)
✓ /home/me/.local/share/ripperdoc will be created on first run
✗ `claude` is not on PATH
    → install Claude Code, run `claude` once to log in, and make sure its directory is on PATH
✓ `grok` is not on PATH (optional: only the grok agent needs it)
    → install the grok CLI if you want `agent=grok` threads
✓ git found (/usr/bin/git)
✓ running in Rex
! COLORTERM is unset: the neon logo and the cyberpunk theme approximate their colours
    → use a truecolor terminal (or `export COLORTERM=truecolor` if yours is one); Settings `color` picks 256 or 16
✓ Nerd Font cannot be detected from here (icons=unicode works without one)
    → check: `printf '\ue0a0 \uf121\n'` shows two icons, not boxes; then Settings `icons` = nerd
! the `rx` wrapper is not on PATH (optional: agent windows in Rex)
    → `install -m755 contrib/rex/rx ~/.local/bin/rx` from the repository
! no Rex config at /home/me/.config/rex/init.lua (REX_CONFIG names another place)
    → add to /home/me/.config/rex/init.lua: dofile(os.getenv("HOME") .. "/<repo>/contrib/rex/ripperdoc.lua"), then `rex config reload`
✓ no saved hosts
    → optional, other machines running ripd: `rip host add NAME ws://... --token-file FILE`
✓ no login service (ripd starts on first use)
    → optional, for a machine reached over --ws: `rip service install --dry-run`
✓ webhook routines not checked (ripd is not running)
✓ no T3 Code data

11 ok, 3 warning(s), 1 failure(s)
```

What each check means, and what to do, is in [troubleshooting.md](troubleshooting.md#what-rip-doctor-checks).

### Guided setup with Claude

```sh
rip setup
```

`rip setup` only prints the three steps below (it changes nothing):

```text
ripperdoc setup
  1. rip doctor                 check this install: what works, what to fix
  2. rip setup skill            install the guided-setup skill into ~/.claude/skills
  3. ask Claude Code:           "set up ripperdoc"
Later, on your own:
  rip service install --dry-run     run ripd at login
  rip host add NAME ws://...        use another machine's ripd
  rip import t3 --list              bring in T3 Code threads
```

```sh
rip setup skill
```

This installs the `ripperdoc-setup` Claude Code skill into `~/.claude/skills/ripperdoc-setup`. `--dir DIR` installs it somewhere else, and `--force` overwrites a copy that differs. Running it twice is harmless:

```text
$ rip setup skill --dir /tmp/skills
installed /tmp/skills/ripperdoc-setup
Use it: open Claude Code (restart it if it was running) and ask "set up ripperdoc".
$ rip setup skill --dir /tmp/skills
/tmp/skills/ripperdoc-setup is already up to date
```

Then ask Claude Code to "set up ripperdoc". The skill runs `rip doctor --json` and walks you through what is left: Rex, hosts, the service.

## 3. First run

```sh
cd ~/code/app
rip
```

`rip` with no arguments opens the TUI. If no `ripd` is running, it starts one in the background. The daemon's output goes to `ripd.log` in the ripperdoc home (see [configuration](configuration.md#where-things-live)).

You land on **Home**: the logo, a menu and a prompt. The first time, one extra line under the logo says `New here? rip setup skill installs a guided setup · rip doctor checks your install`. `Esc`, a click on it, or quitting the TUI once hides it for good (the marker is the file `welcomed` in the ripperdoc home; delete it to see the line again). Type what you want and press Enter. A new thread starts in the current directory with the current agent (Claude by default) and opens.

Useful keys right away:

| Key | What it does |
| --- | --- |
| `?` (empty prompt) | every key and command |
| `Esc` | back to Home |
| `Ctrl+r` | pick a thread |
| `Shift+Tab` | next permission mode |
| `1`-`4` | answer an approval |
| `Ctrl+q` | quit; agents keep running in `ripd` |

The full list is in [tui.md](tui.md).

## 4. First thread from the shell

```sh
rip thread new --provider claude --cwd ~/code/app "list the TODOs in src/"
rip ls
rip tail <thread-id>               # replay, then follow; Ctrl-C stops
rip send <thread-id> "now fix the first one"
```

`rip send` sends to an idle thread. When the agent asks for permission, answer in the TUI, or from the shell:

```sh
rip approve <thread-id> <request-id> allow
```

## 5. Next steps

- Pick a permission mode and learn about rules: [agents-and-permissions.md](agents-and-permissions.md).
- Use Rex, including from a phone: [rex.md](rex.md).
- Reach other machines: [hosts.md](hosts.md).
- Keep `ripd` running at login: `rip service install` ([hosts.md](hosts.md#run-ripd-as-a-service)).
