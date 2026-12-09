<p align="center">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/header-still.png">
    <img src="docs/assets/header.apng" width="100%" alt="RIPPERDOC">
  </picture>
</p>

<!-- The tagline lives in one constant: TAGLINE in crates/rip/src/tui/logo.rs (a test checks this line). `uv run scripts/readme_header.py` renders the animated header. -->
<p align="center"><b>Many agents. One nervous system.</b></p>

# Ripperdoc

Ripperdoc runs many coding-agent threads (Claude Code, Grok, any ACP agent) side by side and tells you which one needs you.
It has two parts. `ripd` is a daemon that owns the agent processes, keeps every thread in SQLite and survives restarts.
`rip` is the client: a terminal UI that works from 40 columns, so from a phone, plus a CLI for scripts.
One `ripd` runs per machine, and one `rip` can follow several machines at once.

Website and docs: [www.ripperdoc.dev](https://www.ripperdoc.dev).

<a href="https://www.ripperdoc.dev/#demo"><img src="docs/assets/reel.apng" width="100%" alt="Ripperdoc showreel: ask, review the diff, orchestrate a crew of agents. Click for the full video."></a>

<sub>21-second excerpt. <a href="https://www.ripperdoc.dev/#demo">Watch the full showreel</a>.</sub>

## Features

- **Threads that outlive the terminal**: close the TUI, reboot, come back. Sessions resume where they stopped.
- **Approvals with rules**: answer with `1`-`4`. "Always allow" saves a rule per project, and `rip rules` lists or removes them.
- **Permission modes**: `default`, `acceptEdits`, `auto`, `plan`, `full-access`. You can switch the agent, model and effort in the middle of a thread.
- **Usage and limits**: context, rate-limit windows and an energy (eco) estimate in the header, with details in `/usage`.
- **Undo that doesn't rely on the agent**: snapshots around every turn, a per-turn diff view (`F3`), `/undo`, `/fork`.
- **Search** across every thread (`/search`, `rip search`).
- **Worktree per thread**: `--worktree` gives a thread its own branch, and merged or stale worktrees are cleaned up automatically.
- **Routines**: agent tasks on a schedule or from a webhook. A turn stopped by a usage limit resumes when the limit resets.
- **Several machines**: `rip host invite` / `rip host link` (or `add`), `--host`, `--all-hosts`, one merged thread list in the TUI, and agents that delegate a thread to another machine.
- **Rex integration**: a key mode, program status and resume, the `rx` command wrapper, Rex mobile at ~45 columns, `rip watch` and per-thread status records for notifications on every Rex client, and `contrib/rex/rip.lua` actions (open, send, approve).
- **Orchestrate**: `Ctrl+o` starts a coordinator thread that runs a program of worker threads, with an inbox and gates; `rip orch` is its bookkeeping.
- **Share a Rex terminal**: `rip share` lets a thread read your terminal; typing into it asks you first.
- **Themes**: `ripperdoc` (the default), `terminal` (your terminal's own colours), `cyberpunk` and a dozen more.
- **T3 Code import**: threads with their history, and scheduled tasks.

## Install

You need:

| | |
| --- | --- |
| optional: Rust toolchain with `cargo` | only to build from source: edition 2024, so Rust 1.85 or newer ([rustup.rs](https://rustup.rs)) |
| `git` | snapshots, worktrees and file completion use it |
| Claude Code CLI `claude` | installed and logged in (`claude` works in a terminal) |
| optional: `grok` | for Grok threads (`grok agent stdio`) |
| optional: [Rex](https://www.superlogical.com/rex) | terminal integration, see [docs/rex.md](docs/rex.md) |
| optional: a Nerd Font | only for `icons=nerd`; the default icons are plain Unicode |

Prebuilt binaries for macOS and Linux (Apple Silicon and Intel, x86_64 and arm64) come with every [GitHub release](https://github.com/szamski/ripperdoc-tui/releases/latest). They are not code-signed. You need both `ripd` and `rip`, in the same directory: `rip` starts the `ripd` next to it.

**Homebrew** (macOS and Linux) installs both:

```sh
brew install szamski/tap/ripperdoc
```

**curl**, without Homebrew or Rust, runs the `ripd` and `rip` installers of the latest release (`install.sh`). They put both in `~/.cargo/bin` (or `$CARGO_HOME/bin`) and add that directory to your `PATH` if it is missing:

```sh
curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/install.sh | sh
```

**From source** (ripperdoc is not published on crates.io):

```sh
git clone https://github.com/szamski/ripperdoc-tui.git
cd ripperdoc-tui
cargo install --locked --path crates/ripd
cargo install --locked --path crates/rip
```

This also puts `ripd` and `rip` in `~/.cargo/bin`.

## Quick start

```sh
rip doctor                                   # check the install; prints a fix for each problem
cd ~/code/app && rip                         # open the TUI here; type a prompt, press Enter
rip thread new --provider claude "explain the build"   # or start a thread from the shell
rip ls                                       # list threads
rip tail <thread-id>                         # follow one thread's events live
rip demo                                     # review mode: an autopilot plays the real TUI on scripted agents (touches none of your threads); see docs/review-mode.md
```

In the TUI, `?` lists every key and `/` lists the commands. `Ctrl+r` picks a thread and `Esc` goes back Home.
More detail: [docs/getting-started.md](docs/getting-started.md).

## Set up with Claude

Ripperdoc ships a Claude Code skill that walks you through setup (install, Rex, hosts, service):

```sh
rip setup skill          # installs the `ripperdoc-setup` skill into ~/.claude/skills (--force overwrites)
```

Then open Claude Code and ask it to **"set up ripperdoc"**. The skill runs `rip doctor --json` and fixes what it finds, step by step.
You can run `rip doctor` yourself at any time.

## Documentation

| Guide | |
| --- | --- |
| [Getting started](docs/getting-started.md) | install, first run, `rip doctor`, first thread |
| [The TUI](docs/tui.md) | layout, keys, slash commands, approvals, phone use |
| [Agents and permissions](docs/agents-and-permissions.md) | Claude, Grok, ACP, modes, rules, switching agents, questions |
| [Rex](docs/rex.md) | key mode, `rx` wrapper, status pane, Rex mobile, `rip watch` |
| [Several machines](docs/hosts.md) | `rip host`, `--all-hosts`, remote access, `rip service` |
| [Routines](docs/routines.md) | schedules, webhooks, resume after a usage limit |
| [Worktrees and undo](docs/worktrees-and-undo.md) | worktrees, cleanup, snapshots, diff, undo, fork |
| [Configuration](docs/configuration.md) | every config key, themes, environment variables |
| [Migrating from T3 Code](docs/migrating-from-t3.md) | `rip import t3`, routines import |
| [Troubleshooting](docs/troubleshooting.md) | common problems, logs |
| [Architecture](docs/architecture.md) | how the pieces fit |

Full index: [docs/index.md](docs/index.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Bug reports should include `rip doctor --json`.
Questions and ideas go to [Discussions](https://github.com/szamski/ripperdoc-tui/discussions).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Brand assets (wordmark, the `R` glyph, app icon, banner) are in [docs/assets](docs/assets).
