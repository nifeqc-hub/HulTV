package local.beck.iptv;

import tve.engine.android.TVEnginePlayer;
import android.content.SharedPreferences;
import android.media.MediaPlayer;
import android.os.Handler;
import android.os.Looper;
import android.view.ViewGroup;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import org.json.JSONArray;
import org.json.JSONObject;
import static local.beck.iptv.Core.fields;

// MediaPlayer schedules timed text and explicit clear callbacks. The bridge only
// carries the active selection. Raw CEA, bitmap and XML packets are not plain text.
final class SourceCaptions {
    private static final int TYPE = MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_TIMEDTEXT;
    private static final String LOG_TAG = "IPTV.Caption";
    private static final ThreadPoolExecutor WORKER = new ThreadPoolExecutor(
            0, 1, 10, TimeUnit.SECONDS, new LinkedBlockingQueue<>());

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Core core;
    private final ViewGroup stage;
    private final SharedPreferences prefs;
    final CaptionStyle style;
    final CaptionTranslation translation;
    private final CaptionOverlayRenderer renderer;
    private final CaptionScreenController screenController;
    private final CaptionSpeechController speechController;
    private final CaptionPreferences settings;

    private long callback;
    private MediaPlayer player;
    private TVEnginePlayer engine;
    private String agent = "";
    private EngineCaptions reader;
    private final java.util.Set<Integer> unusableEngineTracks = new java.util.HashSet<>();
    private long attempt, generation, sequence;
    private JSONObject binding;
    private boolean busy;
    private String lastText = "", language = "und";
    private int selected = -1;

    private String detected = "";
    private boolean enabled;
    private boolean standaloneRequested;
    boolean needsSetup, missingSource;
    java.util.function.IntConsumer onRuntimeNotice;
    java.util.function.Consumer<Boolean> onInPlaceTranslationHoldChanged;
    private boolean inPlaceTranslationHold;
    private final Runnable inPlaceHoldTimeout = () -> {
        if (inPlaceTranslationHold) {
            if (engine != null) engine.setRequiresCaptionStartup(false);
            setInPlaceTranslationHold(false);
        }
    };
    int speechModelDownloadPercent = -1;
    boolean speechModelDownloadFailed;
    int ocrModelDownloadPercent = -1;
    boolean ocrModelDownloadFailed;
    Runnable stateChanged = () -> {};
    Runnable onPresentationChanged;
    java.util.function.LongPredicate restartForCaptionDelay = attempt -> false;
    java.util.function.LongPredicate restartWithoutCaptionDelay = attempt -> false;
    java.util.function.BooleanSupplier isLivePlayback = () -> false;

    SourceCaptions(Core core, ViewGroup stage) {
        this.core = core;
        this.stage = stage;
        style = new CaptionStyle(stage.getContext());
        prefs = stage.getContext().getSharedPreferences("appearance", 0);
        settings = new CaptionPreferences(stage.getContext(), prefs);
        renderer = new CaptionOverlayRenderer(stage, style, main, this::top, this::isReverseLayout, () -> {
            if (onPresentationChanged != null) onPresentationChanged.run();
        });
        screenController = new CaptionScreenController(core, stage, prefs, main, WORKER);
        speechController = new CaptionSpeechController(core, stage, prefs, main, WORKER);
        translation = new CaptionTranslation(core, WORKER, renderer::clearView, () -> {
            if (reader != null) reader.refresh();
            else if (speechController.isActive()) speechController.refresh();
            else if (screenController.isScreenActive()) screenController.refresh();
            else if (binding != null) repaintSnapshot();
        });
        translation.availabilityChanged = () -> stateChanged.run();
        translation.onServiceNotice = res -> {
            if (onRuntimeNotice != null) onRuntimeNotice.accept(res);
        };
        translation.serviceTime = speechController::recordServiceTime;
        translation.startupReady = () -> {
            if (engine != null && binding != null && (engine.getRequiresCaptionStartup() || inPlaceTranslationHold)) {
                logInfo("caption-start-ready");
                engine.captionStartupReady(binding.optLong("session"));
                if (inPlaceTranslationHold) {
                    engine.setRequiresCaptionStartup(false);
                    setInPlaceTranslationHold(false);
                }
            }
        };
        translation.measuredSpeech = (onset, completed) ->
                speechController.onMeasuredSpeech(onset, completed, engine, translation);
    }

    private static void logInfo(String msg) {
        android.util.Log.i(LOG_TAG, msg);
        AppLogStore.record("CAPTION", msg);
    }

    private static void logWarn(String msg) {
        android.util.Log.w(LOG_TAG, msg);
        AppLogStore.triggerIncident("CAPTION", msg);
    }

    private boolean isReverseLayout() {
        return translation.active() && layout() == CaptionTranslation.Layout.bilingual && order() == 2;
    }

    long speechLag() { return speechController.speechLag(); }
    long speechOffset() { return speechController.speechOffset(); }
    String speechLanguage() { return speechController.speechLanguage(engine); }
    String speechMetrics() { return speechController.speechMetrics(); }
    boolean speechFailed() { return speechController.speechFailed(); }
    boolean enabled() { return enabled; }
    boolean subtitlesFeatureEnabled() { return settings.subtitlesFeatureEnabled(); }
    boolean translationFeatureEnabled() { return settings.translationFeatureEnabled(); }
    boolean standaloneActive() { return subtitlesFeatureEnabled() && standaloneRequested && enabled; }
    private boolean captionWorkAllowed() {
        return subtitlesFeatureEnabled() || (translationFeatureEnabled() && translation.active());
    }
    boolean needsTVEngineForSpeech() {
        int captionMode = mode();
        return missingSource && engine == null && player != null && (captionMode == 0 || captionMode == 2);
    }
    boolean systemPlayerLacksSpeechTranslation() {
        int captionMode = mode();
        return engine == null && player != null && (captionMode == 2 || (captionMode == 0 && (missingSource || tracks().isEmpty())));
    }
    int mode() { return settings.mode(); }
    int ocrRegion() { return settings.ocrRegion(); }
    boolean ocrCompanion() { return settings.ocrCompanion(); }
    int order() { return settings.order(); }
    boolean hasRememberedTranslationToRestore() { return settings.pendingRestoreTranslate; }
    String source() { return settings.source(); }
    String target() { return settings.target(); }
    String effectiveTarget() { return settings.effectiveTarget(); }
    String detected() { return detected; }

