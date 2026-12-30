"""Exercise the Android ASR queue and load handoff with blocked host decoders."""
import os
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
src = (root / 'Android/src/local/beck/iptv/playback/SpeechCaptions.java').read_text()
homes = sorted((Path.home() / 'Library/Developer/TVLCore/toolchains').glob('jdk-*/Contents/Home'))
home = os.environ.get('JAVA_HOME') or (homes[-1] if homes else None)


def java_tool(name):
    return Path(home) / 'bin' / name if home else name


def part(start, end):
    pos = src.index(start)
    return src[pos:src.index(end, pos)]


methods = (part('    private static final Executor AUDIO', '    private final Handler main')
           + part('    private boolean draining,', '    private long sequence,')
           + part('    private synchronized void submit(', '    private void transcribeExternal(')
           + src[src.rindex('    void stop()'):src.rindex('}')])
methods = (methods.replace('System.loadLibrary("speech");', '')
           .replace('android.os.SystemClock.elapsedRealtime()', '(System.nanoTime()/1000000L)')
           .replace('android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND);', '')
           .replace('local.beck.iptv.BuildFlags.LOCAL_AI', 'true')
           .replace('org.json.JSONException', 'RuntimeException'))

probe = r'''
import java.util.*;
import java.util.concurrent.*;
import java.util.function.*;
import java.nio.charset.StandardCharsets;
class Probe {
    static void await(CountDownLatch latch) throws Exception {
        if (!latch.await(5, TimeUnit.SECONDS)) throw new AssertionError("blocked worker");
    }
    static void flush(Executor executor) throws Exception {
        var done = new CountDownLatch(1);
        executor.execute(done::countDown);
        await(done);
    }
    static void audioThread() { assert Thread.currentThread().getName().equals("iptv-speech"); }
    static void logWarn(String msg) {}
    static void logInfo(String msg) {}

    class Decoder {
        boolean preparing, fail, ready;
        int closes;
        final CountDownLatch entered = new CountDownLatch(1), resume = new CountDownLatch(1);
        void prepare() throws Exception {
            assert Thread.currentThread().getName().equals("iptv-asr-load");
            preparing = true;
            entered.countDown();
            await(resume);
            preparing = false;
            if (fail) throw new java.io.IOException();
            ready = true;
        }
        void cancel() {}
        void close() { audioThread(); closes++; assert !preparing && closes == 1; }
    }
    final Decoder model = new Decoder(), ggufAsr, onnxAsr, remoteAsr = null;
    Probe(boolean gguf) {
        ggufAsr = gguf ? model : null;
        onnxAsr = gguf ? null : model;
        usingExternal = true;
    }
    void start() throws Exception { AUDIO.execute(this::prepareExternal); await(model.entered); }
    void resume() throws Exception { model.resume.countDown(); flush(LOCAL_LOAD); flush(AUDIO); }
    final List<Long> out = new ArrayList<>();
    final ArrayDeque<TVEAudioPcmFrame> pending = new ArrayDeque<>();
    final ArrayDeque<Integer> costs = new ArrayDeque<>();
    final ArrayDeque<long[]> arrivals = new ArrayDeque<>();
    long costGeneration, lastEvictLogMs, lastHeartbeatMs, recognizedPts;
    long acceptedThrough = -1, audioStart = -1, audioEnd = -1, previewOrigin = -1;
    int discarded, packets, bytes, decoded, results, appliedPrerollMs, prerollMs;
    boolean previewEnabled = true, readablePreview;
    volatile boolean stopped;
    String[] decision = new String[1];
    String detectedLanguage, language = "en";
    UnaryOperator<String> convert;
    Object context, assets;
    Executor worker = Runnable::run;
    Consumer<Boolean> invalid = value -> { invalidated = true; };
    Consumer<JSONObject> translationOffer = value -> {};
    boolean invalidated, failFrontend, noFallback, failInference;
    record TVEAudioPcmFrame(long getRenderPtsUs) {
        long getDurationUs() { return 100000; }
        long getSessionId() { return 1; }
        long getSourceRevision() { return 1; }
        byte[] getPcm() { return new byte[16]; }
        int getSampleRate() { return 16000; }
        int getChannels() { return 1; }
        int getFrameCount() { return 1600; }
        int getEncoding() { return 2; }
    }
    static class AudioFormat { static int ENCODING_PCM_FLOAT=4, ENCODING_PCM_16BIT=2; }
    static class ChineseScript { static UnaryOperator<String> convert(Object... x) { return s -> s; } }
    static class SpeechModelStore {
        static class Tier {
            int preset;
            boolean installed(Object ctx) { return true; }
            java.io.File file(Object ctx) { return new java.io.File("test"); }
        }
        static Tier active(Object ctx) { return new Tier(); }
    }
    static class AppLogStore { static void record(String a, String b) {} }
    static class JSONObject {
        long optLong(String key) { return 1; }
        String optString(String key) { return ""; }
        void put(Object... x) {}
    }
    JSONObject key = new JSONObject();
    JSONObject fields(Object... x) {
        for (int i = 0; i < x.length; i += 2) if (x[i].equals("id")) out.add((Long)x[i+1]);
        return key;
    }
    JSONObject request(JSONObject input) { return null; }
    Probe main = this, engine = this;
    void post(Runnable r) { r.run(); }
    void removeCallbacks(Object r) {}
    // No player or startup gate in the blocked decoder harness.
    void scheduleStartup(long packetEndUs) {}
    void captionReady(long onsetUs) {}
    void releaseStartup() {}
    void setOnAudioPcmFrame(Object r) {}
    void setOnPreviewAudioPcmFrame(Object r) {}
    record TVERenderClockSnapshot(boolean isPlaying, long getRenderTimeUs) {}
    TVERenderClockSnapshot currentRenderClock() { return new TVERenderClockSnapshot(false,0); }
    boolean matches(Object clock) { return true; }
    void refresh() {}
    String detected(long h) { return "en"; }
    int modelLanguage(String lang) { return 1; }
    long frontend(int lang, boolean preview) { audioThread(); return failFrontend ? 0 : 10; }
    void attachAudioAssets(Object... args) {}
    java.io.File ensureVadModel(Object ctx) { return null; }
    void loadVadFile(Object... args) {}
    boolean loadFile(Object... args) { audioThread(); return !noFallback; }
    void setExternal(long h, boolean enabled) { audioThread(); }
    void setPreviewClock(long h, long t) {}
    void setPreroll(long h, int t) {}
    void translationCost(Object... x) {}
    boolean prepareModel(Object f) { throw new AssertionError(); }
    void cancel(long h) {}
    void close(long h) { audioThread(); }

    long current, extra;
    int retries, pushes;
    byte[] result(long[] span, long pts) {
        span[0]=pts; span[1]=pts+100000; span[3]=1;
        return new byte[]{65};
    }
    byte[] push(long h, byte[] pcm, int count, int rate, int ch, boolean f, long pts,
                long backlog, long[] span, String[] decision) {
        audioThread();
        pushes++;
        current=pts;
        return result(span, pts);
    }
    void transcribeExternal(long[] span) {
        audioThread();
        assert model.ready && !model.preparing && model.closes == 0 && current == span[0];
        if (failInference) fallbackToWhisper();
        else out.add(current);
    }
    byte[] retryPrepared(long h, long[] span) {
        audioThread();
        retries++; assert !usingExternal && retries == 1;
        if (current == 0) return null;
        extra=current+10;
        return result(span,current);
    }
    byte[] popReady(long h, long[] span) {
        if (extra == 0) return null;
        long next=extra; extra=0;
        return result(span,next);
    }
    void send(int i) { submit(new TVEAudioPcmFrame(i*100000L)); }
''' + methods + r'''
    public static void main(String[] args) throws Exception {
        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> { error.printStackTrace(); System.exit(1); });
        for (boolean gguf : new boolean[]{true,false}) {
            Probe a = new Probe(gguf);
            a.start(); a.send(1); a.send(2); flush(AUDIO);
            assert a.pushes == 1 && a.out.isEmpty() && a.pending.size() == 1;
            a.resume(); a.send(3); flush(AUDIO);
            assert a.out.equals(List.of(100000L,200000L,300000L)) : a.out;
            a.stop(); flush(AUDIO); assert a.model.closes == 1;

            Probe b = new Probe(gguf);
            b.model.fail = true; b.start(); b.send(1); flush(AUDIO); b.resume();
            assert b.out.equals(List.of(100000L,100010L)) && b.retries == 1 && !b.draining;
            b.send(2); flush(AUDIO); assert b.out.equals(List.of(100000L,100010L,200000L));
            b.stop(); flush(AUDIO); assert b.model.closes == 1;

            Probe c = new Probe(gguf);
            c.start(); c.send(1); flush(AUDIO);
            for (int i=2; i<=202; i++) c.send(i);
            assert c.pending.size()==120 && c.discarded==81;
            c.stop(); flush(AUDIO);
            assert c.model.closes==0 && c.handle==0;
            c.resume(); assert c.model.closes==1 && c.out.isEmpty() && c.pending.isEmpty();

            Probe d = new Probe(gguf);
            d.start(); d.resume(); d.failInference=true; d.send(1); flush(AUDIO);
            assert d.out.equals(List.of(100000L,100010L)) && d.retries==1;
            d.stop(); flush(AUDIO);

            Probe e = new Probe(gguf);
            e.failFrontend=true; e.start(); e.send(1); flush(AUDIO);
            assert e.invalidated && e.model.closes==0 && e.pushes==0;
            e.resume(); e.stop(); flush(AUDIO); assert e.model.closes==1 && e.out.isEmpty();

            Probe f = new Probe(gguf);
            f.noFallback=true; f.model.fail=true; f.start(); f.send(1); f.send(2); flush(AUDIO);
            f.resume(); assert f.invalidated && f.pushes==1 && f.out.isEmpty();
            f.stop(); flush(AUDIO);

            Probe old = new Probe(gguf), skipped = new Probe(!gguf), next = new Probe(!gguf);
            old.start(); old.send(1); flush(AUDIO); old.stop();
            AUDIO.execute(skipped::prepareExternal); flush(AUDIO); skipped.stop();
            AUDIO.execute(next::prepareExternal); next.send(1); flush(AUDIO);
            assert next.pushes == 1 && next.out.isEmpty();
            old.model.resume.countDown(); await(next.model.entered); next.resume();
            assert old.out.isEmpty() && old.model.closes==1 && skipped.model.closes==1;
            assert skipped.model.entered.getCount()==1 && next.out.equals(List.of(100000L));
            next.stop(); flush(AUDIO);
        }
        System.out.println("GGUF and ONNX host handoff cases passed");
        System.exit(0);
    }
}
'''
with tempfile.TemporaryDirectory() as folder:
    path = Path(folder) / 'Probe.java'
    path.write_text(probe)
    subprocess.run([java_tool('javac'), '--release', '17', path], check=True)
    subprocess.run([java_tool('java'), '-ea', '-cp', folder, 'Probe'], timeout=20, check=True)
