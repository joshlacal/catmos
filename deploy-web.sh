#!/usr/bin/env bash
set -euo pipefail

# Vite cannot handle special characters (+, #, etc.) in the project path.
# Catbird+Petrel contains a "+" which Vite URL-encodes and then misresolves.
# Workaround: create a temporary symlink with a safe path and build from there.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PARENT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
TMP_BASE="${TMPDIR:-/tmp}"
TMP_BASE="${TMP_BASE%/}"
[ -n "$TMP_BASE" ] || TMP_BASE="/tmp"
BUILD_TMPDIR="$(mktemp -d "$TMP_BASE/catmos-deploy.XXXXXX")"
SAFE_LINK="$BUILD_TMPDIR/catmos"
SAFE_PARENT_LINK="$BUILD_TMPDIR/workspace"

# Clean up on exit
cleanup() {
    rm -rf "$BUILD_TMPDIR"
}
trap cleanup EXIT

# Create symlinks with paths that have no special characters
ln -s "$SCRIPT_DIR" "$SAFE_LINK"
ln -s "$PARENT_DIR" "$SAFE_PARENT_LINK"

echo "==> Verifying qualified source & lockfile inputs before WASM build..."
python3 "$SCRIPT_DIR/scripts/verify-qualified-inputs.py"

echo "==> Building catbird-mls-web WASM..."
cd "$SAFE_PARENT_LINK/catbird-mls-web"
bash build.sh

echo "==> Verifying qualified WASM artifacts & source tree after build..."
python3 "$SCRIPT_DIR/scripts/verify-qualified-inputs.py"

echo "==> Building SvelteKit..."
cd "$SAFE_LINK"
export CATMOS_PRODUCTION_BUILD=1
export NODE_ENV=production
# The brand script resolves the workspace from its own path, which is /tmp here.
export CATBIRD_BRAND_TOKENS="${CATBIRD_BRAND_TOKENS:-$PARENT_DIR/docs/brand/tokens/Catbird.pkl}"
npm run build

repo_head() {
    local repo="$1"
    if [ -d "$repo/.jj" ]; then
        if [ -z "$(jj --no-pager --ignore-working-copy -R "$repo" diff --summary)" ]; then
            jj --no-pager --ignore-working-copy -R "$repo" log -r '@-' --no-graph -T 'commit_id'
        else
            jj --no-pager --ignore-working-copy -R "$repo" log -r '@' --no-graph -T 'commit_id'
        fi
    else
        git -C "$repo" rev-parse HEAD
    fi
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        echo "Error: neither sha256sum nor shasum is available on PATH" >&2
        return 1
    fi
}

CATMOS_HEAD="$(repo_head "$SCRIPT_DIR")"
MLS_WEB_REV="$(repo_head "$PARENT_DIR/catbird-mls-web")"
WASM_SHA256="$(sha256_file "$PARENT_DIR/catbird-mls-web/pkg/catbird_mls_web_bg.wasm")"
WASM_JS_SHA256="$(sha256_file "$PARENT_DIR/catbird-mls-web/pkg/catbird_mls_web.js")"

python3 - "$SAFE_LINK/build/deploy-provenance.json" "$SCRIPT_DIR/scripts/qualified-inputs.json" "$CATMOS_HEAD" "$MLS_WEB_REV" "$WASM_SHA256" "$WASM_JS_SHA256" <<'PY'
import json
import sys
from pathlib import Path

out_path, pins_path, catmos_head, mls_web_rev, wasm_sha256, wasm_js_sha256 = sys.argv[1:]
sources = json.loads(Path(pins_path).read_text()).get("sources", {})
Path(out_path).write_text(
    json.dumps(
        {
            "catmosHead": catmos_head,
            "catbirdMlsWebRev": mls_web_rev,
            "catbirdMlsRev": sources.get("catbird-mls"),
            "labyrinthRev": sources.get("labyrinth"),
            "petrelRev": sources.get("Petrel"),
            "petrelCatbirdRev": sources.get("PetrelCatbird"),
            "catbirdAtprotoRev": sources.get("catbird-atproto"),
            "wasmBgSha256": wasm_sha256,
            "wasmJsSha256": wasm_js_sha256,
        },
        indent=2,
    )
    + "\n"
)
PY
echo "==> Provenance: catmos=${CATMOS_HEAD} catbird-mls-web=${MLS_WEB_REV} wasm_sha256=${WASM_SHA256}"

echo "==> Deploying to Cloudflare Pages..."
cd "$SAFE_LINK"
# jj leaves Git HEAD detached, so name the production branch explicitly;
# otherwise Pages files the upload as a preview of a branch called "head".
npx wrangler pages deploy build/ --project-name=catmos --branch="${CATMOS_PAGES_BRANCH:-main}" \
    --commit-hash="$CATMOS_HEAD" \
    --commit-message="catmos=${CATMOS_HEAD} catbird-mls-web=${MLS_WEB_REV} wasm_sha256=${WASM_SHA256}"

echo "==> Done!"
