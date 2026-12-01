#!/usr/bin/env bash
set -euo pipefail

# Vite cannot handle special characters (+, #, etc.) in the project path.
# Catbird+Petrel contains a "+" which Vite URL-encodes and then misresolves.
# Workaround: create a temporary symlink with a safe path and build from there.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PARENT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
SAFE_LINK="/tmp/catmos-build"
SAFE_PARENT_LINK="/tmp/catbird-petrel-build"

# Clean up on exit
cleanup() {
    rm -f "$SAFE_LINK"
    rm -f "$SAFE_PARENT_LINK"
}
trap cleanup EXIT

# Create symlinks with paths that have no special characters
rm -f "$SAFE_LINK"
rm -f "$SAFE_PARENT_LINK"
ln -s "$SCRIPT_DIR" "$SAFE_LINK"
ln -s "$PARENT_DIR" "$SAFE_PARENT_LINK"

echo "==> Building catbird-mls-web WASM..."
cd "$SAFE_PARENT_LINK/catbird-mls-web"
bash build.sh

echo "==> Building SvelteKit..."
cd "$SAFE_LINK"
# The brand script resolves the workspace from its own path, which is /tmp here.
export CATBIRD_BRAND_TOKENS="${CATBIRD_BRAND_TOKENS:-$PARENT_DIR/docs/brand/tokens/Catbird.pkl}"
npm run build

echo "==> Deploying to Cloudflare Pages..."
cd "$SAFE_LINK"
# jj leaves Git HEAD detached, so name the production branch explicitly;
# otherwise Pages files the upload as a preview of a branch called "head".
npx wrangler pages deploy build/ --project-name=catmos --branch="${CATMOS_PAGES_BRANCH:-main}" \
    --commit-hash="$(git -C "$SCRIPT_DIR" rev-parse HEAD)"

echo "==> Done!"
