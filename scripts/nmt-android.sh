#!/bin/bash
# Build lightweight INT8 NMT native library (CTranslate2 + SentencePiece) for Android arm64-v8a.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}"

cache="$PWD/.build/nmt"
src_cache="${IPTV_CACHE_DIR:-$HOME/Library/Caches/IPTVBuildCache}/nmt"
mkdir -p "$cache" "$src_cache"
out_so="$cache/libnmt.so"
if [[ -f "$out_so" && "$out_so" -nt Speech/NmtAndroid.cpp && "$out_so" -nt scripts/nmt-android.sh ]]; then
    ls -lh "$out_so"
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
# Android Bionic does not provide pthread_setaffinity_np.
python3 - "$ct2/src/thread_pool.cc" <<'PY'
import sys
p = sys.argv[1]
with open(p, "r", encoding="utf-8") as f:
    s = f.read()
s2 = s.replace("#if !defined(__linux__) || defined(_OPENMP)", "#if !defined(__linux__) || defined(__ANDROID__) || defined(_OPENMP)")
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

ncpu=$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)
jobs=$(( ncpu > 6 ? 6 : (ncpu < 2 ? 2 : ncpu) ))
cmake_common=(
    -DCMAKE_TOOLCHAIN_FILE="$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake"
    -DANDROID_ABI=arm64-v8a
    -DANDROID_PLATFORM=android-26
    -DANDROID_STL=c++_static
    -DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON
    -DCMAKE_BUILD_TYPE=Release
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON
    -DBUILD_SHARED_LIBS=OFF
)

sp_build="$cache/build-sp-0.2.0"
if [[ ! -f "$sp_build/CMakeCache.txt" ]]; then
    cmake -S "$sp" -B "$sp_build" "${cmake_common[@]}" \
        -DSPM_USE_BUILTIN_PROTOBUF=ON -DSPM_ENABLE_SHARED=OFF -DSPM_ENABLE_TCMALLOC=OFF -DSPM_BUILD_TEST=OFF
fi
if [[ ! -f "$sp_build/src/libsentencepiece.a" ]]; then
    cmake --build "$sp_build" --target sentencepiece-static -j "$jobs"
fi

ct2_build="$cache/build-ct2"
if [[ ! -f "$ct2_build/CMakeCache.txt" ]]; then
    cmake -S "$ct2" -B "$ct2_build" "${cmake_common[@]}" \
        -DWITH_MKL=OFF -DWITH_OPENBLAS=OFF -DWITH_DNNL=OFF -DWITH_CUDA=OFF -DWITH_CUDNN=OFF \
        -DWITH_RUY=ON -DOPENMP_RUNTIME=NONE -DBUILD_CLI=OFF -DBUILD_TESTS=OFF -DENABLE_CPU_DISPATCH=OFF
fi
if [[ ! -f "$ct2_build/libctranslate2.a" ]]; then
    cmake --build "$ct2_build" --target ctranslate2 -j "$jobs"
fi

case $(uname -s) in
    Darwin) host=darwin-x86_64 ;;
    Linux) host=linux-x86_64 ;;
esac
bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin"

ruy_libs=()
while IFS= read -r lib; do ruy_libs+=("$lib"); done < <(find "$ct2_build" -name '*.a' | sort)
sp_libs=()
while IFS= read -r lib; do sp_libs+=("$lib"); done < <(find "$sp_build/src" -name '*.a' | sort)

out_so="$cache/libnmt.so"
"$bin/aarch64-linux-android26-clang++" -std=c++17 -O2 -shared -fPIC -static-libstdc++ \
    -Wl,--no-undefined,-z,max-page-size=16384,--exclude-libs,ALL \
    -I"$ct2/include" -I"$sp/src" \
    Speech/NmtAndroid.cpp \
    -Wl,--start-group "${ruy_libs[@]}" "${sp_libs[@]}" -Wl,--end-group \
    -landroid -llog -ldl -lm -o "$out_so"
"$bin/llvm-strip" --strip-unneeded "$out_so"
ls -lh "$out_so"
