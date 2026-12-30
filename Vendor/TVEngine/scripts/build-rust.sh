#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"
platform="${1:-all}"
case "$platform" in
    all|tvos|android) ;;
    *) echo "Usage: $0 [all|tvos|android]" >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/.build/rust}"
mkdir -p "$CARGO_TARGET_DIR"
CARGO_TARGET_DIR="$(cd "$CARGO_TARGET_DIR" && pwd)"
export TVE_RUST_CANDIDATE_ID=tve-0.1.31
export TVOS_DEPLOYMENT_TARGET=18.0
remap="--remap-path-prefix=$root=."
if [[ -n ${CARGO_ENCODED_RUSTFLAGS:-} ]]; then
    remap="$CARGO_ENCODED_RUSTFLAGS"$'\x1f'"$remap"
fi
export CARGO_ENCODED_RUSTFLAGS="$remap"$'\x1f'"--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"
cargo_build() (
    cd "$root/Rust/OwnedCore"
    cargo build --release --locked "$@"
)
if [[ "$platform" != android ]]; then
    cargo_build --target aarch64-apple-tvos
    cargo_build --target aarch64-apple-tvos-sim
    framework=TVEngineKit/Vendor/TVERustCore.xcframework
    for entry in aarch64-apple-tvos:tvos-arm64 aarch64-apple-tvos-sim:tvos-arm64-simulator; do
        target="${entry%%:*}"
        slice="${entry#*:}"
        cp "$CARGO_TARGET_DIR/$target/release/libtve_owned_core.a" "$framework/$slice/"
    done
fi
if [[ "$platform" != tvos ]]; then
    ndk="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Android NDK directory}"
    host=linux-x86_64
    if [[ "$(uname -s)" == Darwin ]]; then host=darwin-x86_64; fi
    bin="$ndk/toolchains/llvm/prebuilt/$host/bin"
    for entry in aarch64-linux-android:arm64-v8a:aarch64-linux-android21 armv7-linux-androideabi:armeabi-v7a:armv7a-linux-androideabi21; do
        IFS=: read -r target abi compiler <<< "$entry"
        linker_var="CARGO_TARGET_$(echo "$target" | tr '[:lower:]-' '[:upper:]_')_LINKER"
        export "$linker_var=$bin/$compiler-clang"
        cargo_build --target "$target"
        destination="TVEngineAndroid/jniLibs/$abi/libtve_owned_core.so"
        cp "$CARGO_TARGET_DIR/$target/release/libtve_owned_core.so" "$destination"
        "$bin/llvm-strip" --strip-unneeded "$destination"
    done
fi
