#!/usr/bin/env bash
# Regenerates catmos/src/lib/brand/tokens.json from
# ../docs/brand/tokens/Catbird.pkl. Called automatically by npm
# `predev` and `prebuild` hooks; run directly via `npm run brand:gen`.
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORKSPACE_ROOT="$(cd "$PROJECT_ROOT/.." && pwd)"
DEFAULT_TOKENS="$WORKSPACE_ROOT/docs/brand/tokens/Catbird.pkl"
if [[ ! -f "$DEFAULT_TOKENS" && -f "$WORKSPACE_ROOT/workspace-root/docs/brand/tokens/Catbird.pkl" ]]; then
  DEFAULT_TOKENS="$WORKSPACE_ROOT/workspace-root/docs/brand/tokens/Catbird.pkl"
fi
TOKENS="${CATBIRD_BRAND_TOKENS:-$DEFAULT_TOKENS}"
OUT="$PROJECT_ROOT/src/lib/brand/tokens.json"

is_ci=false
case "${CI:-}" in
  true|1|yes) is_ci=true ;;
esac
if [[ "${CATMOS_STRICT_BRAND:-}" == "1" || "${CATMOS_PRODUCTION_BUILD:-}" == "1" ]]; then
  is_ci=true
fi

if ! command -v pkl > /dev/null 2>&1; then
  if [[ "$is_ci" == "true" ]]; then
    echo "Error: pkl is required in CI/strict mode — refusing to reuse potentially stale $OUT" >&2
    exit 1
  fi
  echo "Warning: pkl unavailable — using existing $OUT if present" >&2
  if [[ ! -s "$OUT" ]]; then
    echo "Error: $OUT not present (or empty) and pkl unavailable" >&2
    exit 1
  fi
  exit 0
fi

if [[ ! -f "$TOKENS" ]]; then
  if [[ "${CATMOS_STRICT_BRAND:-}" == "1" ]]; then
    echo "Error: $TOKENS unavailable in strict mode — refusing to reuse potentially stale $OUT" >&2
    exit 1
  fi
  echo "Warning: $TOKENS unavailable — using existing $OUT if present" >&2
  if [[ ! -s "$OUT" ]]; then
    echo "Error: $OUT not present (or empty) and $TOKENS unavailable" >&2
    exit 1
  fi
  exit 0
fi

mkdir -p "$(dirname "$OUT")"
tmp="$(mktemp "${OUT}.tmp.XXXXXX")"
trap 'rm -f "$tmp"' EXIT
pkl eval "$TOKENS" --format json | jq -S . > "$tmp"
mv "$tmp" "$OUT"
echo "Wrote $OUT ($(wc -c < "$OUT") bytes)"
