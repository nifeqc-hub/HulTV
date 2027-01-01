#!/bin/bash
# Host only. Supply a matching Rust host library and the cached Android build dependencies.
set -euo pipefail
cd "$(dirname "$0")/../../.."
export PATH="${JAVA_HOME:?}/bin:$PATH"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
sdk=${ANDROID_HOME:?}
android_jar="$sdk/platforms/android-35/android.jar"
aapt="$sdk/build-tools/35.0.0/aapt2"
kotlin=${KOTLIN_HOME:?}
host_jna=${HOST_JNA:?}
host_lib=${TVE_HOST_LIB_DIR:?}
mkdir "$work/classes" "$work/generated"
unzip -p .build/android/jna-5.17.0.aar classes.jar > "$work/jna.jar"
unzip -p .build/android/onnxruntime-android-1.20.0.aar classes.jar > "$work/onnx.jar"
"$aapt" compile --dir Android/res -o "$work/res.zip"
"$aapt" link --static-lib --java "$work/generated" -o "$work/resources.ap_" -I "$android_jar" --manifest Android/AndroidManifest.xml "$work/res.zip"
echo 'package local.beck.iptv; final class BuildFlags { static final boolean STARTUP_SOUND = false; static final boolean LOCAL_AI = false; static final String GUIDE_BATCH = ""; static final String UPDATE_MANIFEST_URL = ""; }' > "$work/generated/BuildFlags.java"
"$kotlin/bin/kotlinc" -jvm-target 17 -cp "$android_jar:$work/jna.jar" Vendor/TVEngine/TVEngineAndroid/kotlin -d "$work/tve.jar"
cp_java="$android_jar:$work/tve.jar:$kotlin/lib/kotlin-stdlib.jar:$work/onnx.jar:$work/jna.jar"
javac -encoding UTF-8 --release 17 -cp "$cp_java" -d "$work/classes" "$work/generated/BuildFlags.java" "$work/generated/local/beck/iptv/R.java" Android/src/local/beck/iptv/*/*.java Android/tests/Probe.java Tests/Android/CapacityProbe.java
# All events are inside the first incident cooldown, even on a slow CI runner.
cat > "$work/SystemClock.java" <<'JAVA'
package android.os;
public class SystemClock { public static long elapsedRealtime() { return 1000L; } }
JAVA
cat > "$work/Process.java" <<'JAVA'
package android.os;
public class Process {
    public static int myPid() { return 123; }
    public static void setThreadPriority(int ignored) {}
}
JAVA
cat > "$work/Build.java" <<'JAVA'
package android.os;
public class Build { public static class VERSION { public static int SDK_INT = 31; } }
JAVA
# Avoid loading Android JNI for the cancellation executor in this host test.
cat > "$work/Core.java" <<'JAVA'
package local.beck.iptv;
import java.util.concurrent.*;
class Core {
    static final ExecutorService ASYNC = Executors.newCachedThreadPool();
}
JAVA
cat > "$work/logcat" <<'SH'
#!/bin/sh
case "$*" in *--pid*) echo 'logcat: unsupported'; exit 1;; esac
echo '12-26 13:25:00.123  1234  88 W MediaPlayer: other-process'
echo '12-26 13:25:00.124   123  89 E MediaPlayer: system-code https://privateHost/privateURL'
SH
chmod +x "$work/logcat"
export PATH="$work:$PATH"
javac --release 17 -cp "$work/classes:$cp_java" -d "$work/classes" "$work/Core.java" Tests/Android/host/RecoveryDownloadTest.java "$work/SystemClock.java" "$work/Process.java" "$work/Build.java"
"$kotlin/bin/kotlinc" -jvm-target 17 -cp "$work/classes:$work/tve.jar:$work/jna.jar:$android_jar" -Xfriend-paths="$work/tve.jar" Tests/Android/host/{PlaybackDiagnosticsTest,VideoRecoveryTest,LiveProtocolsTest}.kt -d "$work/tests"
if command -v ffmpeg >/dev/null; then
    ffmpeg -nostdin -loglevel error -f lavfi -i color=size=320x180:rate=25 -f lavfi -i anullsrc=r=48000:cl=stereo \
        -t 3 -c:v libx264 -preset ultrafast -g 25 -bf 0 -c:a aac -f mpegts "$work/sample.ts"
fi
java -Djna.library.path="$host_lib" -cp "$work/tests:$work/classes:$host_jna:$cp_java" local.beck.iptv.PlaybackDiagnosticsTestKt "$work"
