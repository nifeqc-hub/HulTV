#!/bin/bash
# Build the native recognizer and stage the small VAD model.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
cache="$PWD/.build/speech"
dl_cache="${IPTV_CACHE_DIR:-$HOME/Library/Caches/IPTVBuildCache}/speech"
mkdir -p "$cache" "$dl_cache"

ncpu=$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)
jobs=$(( ncpu > 6 ? 6 : (ncpu < 2 ? 2 : ncpu) ))

is_newer() {
    local target=$1; shift
    [[ ! -f "$target" ]] && return 0
    local f
    for f in "$@"; do
        [[ -e "$f" && "$f" -nt "$target" ]] && return 0
    done
    return 1
}

fetch() {
    local dst=$1 sha=$2 url=$3
    local base
    base=$(basename "$dst")
    local cached="$dl_cache/$base"
    local stamp="$cached.sha256"
    if [[ -f "$dst" && -f "$dst.sha256" && "$(cat "$dst.sha256")" == "$sha" ]]; then
        if [[ ! -f "$cached" ]]; then
            cp "$dst" "$cached" && printf '%s\n' "$sha" > "$stamp"
        fi
        return 0
    fi
    if [[ ! -f "$cached" || ! -f "$stamp" || "$(cat "$stamp")" != "$sha" ]]; then
        if [[ -f "$dst" ]] && echo "$sha  $dst" | shasum -a 256 -c - >/dev/null 2>&1; then
            cp "$dst" "$cached"
            printf '%s\n' "$sha" > "$stamp"
        else
            local tmp
            tmp=$(mktemp "$dl_cache/temp.XXXXXX")
            curl --http1.1 -fLsS --retry 3 --retry-delay 2 "$url" -o "$tmp"
            echo "$sha  $tmp" | shasum -a 256 -c -
            mv "$tmp" "$cached"
            printf '%s\n' "$sha" > "$stamp"
        fi
    fi
    if [[ ! -f "$dst" ]] || ! cmp -s "$cached" "$dst"; then
        cp "$cached" "$dst"
    fi
    printf '%s\n' "$sha" > "$dst.sha256"
}

platform=$1
out="$cache/$platform"
metal=OFF
accel=OFF
case "$platform" in
    appletvos)
        metal=ON
        accel=ON
        artifact="$out/libspeech.a"
        flags=(-DCMAKE_SYSTEM_NAME=tvOS -DCMAKE_OSX_SYSROOT="$(xcrun --sdk "$platform" --show-sdk-path)" -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=18.0) ;;
    appletvsimulator)
        accel=ON
        artifact="$out/libspeech.a"
        flags=(-DCMAKE_SYSTEM_NAME=tvOS -DCMAKE_OSX_SYSROOT="$(xcrun --sdk "$platform" --show-sdk-path)" -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=18.0) ;;
    android)
        source scripts/ort-android.sh
        mkdir -p "$cache/android" "$PWD/.build/android"
        out="$cache/android/variable-ctx"
        artifact="$cache/android/libspeech.so"
        flags=(-DCMAKE_TOOLCHAIN_FILE="$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-26 -DANDROID_STL=c++_static -DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON) ;;
    *) exit 1 ;;
esac

