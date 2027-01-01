"""Verify the source, package and lockfile inputs of a qualified desktop build."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

MODE_STRICT = "strict"
MODE_LINUX_BUILD_SMOKE = "linux-build-smoke"

WASM_PKG_PREFIX = "../catbird-mls-web/pkg/"
WASM_BINARY_REL = "../catbird-mls-web/pkg/catbird_mls_web_bg.wasm"
WASM_JS_REL = "../catbird-mls-web/pkg/catbird_mls_web.js"
WASM_DTS_REL = "../catbird-mls-web/pkg/catbird_mls_web.d.ts"
WASM_BG_DTS_REL = "../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts"
FALLBACK_DTS_REL = "src/lib/types/catbird-mls-web.d.ts"

# Fresh wasm-pack rebuilds across hosts (macOS vs Linux) or checkout paths can
# change Cargo crate metadata hashes (SVH) embedded in wasm-bindgen closure
# exports (.d.ts, _bg.wasm.d.ts, .js), wasm-bindgen import shim hashes
# (__wbg_<name>_<16hex> in .js), and the compiled .wasm binary itself.
# package.json, lockfiles, and src/lib/types/catbird-mls-web.d.ts remain
# strictly byte-for-byte SHA-256 verified in every mode.
SMOKE_REBUILT_WASM_ARTIFACTS = frozenset({
    WASM_BINARY_REL,
    WASM_JS_REL,
    WASM_DTS_REL,
    WASM_BG_DTS_REL,
})
WASM_BINARY_HEADER = b"\x00asm\x01\x00\x00\x00"
WASM_IMPORT_MODULE = "./catbird_mls_web_bg.js"
CRATE_SVH_RE = re.compile(r"(?<![0-9A-Za-z])(wasm_bindgen|js_sys|web_sys|core)_[0-9a-f]{16}(?=_)")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mode",
        choices=(MODE_STRICT, MODE_LINUX_BUILD_SMOKE),
        default=MODE_STRICT,
        help=(
            "Verification mode (default: strict). "
            "'strict' performs full artifact qualification and requires exact SHA-256 "
            "digests for every recorded file, including all WASM package files. "
            "'linux-build-smoke' is a non-release Linux CI build smoke check only: "
            "it strictly verifies all sibling revisions, provenance fixture alignment, "
            "Cargo metadata, lockfiles, pkg/package.json, and src/lib/types/catbird-mls-web.d.ts "
            "by exact SHA-256, verifies pkg/catbird_mls_web.d.ts matches the qualified "
            "declaration byte-for-byte after normalizing only Cargo crate SVH hashes, "
            "verifies pkg/catbird_mls_web_bg.wasm.d.ts matches InitOutput and WASM exports, "
            "and verifies pkg/catbird_mls_web.js has exact wasm-bindgen web loader structure, "
            "declared public exports, and 1-to-1 import/export binding parity with the "
            "compiled WebAssembly v1 binary. Refused when CATMOS_PRODUCTION_BUILD=1."
        ),
    )
    parser.add_argument(
        "--wasm-manifest",
        metavar="PATH",
        help=(
            "Path to a separately qualified target WASM manifest JSON file (for cross-host "
            "rebuilds such as ubuntu-24.04 in strict/production mode). The manifest must "
            "match --wasm-manifest-target and the pinned sibling revisions in "
            "scripts/qualified-inputs.json, and cover the exact ../catbird-mls-web/pkg/* "
            "file set; every rebuilt WASM artifact is strictly SHA-256 verified against it."
        ),
    )
    parser.add_argument(
        "--wasm-manifest-target",
        metavar="PLATFORM",
        help=(
            "Expected WebAssembly producer platform (e.g. ubuntu-24.04-x86_64) that must "
            "match the 'target' field in --wasm-manifest. Required whenever --wasm-manifest "
            "is specified."
        ),
    )
    args = parser.parse_args(argv)
    if args.mode == MODE_LINUX_BUILD_SMOKE and os.environ.get("CATMOS_PRODUCTION_BUILD") == "1":
        sys.exit(
            "--mode linux-build-smoke is forbidden when CATMOS_PRODUCTION_BUILD=1; "
            "use strict verification or --wasm-manifest with a separately qualified target manifest."
        )
    if args.wasm_manifest and args.mode != MODE_STRICT:
        sys.exit("--wasm-manifest can only be used with --mode strict")
    if args.wasm_manifest_target is not None:
        args.wasm_manifest_target = args.wasm_manifest_target.strip()
        if not args.wasm_manifest:
            sys.exit("--wasm-manifest-target can only be used with --wasm-manifest")
        if not args.wasm_manifest_target:
            sys.exit("--wasm-manifest-target must be a non-empty platform identifier")
    elif args.wasm_manifest:
        sys.exit(
            "--wasm-manifest requires --wasm-manifest-target to validate the WebAssembly "
            "producer platform"
        )
    return args


def load_wasm_manifest(root, pins, manifest_arg, expected_target=None):
    if not isinstance(expected_target, str) or not expected_target.strip():
        sys.exit(
            "Expected WebAssembly producer platform target must be a non-empty string "
            "when loading a qualified target WASM manifest"
        )
    expected_target = expected_target.strip()
    manifest_path = Path(manifest_arg)
    if not manifest_path.is_absolute():
        manifest_path = (root / manifest_path).resolve()
    if not manifest_path.is_file():
        sys.exit(f"Missing qualified target WASM manifest: {manifest_arg}")
    manifest = json.loads(manifest_path.read_text())
    if not isinstance(manifest, dict):
        sys.exit(f"Invalid qualified target WASM manifest (expected JSON object): {manifest_arg}")
    target = manifest.get("target")
    if not isinstance(target, str) or not target.strip():
        sys.exit(f"Qualified target WASM manifest is missing a non-empty 'target': {manifest_arg}")
    target = target.strip()
    if target != expected_target:
        sys.exit(
            f"Qualified target WASM manifest ({manifest_arg}) target '{target}' "
            f"does not match expected WebAssembly producer platform '{expected_target}'"
        )
    if manifest.get("sources") != pins["sources"]:
        sys.exit(
            f"Qualified target WASM manifest ({manifest_arg}) sources diverge from "
            "scripts/qualified-inputs.json"
        )
    manifest_sha256 = manifest.get("sha256")
    if not isinstance(manifest_sha256, dict):
        sys.exit(f"Qualified target WASM manifest is missing 'sha256' digests: {manifest_arg}")
    expected_keys = {k for k in pins["sha256"] if k.startswith(WASM_PKG_PREFIX)}
    if set(manifest_sha256.keys()) != expected_keys:
        sys.exit(
            f"Qualified target WASM manifest ({manifest_arg}) file set ({sorted(manifest_sha256)}) "
            f"diverges from scripts/qualified-inputs.json ({sorted(expected_keys)})"
        )
    for rel, expected_digest in sorted(manifest_sha256.items()):
        if not isinstance(expected_digest, str) or not SHA256_RE.match(expected_digest):
            sys.exit(
                f"Qualified target WASM manifest ({manifest_arg}) has invalid SHA-256 digest "
                f"for {rel}"
            )
    return target, manifest_sha256


def run(repo, *args):
    return subprocess.check_output(args, cwd=repo, text=True).strip()


def check_sources(root, name, revision):
    repo = root.parent / name
    if (repo / ".jj").is_dir():
        # An empty workspace-specific commit can sit above the sealed revision.
        if run(repo, "jj", "log", "-r", f"{revision} & ::@", "--no-graph", "-T", "commit_id") != revision:
            sys.exit(f"{name} does not contain qualified revision {revision}")
        edits = run(repo, "jj", "diff", "--from", revision, "--to", "@", "--summary")
    else:
        if run(repo, "git", "rev-parse", "HEAD") != revision:
            sys.exit(f"{name} is not at qualified revision {revision}")
        edits = run(repo, "git", "status", "--porcelain", "--untracked-files=all")
    if edits:
        sys.exit(f"{name} differs from the qualified source tree")


def check_web_provenance(root, pins):
    provenance_path = root.parent / "catbird-mls-web/tests/fixtures/chat-artifact-provenance.json"
    if not provenance_path.is_file():
        sys.exit(f"Missing catbird-mls-web provenance fixture: {provenance_path}")
    provenance = json.loads(provenance_path.read_text())
    wasm_pkg = provenance.get("wasmPackage")
    if not isinstance(wasm_pkg, dict):
        sys.exit(f"{provenance_path} is missing wasmPackage metadata")
    if provenance.get("coreRevision") != wasm_pkg.get("coreRevision"):
        sys.exit(
            f"{provenance_path} coreRevision ({provenance.get('coreRevision')}) "
            f"differs from wasmPackage.coreRevision ({wasm_pkg.get('coreRevision')})"
        )
    sibling_fields = {
        "catbird-mls": "coreRevision",
        "catbird-atproto": "catbirdAtprotoRevision",
        "labyrinth": "labyrinthRevision",
        "Petrel": "petrelRevision",
        "PetrelCatbird": "petrelCatbirdRevision",
    }
    for repo, field in sibling_fields.items():
        local_rev = pins["sources"].get(repo)
        web_rev = wasm_pkg.get(field)
        if local_rev != web_rev:
            sys.exit(
                f"qualified-inputs.json {repo} ({local_rev}) diverges from "
                f"../catbird-mls-web/tests/fixtures/chat-artifact-provenance.json {field} ({web_rev})"
            )
    web_files = wasm_pkg.get("files")
    if not isinstance(web_files, dict) or not web_files:
        sys.exit(f"{provenance_path} is missing wasmPackage.files digests")
    local_wasm = {
        k.removeprefix(WASM_PKG_PREFIX): v
        for k, v in pins["sha256"].items()
        if k.startswith(WASM_PKG_PREFIX)
    }
    if set(local_wasm.keys()) != set(web_files.keys()):
        sys.exit(
            f"qualified-inputs.json WASM file set ({sorted(local_wasm)}) diverges from "
            f"../catbird-mls-web/tests/fixtures/chat-artifact-provenance.json ({sorted(web_files)})"
        )
    for filename, web_digest in sorted(web_files.items()):
        local_digest = local_wasm[filename]
        if local_digest != web_digest:
            sys.exit(
                f"qualified-inputs.json WASM digest for {filename} ({local_digest}) diverges from "
                f"../catbird-mls-web/tests/fixtures/chat-artifact-provenance.json ({web_digest})"
            )


def check_cargo_metadata(root):
    # Cargo.lock cannot identify path dependencies. Both builds use petrel-spaces,
    # but only the browser wrapper still needs atproto-spaces.
    sources = {
        "catbird_mls": "catbird-mls/Cargo.toml",
        "atproto-spaces": "catbird-atproto/atproto-spaces/Cargo.toml",
        "petrel-spaces": "Petrel/rust/petrel-spaces/Cargo.toml",
        "labyrinth": "labyrinth/Cargo.toml",
        "labyrinth-protocol": "labyrinth/labyrinth-protocol/Cargo.toml",
        "petrel": "Petrel/rust/petrel/Cargo.toml",
        "petrel-core": "Petrel/rust/petrel-core/Cargo.toml",
        "petrel-api": "Petrel/rust/petrel-api/Cargo.toml",
        "petrel-catbird": "PetrelCatbird/rust/petrel-catbird/Cargo.toml",
    }
    for project, flags in (
        (root / "src-tauri", ()),
        (root.parent / "catbird-mls-web", ("--filter-platform", "wasm32-unknown-unknown")),
    ):
        metadata = json.loads(run(project, "cargo", "metadata", "--locked", "--format-version", "1", *flags))
        selected = {}
        for package in metadata["packages"]:
            name = package["name"]
            if name == "catbird-atproto" or name == "jacquard" or name.startswith(("jacquard-", "jacquard_")):
                sys.exit(f"{project.name}: Cargo selected a retired dependency: {name}")
            if name in sources:
                selected.setdefault(name, []).append(Path(package["manifest_path"]).resolve())

        for package, relative in sources.items():
            if project == root / "src-tauri" and package == "atproto-spaces" and package not in selected:
                continue
            if selected.get(package) != [(root.parent / relative).resolve()]:
                sys.exit(f"{project.name}: Cargo selected an unexpected source for {package}")


def normalize_crate_svh(text):
    return CRATE_SVH_RE.sub(r"\1_<svh>", text)


def _read_uleb128(data, pos):
    val = 0
    shift = 0
    while True:
        if pos >= len(data) or shift > 35:
            raise ValueError("truncated or invalid LEB128 integer")
        b = data[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            return val, pos
        shift += 7


def _read_wasm_name(data, pos):
    length, pos = _read_uleb128(data, pos)
    end = pos + length
    if end > len(data):
        raise ValueError("truncated WebAssembly UTF-8 name")
    return data[pos:end].decode("utf-8"), end


def parse_wasm_imports_and_exports(data):
    if not data.startswith(WASM_BINARY_HEADER):
        sys.exit(f"{WASM_BINARY_REL} is not a valid WebAssembly v1 binary")
    pos = len(WASM_BINARY_HEADER)
    imports = []
    exports = set()
    try:
        while pos < len(data):
            sec_id = data[pos]
            pos += 1
            sec_len, pos = _read_uleb128(data, pos)
            sec_end = pos + sec_len
            if sec_end > len(data):
                raise ValueError("truncated WebAssembly section")
            if sec_id == 2:  # Import section
                count, p = _read_uleb128(data, pos)
                for _ in range(count):
                    mod, p = _read_wasm_name(data, p)
                    name, p = _read_wasm_name(data, p)
                    if p >= sec_end:
                        raise ValueError("truncated WebAssembly import descriptor")
                    kind = data[p]
                    p += 1
                    if kind == 0:  # func
                        _, p = _read_uleb128(data, p)
                    elif kind == 1:  # table
                        p += 1  # elemtype
                        flags = data[p]
                        p += 1
                        _, p = _read_uleb128(data, p)
                        if flags & 1:
                            _, p = _read_uleb128(data, p)
                    elif kind == 2:  # memory
                        flags = data[p]
                        p += 1
                        _, p = _read_uleb128(data, p)
                        if flags & 1:
                            _, p = _read_uleb128(data, p)
                    elif kind == 3:  # global
                        p += 2  # valtype + mutability
                    elif kind == 4:  # tag
                        p += 1  # attribute
                        _, p = _read_uleb128(data, p)
                    else:
                        raise ValueError(f"unsupported WebAssembly import kind: {kind}")
                    if p > sec_end:
                        raise ValueError("WebAssembly import overran section")
                    imports.append((mod, name))
            elif sec_id == 7:  # Export section
                count, p = _read_uleb128(data, pos)
                for _ in range(count):
                    name, p = _read_wasm_name(data, p)
                    if p >= sec_end:
                        raise ValueError("truncated WebAssembly export descriptor")
                    p += 1  # kind
                    _, p = _read_uleb128(data, p)
                    if p > sec_end:
                        raise ValueError("WebAssembly export overran section")
                    exports.add(name)
            pos = sec_end
    except (IndexError, ValueError, UnicodeDecodeError) as exc:
        sys.exit(f"{WASM_BINARY_REL} has an invalid WebAssembly v1 binary structure: {exc}")
    return imports, exports


def extract_init_output_entries(dts_text):
    match = re.search(r"export interface InitOutput \{\n(.*?)\n\}", dts_text, re.S)
    if not match:
        sys.exit(f"{WASM_DTS_REL} is missing 'export interface InitOutput'")
    entries = []
    for raw_line in match.group(1).splitlines():
        stripped = raw_line.strip()
        if not stripped:
            continue
        if not stripped.startswith("readonly "):
            sys.exit(f"{WASM_DTS_REL} has unexpected InitOutput entry: {stripped}")
        entries.append(stripped.removeprefix("readonly "))
    if not entries:
        sys.exit(f"{WASM_DTS_REL} has an empty InitOutput interface")
    return entries


def extract_bg_dts_entries(bg_dts_text):
    entries = []
    names = set()
    for raw_line in bg_dts_text.splitlines():
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("/*") or stripped.startswith("*") or stripped.startswith("//"):
            continue
        if not stripped.startswith("export const "):
            sys.exit(f"{WASM_BG_DTS_REL} has unexpected declaration line: {stripped}")
        entry = stripped.removeprefix("export const ")
        entries.append(entry)
        name = entry.split(":", 1)[0].strip()
        if not name:
            sys.exit(f"{WASM_BG_DTS_REL} has an unnamed export: {stripped}")
        names.add(name)
    if not entries:
        sys.exit(f"{WASM_BG_DTS_REL} has no exported symbols")
    return entries, names


def verify_smoke_wasm_package(fallback_dts_text, smoke_raw_bytes):
    missing_smoke = sorted(SMOKE_REBUILT_WASM_ARTIFACTS - set(smoke_raw_bytes))
    if missing_smoke:
        sys.exit(f"Missing WASM package artifacts for smoke verification: {missing_smoke}")

    try:
        pkg_dts_text = smoke_raw_bytes[WASM_DTS_REL].decode("utf-8")
        bg_dts_text = smoke_raw_bytes[WASM_BG_DTS_REL].decode("utf-8")
        js_text = smoke_raw_bytes[WASM_JS_REL].decode("utf-8")
    except UnicodeDecodeError as exc:
        sys.exit(f"Generated WASM package text artifact is not valid UTF-8: {exc}")

    # 1. Declared TypeScript interface must match the SHA-256-verified fallback
    # declaration byte-for-byte once only Cargo crate SVH suffixes are normalized.
    if normalize_crate_svh(pkg_dts_text) != normalize_crate_svh(fallback_dts_text):
        sys.exit(
            f"{WASM_DTS_REL} declared TypeScript interface differs from qualified "
            f"{FALLBACK_DTS_REL} (beyond Cargo crate SVH hashes)"
        )

    # 2. Parse compiled WebAssembly v1 binary imports and exports.
    wasm_imports, wasm_exports = parse_wasm_imports_and_exports(smoke_raw_bytes[WASM_BINARY_REL])
    if not wasm_imports or not wasm_exports:
        sys.exit(f"{WASM_BINARY_REL} must declare non-empty WebAssembly imports and exports")
    bad_import_modules = sorted({mod for mod, _ in wasm_imports if mod != WASM_IMPORT_MODULE})
    if bad_import_modules:
        sys.exit(
            f"{WASM_BINARY_REL} imports from unexpected modules {bad_import_modules}; "
            f"expected only {WASM_IMPORT_MODULE!r}"
        )
    wasm_import_names = {name for _, name in wasm_imports}

    # 3. catbird_mls_web_bg.wasm.d.ts must match InitOutput identically and
    # every declared symbol must be an actual export of catbird_mls_web_bg.wasm.
    init_output_entries = extract_init_output_entries(pkg_dts_text)
    bg_dts_entries, bg_dts_names = extract_bg_dts_entries(bg_dts_text)
    if bg_dts_entries != init_output_entries:
        sys.exit(f"{WASM_BG_DTS_REL} differs from InitOutput in {WASM_DTS_REL}")
    missing_bg_exports = sorted(bg_dts_names - wasm_exports)
    if missing_bg_exports:
        sys.exit(
            f"{WASM_BG_DTS_REL} declares symbols not exported by {WASM_BINARY_REL}: "
            f"{missing_bg_exports[:5]}"
        )

    # 4. Generated catbird_mls_web.js must be a genuine wasm-bindgen --target web
    # wrapper with exact import/export binding parity against the compiled WASM
    # binary and exact public export parity against the qualified .d.ts interface.
    if not js_text.startswith('/* @ts-self-types="./catbird_mls_web.d.ts" */'):
        sys.exit(f"{WASM_JS_REL} is missing the wasm-bindgen @ts-self-types header")
    if "new URL('catbird_mls_web_bg.wasm', import.meta.url)" not in js_text:
        sys.exit(f"{WASM_JS_REL} is missing the wasm-bindgen web loader for catbird_mls_web_bg.wasm")
    if "function __wbg_get_imports(" not in js_text:
        sys.exit(f"{WASM_JS_REL} is missing __wbg_get_imports()")
    if "export { initSync, __wbg_init as default };" not in js_text:
        sys.exit(f"{WASM_JS_REL} is missing the wasm-bindgen initSync/default export")

    js_import_keys = set(
        re.findall(r"^\s+(__wbg_[A-Za-z0-9_$]+|__wbindgen_[A-Za-z0-9_$]+):\s*function\b", js_text, re.M)
    )
    if js_import_keys != wasm_import_names:
        missing_in_js = sorted(wasm_import_names - js_import_keys)
        extra_in_js = sorted(js_import_keys - wasm_import_names)
        sys.exit(
            f"{WASM_JS_REL} import shims diverge from {WASM_BINARY_REL} imports "
            f"(missing={missing_in_js[:5]}, extra={extra_in_js[:5]})"
        )

    js_wasm_refs = set(re.findall(r"\bwasm\.([A-Za-z0-9_$]+)\b", js_text))
    if not js_wasm_refs:
        sys.exit(f"{WASM_JS_REL} does not call any exports on the WebAssembly instance")
    missing_wasm_refs = sorted(js_wasm_refs - wasm_exports)
    if missing_wasm_refs:
        sys.exit(
            f"{WASM_JS_REL} references exports not present in {WASM_BINARY_REL}: "
            f"{missing_wasm_refs[:5]}"
        )

    dts_classes = set(re.findall(r"^export class ([A-Za-z0-9_$]+)\b", fallback_dts_text, re.M))
    dts_funcs = set(re.findall(r"^export function ([A-Za-z0-9_$]+)\b", fallback_dts_text, re.M)) - {"initSync"}
    js_classes = set()
    js_funcs = set()
    saw_init_export = False
    for line in re.findall(r"^export\s+.*$", js_text, re.M):
        cls_m = re.match(r"^export class ([A-Za-z0-9_$]+)\s*\{", line)
        if cls_m:
            js_classes.add(cls_m.group(1))
            continue
        fn_m = re.match(r"^export function ([A-Za-z0-9_$]+)\s*\(", line)
        if fn_m:
            js_funcs.add(fn_m.group(1))
            continue
        if line.strip() == "export { initSync, __wbg_init as default };":
            saw_init_export = True
            continue
        sys.exit(f"{WASM_JS_REL} contains unexpected export statement: {line.strip()}")

    if not saw_init_export:
        sys.exit(f"{WASM_JS_REL} is missing 'export {{ initSync, __wbg_init as default }};'")
    if js_classes != dts_classes:
        sys.exit(
            f"{WASM_JS_REL} exported classes ({sorted(js_classes)}) diverge from "
            f"{FALLBACK_DTS_REL} ({sorted(dts_classes)})"
        )
    if js_funcs != dts_funcs:
        sys.exit(
            f"{WASM_JS_REL} exported functions ({sorted(js_funcs)}) diverge from "
            f"{FALLBACK_DTS_REL} ({sorted(dts_funcs)})"
        )


def verify_artifacts(
    root,
    pins,
    mode=MODE_STRICT,
    wasm_manifest_digests=None,
    wasm_manifest_target=None,
    wasm_manifest_arg=None,
):
    fallback_dts_path = root / FALLBACK_DTS_REL
    if not fallback_dts_path.is_file():
        sys.exit(f"{FALLBACK_DTS_REL} is missing; run `npm run sync:wasm-types`")
    fallback_dts_bytes = fallback_dts_path.read_bytes()
    fallback_dts_value = hashlib.sha256(fallback_dts_bytes).hexdigest()
    if fallback_dts_value != pins["sha256"][WASM_DTS_REL]:
        sys.exit(
            f"{FALLBACK_DTS_REL} differs from the qualified {WASM_DTS_REL} artifact; "
            "run `npm run sync:wasm-types`"
        )
    fallback_dts_text = fallback_dts_bytes.decode("utf-8")

    smoke_wasm_digests = {}
    smoke_raw_bytes = {}
    for relative, digest in pins["sha256"].items():
        path = root / relative
        if not path.is_file():
            sys.exit(f"{relative} is missing")
        data = path.read_bytes()
        if not data:
            sys.exit(f"{relative} is empty")
        value = hashlib.sha256(data).hexdigest()
        if mode == MODE_LINUX_BUILD_SMOKE and relative in SMOKE_REBUILT_WASM_ARTIFACTS:
            smoke_wasm_digests[relative] = value
            smoke_raw_bytes[relative] = data
            continue
        expected_digest = (
            wasm_manifest_digests[relative]
            if wasm_manifest_digests is not None and relative.startswith(WASM_PKG_PREFIX)
            else digest
        )
        if value != expected_digest:
            if wasm_manifest_target is not None and relative.startswith(WASM_PKG_PREFIX):
                sys.exit(
                    f"{relative} differs from the qualified {wasm_manifest_target} manifest "
                    f"({wasm_manifest_arg})"
                )
            sys.exit(f"{relative} differs from the qualified artifact")

    if mode == MODE_LINUX_BUILD_SMOKE:
        verify_smoke_wasm_package(fallback_dts_text, smoke_raw_bytes)
    elif wasm_manifest_digests is not None:
        pkg_dts_text = (root / WASM_DTS_REL).read_text(encoding="utf-8")
        if normalize_crate_svh(pkg_dts_text) != normalize_crate_svh(fallback_dts_text):
            sys.exit(
                f"{WASM_DTS_REL} in {wasm_manifest_target} manifest ({wasm_manifest_arg}) "
                f"declared TypeScript interface differs from qualified {FALLBACK_DTS_REL}"
            )

    return smoke_wasm_digests


def main(argv=None):
    args = parse_args(argv)
    root = Path(__file__).resolve().parents[1]
    pins = json.loads((root / "scripts/qualified-inputs.json").read_text())

    wasm_manifest_target = None
    wasm_manifest_digests = None
    if args.wasm_manifest:
        wasm_manifest_target, wasm_manifest_digests = load_wasm_manifest(
            root, pins, args.wasm_manifest, args.wasm_manifest_target
        )

    for name, revision in pins["sources"].items():
        check_sources(root, name, revision)

    check_web_provenance(root, pins)
    check_cargo_metadata(root)
    smoke_wasm_digests = verify_artifacts(
        root,
        pins,
        mode=args.mode,
        wasm_manifest_digests=wasm_manifest_digests,
        wasm_manifest_target=wasm_manifest_target,
        wasm_manifest_arg=args.wasm_manifest,
    )

    if args.mode == MODE_LINUX_BUILD_SMOKE:
        details = ", ".join(f"{rel} sha256={sha}" for rel, sha in sorted(smoke_wasm_digests.items()))
        print(
            "Linux build smoke check passed (NOT full artifact qualification): "
            "verified pinned sibling sources, provenance fixture alignment, Cargo metadata, "
            "lockfiles, pkg/package.json, and fallback .d.ts by exact SHA-256; verified "
            "SVH-normalized .d.ts interface and exact wasm-bindgen JS/WASM binding parity "
            f"({details})."
        )
    elif wasm_manifest_target is not None:
        print(
            f"Verified the desktop Rust sources, {wasm_manifest_target} WASM manifest "
            f"({args.wasm_manifest}), and package-manager locks."
        )
    else:
        print("Verified the desktop Rust sources, WASM package and package-manager locks.")


if __name__ == "__main__":
    main()
