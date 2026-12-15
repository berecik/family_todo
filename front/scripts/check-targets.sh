#!/usr/bin/env bash
# `cargo check` of the provider for every target the fronts build it for: the host, WebAssembly,
# iOS (device and simulator) and Android. A target whose toolchain is not on this machine is
# skipped and named; the Android ones need the NDK (ANDROID_NDK_HOME, or the newest one under
# ANDROID_HOME / ~/Library/Android/sdk), whose clang compiles the C parts of the TLS library.
set -euo pipefail
unset VIRTUAL_ENV
cd "$(dirname "$0")/../provider"

installed="$(rustup target list --installed)"
skipped=""

check() {
  if ! grep -qx "$1" <<<"$installed"; then
    skipped="$skipped $1"
    return
  fi
  echo "== $1"
  cargo check --quiet --target "$1"
}

echo "== host"
cargo check --quiet
check wasm32-unknown-unknown

if [ "$(uname)" = Darwin ]; then
  check aarch64-apple-ios
  check aarch64-apple-ios-sim
else
  skipped="$skipped aarch64-apple-ios aarch64-apple-ios-sim"
fi

ndk="${ANDROID_NDK_HOME:-}"
if [ ! -d "$ndk/toolchains" ]; then
  sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
  ndk="$(find "$sdk/ndk" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -1)"
fi
bin="$(find "$ndk/toolchains/llvm/prebuilt" -mindepth 2 -maxdepth 2 -name bin 2>/dev/null | head -1)"

for target in aarch64-linux-android armv7-linux-androideabi x86_64-linux-android; do
  if [ -z "$bin" ]; then
    skipped="$skipped $target"
    continue
  fi
  clang="$bin/${target/armv7-/armv7a-}24-clang"
  under="${target//-/_}"
  upper="$(tr 'a-z' 'A-Z' <<<"$under")"
  export "CC_$under=$clang" "AR_$under=$bin/llvm-ar" "CARGO_TARGET_${upper}_LINKER=$clang"
  check "$target"
done

if [ -n "$skipped" ]; then
  echo "skipped (toolchain not on this machine):$skipped"
fi
