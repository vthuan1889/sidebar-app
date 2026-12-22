#!/usr/bin/env bash
# Sync skills from the Skill Manager bot home to local omp/agy and enabled remote hosts.
# Usage: scripts/sync-skills.sh [skill-name ...]
#        scripts/sync-skills.sh --delete <skill-name>
set -uo pipefail

if [ -z "${HOME:-}" ]; then
  HOME="${USERPROFILE:-$(cd ~ && pwd)}"
  HOME="${HOME//\\//}"
fi
export HOME

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC_ROOT="${SKILL_SYNC_SOURCE:-$HOME/.tern-bots/bots/skill-manager/skills}"

if [ -n "${TERN_BOT_BIN:-}" ]; then
  :
elif [ -x "$REPO_ROOT/target/release/tern-bot.exe" ]; then
  TERN_BOT_BIN="$REPO_ROOT/target/release/tern-bot.exe"
elif command -v tern-bot >/dev/null 2>&1; then
  TERN_BOT_BIN="$(command -v tern-bot)"
elif [ -x "$HOME/.tern-bots/bin/tern-bot.exe" ]; then
  TERN_BOT_BIN="$HOME/.tern-bots/bin/tern-bot.exe"
else
  echo "ERROR: tern-bot binary not found; set TERN_BOT_BIN" >&2
  exit 1
fi

delete_mode=0
if [ "${1:-}" = "--delete" ]; then
  delete_mode=1
  shift
  if [ "$#" -eq 0 ]; then
    echo "Usage: $0 --delete <skill-name>..." >&2
    exit 2
  fi
fi

skills=()
if [ "$#" -gt 0 ]; then
  skills=("$@")
else
  for d in "$SRC_ROOT"/*/; do
    [ -f "$d/SKILL.md" ] && skills+=("$(basename "$d")")
  done
fi

if [ "${#skills[@]}" -eq 0 ]; then
  echo "No skills found in $SRC_ROOT"
  exit 0
fi

for name in "${skills[@]}"; do
  case "$name" in
    ""|*[!A-Za-z0-9._-]*) echo "ERROR: invalid skill name '$name'" >&2; exit 2 ;;
  esac
  if [ "$delete_mode" -eq 0 ] && [ ! -f "$SRC_ROOT/$name/SKILL.md" ]; then
    echo "ERROR: $SRC_ROOT/$name/SKILL.md not found" >&2
    exit 2
  fi
done

failed=0

# Local agents: omp reads ~/.agents/skills, agy reads ~/.gemini/skills.
for name in "${skills[@]}"; do
  for target in "$HOME/.agents/skills" "$HOME/.gemini/skills"; do
    if [ "$delete_mode" -eq 1 ]; then
      rm -rf "${target:?}/$name"
    else
      mkdir -p "$target"
      rm -rf "${target:?}/$name"
      cp -a "$SRC_ROOT/$name" "$target/$name" || { echo "FAIL local $target/$name" >&2; failed=1; }
    fi
  done
  if [ "$delete_mode" -eq 1 ]; then
    echo "Deleted $name from local (~/.agents/skills, ~/.gemini/skills)"
  else
    echo "Synced $name -> local (~/.agents/skills, ~/.gemini/skills)"
  fi
done

if ! hosts_json="$("$TERN_BOT_BIN" host ls --json 2>/dev/null)"; then
  echo "ERROR: cannot list hosts via '$TERN_BOT_BIN host ls --json'" >&2
  exit 1
fi

while IFS=$'\t' read -r host os transport enabled online; do
  [ "$transport" = "ssh" ] || { echo "SKIP $host (transport: $transport)"; continue; }
  if [ "$enabled" != "true" ] || [ "$online" != "true" ]; then
    echo "SKIP $host (enabled=$enabled online=$online)"
    continue
  fi

  for name in "${skills[@]}"; do
    if [ "$delete_mode" -eq 1 ]; then
      if [ "$os" = "windows" ]; then
        ssh -n -o BatchMode=yes -o ConnectTimeout=8 "$host" "rmdir /s /q \"%USERPROFILE%\\.agents\\skills\\$name\" 2>nul & rmdir /s /q \"%USERPROFILE%\\.gemini\\skills\\$name\" 2>nul & exit /b 0" \
          || { echo "FAIL $host $name" >&2; failed=1; continue; }
      else
        ssh -n -o BatchMode=yes -o ConnectTimeout=8 "$host" "rm -rf \"\$HOME/.agents/skills/$name\" \"\$HOME/.gemini/skills/$name\"" \
          || { echo "FAIL $host $name" >&2; failed=1; continue; }
      fi
      echo "Deleted $name -> $host"
      continue
    fi

    if [ "$os" = "windows" ]; then
      cmd="mkdir \"%USERPROFILE%\\.agents\\skills\" 2>nul & rmdir /s /q \"%USERPROFILE%\\.agents\\skills\\$name\" 2>nul & tar -xf - -C \"%USERPROFILE%\\.agents\\skills\" & mkdir \"%USERPROFILE%\\.gemini\\skills\" 2>nul & rmdir /s /q \"%USERPROFILE%\\.gemini\\skills\\$name\" 2>nul & xcopy /e /i /y /q \"%USERPROFILE%\\.agents\\skills\\$name\" \"%USERPROFILE%\\.gemini\\skills\\$name\" >nul"
      if tar -C "$SRC_ROOT" -cf - "$name" | ssh -o BatchMode=yes -o ConnectTimeout=8 "$host" "$cmd"; then
        echo "Synced $name -> $host (omp/agents + agy/gemini)"
      else
        echo "FAIL $host $name" >&2
        failed=1
      fi
    else
      remote="mkdir -p \"\$HOME/.agents/skills\" \"\$HOME/.gemini/skills\" && rm -rf \"\$HOME/.agents/skills/$name\" && tar -C \"\$HOME/.agents/skills\" -xf - && rm -rf \"\$HOME/.gemini/skills/$name\" && cp -a \"\$HOME/.agents/skills/$name\" \"\$HOME/.gemini/skills/$name\""
      if tar -C "$SRC_ROOT" -cf - "$name" | ssh -o BatchMode=yes -o ConnectTimeout=8 "$host" "$remote"; then
        echo "Synced $name -> $host (omp/agents + agy/gemini)"
      else
        echo "FAIL $host $name" >&2
        failed=1
      fi
    fi
  done
done < <(printf '%s' "$hosts_json" | jq -r '.hosts[] | select(.host_kind == "remote") | [(.host_name // ""), (.remote_os // ""), (.transport // ""), ((.enabled // false) | tostring), ((.online // false) | tostring)] | @tsv')

if [ "$failed" -ne 0 ]; then
  echo "Some targets failed." >&2
  exit 1
fi
