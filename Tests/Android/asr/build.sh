#!/bin/bash
# Requires a current Android probe build and an empty private A8 work directory.
set -euo pipefail
cd "$(dirname "$0")/../../.."
p=Tests/Android/asr
: "${M:?Set M to a fresh absolute work directory}" "${ANDROID_HOME:?}" "${ANDROID_NDK_HOME:?}" "${JAVA_HOME:?}"
[[ "$M" = /* && ! -e "$M/bench" && ! -e "$M/next" && ! -e "$M/out" ]]
export ANDROID_JAR=${ANDROID_JAR:-"$ANDROID_HOME/platforms/android-35/android.jar"}
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/build-tools/35.0.0:$PATH"
export KOTLIN_HOME=${KOTLIN_HOME:-$(cd "$(dirname "$(command -v kotlinc)")/.." && pwd)}
case $(uname -s) in
    Darwin) host=darwin-x86_64 ;;
    Linux) host=linux-x86_64 ;;
    *) exit 2 ;;
esac
export bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin"
engines=(whisper zip moon)
if [[ $# == 1 && $1 == --whisper-only ]]; then
    engines=(whisper)
else
    for option in "$@"; do
        if [[ $option == --zip-only ]]; then engines=(zip); fi
    done
fi
mkdir -p "$M/next"
ln -s "$PWD/.build/android" "$M/out"
if [[ -n ${ASR_CORE_APK:-} ]]; then
    # Use a pinned test core without changing the Android build output.
    : "${ASR_CORE_SHA256:?Set the expected libiptv.so hash for this comparison}"
    unzip -p "$ASR_CORE_APK" lib/arm64-v8a/libiptv.so > "$M/next/libiptv.so"
    echo "$ASR_CORE_SHA256  $M/next/libiptv.so" | shasum -a 256 -c -
fi
if [[ ${#engines[@]} != 1 || ${engines[0]} != whisper ]]; then
    python3 "$p/stage.py" "$M" "$@"
fi
cp -R Vendor/TVEngine/TVEngineAndroid/kotlin "$M/next/src"
patch -s -f -F 0 -d "$M/next/src" -p1 <Android/tests/audio-trace.patch
python3 - "$M/next/src/tve/engine/android/TVEAndroidPlaybackRenderer.kt" <<'PY'
from pathlib import Path
import sys
p=Path(sys.argv[1])
text=p.read_text()
line='if (muted.get()) track.setVolume(0f)'
if line not in text:
    raise ValueError('Check test-only mute path')
p.write_text(text.replace(line,'track.setVolume(0f)'))
PY
unzip -p "$M/out/jna-5.17.0.aar" classes.jar > "$M/next/jna.jar"
"$KOTLIN_HOME/bin/kotlinc" -jvm-target 17 -cp "$ANDROID_JAR:$M/next/jna.jar" "$M/next/src" -d "$M/next/trace.jar"
bash "$p/native.sh" "${engines[@]}"
if [[ ${A8_WARM:-0} == 1 ]]; then
    bash "$p/dex.sh" --warm
else
    bash "$p/dex.sh"
fi
bash "$p/pack.sh" "${engines[@]}"
if [[ ${engines[0]} == zip ]]; then
    printf '%s\n' "${A9_VARIANT:-base}" >"$M/variant.txt"
fi
