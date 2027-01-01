package local.beck.iptv;

import android.os.SystemClock;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.ViewGroup;
import java.util.Collections;
import kotlin.Unit;
import tve.engine.android.TVEnginePlayer;
import tve.engine.core.TVELiveProtocol;

// One surface and callback set per Rust attempt. All calls run on the main looper.
final class EngineSession implements SurfaceHolder.Callback {
    private final TVEnginePlayer engine;
    private final long attempt;
    private final SurfaceView view;
    private final Runnable ready, output;
    private final java.util.function.Consumer<String> failure;
    private Runnable released;
    private Runnable stopTimeout;
    private final android.os.Handler main = new android.os.Handler(android.os.Looper.getMainLooper());
    private boolean closing;
    private boolean played;
    private double previous;
    private long lastOutputReportMs;

    EngineSession(long attempt, ViewGroup stage, Runnable ready, java.util.function.Consumer<String> failure, Runnable output, Runnable recovering,
                  java.util.function.IntConsumer presentation) {
        this.attempt = attempt;
        this.ready = ready;
        this.failure = failure;
        this.output = output;
        engine = new TVEnginePlayer(stage.getContext());
        view = (SurfaceView) engine.getRenderingView();
        engine.setOnStateChanged(state -> {
            if (closing) {
                if (state == TVEnginePlayer.State.IDLE || state == TVEnginePlayer.State.FAILED) finish();
            } else if (state == TVEnginePlayer.State.FAILED || state == TVEnginePlayer.State.IDLE) {
                String code = state == TVEnginePlayer.State.FAILED ? failureCode(engine.getLastError())
                        : (engine.getCompletedNormally() ? "stream-complete" : "stream-ended");
                AppLogStore.record("TVE", "terminal attempt=" + attempt + " gen=" + engine.getSessionGeneration()
                        + " state=" + state + " code=" + code);
                failure.accept(code);
            } else if (state == TVEnginePlayer.State.PREPARING) {
                if (played) {
                    previous = 0;
                    lastOutputReportMs = 0;
                    recovering.run();
                }
            } else if (state == TVEnginePlayer.State.PLAYING) {
                played = true;
                lastOutputReportMs = SystemClock.uptimeMillis();
                output.run();
            }
            return Unit.INSTANCE;
        });
        engine.setOnTimeChanged(time -> {
            if (!closing && time > previous) {
                previous = time;
                long now = SystemClock.uptimeMillis();
                if (now - lastOutputReportMs >= 1000) {
                    lastOutputReportMs = now;
                    output.run();
                }
            }
            return Unit.INSTANCE;
        });
        engine.setOnPresentationChanged(state -> {
            if (!closing) {
                if (state == TVEnginePlayer.Presentation.DECODING) presentation.accept(R.string.playback_preparing_av);
                if (state == TVEnginePlayer.Presentation.BUFFERING) presentation.accept(R.string.playback_wait_data);
            }
            return Unit.INSTANCE;
        });
        view.getHolder().addCallback(this);
    }

    TVEnginePlayer player() { return engine; }
    void attach(ViewGroup stage) { stage.addView(view); }
    public void surfaceCreated(SurfaceHolder holder) { if (!closing) ready.run(); }
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {}
    public void surfaceDestroyed(SurfaceHolder holder) {
        if (!closing) {
            AppLogStore.record("TVE", "surface-lost attempt=" + attempt);
            failure.accept("surface-lost");
        }
    }

    // Only bounded diagnostic identifiers cross the bridge. Native descriptions may contain URLs.
    static String failureCode(String message) {
        if ("Playback timed out".equals(message)) return "display-timeout";
        if ("Previous playback did not release its resources".equals(message)) return "release-failed";
        return message != null && message.matches("[A-Za-z][A-Za-z0-9_-]{0,63}") ? message : "unknown";
    }

    static boolean isDefinitiveSourceError(String message) {
        return TVELiveProtocol.isDefinitiveSourceError(message);
    }

    // Turning off caption delay cannot fix an explicit server response.
    // Rust separately decides whether to retain or penalize the route.
    static boolean bypassCaptionRetry(String code) {
        return isDefinitiveSourceError(code) || "release-failed".equals(code)
                || "UNSUPPORTED_REQUEST_HEADERS".equals(code) || "stream-complete".equals(code)
                || "network-timeout".equals(code) || "network-unreachable".equals(code)
                || "network-socket".equals(code) || "network-io".equals(code)
                || "network-eof".equals(code) || "network-interrupted-io".equals(code)
                || "network-route".equals(code) || "dns-failed".equals(code)
                || (code != null && code.matches("(http|rtsp)-[45][0-9]{2}"));
    }

    void play(String address, String agent) {
        engine.play(address, agent.isEmpty() ? Collections.emptyMap() : Collections.singletonMap("User-Agent", agent), attempt);
    }

    void stop(Runnable done) {
        released = done;
        if (!closing) {
            closing = true;
            view.getHolder().removeCallback(this);
            engine.setOnTimeChanged(null);
            engine.setOnPresentationChanged(null);
            if (view.getParent() instanceof ViewGroup) ((ViewGroup) view.getParent()).removeView(view);
            // Wait briefly for TVEnginePlayer to reach IDLE/FAILED so MediaCodec and
            // AudioTrack are released before the next attempt allocates decoders.
            if (done != null) {
                stopTimeout = this::finish;
                main.postDelayed(stopTimeout, 800);
            }
            engine.stop();
            TVEnginePlayer.State state = engine.getState();
            if (state == TVEnginePlayer.State.IDLE || state == TVEnginePlayer.State.FAILED) {
                finish();
            }
        } else {
            finish();
        }
    }

    private void finish() {
        if (stopTimeout != null) {
            main.removeCallbacks(stopTimeout);
            stopTimeout = null;
        }
        engine.setOnStateChanged(null);
        engine.setOnTimeChanged(null);
        engine.setOnPresentationChanged(null);
        if (view.getParent() instanceof ViewGroup) ((ViewGroup) view.getParent()).removeView(view);
        Runnable done = released;
        released = null;
        if (done != null) done.run();
    }
}
