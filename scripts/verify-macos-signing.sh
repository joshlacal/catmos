#!/usr/bin/env bash
# Verify macOS Hardened Runtime and code-signing entitlements for Catbird Chat.
#
# Usage:
#   scripts/verify-macos-signing.sh [options] [binary-or-app-bundle]
#
# Options:
#   --plist <path>       Path to Entitlements.plist (default: src-tauri/Entitlements.plist)
#   --tauri-conf <path>  Path to tauri.conf.json (default: src-tauri/tauri.conf.json)
#   --dev-conf <path>    Path to tauri.dev.conf.json (default: src-tauri/tauri.dev.conf.json)
#   --binary <path>      Signed macOS binary or .app bundle to inspect with codesign
#   -h, --help           Show this help text
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLIST_PATH="$ROOT/src-tauri/Entitlements.plist"
TAURI_CONF_PATH="$ROOT/src-tauri/tauri.conf.json"
DEV_CONF_PATH="$ROOT/src-tauri/tauri.dev.conf.json"
TARGET_BINARY=""

usage() {
  sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --plist)
      [[ $# -ge 2 ]] || { echo "error: --plist requires a path" >&2; exit 2; }
      PLIST_PATH="$2"
      shift 2
      ;;
    --tauri-conf)
      [[ $# -ge 2 ]] || { echo "error: --tauri-conf requires a path" >&2; exit 2; }
      TAURI_CONF_PATH="$2"
      shift 2
      ;;
    --dev-conf)
      [[ $# -ge 2 ]] || { echo "error: --dev-conf requires a path" >&2; exit 2; }
      DEV_CONF_PATH="$2"
      shift 2
      ;;
    --binary)
      [[ $# -ge 2 ]] || { echo "error: --binary requires a path" >&2; exit 2; }
      TARGET_BINARY="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      if [[ -n "$TARGET_BINARY" ]]; then
        echo "error: unexpected extra argument: $1" >&2
        usage >&2
        exit 2
      fi
      TARGET_BINARY="$1"
      shift
      ;;
  esac
done

command -v python3 >/dev/null 2>&1 || {
  echo "error: python3 is required" >&2
  exit 1
}

python3 - "$PLIST_PATH" "$TAURI_CONF_PATH" "$DEV_CONF_PATH" <<'PY'
import json
import plistlib
import sys
from pathlib import Path

plist_path = Path(sys.argv[1])
tauri_conf_path = Path(sys.argv[2])
dev_conf_path = Path(sys.argv[3])

errors: list[str] = []

if not plist_path.is_file():
    errors.append(f"Entitlements plist not found: {plist_path}")
else:
    try:
        with plist_path.open("rb") as fh:
            plist = plistlib.load(fh)
    except Exception as exc:
        errors.append(f"Failed to parse {plist_path}: {exc}")
        plist = None

    if plist is not None:
        if not isinstance(plist, dict):
            errors.append(f"{plist_path} root element must be a dict")
        else:
            if plist.get("com.apple.security.app-sandbox") is not False:
                errors.append(
                    f"{plist_path} must set com.apple.security.app-sandbox to false"
                )
            forbidden = sorted(
                k for k in plist.keys() if k.startswith("com.apple.security.cs.")
            )
            if forbidden:
                errors.append(
                    f"{plist_path} contains forbidden CS exception entitlements: {', '.join(forbidden)}"
                )

if not tauri_conf_path.is_file():
    errors.append(f"Tauri config not found: {tauri_conf_path}")
else:
    try:
        conf = json.loads(tauri_conf_path.read_text(encoding="utf-8"))
    except Exception as exc:
        errors.append(f"Failed to parse {tauri_conf_path}: {exc}")
        conf = None

    if isinstance(conf, dict):
        macos = conf.get("bundle", {}).get("macOS", {})
        if macos.get("entitlements") != "Entitlements.plist":
            errors.append(
                f"{tauri_conf_path} bundle.macOS.entitlements must be 'Entitlements.plist'"
            )
        signing_identity = macos.get("signingIdentity")
        if signing_identity is not None:
            errors.append(
                f"{tauri_conf_path} must not hardcode bundle.macOS.signingIdentity (found {signing_identity!r})"
            )
        if macos.get("hardenedRuntime") is not True:
            errors.append(
                f"{tauri_conf_path} must set bundle.macOS.hardenedRuntime to true"
            )

if dev_conf_path.is_file():
    try:
        dev_conf = json.loads(dev_conf_path.read_text(encoding="utf-8"))
    except Exception as exc:
        errors.append(f"Failed to parse {dev_conf_path}: {exc}")
        dev_conf = None

    if isinstance(dev_conf, dict):
        dev_macos = dev_conf.get("bundle", {}).get("macOS", {})
        if dev_macos.get("hardenedRuntime") is False:
            errors.append(
                f"{dev_conf_path} must not disable bundle.macOS.hardenedRuntime"
            )
        if "entitlements" in dev_macos and dev_macos["entitlements"] != "Entitlements.plist":
            errors.append(
                f"{dev_conf_path} must not override bundle.macOS.entitlements"
            )

if errors:
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    sys.exit(1)

print(f"OK: validated {plist_path} and {tauri_conf_path}")
PY

if [[ -z "$TARGET_BINARY" ]]; then
  exit 0
fi

if [[ ! -e "$TARGET_BINARY" ]]; then
  echo "ERROR: target binary or app bundle not found: $TARGET_BINARY" >&2
  exit 1
fi

command -v codesign >/dev/null 2>&1 || {
  echo "ERROR: codesign is required to inspect '$TARGET_BINARY'" >&2
  exit 1
}

CODESIGN_INFO="$(codesign -dvv "$TARGET_BINARY" 2>&1)" || {
  echo "ERROR: codesign -dvv failed for '$TARGET_BINARY':" >&2
  echo "$CODESIGN_INFO" >&2
  exit 1
}

ENTITLEMENTS_RAW="$(codesign -d --entitlements :- "$TARGET_BINARY" 2>/dev/null)" || {
  echo "ERROR: codesign -d --entitlements :- failed for '$TARGET_BINARY'" >&2
  exit 1
}

python3 - "$TARGET_BINARY" "$CODESIGN_INFO" "$ENTITLEMENTS_RAW" <<'PY'
import plistlib
import re
import sys

target = sys.argv[1]
codesign_info = sys.argv[2]
entitlements_raw = sys.argv[3]

errors: list[str] = []

flags_match = re.search(r"flags=0x[0-9a-fA-F]+\(([^)]*)\)", codesign_info)
if not flags_match:
    errors.append(f"Could not find CodeDirectory flags in codesign -dvv output for {target}")
else:
    flags = [f.strip() for f in flags_match.group(1).split(",") if f.strip()]
    if "runtime" not in flags:
        errors.append(
            f"Hardened Runtime ('runtime' flag) is missing from {target} (flags: {', '.join(flags) or 'none'})"
        )

xml_start = entitlements_raw.find("<?xml")
if xml_start == -1:
    xml_start = entitlements_raw.find("<plist")
xml_end = entitlements_raw.rfind("</plist>")

if xml_start == -1 or xml_end == -1:
    errors.append(f"No embedded XML entitlements plist found in {target}")
else:
    xml_bytes = entitlements_raw[xml_start : xml_end + len("</plist>")].encode("utf-8")
    try:
        entitlements = plistlib.loads(xml_bytes)
    except Exception as exc:
        errors.append(f"Failed to parse embedded entitlements plist for {target}: {exc}")
        entitlements = None

    if isinstance(entitlements, dict):
        if entitlements.get("com.apple.security.app-sandbox") is not False:
            errors.append(
                f"Embedded entitlements for {target} must set com.apple.security.app-sandbox to false"
            )
        forbidden = sorted(
            k for k in entitlements.keys() if k.startswith("com.apple.security.cs.")
        )
        if forbidden:
            errors.append(
                f"Embedded entitlements for {target} contain forbidden CS exception keys: {', '.join(forbidden)}"
            )
    elif entitlements is not None:
        errors.append(f"Embedded entitlements root element for {target} must be a dict")

if errors:
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    sys.exit(1)

print(f"OK: verified Hardened Runtime and entitlements on {target}")
PY
