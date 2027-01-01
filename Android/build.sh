#!/bin/bash
# Local debug APK. Supports split ABI packaging:
#   Android/build.sh                    -> 64-bit arm64-v8a (full features: local speech/NMT/OCR)
#   Android/build.sh --abi armeabi-v7a  -> 32-bit armeabi-v7a (slim playback-only, no local AI/OCR)
#   Android/build.sh --all-abis         -> builds both split APKs
#   Android/build.sh --with-ffmpeg      -> explicitly include the local decoder set for development
#   Android/build.sh --fast             -> use dev-fast Rust profile for quicker local builds
#   Android/build.sh --publish          -> publish APK & generate HVD1 delta patches after signing
#   HULTV_PROBE_PERF=1 Android/build.sh --probe -> match production ART behavior, without run-as
#   HULTV_VERIFY_TVE_ONLY=1 Android/build.sh --probe -> disable system fallback in the QA probe
# Signing (keeps upgrades installable across clean .build/ directories):
#   HULTV_KEYSTORE=/path/to/release.p12  -> sign with a persistent release/custom keystore
#   HULTV_KEYSTORE_PASS=...              -> keystore password (default: android)
#   HULTV_KEY_ALIAS=...                  -> optional key alias inside keystore
#   HULTV_KEY_PASS=...                   -> optional key password (defaults to keystore pass)
#   Without HULTV_KEYSTORE, persists local debug keystores under ~/.android/ (outside .build/).
set -euo pipefail
cd "$(dirname "$0")/.."

abi="arm64-v8a"
mode=""
all_abis=false
with_ffmpeg=false
fast_build=false
publish_delta=false
while [[ $# -gt 0 ]]; do
    case "$1" in
        --all-abis)
            all_abis=true
            shift
            ;;
        --with-ffmpeg)
            with_ffmpeg=true
            shift
            ;;
        --fast)
            fast_build=true
            shift
            ;;
        --publish)
            publish_delta=true
            shift
            ;;
        --abi)
            abi="${2:?Missing ABI after --abi}"
            shift 2
            ;;
        --probe|--preview)
            mode="$1"
            shift
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

if [[ "$fast_build" == "true" ]]; then
    export HULTV_FAST_BUILD=1
fi

if [[ "$all_abis" == "true" ]]; then
    split_args=()
    if [[ -n "$mode" ]]; then split_args+=("$mode"); fi
    if [[ "$with_ffmpeg" == "true" ]]; then split_args+=(--with-ffmpeg); fi
    if [[ "$fast_build" == "true" ]]; then split_args+=(--fast); fi
    if [[ "$publish_delta" == "true" ]]; then split_args+=(--publish); fi
    bash Android/build.sh --abi arm64-v8a ${split_args[@]+"${split_args[@]}"}
    bash Android/build.sh --abi armeabi-v7a ${split_args[@]+"${split_args[@]}"}
    exit 0
fi

if [[ "${HULTV_VERIFY_TVE_ONLY:-0}" == "1" && "$mode" != "--probe" ]]; then
    echo "HULTV_VERIFY_TVE_ONLY requires --probe." >&2
    exit 1
fi

local_ai=true
if [[ "$abi" == "armeabi-v7a" ]]; then
    local_ai=false
fi

export PATH="${JAVA_HOME:?}/bin:${ANDROID_HOME:?}/build-tools/35.0.0:$PATH"
jar=${ANDROID_JAR:-$ANDROID_HOME/platforms/android-35/android.jar}
out="$PWD/.build/android"
bash Android/core.sh "$abi"
if [[ "$local_ai" == "true" ]]; then
    bash scripts/yamnet.sh
    bash scripts/speech.sh android
    cp .build/speech/android/libspeech.so "$out/lib/$abi/"
    bash scripts/nmt-android.sh
    cp .build/nmt/libnmt.so "$out/lib/$abi/"
