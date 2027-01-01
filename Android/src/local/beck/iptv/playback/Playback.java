package local.beck.iptv;

import android.os.*;
import android.view.*;
import java.util.function.BiConsumer;
import org.json.JSONObject;
import org.json.JSONArray;
import static local.beck.iptv.Core.fields;
import static tve.engine.core.TVEPlaybackDiagnostics.fingerprint;

// All commands and surface callbacks run on the main looper.
final class Playback {
    private final Core core;
    private final MediaAdapter media;
    private final BiConsumer<Integer, String> status;
    private java.util.function.IntConsumer speechModelNotice;
    private final BiConsumer<Long, JSONArray> recover;
    private final Runnable stopSelection;
    private final Runnable flushRecentRoutes;
    private final Handler main = new Handler(Looper.getMainLooper());
    private volatile long recoveryId;
    private Runnable timeout;
    private DownloadSession recoveryDownload;
    private int playingSource;
    private boolean transitioning;
    private boolean onTVE;
    private boolean liveSelection;
    private boolean restoringRememberedTranslation;
    private boolean captionDelayFollowsChannelLoad;

    boolean captionDelayFollowsChannelLoad() { return captionDelayFollowsChannelLoad; }
    private PlaybackFailure failure;
    private int currentNotice;
    private long presentationAttempt;
    private String activeLabel;
    private String requestedEngine;
    private String engineSwitchFrom;
    private String channelTag = "-";
    private long lastStart;
    private String lastRelease = "none";

    PlaybackFailure failure() { return failure; }
    String currentEngine() { return requestedEngine; }
    String engineDescription() {
        return engineSwitchFrom == null ? requestedEngine : engineSwitchFrom + " → " + requestedEngine;
    }

    private void present(int notice) {
        currentNotice = notice;
        status.accept(notice, activeLabel);
    }

    private void clearPresentation() {
        failure = null;
        engineSwitchFrom = null;
        present(0);
    }

    SourceCaptions captions() { return media.captions; }
    int audioChannelMode() { return media.audioChannelMode(); }
    void setAudioChannelMode(int mode) { media.setAudioChannelMode(mode); }

    void switchEngine(String channel, boolean tve) {
        if (channel == null) return;
        if (playingSource == 0 && !transitioning()) {
            dispatch(fields("kind", "retryEngine", "id", channel, "engine", tve ? "tvEngine" : "system"));
        } else if (playingSource != 0)
            dispatch(fields("kind", "switchEngine", "engine", tve ? "tvEngine" : "system"));
    }

    private boolean buffering;
    boolean transitioning() { return transitioning || buffering; }

    boolean watchingLive() { return liveSelection && !buffering && !transitioning && playingSource != 0; }
    int playingSource() { return playingSource; }
    boolean isWaitingForSpeechModel() { return currentNotice == R.string.playback_preparing_speech_model; }

    void setOnSpeechModelNotice(java.util.function.IntConsumer listener) {
        speechModelNotice = listener;
    }

    boolean skipSpeechModelWait() {
        if (!media.skipSpeechModelWait()) return false;
        present(R.string.playback_connect_source);
        return true;
    }

    void switchSource(String channel, Integer slot) {
        if (slot == null) {
            try { core.request("kind", "clearPlaybackPreference", "id", channel, "player", false); }
            catch (IllegalStateException ignored) {}
        } else {
            dispatch(fields("kind", "selectSource", "id", channel, "source", slot));
        }
    }

    void useAutomaticEngine(String channel) {
        if (channel != null) {
            try { core.request("kind", "clearPlaybackPreference", "id", channel, "player", true); }
            catch (IllegalStateException ignored) {}
        }
    }

