#!/usr/bin/env bash
# Print the sibling commits a CI job checks out, as NAME_REF=<sha> lines for $GITHUB_ENV.
#
#   sibling-refs.sh pinned   the commits in scripts/qualified-inputs.json ("sources")
#   sibling-refs.sh heads    each sibling's current `main` on GitHub
#
# scripts/qualified-inputs.json is the only place the pinned commits are written
# down. The workflows load them through this script and carry no copy of their own.
#
# Either mode also writes a table comparing the pins with `main` to
# $GITHUB_STEP_SUMMARY (standard error outside GitHub Actions). In `pinned` mode
# that comparison is best effort: a failed lookup never fails the job.
set -euo pipefail

mode=${1:?usage: sibling-refs.sh pinned|heads}
case "$mode" in pinned | heads) ;; *)
  echo "usage: sibling-refs.sh pinned|heads" >&2
  exit 2
  ;;
esac

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
summary=${GITHUB_STEP_SUMMARY:-/dev/stderr}

variable() {
  case "$1" in
    Petrel) echo PETREL_REF ;;
    PetrelCatbird) echo PETREL_CATBIRD_REF ;;
    catbird-mls) echo CATBIRD_MLS_REF ;;
    catbird-mls-web) echo CATBIRD_MLS_WEB_REF ;;
    catbird-atproto) echo CATBIRD_ATPROTO_REF ;;
    labyrinth) echo LABYRINTH_REF ;;
    *)
      echo "no workflow variable for sibling $1" >&2
      return 1
      ;;
  esac
}

main_head() {
  git ls-remote "https://github.com/joshlacal/$1.git" refs/heads/main | cut -f1
}

# Commits on main that the pin does not have. Empty when GitHub does not answer.
commits_behind() {
  local url="https://api.github.com/repos/joshlacal/$1/compare/$2...$3"
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fsS --max-time 20 -H "Authorization: Bearer $GITHUB_TOKEN" "$url" 2>/dev/null
  else
    curl -fsS --max-time 20 "$url" 2>/dev/null
  fi |
    sed -nE 's/^ *"ahead_by": *([0-9]+),?$/\1/p' | head -n 1
}

# Compare two commits and return a human-readable lag string (fail-open).
commit_lag() {
  local repo=$1 local_rev=$2 upstream_rev=$3
  if [ "$local_rev" = "$upstream_rev" ]; then
    echo "0 (in sync)"
    return 0
  fi
  local url="https://api.github.com/repos/joshlacal/$repo/compare/$local_rev...$upstream_rev"
  local body ahead behind
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    body=$(curl -fsS --max-time 20 -H "Authorization: Bearer $GITHUB_TOKEN" "$url" 2>/dev/null || true)
  else
    body=$(curl -fsS --max-time 20 "$url" 2>/dev/null || true)
  fi
  ahead=$(printf '%s\n' "$body" | sed -nE 's/^ *"ahead_by": *([0-9]+),?$/\1/p' | head -n 1)
  behind=$(printf '%s\n' "$body" | sed -nE 's/^ *"behind_by": *([0-9]+),?$/\1/p' | head -n 1)
  if [ -n "$ahead" ] && [ -n "$behind" ]; then
    if [ "$ahead" -eq 0 ] && [ "$behind" -gt 0 ]; then
      echo "0 behind ($behind ahead)"
    elif [ "$behind" -eq 0 ]; then
      echo "$ahead behind"
    else
      echo "$ahead behind, $behind ahead"
    fi
  else
    echo "drift (unknown lag)"
  fi
}

fetch_web_provenance() {
  if [ -n "${CATBIRD_MLS_WEB_PROVENANCE_FILE:-}" ]; then
    cat "$CATBIRD_MLS_WEB_PROVENANCE_FILE" 2>/dev/null || true
    return 0
  fi
  local url="${CATBIRD_MLS_WEB_PROVENANCE_URL:-https://raw.githubusercontent.com/joshlacal/catbird-mls-web/main/tests/fixtures/chat-artifact-provenance.json}"
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fsS --max-time 20 -H "Authorization: Bearer $GITHUB_TOKEN" "$url" 2>/dev/null || true
  else
    curl -fsS --max-time 20 "$url" 2>/dev/null || true
  fi
}