fi
tmp=$(mktemp -d "$out/work.XXXXXX")
trap 'rm -r "$tmp"' EXIT
mkdir "$tmp/assets"
python3 scripts/version.py engine-metadata android "$tmp/assets/TVEngineArtifact.json" "$abi"
if [[ "$local_ai" == "true" ]]; then
    cp .build/speech/silero-vad.bin Speech/*-LICENSE.txt Speech/TranslationModels.json Speech/SpeechModels.json Android/speech/*.txt "$tmp/assets/"
    cp .build/speech/yamnet.onnx Speech/Models/{yamnet-LICENSE.txt,gtcrn.bin} "$tmp/assets/"
    cp Speech/DeepFilter/{DeepFilterNet-LICENSE,DeepFilterNet-ThirdPartyNotices}.txt "$tmp/assets/"
    mkdir -p "$tmp/assets/Diagnostics"
    cp Speech/Diagnostics/{Attribution.txt,Samples.json,*.wav} "$tmp/assets/Diagnostics/"
fi
cp Licenses/THIRD-PARTY-NOTICES.txt "$tmp/assets/"
cp -R Licenses/NoticeGuides "$tmp/assets/"
art=Apple/Assets.xcassets
cp "$art/StartupSound.dataset/PowerOn.wav" "$art/RetroSignal.imageset/RetroSignal.png" "$tmp/assets/"
cp "$art/Retro.brandassets/Retro1280.imagestack/Background.imagestacklayer/Content.imageset/Background@1x.png" "$tmp/assets/RetroRoom.png"
mkdir "$tmp/classes" "$tmp/generated"
# Opt in for device previews. A saved preference always takes precedence.
sound=false
if [[ "$mode" == "--preview" ]]; then sound=true; fi
if [[ "$mode" == "--preview" && -z ${CI:-} && -z ${CI_WORKFLOW:-} ]]; then
    python3 - "$tmp/assets/ProgrammeArt" <<'PY'
from pathlib import Path
import runpy
import sys

runpy.run_path("Apple/package-programme-art.py")["stage"](
    Path("Rules"), Path(sys.argv[1]), preview=True)
PY
fi
batch=""
if [[ "$mode" == "--preview" && ${IPTV_GUIDE_BATCH_SHA256:-} =~ ^[0-9a-f]{64}$ ]]; then batch=$IPTV_GUIDE_BATCH_SHA256; fi
update_manifest_url=""
if [[ -z "${CI:-}" && -z "${GITHUB_ACTIONS:-}" && "${HULTV_RELEASE_UPDATE:-0}" != "1" ]]; then
    if [[ -n "${HULTV_LAN_DELTA_URL:-}" ]]; then
        update_manifest_url="$HULTV_LAN_DELTA_URL"
    else
        lan_ip=$(python3 -c 'import socket
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.connect(("192.168.1.1", 80))
    ip = s.getsockname()[0]
    print("" if ip.startswith("127.") else ip)
except OSError:
    print("")' 2>/dev/null || true)
        if [[ -n "$lan_ip" ]]; then
            update_manifest_url="http://${lan_ip}:${HULTV_DELTA_PORT:-8787}/${abi}/update-manifest.json"
        fi
    fi
fi
echo "package local.beck.iptv; final class BuildFlags { static final boolean STARTUP_SOUND = $sound; static final boolean LOCAL_AI = $local_ai; static final String GUIDE_BATCH = \"$batch\"; static final String UPDATE_MANIFEST_URL = \"$update_manifest_url\"; }" > "$tmp/generated/BuildFlags.java"
src=("$tmp/generated/BuildFlags.java" Android/src/local/beck/iptv/*/*.java "$tmp/generated/local/beck/iptv/R.java")
name=HulTV
if [[ "$mode" == "--probe" ]]; then
    name=HulTV-Probe
    if [[ "${HULTV_VERIFY_TVE_ONLY:-0}" == "1" ]]; then
        name=HulTV-Probe-TVEngineOnly
    fi
    src+=(Android/tests/Probe.java Tests/Android/CapacityProbe.java)
    if [[ "${HULTV_PROBE_PERF:-0}" == "1" ]]; then
        name="$name-Perf"
        sed 's/\.LiveActivity/local.beck.iptv.Probe/' Android/AndroidManifest.xml > "$tmp/AndroidManifest.xml"
    else
        sed 's/\.LiveActivity/local.beck.iptv.Probe/;s/<application /<application android:debuggable="true" /' Android/AndroidManifest.xml > "$tmp/AndroidManifest.xml"
    fi
