#!/bin/bash
set -euo pipefail

export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
case "$PLATFORM_NAME" in
    appletvos) target=aarch64-apple-tvos ;;
    appletvsimulator) target=aarch64-apple-tvos-sim ;;
    *) echo "Unsupported platform: $PLATFORM_NAME" >&2; exit 1 ;;
esac

export SDKROOT="$(xcrun --sdk "$PLATFORM_NAME" --show-sdk-path)"
export CARGO_TARGET_DIR="$PROJECT_DIR/.build/rust"
cargo_args=(build --locked --manifest-path "$PROJECT_DIR/Core/Cargo.toml" --target "$target")
profile=debug
if [[ "${HULTV_FAST_BUILD:-0}" == "1" ]]; then
    cargo_args+=(--profile dev-fast)
    profile=dev-fast
elif [[ "$CONFIGURATION" == Release ]]; then
    cargo_args+=(--release)
    profile=release
fi
copy_if_changed() {
    local src=$1 dst=$2
    if [[ -d "$dst" ]]; then
        dst="$dst/$(basename "$src")"
    fi
    if [[ ! -f "$dst" ]] || ! cmp -s "$src" "$dst"; then
        cp "$src" "$dst"
    fi
}

cargo "${cargo_args[@]}"
bash "$PROJECT_DIR/scripts/prune-build-cache.sh" "$CARGO_TARGET_DIR/$target/$profile/build/iptv-core" "" 2
mkdir -p "$BUILT_PRODUCTS_DIR"
copy_if_changed "$CARGO_TARGET_DIR/$target/$profile/libiptv_core.a" "$BUILT_PRODUCTS_DIR/libiptv_core.a"
bash "$PROJECT_DIR/scripts/speech.sh" "$PLATFORM_NAME"
copy_if_changed "$PROJECT_DIR/.build/speech/$PLATFORM_NAME/libspeech.a" "$BUILT_PRODUCTS_DIR/libspeech.a"
bash "$PROJECT_DIR/scripts/nmt-apple.sh" "$PLATFORM_NAME"
copy_if_changed "$PROJECT_DIR/.build/nmt/$PLATFORM_NAME/libnmt.a" "$BUILT_PRODUCTS_DIR/libnmt.a"
resources="$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH"
mkdir -p "$resources"
engine_tmp=$(mktemp)
python3 "$PROJECT_DIR/scripts/version.py" engine-metadata "$PLATFORM_NAME" "$engine_tmp"
copy_if_changed "$engine_tmp" "$resources/TVEngineArtifact.json"
rm -f "$engine_tmp"
if [[ -f "$resources/base.bin" ]]; then unlink "$resources/base.bin"; fi
for f in "$PROJECT_DIR/.build/speech/silero-vad.bin" "$PROJECT_DIR"/Speech/*-LICENSE.txt \
         "$PROJECT_DIR/Speech/TranslationModels.json" "$PROJECT_DIR/Speech/SpeechModels.json" "$PROJECT_DIR/Speech/Models/gtcrn.bin" \
         "$PROJECT_DIR/Licenses/THIRD-PARTY-NOTICES.txt"; do
    copy_if_changed "$f" "$resources"
done
copy_if_changed "$PROJECT_DIR/Vendor/TVEngine/THIRD-PARTY-NOTICES.txt" "$resources/TVEngine-Third-Party-Notices.txt"
rsync -a --delete "$PROJECT_DIR/Licenses/NoticeGuides/" "$resources/NoticeGuides/"
