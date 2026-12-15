#!/usr/bin/env bash
# Lists upstream Orca bot commits newer than the TTbot sync baseline, grouped by TTbot area.
# Usage: scripts/orca-sync.sh [ORCA_REPO] [--no-fetch]
#   ORCA_REPO defaults to $ORCA_REPO. Only `git fetch` touches the clone; its work tree is never changed.
# After porting, set the `Synced upstream:` line in crates/tern-bot/ORCA_SYNC.md to the printed tip.
set -euo pipefail

fetch=1
repo="${ORCA_REPO:-}"
for arg in "$@"; do
  case "$arg" in
    --no-fetch) fetch=0 ;;
    *) repo="$arg" ;;
  esac
done
[ -n "$repo" ] || { echo "usage: $0 <orca-clone> [--no-fetch] (or set ORCA_REPO)" >&2; exit 2; }

root="$(cd "$(dirname "$0")/.." && pwd)"
base="$(grep -m1 -oE '^Synced upstream: `[0-9a-f]{7,40}`' "$root/crates/tern-bot/ORCA_SYNC.md" | grep -oE '[0-9a-f]{7,40}')"
[ -n "$base" ] || { echo "no 'Synced upstream:' line in crates/tern-bot/ORCA_SYNC.md" >&2; exit 2; }

g() { git -C "$repo" "$@"; }
[ "$fetch" = 1 ] && g fetch --quiet origin main
tip="$(g rev-parse --short=11 origin/main)"
echo "baseline $base -> upstream $tip ($(g rev-list --count "$base..origin/main") commits total)"

seen="$(mktemp)"
trap 'rm -f "$seen"' EXIT
area() {
  local name="$1"; shift
  local out
  out="$(g log --reverse --no-merges --format='%h %ad %s' --date=short "$base..origin/main" -- "$@")"
  [ -n "$out" ] || return 0
  printf '\n## %s (%s)\n%s\n' "$name" "$(printf '%s\n' "$out" | wc -l | tr -d ' ')" "$out"
  printf '%s\n' "$out" | cut -d' ' -f1 >> "$seen"
}

# Keep in sync with the area table in crates/tern-bot/ORCA_SYNC.md.
area items 'src/main/bots/bot-item*' 'src/main/bots/bot-items*' 'src/shared/bots/bot-item*' \
  'src/cli/bots/bot-item*' 'src/shared/work-items' 'src/main/bots/*needs-you*' 'src/main/bots/*snooze*' 'src/main/bots/*wait*'
area orchestration 'src/main/runtime/orchestration' 'src/cli/orchestration' 'src/shared/orchestration'
area automations 'src/main/automations' 'src/shared/automations' 'src/cli/automations' \
  'src/main/bots/*look-around*' 'src/main/bots/*tidy*' 'src/main/bots/*memory-upkeep*' 'src/main/bots/*automation*'
area memory-preamble-skills 'src/main/bots/bot-preamble*' 'src/main/bots/*memory*' 'src/main/bots/*skill*' \
  'src/main/bots/bot-home*' 'src/main/bots/*quiet*' 'src/shared/bots/*memory*' 'src/shared/bots/*preamble*' \
  'src/cli/bots/bot-memory*' 'src/main/memory'
area groups 'src/main/bots/bot-group*' 'src/shared/bots/bot-group*' 'src/cli/bots/*group*'

# Remaining bot commits (connectors, UI, cloud, sharing...): listed for awareness, rarely ported.
other="$(g log --reverse --no-merges --format='%h %ad %s' --date=short "$base..origin/main" -- \
  src/main/bots src/shared/bots src/cli/bots | awk 'NR==FNR{s[$1];next} !($1 in s)' "$seen" -)"
[ -z "$other" ] || printf '\n## other-bot (%s)\n%s\n' "$(printf '%s\n' "$other" | wc -l | tr -d ' ')" "$other"
