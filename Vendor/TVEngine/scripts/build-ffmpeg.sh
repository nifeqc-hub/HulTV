#!/bin/bash
# Cross-compiles a lean, strictly LGPL v2.1 FFmpeg decoder-only shared library set
# (libavutil, libswresample, libswscale, libavcodec) plus JNI bridge libtve_ffmpeg_dec.so
# for Android arm64-v8a and armeabi-v7a.
#
# Usage:
#   bash scripts/build-ffmpeg.sh               # builds both arm64-v8a and armeabi-v7a
#   bash scripts/build-ffmpeg.sh arm64-v8a     # builds one ABI
set -euo pipefail
cd "$(dirname "$0")/.."

FFMPEG_VERSION="7.1.1"
FFMPEG_TARBALL="TVEngineAndroid/source/FFmpeg-n${FFMPEG_VERSION}.tar.gz"
FFMPEG_URL="https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/refs/tags/n${FFMPEG_VERSION}"
FFMPEG_SHA256="f117507dc501f2a6c11f9241d8d0c3213846cfad91764361af37befd6b6c523d"
NDK="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Android NDK directory}"
HOST_TAG=linux-x86_64
if [[ "$(uname -s)" == Darwin ]]; then HOST_TAG=darwin-x86_64; fi
export PATH="$NDK/toolchains/llvm/prebuilt/$HOST_TAG/bin:$PATH"
API=21
JOBS=${FFMPEG_JOBS:-4}

mkdir -p .build/ffmpeg TVEngineAndroid/{jniLibs,source}

if [[ ! -f "$FFMPEG_TARBALL" ]]; then
    echo "Downloading FFmpeg ${FFMPEG_VERSION} from GitHub..."
    curl -fL --retry 3 -o "$FFMPEG_TARBALL.tmp" "$FFMPEG_URL"
    echo "$FFMPEG_SHA256  $FFMPEG_TARBALL.tmp" | shasum -a 256 -c -
    mv "$FFMPEG_TARBALL.tmp" "$FFMPEG_TARBALL"
fi
echo "$FFMPEG_SHA256  $FFMPEG_TARBALL" | shasum -a 256 -c -

work=$(mktemp -d "$PWD/.build/ffmpeg/work.XXXXXX")
trap 'rm -rf "$work"' EXIT
tar -xzf "$FFMPEG_TARBALL" -C "$work"
SRC_DIR="$work/FFmpeg-n${FFMPEG_VERSION}"

cp "$SRC_DIR/COPYING.LGPLv2.1" TVEngineAndroid/FFmpeg-LGPL-2.1-LICENSE.txt

build_abi() {
    local abi="$1"
    local arch cpu triple extra_cflags extra_ldflags
    if [[ "$abi" == "arm64-v8a" ]]; then
        arch="aarch64"
        cpu="armv8-a"
        triple="aarch64-linux-android"
        extra_cflags="-O2 -fPIC"
        extra_ldflags="-Wl,-z,max-page-size=16384"
    elif [[ "$abi" == "armeabi-v7a" ]]; then
        arch="arm"
        cpu="armv7-a"
        triple="armv7a-linux-androideabi"
        extra_cflags="-O2 -fPIC -mfloat-abi=softfp -mfpu=neon -march=armv7-a"
        extra_ldflags=""
    else
        echo "Unsupported FFmpeg ABI: $abi" >&2
        return 1
    fi

    local build_dir="$work/build-$abi"
    local prefix="$work/install-$abi"
    local out_dir="$PWD/TVEngineAndroid/jniLibs/$abi"
    mkdir -p "$build_dir" "$prefix" "$out_dir"
    ln -s "$SRC_DIR" "$build_dir/src"

    echo "=== Configuring LGPL v2.1 FFmpeg for $abi ==="
    (
        cd "$build_dir"
        ./src/configure \
            --prefix=/tve-ffmpeg \
            --target-os=android \
            --arch="$arch" \
            --cpu="$cpu" \
            --enable-cross-compile \
            --cc="${triple}${API}-clang" \
            --cxx="${triple}${API}-clang++" \
            --ar="llvm-ar" \
            --nm="llvm-nm" \
            --ranlib="llvm-ranlib" \
            --strip="llvm-strip" \
            --extra-cflags="$extra_cflags" \
            --extra-ldflags="$extra_ldflags" \
            --disable-gpl \
            --disable-nonfree \
            --disable-static \
            --enable-shared \
            --enable-small \
            --enable-pic \
            --disable-programs \
            --disable-doc \
            --disable-avdevice \
            --disable-avformat \
            --disable-avfilter \
            --disable-postproc \
            --disable-network \
            --disable-everything \
            --enable-avcodec \
            --enable-avutil \
            --enable-swresample \
            --enable-swscale \
            --enable-decoder=h264,hevc,mpeg2video,vp9,aac,ac3,eac3,mp2,mp3,opus,dca \
            --disable-asm
        make -j"$JOBS"
        make install DESTDIR="$prefix"
    )

    for lib in libavutil.so libswresample.so libswscale.so libavcodec.so; do
        cp -L "$prefix/tve-ffmpeg/lib/$lib" "$out_dir/$lib"
        "llvm-strip" --strip-unneeded "$out_dir/$lib"
    done

    echo "=== Compiling JNI bridge libtve_ffmpeg_dec.so for $abi ==="
    "${triple}${API}-clang" \
        -O2 -fPIC -shared \
        $extra_ldflags \
        -I"$prefix/tve-ffmpeg/include" \
        "TVEngineAndroid/jni/tve_ffmpeg_dec.c" \
        -L"$out_dir" \
        -lavcodec -lswresample -lswscale -lavutil -landroid -llog \
        -Wl,-soname,libtve_ffmpeg_dec.so \
        -o "$out_dir/libtve_ffmpeg_dec.so"
    "llvm-strip" --strip-unneeded "$out_dir/libtve_ffmpeg_dec.so"
    ls -lh "$out_dir"/*.so
}

if [[ $# -gt 0 ]]; then
    for abi in "$@"; do
        build_abi "$abi"
    done
else
    build_abi arm64-v8a
    build_abi armeabi-v7a
fi
echo "FFMPEG_LGPL_BUILD_DONE"
