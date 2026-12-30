package local.beck.iptv;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.*;
import org.json.JSONObject;
import static local.beck.iptv.Core.fields;

final class GuideTest {
    public static void main(String[] args) throws Exception {
        assert Core.canRefresh(true, false, false) && !Core.canRefresh(true, false, true);
        assert Core.guideDeadline(3, 3600000L) == 7200000L;
        Path dir = Path.of(args[0]);
        Path file = dir.resolve("guide.xml");
        Files.writeString(file, "<tv><channel id='a'><display-name>One</display-name></channel>"
                + "<programme channel='a' start='20261217060000 +0000' stop='20261217070000 +0000'>"
                + "<title>One</title></programme></tv>");
        JSONObject input = fields("id", 1, "name", "One", "namespace", "demo", "credential_ref", "local-import",
                "expected_revision", 0, "file", file.toString(), "validation", fields("checked", 100));
        verifyExit(dir, input);
        ExecutorService worker = Executors.newSingleThreadExecutor();
        CountDownLatch entered = new CountDownLatch(1), release = new CountDownLatch(1);
        try (Core a = new Core(dir.resolve("a.db").toString()); Core b = new Core(dir.resolve("b.db").toString())) {
            Future<String> first = worker.submit(() -> {
                try {
                    a.importGuide(input, () -> {
                        entered.countDown();
                        try { release.await(10, TimeUnit.SECONDS); }
                        catch (InterruptedException e) { Thread.currentThread().interrupt(); }
                        return false;
                    });
                    return "published";
                } catch (IllegalStateException cancelled) { return cancelled.getMessage(); }
            });
            assert entered.await(10, TimeUnit.SECONDS);
            assert b.importGuide(input, () -> true).has("guide_feed");
            release.countDown();
            assert "guideCancelled".equals(first.get(10, TimeUnit.SECONDS));
            assert a.importGuide(input, () -> true).has("guide_feed");
            System.out.println("PASS overlapping imports, cancellation and clean retry");
            SourceVault vault = new SourceVault();
            for (int slot = 1; slot <= 2; slot++) {
                JSONObject imported = a.request("kind", "import", "slot", slot, "name", "Test", "namespace", "demo",
                        "base", "https://example.org/playlist",
                        "text", "#EXTM3U x-tvg-url=\"/guide.xml\"\n#EXTINF:-1 tvg-id=\"a\",One\nhttps://example.org/1");
                vault.replaceHints(imported.getJSONObject("guide_links"));
            }
            long now = java.time.Instant.parse("2026-12-17T06:30:00Z").getEpochSecond();
            String channel = a.request("kind", "snapshot").getJSONArray("channels").getJSONObject(0).getString("id");
            JSONObject guide = a.request("kind", "channelGuide", "now", now, "id", channel).getJSONObject("channel_guide");
            assert guide.getLong("wake_at") == now + 1800 && !guide.isNull("current");
            assert a.request("kind", "channelGuide", "now", now + 1800, "id", channel)
                    .getJSONObject("channel_guide").isNull("current");
            for (int expected : new int[] {1, 0}) {
                assert a.request("kind", "prepareGuideWindow", "now", now, "current", channel).getInt("matched") == expected;
            }
            JSONObject coverage = a.request("kind", "guideCoverage", "now", now).getJSONObject("guide_coverage");
            assert coverage.getLong("until") == now + 72 * 3600;
            System.out.println("PASS local programme boundary and rolling guide reuse through JNI");
            LiveSources live = new LiveSources(a, vault);
            org.json.JSONArray sources = a.request("kind", "snapshot").getJSONArray("sources");
            org.json.JSONArray items = live.guideCandidates(sources);
            assert items.length() == 1;
            assert "https://example.org/guide.xml".equals(items.getJSONObject(0).getString("address"));
            assert "demo".equals(items.getJSONObject(0).getString("namespace"));
            assert "1.0".equals(items.getJSONObject(0).getString("id"));
            vault.remove("guideHints.1");
            assert "2.0".equals(live.guideCandidates(sources).getJSONObject(0).getString("id"));
            JSONObject reply = a.request("kind", "guideCandidates", "hints",
                    fields("1", new org.json.JSONArray().put("https://example.org/x?secret=1"),
                            "2", new org.json.JSONArray().put("https://EXAMPLE.org/x?secret=1#two")));
            assert "[[1,0]]".equals(reply.getJSONArray("guide_candidates").toString());
            assert !reply.toString().contains("secret");
            System.out.println("PASS cross-source guide links, position-only reply");
        } finally {
            release.countDown();
            worker.shutdownNow();
        }
    }

    private static void verifyExit(Path dir, JSONObject input) throws Exception {
        String path = dir.resolve("exit.db").toString();
        Core core = new Core(path);
        CountDownLatch entered = new CountDownLatch(1), release = new CountDownLatch(1);
        ExecutorService worker = Executors.newSingleThreadExecutor();
        try {
            Future<?> pending = worker.submit(() -> {
                try {
                    core.importGuide(input, () -> {
                        entered.countDown();
                        try { release.await(); }
                        catch (InterruptedException e) { Thread.currentThread().interrupt(); }
                        return !core.isClosed();
                    });
                    throw new AssertionError("late import");
                } catch (IllegalStateException e) { assert "guideCancelled".equals(e.getMessage()); }
            });
            assert entered.await(10, TimeUnit.SECONDS);
            Future<?> disposal = core.closeAsync();
            assert core.isClosed() && !disposal.isDone() && disposal == core.closeAsync();
            try { core.request("kind", "snapshot"); throw new AssertionError(); }
            catch (IllegalStateException e) { assert "closed".equals(e.getMessage()); }
            release.countDown();
            pending.get(10, TimeUnit.SECONDS);
            disposal.get(10, TimeUnit.SECONDS);
            Core reopened = new Core(path);
            assert reopened.importGuide(input, () -> true).has("guide_feed");
            DownloadSession downloads = new DownloadSession();
            CountDownLatch started = new CountDownLatch(1), disconnected = new CountDownLatch(1);
            Future<?> network = worker.submit(() -> downloads.run(() -> {
                java.net.HttpURLConnection http = new java.net.HttpURLConnection(null) {
                    public void disconnect() { disconnected.countDown(); }
                    public void connect() {}
                    public boolean usingProxy() { return false; }
                };
                try {
                    DownloadSession.begin(http);
                    started.countDown();
                    assert disconnected.await(10, TimeUnit.SECONDS);
                    DownloadSession.check();
                    throw new AssertionError("late download");
                } catch (java.io.InterruptedIOException expected) {
                    assert reopened.isClosed();
                } catch (InterruptedException e) { throw new AssertionError(e); }
                finally { DownloadSession.end(http); }
            }));
            assert started.await(10, TimeUnit.SECONDS);
            reopened.closeAsync().get(5, TimeUnit.SECONDS);
            downloads.cancel();
            network.get(10, TimeUnit.SECONDS);
            downloads.run(() -> { throw new AssertionError("queued download"); });
            System.out.println("PASS exit during JNI, reopen, disposal independent of network and cancellation");
        } finally {
            release.countDown();
            worker.shutdownNow();
            core.close();
        }
    }
}
