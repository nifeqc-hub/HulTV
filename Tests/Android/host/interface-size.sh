#!/bin/bash
# Host-only Robolectric test for the slim Android TV UI. No DEX, app signing or device.
# Supply ROBOLECTRIC_CP (4.14.1 + JUnit 4.13.2 and dependencies, including
# classes.jar from AndroidX monitor and espresso-idling-resource). Optionally
# point ROBOLECTRIC_SDK_DIR at cached SDK 31 / 35 android-all-instrumented jars.
set -euo pipefail
cd "$(dirname "$0")/../../.."
export PATH="${JAVA_HOME:?}/bin:${ANDROID_HOME:?}/build-tools/35.0.0:${KOTLIN_HOME:?}/bin:$PATH"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
sdk="$ANDROID_HOME/platforms/android-35/android.jar"
mkdir -p "$work/gen" "$work/classes/com/android/tools"
if [[ -z ${ONNX_JAR:-} ]]; then
    ONNX_JAR="$work/onnx.jar"
    unzip -p .build/android/onnxruntime-android-1.20.0.aar classes.jar > "$ONNX_JAR"
fi
if [[ -z ${TVE_JAR:-} ]]; then
    TVE_JAR="$work/tve.jar"
    if [[ -z ${HOST_JNA:-} ]]; then
        HOST_JNA="$work/jna.jar"
        unzip -p .build/android/jna-5.17.0.aar classes.jar > "$HOST_JNA"
    fi
    kotlinc -jvm-target 17 -cp "$sdk:$HOST_JNA" Vendor/TVEngine/TVEngineAndroid/kotlin -d "$TVE_JAR"
fi
aapt2 compile --dir Android/res -o "$work/res.zip"
aapt2 link --java "$work/gen" -o "$work/resources.ap_" -I "$sdk" --manifest Android/AndroidManifest.xml "$work/res.zip"
cat > "$work/classes/com/android/tools/test_config.properties" <<CONFIG
android_merged_manifest=$PWD/Android/AndroidManifest.xml
android_resource_apk=$work/resources.ap_
android_custom_package=local.beck.iptv
CONFIG
echo 'package local.beck.iptv; final class BuildFlags { static final boolean STARTUP_SOUND=false, LOCAL_AI=false; static final String GUIDE_BATCH=""; }' > "$work/gen/BuildFlags.java"
classpath="$work/classes:$TVE_JAR:$ONNX_JAR:$KOTLIN_HOME/lib/kotlin-stdlib.jar:${ROBOLECTRIC_CP:?}:$sdk"
javac -encoding UTF-8 --release 17 -cp "$classpath" -d "$work/classes" \
    "$work/gen/BuildFlags.java" "$work/gen/local/beck/iptv/R.java" Android/src/local/beck/iptv/*/*.java \
    Tests/Android/host/InterfaceSizeTest.java
options=(-XX:TieredStopAtLevel=1 -XX:ActiveProcessorCount=3 -Xmx2400m "-Djava.io.tmpdir=$work")
if [[ -n ${ROBOLECTRIC_SDK_DIR:-} ]]; then
    options+=(-Drobolectric.offline=true "-Drobolectric.dependency.dir=$ROBOLECTRIC_SDK_DIR")
fi
java "${options[@]}" -cp "$classpath" org.junit.runner.JUnitCore local.beck.iptv.InterfaceSizeTest
