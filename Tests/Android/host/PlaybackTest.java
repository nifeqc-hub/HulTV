package local.beck.iptv;

import android.os.SystemClock;
import android.view.ViewGroup;
import java.util.function.BiConsumer;
import static local.beck.iptv.Core.fields;

// Host-only replacements for the Android view, audio and storage boundary.
// The actual Java controller talks through JNI to Core, including mediaTick.
class SourceVault {
    private final java.util.Map<String, org.json.JSONObject> values = new java.util.HashMap<>();
    void replaceHints(org.json.JSONObject links) { values.put("guideHints." + links.optInt("slot"), links); }
    boolean hasGuideHints(int slot) { return values.containsKey("guideHints." + slot); }
    org.json.JSONArray guideHints(int slot) { return read("guideHints." + slot).getJSONArray("addresses"); }
    org.json.JSONObject read(String ref) { return values.get(ref); }
    String insert(org.json.JSONObject value) { throw new AssertionError("Unexpected credentials"); }
    void remove(String ref) { values.remove(ref); }
}
class AppLogStore {
    static void record(String tag, String message) {}
    static void triggerIncident(String tag, String message) {}
}
class SourceCaptions {
    java.util.function.BooleanSupplier isLivePlayback;
    java.util.function.LongPredicate restartForCaptionDelay, restartWithoutCaptionDelay;
    int delay;
    int programmeDelayMs() { return delay; }
    boolean enabled() { return delay != 0; }
    int mode() { return 2; }
    boolean hasRememberedTranslationToRestore() { return false; }
    void turnOff() { delay = 0; }
    void setChannel(String id) {}
    void restoreSelection() {}
    void cancelRecovery() {}
}
class MediaAdapter {
    interface PlaybackEvents { void accept(long attempt, String event, long observedAt, String failureCode); }
    static PlaybackEvents events;
    static long attempt, releasing;
    final SourceCaptions captions = new SourceCaptions();
    int slot;

    void setResumed(boolean resumed) {}
    MediaAdapter(Core core, SourceVault vault, ViewGroup stage, Runnable focusLost,
                 java.util.function.Consumer<Boolean> buffering, PlaybackEvents sink,
                 BiConsumer<Long, Integer> presentation) { events = sink; }
    int source(long id) { return id == attempt ? slot : 0; }
    String diagnostics(long id) { return ""; }

    void start(long id, boolean tve, String address, int source, String ref, String agent) {
        assert releasing == 0;
        attempt = id;
        slot = source;
    }

    void release(long id) {
        assert id == attempt;
        releasing = id;
    }

    static void send(String event, String code) {
        events.accept(attempt, event, SystemClock.elapsedRealtime(), code);
    }

    static void ack() {
        assert releasing == attempt && releasing != 0;
        releasing = 0;
        send("released", null);
    }
}

public class PlaybackTest {
    private static int status;

    private static Playback select(Core core, int count) throws Exception {
        for (int slot = 1; slot <= count; slot++) {
            core.request("kind", "import", "slot", slot, "namespace", "demo", "name", "source" + slot,
                    "text", "#EXTM3U\n#EXTINF:-1 tvg-id=\"A\",Alpha\nhttps://example.invalid/" + slot + "\n");
        }
        String id = core.request("kind", "snapshot").getJSONArray("channels").getJSONObject(0).getString("id");
        Playback playback = new Playback(core, null, null, (notice, name) -> status = notice,
                () -> { throw new AssertionError("unexpected focus loss"); },
                (attempt, slots) -> { throw new AssertionError("local imports cannot refresh"); },
                () -> core.request("kind", "flushRecentRoutes"));
        playback.select(id);
        assert playback.transitioning() && status == R.string.playback_connect_source;
        return playback;
    }

    private static void fail(String code) {
        MediaAdapter.send("failure", code);
        assert MediaAdapter.releasing == MediaAdapter.attempt && status == R.string.playback_action_retry;
        MediaAdapter.ack();
    }

