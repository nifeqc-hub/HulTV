package local.beck.iptv;

import android.content.res.AssetManager;
import android.content.SharedPreferences;
import android.media.AudioFormat;
import android.os.Handler;
import android.os.Looper;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.Executor;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;
import kotlin.Unit;
import org.json.JSONObject;
import tve.engine.android.TVEAudioPcmFrame;
import tve.engine.android.TVEnginePlayer;
import tve.engine.android.TVERenderClockSnapshot;
import static local.beck.iptv.Core.fields;

final class SpeechCaptions implements Runnable {
    static final java.util.List<String> LANGUAGES = java.util.Collections.unmodifiableList(
            java.util.Arrays.asList("zh-Hans", "zh-Hant", "en", "ja", "es", "ko", "de", "fr", "it", "auto"));
    volatile String detectedLanguage = "";
    private static native String detected(long handle);
    private static native long frontend(int language, boolean timed);
    private static native void setExternal(long handle, boolean enabled);
    private static native void externalCost(long handle, long elapsedUs);
    private static native float[] preparedWindow(long handle);
    private static native void setPreviewClock(long handle, long clockUs);
    private static native void setPreroll(long handle, int milliseconds);
    private static native void attachAudioAssets(long handle, AssetManager assets);
    private static native int voicedMs(long handle);
    private static native boolean loadFile(long handle, byte[] path, int preset);
    private static native long preloadFile(byte[] path, int language, boolean timed, int preset);
    private static native boolean attachPreloaded(long handle, long preloaded);
    private static native boolean loadVadFile(long handle, byte[] path);
    private static native void cancel(long handle);
    private static int modelLanguage(String language) {
        switch (language) {
            case "en": return 1;
            case "ja": return 2;
            case "es": return 3;
            case "ko": return 4;
            case "de": return 5;
            case "fr": return 6;
            case "it": return 7;
            case "auto": return 8;
            default: return 0;
        }
    }

    private java.util.function.UnaryOperator<String> convert;
    private static native void close(long handle);
    private static native byte[] popReady(long handle, long[] span);
    private static native byte[] retryPrepared(long handle, long[] span);
    private static native byte[] decodeExternalWindow(long handle, float[] pcm, long startUs, long onsetUs,
                                                      int pauseMs, boolean windowLimit, long[] span);
    private static native byte[] push(long handle, byte[] pcm, int frames, int rate, int channels,
                                      boolean floating, long pts, long backlog, long[] span, String[] decision);
    // Written only on the serial audio worker, only when a window produced no cue.
    private final String[] decision = new String[1];

    // AUDIO owns the native frontend and built-in Whisper. External loading and
    // external inference run on independent serial workers so cutting never stalls.
    private static final Executor AUDIO = speechWorker("iptv-speech", android.os.Process.THREAD_PRIORITY_LESS_FAVORABLE);
    private static final Executor LOCAL_LOAD = speechWorker("iptv-asr-load", android.os.Process.THREAD_PRIORITY_DEFAULT);
    private static final Executor EXTERNAL_ASR = speechWorker("iptv-asr-infer", android.os.Process.THREAD_PRIORITY_LESS_FAVORABLE);

    private static Executor speechWorker(String name, int priority) {
        return new ThreadPoolExecutor(0, 1, 5, TimeUnit.SECONDS,
                new LinkedBlockingQueue<>(), r -> new Thread(() -> {
                    try { android.os.Process.setThreadPriority(priority); }
                    catch (SecurityException denied) { /* Keep the inherited priority. */ }
                    r.run();
                }, name));
    }
    private final Handler main = new Handler(Looper.getMainLooper());
    private final TVEnginePlayer engine;
    private final Core core;
    private final Executor worker;
    private final JSONObject key;
    private final Consumer<JSONObject> draw;
    private final Consumer<JSONObject> translationOffer;
    private final Consumer<Boolean> invalid;
    private final boolean previewEnabled;
    private volatile boolean readablePreview;
    private volatile int prerollMs;
    // Only the decoder thread may mutate the native frontend.
    private int appliedPrerollMs = -1;
    private static native void translationCost(long handle, long generation, int ms);
    private final java.util.ArrayDeque<Integer> costs = new java.util.ArrayDeque<>();
    private long costGeneration;
    synchronized void recordCost(long generation, int ms) {
        if (generation != costGeneration) costs.clear();
        costGeneration = generation;
        if (costs.size() == 8) costs.removeFirst();
        costs.addLast(ms);
    }

    // Use actual contiguous audio lead. Two strong four-second intervals
    // are required to grow the window, one weak interval shrinks it.
    private final boolean measurePreview;
    private long intervalStart = Long.MIN_VALUE;
    private int peakLead, previousLead;

    private synchronized void observePreview(long positionUs) {
        if (audioStart == Long.MIN_VALUE || audioEnd == Long.MIN_VALUE) return;
        long lead = audioEnd - Math.max(positionUs, audioStart);
        if (intervalStart == Long.MIN_VALUE) intervalStart = positionUs;
        if (positionUs - intervalStart >= 4_000_000L) {
            prerollMs = Math.min(previousLead, peakLead);
            previousLead = peakLead;
            peakLead = 0;
            intervalStart = positionUs;
        }
        // Match SpeechPreviewBudget: floor to a half-second and cap at ten seconds.
        int available = (int) (Math.max(0L, Math.min(10_000_000L, lead)) / 500_000L) * 500;
        peakLead = Math.max(peakLead, available);
    }
    private volatile long previewOrigin = Long.MIN_VALUE;
    private long acceptedThrough = Long.MIN_VALUE;
    private long audioStart = Long.MIN_VALUE, audioEnd = Long.MIN_VALUE;
    long recognizedPts = Long.MIN_VALUE;
    final String language;
    long lag = -1;
    long offset = -1;
    private volatile boolean stopped;
    private static final String LOG_TAG = "IPTV.Speech";

    private static void logInfo(String msg) {
        android.util.Log.i(LOG_TAG, msg);
        AppLogStore.record("SPEECH", msg);
    }

    private static void logWarn(String msg) {
        android.util.Log.w(LOG_TAG, msg);
        AppLogStore.triggerIncident("SPEECH", msg);
    }

    private int bytes, discarded, packets;
    private long lastHeartbeatMs, lastEvictLogMs;
    private volatile int decoded, results;
    synchronized String metrics() {
        return "frames=" + decoded + " discarded=" + discarded + " results=" + results;
    }
    private final java.util.ArrayDeque<TVEAudioPcmFrame> pending = new java.util.ArrayDeque<>();
    private final android.content.Context context;
    private final AssetManager assets;
    private final RemoteAsrClient.Decoder remoteAsr;
    volatile RemoteAsrClient.ErrorKind remoteErrorKind = RemoteAsrClient.ErrorKind.NONE;
    private final GgufAsrClient.Decoder ggufAsr;
    private final OnnxAsrEngine.Decoder onnxAsr;
    private final SemanticModelClient.Classifier semanticClassifier;
    private LiteWindowCutter liteCutter;
    private static final class CutWindow {
        final float[] audio;
        final long[] span;
        final long cutReadyMs;
        CutWindow(float[] audio, long[] span) {
            this.audio = audio;
            this.span = span;
            this.cutReadyMs = android.os.SystemClock.elapsedRealtime();
        }
    }
    private boolean draining, loaded, usingExternal;
    // Protected by synchronized(this). External windows wait in a bounded FIFO
    // while AUDIO continues decoding and cutting incoming PCM.
    private boolean localLoading, localRetired, inferringExternal;
    // AUDIO only. Built-in Whisper preloads on LOCAL_LOAD in parallel with PCM intake.
    private boolean whisperLoading, whisperLoadFailed;
    private long preloadedWhisper;
    // Protected by synchronized(this). Tracks previous forced-cut final cue for
    // boundary overlap trimming across both built-in Whisper and external ASR.
    private String lastCueText;
    private long lastCueEndUs = Long.MIN_VALUE;
    private boolean lastCueForced;
    private final java.util.ArrayDeque<CutWindow> pendingWindows = new java.util.ArrayDeque<>();
    private long duration;
    private volatile long handle;
    private long sequence, previous = Long.MIN_VALUE, version = -1;
    // UI-only signal. No new rows, but a previously accepted row may have expired.
    static final JSONObject RECHECK_DISPLAY = new JSONObject();
    private final java.util.ArrayDeque<long[]> arrivals = new java.util.ArrayDeque<>();

