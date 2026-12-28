"""Verify the source, package and lockfile inputs of a qualified desktop build."""
import argparse
import hashlib
import json
from pathlib import Path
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
            "instead of requiring byte-for-byte macOS SHA-256 identity."
        ),
    )
    return parser.parse_args(argv)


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
    prefix = "../catbird-mls-web/pkg/"
    local_wasm = {
        k.removeprefix(prefix): v
        for k, v in pins["sha256"].items()
        if k.startswith(prefix)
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


def verify_artifacts(root, pins, mode=MODE_STRICT):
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
        if value != digest:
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

    for name, revision in pins["sources"].items():
        check_sources(root, name, revision)

    check_web_provenance(root, pins)
    check_cargo_metadata(root)
    smoke_wasm_digests = verify_artifacts(root, pins, mode=args.mode)

    if args.mode == MODE_LINUX_BUILD_SMOKE:
        details = ", ".join(f"{rel} sha256={sha}" for rel, sha in sorted(smoke_wasm_digests.items()))
        print(
            "Linux build smoke check passed (NOT full artifact qualification): "
            "verified pinned sibling sources, provenance fixture alignment, Cargo metadata, "
            "lockfiles, and host-independent WASM package files; validated compiled WASM binary "
            f"header only ({details})."
        )
    else:
        print("Verified the desktop Rust sources, WASM package and package-manager locks.")


if __name__ == "__main__":
    main()
