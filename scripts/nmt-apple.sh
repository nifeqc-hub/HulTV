#!/bin/bash
# Build lightweight INT8 NMT static library (CTranslate2 + SentencePiece) for tvOS.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"

platform=${1:?Specify appletvos or appletvsimulator}
case "$platform" in
    appletvos) target=arm64-apple-tvos18.0 ;;
    appletvsimulator) target=arm64-apple-tvos18.0-simulator ;;
    *) echo "Unsupported platform: $platform" >&2; exit 1 ;;
esac

cache="$PWD/.build/nmt"
src_cache="${IPTV_CACHE_DIR:-$HOME/Library/Caches/IPTVBuildCache}/nmt"
mkdir -p "$cache/$platform" "$src_cache"
out_a="$cache/$platform/libnmt.a"
if [[ -f "$out_a" && "$out_a" -nt Speech/NmtApple.cpp && "$out_a" -nt scripts/nmt-apple.sh ]]; then
    ls -lh "$out_a"
    exit 0
fi

ct2="$src_cache/CTranslate2"
if [[ ! -d "$ct2/.git" && -d "$cache/CTranslate2/.git" ]]; then
    cp -R "$cache/CTranslate2" "$ct2"
fi
if [[ ! -d "$ct2/.git" ]]; then
    git clone --depth 1 --branch v4.9.4 https://github.com/OpenNMT/CTranslate2.git "$ct2"
fi
# Only initialize CPU/Ruy submodules (skip huge unused CUDA thrust/cutlass and test repos).
if [[ ! -f "$ct2/third_party/spdlog/CMakeLists.txt" || ! -f "$ct2/third_party/ruy/CMakeLists.txt" ]]; then
    git -C "$ct2" submodule update --init --recursive --depth 1 third_party/spdlog third_party/ruy
fi
# cpuinfo does not implement tvOS detection; disable RUY_HAVE_CPUINFO on Apple targets.
python3 - "$ct2/third_party/ruy/ruy/cpuinfo.cc" <<'PY'
import sys
p = sys.argv[1]
with open(p, "r", encoding="utf-8") as f:
    s = f.read()
s2 = s.replace("#ifdef RUY_HAVE_CPUINFO", "#if defined(RUY_HAVE_CPUINFO) && !defined(__APPLE__)")
if s2 != s:
    with open(p, "w", encoding="utf-8") as f:
        f.write(s2)
PY

sp="$src_cache/sentencepiece-0.2.0"
if [[ ! -d "$sp/.git" && -d "$cache/sentencepiece-0.2.0/.git" ]]; then
    cp -R "$cache/sentencepiece-0.2.0" "$sp"
fi
if [[ ! -d "$sp/.git" ]]; then
    git clone --depth 1 --branch v0.2.0 \
        https://github.com/google/sentencepiece.git "$sp"
fi

sdk=$(xcrun --sdk "$platform" --show-sdk-path)
ncpu=$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)
jobs=$(( ncpu > 6 ? 6 : (ncpu < 2 ? 2 : ncpu) ))
cmake_common=(
    -DCMAKE_SYSTEM_NAME=tvOS
    -DCMAKE_OSX_SYSROOT="$sdk"
    -DCMAKE_OSX_ARCHITECTURES=arm64
    -DCMAKE_OSX_DEPLOYMENT_TARGET=18.0
    -DCMAKE_BUILD_TYPE=Release
    -DCMAKE_MACOSX_BUNDLE=OFF
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON
    -DBUILD_SHARED_LIBS=OFF
)

sp_build="$cache/$platform/build-sp"
if [[ ! -f "$sp_build/CMakeCache.txt" ]]; then
    cmake -S "$sp" -B "$sp_build" "${cmake_common[@]}" \
        -DSPM_USE_BUILTIN_PROTOBUF=ON -DSPM_ENABLE_SHARED=OFF -DSPM_ENABLE_TCMALLOC=OFF -DSPM_BUILD_TEST=OFF
fi
if [[ ! -f "$sp_build/src/libsentencepiece.a" ]]; then
    cmake --build "$sp_build" --target sentencepiece-static -j "$jobs"
fi

ct2_build="$cache/$platform/build-ct2"
if [[ ! -f "$ct2_build/CMakeCache.txt" ]]; then
    cmake -S "$ct2" -B "$ct2_build" "${cmake_common[@]}" \
        -DWITH_MKL=OFF -DWITH_OPENBLAS=OFF -DWITH_DNNL=OFF -DWITH_CUDA=OFF -DWITH_CUDNN=OFF \
        -DWITH_ACCELERATE=OFF -DWITH_RUY=ON -DOPENMP_RUNTIME=NONE -DBUILD_CLI=OFF -DBUILD_TESTS=OFF -DENABLE_CPU_DISPATCH=OFF
fi
if [[ ! -f "$ct2_build/libctranslate2.a" ]]; then
    cmake --build "$ct2_build" --target ctranslate2 -j "$jobs"
fi

xcrun --sdk "$platform" clang++ -std=c++17 -O2 -isysroot "$sdk" -target "$target" \
    -I"$ct2/include" -I"$sp/src" -c Speech/NmtApple.cpp -o "$cache/$platform/NmtApple.o"

libs=()
while IFS= read -r lib; do libs+=("$lib"); done < <(find "$ct2_build" "$sp_build/src" -name '*.a' | sort)
out_a="$cache/$platform/libnmt.a"
xcrun libtool -static -o "$out_a" "$cache/$platform/NmtApple.o" "${libs[@]}"
ls -lh "$out_a"