else
    sed 's/android:name="\.LiveActivity"/android:name="local.beck.iptv.LiveActivity"/' Android/AndroidManifest.xml > "$tmp/AndroidManifest.xml"
fi
aapt2_extra=()
if [[ "$abi" == "armeabi-v7a" ]]; then
    sed 's/android:authorities="local.beck.iptv.update.apk"/android:authorities="local.beck.iptv.v7a.update.apk"/' \
        "$tmp/AndroidManifest.xml" > "$tmp/AndroidManifest-v7a.xml"
    mv "$tmp/AndroidManifest-v7a.xml" "$tmp/AndroidManifest.xml"
    aapt2_extra+=(--rename-manifest-package local.beck.iptv.v7a)
fi
source Android/tve.sh "$mode"
source scripts/ort-android.sh
fetch_artifact "$onnx_aar" "$onnx_sha" "$onnx_url"
ort_cache="$out/cache/ort-$onnx_version-$abi"
mkdir -p "$ort_cache"
if [[ ! -f "$ort_cache/onnxruntime.jar" ]]; then
    unzip -p "$onnx_aar" classes.jar > "$ort_cache/onnxruntime.jar"
fi
cp "$ort_cache/onnxruntime.jar" "$tmp/onnxruntime.jar"
if [[ "$local_ai" == "true" ]]; then
    mkdir -p "$tmp/lib/$abi"
    for library in libonnxruntime.so libonnxruntime4j_jni.so; do
        if [[ ! -f "$ort_cache/$library" ]]; then
            unzip -p "$onnx_aar" "jni/$abi/$library" > "$ort_cache/$library"
        fi
        cp "$ort_cache/$library" "$tmp/lib/$abi/$library"
    done
    onnx_source="https://raw.githubusercontent.com/microsoft/onnxruntime/v$onnx_version"
    fetch_artifact "$out/ONNX-Runtime-$onnx_version-LICENSE.txt" 2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c "$onnx_source/LICENSE"
    fetch_artifact "$out/ONNX-Runtime-$onnx_version-ThirdPartyNotices.txt" cf7342f7ba482ef715ae58f5f497a8d3564fa255164175aea324cd293c5701a0 "$onnx_source/ThirdPartyNotices.txt"
    cp "$out/ONNX-Runtime-$onnx_version-"*.txt "$tmp/assets/"
fi
ffmpeg_dir="Vendor/TVEngine/TVEngineAndroid/jniLibs/$abi"
ffmpeg_notice="Vendor/TVEngine/TVEngineAndroid/FFmpeg-LGPL-2.1-LICENSE.txt"
ffmpeg_libs=(libavutil.so libswresample.so libswscale.so libavcodec.so libtve_ffmpeg_dec.so)
if [[ "$with_ffmpeg" == "true" ]]; then
    for library in "${ffmpeg_libs[@]}"; do
        if [[ ! -s "$ffmpeg_dir/$library" ]]; then
            echo "Incomplete FFmpeg decoder set for $abi: missing $library" >&2
            exit 1
        fi
    done
    cp "$ffmpeg_notice" "$tmp/assets/"
fi
res_key=$(find Android/res -type f -print | LC_ALL=C sort | while read -r f; do shasum -a 256 "$f"; done | shasum -a 256 | awk '{print $1}')
res_cache="$out/cache/res-$res_key.zip"
mkdir -p "$out/cache"
if [[ ! -f "$res_cache" ]]; then
    aapt2 compile --dir Android/res -o "$tmp/res.zip"
    mv "$tmp/res.zip" "$res_cache"