    static int prerollMs(SharedPreferences prefs, String language) {
        return Math.max(4000, Math.min(10000, prefs.getInt("speech.delay." + language, 6000)));
    }

    SpeechCaptions(Core core, TVEnginePlayer engine, Executor worker, JSONObject key, String language,
                   android.content.Context context, String route, Consumer<JSONObject> draw, Consumer<Boolean> invalid,
                   Consumer<JSONObject> translationOffer, boolean recognitionOnly) {
        this.core = core;
        this.engine = engine;
        startupProfile = language + "." + (recognitionOnly ? "asr" : "mt") + "." +
                (route.isEmpty() ? SpeechModelStore.active(context).name() : route);
        this.context = context.getApplicationContext();
        this.assets = this.context.getAssets();
        this.semanticClassifier = SemanticModelClient.Classifier.createIfSelected(this.context);
        this.worker = worker;
        this.key = key;
        this.language = language;
        this.draw = draw;
        this.translationOffer = translationOffer;
        this.invalid = invalid;
        RemoteAsrClient.Config remoteConfig = RemoteAsrClient.Config.load(this.context);
        if (route.startsWith("remote_") && remoteConfig.isReady()) {
            this.remoteAsr = new RemoteAsrClient.Decoder(remoteConfig, language);
            this.ggufAsr = null;
            this.onnxAsr = null;
            logInfo("remote_asr_selected provider=" + remoteConfig.provider.id);
        } else {
            this.remoteAsr = null;
            GgufAsrClient.Pack ggufPack = GgufAsrClient.active(this.context);
            OnnxAsrModelStore.Pack onnxPack = OnnxAsrModelStore.activeForLanguage(this.context, language);
            if (ggufPack != null && ggufPack.id.equals(route)) {
                this.ggufAsr = new GgufAsrClient.Decoder(this.context, ggufPack, language);
                this.onnxAsr = null;
                logInfo("gguf_asr_selected pack=" + ggufPack.id);
            } else if (onnxPack != null && "parakeet_tdt_v3_onnx".equals(route)) {
                this.ggufAsr = null;
                this.onnxAsr = new OnnxAsrEngine.Decoder(this.context, onnxPack, language);
                logInfo("onnx_asr_selected pack=" + onnxPack.id);
            } else {
                this.ggufAsr = null;
                this.onnxAsr = null;
            }
        }
        prerollMs = (int) Math.min(10_000, engine.getAudioPrerollMs());
        // Subscribe before the renderer publishes the audio format.
        previewEnabled = prerollMs > 0 || key.optLong("source_revision") != 0;
        readablePreview = previewEnabled && recognitionOnly;
        measurePreview = prerollMs > 0 || engine.getCaptionStartupMs() > 0;
        if (measurePreview) prerollMs = 0;
        worker.execute(() -> request(fields("action","bind","binding",key)));
        usingExternal = remoteAsr != null || ggufAsr != null || onnxAsr != null;
        if (usingExternal) AUDIO.execute(this::prepareExternal);
        else if (local.beck.iptv.BuildFlags.LOCAL_AI) AUDIO.execute(this::startWhisperPreload);
        engine.setOnAudioPcmFrame(frame -> {
            submit(frame);
            return Unit.INSTANCE;
        });
        if (previewEnabled) engine.setOnPreviewAudioPcmFrame(frame -> {
            submit(frame);
            return Unit.INSTANCE;
        });
    }

    private final long readerStartedMs = android.os.SystemClock.elapsedRealtime();
    private final String startupProfile;
    private boolean learnedStartup;
    private boolean checkedStartup;

    // Snapshot only the first accepted cue. Later stalls never change the clock.
    void captionReady(long onsetUs) {
        if (stopped || learnedStartup) return;
        learnedStartup = true;
        if (engine.getCaptionStartupMs() <= 0) return;
        releaseStartup();
        long elapsed = android.os.SystemClock.elapsedRealtime() - readerStartedMs;
        if (elapsed > 0 && elapsed < 12000 && previewOrigin != Long.MIN_VALUE && onsetUs >= previewOrigin) {
            android.content.SharedPreferences history = context.getSharedPreferences("caption-start", 0);
            int prior = history.getInt(startupProfile, 0);
            history.edit().putInt(startupProfile, (int)Math.max(elapsed, prior * 4L / 5)).apply();
        }
    }

    private void scheduleStartup(long packetEndUs) {
        if (checkedStartup || engine.getCaptionStartupMs() <= 0 || stopped || engine.getRequiresCaptionStartup()) return;
        int activeMs = voicedMs(handle);
        if (activeMs < 120 || previewOrigin == Long.MIN_VALUE) return;
        checkedStartup = true;
        int predicted = context.getSharedPreferences("caption-start", 0).getInt(startupProfile, 0);
        if (predicted <= 0) return;
        long leadMs = Math.max(0, (packetEndUs - previewOrigin) / 1000 - activeMs - 200);
        long spentMs = android.os.SystemClock.elapsedRealtime() - readerStartedMs;
        long waitMs = Math.max(0, predicted + 100L - leadMs - spentMs);
        if (waitMs < engine.getCaptionStartupMs()) main.postDelayed(this::releaseStartup, waitMs);
    }

    void releaseStartup() {
        if (!stopped && engine.getCaptionStartupMs() > 0)
            engine.releaseCaptionStartup(key.optLong("session"));
    }

    boolean hasPreview() { return previewEnabled; }
    void setRecognitionOnly(boolean enabled) { readablePreview = previewEnabled && enabled; }

    private void startWhisperPreload() {
        if (stopped || loaded || whisperLoading) return;
        SpeechModelStore.Tier tier = SpeechModelStore.active(context);
        java.io.File custom = tier.file(context);
        if (!tier.installed(context)) {
            whisperLoadFailed = true;
            return;
        }
        whisperLoading = true;
        long began = System.nanoTime();
        byte[] pathBytes = custom.getAbsolutePath().getBytes(StandardCharsets.UTF_8);
        int langCode = modelLanguage(language);
        boolean timed = previewEnabled;
        int preset = tier.preset;
        LOCAL_LOAD.execute(() -> {
            long preloaded = 0;
            try {
                if (!stopped) {
                    System.loadLibrary("speech");
                    preloaded = preloadFile(pathBytes, langCode, timed, preset);
                }
            } catch (RuntimeException | LinkageError failure) {
                logWarn("whisper_preload_failed err=" + failure.getClass().getSimpleName());
            }
            long readyHandle = preloaded;
            long modelMs = (System.nanoTime() - began) / 1_000_000L;
            AUDIO.execute(() -> finishWhisperPreload(readyHandle, modelMs));
        });
    }

