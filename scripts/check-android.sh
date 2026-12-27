#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

SDK_ROOT="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$SDK_ROOT" ]]; then
	if [[ "$(uname -s)" == "Darwin" ]]; then
		candidates=("$HOME/Library/Android/sdk")
	else
		candidates=(
			"/usr/local/lib/android/sdk"
			"$HOME/Android/Sdk"
			"/opt/android-sdk"
		)
	fi
	for candidate in "${candidates[@]}"; do
		if [[ -d "$candidate" ]]; then
			SDK_ROOT="$candidate"
			break
		fi
	done
fi

if [[ -z "$SDK_ROOT" || ! -d "$SDK_ROOT" ]]; then
	echo "Android SDK not found${SDK_ROOT:+ at: $SDK_ROOT}" >&2
	echo "Set ANDROID_SDK_ROOT or ANDROID_HOME to your SDK path." >&2
	exit 1
fi

NDK_DIR="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_NDK_LATEST_HOME:-${NDK_HOME:-}}}}"
if [[ -z "$NDK_DIR" ]]; then
	if [[ -d "$SDK_ROOT/ndk" ]]; then
		NDK_DIR="$(find "$SDK_ROOT/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V 2>/dev/null || find "$SDK_ROOT/ndk" -mindepth 1 -maxdepth 1 -type d | sort)"
		NDK_DIR="$(printf '%s\n' "$NDK_DIR" | tail -n 1)"
	fi
fi

if [[ -z "${NDK_DIR:-}" || ! -d "$NDK_DIR" ]]; then
	echo "Android NDK not found under $SDK_ROOT/ndk." >&2
	echo "Install NDK and/or set ANDROID_NDK_HOME (or NDK_HOME)." >&2
	exit 1
fi

TOOLCHAIN_BIN="$(find "$NDK_DIR/toolchains/llvm/prebuilt" -mindepth 2 -maxdepth 2 -type d -name bin | head -n 1)"
if [[ -z "${TOOLCHAIN_BIN:-}" || ! -d "$TOOLCHAIN_BIN" ]]; then
	echo "Android NDK LLVM toolchain bin directory not found in: $NDK_DIR" >&2
	exit 1
fi

export ANDROID_SDK_ROOT="$SDK_ROOT"
export ANDROID_HOME="${ANDROID_HOME:-$SDK_ROOT}"
export ANDROID_NDK_HOME="$NDK_DIR"
export NDK_HOME="${NDK_HOME:-$NDK_DIR}"
export PATH="$TOOLCHAIN_BIN:$PATH"

cd "$ROOT_DIR/src-tauri"
cargo check --target aarch64-linux-android "$@"