fi
find "$tmp/assets" -type f -exec touch -t 202001010000 {} +
aapt2 link -A "$tmp/assets" -0 bin -0 wav -0 onnx ${aapt2_extra[@]+"${aapt2_extra[@]}"} --java "$tmp/generated" -o "$tmp/app.apk" -I "$jar" --manifest "$tmp/AndroidManifest.xml" "$res_cache"
javac -encoding UTF-8 --release 17 -cp "$jar:$tve:$stdlib:$tmp/onnxruntime.jar" -d "$tmp/classes" "${src[@]}"
desugar_version=2.1.4
desugar_lib="$out/desugar_jdk_libs-$desugar_version.jar"
desugar_cfg="$out/desugar_jdk_libs_configuration-$desugar_version.jar"
fetch_artifact "$desugar_lib" d7604feeef3a771d5d616b68fcc2c42f516243311ea286cfd41e1962829a6d28 "https://dl.google.com/dl/android/maven2/com/android/tools/desugar_jdk_libs/$desugar_version/desugar_jdk_libs-$desugar_version.jar"
fetch_artifact "$desugar_cfg" 5d770c1ba225c2cdf09086bf662954ae765ee481f901b02cd7b1dc3c8077c3f4 "https://dl.google.com/dl/android/maven2/com/android/tools/desugar_jdk_libs_configuration/$desugar_version/desugar_jdk_libs_configuration-$desugar_version.jar"
unzip -p "$desugar_cfg" META-INF/desugar/d8/desugar.json > "$tmp/desugar.json"
mkdir -p "$tmp/dex-app" "$tmp/dex-lib"
if [[ "$local_ai" == "true" ]]; then
    deps_jars=("$tve" "$stdlib" "$tmp/jna.jar" "$tmp/onnxruntime.jar")
    app_cp=(--classpath "$tve" --classpath "$stdlib" --classpath "$tmp/jna.jar" --classpath "$tmp/onnxruntime.jar")
else
    deps_jars=("$tve" "$stdlib" "$tmp/jna.jar")
    app_cp=(--classpath "$tve" --classpath "$stdlib" --classpath "$tmp/jna.jar" --classpath "$tmp/onnxruntime.jar")
fi
deps_key=$(shasum -a 256 "${deps_jars[@]}" "$tmp/desugar.json" | shasum -a 256 | awk '{print $1}')
deps_cache="$out/pre-dex/deps-$deps_key"
if [[ ! -f "$deps_cache/.done" ]]; then
    rm -rf "$deps_cache"
    mkdir -p "$deps_cache/dex"
    java -cp "$r8" com.android.tools.r8.D8 --min-api 21 --lib "$jar" \
        --desugared-lib "$tmp/desugar.json" --desugared-lib-pg-conf-output "$deps_cache/keep.txt" \
        --output "$deps_cache/dex" "${deps_jars[@]}"
    touch "$deps_cache/.done"
