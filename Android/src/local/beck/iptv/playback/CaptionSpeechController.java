package local.beck.iptv;

import tve.engine.android.TVEnginePlayer;
import android.content.Context;
import android.content.SharedPreferences;
import android.os.Handler;
import android.view.ViewGroup;
import java.util.ArrayDeque;
import java.util.concurrent.Executor;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;
import java.util.function.IntConsumer;
import java.util.function.Supplier;
import org.json.JSONArray;
import org.json.JSONObject;
import static local.beck.iptv.Core.fields;

final class CaptionSpeechController {
    private final Core core;
    private final ViewGroup stage;
    private final SharedPreferences prefs;
    private final Handler main;
    private final Executor worker;

    private SpeechCaptions speech;
    private String pendingLanguage;
    private Runnable recovery;
    private DownloadSession speechModelDownload;
    private boolean speechFailed;
    private final ArrayDeque<Long> delaySamples = new ArrayDeque<>();
    private long delaySampleGeneration;

    CaptionSpeechController(Core core, ViewGroup stage, SharedPreferences prefs, Handler main, Executor worker) {
        this.core = core;
        this.stage = stage;
        this.prefs = prefs;
        this.main = main;
        this.worker = worker;
    }

    long speechLag() { return speech == null ? -1 : speech.lag; }
    long speechOffset() { return speech == null ? -1 : speech.offset; }
    boolean isActive() { return speech != null; }
    String activeLanguage() { return speech == null ? null : speech.language; }
    void setRecognitionOnly(boolean enabled) {
        if (speech != null) speech.setRecognitionOnly(enabled);
    }
    String pendingLanguage() { return pendingLanguage; }
    void setPendingLanguage(String language) { pendingLanguage = language; }
    boolean hasPendingLanguage() { return pendingLanguage != null; }
    boolean speechFailed() { return speechFailed; }
    void setSpeechFailed(boolean failed) { speechFailed = failed; }
    String speechMetrics() { return speech == null ? "off" : speech.metrics(); }

    String speechLanguage(TVEnginePlayer engine) {
        if (speech != null) return speech.language;
        return engine != null && pendingLanguage != null ? pendingLanguage : "";
    }

    void refresh() {
        if (speech != null) speech.refresh();
    }

    void stop() {
        if (speech != null) speech.stop();
        speech = null;
        speechFailed = false;
    }

    void recordServiceTime(long generation, int ms) {
        if (speech != null) speech.recordCost(generation, ms);
    }

    void cancelRecovery(IntConsumer onPercent) {
        if (recovery != null) main.removeCallbacks(recovery);
        pendingLanguage = null;
        recovery = null;
        cancelSpeechModelDownload(onPercent);
    }

    void cancelSpeechModelDownload(IntConsumer onPercent) {
        if (speechModelDownload != null) speechModelDownload.cancel();
        speechModelDownload = null;
        onPercent.accept(-1);
    }

    private String route(String language, CaptionTranslation translation) {
        Context ctx = stage.getContext().getApplicationContext();
        RemoteAsrClient.Config remote = RemoteAsrClient.Config.load(ctx);
        String remoteId = remote.provider == RemoteAsrClient.Provider.DASHSCOPE_QWEN
                ? "remote_dashscope_qwen_asr" : "remote_openai_audio";
        org.json.JSONArray ids = new org.json.JSONArray();
        if (remote.isReady()) ids.put(remoteId);
        GgufAsrClient.Pack gguf = GgufAsrClient.active(ctx);
        if (gguf != null) ids.put(gguf.id);
        else if (OnnxAsrModelStore.selected(ctx) != null) ids.put("parakeet_tdt_v3_onnx");
        SpeechModelStore.Tier tier = SpeechModelStore.active(ctx);
        if (tier.installed(ctx)) ids.put("whisper_" + tier.name().toLowerCase(java.util.Locale.ROOT));
        if (ids.length() == 0) return "";
        TranslationService service = translation.service();
        boolean local = service != null && service.backend == TranslationService.Backend.OFFLINE;
        try {
            return core.request("kind", "speechModels", "input", Core.fields(
                    "action", "plan", "platform", "android", "ram_gb", OfflineTranslator.deviceRamGB(ctx),
                    "local_nmt", local, "language", language, "remote_api_configured", remote.isReady(),
                    "remote_api_id", remoteId, "preferred_id", ids.optString(0), "available_ids", ids))
                    .optString("speech_route", "");
        } catch (IllegalStateException unavailable) {
            return "";
        }
    }

    boolean speechModelReady(String language, CaptionTranslation translation, IntConsumer onPercent,
                             Runnable onInstalled, Runnable onFailed) {
        Context context = stage.getContext().getApplicationContext();
        if (!BuildFlags.LOCAL_AI) {
            return RemoteAsrClient.Config.load(context).isReady();
        }
        if (!route(language, translation).isEmpty() || SpeechModelStore.active(context).installed(context)) return true;
        if (speechModelDownload != null) return false;
        DownloadSession download = new DownloadSession();
        speechModelDownload = download;
        onPercent.accept(0);
        Core.ASYNC.execute(() -> {
            boolean ready = false;
            try {
                int[] reported = {0};
                SpeechModelStore.ensureBase(context, download, percent -> {
                    if (percent < reported[0] + 10 && percent != 100) return;
                    reported[0] = percent;
                    main.post(() -> {
                        if (speechModelDownload != download) return;
                        onPercent.accept(percent);
                    });
                });
                ready = true;
            } catch (Exception ignored) { /* Keep playback running if the model is unavailable. */ }
            boolean installed = ready;
            main.post(() -> {
                if (speechModelDownload != download) return;
                cancelSpeechModelDownload(onPercent);
                if (installed) onInstalled.run();
                else onFailed.run();
            });
        });
        return false;
    }