    private void finishWhisperPreload(long readyHandle, long modelMs) {
        whisperLoading = false;
        if (stopped) {
            if (readyHandle != 0) close(readyHandle);
            return;
        }
        if (readyHandle == 0) {
            whisperLoadFailed = true;
            logWarn("whisper_preload_empty model_ms=" + modelMs);
            return;
        }
        if (handle != 0 && !loaded) {
            if (attachWhisperHandle(readyHandle)) {
                logInfo("whisper_preloaded_attached model_ms=" + modelMs);
            } else {
                whisperLoadFailed = true;
            }
        } else if (!loaded) {
            preloadedWhisper = readyHandle;
            logInfo("whisper_preloaded_stashed model_ms=" + modelMs);
        } else {
            close(readyHandle);
        }
    }

    private boolean attachWhisperHandle(long readyHandle) {
        try {
            attachAudioAssets(handle, assets);
            if (!attachPreloaded(handle, readyHandle) || stopped) return false;
            java.io.File vadFile = ensureVadModel(context);
            if (vadFile != null) {
                loadVadFile(handle, vadFile.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
            }
            convert = ChineseScript.convert(assets, language);
            loaded = true;
            return true;
        } catch (RuntimeException | java.io.IOException ignored) {
            return false;
        }
    }

    // Keep the first utterance in the same resampler and time domain. Wait
    // for 120 ms of activity and a healthy sink, or the minimum 240 ms of
    // voice needed for a final. No queued silence can force a model load.
    private boolean prepareModel(TVEAudioPcmFrame frame) {
        if (preloadedWhisper != 0) {
            long ready = preloadedWhisper;
            preloadedWhisper = 0;
            return attachWhisperHandle(ready);
        }
        if (whisperLoading) return true;
        if (whisperLoadFailed) return false;
        int voice = voicedMs(handle);
        if (voice < 120) return true;
        long until = frame.getBufferedUntilNs();
        if (voice < 240 && (until == 0 || until - System.nanoTime() < 120_000_000L)) return true;
        try {
            SpeechModelStore.Tier tier = SpeechModelStore.active(context);
            java.io.File custom = tier.file(context);
            if (stopped || !tier.installed(context)) return false;
            attachAudioAssets(handle, assets);
            if (!loadFile(handle, custom.getAbsolutePath().getBytes(StandardCharsets.UTF_8), tier.preset)
                    || stopped) return false;
            java.io.File vadFile = ensureVadModel(context);
            if (vadFile != null) {
                loadVadFile(handle, vadFile.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
            }
            convert = ChineseScript.convert(assets, language);
            loaded = true;
            return true;
        } catch (RuntimeException | java.io.IOException ignored) { return false; }
    }

    private static synchronized java.io.File ensureVadModel(android.content.Context context) {
        java.io.File out = new java.io.File(context.getCacheDir(), "silero-vad.bin");
        if (out.isFile() && out.length() > 0) return out;
        java.io.File tmp = new java.io.File(context.getCacheDir(), "silero-vad.bin.tmp");
        try (java.io.InputStream in = context.getAssets().open("silero-vad.bin");
             java.io.FileOutputStream fos = new java.io.FileOutputStream(tmp)) {
            byte[] buf = new byte[16384];
            int n;
            while ((n = in.read(buf)) > 0) fos.write(buf, 0, n);
            fos.flush();
            if (tmp.renameTo(out)) return out;
        } catch (java.io.IOException ignored) {
            tmp.delete();
        }
        return null;
    }

    static final class DiagnosticSession {
        private long handle;
        private boolean cancelled;

        synchronized void setHandle(long value) throws InterruptedException {
            check();
            handle = value;
        }

        synchronized void check() throws InterruptedException {
            if (cancelled || Thread.currentThread().isInterrupted()) throw new InterruptedException();
        }

        synchronized void cancel() {
            cancelled = true;
            if (handle != 0) SpeechCaptions.cancel(handle);
        }

        synchronized void release(long value) {
            handle = 0;
            if (value != 0) close(value);
        }
    }

    static CaptionDiagnostics.Recognition diagnose(android.content.Context context, CaptionDiagnostics.Sample sample,
                                                    String language, DiagnosticSession session) throws Exception {
        SpeechModelStore.Tier tier = SpeechModelStore.active(context);
        if (!tier.installed(context)) throw new CaptionDiagnostics.Issue(R.string.caption_diag_speech_model);
        byte[] wave;
        try { wave = CaptionDiagnostics.read(context, sample.audio()); }
        catch (java.io.IOException failure) { throw new CaptionDiagnostics.Issue(R.string.caption_diag_sample_error); }
        java.nio.ByteBuffer header = java.nio.ByteBuffer.wrap(wave).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        // The bundled fixtures use the canonical 44-byte PCM WAV header.
        final int rate = 16_000, headerLength = 44;
        if (wave.length <= headerLength || header.getInt(0) != 0x46464952 || header.getInt(8) != 0x45564157
                || header.getInt(12) != 0x20746d66 || header.getInt(16) != 16
                || header.getShort(20) != 1 || header.getShort(22) != 1 || header.getInt(24) != rate
                || header.getShort(34) != 16 || header.getInt(36) != 0x61746164
                || header.getInt(40) != wave.length - headerLength || wave.length % 2 != 0)
            throw new CaptionDiagnostics.Issue(R.string.caption_diag_sample_error);
        session.check();
        long handle = 0, began = android.os.SystemClock.elapsedRealtime();
        if (!local.beck.iptv.BuildFlags.LOCAL_AI) {
            throw new CaptionDiagnostics.Issue(R.string.caption_diag_recognition_error);
        }
        try {
            System.loadLibrary("speech");
            handle = frontend(modelLanguage(language), true);
            if (handle == 0) throw new CaptionDiagnostics.Issue(R.string.caption_diag_recognition_error);
            session.setHandle(handle);
            attachAudioAssets(handle, context.getAssets());
            byte[] path = tier.file(context).getAbsolutePath().getBytes(StandardCharsets.UTF_8);
            if (!loadFile(handle, path, tier.preset)) {
                session.check();
                throw new CaptionDiagnostics.Issue(R.string.caption_diag_recognition_error);
            }
            java.io.File vad = ensureVadModel(context);
            if (vad != null) loadVadFile(handle, vad.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
            long loadMs = android.os.SystemClock.elapsedRealtime() - began;
            var script = ChineseScript.convert(context.getAssets(), language);
            long workStarted = android.os.SystemClock.elapsedRealtime(), first = -1;
            var cues = new java.util.ArrayList<CaptionDiagnostics.Cue>();
            byte[] chunk = new byte[640];
            long[] span = new long[7];
            for (int offset = headerLength; offset < wave.length;) {
                session.check();
                int size = Math.min(chunk.length, wave.length - offset);
                if (size != chunk.length) chunk = new byte[size];
                System.arraycopy(wave, offset, chunk, 0, size);
                long pts = (offset - headerLength) * 500_000L / rate;
                offset += size;
                byte[] result = push(handle, chunk, size / 2, rate, 1, false, pts, 0, span, null);
                for (; result != null; result = popReady(handle, span)) {
                    session.check();
                    if (span[3] != 1) continue;
                    String cue = script.apply(new String(result, StandardCharsets.UTF_8)).trim();
                    if (cue.isEmpty()) continue;
                    if (first < 0) first = android.os.SystemClock.elapsedRealtime() - workStarted;
                    long onset = span[4] > 0 ? Math.max(span[0], Math.min(span[4], span[1] - 1)) : span[0];
                    cues.add(new CaptionDiagnostics.Cue(cue, (int) (onset / 1000), (int) (span[1] / 1000),
                            (offset - headerLength) * 500 / rate));
                }
            }
            String detected = "auto".equals(language) ? detected(handle) : language;
            return new CaptionDiagnostics.Recognition(tier.name(), detected, loadMs,
                    android.os.SystemClock.elapsedRealtime() - workStarted, first, cues);
        } catch (LinkageError unavailable) {
            throw new CaptionDiagnostics.Issue(R.string.caption_diag_recognition_error);
        } finally {
            session.release(handle);
        }
    }

    private synchronized void submit(TVEAudioPcmFrame f) {
        if (stopped || f.getSessionId() != key.optLong("epoch")
                || f.getSourceRevision() != key.optLong("source_revision")
                || f.getDurationUs() <= 0 || f.getDurationUs() > 250_000
                || f.getPcm().length > 2_097_152) return;
        long from = f.getRenderPtsUs(), end = from + f.getDurationUs();
        if (previewEnabled && acceptedThrough != Long.MIN_VALUE && from < acceptedThrough - 2) return;
        if (audioEnd == Long.MIN_VALUE || from - audioEnd > 250_000) audioStart = from;
        audioEnd = end;
        if (previewEnabled) {
            acceptedThrough = end;
            if (previewOrigin == Long.MIN_VALUE) previewOrigin = from;
            if (arrivals.size() == 640) arrivals.removeFirst();
            arrivals.addLast(new long[] { from, end, android.os.SystemClock.elapsedRealtime() });
        }
        // A final can occupy the serial decoder for more than two seconds.
        // Retain the next onset without blocking playback or raising the byte cap.
        int maxFrames = previewEnabled ? 1024 : 256;
        long maxDurationUs = previewEnabled ? 12_000_000L : 4_000_000L;
        int evicted = 0;
        while (!pending.isEmpty() && (pending.size() >= maxFrames || bytes + f.getPcm().length > 2_097_152
                || duration + f.getDurationUs() > maxDurationUs)) {
            pop();
            discarded++;
            evicted++;
        }
        pending.addLast(f);
        bytes += f.getPcm().length;
        duration += f.getDurationUs();
        packets++;
        long nowMs = android.os.SystemClock.elapsedRealtime();
        if (evicted > 0 && nowMs - lastEvictLogMs >= 2_000L) {
            lastEvictLogMs = nowMs;
            logWarn("audio_evicted count=" + evicted
                    + " backlog_ms=" + (duration / 1_000L) + " total_evicted=" + discarded);
        }
        if (packets == 1) {
            lastHeartbeatMs = nowMs;
            logInfo("audio_first epoch=" + f.getSessionId()
                    + " rev=" + f.getSourceRevision() + " rate=" + f.getSampleRate()
                    + " ch=" + f.getChannels() + " pts_ms=" + (from / 1_000L) + " preview=" + previewEnabled);
        } else if (nowMs - lastHeartbeatMs >= 5_000L) {
            lastHeartbeatMs = nowMs;
            logInfo("audio_hb pkts=" + packets + " evicted=" + discarded
                    + " backlog_ms=" + (duration / 1_000L) + " cues=" + results);
        }
        if (!draining) {
            draining = true;
            AUDIO.execute(this::drain);
        }
    }

    synchronized long arrivalAt(long pts) {
        for (long[] arrival : arrivals) if (pts >= arrival[0] && pts < arrival[1]) return arrival[2];
        return -1;
    }

    synchronized long[] audioRange() { return new long[] {audioStart, audioEnd}; }

    private TVEAudioPcmFrame pop() {
        TVEAudioPcmFrame frame = pending.removeFirst();
        bytes -= frame.getPcm().length;
        duration -= frame.getDurationUs();
        return frame;
    }

    private void prepareExternal() {
        if (stopped) return;
        long began = System.nanoTime();
        if (!local.beck.iptv.BuildFlags.LOCAL_AI && remoteAsr != null) {
            try { convert = ChineseScript.convert(assets, language); } catch (Exception ignored) {}
            liteCutter = new LiteWindowCutter();
            logInfo("asr_ready mode=lite_java load_ms=" + (System.nanoTime() - began) / 1_000_000L);
            return;
        }
        try {
            System.loadLibrary("speech");
            if (ggufAsr != null || onnxAsr != null) {
                localLoading = true;
                LOCAL_LOAD.execute(() -> loadLocal(began));
            }
            convert = ChineseScript.convert(assets, language);
            handle = frontend(modelLanguage(language), previewEnabled);
            if (handle == 0) throw new java.io.IOException("frontend");
            setExternal(handle, true);
            attachAudioAssets(handle, assets);
            java.io.File vad = ensureVadModel(context);
            if (vad != null) loadVadFile(handle, vad.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
            logInfo((localLoading ? "asr_frontend_ready" : "asr_ready")
                    + " load_ms=" + (System.nanoTime() - began) / 1_000_000L);
        } catch (Exception | LinkageError failure) {
            fallbackToWhisper();
        }
    }

    private void loadLocal(long began) {
        long start = System.nanoTime();
        boolean ready = false;
        try {
            if (stopped) return;
            if (ggufAsr != null) ggufAsr.prepare();
            else onnxAsr.prepare();
            ready = true;
        } catch (Exception | LinkageError failure) {
            logWarn("asr_load_failed err=" + failure.getClass().getSimpleName());
        } finally {
            boolean success = ready;
            long modelMs = (System.nanoTime() - start) / 1_000_000L;
            AUDIO.execute(() -> finishLocalLoad(success, began, modelMs));
        }
    }

    private void finishLocalLoad(boolean success, long began, long modelMs) {
        boolean hasPending;
        synchronized (this) {
            localLoading = false;
            hasPending = !pendingWindows.isEmpty();
        }
        if (localRetired) {
            closeLocal();
            return;
        }
        if (stopped) return;
        if (success) {
            logInfo("asr_ready load_ms=" + (System.nanoTime() - began) / 1_000_000L
                    + " model_ms=" + modelMs + " parked=" + hasPending);
            if (hasPending) scheduleExternalInference();
        } else {
            synchronized (this) { pendingWindows.clear(); }
            fallbackToWhisper();
        }
    }

    private void retireLocal() {
        boolean shouldClose;
        synchronized (this) {
            if (localRetired || (ggufAsr == null && onnxAsr == null)) return;
            localRetired = true;
            pendingWindows.clear();
            shouldClose = !localLoading;
        }
        if (shouldClose) closeLocal();
    }

    private void closeLocal() {
        EXTERNAL_ASR.execute(() -> {
            if (ggufAsr != null) ggufAsr.close();
            if (onnxAsr != null) onnxAsr.close();
        });
    }

    private void fallbackToWhisper() {
        fallbackToWhisper(java.util.Collections.emptyList());
    }

    private void fallbackToWhisper(java.util.List<CutWindow> savedWindows) {
        if (stopped) return;
        retireLocal();
        SpeechModelStore.Tier tier = SpeechModelStore.active(context);
        if (handle != 0 && tier.installed(context) && convert != null
                && loadFile(handle, tier.file(context).getAbsolutePath().getBytes(StandardCharsets.UTF_8), tier.preset)) {
            loaded = true;
            setExternal(handle, false);
            usingExternal = false;
            logWarn("asr_fallback whisper saved=" + (savedWindows == null ? 0 : savedWindows.size()));
            if (stopped) return;
            if (savedWindows != null && !savedWindows.isEmpty()) {
                long nowUs = -1L;
                try {
                    TVERenderClockSnapshot snap = engine.currentRenderClock();
                    if (snap != null) nowUs = snap.getRenderTimeUs();
                } catch (Throwable ignored) {}
                long backlog;
                synchronized (this) { backlog = duration; }
                for (CutWindow win : savedWindows) {
                    if (stopped) return;
                    if (win == null || win.audio == null || win.span == null || win.span.length < 5) continue;
                    if (nowUs > 0 && win.span[1] + 500_000L < nowUs) {
                        logInfo("asr_fallback_drop_expired cue_id=" + win.span[0]
                                + " end_ms=" + (win.span[1] / 1000L) + " now_ms=" + (nowUs / 1000L));
                        continue;
                    }
                    long[] outSpan = new long[9];
                    long onsetUs = win.span[4] > 0 ? win.span[4] : win.span[0];
                    int pauseMs = win.span.length > 5 ? (int) Math.max(0L, win.span[5]) : 0;
                    boolean winLimit = win.span.length > 8 && win.span[8] != 0;
                    long start = android.os.SystemClock.elapsedRealtime();
                    byte[] text = decodeExternalWindow(handle, win.audio, win.span[0], onsetUs, pauseMs, winLimit, outSpan);
                    if (text != null) {
                        submitReady(text, outSpan, android.os.SystemClock.elapsedRealtime() - start, backlog);
                    }
                }
                return;
            }
            // A final window can be the last packet of the stream.
            long[] span = new long[9];
            long backlog;
            synchronized (this) { backlog = duration; }
            long start = android.os.SystemClock.elapsedRealtime();
            byte[] text = retryPrepared(handle, span);
            if (text != null) submitReady(text, span, android.os.SystemClock.elapsedRealtime() - start, backlog);
        } else if (remoteAsr == null || handle == 0 || remoteAsr.shouldFailSession()) {
            if (remoteAsr != null) {
                remoteErrorKind = remoteAsr.lastError();
                logWarn("remote_asr_session_failed kind=" + remoteErrorKind.name());
            }
            main.post(() -> { if (!stopped) invalid.accept(true); });
        }
    }

    private void drain() {
        if (stopped || (localRetired && usingExternal)) return;
        if (!local.beck.iptv.BuildFlags.LOCAL_AI) {
            if (remoteAsr == null) {
                main.post(() -> { if (!stopped) invalid.accept(true); });
                synchronized (this) { draining = false; }
                return;
            }
            if (liteCutter == null) {
                try { convert = ChineseScript.convert(assets, language); } catch (Exception ignored) {}
                liteCutter = new LiteWindowCutter();
            }
            while (true) {
                TVEAudioPcmFrame f;
                synchronized (this) {
                    if (stopped || pending.isEmpty()) { draining = false; return; }
                    f = pop();
                }
                boolean floating = f.getEncoding() == AudioFormat.ENCODING_PCM_FLOAT;
                if (!floating && f.getEncoding() != AudioFormat.ENCODING_PCM_16BIT) continue;
                CutWindow cut = liteCutter.push(f.getPcm(), f.getFrameCount(), f.getSampleRate(),
                        f.getChannels(), floating, f.getRenderPtsUs());
                if (cut != null) {
                    synchronized (this) {
                        while (pendingWindows.size() >= 4) pendingWindows.removeFirst();
                        pendingWindows.addLast(cut);
                    }
                    scheduleExternalInference();
                }
            }
        }
        if (handle == 0) {
            if (!local.beck.iptv.BuildFlags.LOCAL_AI) {
                main.post(() -> { if (!stopped) invalid.accept(true); });
                return;
            }
            try {
                System.loadLibrary("speech");
                handle = frontend(modelLanguage(language), previewEnabled);
                appliedPrerollMs = -1;
            } catch (LinkageError | RuntimeException e) {
                logWarn("frontend_init_failed err=" + e.getClass().getSimpleName()
                        + ":" + e.getMessage());
                handle = 0;
            }
            if (handle == 0) {
                logWarn("frontend_handle_zero lang=" + language);
                main.post(() -> { if (!stopped) invalid.accept(true); });
                return;
            }
            if (!usingExternal && !loaded && preloadedWhisper != 0) {
                long ready = preloadedWhisper;
                preloadedWhisper = 0;
                if (!attachWhisperHandle(ready)) {
                    logWarn("model_attach_failed lang=" + language);
                    main.post(() -> { if (!stopped) invalid.accept(true); });
                    return;
                }
            }
        }
        long[] span = new long[9];
        while (true) {
            TVEAudioPcmFrame f;
            long backlog;
            synchronized (this) {
                if (stopped || handle == 0 || pending.isEmpty()) { draining = false; return; }
                while (!costs.isEmpty()) translationCost(handle, costGeneration, costs.removeFirst());
                f = pop();
                backlog = duration;
            }
            boolean floating = f.getEncoding() == AudioFormat.ENCODING_PCM_FLOAT;
            if (!floating && f.getEncoding() != AudioFormat.ENCODING_PCM_16BIT) continue;
            int lead = prerollMs;
            if (previewEnabled) {
                TVERenderClockSnapshot clock = engine.currentRenderClock();
                setPreviewClock(handle, readablePreview && matches(clock) && clock.isPlaying()
                        ? clock.getRenderTimeUs() : -1L);
            }
            if (previewEnabled && lead != appliedPrerollMs) {
                setPreroll(handle, lead);
                appliedPrerollMs = lead;
            }
            long pushStartMs = android.os.SystemClock.elapsedRealtime();
            byte[] text = push(handle, f.getPcm(), f.getFrameCount(), f.getSampleRate(),
                    f.getChannels(), floating, f.getRenderPtsUs(), backlog, span, loaded ? decision : null);
            long pushCostMs = android.os.SystemClock.elapsedRealtime() - pushStartMs;
            scheduleStartup(f.getRenderPtsUs() + f.getDurationUs());
            decoded += f.getFrameCount();
            if (usingExternal) {
                if (text != null) {
                    float[] audio = preparedWindow(handle);
                    if (audio != null && !stopped) enqueueExternalWindow(audio, span.clone());
                }
                if (localRetired && usingExternal) return;
                continue;
            }
            if (!loaded && !prepareModel(f)) {
                logWarn("model_prepare_failed lang=" + language);
                main.post(() -> { if (!stopped) invalid.accept(true); });
                return;
            }
            if (decision[0] != null) {
                AppLogStore.record("SPEECH", "speech_inference epoch=" + f.getSessionId()
                        + " rev=" + f.getSourceRevision() + " " + decision[0]
                        + " cost_ms=" + pushCostMs + " backlog_ms=" + (backlog / 1_000L));
                decision[0] = null;
            } else if (text == null && pushCostMs >= 300L) {
                logInfo("asr_empty cost_ms=" + pushCostMs
                        + " backlog_ms=" + (backlog / 1_000L));
            }
            submitReady(text, span, pushCostMs, backlog);
        }
    }

    private void submitReady(byte[] text, long[] span, long pushCostMs, long backlog) {
        // Copy each completed cue before the native span is reused. Only
        // the first result owns this packet's measured inference cost.
        for (; text != null && !stopped; text = popReady(handle, span), pushCostMs = 0) {
            if (previewEnabled && span[3] != 1) continue;
            results++;
            // A provisional language is valid only for this cue.
            int grade = (int) span[7];
            String cueLanguage = "auto".equals(language) ? detected(handle) : language;
            if (grade <= 1) detectedLanguage = cueLanguage;
            String recognizedText = convert.apply(new String(text, StandardCharsets.UTF_8));
            long onset = span[4] > 0 ? Math.max(span[0], Math.min(span[4], span[1] - 1)) : span[0];
            boolean finalPhrase = span[3] == 1;
            boolean continues = span[8] != 0;
            String semanticHint = null;
            if (finalPhrase) {
                String prevText = lastCueText;
                String cleanedText = trimBoundaryOverlap(recognizedText, onset, span[1], continues);
                if (cleanedText.isEmpty()) continue;
                recognizedText = cleanedText;
                if (semanticClassifier != null) {
                    semanticHint = semanticClassifier.classify(prevText, recognizedText, cueLanguage);
                }
            }
            long pauseMs = Math.max(0L, span[5]);
            if (finalPhrase || pushCostMs >= 300L) {
                logInfo("asr_cue stage=" + (finalPhrase ? "final" : "partial")
                        + " epoch=" + key.optLong("epoch") + " rev=" + key.optLong("source_revision")
                        + " cue_id=" + span[0] + " cue_revision=" + span[2]
                        + " start_us=" + onset + " end_us=" + span[1] + " pause_ms=" + pauseMs
                        + " len=" + recognizedText.length() + " cost_ms=" + pushCostMs
                        + " backlog_ms=" + (backlog / 1_000L) + " lang=" + (cueLanguage.isEmpty() ? language : cueLanguage));
            }
            long speaker = span[6];
            JSONObject cue = fields("action",previewEnabled ? "cue" : "speech","binding",key,"language",cueLanguage,
                    "id",span[0],"start_us",onset,"end_us",span[1],"revision",span[2],
                    "pause_ms",pauseMs,"cue_grade",grade,"continues",continues,
                    "readable_preview", readablePreview, "stage",finalPhrase ? "final" : "partial",
                    "text",recognizedText);
            if (previewEnabled && speaker > 0) {
                try { cue.put("speaker", speaker); } catch (org.json.JSONException ignored) {}
            }
            if (semanticHint != null) {
                try { cue.put("semantic_hint", semanticHint); } catch (org.json.JSONException ignored) {}
            }
            worker.execute(() -> {
                JSONObject result = stopped ? null : request(cue);
                if (result != null) {
                    JSONObject sem = result.optJSONObject("semantic_decision");
                    if (sem != null) {
                        logInfo("semantic_decision cue_id=" + sem.optLong("cue_id", sem.optLong("to_id", cue.optLong("id")))
                                + " action=" + sem.optString("action") + " reason=" + sem.optString("reason"));
                    }
                    main.post(() -> {
                    if (stopped) return;
                    if (finalPhrase && "ready".equals(result.optString("status")))
                        recognizedPts = Math.max(recognizedPts, onset);
                    if (readablePreview && recognizedPts != Long.MIN_VALUE) captionReady(onset);
                    if (previewEnabled && finalPhrase) translationOffer.accept(result);
                    refresh();
                });
                }
            });
        }
    }

    private void enqueueExternalWindow(float[] audio, long[] span) {
        boolean start = false;
        synchronized (this) {
            if (stopped || localRetired) return;
            while (pendingWindows.size() >= 3) pendingWindows.removeFirst();
            pendingWindows.addLast(new CutWindow(audio, span));
            if (!localLoading && !inferringExternal) {
                inferringExternal = true;
                start = true;
            }
        }
        if (start) drainExternalInference();
    }

    private void scheduleExternalInference() {
        boolean start = false;
        synchronized (this) {
            if (stopped || localRetired || localLoading || inferringExternal || pendingWindows.isEmpty()) return;
            inferringExternal = true;
            start = true;
        }
        if (start) drainExternalInference();
    }

    private void drainExternalInference() {
        EXTERNAL_ASR.execute(() -> {
            while (true) {
                CutWindow cut;
                synchronized (this) {
                    if (stopped || localRetired || localLoading || pendingWindows.isEmpty()) {
                        inferringExternal = false;
                        return;
                    }
                    cut = pendingWindows.removeFirst();
                }
                transcribeExternal(cut);
            }
        });
    }

    private void transcribeExternal(CutWindow currentCut) {
        float[] audio = currentCut.audio;
        long[] span = currentCut.span;
        long queueMs = Math.max(0L, android.os.SystemClock.elapsedRealtime() - currentCut.cutReadyMs);
        String recognizer = remoteAsr != null ? "remote" : (ggufAsr != null ? "gguf" : "onnx");
        RemoteAsrClient.Emitter emitter = (text, startUs, endUs, pauseMs, detectedLang, elapsedUs, reason) -> {
            if (stopped) return;
            if ("remote_error".equals(reason) || "gguf_error".equals(reason) || "onnx_error".equals(reason)) {
                logWarn(recognizer + "_asr_error");
                java.util.ArrayList<CutWindow> saved = new java.util.ArrayList<>();
                saved.add(currentCut);
                synchronized (this) {
                    saved.addAll(pendingWindows);
                    pendingWindows.clear();
                }
                AUDIO.execute(() -> fallbackToWhisper(saved));
                return;
            }
            AUDIO.execute(() -> {
                if (!stopped && handle != 0) externalCost(handle, elapsedUs);
            });
            if (text == null || text.isEmpty()) return;
            results++;
            String recognizedText = convert != null ? convert.apply(text) : text;
            boolean continues = "window_limit".equals(reason) || "window_short_pause".equals(reason);
            String prevText = lastCueText;
            String cleanedText = trimBoundaryOverlap(recognizedText, startUs, endUs, continues);
            if (cleanedText.isEmpty()) return;
            recognizedText = cleanedText;
            String cueLanguage = looksLikeUnsupportedForeignScript(recognizedText)
                    ? "auto"
                    : ("auto".equals(language) ? detectedLang : language);
            String semanticHint = semanticClassifier != null
                    ? semanticClassifier.classify(prevText, recognizedText, cueLanguage) : null;
            detectedLanguage = cueLanguage;
            logInfo("asr_cue stage=final recognizer=" + recognizer + " cue_id=" + startUs
                    + " start_us=" + startUs + " end_us=" + endUs
                    + " pause_ms=" + pauseMs + " len=" + recognizedText.length()
                    + " queue_ms=" + queueMs + " cost_ms=" + (elapsedUs / 1000L) + " lang=" + cueLanguage);
            JSONObject cue = fields("action", previewEnabled ? "cue" : "speech",
                    "binding", key, "language", cueLanguage,
                    "id", startUs, "start_us", startUs, "end_us", endUs, "revision", 1L,
                    "pause_ms", pauseMs, "cue_grade", 0, "continues", continues,
                    "readable_preview", readablePreview, "stage", "final", "text", recognizedText);
            if (semanticHint != null) {
                try { cue.put("semantic_hint", semanticHint); } catch (org.json.JSONException ignored) {}
            }
            worker.execute(() -> {
                JSONObject result = stopped ? null : request(cue);
                if (result != null) {
                    JSONObject sem = result.optJSONObject("semantic_decision");
                    if (sem != null) {
                        logInfo("semantic_decision cue_id=" + sem.optLong("cue_id", sem.optLong("to_id", cue.optLong("id")))
                                + " action=" + sem.optString("action") + " reason=" + sem.optString("reason"));
                    }
                    main.post(() -> {
                    if (stopped) return;
                    if ("ready".equals(result.optString("status")))
                        recognizedPts = Math.max(recognizedPts, startUs);
                    if (readablePreview && recognizedPts != Long.MIN_VALUE) captionReady(startUs);
                    if (previewEnabled) translationOffer.accept(result);
                    refresh();
                });
                }
            });
        };
        if (audio == null || stopped) return;
        if (remoteAsr != null) remoteAsr.transcribe(audio, span, emitter);
        else if (ggufAsr != null) ggufAsr.transcribe(audio, span, emitter);
        else if (onnxAsr != null) onnxAsr.transcribe(audio, span, emitter);
    }

    private synchronized String trimBoundaryOverlap(String text, long onsetUs, long endUs, boolean forced) {
        String trimmed = text == null ? "" : text.trim();
        String prevText = lastCueText;
        long prevEndUs = lastCueEndUs;
        boolean prevForced = lastCueForced;
        lastCueText = trimmed;
        lastCueEndUs = endUs;
        lastCueForced = forced;
        if (trimmed.isEmpty() || prevText == null || prevText.isEmpty() || !prevForced
                || onsetUs > prevEndUs + 600_000L) {
            return trimmed;
        }
        char prevLast = prevText.charAt(prevText.length() - 1);
        boolean prevEndsSentence = prevLast == '.' || prevLast == '!' || prevLast == '?'
                || prevLast == '\u3002' || prevLast == '\uFF01' || prevLast == '\uFF1F' || prevLast == '\u2026';
        String[] prevWords = prevText.split("\\s+");
        String[] currWords = trimmed.split("\\s+");
        if (prevWords.length >= 2 && currWords.length >= 2) {
            String[] pNorm = new String[prevWords.length];
            String[] cNorm = new String[currWords.length];
            for (int i = 0; i < prevWords.length; i++) pNorm[i] = stripEdgePunct(prevWords[i]);
            for (int i = 0; i < currWords.length; i++) cNorm[i] = stripEdgePunct(currWords[i]);
            int maxK = Math.min(5, Math.min(pNorm.length, cNorm.length - 1));
            for (int k = maxK; k >= 1; k--) {
                boolean match = true;
                for (int j = 0; j < k; j++) {
                    if (!pNorm[pNorm.length - k + j].equals(cNorm[j])) {
                        match = false;
                        break;
                    }
                }
                if (!match) continue;
                if (k == 1) {
                    String w = cNorm[0];
                    boolean startsUpper = !currWords[0].isEmpty() && Character.isUpperCase(currWords[0].charAt(0));
                    if (prevEndsSentence || startsUpper || w.length() < 4 || (cNorm.length > 1 && cNorm[1].equals(w))) {
                        continue;
                    }
                }
                StringBuilder rest = new StringBuilder();
                for (int j = k; j < currWords.length; j++) {
                    if (rest.length() > 0) rest.append(' ');
                    rest.append(currWords[j]);
                }
                String out = rest.toString().replaceFirst("^[,;:\\s]+", "");
                if (!out.isEmpty() && Character.isUpperCase(trimmed.charAt(0))
                        && Character.isLowerCase(out.charAt(0))) {
                    out = Character.toUpperCase(out.charAt(0)) + out.substring(1);
                }
                return out;
            }
            return trimmed;
        }
        String prevClean = stripEdgePunctRaw(prevText);
        int maxC = Math.min(6, Math.min(prevClean.length(), trimmed.length() - 2));
        for (int k = maxC; k >= 2; k--) {
            if (prevClean.regionMatches(prevClean.length() - k, trimmed, 0, k)) {
                return trimmed.substring(k).trim();
            }
        }
        return trimmed;
    }

    private static String stripEdgePunct(String token) {
        return stripEdgePunctRaw(token).toLowerCase(java.util.Locale.ROOT);
    }

    private static String stripEdgePunctRaw(String token) {
        int start = 0, end = token.length();
        while (start < end && !Character.isLetterOrDigit(token.charAt(start))) start++;
        while (end > start && !Character.isLetterOrDigit(token.charAt(end - 1))) end--;
        return token.substring(start, end);
    }

    // Detect scripts/diacritics outside the 8 primary ASR languages (e.g. Turkish,
    // Cyrillic, Arabic, Greek, Hebrew, Thai, Devanagari) so cloud translators can auto-detect.
    private static boolean looksLikeUnsupportedForeignScript(String text) {
        if (text == null || text.length() < 8) return false;
        int foreignMarks = 0;
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c == '\u011e' || c == '\u011f' || c == '\u015e' || c == '\u015f'
                    || c == '\u0130' || c == '\u0131'
                    || (c >= '\u0370' && c <= '\u03ff')
                    || (c >= '\u0400' && c <= '\u04ff')
                    || (c >= '\u0590' && c <= '\u06ff')
                    || (c >= '\u0900' && c <= '\u097f')
                    || (c >= '\u0e00' && c <= '\u0e7f')) {
                foreignMarks++;
                if (foreignMarks >= 2) return true;
            }
        }
        return false;
    }

    private JSONObject request(JSONObject input) {
        return SourceCaptions.requestTimeline(core, input);
    }

    private boolean matches(TVERenderClockSnapshot clock) {
        return engine.getSessionGeneration() == key.optLong("session")
                && clock.getSessionId() == key.optLong("epoch")
                && clock.getSourceRevision() == key.optLong("source_revision");
    }

    private boolean polling, dirty;

    void refresh() {
        if (stopped) return;
        if (polling) { dirty = true; return; }
        main.removeCallbacks(this);
        run();
    }

    @Override public void run() {
        if (stopped || polling) return;
        dirty = false;
        TVERenderClockSnapshot clock = engine.currentRenderClock();
        if (!matches(clock)) { invalid.accept(false); return; }
        boolean playing = clock.isPlaying() && engine.getState() == TVEnginePlayer.State.PLAYING;
        boolean priming = previewEnabled && !clock.isPlaying() && engine.getState() == TVEnginePlayer.State.PREPARING
                && previous == Long.MIN_VALUE && previewOrigin != Long.MIN_VALUE;
        if (!playing && !priming) {
            if (version != -1) { draw.accept(null); version = -1; }
            main.postDelayed(this, 100);
            return;
        }
        long position = priming ? previewOrigin : clock.getRenderTimeUs();
        if (position < previous) { invalid.accept(false); return; }
        if (playing) {
            previous = position;
            if (measurePreview) observePreview(position);
        }
        polling = true;
        JSONObject input = fields("binding",key,"action","clock","sequence",++sequence,
                "position_us",position,"running",playing,"preroll",priming);
        if (priming && engine.getRequiresCaptionStartup()) {
            long end = audioRange()[1];
            JSONObject probe = fields("elapsed_ms", android.os.SystemClock.elapsedRealtime() - readerStartedMs,
                    "audio_end_us", end == Long.MIN_VALUE ? null : end,
                    "video_end_us", clock.getBufferedVideoEndUs(), "expects_video", clock.getExpectsVideo());
            try { input.put("startup_probe", probe); }
            catch (org.json.JSONException invalid) { throw new IllegalStateException(invalid); }
        }
        worker.execute(() -> {
            JSONObject reply = request(input);
            main.post(() -> {
                polling = false;
                if (stopped) return;
                TVERenderClockSnapshot latest = engine.currentRenderClock();
                if (!matches(latest) || (!priming && latest.getRenderTimeUs() < position)) { invalid.accept(false); return; }
                if (priming) {
                    if (reply != null && !latest.isPlaying()) draw.accept(reply);
                    main.postDelayed(this, dirty ? 0 : 40);
                    return;
                }
                if (!latest.isPlaying() || engine.getState() != TVEnginePlayer.State.PLAYING) {
                    draw.accept(null);
                    version = -1;
                    main.postDelayed(this, 100);
                    return;
                }
                if (reply == null) { invalid.accept(true); return; }
                if (!reply.isNull("next_us") && latest.getRenderTimeUs() >= reply.optLong("next_us")) {
                    draw.accept(RECHECK_DISPLAY);
                    main.postDelayed(this, 1);
                    return;
                }
                // A fresh job need not change the visible rows or clock version.
                if (previewEnabled) translationOffer.accept(reply);
                long nowUs = latest.getRenderTimeUs();
                long speechStart = reply.optLong("speech_start_us", Long.MIN_VALUE);
                boolean waitingSpeechOnset = speechStart != Long.MIN_VALUE && nowUs < speechStart;
                if (version != reply.optLong("version") || waitingSpeechOnset) {
                    if (!waitingSpeechOnset) version = reply.optLong("version");
                    lag = reply.isNull("speech_end_us") ? -1
                            : nowUs - reply.optLong("speech_end_us");
                    JSONObject visible = reply.optJSONObject("visible");
                    offset = reply.isNull("speech_end_us") || visible == null ? -1
                            : nowUs - visible.optLong("start_us");
                    draw.accept(reply);
                } else {
                    draw.accept(RECHECK_DISPLAY);
                }
                long delay = 150;
                if (waitingSpeechOnset) {
                    long left = speechStart - nowUs;
                    long cap = left <= 250_000L ? 33 : 150;
                    delay = Math.max(1, Math.min(cap, (left + 999) / 1000));
                } else if (!reply.isNull("next_us")) {
                    long left = reply.optLong("next_us") - nowUs;
                    long cap = left <= 250_000L ? 33 : 150;
                    delay = Math.max(1, Math.min(cap, (left + 999) / 1000));
                }
                main.postDelayed(this, dirty ? 0 : delay);
            });
        });
    }

    void stop() {
        releaseStartup();
        synchronized (this) {
            if (stopped) return;
            stopped = true;
            pending.clear();
            pendingWindows.clear();
        }
        // Only signal here. The serial worker is the sole owner of teardown,
        // including a model still being opened when this session was stopped.
        long active = handle;
        if (active != 0) cancel(active);
        if (remoteAsr != null) remoteAsr.cancel();
        if (ggufAsr != null) ggufAsr.cancel();
        if (semanticClassifier != null) semanticClassifier.retire();
        main.removeCallbacks(this);
        engine.setOnAudioPcmFrame(null);
        engine.setOnPreviewAudioPcmFrame(null);
        AUDIO.execute(() -> {
            if (liteCutter != null) { liteCutter.reset(); liteCutter = null; }
            if (preloadedWhisper != 0) close(preloadedWhisper);
            preloadedWhisper = 0;
            if (handle != 0) close(handle);
            handle = 0;
            retireLocal();
        });
    }

    // Pure-Java lightweight 16 kHz resampler + RMS energy VAD window cutter
    // used on 32-bit builds (no native libspeech.so) to drive Remote/LAN ASR API.
    private static final class LiteWindowCutter {
        private static final int OUT_RATE = 16_000;
        private static final int BLOCK = 320; // 20 ms at 16 kHz
        private static final int MAX_SAMPLES = OUT_RATE * 6;
        private static final int MIN_VOICE_BLOCKS = 20; // 400 ms voiced
        private static final int END_QUIET_BLOCKS = 18; // 360 ms trailing silence
        private static final float VOICE_RMS = 0.012f;

        private final float[] buf = new float[MAX_SAMPLES + 512];
        private int len;
        private long windowStartUs = -1L;
        private long firstVoiceUs = -1L;
        private long lastEndUs = -1L;
        private int voicedBlocks;
        private int quietBlocks;
        private double resamplePos;
        private double blockEnergy;
        private int blockCount;

        void reset() {
            len = 0;
            windowStartUs = -1L;
            firstVoiceUs = -1L;
            lastEndUs = -1L;
            voicedBlocks = 0;
            quietBlocks = 0;
            resamplePos = 0.0;
            blockEnergy = 0.0;
            blockCount = 0;
        }

        CutWindow push(byte[] pcm, int frames, int rate, int channels, boolean floating, long ptsUs) {
            if (pcm == null || frames <= 0 || rate <= 0 || channels <= 0) return null;
            if (lastEndUs > 0 && Math.abs(ptsUs - lastEndUs) > 400_000L) {
                reset();
            }
            lastEndUs = ptsUs + (long) frames * 1_000_000L / rate;
            java.nio.ByteBuffer bb = java.nio.ByteBuffer.wrap(pcm).order(java.nio.ByteOrder.LITTLE_ENDIAN);
            double step = (double) rate / OUT_RATE;
            CutWindow emitted = null;
            while (resamplePos < frames) {
                int idx = (int) resamplePos;
                float sample = readMono(bb, idx, channels, floating);
                resamplePos += step;
                if (len == 0) {
                    windowStartUs = ptsUs + (long) idx * 1_000_000L / rate;
                }
                if (len < buf.length) {
                    buf[len++] = sample;
                }
                blockEnergy += (double) sample * sample;
                blockCount++;
                if (blockCount >= BLOCK) {
                    float rms = (float) Math.sqrt(blockEnergy / blockCount);
                    blockEnergy = 0.0;
                    blockCount = 0;
                    if (rms >= VOICE_RMS) {
                        if (firstVoiceUs < 0) {
                            firstVoiceUs = windowStartUs + (long) Math.max(0, len - BLOCK) * 1_000_000L / OUT_RATE;
                        }
                        voicedBlocks++;
                        quietBlocks = 0;
                    } else if (voicedBlocks > 0) {
                        quietBlocks++;
                    } else if (len > OUT_RATE) {
                        // Trim leading silence before speech onset to keep windows tight.
                        int keep = BLOCK * 6;
                        int drop = len - keep;
                        System.arraycopy(buf, drop, buf, 0, keep);
                        len = keep;
                        windowStartUs += (long) drop * 1_000_000L / OUT_RATE;
                    }
                    boolean pauseCut = voicedBlocks >= MIN_VOICE_BLOCKS && quietBlocks >= END_QUIET_BLOCKS;
                    boolean limitCut = len >= MAX_SAMPLES;
                    if (pauseCut || limitCut) {
                        if (voicedBlocks >= 6) {
                            emitted = emitWindow(limitCut);
                        }
                        clearWindow();
                    }
                }
            }
            resamplePos -= frames;
            return emitted;
        }

        private CutWindow emitWindow(boolean windowLimit) {
            float[] audio = java.util.Arrays.copyOf(buf, len);
            long startUs = windowStartUs;
            long endUs = startUs + (long) len * 1_000_000L / OUT_RATE;
            long onsetUs = firstVoiceUs > 0 ? firstVoiceUs : startUs;
            long pauseMs = windowLimit ? 0L : (long) quietBlocks * 20L;
            long[] span = new long[] {
                    startUs, endUs, 1L, 1L, onsetUs, pauseMs, 0L, 0L, windowLimit ? 1L : 0L
            };
            return new CutWindow(audio, span);
        }

        private void clearWindow() {
            len = 0;
            windowStartUs = -1L;
            firstVoiceUs = -1L;
            voicedBlocks = 0;
            quietBlocks = 0;
        }

        private static float readMono(java.nio.ByteBuffer bb, int frame, int channels, boolean floating) {
            float sum = 0f;
            int base = frame * channels * (floating ? 4 : 2);
            for (int c = 0; c < channels; c++) {
                int off = base + c * (floating ? 4 : 2);
                if (floating) {
                    sum += bb.getFloat(off);
                } else {
                    sum += bb.getShort(off) / 32768f;
                }
            }
            return sum / channels;
        }
    }
}
