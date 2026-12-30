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
        translation.serviceTime = speechController::recordServiceTime;
        translation.measuredSpeech = (onset, completed) ->
                speechController.onMeasuredSpeech(onset, completed, engine, delay(), translation);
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
    int delay() { return settings.delay(); }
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
            boolean delayed = engine != null && engine.getAudioPrerollMs() > 0;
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
        if (engine != null) engine.setAudioPrerollMs(0);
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
            if (translation.active() && needsSpeechDelay()) {
                String previous = speechController.pendingLanguage();
                speechController.setPendingLanguage(tag);
                if (restartForCaptionDelay.test(attempt)) {
                    logInfo("plan route=speech_delay_restart lang=" + tag
                            + " delay_ms=" + delay());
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

    private boolean needsSpeechDelay() {
        int wanted = delay();
        int applied = engine.getAudioPrerollMs();
        return wanted < 0 ? applied == 0 && engine.getCaptionStartupMs() == 0 : wanted > 0 && wanted != applied;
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
                    turnOff();
                    speechModelDownloadFailed = true;
                    speechController.setSpeechFailed(true);
                    stateChanged.run();
                });
    }

    void resumeSpeech() {
        speechController.resumeSpeech(() -> engine, this::captionWorkAllowed, this::recognize, () -> {
            if (enabled) turnOff();
            else cancelRecovery();
            speechController.setSpeechFailed(true);
            stateChanged.run();
        });
    }

    // Only the owner creating a new player can arm a caption delay.
    void configureSpeechStartup(TVEnginePlayer player) {
        // A saved speech-only selection needs no track discovery. Bind the
        // pending language before play so the first preview can be consumed.
        if (engine == player && mode() == 2 && settings.pendingRestoreEnabled
                && !settings.pendingRestoreTranslate && subtitlesFeatureEnabled()
                && !translation.active() && !enabled && !speechController.hasPendingLanguage()) {
            restoreSelection();
        }
        int manual = speechPrerollMs();
        boolean translate = translation.active() && delay() < 0 && manual > 0;
        boolean recognize = !translation.active() && subtitlesFeatureEnabled()
                && speechController.hasPendingLanguage();
        // The automatic deadline is distinct from an explicit media delay.
        player.setAudioPrerollMs(translate ? 0 : manual);
        player.setCaptionStartupMs(translate ? Math.min(5000, manual) : recognize ? 750 : 0);
    }

    int speechPrerollMs() {
        return speechController.speechPrerollMs(translationFeatureEnabled(), translation, delay());
    }

    static final class Timing {
        final boolean hasAudio, subtitlesReady, delayReady;

        Timing(boolean hasAudio, boolean subtitlesReady, boolean delayReady) {
            this.hasAudio = hasAudio;
            this.subtitlesReady = subtitlesReady;
            this.delayReady = delayReady;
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
                || !SpeechCaptions.LANGUAGES.contains(language)) return;
        if (!speechModelReady(language)) return;
        reset();
        tve.engine.android.TVERenderClockSnapshot clock = engine.currentRenderClock();
        JSONObject key = fields("attempt", attempt, "session", engine.getSessionGeneration(),
                "epoch", clock.getSessionId(), "source_revision", clock.getSourceRevision(),
                "track", SpeechCaptions.LANGUAGES.indexOf(language), "generation", ++generation);
        binding = key;
        speechController.startRecognition(engine, key, language, delay() < 0, () -> binding,
                this::display,
                lang -> {
                    if (!detected.equals(lang)) {
                        detected = lang;
                        stateChanged.run();
                    }
                },
                failed -> {
                    reset();
                    if (failed && enabled) turnOff();
                    speechController.setSpeechFailed(failed);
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
        String savedLanguage = recovering
                ? (speechController.hasPendingLanguage() ? speechController.pendingLanguage() : speechLanguage())
                : null;
        if (!recovering) unusableEngineTracks.clear();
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
