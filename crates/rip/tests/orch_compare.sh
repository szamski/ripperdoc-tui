#!/usr/bin/env bash
# Runs one command script against the bun/TS `orch` (ORCH_TS) and `rip orch` (RIP) and diffs stdout
# and exit codes; stderr too, except for usage errors where only the exit code is compared (clap and
# commander word them differently). Not part of `cargo test`: it needs bun and the reference scripts.
#   ORCH_TS=~/.claude/skills/poteto-mode/scripts/orch/orch.ts RIP=target/debug/rip \
#     crates/rip/tests/orch_compare.sh [workdir]
set -u
: "${ORCH_TS:?path to orch.ts}" "${RIP:?path to the rip binary}"
RIP=$(cd "$(dirname "$RIP")" && pwd)/$(basename "$RIP")
W=${1:-$(mktemp -d)}
# ripd is autostarted by rip and never exits on its own while it has no agents.
trap 'kill $(lsof -t "$W/home/ripd.sock" 2>/dev/null) 2>/dev/null' EXIT
rm -rf "$W" && mkdir -p "$W/bin" "$W/repo"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z

# A repo with two stacked branches and a fake `gt` that describes them.
git -C "$W/repo" init -q -b main
git -C "$W/repo" commit -q --allow-empty -m base
git -C "$W/repo" checkout -q -b stack/one && git -C "$W/repo" commit -q --allow-empty -m one
git -C "$W/repo" checkout -q -b stack/two && git -C "$W/repo" commit -q --allow-empty -m two
cat >"$W/bin/gt" <<'EOF'
#!/bin/sh
shift # --no-interactive
case "$1" in
  log) printf '\033[2m◯ main\033[0m\n◯ stack/one\n◉ stack/two (current)\n' ;;
  info) case "$2" in
    stack/one) echo 'PR #10 (Merged) first change' ;;
    stack/two) echo '[origin] PR #11 (Needs approvals) second change' ;;
    *) exit 1 ;; esac ;;
esac
EOF
chmod +x "$W/bin/gt"

scenario() {
  t init
  t unit add u1 --track alpha --brief "first brief"
  t unit add u2 --track beta
  t unit add u1 --track alpha
  t unit add $'bad\tid' --track x
  t unit add u9 --track ""
  t unit set u1 --state in-flight --branch b1 --pr 12 --sha abc123
  t unit set u1 --state done
  t unit set u1 --state "weird state"
  t unit set nope --state done
  t unit get u1
  t unit get nope
  t unit list
  t unit list --state done
  t unit list --track beta
  t --json unit list
  t --json unit get u1
  t unit counts
  t --json unit counts
  t ledger record 12 abc123 live-ui-verified --evidence "ran it" --verifier v1
  t ledger record 12 abc123 unit-test-verified --evidence "second"
  t ledger record 13 abc123 bogus --evidence x
  t ledger record 13 abc123 type-check-only --evidence $'multi\nline'
  t ledger check 12 abc123
  t --json ledger check 12 abc123
  t ledger check 12 def
  t --json ledger check 12 def
  t ledger summary
  t --json ledger summary
  t inbox push w1 u1 done --report "r1"
  t inbox push w1 u1 done --report "r1"
  t inbox push w2 u2 failed
  t inbox push w3 u2 "odd status"
  t inbox count
  t inbox drain --peek
  t --json inbox drain --peek
  t inbox drain
  t inbox count
  t inbox drain
  t --json inbox drain
  t gate park g1 --question "Q?" --options "a|b" --default a
  t gate park g1 --question "Q?" --options "a|b" --default a
  t gate park g2 --question "Q2?" --options "x|y" --default y
  t gate list
  t --json gate list
  t gate resolve g1 --answer a
  t gate resolve g1 --answer b
  t gate resolve nope --answer b
  t gate list
  t standing add "always test"
  t standing add "never force-push"
  t standing show
  t --json standing show
  t status
  t status
  t --json status
  t unit add u3 --track alpha
  t status
  t frontier show
  t --json frontier show
  t frontier set --repo "$W/repo"
  t frontier set --repo "$W/repo" --prs 10,11
  t frontier set --repo "$W/repo" --prs 10,12
  t frontier set --repo "$W/repo" --prs 11,10
  t frontier set --repo "$W/repo" --prs 10,10
  u frontier set --repo "$W/repo" --prs 0
  u frontier set --repo "$W/repo" --prs 10,
  t frontier show
  t --json frontier show
  t status
  t frontier set --repo "$W/nope"
  NOGT=1 t frontier set --repo "$W/repo"
  u
  u unit
  u unit add
  u unit set u1
  u ledger record 0 abc live-ui-verified --evidence x
  u ledger record abc abc live-ui-verified --evidence x
  u inbox push a
  u frobnicate
}

