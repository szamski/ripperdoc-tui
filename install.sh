#!/bin/sh
# Installs ripd and rip from the latest GitHub release: runs the two cargo-dist installers.
#   curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/install.sh | sh
# Both land in ~/.cargo/bin (or $CARGO_HOME/bin), which the installers add to PATH if missing.
set -eu

base="https://github.com/szamski/ripperdoc-tui/releases/latest/download"

fail() {
  echo "install.sh: $*" >&2
  exit 1
}

command -v curl >/dev/null 2>&1 || fail "curl is required"
tmp=$(mktemp -d) || fail "cannot create a temporary directory"
trap 'rm -rf "$tmp"' EXIT

for app in ripd rip; do
  echo "Installing $app ..."
  # Downloaded to a file first: a failed download piped into sh would "succeed" with no script.
  curl --proto '=https' --tlsv1.2 -fsSL -o "$tmp/$app.sh" "$base/$app-installer.sh" ||
    fail "cannot download $base/$app-installer.sh (is there a release for this platform?)"
  sh "$tmp/$app.sh" || fail "the $app installer failed"
done

echo "Done. Run: rip doctor"
