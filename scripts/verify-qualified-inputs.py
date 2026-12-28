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

# Only the compiled WebAssembly binary can vary across build hosts (macOS vs
# Linux clang/rustc/wasm-opt toolchains). Generated TypeScript declarations
# (.d.ts, _bg.wasm.d.ts), JS bindings (.js), package.json, and lockfiles are
# host-independent and must always match their recorded SHA-256 digests.
HOST_DEPENDENT_WASM_BINARIES = frozenset({
    "../catbird-mls-web/pkg/catbird_mls_web_bg.wasm",
})
WASM_BINARY_HEADER = b"\x00asm\x01\x00\x00\x00"
WASM_PKG_PREFIX = "../catbird-mls-web/pkg/"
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
            "digests for every recorded file, including the compiled WASM binary. "
            "'linux-build-smoke' is a non-release Linux CI build smoke check only: "
            "it still strictly verifies all sibling revisions, provenance fixture "
            "alignment, Cargo metadata, lockfiles, and host-independent WASM package "
            "files (.d.ts, .js, .wasm.d.ts, package.json) against their recorded "
            "digests, while validating the cross-host compiled .wasm binary header "
            "instead of requiring byte-for-byte macOS SHA-256 identity. Refused when "
            "CATMOS_PRODUCTION_BUILD=1."
        ),
    )
    parser.add_argument(
        "--wasm-manifest",
        metavar="PATH",
        help=(
            "Path to a separately qualified target WASM manifest JSON file (for cross-host "
            "rebuilds such as ubuntu-24.04 in strict/production mode). The manifest must "
            "match the pinned sibling revisions in scripts/qualified-inputs.json and cover "
            "the exact ../catbird-mls-web/pkg/* file set; every rebuilt WASM artifact is "
            "strictly SHA-256 verified against it."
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
    return args


def load_wasm_manifest(root, pins, manifest_arg):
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
    return target.strip(), manifest_sha256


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
    # Path dependencies have no repository identity in Cargo.lock. Check the selected
    # manifests from the same desktop graph that the Tauri build will compile.
    metadata = json.loads(run(root / "src-tauri", "cargo", "metadata", "--locked", "--format-version", "1"))
    for package in metadata["packages"]:
        name = package["name"]
        if name == "catbird-atproto" or name == "jacquard" or name.startswith(("jacquard-", "jacquard_")):
            sys.exit(f"Cargo selected a retired dependency: {name}")

    for package, relative in {
        "catbird_mls": "catbird-mls/Cargo.toml",
        "atproto-spaces": "catbird-atproto/atproto-spaces/Cargo.toml",
        "petrel-spaces": "Petrel/rust/petrel-spaces/Cargo.toml",
        "labyrinth": "labyrinth/Cargo.toml",
        "labyrinth-protocol": "labyrinth/labyrinth-protocol/Cargo.toml",
        "petrel": "Petrel/rust/petrel/Cargo.toml",
        "petrel-core": "Petrel/rust/petrel-core/Cargo.toml",
        "petrel-api": "Petrel/rust/petrel-api/Cargo.toml",
        "petrel-catbird": "PetrelCatbird/rust/petrel-catbird/Cargo.toml",
    }.items():
        manifests = [Path(p["manifest_path"]).resolve() for p in metadata["packages"] if p["name"] == package]
        if manifests != [(root.parent / relative).resolve()]:
            sys.exit(f"Cargo selected an unexpected source for {package}")


def verify_artifacts(
    root,
    pins,
    mode=MODE_STRICT,
    wasm_manifest_digests=None,
    wasm_manifest_target=None,
    wasm_manifest_arg=None,
):
    smoke_wasm_digests = {}
    for relative, digest in pins["sha256"].items():
        path = root / relative
        if not path.is_file():
            sys.exit(f"{relative} is missing")
        data = path.read_bytes()
        if not data:
            sys.exit(f"{relative} is empty")
        value = hashlib.sha256(data).hexdigest()
        if mode == MODE_LINUX_BUILD_SMOKE and relative in HOST_DEPENDENT_WASM_BINARIES:
            if not data.startswith(WASM_BINARY_HEADER):
                sys.exit(f"{relative} is not a valid WebAssembly v1 binary")
            smoke_wasm_digests[relative] = value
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

    fallback_dts_source = "../catbird-mls-web/pkg/catbird_mls_web.d.ts"
    fallback_dts_relative = "src/lib/types/catbird-mls-web.d.ts"
    fallback_dts_path = root / fallback_dts_relative
    if not fallback_dts_path.is_file():
        sys.exit(f"{fallback_dts_relative} is missing; run `npm run sync:wasm-types`")
    fallback_dts_value = hashlib.sha256(fallback_dts_path.read_bytes()).hexdigest()
    if fallback_dts_value != pins["sha256"][fallback_dts_source]:
        sys.exit(
            f"{fallback_dts_relative} differs from the qualified {fallback_dts_source} artifact; "
            "run `npm run sync:wasm-types`"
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
            root, pins, args.wasm_manifest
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
            "lockfiles, and host-independent WASM package files; validated compiled WASM binary "
            f"header only ({details})."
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
