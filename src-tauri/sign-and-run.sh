#!/usr/bin/env bash
# Auto-sign and run: signs the binary with Hardened Runtime + entitlements before executing.
# Prevents macOS keychain prompts on every rebuild during development while keeping
# Hardened Runtime and library validation enabled.
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "usage: $0 <binary> [args...]" >&2
  exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SIGNING_IDENTITY="${APPLE_SIGNING_IDENTITY:-Apple Development}"

if ! codesign -s "$SIGNING_IDENTITY" -f -o runtime --entitlements "$SCRIPT_DIR/Entitlements.plist" "$1"; then
  if [[ "${CATMOS_ALLOW_UNSIGNED_DEV_RUN:-0}" == "1" ]]; then
    echo "warning: codesign failed; continuing because CATMOS_ALLOW_UNSIGNED_DEV_RUN=1 is set" >&2
  else
    echo "error: codesign failed for '$1' with identity '$SIGNING_IDENTITY'." >&2
    echo "Set APPLE_SIGNING_IDENTITY to a valid signing identity, or set CATMOS_ALLOW_UNSIGNED_DEV_RUN=1 to bypass locally." >&2
    exit 1
  fi
fi

if [[ "${CATMOS_SIGN_ONLY:-0}" == "1" ]]; then
  exit 0
fi

exec "$@"