    void setChannel(String id) {
        if (id.equals(settings.channel())) return;
        turnOff();
        unusableEngineTracks.clear();
        detected = "";
        settings.switchChannel(id);
        unusableEngineTracks.addAll(settings.loadUnusableTracks());
        cancelRecovery();
    }

    void setLanguage(String tag, boolean translating) {
        settings.setLanguage(tag, translating);
        if (translating) {
            needsSetup = false;
            if (translation.active()) startTranslation();
        } else if (enabled) {
            enable();
        }
    }

    void setMode(int value, Track track) {
        settings.setMode(value, track);
        if (enabled) enable();
    }

    void setOcrRegion(int value) {
        settings.setOcrRegion(value);
        if (enabled && mode() == 3) enable();
    }

    void setOcrCompanion(boolean value) {
        settings.setOcrCompanion(value);
        if (value && enabled && mode() != 3) startCompanionOcr();
        else if (!value) screenController.stopCompanionOcr();
    }

    int pin(List<Track> tracks) { return settings.pin(tracks); }

    void setOrder(int value) {
        settings.setOrder(value);
        if (translation.active()) {
            translation.setLayout(layout());
            enable();
        }
    }

    private CaptionTranslation.Layout layout() { return settings.layout(); }

    void setFeatureEnabled(boolean value, boolean translating) {
        settings.setFeatureEnabled(value, translating);
        if (!value && translating) dismissSnapshotBubbles();
        if (!value) stopFeature(translating);
        else stateChanged.run();
    }

    void stopChannelFeature(boolean translating) {
        settings.clearChannelFeature(translating);
        stopFeature(translating);
    }

    private void stopFeature(boolean translating) {
        if (translating) {
            settings.pendingRestoreTranslate = false;
            needsSetup = false;
            boolean delayed = engine != null && (engine.getAudioPrerollMs() > 0
                    || engine.getRequiresCaptionStartup());
            if (translation.active() || delayed) {
                boolean resumeSubtitles = subtitlesFeatureEnabled()
                        && (standaloneRequested || settings.pendingRestoreEnabled);
                translation.disable();
                if (resumeSubtitles && !delayed && (engine != null || player != null)) {
                    standaloneRequested = true;
                    settings.pendingRestoreEnabled = false;
                    enable();
                    return;
                }
                turnOff();
                boolean restarting = delayed && isLivePlayback.getAsBoolean()
                        && restartWithoutCaptionDelay.test(attempt);
                if (!restarting && engine != null && engine.getRequiresCaptionStartup()) {
                    engine.captionStartupReady(engine.getSessionGeneration());
                }
                if (resumeSubtitles) {
                    standaloneRequested = true;
                    if (restarting || (engine == null && player == null)) settings.pendingRestoreEnabled = true;
                    else enable();
                }
                return;
            }
        } else {
            standaloneRequested = settings.pendingRestoreEnabled = false;
            if (!translation.active()) {
                boolean restoreTranslation = translationFeatureEnabled() && settings.pendingRestoreTranslate;
                turnOff();
                settings.pendingRestoreTranslate = restoreTranslation;
                return;
            }
        }
        stateChanged.run();
    }

    void suspendForBackground() {
        boolean restoreTranslate = translationFeatureEnabled()
                && (translation.active() || settings.pendingRestoreTranslate);
        boolean restoreStandalone = subtitlesFeatureEnabled()
                && (standaloneRequested || settings.pendingRestoreEnabled);
        turnOff();
        settings.pendingRestoreTranslate = restoreTranslate;
        settings.pendingRestoreEnabled = restoreStandalone;
    }

    /** Re-arms pending translation restore before a same-channel network reconnect so the
     *  very first reconnect attempt starts with speech preroll instead of pausing twice. */
    void prepareForReconnect() {
        if (translationFeatureEnabled() && !needsSetup && !missingSource
                && (translation.active() || settings.pendingRestoreTranslate || settings.hasSavedTranslation())) {
            suspendForBackground();
            settings.pendingRestoreTranslate = true;
        }
    }

    void setInPlaceTranslationHold(boolean active) {
        main.removeCallbacks(inPlaceHoldTimeout);
        if (active) main.postDelayed(inPlaceHoldTimeout, 15_200L);
        if (inPlaceTranslationHold == active) return;
        inPlaceTranslationHold = active;
        if (onInPlaceTranslationHoldChanged != null) onInPlaceTranslationHoldChanged.accept(active);
    }

    boolean isInPlaceTranslationHold() {
        return inPlaceTranslationHold;
    }

    void turnOff() {
        if (enabled || translation.active()) {
            logInfo("turn_off translating=" + translation.active()
                    + " mode=" + mode() + " tve=" + (engine != null));
        }
        renderer.resetLogTracking();
        cancelSpeechModelDownload();
        cancelOcrModelDownload();
        settings.pendingRestoreEnabled = settings.pendingRestoreTranslate = standaloneRequested = false;
        enabled = needsSetup = missingSource = false;
        speechModelDownloadFailed = false;
        ocrModelDownloadFailed = false;
        detected = "";
        if (engine != null) {
            engine.endInPlaceTranslationPreroll();
            engine.setAudioPrerollMs(0);
        }
        setInPlaceTranslationHold(false);
        translation.disable();
        if (!choose(null)) reset();
        stateChanged.run();
    }