    void resumeSpeech(Supplier<TVEnginePlayer> engineSupplier,
                      BooleanSupplier captionWorkAllowed,
                      Consumer<String> onReady,
                      Runnable onTimeout) {
        if (!captionWorkAllowed.getAsBoolean() || pendingLanguage == null
                || engineSupplier.get() == null || recovery != null) return;
        recovery = new Runnable() {
            int remaining = 151;
            @Override public void run() {
                TVEnginePlayer engine = engineSupplier.get();
                if (recovery != this || engine == null || !captionWorkAllowed.getAsBoolean()) return;
                tve.engine.android.TVERenderClockSnapshot clock = engine.currentRenderClock();
                boolean playing = engine.getState() == TVEnginePlayer.State.PLAYING && clock.isPlaying();
                boolean previewing = (engine.getAudioPrerollMs() > 0 || engine.getCaptionStartupMs() > 0)
                        && engine.getState() == TVEnginePlayer.State.PREPARING;
                if ((playing || previewing)
                        && clock.getSourceRevision() != 0 && (previewing || clock.getRenderTimeUs() >= 0)) {
                    onReady.accept(pendingLanguage);
                } else if (--remaining > 0) {
                    main.postDelayed(this, 100);
                } else {
                    onTimeout.run();
                }
            }
        };
        // Inspect an already usable clock on the next main-loop turn. Keep
        // the full retry window for a source that is still being prepared.
        main.post(recovery);
    }

    // No URLs, keys or account names in delay preferences.
    private String delayProfile(String language, CaptionTranslation translation) {
        TranslationService service = translation.service();
        return service == null ? language : language + "." + translation.target() + "." + service.backend.id();
    }

    int speechPrerollMs(boolean translationFeatureEnabled, CaptionTranslation translation, int delayPref) {
        Context ctx = stage.getContext();
        return translationFeatureEnabled && pendingLanguage != null && translation.active()
                && (!route(pendingLanguage, translation).isEmpty() || SpeechModelStore.active(ctx).installed(ctx))
                ? (delayPref < 0 ? SpeechCaptions.prerollMs(prefs, delayProfile(pendingLanguage, translation)) : delayPref)
                : 0;
    }

    SourceCaptions.Timing translationTiming(TVEnginePlayer engine, JSONObject binding, CaptionTranslation translation) {
        if (!translation.active() || engine == null || engine.getAudioPrerollMs() <= 0
                || binding == null || speech == null) return null;
        tve.engine.android.TVERenderClockSnapshot clock = engine.currentRenderClock();
        if (binding.optLong("session") != engine.getSessionGeneration()
                || binding.optLong("epoch") != clock.getSessionId()
                || binding.optLong("source_revision") != clock.getSourceRevision()) return null;
        long[] audio = speech.audioRange();
        boolean hasAudio = audio[0] != Long.MIN_VALUE;
        boolean delayReady = hasAudio && audio[1] - audio[0] >= engine.getAudioPrerollMs() * 1_000L;
        return new SourceCaptions.Timing(hasAudio, translation.translatedPts != Long.MIN_VALUE, delayReady);
    }

    void startRecognition(TVEnginePlayer engine, JSONObject key, String language, boolean automatic,
                          Supplier<JSONObject> currentBinding,
                          Consumer<JSONObject> onOutput,
                          Consumer<String> onDetected,
                          Consumer<Boolean> onInvalidated,
                          Consumer<JSONObject> onOffer,
                          CaptionTranslation translation) {
        delaySamples.clear();
        speech = new SpeechCaptions(core, engine, worker, key, language, automatic, stage.getContext(), route(language, translation),
                output -> {
                    if (currentBinding.get() != key) return;
                    if (speech != null && !speech.detectedLanguage.isEmpty()) {
                        onDetected.accept(speech.detectedLanguage);
                    }
                    onOutput.accept(output);
                },
                failed -> {
                    if (currentBinding.get() != key) return;
                    onInvalidated.accept(failed);
                },
                offer -> {
                    if (currentBinding.get() == key) onOffer.accept(offer);
                }, !translation.active());
        translation.bind(key, speech.hasPreview());
        speech.run();
    }

    void onMeasuredSpeech(long onset, long completed, TVEnginePlayer engine,
                          int delayPref, CaptionTranslation translation) {
        SpeechCaptions active = speech;
        if (delayPref >= 0 || active == null || engine == null
                || (engine.getAudioPrerollMs() <= 0 && engine.getCaptionStartupMs() <= 0)) return;
        active.captionReady(onset);
        if (!engine.canPreviewAudio()) return;
        long arrival = active.arrivalAt(onset);
        if (arrival < 0 || completed <= arrival) return;
        long generation = translation.configurationGeneration();
        if (delaySampleGeneration != generation) {
            delaySamples.clear();
            delaySampleGeneration = generation;
        }
        if (delaySamples.size() == 5) delaySamples.removeFirst();
        delaySamples.addLast(completed - arrival);
        if (delaySamples.size() < 4) return;
        int last = SpeechCaptions.prerollMs(prefs, delayProfile(active.language, translation));
        int next;
        try {
            next = core.request("kind", "translation", "input", fields("action", "captionDelay", "policy", "rolling",
                    "samples_ms", new JSONArray(delaySamples), "previous_ms", last)).optInt("caption_delay_ms", last);
        } catch (IllegalStateException closed) { return; }
        if (next != last) {
            prefs.edit().putInt("speech.delay." + delayProfile(active.language, translation), next).apply();
            // Only a future startup may consume this observation.
        }
    }
}
