#!/bin/bash
set -eu
p=Tests/Android/asr
t="$M/bench"
mkdir -p "$t"/{classes,generated}
python3 "$p/instrument.py" "$t" "$@"
sed 's/\.LiveActivity/\.Probe/' Android/AndroidManifest.xml >"$t/AndroidManifest.xml"
aapt2 compile --dir Android/res -o "$t/res.zip"
aapt2 link --rename-manifest-package local.beck.iptv.a8 --java "$t/generated" -o "$t/res.apk" -I "$ANDROID_JAR" --manifest "$t/AndroidManifest.xml" "$t/res.zip"
stdlib="$KOTLIN_HOME/lib/kotlin-stdlib.jar"
tve="$M/next/trace.jar"
source scripts/ort-android.sh
echo "$onnx_sha  $onnx_aar" | shasum -a 256 -c -
unzip -p "$onnx_aar" classes.jar > "$t/ort.jar"
echo 'package local.beck.iptv; final class BuildFlags { static final boolean LOCAL_AI = true; static final boolean STARTUP_SOUND = false; static final String GUIDE_BATCH = ""; }' > "$t/generated/BuildFlags.java"
javac --release 17 -encoding UTF-8 -cp "$ANDROID_JAR:$tve:$stdlib:$t/ort.jar" -d "$t/classes" "$t"/src/local/beck/iptv/*/*.java "$t/generated/"{BuildFlags,local/beck/iptv/R}.java "$t/Probe.java" Tests/Android/CapacityProbe.java
java -cp "$M/out/r8-8.13.17.jar" com.android.tools.r8.D8 --min-api 26 --lib "$ANDROID_JAR" --classpath "$t/ort.jar" --output "$t" "$t"/classes/local/beck/iptv/*.class "$tve" "$stdlib" "$M/next/jna.jar"
