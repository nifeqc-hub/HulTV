#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
abi="${1:-arm64-v8a}"
ndk="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt"
case $(uname -s) in
 Darwin) bin=$ndk/darwin-x86_64/bin ;;
 Linux) bin=$ndk/linux-x86_64/bin ;;
esac
export CARGO_TARGET_DIR="$PWD/.build/android/rust"
case "$abi" in
 arm64-v8a)
  target=aarch64-linux-android
  cc="$bin/aarch64-linux-android21-clang"
  export CC_aarch64_linux_android="$cc"
  export AR_aarch64_linux_android="$bin/llvm-ar"
  ;;
 armeabi-v7a)
  target=armv7-linux-androideabi
  cc="$bin/armv7a-linux-androideabi21-clang"
  export CC_armv7_linux_androideabi="$cc"
  export AR_armv7_linux_androideabi="$bin/llvm-ar"
  ;;
 *)
  echo "Unsupported ABI: $abi" >&2
  exit 1
  ;;
esac
core_features=()
if [[ "${HULTV_VERIFY_TVE_ONLY:-0}" == "1" ]]; then
  core_features+=(--features verify-tve-only)
fi
if [[ "${HULTV_FAST_BUILD:-0}" == "1" ]]; then
  cargo_profile=(--profile dev-fast)
  profile_dir="dev-fast"
else
  cargo_profile=(--release)
  profile_dir="release"
fi
cargo build --locked "${cargo_profile[@]}" --manifest-path Core/Cargo.toml --target "$target" ${core_features[@]+"${core_features[@]}"}
bash scripts/prune-build-cache.sh "$CARGO_TARGET_DIR/$target/$profile_dir/build/iptv-core" "" 2
out=".build/android/lib/$abi"
mkdir -p "$out"
static_lib="$CARGO_TARGET_DIR/$target/$profile_dir/libiptv_core.a"
link_key=$(shasum -a 256 Android/bridge.c "$static_lib" | shasum -a 256 | awk '{print $1}')
if [[ ! -f "$out/libiptv.so" || ! -f "$out/libiptv.so.key" || "$(cat "$out/libiptv.so.key")" != "$link_key" ]]; then
  "$cc" -shared -Wall -Werror -Wl,--no-undefined,-z,max-page-size=16384,--exclude-libs,ALL \
      Android/bridge.c "$static_lib" -ldl -lm -llog -o "$out/libiptv.so"
  "$bin/llvm-strip" --strip-unneeded "$out/libiptv.so"
  echo "$link_key" > "$out/libiptv.so.key"
fi
