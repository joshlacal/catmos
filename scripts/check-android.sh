#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

NDK_DIR=""
for candidate in \
	"${ANDROID_NDK_HOME:-}" \
	"${ANDROID_NDK_LATEST_HOME:-}" \
	"${NDK_HOME:-}" \
	"${ANDROID_NDK_ROOT:-}"; do
	if [[ -n "$candidate" && -d "$candidate" ]]; then
		NDK_DIR="$candidate"
		break
	fi
done

SDK_ROOT=""
for candidate in \
	"${ANDROID_SDK_ROOT:-}" \
	"${ANDROID_HOME:-}"; do
	if [[ -n "$candidate" && -d "$candidate" ]]; then
		SDK_ROOT="$candidate"
		break
	fi
done

if [[ -z "$SDK_ROOT" && -n "$NDK_DIR" ]]; then
	if [[ "$(basename "$(dirname "$NDK_DIR")")" == "ndk" ]]; then
		SDK_ROOT="$(cd "$NDK_DIR/../.." && pwd)"
	fi
fi

if [[ -z "$SDK_ROOT" ]]; then
	SDK_CANDIDATES=(
		"/usr/local/lib/android/sdk"
		"$HOME/Android/Sdk"
		"$HOME/Library/Android/sdk"
		"/opt/android-sdk"
	)
	for candidate in "${SDK_CANDIDATES[@]}"; do
		if [[ -d "$candidate/ndk" ]] && [[ -n "$(find "$candidate/ndk" -mindepth 1 -maxdepth 1 -type d | head -n 1 || true)" ]]; then
			SDK_ROOT="$candidate"
			break
		fi
	done
	if [[ -z "$SDK_ROOT" ]]; then
		for candidate in "${SDK_CANDIDATES[@]}"; do
			if [[ -d "$candidate" ]]; then
				SDK_ROOT="$candidate"
				break
			fi
		done
	fi
fi

if [[ -z "$NDK_DIR" && -n "$SDK_ROOT" && -d "$SDK_ROOT/ndk" ]]; then
	NDK_DIR="$(find "$SDK_ROOT/ndk" -mindepth 1 -maxdepth 1 -type d | LC_ALL=C sort | tail -n 1 || true)"
fi

if [[ -z "${NDK_DIR:-}" || ! -d "$NDK_DIR" ]]; then
	if [[ -z "$SDK_ROOT" ]]; then
		echo "Android SDK not found." >&2
		echo "Set ANDROID_SDK_ROOT, ANDROID_HOME, or ANDROID_NDK_LATEST_HOME." >&2
	else
		echo "Android NDK not found under $SDK_ROOT/ndk." >&2
		echo "Install NDK and/or set ANDROID_NDK_HOME, ANDROID_NDK_LATEST_HOME, or NDK_HOME." >&2
	fi
	exit 1
fi

TOOLCHAIN_BIN=""
if [[ -d "$NDK_DIR/toolchains/llvm/prebuilt" ]]; then
	TOOLCHAIN_BIN="$(find "$NDK_DIR/toolchains/llvm/prebuilt" -mindepth 2 -maxdepth 2 -type d -name bin | head -n 1 || true)"
fi
if [[ -z "${TOOLCHAIN_BIN:-}" || ! -d "$TOOLCHAIN_BIN" ]]; then
	echo "Android NDK LLVM toolchain bin directory not found in: $NDK_DIR" >&2
	exit 1
fi

if [[ -n "$SDK_ROOT" ]]; then
	export ANDROID_SDK_ROOT="$SDK_ROOT"
	export ANDROID_HOME="${ANDROID_HOME:-$SDK_ROOT}"
fi
export ANDROID_NDK_HOME="$NDK_DIR"
export NDK_HOME="${NDK_HOME:-$NDK_DIR}"
export PATH="$TOOLCHAIN_BIN:$PATH"

cd "$ROOT_DIR/src-tauri"
cargo check --locked --target aarch64-linux-android "$@"
