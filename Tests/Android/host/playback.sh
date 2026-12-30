#!/bin/bash
# macOS host test. JSON_JAR must be an executable org.json implementation, not SDK stubs.
set -euo pipefail
cd "$(dirname "$0")/../../.."
export PATH="${JAVA_HOME:?}/bin:$PATH"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
target=${CARGO_TARGET_DIR:-Core/target}
cargo build --locked --manifest-path Core/Cargo.toml --target-dir "$target"
clang -dynamiclib -I"$JAVA_HOME/include" -I"$JAVA_HOME/include/darwin" Android/bridge.c \
    "$target/debug/libiptv_core.a" -lsqlite3 -framework Security -framework SystemConfiguration \
    -framework CoreFoundation -o "$work/libiptv.dylib"
sdk=${ANDROID_JAR:-${ANDROID_HOME:?}/platforms/android-35/android.jar}
aapt=${AAPT2:-${ANDROID_HOME:?}/build-tools/35.0.0/aapt2}
"$aapt" compile --dir Android/res -o "$work/res.zip"
"$aapt" link --java "$work" -o "$work/resources.ap_" -I "$sdk" --manifest Android/AndroidManifest.xml "$work/res.zip"
classpath="$work:${JSON_JAR:?}:$sdk:${TVE_JAR:-.build/android/tve.jar}:${KOTLIN_HOME:?}/lib/kotlin-stdlib.jar"
cat > "$work/SystemClock.java" <<'JAVA'
package android.os;
public class SystemClock {
    private static long offset;
    public static long elapsedRealtime() { return System.nanoTime() / 1000000 + offset; }
    public static long uptimeMillis() { return elapsedRealtime(); }
    public static void advance(long millis) { offset += millis; }
}
JAVA
# Local fixtures have no subscription recovery timeout. Fail on any delayed work.
cat > "$work/Looper.java" <<'JAVA'
package android.os;
public class Looper {
    public static Looper getMainLooper() { return new Looper(); }
}
JAVA
cat > "$work/Handler.java" <<'JAVA'
package android.os;
public class Handler {
    public Handler(Looper looper) {}
    public void removeCallbacks(Runnable task) {}
    public boolean post(Runnable task) { task.run(); return true; }
    public boolean postDelayed(Runnable task, long delay) { throw new AssertionError("unexpected timer"); }
}
JAVA
javac -encoding UTF-8 --release 17 -d "$work" -classpath "$classpath" Android/src/local/beck/iptv/{bridge/Core,playback/Playback,playback/EngineSession,playback/PlaybackFailure,sources/LiveSources,sources/DownloadSession,guide/GuideRefreshLog}.java \
    "$work/local/beck/iptv/R.java" "$work"/{SystemClock,Looper,Handler}.java Tests/Android/host/{PlaybackTest,GuideTest}.java
java -ea -Djava.library.path="$work" -cp "$classpath" local.beck.iptv.PlaybackTest
java -ea -Djava.library.path="$work" -cp "$classpath" local.beck.iptv.GuideTest "$work"
