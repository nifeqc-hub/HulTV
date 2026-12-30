#!/bin/bash
# Called by build.sh. Keep generated classes and JNA outside the source tree.
set -euo pipefail
kit=Vendor/TVEngine/TVEngineAndroid
if [[ -z ${KOTLIN_HOME:-} ]]; then
    KOTLIN_HOME=$(cd "$(dirname "$(command -v kotlinc)")/.." && pwd)
fi
kotlin_home=$KOTLIN_HOME
stdlib="$kotlin_home/lib/kotlin-stdlib.jar"
fetch_artifact() {
    local path=$1 digest=$2 url=$3
    local stamp="$path.sha256"
    if [[ -f "$path" && -f "$stamp" && "$(cat "$stamp")" == "$digest" ]]; then
        return 0
    fi
    if [[ ! -f "$path" ]]; then
        curl -fsSL "$url" -o "$tmp/download"
        echo "$digest  $tmp/download" | shasum -a 256 -c - >/dev/null
        mv "$tmp/download" "$path"
    else
        echo "$digest  $path" | shasum -a 256 -c - >/dev/null
    fi
    echo "$digest" > "$stamp"
}
# Build-tools 35's bundled D8 cannot rewrite the TVE Kotlin metadata.
r8="$out/r8-8.13.17.jar"
fetch_artifact "$r8" d31fd0dc751d48740009cdd9a485126acb1d0d14c59b9f05579479940f4adf74 https://dl.google.com/dl/android/maven2/com/android/tools/r8/8.13.17/r8-8.13.17.jar
aar="$out/jna-5.17.0.aar"
fetch_artifact "$aar" 4dbeffffa665d97ad5aa7eee297531d3c841a86716ab7f774fd6956422b3cf38 https://repo.maven.apache.org/maven2/net/java/dev/jna/jna/5.17.0/jna-5.17.0.aar
abi="${abi:-arm64-v8a}"
mkdir -p "$out/lib/$abi" "$out/cache/jna-$abi"
if [[ ! -f "$out/cache/jna-$abi/jna.jar" || ! -f "$out/lib/$abi/libjnidispatch.so" ]]; then
    unzip -p "$aar" classes.jar > "$out/cache/jna-$abi/jna.jar"
    unzip -p "$aar" "jni/$abi/libjnidispatch.so" > "$out/lib/$abi/libjnidispatch.so"
fi
cp "$out/cache/jna-$abi/jna.jar" "$tmp/jna.jar"
if [[ ! -f "$out/lib/$abi/libtve_owned_core.so" ]] || ! cmp -s "$kit/jniLibs/$abi/libtve_owned_core.so" "$out/lib/$abi/libtve_owned_core.so"; then
    cp "$kit/jniLibs/$abi/libtve_owned_core.so" "$out/lib/$abi/"
fi
# Optional simulator diagnostics. Never patch the vendor checkout or populate
# the normal Kotlin cache with instrumented classes.
if [[ ${1:-} == --probe && ${IPTV_TRACE_AUDIO:-0} == 1 ]]; then
    cp -R "$kit/kotlin" "$tmp/trace-src"
    patch -s -f -F 0 -d "$tmp/trace-src" -p1 < Android/tests/audio-trace.patch
    tve="$tmp/trace.jar"
    "$kotlin_home/bin/kotlinc" -jvm-target 17 -cp "$jar:$tmp/jna.jar" "$tmp/trace-src" -d "$tve"
    return
fi
tve="$out/tve.jar"
key=$( (find "$kit/kotlin" -name '*.kt' -print | LC_ALL=C sort | while read -r file; do shasum -a 256 "$file"; done
    shasum -a 256 "$jar" "$stdlib" "$tmp/jna.jar" Android/tve.sh) | shasum -a 256)
if [[ ! -f "$tve" || ! -f "$tve.key" || $(cat "$tve.key") != "$key" ]]; then
    "$kotlin_home/bin/kotlinc" -jvm-target 17 -cp "$jar:$tmp/jna.jar" "$kit/kotlin" -d "$tmp/tve.jar"
    mv "$tmp/tve.jar" "$tve"
    echo "$key" > "$tve.key"
fi
