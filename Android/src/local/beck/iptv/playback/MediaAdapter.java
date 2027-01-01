package local.beck.iptv;

import android.media.MediaPlayer;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.os.*;
import android.view.*;
import android.widget.FrameLayout;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.BiConsumer;
import org.json.JSONObject;
import tve.engine.core.TVEPlaybackDiagnostics;

// Owns native resources only. The core decides when an attempt starts and ends.
final class MediaAdapter {
    interface PlaybackEvents { void accept(long attempt, String event, long observedAt, String failureCode); }
    private static final long WATCHDOG_POLL_MS = 150;
    private static final long OUTPUT_REPORT_MS = 450;
    private static final long SPEECH_MODEL_GATE_TIMEOUT_MS = 120_000L;
    private static final ExecutorService RELEASER = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "iptv-media-release");
        t.setDaemon(true);
        return t;
    });
    final SourceCaptions captions;
    private final SourceVault vault;
    private final ViewGroup stage;
    private final PlaybackEvents events;
    private final BiConsumer<Long, Integer> presentation;
    private final Handler main = new Handler(Looper.getMainLooper());
    private Attempt current;
    private boolean resumed;
    private final Runnable focusLost;
    private final java.util.function.Consumer<Boolean> buffering;
    private final AudioManager audio;
    private final AudioAttributes attributes = new AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MOVIE).build();

    void setResumed(boolean value) {
        resumed = value;
        if (!value) captions.cancelRecovery();
        if (current == null) return;
        if (value) current.advance();
        else {
            current.hold();
            current.abandonFocus();
        }
    }

    MediaAdapter(Core core, SourceVault vault, ViewGroup stage, Runnable focusLost,
                 java.util.function.Consumer<Boolean> buffering, PlaybackEvents events,
                 BiConsumer<Long, Integer> presentation) {
        captions = new SourceCaptions(core, stage);
        captions.onRuntimeNotice = noticeRes -> main.post(() -> {
            Attempt active = current;
            if (active != null && noticeRes != 0) {
                events.accept(active.id, "captionReadinessFailed", SystemClock.elapsedRealtime(), String.valueOf(noticeRes));
            }
        });
        this.focusLost = focusLost;
        this.buffering = buffering;
        audio = (AudioManager) stage.getContext().getSystemService(android.content.Context.AUDIO_SERVICE);
        this.vault = vault;
        this.stage = stage;
        this.events = events;
        this.presentation = presentation;
        captions.translation.startupFailed = phase -> {
            Attempt attempt = current;
            if (attempt == null || attempt.engine == null) return;
            var player = attempt.engine.player();
            long session = player.getSessionGeneration();
            main.post(() -> {
                if (current == attempt && player.getSessionGeneration() == session
                        && ((attempt.firstOutput < 0 && player.getRequiresCaptionStartup())
                                || captions.isInPlaceTranslationHold())) {
                    // Release the same host so already buffered media and captions can play.
                    attempt.trace("caption-start-released stage=" + phase);
                    player.captionStartupReady(session);
                    if (captions.isInPlaceTranslationHold()) {
                        player.setRequiresCaptionStartup(false);
                        captions.setInPlaceTranslationHold(false);
                    }
                }
            });
        };
    }

    int source(long id) { return current != null && current.id == id ? current.slot : 0; }

    String diagnostics(long id) {
        return current != null && current.id == id ? current.summary() : "";
    }

    void start(long id, boolean tve, String address, int slot, String credential, String agentRef) {
        if (current != null) {
            Attempt stale = current;
            current = null;
            AppLogStore.record("ADAPTER", "start_overlap stale=" + stale.id + " next=" + id);
            captions.detach(resumed);
            stale.close(() -> {});
        }
        current = new Attempt(id, address, slot, tve);
        if (!resumed) current.hold();
        main.postDelayed(current, WATCHDOG_POLL_MS);
        if (credential == null && agentRef == null) current.attach();
        else current.resolve(credential, agentRef);
    }

    void release(long id) {
        if (current == null || current.id != id) return;
        Attempt previous = current;
        current = null;
        captions.detach(resumed);
        previous.close(() -> events.accept(id, "released", SystemClock.elapsedRealtime(), null));
    }

    boolean skipSpeechModelWait() {
        if (current == null || !current.waitingForSpeechModel) return false;
        current.skipSpeechModelWait();
        return true;
    }

    static String mediaError(int what, int extra) {
        if (what == MediaPlayer.MEDIA_ERROR_SERVER_DIED) return "server-died";
        return switch (extra) {
            case MediaPlayer.MEDIA_ERROR_IO -> "io";
            case MediaPlayer.MEDIA_ERROR_MALFORMED -> "malformed";
            case MediaPlayer.MEDIA_ERROR_UNSUPPORTED -> "unsupported";
            case MediaPlayer.MEDIA_ERROR_TIMED_OUT -> "timeout";
            default -> "unknown";
        };
    }

    // A live disconnect may also invoke onCompletion, even with no frames.
    static String completionCode(boolean rendered, int durationMs, int positionMs) {
        int tolerance = Math.min(1_000, durationMs / 10);
        return rendered && durationMs > 0 && positionMs > 0 && positionMs >= durationMs - tolerance
                ? "stream-complete" : "stream-ended";
    }

    static String setupFailureCode(String step, Throwable error) {
        if (error instanceof java.net.UnknownHostException) return "network-dns";
        if (error instanceof java.net.NoRouteToHostException) return "network-no-route";
        if (error instanceof java.net.ConnectException) return "network-connect";
        if (error instanceof java.net.SocketTimeoutException) return "network-timeout";
        if (error instanceof javax.net.ssl.SSLException) return "network-ssl";
        if (error instanceof java.io.IOException) return "io";
        if (error instanceof tve.engine.core.TVESourceException source) return source.getKind().name();
        return switch (step) {
            case "surface" -> "surface-lost";
            case "attach", "create" -> "player-error";
            default -> error instanceof IllegalStateException || error instanceof LinkageError
                    ? "player-error" : "unknown";
        };
    }

    // UI mode: 0 = auto, 1 = stereo, 2 = left channel, 3 = right channel.
    private int audioChannelMode = 0;

    int audioChannelMode() { return audioChannelMode; }

    void setAudioChannelMode(int mode) {
        audioChannelMode = Math.max(0, Math.min(3, mode));
        Attempt active = current;
        if (active != null && active.engine != null) {
            active.engine.player().setAudioChannelMode(audioChannelMode);
        }
    }

    // A separate SurfaceView per attempt prevents late frames from acknowledging the next line
    // while using hardware overlay zero-copy rendering on 32-bit boxes and projectors.
    private final class Attempt implements SurfaceHolder.Callback, Runnable {
        final long id;
        final int slot;
        final long began = SystemClock.elapsedRealtime();
        long firstOutput = -1, latestOutput = -1;
        String resolution = "direct";
        String address;
        String sourceAgent;
        final SurfaceView surfaceView;
        EngineSession engine;
        MediaPlayer player;
        boolean surfaceReady, bufferingActive;
        int lastPositionMs = -1;
        final View.OnLayoutChangeListener stageLayoutListener = (v, l, t, r, b, ol, ot, or, ob) -> {
            if ((r - l) != (or - ol) || (b - t) != (ob - ot)) fitVideo(r - l, b - t);
        };
        boolean output, rendering, prepared, started, held, enginePaused, waitingForSpeechModel;
        private Runnable modelGateTimeout;
        String pendingFailure;
        private long pendingOutputAt = -1;
        private long lastOutputReport = -1;
        Object request;
        AudioManager.OnAudioFocusChangeListener legacyFocusListener;
        boolean focused;
        int focusGeneration;

        private void trace(String detail) {
            AppLogStore.record(surfaceView == null ? "TVE" : "SYSTEM",
                    "attempt=" + id + " elapsedMS=" + (SystemClock.elapsedRealtime() - began) + " " + detail);
        }

        private void fail(String step, Throwable error) {
            if (current != this) return;
            trace("failed step=" + step + " cause=" + error.getClass().getSimpleName());
            reportFailure(setupFailureCode(step, error));
        }

        // The deferred error belongs to this attempt, including while audio focus is held.
        private void reportFailure(String code) {
            if (current != this) return;
            trace(("stream-complete".equals(code) ? "event=completed" : "event=failure") + " code=" + code + " held=" + held);
            if (held) {
                if (pendingFailure == null) pendingFailure = code;
                return;
            }
            if (engine != null && engine.player().getRequiresCaptionStartup() && firstOutput < 0
                    && (code == null || !code.startsWith("caption-start-"))) {
                String phase = captions.speechFailed() ? "caption-start-recognition"
                        : captions.translation.startupFailureCode();
                trace("caption-start-failed stage=" + phase + " cause=" + code);
            }
            events.accept(id, "failure", SystemClock.elapsedRealtime(), code);
        }

        private void observeOutput() {
            latestOutput = SystemClock.elapsedRealtime();
            if (firstOutput >= 0) return;
            firstOutput = latestOutput;
            trace("firstFrameMS=" + (firstOutput - began));
        }

        String summary() {
            long now = SystemClock.elapsedRealtime();
            String result = " elapsedMS=" + (now - began) + " firstFrameMS=" + (firstOutput < 0 ? -1 : firstOutput - began)
                    + " outputAgeMS=" + (latestOutput < 0 ? -1 : now - latestOutput)
                    + " prepared=" + prepared + " started=" + started + " focused=" + focused + " held=" + held;
            if (engine == null) return result + " surface=" + surfaceReady + " buffering=" + bufferingActive
                    + " positionMS=" + lastPositionMs + " size=" + videoWidth + "x" + videoHeight;
            var stats = engine.player().getPlaybackStats();
            return result + " gen=" + engine.player().getSessionGeneration() + " frames=" + stats.getVideoFrames()
                    + " dropped=" + stats.getDroppedVideoFrames() + " late=" + stats.getLateVideoFrames()
                    + " audioProgress=" + stats.getAudioProgressing();
        }

        @SuppressWarnings("deprecation")
        void abandonFocus() {
            if (request == null && legacyFocusListener == null) return;
            ++focusGeneration;
            focused = false;
            if (android.os.Build.VERSION.SDK_INT >= 26 && request instanceof AudioFocusRequest req) {
                audio.abandonAudioFocusRequest(req);
                request = null;
            } else if (legacyFocusListener != null) {
                audio.abandonAudioFocus(legacyFocusListener);
                legacyFocusListener = null;
            }
        }

        void hold() {
            captions.suspend();
            if (!held) {
                held = true;
                event("suspended");
            }
            pause();
        }

        void pause() {
            output = false;
            resetOutputReports();
            if (!started) return;
            started = false;
            if (engine != null) {
                enginePaused = true;
                engine.stop(null);
                engine = null;
                prepared = false;
                return;
            }
            try { player.pause(); } catch (IllegalStateException e) {
                if (pendingFailure == null) pendingFailure = "player-error";
            }
        }

        void advance() {
            if (current != this || !resumed || started || waitingForSpeechModel) return;
            if ((request != null || legacyFocusListener != null) && !focused) return;
            if (held) {
                held = false;
                event("resumed");
            }
            if (pendingFailure != null) {
                String code = pendingFailure;
                pendingFailure = null;
                reportFailure(code);
                return;
            }
            if (enginePaused && surfaceView == null && engine == null) {
                enginePaused = false;
                attach();
                return;
            }
            if (!prepared || (engine == null && !surfaceReady)) return;
            if (request == null && legacyFocusListener == null) {
                int generation = ++focusGeneration;
                int result;
                if (android.os.Build.VERSION.SDK_INT >= 26) {
                    AudioFocusRequest req = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                            .setAudioAttributes(attributes).setAcceptsDelayedFocusGain(true)
                            .setWillPauseWhenDucked(true)
                            .setOnAudioFocusChangeListener(change -> {
                                if (generation == focusGeneration) focusChanged(change);
                            }, main)
                            .build();
                    request = req;
                    result = audio.requestAudioFocus(req);
                } else {
                    legacyFocusListener = change -> main.post(() -> {
                        if (generation == focusGeneration) focusChanged(change);
                    });
                    result = requestLegacyFocus(legacyFocusListener);
                }
                trace("focusResult=" + result);
                if (result == AudioManager.AUDIOFOCUS_REQUEST_DELAYED) { hold(); return; }
                if (result != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) { focusLost.run(); return; }
                focused = true;
            }
            try {
                if (engine != null) {
                    captions.prearmSpeechStartup(engine.player());
                    boolean autoTranslating = captions.wantsAutoTranslationStartup();
                    boolean autoSubtitles = captions.wantsAutoSubtitlesStartup();
                    if (autoTranslating || autoSubtitles) {
                        SourceCaptions.Readiness readiness = captions.evaluateReadiness(autoTranslating);
                        if (readiness.state == SourceCaptions.Readiness.State.NOT_READY) {
                            trace("caption-readiness-not-ready res=" + readiness.labelRes);
                            captions.turnOff();
                            events.accept(id, "captionReadinessFailed", SystemClock.elapsedRealtime(), String.valueOf(readiness.labelRes));
                            launchEngineAfterGate();
                            return;
                        }
                        if (readiness.state == SourceCaptions.Readiness.State.CHECKING
                                && (readiness.lanAsrEndpoint != null || readiness.lanTranslationEndpoint != null)) {
                            waitingForSpeechModel = true;
                            trace("caption-readiness-lan-probe");
                            event("preparingSpeechModel");
                            final String asrUrl = readiness.lanAsrEndpoint;
                            final String trUrl = readiness.lanTranslationEndpoint;
                            Core.ASYNC.execute(() -> {
                                int failedRes = 0;
                                if (asrUrl != null) {
                                    failedRes = SourceCaptions.probeLanAsr(asrUrl, 1200);
                                }
                                if (failedRes == 0 && trUrl != null && !SourceCaptions.probeLanTranslation(trUrl, 1200)) {
                                    failedRes = R.string.caption_readiness_translation_unreachable;
                                }
                                final int noticeRes = failedRes;
                                main.post(() -> {
                                    if (current != this || !waitingForSpeechModel) return;
                                    waitingForSpeechModel = false;
                                    if (noticeRes != 0) {
                                        trace("caption-readiness-lan-failed res=" + noticeRes);
                                        captions.turnOff();
                                        events.accept(id, "captionReadinessFailed", SystemClock.elapsedRealtime(), String.valueOf(noticeRes));
                                        launchEngineAfterGate();
                                        return;
                                    }
                                    continueAfterReadinessGate();
                                });
                            });
                            return;
                        }
                    }
                    continueAfterReadinessGate();
                    return;
                }
                else player.start();
                started = true;
                trace("start-requested");
            } catch (RuntimeException | LinkageError e) { fail("start", e); }
        }

        void skipSpeechModelWait() {
            if (current != this || !waitingForSpeechModel) return;
            waitingForSpeechModel = false;
            if (modelGateTimeout != null) {
                main.removeCallbacks(modelGateTimeout);
                modelGateTimeout = null;
            }
            trace("speech-model-gate-skipped");
            captions.turnOff();
            SpeechModelWarmup.demoteToBackground();
            launchEngineAfterGate();
        }

        private void continueAfterReadinessGate() {
            if (current != this || engine == null || started || !resumed || !focused || held) return;
            if (captions.wantsCaptionStartup()) event("captionStartup");
            SpeechModelWarmup.Target gate = captions.speechModelGateTarget();
            if (gate != null) {
                waitingForSpeechModel = true;
                trace("speech-model-gate pack=" + gate.packId);
                event("preparingSpeechModel");
                if (modelGateTimeout != null) main.removeCallbacks(modelGateTimeout);
                modelGateTimeout = () -> {
                    if (current != this || !waitingForSpeechModel) return;
                    waitingForSpeechModel = false;
                    modelGateTimeout = null;
                    trace("speech-model-gate-timeout pack=" + gate.packId);
                    SpeechModelWarmup.markFailed(gate.packId);
                    SpeechModelWarmup.demoteToBackground();
                    captions.turnOff();
                    event("speechModelTimeout");
                    launchEngineAfterGate();
                };
                main.postDelayed(modelGateTimeout, SPEECH_MODEL_GATE_TIMEOUT_MS);
                SpeechModelWarmup.warmup(stage.getContext(), gate, false, ok -> main.post(() -> {
                    if (current != this || !waitingForSpeechModel) return;
                    waitingForSpeechModel = false;
                    if (modelGateTimeout != null) {
                        main.removeCallbacks(modelGateTimeout);
                        modelGateTimeout = null;
                    }
                    trace("speech-model-gate-done pack=" + gate.packId + " ok=" + ok);
                    if (!ok) {
                        captions.turnOff();
                        event("speechModelFailed");
                    }
                    launchEngineAfterGate();
                }));
                return;
            }
            launchEngineAfterGate();
        }

        private void launchEngineAfterGate() {
            if (current != this || engine == null || started || !resumed || !focused || held) return;
            try {
                captions.applySpeechPreroll(engine.player());
                if (engine.player().getRequiresCaptionStartup()
                        || engine.player().getAudioPrerollMs() > 0 || engine.player().getCaptionStartupMs() > 0) {
                    event("delayedStartup");
                }
                event("sourceStarted");
                engine.play(address, traceRoute());
                captions.resumeSpeech();
                started = true;
                trace("start-requested");
            } catch (RuntimeException | LinkageError e) { fail("start", e); }
        }

        @SuppressWarnings("deprecation")
        private int requestLegacyFocus(AudioManager.OnAudioFocusChangeListener listener) {
            return audio.requestAudioFocus(listener, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN);
        }

        void focusChanged(int change) {
            if (current != this || (request == null && legacyFocusListener == null)) return;
            trace("focusChange=" + change);
            focused = change == AudioManager.AUDIOFOCUS_GAIN;
            if (change == AudioManager.AUDIOFOCUS_LOSS) focusLost.run();
            else if (focused) advance();
            else hold();
        }

        Attempt(long id, String address, int slot, boolean tve) {
            surfaceView = tve ? null : new SurfaceView(stage.getContext());
            this.slot = slot;
            this.id = id;
            this.address = address;
        }

        void resolve(String credentialRef, String agentRef) {
            String streamId = address;
            String lookupRef = credentialRef != null ? credentialRef : agentRef;
            boolean needsStream = credentialRef != null;
            resolution = needsStream ? "panel" : "source";
            trace("resolve mode=" + resolution);
            Core.ASYNC.execute(() -> {
                try {
                    JSONObject stored = vault.read(lookupRef);
                    String url = needsStream ? LiveSources.stream(stored, streamId)
                            : LiveSources.playableUrl(stored, streamId);
                    String ua = stored.optString("user_agent", "");
                    main.post(() -> {
                        if (current != this) return;
                        trace("resolved mode=" + resolution + " rewritten=" + !streamId.equals(url));
                        address = url;
                        sourceAgent = ua;
                        attach();
                    });
                } catch (Exception e) {
                    if (needsStream) {
                        main.post(() -> fail("resolve", e));
                    } else {
                        main.post(() -> {
                            if (current != this) return;
                            resolution = "original-fallback";
                            trace("resolve-failed fallback=true cause=" + e.getClass().getSimpleName());
                            attach();
                        });
                    }
                }
            });
        }

        String agent() {
            String global = stage.getContext().getSharedPreferences("appearance", 0).getString("agent", "");
            return LiveSources.resolveUserAgent(sourceAgent, global);
        }

        private String traceRoute() {
            String ua = agent();
            String origin = !LiveSources.sanitizeUserAgent(sourceAgent).isEmpty() ? "source"
                    : !LiveSources.sanitizeUserAgent(stage.getContext().getSharedPreferences("appearance", 0)
                            .getString("agent", "")).isEmpty() ? "global" : "default";
            trace("route mode=" + resolution + " " + TVEPlaybackDiagnostics.address(address)
                    + " uaOrigin=" + origin + " ua=" + TVEPlaybackDiagnostics.fingerprint(ua)
                    + " appHeaders=" + (ua.isEmpty() ? "none" : "User-Agent"));
            return ua;
        }

        void attach() {
            if (surfaceView == null) {
                try {
                    engine = new EngineSession(id, stage, () -> { trace("surface-ready"); prepared = true; advance(); },
                            this::reportFailure, () -> {
                                output = current == this && started && resumed && focused;
                                if (output) observeOutput();
                            },
                            () -> {
                                output = false;
                                resetOutputReports();
                                event("recovering");
                                if (engine != null && engine.player().getAudioPrerollMs() > 0) event("delayedStartup");
                            }, notice -> {
                                if (current == this) presentation.accept(id, notice);
                            });
                    captions.attach(engine.player(), id, agent());
                    audioChannelMode = 0;
                    engine.player().setAudioChannelMode(0);
                    engine.attach(stage);
                    // Start network fetch in parallel with SurfaceView layout; TVEngine waits
                    // briefly for the Surface only when configuring the video MediaCodec.
                    prepared = true;
                    advance();
                } catch (RuntimeException | LinkageError e) { fail("attach", e); }
                return;
            }
            surfaceView.getHolder().addCallback(this);
            stage.addOnLayoutChangeListener(stageLayoutListener);
            stage.addView(surfaceView, new FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT, Gravity.CENTER));
            // Fetch metadata in parallel with the first layout. advance() still
            // requires a live surface, foreground and audio focus before start.
            prepare();
        }

        void event(String name) {
            event(name, SystemClock.elapsedRealtime());
        }

        private void event(String name, long observedAt) {
            if (current != this) return;
            if (!"tick".equals(name) && !"output".equals(name)) trace("event=" + name + " held=" + held);
            events.accept(id, name, observedAt, null);
        }

        public void run() {
            if (current != this) return;
            if (waitingForSpeechModel) {
                main.postDelayed(this, WATCHDOG_POLL_MS);
                return;
            }
            boolean frame = output;
            output = false;
            if (!frame && engine == null && rendering && started && resumed && focused && !bufferingActive && player != null) {
                try {
                    if (player.isPlaying()) {
                        int pos = player.getCurrentPosition();
                        if (pos > 0) {
                            frame = (pos != lastPositionMs);
                            lastPositionMs = pos;
                        } else {
                            frame = true;
                        }
                    }
                } catch (IllegalStateException ignored) {}
            }
            if (!held) {
                long now = SystemClock.elapsedRealtime();
                if (frame) {
                    if (engine == null) latestOutput = now;
                    pendingOutputAt = now;
                    if (lastOutputReport < 0 || now - lastOutputReport >= OUTPUT_REPORT_MS) reportOutput();
                } else {
                    if (pendingOutputAt >= 0) reportOutput();
                    lastOutputReport = -1;
                    event("tick", now);
                }
            }
            if (current == this) main.postDelayed(this, WATCHDOG_POLL_MS);
        }

        private void reportOutput() {
            lastOutputReport = pendingOutputAt;
            pendingOutputAt = -1;
            event("output", lastOutputReport);
        }

        private void resetOutputReports() {
            pendingOutputAt = -1;
            lastOutputReport = -1;
        }

        private void prepare() {
            if (current != this || player != null) return;
            String step = "create";
            try {
                player = new MediaPlayer();
                player.setAudioAttributes(attributes);
                if (surfaceReady && surfaceView != null) player.setDisplay(surfaceView.getHolder());
                player.setOnPreparedListener(p -> {
                    if (current != this || player != p) return;
                    prepared = true;
                    trace("prepared surface=" + surfaceReady);
                    presentation.accept(id, R.string.playback_preparing_av);
                    captions.attach(p, id);
                    advance();
                });
                player.setOnVideoSizeChangedListener((p, width, height) -> {
                    if (current != this || player != p) return;
                    if (videoWidth != width || videoHeight != height) trace("size=" + width + "x" + height);
                    videoWidth = width;
                    videoHeight = height;
                    fitVideo(stage.getWidth(), stage.getHeight());
                });
                player.setOnInfoListener((p, what, extra) -> {
                    if (current != this || player != p) return false;
                    if (what == MediaPlayer.MEDIA_INFO_BUFFERING_START || what == MediaPlayer.MEDIA_INFO_BUFFERING_END
                            || what == MediaPlayer.MEDIA_INFO_VIDEO_RENDERING_START || what == MediaPlayer.MEDIA_INFO_BAD_INTERLEAVING) {
                        trace("info what=" + what + " extra=" + extra);
                    }
                    if (what == MediaPlayer.MEDIA_INFO_BUFFERING_START) {
                        bufferingActive = true;
                        resetOutputReports();
                        buffering.accept(true);
                        if (prepared) presentation.accept(id, R.string.playback_wait_data);
                    }
                    if (what == MediaPlayer.MEDIA_INFO_BUFFERING_END) {
                        bufferingActive = false;
                        buffering.accept(false);
                    }
                    if (what == MediaPlayer.MEDIA_INFO_VIDEO_RENDERING_START) {
                        bufferingActive = false;
                        rendering = true;
                        observeOutput();
                        output = started && resumed && focused;
                    }
                    return false;
                });
                player.setOnCompletionListener(p -> {
                    if (current != this || player != p) return;
                    String code = "stream-ended";
                    try {
                        code = completionCode(rendering, p.getDuration(), p.getCurrentPosition());
                    } catch (IllegalStateException ignored) {
                        // A stopped player cannot confirm a finite end.
                    }
                    reportFailure(code);
                });
                player.setOnErrorListener((p, what, extra) -> {
                    if (current == this && player == p) {
                        String category = mediaError(what, extra);
                        trace("onError what=" + what + " extra=" + extra + " category=" + category
                                + " prepared=" + prepared + " rendering=" + rendering);
                        reportFailure(category);
                    }
                    return true;
                });
                step = "setDataSource";
                String agent = traceRoute();
                if (agent.isEmpty()) player.setDataSource(address);
                else player.setDataSource(stage.getContext(), android.net.Uri.parse(address), java.util.Collections.singletonMap("User-Agent",agent));
                step = "prepareAsync";
                player.prepareAsync();
                trace("preparing");
            } catch (Exception e) { fail(step, e); }
        }

        private int videoWidth, videoHeight;

        private void fitVideo(int w, int h) {
            if (surfaceView == null || videoWidth <= 0 || videoHeight <= 0 || w <= 0 || h <= 0) return;
            float ratio = (float) videoWidth * h / (videoHeight * (float) w);
            int targetW = ratio < 1f ? Math.max(1, Math.round(w * ratio)) : w;
            int targetH = ratio > 1f ? Math.max(1, Math.round(h / ratio)) : h;
            ViewGroup.LayoutParams lp = surfaceView.getLayoutParams();
            if (lp instanceof FrameLayout.LayoutParams flp && (flp.width != targetW || flp.height != targetH)) {
                flp.width = targetW;
                flp.height = targetH;
                flp.gravity = Gravity.CENTER;
                surfaceView.setLayoutParams(flp);
            }
        }

        @Override public void surfaceCreated(SurfaceHolder holder) {
            if (current != this) return;
            surfaceReady = true;
            trace("surface-ready");
            try {
                if (player != null) player.setDisplay(holder);
                fitVideo(stage.getWidth(), stage.getHeight());
                advance();
            } catch (RuntimeException e) { fail("surface", e); }
        }

        @Override public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
            fitVideo(stage.getWidth(), stage.getHeight());
        }

        @Override public void surfaceDestroyed(SurfaceHolder holder) {
            trace("surface-lost");
            surfaceReady = false;
            prepared = false;
            pause();
            main.post(() -> reportFailure("surface-lost"));
        }

        void close(Runnable onReleased) {
            waitingForSpeechModel = false;
            if (modelGateTimeout != null) {
                main.removeCallbacks(modelGateTimeout);
                modelGateTimeout = null;
            }
            if (engine == null) pause();
            abandonFocus();
            main.removeCallbacks(this);
            surfaceReady = false;
            if (surfaceView != null) {
                stage.removeOnLayoutChangeListener(stageLayoutListener);
                surfaceView.getHolder().removeCallback(this);
                stage.removeView(surfaceView);
            }
            MediaPlayer oldPlayer = player;
            player = null;
            if (engine == null && oldPlayer == null) {
                onReleased.run();
                return;
            }
            boolean[] done = { false };
            Runnable ticker = new Runnable() {
                @Override public void run() {
                    if (done[0]) return;
                    events.accept(id, "tick", SystemClock.elapsedRealtime(), null);
                    if (!done[0]) main.postDelayed(this, 50);
                }
            };
            main.postDelayed(ticker, 50);
            long closing = SystemClock.elapsedRealtime();
            Runnable finish = () -> {
                trace("release-ack waitMS=" + (SystemClock.elapsedRealtime() - closing));
                done[0] = true;
                main.removeCallbacks(ticker);
                onReleased.run();
            };
            if (engine != null) {
                engine.stop(finish);
                return;
            }
            RELEASER.execute(() -> {
                try {
                    if (oldPlayer != null) oldPlayer.release();
                } catch (RuntimeException ignored) {
                } finally {
                    main.post(finish);
                }
            });
        }
    }
}