json_field_in_wasm_pkg() {
  local content=$1 key=$2 pattern=$3
  printf '%s\n' "$content" |
    sed -n '/"wasmPackage"/,$p' |
    sed -nE "s/^ *\"$key\": *\"($pattern)\",?$/\1/p" |
    head -n 1
}

local_source_pin() {
  local name=$1
  printf '%s\n' "$pins" | awk -v n="$name" '$1 == n { print $2; exit }'
}

local_wasm_digest() {
  local file=$1
  sed -n '/"sha256"/,/}/p' "$root/scripts/qualified-inputs.json" |
    sed -nE "s#^ *\"\.\./catbird-mls-web/pkg/$file\": *\"([0-9a-f]{64})\",?\$#\1#p" |
    head -n 1
}

pins=$(sed -n '/"sources"/,/}/p' "$root/scripts/qualified-inputs.json" |
  tr -d '\r' |
  sed -nE 's/^ *"([^"]+)": *"([0-9a-f]{40})",?$/\1 \2/p')
test -n "$pins"

{
  echo "### Sibling commits ($mode)"
  echo
  echo "| Repository | Pinned in scripts/qualified-inputs.json | main today | Commits behind main |"
  echo "|---|---|---|---|"
} >>"$summary"

while read -r name pinned; do
  var=$(variable "$name")
  if [ "$mode" = heads ]; then
    head=$(main_head "$name")
    test -n "$head"
  else
    head=$(main_head "$name" 2>/dev/null || true)
  fi
  behind=""
  if [ -n "$head" ]; then
    if [ "$head" = "$pinned" ]; then behind=0; else behind=$(commits_behind "$name" "$pinned" "$head" || true); fi
  fi
  echo "| $name | \`${pinned:0:12}\` | \`${head:0:12}\` | ${behind:-unknown} |" >>"$summary"
  if [ "$mode" = heads ]; then echo "$var=$head"; else echo "$var=$pinned"; fi
done <<<"$pins"

# Best-effort cross-repo drift check against catbird-mls-web/tests/fixtures/chat-artifact-provenance.json.
# Never fails the job if GitHub is unreachable.
web_provenance=$(fetch_web_provenance || true)
{
  echo
  echo "### Cross-repo drift vs catbird-mls-web (main)"
  echo
  if [ -z "$web_provenance" ]; then
    echo "_Skipped: unable to fetch \`catbird-mls-web/tests/fixtures/chat-artifact-provenance.json\`._"
  else
    echo "| Repository | catmos qualified-inputs.json | catbird-mls-web provenance | Lag vs catbird-mls-web |"
    echo "|---|---|---|---|"
    for entry in \
      "catbird-mls:coreRevision" \
      "catbird-atproto:catbirdAtprotoRevision" \
      "labyrinth:labyrinthRevision" \
      "Petrel:petrelRevision" \
      "PetrelCatbird:petrelCatbirdRevision"; do
      repo=${entry%%:*}
      field=${entry##*:}
      local_rev=$(local_source_pin "$repo")
      web_rev=$(json_field_in_wasm_pkg "$web_provenance" "$field" '[0-9a-f]{40}')
      if [ -n "$local_rev" ] && [ -n "$web_rev" ]; then
        lag=$(commit_lag "$repo" "$local_rev" "$web_rev" || echo "drift (unknown lag)")
        echo "| $repo | \`${local_rev:0:12}\` | \`${web_rev:0:12}\` | $lag |"
      else
        echo "| $repo | \`${local_rev:0:12}\` | \`${web_rev:0:12}\` | unavailable |"
      fi
    done

    echo
    echo "| WASM Artifact | catmos qualified-inputs.json | catbird-mls-web provenance | Status |"
    echo "|---|---|---|---|"
    for file in \
      catbird_mls_web.d.ts \
      catbird_mls_web.js \
      catbird_mls_web_bg.wasm \
      catbird_mls_web_bg.wasm.d.ts \
      package.json; do
      local_sha=$(local_wasm_digest "$file")
      web_sha=$(json_field_in_wasm_pkg "$web_provenance" "$file" '[0-9a-f]{64}')
      if [ -n "$local_sha" ] && [ "$local_sha" = "$web_sha" ]; then
        status="match"
      elif [ -z "$local_sha" ] || [ -z "$web_sha" ]; then
        status="unavailable"
      else
        status="MISMATCH"
      fi
      echo "| \`$file\` | \`${local_sha:0:12}\` | \`${web_sha:0:12}\` | $status |"
    done
  fi
} >>"$summary"
