"""Verify the source, package and lockfile inputs of a qualified desktop/web build."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parents[1]
pins = json.loads((root / "scripts/qualified-inputs.json").read_text(encoding="utf-8"))

DESKTOP_EXPECTED_MANIFESTS = {
    "catbird_mls": "catbird-mls/Cargo.toml",
    "petrel-spaces": "Petrel/rust/petrel-spaces/Cargo.toml",
    "labyrinth": "labyrinth/Cargo.toml",
    "labyrinth-protocol": "labyrinth/labyrinth-protocol/Cargo.toml",
    "petrel": "Petrel/rust/petrel/Cargo.toml",
    "petrel-atproto": "Petrel/rust/petrel-atproto/Cargo.toml",
    "petrel-groups": "Petrel/rust/petrel-groups/Cargo.toml",
    "petrel-crypto": "Petrel/rust/petrel-crypto/Cargo.toml",
    "petrel-core": "Petrel/rust/petrel-core/Cargo.toml",
    "petrel-api": "Petrel/rust/petrel-api/Cargo.toml",
    "petrel-catbird": "PetrelCatbird/rust/petrel-catbird/Cargo.toml",
}


def run(repo, *args):
    # Windows defaults to a legacy code page; git, jj and cargo all write UTF-8.
    return subprocess.check_output(args, cwd=repo, encoding="utf-8").strip()


def check_sources(name, revision):
    repo = root.parent / name
    if (repo / ".jj").is_dir():
        # An empty workspace-specific commit can sit above the sealed revision.
        if (
            run(
                repo,
                "jj",
                "--no-pager",
                "log",
                "-r",
                f"{revision} & ::@",
                "--no-graph",
                "-T",
                "commit_id",
            )
            != revision
        ):
            sys.exit(f"{name} does not contain qualified revision {revision}")
        edits = run(
            repo,
            "jj",
            "--no-pager",
            "diff",
            "--from",
            revision,
            "--to",
            "@",
            "--summary",
        )
    else:
        if run(repo, "git", "rev-parse", "HEAD") != revision:
            sys.exit(f"{name} is not at qualified revision {revision}")
        edits = run(repo, "git", "status", "--porcelain", "--untracked-files=all")
    if edits:
        sys.exit(f"{name} differs from the qualified source tree")


def check_sha256_map(sha_map):
    for relative, digest in sha_map.items():
        path = root / relative
        if not path.is_file():
            sys.exit(f"{relative} is missing")
        value = hashlib.sha256(path.read_bytes()).hexdigest()
        if value != digest:
            sys.exit(f"{relative} differs from the qualified artifact")


def verify_desktop():
    desktop = pins["desktop"]
    for name, revision in desktop["sources"].items():
        check_sources(name, revision)

    # Path dependencies have no repository identity in Cargo.lock. Check the selected
    # manifests from the workspace graph that desktop builds will compile.
    metadata = json.loads(
        run(root, "cargo", "metadata", "--locked", "--format-version", "1")
    )
    for package in metadata["packages"]:
        name = package["name"]
        if (
            name == "catbird-atproto"
            or name == "jacquard"
            or name.startswith(("jacquard-", "jacquard_"))
        ):
            sys.exit(f"Cargo selected a retired dependency: {name}")

    for package, relative in DESKTOP_EXPECTED_MANIFESTS.items():
        manifests = [
            Path(p["manifest_path"]).resolve()
            for p in metadata["packages"]
            if p["name"] == package
        ]
        if manifests != [(root.parent / relative).resolve()]:
            sys.exit(f"Cargo selected an unexpected source for {package}")

    check_sha256_map(desktop["sha256"])


def verify_web():
    web = pins["web"]
    for name, revision in web["sources"].items():
        check_sources(name, revision)
    check_sha256_map(web["sha256"])


def main():
    parser = argparse.ArgumentParser(
        description="Verify qualified inputs for Catmos desktop and/or web builds."
    )
    parser.add_argument(
        "--target",
        choices=("desktop", "web", "all"),
        default="all",
        help="Which qualified input set to verify (default: all).",
    )
    args = parser.parse_args()

    if args.target in ("desktop", "all"):
        verify_desktop()
    if args.target in ("web", "all"):
        verify_web()

    if args.target == "desktop":
        print("Verified the desktop Rust sources and workspace Cargo.lock.")
    elif args.target == "web":
        print("Verified the web WASM package and package-manager locks.")
    else:
        print(
            "Verified the desktop Rust sources, workspace Cargo.lock, WASM package and package-manager locks."
        )


if __name__ == "__main__":
    main()