fi
java -cp "$r8" com.android.tools.r8.D8 --min-api 21 --lib "$jar" "${app_cp[@]}" \
    --desugared-lib "$tmp/desugar.json" --desugared-lib-pg-conf-output "$tmp/app-keep.txt" \
    --output "$tmp/dex-app" "$tmp"/classes/local/beck/iptv/*.class
cat "$deps_cache/keep.txt" "$tmp/app-keep.txt" > "$tmp/desugar-keep.txt"
l8_key=$(shasum -a 256 "$tmp/desugar-keep.txt" "$desugar_lib" "$desugar_cfg" | shasum -a 256 | awk '{print $1}')
l8_cache="$out/pre-dex/l8-$l8_key"
if [[ ! -f "$l8_cache/.done" ]]; then
    rm -rf "$l8_cache"
    mkdir -p "$l8_cache/dex"
    java -cp "$r8" com.android.tools.r8.L8 --release --min-api 21 --lib "$jar" \
        --desugared-lib "$tmp/desugar.json" --pg-conf "$tmp/desugar-keep.txt" \
        --output "$l8_cache/dex" "$desugar_lib" "$desugar_cfg"
    touch "$l8_cache/.done"
fi
bash scripts/prune-build-cache.sh "$out/pre-dex" "deps-" 2
bash scripts/prune-build-cache.sh "$out/pre-dex" "l8-" 2
dex_idx=1
for dex in "$tmp/dex-app"/classes*.dex "$deps_cache/dex"/classes*.dex "$l8_cache/dex"/classes*.dex; do
    [[ -f "$dex" ]] || continue
    if [[ $dex_idx -eq 1 ]]; then
        cp "$dex" "$tmp/classes.dex"
    else
        cp "$dex" "$tmp/classes${dex_idx}.dex"
    fi
    dex_idx=$((dex_idx + 1))
done
# Normalize timestamps and strip extra ZIP attributes so unchanged .so/dex
# entries keep byte-identical ZIP local headers for HVD1 delta COPY reuse.
touch -t 202001010000 "$tmp"/classes*.dex
(cd "$tmp" && zip -q -X app.apk classes*.dex)
mkdir -p "$tmp/stage-lib/lib/$abi"
if [[ "$local_ai" == "true" ]]; then
    cp "$tmp/lib/$abi"/*.so "$tmp/stage-lib/lib/$abi/"
    for library in libspeech libnmt libiptv libjnidispatch libtve_owned_core; do
        cp "$out/lib/$abi/$library.so" "$tmp/stage-lib/lib/$abi/"
    done
else
    for library in libiptv libjnidispatch libtve_owned_core; do
        cp "$out/lib/$abi/$library.so" "$tmp/stage-lib/lib/$abi/"
    done
fi
if [[ "$with_ffmpeg" == "true" ]]; then
    for library in "${ffmpeg_libs[@]}"; do
        cp "$ffmpeg_dir/$library" "$tmp/stage-lib/lib/$abi/"
    done
fi
touch -t 202001010000 "$tmp/stage-lib/lib/$abi"/*.so
(cd "$tmp/stage-lib" && find "lib/$abi" -name '*.so' -print | LC_ALL=C sort | zip -q -X -0 -@ "$tmp/app.apk")
zipalign -f -P 16 4 "$tmp/app.apk" "$tmp/aligned.apk"
ks_dir="${HULTV_KEYSTORE_DIR:-$HOME/.android}"
mkdir -p "$ks_dir"
ks_pass="${HULTV_KEYSTORE_PASS:-android}"
ks_alias="${HULTV_KEY_ALIAS:-}"
key_pass="${HULTV_KEY_PASS:-}"
if [[ -n "${HULTV_KEYSTORE:-}" ]]; then
    keystore="$HULTV_KEYSTORE"
    if [[ ! -f "$keystore" ]]; then
        echo "HULTV_KEYSTORE not found: $keystore" >&2
        exit 1
    fi
elif [[ "$abi" == "armeabi-v7a" ]]; then
    keystore="$ks_dir/hultv-debug-armeabi-v7a.p12"
    if [[ ! -f "$keystore" && -f "$out/debug-armeabi-v7a.p12" ]]; then
        cp "$out/debug-armeabi-v7a.p12" "$keystore"
    fi
    if [[ ! -f "$keystore" ]]; then
        keytool -genkeypair -keystore "$keystore" -alias debug32 -storepass android -keyalg RSA -validity 3650 -dname "CN=HulTV 32-bit Local Debug"
    fi
else
    keystore="$ks_dir/hultv-debug.p12"
    if [[ ! -f "$keystore" && -f "$out/debug.p12" ]]; then
        cp "$out/debug.p12" "$keystore"
    fi
    if [[ ! -f "$keystore" ]]; then
        keytool -genkeypair -keystore "$keystore" -alias debug -storepass android -keyalg RSA -validity 3650 -dname "CN=HulTV Local Debug"
    fi
fi
target_apk="$out/$name-$abi.apk"
sign_args=(--ks "$keystore" --ks-pass "pass:$ks_pass")
if [[ -n "$ks_alias" ]]; then
    sign_args+=(--ks-key-alias "$ks_alias")
fi
if [[ -n "$key_pass" ]]; then
    sign_args+=(--key-pass "pass:$key_pass")
fi
apksigner sign "${sign_args[@]}" --out "$target_apk" "$tmp/aligned.apk"
apksigner verify "$target_apk"
if [[ "$abi" == "arm64-v8a" ]]; then
    ln -f "$target_apk" "$out/$name.apk"
fi
if [[ "$publish_delta" == "true" && "$mode" == "" ]]; then
    python3 scripts/android-delta-serve.py publish "$target_apk" --abi "$abi"
fi
echo "$target_apk"