    public static void main(String[] args) throws Exception {
        assert EngineSession.failureCode("https://example.invalid/?token=private").equals("unknown");
        assert EngineSession.failureCode("Playback timed out").equals("display-timeout");
        assert EngineSession.failureCode("http-410").equals("http-410");
        PlaybackFailure unknown = new PlaybackFailure(fields("failure", "unrecognized", "line_count", 1, "engine_count", 1));
        assert unknown.reason == R.string.playback_fail_unknown && unknown.singleLine();
        assert new PlaybackFailure(fields("failure", "playback_fail_ended", "line_count", 1, "engine_count", 1)).singleLine();
        assert !new PlaybackFailure(fields("failure", "playback_fail_ended", "line_count", 2)).singleLine();
        assert !new PlaybackFailure(fields("failure", "playback_fail_unknown", "engine_count", 2)).singleLine();
        for (java.lang.reflect.Field field : R.string.class.getDeclaredFields()) {
            if (field.getName().startsWith("playback_fail_")) {
                assert new PlaybackFailure(fields("failure", field.getName())).reason == field.getInt(null)
                        : field.getName();
            }
        }
        // ChangHong sequence at 18:53:29. A manifest 404 switches URLs. An expired start
        // on the second URL switches only the decoder. Stale callbacks must be ignored.
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 2);
            fail("http-404");
            assert status == R.string.playback_change_source && "TVEngine".equals(playback.currentEngine());
            MediaAdapter.events.accept(1, "output", SystemClock.elapsedRealtime(), null);
            MediaAdapter.events.accept(1, "failure", SystemClock.elapsedRealtime(), "http-403");
            assert playback.playingSource() == 0 && MediaAdapter.releasing == 0;
            fail("Expired");
            assert status == R.string.playback_change_engine;
            assert "TVEngine → MediaPlayer".equals(playback.engineDescription());
            MediaAdapter.send("output", null);
            assert playback.playingSource() == 2 && !playback.transitioning() && status == 0;
            assert playback.failure() == null && "MediaPlayer".equals(playback.engineDescription());
            playback.stop();
            MediaAdapter.ack();
            assert playback.playingSource() == 0 && status == 0 && !playback.transitioning();
        }
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 2);
            fail("http-403");
            fail("network-no-route");
            assert status == R.string.playback_failed_signal && !playback.transitioning();
            PlaybackFailure failure = playback.failure();
            assert failure.reason == R.string.playback_fail_route;
            assert failure.showCounts() && failure.lineCount == 2 && failure.engineCount == 1;
            assert "TVEngine".equals(playback.currentEngine());
        }
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            fail("http-410");
            assert playback.failure().reason == R.string.playback_fail_gone && !playback.failure().showCounts();
        }
        // Both system attempts rendered before stalling, as in the ChangHong trace at 18:50.
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            MediaAdapter.send("output", null);
            fail("Unsupported");
            assert status == R.string.playback_change_engine;
            for (int i = 0; i < 2; ++i) {
                MediaAdapter.send("output", null);
                SystemClock.advance(11_000);
                MediaAdapter.send("tick", null);
                assert status == R.string.playback_action_retry;
                MediaAdapter.ack();
                if (i == 0) assert status == R.string.playback_action_reconnect;
            }
            assert playback.failure().reason == R.string.playback_fail_reconnect;
            assert playback.failure().lineCount == 1 && playback.failure().engineCount == 2;
        }
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            SystemClock.advance(12_100);
            MediaAdapter.send("tick", null);
            assert status == R.string.playback_action_retry;
            MediaAdapter.ack();
            assert status == R.string.playback_change_engine;
            SystemClock.advance(12_100);
            MediaAdapter.send("tick", null);
            assert status == R.string.playback_action_retry;
            MediaAdapter.ack();
            assert playback.failure().reason == R.string.playback_fail_startup;
        }
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            fail("Expired");
            fail("timeout");
            assert playback.failure().reason == R.string.playback_fail_startup;
            assert playback.failure().engineCount == 2;
        }
        for (int statusCode : new int[]{403, 429, 503}) try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            playback.captions().delay = 1_000;
            MediaAdapter.send("delayedStartup", null);
            assert status == R.string.playback_caption_sync;
            fail("http-" + statusCode);
            int reason = statusCode == 403 ? R.string.playback_fail_denied
                    : statusCode == 429 ? R.string.playback_fail_limited : R.string.playback_fail_server;
            assert playback.failure().reason == reason && playback.captions().delay == 1_000;
            assert playback.failure().engineCount == 1;
        }
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            fail("decode-failed");
            MediaAdapter.send("output", null);
            MediaAdapter.send("failure", "stream-complete");
            assert status == R.string.playback_fail_ended;
            MediaAdapter.ack();
            assert status == R.string.playback_fail_ended && playback.failure() == null;
            assert !playback.transitioning();
        }
        try (Core core = new Core(":memory:")) {
            Playback playback = select(core, 1);
            MediaAdapter.send("failure", "http-403");
            SystemClock.advance(3_100);
            MediaAdapter.send("tick", null);
            assert playback.failure().reason == R.string.playback_fail_release;
            MediaAdapter.ack();
        }
        System.out.println("PASS Java playback + JNI + Rust: source, engine, reconnect, stale callback, stop, release timeout, last player, captions, completion, resources");
    }
}
