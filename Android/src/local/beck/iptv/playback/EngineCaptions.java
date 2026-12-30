package local.beck.iptv;

import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.Executor;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;
import org.json.JSONArray;
import org.json.JSONObject;
import tve.engine.android.TVEnginePlayer;
import tve.engine.android.TVERenderClockSnapshot;
import static local.beck.iptv.Core.fields;

// Clock sampling and display stay on the main looper. The two optional text
// transfers never share a worker with the playback transport or text planning.
final class EngineCaptions implements Runnable {
    private final Core core;
    private final TVEnginePlayer engine;
    private final Executor worker;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final JSONObject key;
    private final Consumer<JSONObject> update;
    private final Runnable invalidated;
    private final Consumer<String> trackUnusable;
    private final String agent;
    private JSONArray replies = new JSONArray();
    private final ThreadPoolExecutor network = new ThreadPoolExecutor(2, 2, 8, TimeUnit.SECONDS,
            new LinkedBlockingQueue<>());
    private final DownloadSession downloads = new DownloadSession();
    private boolean busy;
    private volatile boolean stopped;
    private boolean dirty;

    EngineCaptions(Core core, TVEnginePlayer engine, Executor worker, JSONObject key, String source,
                   String agent, Consumer<JSONObject> update, Runnable invalidated,
                   Consumer<String> trackUnusable) {
        this.core = core;
        this.engine = engine;
        this.worker = worker;
        this.key = key;
        this.agent = agent;
        this.update = update;
        this.invalidated = invalidated;
        this.trackUnusable = trackUnusable;
        network.allowCoreThreadTimeOut(true);
        worker.execute(() -> {
            request(fields("action","bind","binding",key));
            request(fields("action","renditions","binding",key,"source",source));
        });
    }

    void stop() {
        stopped = true;
        main.removeCallbacks(this);
        downloads.cancel();
        network.shutdownNow();
    }

    void refresh() {
        if (busy) dirty = true;
        else run();
    }

    private JSONObject request(JSONObject input) {
        return SourceCaptions.requestTimeline(core, input);
    }

    private boolean current(TVERenderClockSnapshot clock) {
        return engine.getSessionGeneration() == key.optLong("session")
                && clock.getSourceRevision() == key.optLong("source_revision");
    }

    @Override public void run() {
        if (busy || stopped) return;
        main.removeCallbacks(this);
        TVERenderClockSnapshot clock = engine.currentRenderClock();
        if (!current(clock)) { invalidated.run(); return; }
        if (!clock.isPlaying() || engine.getState() != TVEnginePlayer.State.PLAYING) {
            update.accept(null);
            main.postDelayed(this, 200);
            return;
        }
        dirty = false;
        busy = true;
        long position = clock.getRenderTimeUs();
        JSONObject input = fields("binding",key,"action","poll","now_ms",SystemClock.elapsedRealtime(),
                "position_us",position,"completed",replies);
        replies = new JSONArray();
        worker.execute(() -> {
            JSONObject reply = request(input);
            main.post(() -> apply(reply, position));
        });
    }

    private void apply(JSONObject reply, long position) {
        busy = false;
        if (stopped) return;
        TVERenderClockSnapshot clock = engine.currentRenderClock();
        if (reply == null || !current(clock)) { invalidated.run(); return; }
        if (reply.optBoolean("caption_track_unusable", false)) {
            trackUnusable.accept(reply.optString("caption_track_reason", "unusable"));
            return;
        }
        JSONArray fetch = reply.optJSONArray("caption_fetch");
        for (int i = 0; fetch != null && i < fetch.length(); i++) {
            JSONObject op = fetch.optJSONObject(i);
            network.execute(() -> downloads.run(() -> {
                String text = load(op.optString("url"));
                main.post(() -> {
                    if (stopped) return;
                    replies.put(fields("id",op.optLong("id"),"body",text));
                    run();
                });
            }));
        }
        long elapsed = (clock.getRenderTimeUs() - position) / 1000;
        long left = reply.optLong("caption_wait",500) - elapsed;
        if (dirty || left <= 0 || clock.getRenderTimeUs() < position || replies.length() > 0) {
            main.postDelayed(this, 1);
            return;
        }
        update.accept(clock.isPlaying() && engine.getState() == TVEnginePlayer.State.PLAYING
                ? reply : null);
        main.postDelayed(this, left);
    }

    private String load(String address) {
        HttpURLConnection c = null;
        long deadline = SystemClock.elapsedRealtime() + 8000;
        try {
            c = (HttpURLConnection) new URL(address).openConnection();
            DownloadSession.begin(c);
            c.setUseCaches(false);
            c.setInstanceFollowRedirects(false);
            c.setConnectTimeout(4000);
            c.setReadTimeout(4000);
            if (!agent.isEmpty()) c.setRequestProperty("User-Agent",agent);
            if (stopped || c.getResponseCode() != 200 || c.getContentLengthLong() > 131072) return "";
            try (InputStream input = c.getInputStream()) {
                ByteArrayOutputStream data = new ByteArrayOutputStream();
                byte[] buffer = new byte[4096];
                for (int n; (n = input.read(buffer)) != -1;) {
                    if (stopped || SystemClock.elapsedRealtime() >= deadline || data.size()+n > 131072) return "";
                    data.write(buffer,0,n);
                }
                return StandardCharsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(data.toByteArray())).toString();
            }
        } catch (Exception ignored) { return ""; }
        finally { if (c != null) DownloadSession.end(c); }
    }
}