    Playback(Core core, SourceVault vault, ViewGroup stage, BiConsumer<Integer, String> status, Runnable focusLost,
             BiConsumer<Long, JSONArray> recover, Runnable flushRecentRoutes) {
        this.recover = recover;
        this.stopSelection = focusLost;
        this.flushRecentRoutes = flushRecentRoutes;
        this.core = core;
        media = new MediaAdapter(core, vault, stage, focusLost, value -> {
            if (buffering == value) return;
            buffering = value;
            if (value && !transitioning) present(R.string.playback_wait_data);
            else if (!value && !transitioning) status.accept(currentNotice, activeLabel);
        }, this::mediaEvent, (id, notice) -> {
            if (id != presentationAttempt || (transitioning && currentNotice == R.string.playback_caption_sync)) return;
            if (notice == R.string.playback_wait_data) buffering = true;
            if (currentNotice != notice) present(notice);
        });
        this.status = status;
        media.captions.isLivePlayback = () -> liveSelection;
        media.captions.restartForCaptionDelay = id -> liveSelection && playingSource != 0 && onTVE
                && id == presentationAttempt && !transitioning
                && dispatch(fields("kind", "media", "attempt", id, "event", "restartForCaptionDelay"));
        media.captions.restartWithoutCaptionDelay = id -> liveSelection && onTVE
                && id == presentationAttempt && dispatch(fields("kind", "media", "attempt", id,
                    "event", "restartForCaptionDelay", "removeCaptionDelay", true));
    }

    void setResumed(boolean resumed) { media.setResumed(resumed); }

    void select(String id) { dispatch(fields("kind", "select", "id", id)); }

    void programme(long token, String id, JSONObject choice) {
        dispatch(fields("kind", "selectProgramme", "token", token, "programme", id,
                "channel", choice.optString("id"), "source", choice.optInt("source_slot"),
                "wall", System.currentTimeMillis() / 1000));
    }

    boolean recovering(long id) { return id != 0 && recoveryId == id; }

    // Acquired on the main looper before the catalogue worker is scheduled.
    DownloadSession recoveryDownload(long id) {
        return recovering(id) ? recoveryDownload : null;
    }

    private void cancelRecovery() {
        recoveryId = 0;
        if (recoveryDownload != null) recoveryDownload.cancel();
        recoveryDownload = null;
        if (timeout != null) main.removeCallbacks(timeout);
        timeout = null;
    }

    void refreshed(long id) {
        if (!recovering(id)) return;
        AppLogStore.record("PLAYBACK", (recoveryDownload.isCancelled() ? "refresh-expired" : "refresh-done")
                + " attempt=" + id);
        cancelRecovery();
        dispatch(fields("kind", "media", "attempt", id, "event", "refreshed"));
    }

    void stop() {
        cancelRecovery();
        dispatch(fields("kind", "stop"));
    }

    private boolean dispatch(JSONObject event) {
        return dispatch(event, SystemClock.elapsedRealtime());
    }

    private boolean dispatch(JSONObject event, long now) {
        if (core.isClosed()) return false;
        try { event.put("now", now); }
        catch (org.json.JSONException e) { throw new IllegalArgumentException(e); }
        try {
            return applyReply(event, core.send(event));
        } catch (IllegalStateException e) {
            AppLogStore.record("PLAYBACK", "dispatch_error kind=" + event.optString("kind") + " code=" + e.getMessage());
            return false;
        }
    }

    private void mediaEvent(long id, String event, long observedAt, String failureCode) {
        if ("preparingSpeechModel".equals(event)) {
            if (id == presentationAttempt) present(R.string.playback_preparing_speech_model);
            return;
        }
        if ("captionReadinessFailed".equals(event)) {
            if (id == presentationAttempt) {
                present(R.string.playback_connect_source);
                if (speechModelNotice != null && failureCode != null) {
                    try {
                        speechModelNotice.accept(Integer.parseInt(failureCode));
                    } catch (NumberFormatException ignored) {
                        speechModelNotice.accept(R.string.playback_speech_model_failed);
                    }
                }
            }
            return;
        }
        if ("speechModelFailed".equals(event) || "speechModelTimeout".equals(event)) {
            if (id == presentationAttempt) {
                present(R.string.playback_connect_source);
                if (speechModelNotice != null) {
                    speechModelNotice.accept("speechModelTimeout".equals(event)
                            ? R.string.playback_speech_model_timeout
                            : R.string.playback_speech_model_failed);
                }
            }
            return;
        }
        if ("tick".equals(event)) {
            try {
                JSONObject reply = core.mediaTick(id, observedAt);
                if (reply != null) applyReply(fields("kind", "media", "attempt", id, "event", event), reply);
            } catch (IllegalStateException e) {
                AppLogStore.record("PLAYBACK", "tick_error id=" + id + " code=" + e.getMessage());
            }
        } else {
            if ("failure".equals(event) && liveSelection && onTVE && id == presentationAttempt
                    && (failureCode == null || !failureCode.startsWith("caption-start-"))
                    && media.captions.programmeDelayMs() > 0 && !EngineSession.bypassCaptionRetry(failureCode)) {
                media.captions.turnOff();
                if (dispatch(fields("kind", "media", "attempt", id,
                        "event", "restartForCaptionDelay", "removeCaptionDelay", true), observedAt)) {
                    return;
                }
            }
            dispatch(fields("kind", "media", "attempt", id, "event", event, "failure_code", failureCode), observedAt);
        }
    }

