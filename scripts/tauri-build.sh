#!/usr/bin/env bash
# Production Tauri desktop build wrapper.
# On macOS, requires APPLE_SIGNING_IDENTITY to be set to a release signing identity
# (rejecting unset/empty, ad-hoc "-", and "Apple Development" identities).
set -euo pipefail

if [[ "$(uname -s)" == "Darwin" ]]; then
  identity="${APPLE_SIGNING_IDENTITY:-}"
  identity="${identity#"${identity%%[![:space:]]*}"}"
  identity="${identity%"${identity##*[![:space:]]}"}"

  if [[ -z "$identity" ]]; then
    echo "error: APPLE_SIGNING_IDENTITY must be set to a release signing identity for macOS production builds." >&2
    echo "Example: APPLE_SIGNING_IDENTITY='Developer ID Application: ...' npm run tauri:build" >&2
    echo "For local development builds, run: npm run tauri:dev" >&2
    exit 1
  fi

  if [[ "$identity" == "-" || "$identity" == "Apple Development" || "$identity" == "Apple Development:"* ]]; then
    echo "error: APPLE_SIGNING_IDENTITY='$identity' is not a release signing identity." >&2
    echo "Use a Developer ID Application certificate (or certificate hash) for production builds, or run: npm run tauri:dev" >&2
    exit 1
  fi
fi

if command -v tauri >/dev/null 2>&1; then
  exec tauri build "$@"
fi
exec npx --no-install tauri build "$@"
