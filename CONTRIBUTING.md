# Contributing

Thanks for helping. This page covers the dev setup, the checks a PR must pass, and the rules the test suite relies on.

## Dev setup

You need Rust 1.85 or newer (edition 2024) and `git`. You don't need `claude` or `grok` to build or test.

```sh
git clone https://github.com/szamski/ripperdoc-tui.git
cd ripperdoc-tui
cargo build --workspace
```

Run your build without touching your real ripperdoc data by pointing it at a scratch home:

```sh
export RIPPERDOC_HOME=$(mktemp -d)
cargo run -q -p rip --            # TUI; starts target/debug/ripd next to it
cargo run -q -p rip -- ls --help
```

Layout: `crates/ripd` (daemon), `crates/rip` (TUI and CLI), `crates/rip-proto` (shared types). See [docs/architecture.md](docs/architecture.md).

## Checks

Every PR must pass these three:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Test rules

- **Never run real agents in tests.** Tests put fake `claude` and ACP agents (small shell scripts) first in `PATH`. See `crates/ripd/tests/common/mod.rs` and `crates/ripd/tests/e2e.rs`. A test must not need network access, an API key, or a logged-in CLI.
- **Use a temp home.** Each test gets its own `RIPPERDOC_HOME`. Never read or write the developer's real config.
- **Git in tests** must not depend on the developer's git config. Pass `-c commit.gpgsign=false` (and `-c tag.gpgsign=false`) and set an author, the way the existing helpers do.
- **No notifications from tests.** ripd stays silent under `cargo test`. Keep it that way, and use `RIPPERDOC_NO_NOTIFY=1` for anything you start by hand.
- **TUI tests** draw with ratatui's `TestBackend`, at a phone width (45 columns) and a laptop width (120 columns) at least. A layout change should come with an assertion at both widths. Examples: `crates/rip/src/tui/tests_look.rs`.
- **Themes.** The `terminal` theme may only use the terminal's own colours (default, ANSI, dim, reverse). No `Color::Rgb` and no palette index outside Home and the logo. `tests_look.rs` checks every main screen at 45 and 120 columns. New colours go through a role in `crates/rip/src/tui/theme.rs`.
- **Keys and commands** live in one table, `crates/rip/src/tui/keys.rs`. Add a key or `/command` there, so the footer, `/help` and the popup stay true. Update [docs/tui.md](docs/tui.md) in the same PR.
- Deterministic time: logic that depends on the clock (scheduler, limits) takes the clock as a parameter. Test it with a fake clock, not `sleep`.

## Commits

Use short conventional-style subjects in the imperative, scoped when it helps. Examples from the history:

```text
feat: routines, auto-resume after usage reset, agent switch and AskUserQuestion
fix: harden threads, routines and webhooks; TUI polish found in review
feat(rex): key mode with thread picker, rip ls --json
fix(tui): one-line approvals, rx-home idle exit
```

Each commit should be one coherent change that builds and passes the checks. Use the body for the why, and for what changed for the user.

## Pull requests

- Keep the scope to one change. Open an issue first for larger features or design changes.
- Fill in the PR template: summary, how you tested, and screenshots for TUI changes at 45 and 120 columns.
- Update the docs (`README.md`, `docs/`) when behaviour, commands, keys or config keys change. Every command you document should be checked against `rip <cmd> --help`.
- Don't commit tokens, `$RIPPERDOC_HOME` contents, or personal paths.
- CI builds releases only; it does not run the tests on PRs. Run the three checks locally and say so in the PR.
- Before merge a maintainer comments `@claude review`: Claude reviews the diff and sets the required `claude-review` status (`success`, or `failure` when something must change). A new push needs a new review.

## License

ripperdoc-tui is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion is dual-licensed as above, without any additional terms or conditions.
