#!/bin/bash
# Build the CPU-only DeepFilterNet3 static library independently of the app.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
platform=${1:-host}
out=${TV_DF_OUTPUT_ROOT:-"$PWD/../../.build/speech/deepfilter"}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$out/target"}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}

# tract-linalg 0.19.16 prefixes the Darwin symbols only on macOS and iOS.
# Extend that ABI to tvOS in the assembler preprocessor, without changing
# the registry, the build host or unrelated compiler invocations.
apple_symbols() {
    local symbol flags=''
    for symbol in arm64simd_mmm_f32_{12x8,16x4,24x4,64x1,8x8}_{a53,a55,gen} \
                  arm64simd_mmm_i32_{64x1,8x8} arm64simd_{sigmoid,tanh}_f32_4n; do
        symbol="${symbol}_0_19_16"
        flags+=" -D$symbol=_$symbol"
    done
    printf '%s' "$flags"
}

case "$platform" in
    host) target="" ;;
    appletvos|appletvsimulator)
        target=aarch64-apple-tvos
        if [[ "$platform" = appletvsimulator ]]; then target+=-sim; fi
        export TVOS_DEPLOYMENT_TARGET="${TVOS_DEPLOYMENT_TARGET:-18.0}"
        SDKROOT=$(xcrun --sdk "$platform" --show-sdk-path)
        export SDKROOT
        flags_var="CFLAGS_${target//-/_}"
        export "$flags_var=${!flags_var:-}$(apple_symbols)"
        ;;
    android)
        target=aarch64-linux-android
        case "$(uname -s)" in
            Darwin) host=darwin-x86_64 ;;
            Linux) host=linux-x86_64 ;;
            *) echo "Unsupported NDK host" >&2; exit 1 ;;
        esac
        bin="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/$host/bin"
        export CC_aarch64_linux_android="$bin/aarch64-linux-android26-clang"
        export AR_aarch64_linux_android="$bin/llvm-ar"
        ;;
    *) echo "Usage: $0 host|appletvos|appletvsimulator|android" >&2; exit 2 ;;
esac

echo "c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616  DeepFilterNet3_onnx.tar.gz" | shasum -a 256 -c -
if [[ -n "$target" ]]; then
    cargo build --release --locked --target "$target"
else
    cargo build --release --locked
fi
mkdir -p "$out/$platform"
cp "$CARGO_TARGET_DIR/$target/release/libtv_df.a" "$out/$platform/libtv_df.a"