    TranslationService.Backend preferredBackend(TranslationVault store) {
        return settings.preferredBackend(store);
    }

    void rememberTranslationForEngineSwitch() {
        if (!translationFeatureEnabled()) return;
        settings.pendingRestoreTranslate = true;
        settings.saveChannelTranslationEnabled();
    }

    boolean startTranslation() {
        if (!translationFeatureEnabled()) return false;
        int captionMode = mode();
        if (engine == null && player != null && (captionMode == 2 || (captionMode == 0 && tracks().isEmpty()))) {
            logWarn("blocked reason=system_player_no_text_track mode=" + captionMode
                    + " tracks=" + tracks().size());
            missingSource = true;
            speechController.setSpeechFailed(false);
            stopFeature(true);
            stateChanged.run();
            return false;
        }
        missingSource = false;
        speechController.setSpeechFailed(false);
        try {
            TranslationVault store = translation.store(stage.getContext());
            TranslationService.Backend choice = preferredBackend(store);
            translation.activate(store, choice, effectiveTarget(), layout());
            logInfo("activated mode=" + captionMode + " tve=" + (engine != null)
                    + " tracks=" + tracks().size() + " target=" + effectiveTarget() + " backend=" + choice.id());
        } catch (Exception missing) {
            logWarn("activation_failed err=" + missing.getClass().getSimpleName()
                    + ":" + missing.getMessage());
            stopFeature(true);
            needsSetup = true;
            stateChanged.run();
            return false;
        }
        settings.saveChannelTranslationEnabled();
        return enable();
    }

    void restoreSelection() {
        if (!translationFeatureEnabled()) settings.pendingRestoreTranslate = false;
        if (!subtitlesFeatureEnabled()) settings.pendingRestoreEnabled = false;
        if (settings.pendingRestoreTranslate || settings.pendingRestoreEnabled) {
            boolean wantTranslate = settings.pendingRestoreTranslate;
            boolean wantEnabled = settings.pendingRestoreEnabled;
            settings.pendingRestoreTranslate = false;
            settings.pendingRestoreEnabled = false;
            standaloneRequested = wantEnabled;
            if (wantTranslate) {
                startTranslation();
                if (!translation.active() && standaloneRequested) {
                    boolean setupRequired = needsSetup;
                    enable();
                    needsSetup = setupRequired;
                    stateChanged.run();
                }
                return;
            }
            if (wantEnabled) {
                enable();
                return;
            }
        }
        if (enabled && binding == null && (!speechController.hasPendingLanguage() || engine == null)) enable();
        else resumeSpeech();
    }

