#!/bin/bash
# CPU-only macOS comparison. Use --confidence for the fixed paired set.
# Keep model files and libraries local. The Rust dependency cache can be
# prefilled or DEEP_FILTER_LIB can point to an existing host staticlib.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${SPEECH_HOST:?CMake host output for Speech with static whisper and ggml}"
: "${ORT_HOST:?Extracted onnxruntime-osx-arm64-1.20.0 directory}"
: "${WHISPER_BASE:?Path to the local multilingual Whisper Base weights}"
out=${SPEECH_REPORT:-"$PWD/.build/speech/compare"}
mkdir -p "$out"
whisper=$(bash scripts/whisper-source.sh host)
if [[ -z "${DEEP_FILTER_LIB:-}" ]]; then
    bash Speech/DeepFilter/build.sh host
    DEEP_FILTER_LIB="${TV_DF_OUTPUT_ROOT:-$PWD/.build/speech/deepfilter}/host/libtv_df.a"
fi
llama=.build/speech/llama.cpp-b7849
gt=Speech/Models/gtcrn.bin
vad=.build/speech/silero-vad.bin
yam=.build/speech/yamnet.onnx
echo "844ee869ca5426d12c6aa1876280c40099487bda74827da1ccbeeaffbe7143dd  $yam" | shasum -a 256 -c -
test -s "$WHISPER_BASE" && test -s "$vad" || exit 1
export CLANG_MODULE_CACHE_PATH="$out/clang-cache"
unset IPTV_WHISPER_SMALL_TRIAL IPTV_WHISPER_VAD_FILE
common=(-std=c++17 -O3 -fPIC -dynamiclib -I"$llama/ggml/include"
        -DTVS_DEEPFILTER=1 -DGGML_USE_CPU '-DWHISPER_VERSION="1.8.3"'
        Speech/Recognizer.cpp "$DEEP_FILTER_LIB" "$SPEECH_HOST"/llama/ggml/src/libggml*.a -framework Accelerate)
swiftc -O -swift-version 6 -emit-library Apple/Playback/AcousticEventMonitor.swift \
    Tests/Apple/AcousticReviewHost.swift -o "$out/review.dylib"
clang++ "${common[@]}" -I"$whisper/include" "$whisper/src/whisper.cpp" -o "$out/tvos.dylib"
# Use the same variable-context cache patch and decoder policy as arm64 Android.
whisper=$(bash scripts/whisper-source.sh android)
clang++ "${common[@]}" -I"$whisper/include" -I"$ORT_HOST/include" -DTVS_ANDROID_REPLAY=1 \
    -DTVS_YAMNET=1 "$whisper/src/whisper.cpp" \
    -L"$ORT_HOST/lib" -Wl,-rpath,"$ORT_HOST/lib" -lonnxruntime -o "$out/android.dylib"
for platform in tvos android; do
    flags=(--classifier "$out/review.dylib" --modes event both adaptive)
    if [[ $platform == android ]]; then flags=(--yamnet "$yam" --modes baseline event both adaptive); fi
    if [[ " $* " == *" --confidence "* ]]; then
        flags=("${flags[@]:0:2}" --modes both adaptive)
    fi
    python3 -B Tests/SpeechEnhancementHost.py "$out/$platform.dylib" "$WHISPER_BASE" "$vad" \
        --gtcrn "$gt" "${flags[@]}" "$@" > "$out/$platform.ndjson" 2> "$out/$platform.log"
    grep '^{"summary":' "$out/$platform.ndjson"
done