    private boolean applyReply(JSONObject event, JSONObject reply) {
        String kind = event.optString("kind");
        String mediaEvent = event.optString("event");
        long eventAttempt = event.optLong("attempt");
        if (reply.optBoolean("recent_route_pending")) flushRecentRoutes.run();
        JSONObject command = reply.optJSONObject("command");
        if ("media".equals(kind) && eventAttempt != 0 && eventAttempt == presentationAttempt) {
            if ("recovering".equals(mediaEvent) && !transitioning) {
                buffering = true;
                present(R.string.playback_reconnecting);
            } else if ("delayedStartup".equals(mediaEvent)) {
                present(R.string.playback_caption_sync);
            } else if ("output".equals(mediaEvent) && !transitioning && currentNotice != 0) {
                buffering = false;
                clearPresentation();
            }
        }
        boolean selection = "select".equals(kind) || "selectProgramme".equals(kind);
        if (!"media".equals(kind)) {
            String selected = event.optString("selectProgramme".equals(kind) ? "channel" : "id", "");
            String tag = selected.isEmpty() ? channelTag : fingerprint(selected);
            AppLogStore.record("PLAYBACK", "request kind=" + kind + " channel=" + tag
                    + " previousAttempt=" + lastStart + " command=" + (command == null ? "none" : command.optString("kind")));
            // While the previous player releases, Rust accepts a new selection
            // without issuing another Release. Released will start the latest one.
            if (!selected.isEmpty() && (selection || command != null)) channelTag = tag;
            if (selection) {
                media.captions.setChannel(selected);
                liveSelection = "select".equals(kind);
                captionDelayFollowsChannelLoad = false;
                failure = null;
                engineSwitchFrom = null;
            }
        }
        if (command == null) return false;
        long id = command.optLong("attempt");
        switch (command.optString("kind")) {
            case "refresh":
                transitioning = true;
                present(R.string.playback_refresh_sources);
                cancelRecovery();
                long deadline = event.optLong("now", SystemClock.elapsedRealtime()) + command.optLong("timeout_ms");
                recoveryDownload = new DownloadSession(deadline);
                recoveryId = id;
                AppLogStore.record("PLAYBACK", "refresh attempt=" + id + " channel=" + channelTag
                        + " slots=" + command.optJSONArray("slots") + " timeoutMS=" + command.optLong("timeout_ms"));
                timeout = () -> {
                    if (!recovering(id)) return;
                    AppLogStore.record("PLAYBACK", "refresh-timeout attempt=" + id);
                    cancelRecovery();
                    dispatch(fields("kind", "media", "attempt", id, "event", "refreshed"));
                };
                main.postDelayed(timeout, Math.max(0, deadline - SystemClock.elapsedRealtime()));
                recover.accept(id, command.optJSONArray("slots"));
                break;
            case "start":
                cancelRecovery();
                transitioning = true;
                presentationAttempt = id;
                activeLabel = command.optString("source");
                String previousEngine = requestedEngine;
                onTVE = "tvEngine".equals(command.optString("engine"));
                requestedEngine = onTVE ? "TVEngine" : "MediaPlayer";
                failure = null;
                String recovery = command.optString("recovery");
                boolean changingEngine = "switch_engine".equals(recovery);
                engineSwitchFrom = changingEngine ? previousEngine : null;
                if (!recovery.isEmpty() || currentNotice != R.string.playback_caption_sync || !onTVE) {
                    present(switch (recovery) {
                        case "switch_source" -> R.string.playback_change_source;
                        case "switch_engine" -> R.string.playback_change_engine;
                        case "reconnect" -> R.string.playback_action_reconnect;
                        default -> R.string.playback_connect_source;
                    });
                }
                if (!command.optBoolean("continuing") && !(onTVE && media.captions.enabled()
                        && media.captions.mode() == 2)) media.captions.cancelRecovery();
                AppLogStore.record("PLAYBACK", "start attempt=" + id + " engine=" + requestedEngine
                        + " slot=" + command.optInt("source_slot")
                        + " channel=" + channelTag + " continuing=" + command.optBoolean("continuing")
                        + " trigger=" + ("media".equals(kind) ? mediaEvent : kind)
                        + " previousAttempt=" + lastStart + " lastRelease=" + lastRelease
                        + (recovery.isEmpty() ? "" : " recovery=" + recovery)
                        + (changingEngine ? " from=" + previousEngine : ""));
                lastStart = id;
                lastRelease = "none";
                media.start(id, onTVE, command.optString("address"), command.optInt("source_slot"),
                        command.isNull("credential_ref") ? null : command.optString("credential_ref"),
                        command.isNull("agent_ref") ? null : command.optString("agent_ref"));
                break;
            case "release":
                presentationAttempt = 0;
                buffering = false;
                transitioning = true;
                playingSource = 0;
                String reason = command.optString("reason");
                lastRelease = reason;
                String release = "release attempt=" + id + " reason=" + reason + " engine=" + requestedEngine
                        + " trigger=" + ("media".equals(kind) ? mediaEvent : kind) + media.diagnostics(id);
                if ("mediaFailure".equals(reason) || "noOutput".equals(reason)) {
                    AppLogStore.triggerIncident("PLAYBACK", release);
                } else {
                    AppLogStore.record("PLAYBACK", release);
                }
                engineSwitchFrom = null;
                if ("stopped".equals(reason)) clearPresentation();
                else if ("captionDelay".equals(reason)) {
                    boolean removing = event.optBoolean("removeCaptionDelay");
                    captionDelayFollowsChannelLoad = !removing && restoringRememberedTranslation;
                    present(removing ? R.string.playback_connect_source : R.string.playback_caption_sync);
                }
                else present(switch (reason) {
                    case "completed" -> R.string.playback_fail_ended;
                    case "mediaFailure", "noOutput" -> R.string.playback_action_retry;
                    case "manualEngine" -> R.string.playback_change_engine;
                    default -> "selectSource".equals(kind)
                            ? R.string.playback_change_source : R.string.playback_connect_source;
                });
                media.release(id);
                break;
            case "playing":
                buffering = false;
                int source = media.source(id);
                if (source != 0) {
                    AppLogStore.record("PLAYBACK", "playing attempt=" + id + " engine="
                            + (requestedEngine != null ? requestedEngine : "-") + " slot=" + source);
                    captionDelayFollowsChannelLoad = false;
                    transitioning = false;
                    playingSource = source;
                    clearPresentation();
                    restoringRememberedTranslation = media.captions.hasRememberedTranslationToRestore();
                    try {
                        media.captions.restoreSelection();
                    } finally {
                        restoringRememberedTranslation = false;
                    }
                }
                break;
            case "end":
                media.captions.cancelRecovery();
                buffering = false;
                cancelRecovery();
                transitioning = false;
                playingSource = 0;
                presentationAttempt = 0;
                engineSwitchFrom = null;
                String endReason = command.optString("reason");
                if ("revoked".equals(endReason)) {
                    AppLogStore.record("PLAYBACK", "end attempt=" + lastStart + " reason=revoked");
                    clearPresentation();
                    stopSelection.run();
                    break;
                }
                if ("completed".equals(endReason)) {
                    AppLogStore.record("PLAYBACK", "end attempt=" + lastStart + " reason=completed");
                    failure = null;
                    present(R.string.playback_fail_ended);
                    break;
                }
                if ("stopped".equals(endReason)) {
                    AppLogStore.record("PLAYBACK", "end attempt=" + lastStart + " reason=stopped");
                    requestedEngine = null;
                    clearPresentation();
                } else {
                    failure = new PlaybackFailure(command);
                    requestedEngine = switch (command.optString("last_engine")) {
                        case "tvEngine" -> "TVEngine";
                        case "system" -> "MediaPlayer";
                        default -> requestedEngine;
                    };
                    AppLogStore.triggerIncident("PLAYBACK", "end attempt=" + lastStart + " reason=" + endReason
                            + " failure=" + command.optString("failure", "unknown") + " engine=" + requestedEngine
                            + " lines=" + failure.lineCount + " engines=" + failure.engineCount);
                    present(R.string.playback_failed_signal);
                }
                break;
        }
        return true;
    }
}