    private String audioLanguage() {
        if (player != null) try {
            int selected = player.getSelectedTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO);
            if (selected >= 0) return player.getTrackInfo()[selected].getLanguage();
        } catch (RuntimeException ignored) {}
        return null;
    }

    boolean enableSubtitles() {
        if (!subtitlesFeatureEnabled()) return false;
        standaloneRequested = true;
        settings.saveChannelSubtitlesEnabled();
        if (translation.active()) {
            stateChanged.run();
            return true;
        }
        return enable();
    }

    boolean enable() {
        if (!(translation.active() ? translationFeatureEnabled() : subtitlesFeatureEnabled())) return false;
        needsSetup = missingSource = false;
        speechModelDownloadFailed = false;
        ocrModelDownloadFailed = false;
        enabled = true;
        if (engine == null && player == null) {
            turnOff();
            missingSource = true;
            stateChanged.run();
            return false;
        }
        if (mode() == 3) {
            if (!BuildFlags.LOCAL_AI || engine == null) {
                turnOff();
                missingSource = true;
                stateChanged.run();
                return false;
            }
            if (!ocrModelReady()) {
                stateChanged.run();
                return false;
            }
            recognizeScreen();
            stateChanged.run();
            return false;
        }
        boolean speechOnly = mode() == 2;
        List<Track> choices = speechOnly ? java.util.Collections.emptyList() : tracks();
        JSONArray tags = new JSONArray();
        for (Track track : choices) tags.put(track.code);
        JSONObject plan;
        try {
            plan = core.request("kind", "translation", "input", fields("action", "captionPlan",
                    "tracks", tags, "source", source(), "audio", audioLanguage(),
                    "target", translation.active() ? translation.target() : null,
                    "bilingual", layout() == CaptionTranslation.Layout.bilingual));
        } catch (IllegalStateException closed) { turnOff(); return false; }
        int pinned = pin(choices);
        int index = pinned >= 0 ? pinned : plan.optInt("caption_index", -1);
        if (pinned < 0 && mode() == 0 && engine != null && unusableEngineTracks.contains(index)) {
            index = -1;
        }
        String planned = plan.optString("service_text", source());
        if (index >= 0 && index < choices.size() && choose(choices.get(index))) {
            cancelSpeechModelDownload();
            detected = pinned >= 0 ? choices.get(index).code : planned;
            logInfo("plan route=track index=" + index + " lang=" + detected
                    + " translating=" + translation.active());
            if (BuildFlags.LOCAL_AI && ocrCompanion()) startCompanionOcr();
        } else if ((BuildFlags.LOCAL_AI || RemoteAsrClient.Config.load(stage.getContext()).isReady()) && engine != null && mode() != 1) {
            if (!speechModelReady(planned)) {
                logInfo("plan route=speech_model_pending lang=" + planned);
                return false;
            }
            String tag = "zh".equals(planned) ? "zh-Hans" : planned;
            if (!SpeechCaptions.LANGUAGES.contains(tag)) tag = "auto";
            if (!translation.active() && engine.currentRenderClock().getSourceRevision() == 0
                    && engine.getState() != TVEnginePlayer.State.PLAYING) {
                speechController.setPendingLanguage(tag);
                resumeSpeech();
                return false;
            }
            if (mode() == 0 && pinned < 0) {
                settings.setSpeechPreferred(true);
            }
            if (translation.active() && isLivePlayback.getAsBoolean()
                    && engine.getState() == TVEnginePlayer.State.PLAYING) {
                if (engine.beginInPlaceTranslationHold(15_000)) {
                    engine.setRequiresCaptionStartup(true);
                    setInPlaceTranslationHold(true);
                    logInfo("plan route=speech_in_place_hold lang=" + tag);
                    detected = tag;
                    recognize(tag);
                    stateChanged.run();
                    return false;
                }
                String previous = speechController.pendingLanguage();
                speechController.setPendingLanguage(tag);
                if (restartForCaptionDelay.test(attempt)) {
                    logInfo("plan route=speech_delay_restart lang=" + tag);
                    stateChanged.run();
                    return true;
                }
                speechController.setPendingLanguage(previous);
            }
            if (!tag.equals(speechController.activeLanguage())) {
                detected = tag;
                logInfo("plan route=speech lang=" + tag
                        + " translating=" + translation.active());
                recognize(tag);
            } else {
                speechController.setRecognitionOnly(!translation.active());
                if (ocrCompanion()) startCompanionOcr();
            }
        } else {
            logWarn("plan route=missing_source mode=" + mode()
                    + " tve=" + (engine != null) + " tracks=" + choices.size());
            turnOff();
            missingSource = true;
        }
        stateChanged.run();
        return false;
    }

    void cancelRecovery() {
        speechController.cancelRecovery(pct -> speechModelDownloadPercent = pct);
    }

    private void cancelSpeechModelDownload() {
        speechController.cancelSpeechModelDownload(pct -> speechModelDownloadPercent = pct);
    }

    private void cancelOcrModelDownload() {
        screenController.cancelOcrModelDownload(pct -> ocrModelDownloadPercent = pct);
    }

    private boolean ocrModelReady() {
        ocrModelDownloadFailed = false;
        return screenController.ocrModelReady(source(),
                pct -> {
                    ocrModelDownloadPercent = pct;
                    stateChanged.run();
                },
                () -> {
                    if (enabled && mode() == 3) enable();
                    else stateChanged.run();
                },
                () -> {
                    ocrModelDownloadFailed = true;
                    stateChanged.run();
                });
    }

    private void recognizeScreen() {
        if (!BuildFlags.LOCAL_AI || !captionWorkAllowed() || engine == null) return;
        reset();
        tve.engine.android.TVERenderClockSnapshot clock = engine.currentRenderClock();
        JSONObject key = fields("attempt", attempt, "session", engine.getSessionGeneration(),
                "epoch", clock.getSessionId(), "source_revision", clock.getSourceRevision(),
                "track", 3, "generation", ++generation);
        binding = key;
        detected = "auto".equals(source()) ? "" : source();
        // Queue the timeline bind before configuring translation on WORKER.
        screenController.recognizeScreen(engine, key, source(), ocrRegion(), output -> {
            if (binding != key) return;
            display(output);
        });
        translation.bind(key);
    }

    private void startCompanionOcr() {
        if (!ocrCompanion() || mode() == 3) {
            screenController.stopCompanionOcr();
            return;
        }
        screenController.startCompanionOcr(engine, binding, source(), () -> binding,
                translation::active, translation::service, this::effectiveTarget, this::top);
    }

    int snapshotKey() { return screenController.snapshotKey(); }
    void setSnapshotKey(int key) { screenController.setSnapshotKey(key); }
    boolean hasSnapshotBubbles() { return screenController.hasSnapshotBubbles(); }
    void dismissSnapshotBubbles() { screenController.dismissSnapshotBubbles(); }

    void translateCurrentScreen() {
        screenController.translateCurrentScreen(engine, translationFeatureEnabled(),
                this::source, this::effectiveTarget, translation, this::preferredBackend,
                this::ocrModelReady, () -> stateChanged.run());
    }

    private boolean speechModelReady(String language) {
        return speechController.speechModelReady(language, translation,
                pct -> {
                    speechModelDownloadPercent = pct;
                    stateChanged.run();
                },
                () -> {
                    if (!enabled || !captionWorkAllowed() || engine == null) return;
                    enable();
                },
                () -> {
                    if (!enabled || !captionWorkAllowed() || engine == null) return;
                    if (engine.getRequiresCaptionStartup()) {
                        translation.failStartup("caption-start-recognition");
                    }
                    turnOff();
                    speechModelDownloadFailed = true;
                    speechController.setSpeechFailed(true);
                    stateChanged.run();
                });
    }

    void resumeSpeech() {
        speechController.resumeSpeech(() -> engine, this::captionWorkAllowed, this::recognize, () -> {
            if (engine != null && engine.getRequiresCaptionStartup()) {
                translation.failStartup("caption-start-recognition");
            }
            if (enabled) turnOff();
            else cancelRecovery();
            speechController.setSpeechFailed(true);
            stateChanged.run();
        });
    }

    // Only the owner creating a new player can arm a caption delay.
    void prearmSpeechStartup(TVEnginePlayer player) {
        // A saved speech-only or remembered speech-translation selection needs no
        // track discovery. Bind the pending language before play so the first
        // preview buffer is used without a fake-start restart.
        if (engine == player && settings.pendingRestoreTranslate && translationFeatureEnabled()
                && !translation.active() && !enabled && !speechController.hasPendingLanguage()
                && (mode() == 2 || (mode() == 0 && settings.rememberedSpeechPreferred()))
                && speechModelReady(source())) {
            try {
                TranslationVault store = translation.store(stage.getContext());
                TranslationService.Backend choice = preferredBackend(store);
                translation.activate(store, choice, effectiveTarget(), layout());
                boolean wantStandalone = settings.pendingRestoreEnabled;
                settings.pendingRestoreTranslate = false;
                settings.pendingRestoreEnabled = false;
                standaloneRequested = wantStandalone;
                enabled = true;
                String tag = "zh".equals(source()) ? "zh-Hans" : source();
                if (!SpeechCaptions.LANGUAGES.contains(tag)) tag = "auto";
                speechController.setPendingLanguage(tag);
                logInfo("prearm_startup lang=" + tag + " mode=" + mode());
            } catch (Exception ignored) {
                // Fall back to regular restoreSelection() after playback starts.
            }
        } else if (engine == player && mode() == 2 && settings.pendingRestoreEnabled
                && !settings.pendingRestoreTranslate && subtitlesFeatureEnabled()
                && !translation.active() && !enabled && !speechController.hasPendingLanguage()) {
            restoreSelection();
        }
    }

    SpeechModelWarmup.Target speechModelGateTarget() {
        boolean wantsSpeech = (translationFeatureEnabled() && translation.active() && speechController.hasPendingLanguage())
                || (!translation.active() && subtitlesFeatureEnabled() && speechController.hasPendingLanguage());
        if (!wantsSpeech) return null;
        android.content.Context ctx = stage.getContext();
        if (RemoteAsrClient.Config.load(ctx).isReady()) return null;
        GgufAsrClient.Pack gguf = GgufAsrClient.active(ctx);
        if (gguf != null && gguf.installed(ctx) && !SpeechModelWarmup.isWarm(gguf.id)) {
            return new SpeechModelWarmup.Target(gguf);
        }
        OnnxAsrModelStore.Pack onnx = OnnxAsrModelStore.selected(ctx);
        if (onnx != null && onnx.installed(ctx) && !SpeechModelWarmup.isWarm(onnx.id)) {
            return new SpeechModelWarmup.Target(onnx);
        }
        return null;
    }

    boolean wantsCaptionStartup() {
        return translation.active() && speechController.hasPendingLanguage();
    }

    void applySpeechPreroll(TVEnginePlayer player) {
        boolean translate = wantsCaptionStartup();
        boolean recognize = !translation.active() && subtitlesFeatureEnabled()
                && speechController.hasPendingLanguage();
        // The automatic deadline is distinct from an explicit media delay.
        player.setRequiresCaptionStartup(translate);
        player.setAudioPrerollMs(0);
        player.setCaptionStartupMs(translate ? 10_000 : recognize ? 750 : 0);
    }

    static final class Timing {
        final boolean hasAudio, subtitlesReady;

        Timing(boolean hasAudio, boolean subtitlesReady) {
            this.hasAudio = hasAudio;
            this.subtitlesReady = subtitlesReady;
        }
    }

    int programmeDelayMs() {
        return engine == null ? 0 : Math.max(0, engine.getAudioPrerollMs());
    }

    Timing translationTiming() {
        return speechController.translationTiming(engine, binding, translation);
    }

    void recognize(String language) {
        if ((!BuildFlags.LOCAL_AI && !RemoteAsrClient.Config.load(stage.getContext()).isReady())
                || !captionWorkAllowed() || engine == null
                || !SpeechCaptions.LANGUAGES.contains(language)) {
            if (engine != null && engine.getRequiresCaptionStartup()) {
                translation.failStartup("caption-start-recognition");
            }
            return;
        }
        if (!speechModelReady(language)) return;
        reset();
        tve.engine.android.TVERenderClockSnapshot clock = engine.currentRenderClock();
        JSONObject key = fields("attempt", attempt, "session", engine.getSessionGeneration(),
                "epoch", clock.getSessionId(), "source_revision", clock.getSourceRevision(),
                "track", SpeechCaptions.LANGUAGES.indexOf(language), "generation", ++generation);
        binding = key;
        speechController.startRecognition(engine, key, language, () -> binding,
                this::display,
                lang -> {
                    if (!detected.equals(lang)) {
                        detected = lang;
                        stateChanged.run();
                    }
                },
                failed -> {
                    RemoteAsrClient.ErrorKind remoteErr = failed
                            ? speechController.remoteErrorKind() : RemoteAsrClient.ErrorKind.NONE;
                    if (failed && engine != null && engine.getRequiresCaptionStartup()
                            && engine.getState() == TVEnginePlayer.State.PREPARING) {
                        translation.failStartup("caption-start-recognition");
                    }
                    reset();
                    if (failed && enabled) turnOff();
                    speechController.setSpeechFailed(failed);
                    if (failed && remoteErr != RemoteAsrClient.ErrorKind.NONE && onRuntimeNotice != null) {
                        int noticeRes = switch (remoteErr) {
                            case AUTH -> R.string.caption_error_remote_asr_auth;
                            case QUOTA -> R.string.caption_error_remote_asr_quota;
                            case ENDPOINT -> R.string.caption_error_remote_asr_endpoint;
                            case DISCONNECTED -> R.string.caption_error_remote_asr_disconnected;
                            case NONE -> 0;
                        };
                        if (noticeRes != 0) onRuntimeNotice.accept(noticeRes);
                    }
                    stateChanged.run();
                    if (!failed) {
                        speechController.setPendingLanguage(language);
                        resumeSpeech();
                    }
                },
                translation::acceptEager,
                translation);
        if (ocrCompanion()) startCompanionOcr();
    }

    void attach(TVEnginePlayer engine, long attempt, String agent) {
        this.engine = engine;
        // Speech decoding competes for CPU even without translation delay.
        int sourceMode = mode();
        engine.setSpeechPreviewRequested(subtitlesFeatureEnabled() &&
                (sourceMode == 2 || (sourceMode == 0 && settings.pendingRestoreEnabled)));
        this.attempt = attempt;
        this.agent = agent;
    }

    void attach(MediaPlayer p, long id) { player = p; attempt = id; }

    static final class Track {
        final int index;
        final String language, code;
        String identifier() { return index + ":" + language; }
        final long attempt;
        final String descriptor;
        final long session, revision, epoch;
        Track(int index, String name, long attempt, String raw, long session, JSONObject options) {
            this.index = index;
            language = name;
            JSONArray codes = options.optJSONArray("caption_languages");
            code = codes == null ? "und" : codes.optString(index, "und");
            this.attempt = attempt;
            descriptor = raw;
            this.session = session;
            revision = options.optLong("caption_revision");
            epoch = options.optLong("caption_epoch");
        }
        Track(int index, String language, long attempt) {
            this.index = index;
            descriptor = null;
            session = revision = epoch = 0;
            this.language = language;
            code = language;
            this.attempt = attempt;
        }
        String label(Locale locale) {
            if (descriptor != null) return language;
            Locale lang = Locale.forLanguageTag(language);
            String name = lang.getDisplayName(locale);
            return (name.isEmpty() ? language : name) + "  ·  " + (index + 1);
        }
    }

    List<Track> tracks() {
        List<Track> choices = new ArrayList<>();
        if (!captionWorkAllowed()) return choices;
        if (engine != null) {
            String raw = engine.subtitleSource();
            if (raw == null) return choices;
            try {
                JSONObject result = core.request("kind", "subtitleOptions", "source", raw);
                JSONArray names = result.optJSONArray("caption_names");
                for (int i = 0; names != null && i < names.length(); i++)
                    choices.add(new Track(i, names.optString(i), attempt, raw, engine.getSessionGeneration(), result));
            } catch (IllegalStateException ignored) {}
            return choices;
        }
        if (player == null) return choices;
        try {
            MediaPlayer.TrackInfo[] tracks = player.getTrackInfo();
            for (int i = 0; i < tracks.length; ++i) {
                if (tracks[i].getTrackType() != TYPE) continue;
                String language = tracks[i].getLanguage();
                choices.add(new Track(i, language == null ? "und" : language, attempt));
            }
        } catch (RuntimeException ignored) { }
        return choices;
    }

    int selected() { return selected; }
    boolean top() { return settings.top(); }
    void flipPosition() {
        settings.flipTop();
        renderer.onPositionFlipped(top(), isReverseLayout());
    }
    void lifted(boolean value) { renderer.lifted(value, top()); }
    void refreshStyle() { renderer.refreshStyle(top(), isReverseLayout()); }

    Long displayedCaptionErrorUs() { return renderer.displayedCaptionErrorUs(); }
    Long audioPresentationErrorUs() {
        return translation.active() && engine != null ? engine.audioPresentationErrorUs() : null;
    }

    boolean choose(Track track) {
        if (track != null && (!captionWorkAllowed() || attempt != track.attempt)) return false;
        if (engine != null) {
            if (track == null) { reset(); return true; }
            if (track.descriptor == null || track.session != engine.getSessionGeneration()
                    || track.revision != engine.currentRenderClock().getSourceRevision()) return false;
            if (reader != null && selected == track.index && binding != null
                    && binding.optLong("source_revision") == track.revision
                    && binding.optLong("epoch") == track.epoch) return true;
            reset();
            selected = track.index;
            JSONObject key = fields("attempt", attempt, "session", track.session, "epoch", track.epoch,
                    "source_revision", track.revision, "track", selected, "generation", ++generation);
            binding = key;
            reader = new EngineCaptions(core, engine, WORKER, key, track.descriptor, agent,
                    output -> { if (binding == key) display(output); },
                    () -> {
                        if (binding != key) return;
                        if (enabled) { turnOff(); missingSource = true; stateChanged.run(); }
                        else reset();
                    },
                    reason -> {
                        if (binding != key) return;
                        boolean isPinned = pin(tracks()) >= 0;
                        logWarn("track_unusable index=" + track.index + " reason=" + reason
                                + " mode=" + mode() + " pinned=" + isPinned);
                        unusableEngineTracks.add(track.index);
                        settings.saveUnusableTracks(unusableEngineTracks);
                        reset();
                        if (mode() == 0 && !isPinned && enabled && captionWorkAllowed()) {
                            enable();
                        } else if (enabled) {
                            turnOff();
                            missingSource = true;
                            stateChanged.run();
                        }
                    });
            translation.bind(key);
            reader.run();
            return true;
        }
        if (player == null) return false;
        if (track != null && selected == track.index) return true;
        int old = selected;
        reset();
        try {
            player.setOnTimedTextListener(null);
            if (old >= 0) player.deselectTrack(old);
            if (track == null) return true;
            long token = ++generation;
            selected = track.index;
            language = track.language;
            JSONObject key = fields("attempt", attempt, "session", attempt, "epoch", 0,
                    "source_revision", 0, "track", selected, "generation", token);
            binding = key;
            WORKER.execute(() -> request(fields("binding", key, "action", "bind")));
            translation.bind(key);
            player.setOnTimedTextListener((p, text) -> {
                if (p == player && binding == key) receive(text == null ? "" : text.getText());
            });
            player.selectTrack(selected);
            return true;
        } catch (RuntimeException failure) {
            reset();
            return false;
        }
    }

    private JSONObject request(JSONObject event) {
        return requestTimeline(core, event);
    }

    // Retirement is reported once, on the request that caused it. A cue can
    // disappear before a clock reply changes the visible rows.
    static JSONObject requestTimeline(Core core, JSONObject event) {
        JSONObject output;
        try { output = core.request("kind", "subtitles", "input", event); }
        catch (IllegalStateException e) { return null; }
        JSONArray drops = output.optJSONArray("speech_drops");
        if (drops == null) return output;
        JSONObject key = event.optJSONObject("binding");
        for (int i = 0; i < drops.length(); ++i) {
            JSONObject drop = drops.optJSONObject(i);
            if (drop == null || key == null) continue;
            AppLogStore.record("CAPTION", "speech_drop stage=timeline reason=" + drop.optString("reason")
                    + " epoch=" + key.optLong("epoch") + " rev=" + key.optLong("source_revision")
                    + " cue_id=" + drop.optLong("cue_id") + " cue_revision=" + drop.optLong("cue_revision")
                    + " start_us=" + drop.optLong("start_us") + " end_us=" + drop.optLong("end_us")
                    + " clock_us=" + drop.optLong("clock_us", -1) + " deadline_us=" + drop.optLong("deadline_us"));
        }
        return output;
    }

    // At most one text job plus the newest replacement, including a pending clear.
    private void receive(String text) {
        lastText = text == null || text.length() > 4096 ? "" : text;
        ++callback;
        translation.cancel();
        renderer.beginNativeCue(!lastText.isEmpty());
        repaintSnapshot();
    }

    private void repaintSnapshot() {
        ++sequence;
        if (!busy) submit();
    }

    private void submit() {
        if (binding == null || reader != null || speechController.isActive()) return;
        busy = true;
        long serial = sequence;
        JSONObject key = binding;
        JSONObject event = fields("action", "snapshot", "binding", key, "sequence", serial, "callback", callback,
                "primary", fields("text", lastText, "language", language));
        WORKER.execute(() -> {
            JSONObject result = request(event);
            main.post(() -> {
                busy = false;
                if (binding != key || sequence != serial) { submit(); return; }
                display(result);
            });
        });
    }

    private void display(JSONObject output) {
        renderer.display(output, engine, binding, translation, top(), isReverseLayout());
    }

    void suspend() {
        if (speechController.hasPendingLanguage() || reader != null || speechController.isActive()) reset();
        else if (binding != null) receive("");
    }

    void detach() { detach(false); }

    void detach(boolean recovering) {
        setInPlaceTranslationHold(false);
        String savedLanguage = recovering
                ? (speechController.hasPendingLanguage() ? speechController.pendingLanguage() : speechLanguage())
                : null;
        if (!recovering) {
            unusableEngineTracks.clear();
            unusableEngineTracks.addAll(settings.loadUnusableTracks());
        }
        if (player != null && binding != null) {
            try { player.setOnTimedTextListener(null); } catch (RuntimeException ignored) {}
        }
        reset();
        if (savedLanguage != null && !savedLanguage.isEmpty()) speechController.setPendingLanguage(savedLanguage);
        detected = "";
        player = null;
        engine = null;
        agent = "";
    }

    static final class Readiness {
        enum State { READY, CHECKING, NOT_READY }
        final State state;
        final int labelRes;
        final boolean needsTranslationSetup;
        final String lanAsrEndpoint;
        final String lanTranslationEndpoint;

        Readiness(State state, int labelRes, boolean needsTranslationSetup,
                  String lanAsrEndpoint, String lanTranslationEndpoint) {
            this.state = state;
            this.labelRes = labelRes;
            this.needsTranslationSetup = needsTranslationSetup;
            this.lanAsrEndpoint = lanAsrEndpoint;
            this.lanTranslationEndpoint = lanTranslationEndpoint;
        }
    }

    boolean wantsAutoTranslationStartup() {
        return translationFeatureEnabled() && (translation.active() || settings.pendingRestoreTranslate);
    }

    boolean wantsAutoSubtitlesStartup() {
        return subtitlesFeatureEnabled() && (standaloneActive() || settings.pendingRestoreEnabled);
    }

    Readiness evaluateReadiness(boolean translating) {
        android.content.Context ctx = stage.getContext();
        int m = mode();
        boolean hasStreamTracks = m != 2 && m != 3 && !tracks().isEmpty();
        String lanAsr = null;
        String lanTranslation = null;

        if (!hasStreamTracks) {
            if (m == 3) {
                boolean ocrReady = false;
                if (BuildFlags.LOCAL_AI) {
                    for (OcrModelStore.Pack pack : OcrModelStore.Pack.values()) {
                        if (pack.installed(ctx)) { ocrReady = true; break; }
                    }
                }
                if (ocrModelDownloadPercent >= 0) {
                    return new Readiness(Readiness.State.CHECKING, R.string.caption_readiness_checking, false, null, null);
                }
                if (!ocrReady) {
                    return new Readiness(Readiness.State.NOT_READY, R.string.caption_readiness_ocr_missing, false, null, null);
                }
            } else {
                RemoteAsrClient.Config remote = RemoteAsrClient.Config.load(ctx);
                if (remote.enabled) {
                    if (!remote.isReady()) {
                        return new Readiness(Readiness.State.NOT_READY, R.string.caption_readiness_remote_asr_unconfigured, false, null, null);
                    }
                    String host = android.net.Uri.parse(remote.endpoint).getHost();
                    if (RemoteAsrClient.Config.isLanHost(host)) {
                        lanAsr = remote.endpoint;
                    }
                } else {
                    if (speechModelDownloadPercent >= 0) {
                        return new Readiness(Readiness.State.CHECKING, R.string.caption_readiness_checking, false, null, null);
                    }
                    boolean localAsrReady = false;
                    if (BuildFlags.LOCAL_AI) {
                        GgufAsrClient.Pack gguf = GgufAsrClient.active(ctx);
                        OnnxAsrModelStore.Pack onnx = OnnxAsrModelStore.selected(ctx);
                        localAsrReady = (gguf != null && gguf.installed(ctx))
                                || (onnx != null && onnx.installed(ctx))
                                || SpeechModelStore.active(ctx).installed(ctx);
                    }
                    if (!localAsrReady) {
                        return new Readiness(Readiness.State.NOT_READY, R.string.caption_readiness_speech_missing, false, null, null);
                    }
                }
            }
        }

        if (translating) {
            TranslationVault store = translation.store(ctx);
            TranslationService.Backend choice = preferredBackend(store);
            if (choice == TranslationService.Backend.OFFLINE) {
                if (!BuildFlags.LOCAL_AI || !OfflineTranslator.ready(ctx)) {
                    return new Readiness(Readiness.State.NOT_READY, R.string.caption_readiness_translation_missing, true, null, null);
                }
            } else if (choice != TranslationService.Backend.FREE) {
                try {
                    TranslationService probe = TranslationService.configured(store, choice, effectiveTarget());
                    try {
                        if (probe.isLanEndpoint()) {
                            lanTranslation = probe.endpoint();
                        }
                    } finally {
                        probe.retire();
                    }
                } catch (Exception unavailable) {
                    return new Readiness(Readiness.State.NOT_READY, R.string.caption_readiness_translation_unconfigured, true, null, null);
                }
            }
        }

        if (lanAsr != null || lanTranslation != null) {
            return new Readiness(Readiness.State.CHECKING, R.string.caption_readiness_checking, false, lanAsr, lanTranslation);
        }
        return new Readiness(Readiness.State.READY,
                translating ? R.string.caption_readiness_translation_ready : R.string.caption_readiness_ready,
                false, null, null);
    }

    static int probeLanAsr(String rawUrl, int timeoutMs) {
        if (!probeLanTcp(rawUrl, timeoutMs)) return R.string.caption_readiness_remote_asr_unreachable;
        try {
            java.net.URL base = new java.net.URL(rawUrl);
            java.net.URL health = new java.net.URL(base.getProtocol(), base.getHost(), base.getPort(), "/health");
            java.net.HttpURLConnection conn = (java.net.HttpURLConnection) health.openConnection();
            try {
                conn.setInstanceFollowRedirects(false);
                conn.setConnectTimeout(timeoutMs);
                conn.setReadTimeout(timeoutMs);
                conn.setRequestMethod("GET");
                int code = conn.getResponseCode();
                if (code == 401 || code == 403) return R.string.caption_error_remote_asr_auth;
                if (code >= 500) return R.string.caption_readiness_remote_asr_unreachable;
                if (code == 404) {
                    java.io.InputStream err = conn.getErrorStream();
                    if (err != null) {
                        byte[] buf = new byte[256];
                        int n = err.read(buf);
                        if (n > 0) {
                            String body = new String(buf, 0, n, java.nio.charset.StandardCharsets.UTF_8);
                            if (body.toLowerCase(java.util.Locale.ROOT).contains("translation")) {
                                return R.string.caption_error_remote_asr_endpoint;
                            }
                        }
                    }
                }
            } finally {
                conn.disconnect();
            }
        } catch (Exception ignored) {
            return R.string.caption_readiness_remote_asr_unreachable;
        }
        return 0;
    }

    static boolean probeLanTranslation(String rawUrl, int timeoutMs) {
        if (!probeLanTcp(rawUrl, timeoutMs)) return false;
        try {
            java.net.URL base = new java.net.URL(rawUrl);
            java.net.URL health = new java.net.URL(base.getProtocol(), base.getHost(), base.getPort(), "/health");
            java.net.HttpURLConnection conn = (java.net.HttpURLConnection) health.openConnection();
            try {
                conn.setInstanceFollowRedirects(false);
                conn.setConnectTimeout(timeoutMs);
                conn.setReadTimeout(timeoutMs);
                conn.setRequestMethod("GET");
                int code = conn.getResponseCode();
                return code < 500;
            } finally {
                conn.disconnect();
            }
        } catch (Exception ignored) {
            return false;
        }
    }

    static boolean probeLanTcp(String rawUrl, int timeoutMs) {
        if (rawUrl == null || rawUrl.isEmpty()) return false;
        try {
            java.net.URL u = new java.net.URL(rawUrl);
            String host = u.getHost();
            if (host == null || host.isEmpty()) return false;
            int port = u.getPort();
            if (port <= 0) port = "https".equalsIgnoreCase(u.getProtocol()) ? 443 : 80;
            try (java.net.Socket socket = new java.net.Socket()) {
                socket.connect(new java.net.InetSocketAddress(host, port), timeoutMs);
                return true;
            }
        } catch (Exception ignored) {
            return false;
        }
    }

    private void reset() {
        translation.unbind();
        cancelRecovery();
        speechController.stop();
        screenController.stopAll();
        if (reader != null) reader.stop();
        reader = null;
        JSONObject key = binding;
        binding = null;
        selected = -1;
        lastText = "";
        renderer.reset();
        if (key != null) WORKER.execute(() -> request(fields("binding", key, "action", "close")));
    }
}