# Fast incremental exit when the final artifact and VAD model are already up to date.
speech_inputs=(
    Speech/Recognizer.cpp Speech/Offline.cpp Speech/GgufAsr.cpp Speech/CMakeLists.txt
    Speech/*.hpp Speech/*.h Speech/*.patch Speech/vocab/*.inc Speech/Models/gtcrn.bin
    scripts/speech.sh scripts/whisper-source.sh
)
if [[ "$platform" == android ]]; then
    speech_inputs+=(Speech/Android.cpp scripts/ort-android.sh)
fi
if [[ -f "$cache/silero-vad.bin" ]] && ! is_newer "$artifact" "${speech_inputs[@]}"; then
    exit 0
fi

src="$cache/whisper.cpp-1.8.3"
fetch "$cache/whisper.tar.gz" 870ba21409cdf66697dc4db15ebdb13bc67037d76c7cc63756c81471d8f1731a https://codeload.github.com/ggml-org/whisper.cpp/tar.gz/refs/tags/v1.8.3
if [[ ! -d "$src" ]]; then
    staging=$(mktemp -d "$cache/extract.XXXXXX")
    tar -xzf "$cache/whisper.tar.gz" -C "$staging"
    mv "$staging/whisper.cpp-1.8.3" "$src"
    rmdir "$staging"
fi
if [[ ! -f "$cache/silero-vad.bin" && -f "$src/models/for-tests-silero-v6.2.0-ggml.bin" ]]; then
    cp "$src/models/for-tests-silero-v6.2.0-ggml.bin" "$cache/silero-vad.bin"
fi
llama="$cache/llama.cpp-b12521"
fetch "$cache/llama-b12521.tar.gz" 89b2d18abeca166ec8361679ec7a4f5047ac33fd244656ed0f84889b6a7c47eb https://codeload.github.com/ggml-org/llama.cpp/tar.gz/refs/tags/b12521
if [[ ! -d "$llama" ]]; then
    staging=$(mktemp -d "$cache/llama.XXXXXX")
    tar -xzf "$cache/llama-b12521.tar.gz" -C "$staging"
    mv "$staging/llama.cpp-b12521" "$llama"
    rmdir "$staging"
fi
echo "de0fe9ba49f84e10cb69477c113eb94defce1c981bdbdca6a55130e1a60e6313  Speech/Models/gtcrn.bin" | shasum -a 256 -c - >/dev/null
if [[ "$platform" == android ]]; then
    fetch "$onnx_aar" "$onnx_sha" "$onnx_url"
    ort="$cache/android/ort-$onnx_version"
    if [[ ! -f "$ort/jni/arm64-v8a/libonnxruntime.so" ]]; then
        unzip -oq "$onnx_aar" 'headers/*' 'jni/arm64-v8a/libonnxruntime.so' -d "$ort"
    fi
fi
src=$(bash scripts/whisper-source.sh "$platform")
dest="$out"
out="$out/inference-b12521"
if [[ ! -f "$out/CMakeCache.txt" ]] || is_newer "$out/CMakeCache.txt" Speech/CMakeLists.txt "$src/CMakeLists.txt"; then
    cmake -S Speech -B "$out" -DLLAMA_SRC="$llama" -DWHISPER_SRC="$src" "${flags[@]}" -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_EXAMPLES=OFF -DWHISPER_BUILD_SERVER=OFF \
        -DGGML_NATIVE=OFF -DGGML_METAL="$metal" -DGGML_METAL_EMBED_LIBRARY="$metal" -DGGML_BLAS=OFF -DGGML_OPENMP=OFF -DGGML_ACCELERATE="$accel" -DGGML_CCACHE=OFF
fi
if is_newer "$out/whisper/src/libwhisper.a" "$src/src/whisper.cpp" "$out/CMakeCache.txt" || [[ ! -f "$out/llama/src/libllama.a" ]] || [[ ! -f "$out/llama/tools/mtmd/libmtmd.a" ]]; then
    cmake --build "$out" --target whisper llama mtmd -j "$jobs"
fi
if [[ "$platform" == appletv* ]]; then
    target=arm64-apple-tvos18.0
    if [[ "$platform" == appletvsimulator ]]; then target+=-simulator; fi
    sdk=$(xcrun --sdk "$platform" --show-sdk-path)
    if is_newer "$out/Recognizer.o" Speech/Recognizer.cpp Speech/*.hpp Speech/*.h Speech/vocab/*.inc "$src/include/whisper.h"; then
        xcrun --sdk "$platform" clang++ -std=c++17 -O2 -isysroot "$sdk" \
            -target "$target" -I"$src/include" -I"$llama/ggml/include" -I"$llama/include" -c Speech/Recognizer.cpp -o "$out/Recognizer.o"
    fi
    if is_newer "$out/Offline.o" Speech/Offline.cpp Speech/*.hpp Speech/*.h; then
        xcrun --sdk "$platform" clang++ -std=c++17 -O2 -isysroot "$sdk" \
            -target "$target" -I"$llama/ggml/include" -I"$llama/include" -c Speech/Offline.cpp -o "$out/Offline.o"
    fi
    if is_newer "$out/GgufAsr.o" Speech/GgufAsr.cpp Speech/GgufAsr.h; then
        xcrun --sdk "$platform" clang++ -std=c++17 -O2 -isysroot "$sdk" \
            -target "$target" -DTVS_GGUF_ASR=1 -I"$llama/ggml/include" -I"$llama/include" -I"$llama/tools/mtmd" -c Speech/GgufAsr.cpp -o "$out/GgufAsr.o"
    fi
    ggml_libs=()
    while IFS= read -r lib; do ggml_libs+=("$lib"); done < <(find "$out/llama/ggml/src" -name 'libggml*.a' | sort)
    vendor_libs=()
    while IFS= read -r lib; do vendor_libs+=("$lib"); done < <(find "$out/llama/vendor" -name '*.a' | sort)
    if is_newer "$dest/libspeech.a" scripts/speech.sh "$out/Recognizer.o" "$out/Offline.o" "$out/GgufAsr.o" "$out/whisper/src/libwhisper.a" "$out/llama/src/libllama.a" "$out/llama/tools/mtmd/libmtmd.a" "${vendor_libs[@]}" "${ggml_libs[@]}"; then
        xcrun libtool -static -o "$dest/libspeech.a" "$out/Recognizer.o" "$out/Offline.o" "$out/GgufAsr.o" \
            "$out/whisper/src/libwhisper.a" "$out/llama/src/libllama.a" "$out/llama/tools/mtmd/libmtmd.a" "${vendor_libs[@]}" "${ggml_libs[@]}"
    fi
fi
if [[ "$platform" == android ]]; then
    case $(uname -s) in
        Darwin) host=darwin-x86_64 ;;
        Linux) host=linux-x86_64 ;;
    esac
    bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin"
    vendor_libs=()
    while IFS= read -r lib; do vendor_libs+=("$lib"); done < <(find "$out/llama/vendor" -name '*.a' | sort)
    "$bin/aarch64-linux-android26-clang++" -std=c++17 -O2 -shared -fPIC -static-libstdc++ \
        -Wl,--no-undefined,-z,max-page-size=16384,--exclude-libs,ALL -I"$src/include" -I"$llama/ggml/include" -I"$llama/include" -I"$llama/tools/mtmd" \
        -DTVS_YAMNET=1 -DTVS_GGUF_ASR=1 -I"$ort/headers" Speech/Recognizer.cpp Speech/Android.cpp Speech/Offline.cpp Speech/GgufAsr.cpp \
        "$ort/jni/arm64-v8a/libonnxruntime.so" "$out/whisper/src/libwhisper.a" "$out/llama/src/libllama.a" "$out/llama/tools/mtmd/libmtmd.a" "${vendor_libs[@]}" \
        "$out/llama/ggml/src/libggml.a" "$out/llama/ggml/src/libggml-cpu.a" "$out/llama/ggml/src/libggml-base.a" \
        -landroid -llog -ldl -lm -o "$out/libspeech.so"
    "$bin/llvm-strip" --strip-unneeded "$out/libspeech.so"
    cp "$out/libspeech.so" "$cache/android/libspeech.so"
fi
