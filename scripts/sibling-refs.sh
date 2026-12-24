#!/usr/bin/env bash
# Print the sibling commits a CI job checks out, as NAME_REF=<sha> lines for $GITHUB_ENV.
#
#   sibling-refs.sh pinned <target>   the commits in scripts/qualified-inputs.json
#   sibling-refs.sh heads <target>    each sibling's current `main` on GitHub
#
# <target> is `desktop` or `web`; each has its own "sources" in that file.
#
# scripts/qualified-inputs.json is the only place the pinned commits are written
# down. The workflows load them through this script and carry no copy of their own.
#
# Either mode also writes a table comparing the pins with `main` to
# $GITHUB_STEP_SUMMARY (standard error outside GitHub Actions). In `pinned` mode
# that comparison is best effort: a failed lookup never fails the job.
set -euo pipefail

usage="usage: sibling-refs.sh pinned|heads desktop|web"
mode=${1:?$usage}
target=${2:?$usage}
case "$mode $target" in "pinned desktop" | "pinned web" | "heads desktop" | "heads web") ;; *)
  echo "$usage" >&2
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

pins=$(sed -n "/^  \"$target\"/,/^  }/p" "$root/scripts/qualified-inputs.json" |
  sed -n '/"sources"/,/}/p' |
  sed -nE 's/^ *"([^"]+)": *"([0-9a-f]{40})",?$/\1 \2/p')
test -n "$pins"

{
  echo "### Sibling commits ($mode, $target)"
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