BUNDIR=$(dirname "$(command -v bun)")
run() { # mode store-dir out-file
  local mode=$1 S=$2 out=$3
  : >"$out"
  t() { local rc o e p="$W/bin:$PATH"
    [ -n "${NOGT:-}" ] && p=$BUNDIR:/usr/bin:/bin
    o=$(cd "$W" && PATH="$p" cmd "$@" 2>"$W/err"); rc=$?
    e=$(cat "$W/err")
    { echo "\$ $*"; echo "$o" | sed 's/^/out: /'; echo "$e" | sed 's/^/err: /'; echo "rc: $rc"; } >>"$out"; }
  u() { local rc o
    o=$(cd "$W" && PATH="$W/bin:$PATH" cmd "$@" 2>/dev/null); rc=$?
    { echo "\$ $* [usage]"; echo "$o" | sed 's/^/out: /'; echo "rc: $rc"; } >>"$out"; }
  if [ "$mode" = ts ]; then
    cmd() { bun "$ORCH_TS" --store "$S" "$@"; }
  else
    cmd() { RIPPERDOC_HOME="$W/home" RIPPERDOC_IDLE_SECS=2 "$RIP" orch --store "$S" "$@"; }
  fi
  scenario
}

norm() { sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z/<TS>/g; s/[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}-[0-9]{2}-[0-9]{2}-[0-9]{3}Z-[A-Za-z0-9-]+\.tsv/<FILE>/g' "$1"; }

run ts "$W/ts/prog" "$W/ts.out"
run rip "$W/rip/prog" "$W/rip.out"
# The two runs name different stores; make the paths equal before diffing.
sed -i.bak "s#$W/ts/#STORE/#g" "$W/ts.out"; sed -i.bak "s#$W/rip/#STORE/#g" "$W/rip.out"
norm "$W/ts.out" >"$W/ts.norm"; norm "$W/rip.out" >"$W/rip.norm"
if diff -u "$W/ts.norm" "$W/rip.norm" >"$W/diff.txt"; then
  echo "orch parity: identical ($(grep -c '^\$ ' "$W/ts.norm") commands)"
else
  echo "orch parity: DIFFERENCES"; cat "$W/diff.txt"; echo "(workdir $W)"; exit 1
fi

# `orch export <slug> <dir>` must reproduce the files the TS orch keeps in its store.
RIPPERDOC_HOME="$W/home" "$RIP" orch --store "$W/rip/prog" export prog "$W/export" >/dev/null || exit 1
bad=0
for f in $(cd "$W/ts/prog" && find . -type f | sort); do
  if ! diff -u <(norm "$W/ts/prog/$f") <(norm "$W/export/$f") >"$W/export.diff"; then
    echo "export differs: $f"; cat "$W/export.diff"; bad=1
  fi
done
extra=$(cd "$W/export" && find . -type f | sort | diff - <(cd "$W/ts/prog" && find . -type f | sort))
[ -n "$extra" ] && { echo "export file list differs:"; echo "$extra"; bad=1; }
[ $bad = 0 ] && echo "orch export: identical files ($(cd "$W/ts/prog" && find . -type f | wc -l | tr -d " "))"
exit $bad
