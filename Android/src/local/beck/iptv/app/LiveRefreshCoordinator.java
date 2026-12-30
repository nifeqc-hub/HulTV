package local.beck.iptv;

import android.os.SystemClock;
import android.util.Log;
import android.util.SparseLongArray;
import java.net.ConnectException;
import java.net.SocketTimeoutException;
import java.net.UnknownHostException;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;
import java.util.function.IntConsumer;
import java.util.function.Supplier;
import javax.net.ssl.SSLException;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Coordinates background downloads, source/rule periodic refresh, recovery,
 * EPG/guide background sync, playback guide preloading, and async programme queries for {@link LiveActivity}.
 */
final class LiveRefreshCoordinator {
    private static final long GUIDE_SYNC_INTERVAL_MS = 60_000L;

    private record PlaybackGuide(String channel, long revision, long readAt, JSONObject data) {}

    private interface ForegroundWork<T> {
        T run(IntConsumer progress) throws Exception;
    }

    private final LiveActivity host;
    private DownloadSession downloads = new DownloadSession();
    private boolean reconcile;

    private JSONObject pendingSnapshot;
    private ChannelDirectory pendingDirectory;
    private final Runnable publishPending = this::publishWhenIdle;

    private final Runnable checkGuides = this::refreshGuides;
    private volatile long guideGeneration;
    private final Runnable prepareGuide = this::prepareGuide;
    private long firstGuide;
    private boolean started;
    private volatile long refreshGeneration;
    private final Runnable checkDue = this::refreshDue;
    private final long coldStartAtMs = SystemClock.elapsedRealtime();

    private final SparseLongArray guideSyncTimes = new SparseLongArray();
    private final Set<Integer> pendingGuideSlots = new HashSet<>();

    private volatile long programmeReadGeneration;
    private volatile PlaybackGuide playbackGuide;
    private volatile long playbackGuideRevision;
    private final Runnable preloadPlaybackGuide = this::preparePlaybackGuide;

    LiveRefreshCoordinator(LiveActivity host) {
        this.host = host;
    }

    DownloadSession interruptDownloads() {
        downloads.cancel();
        downloads = new DownloadSession();
        return downloads;
    }

    void resetDownloads() {
        downloads = new DownloadSession();
    }

    void cancelDownloads() {
        downloads.cancel();
    }

    private void downloadJob(Runnable job) {
        if (!host.foreground) return;
        DownloadSession session = downloads;
        host.worker.execute(() -> session.run(job));
    }

    void runForegroundDownload(DownloadSession session, Runnable job) {
        if (!host.foreground) return;
        Core.ASYNC.execute(() -> session.run(job));
    }

    String describeDownloadError(Throwable error) {
        Throwable cause = error;
        while (cause.getCause() != null && cause.getCause() != cause) cause = cause.getCause();
        if (cause instanceof GuideRefreshLog.HttpFailure) {
            return "HTTP " + ((GuideRefreshLog.HttpFailure) cause).status;
        }
        String msg = cause.getMessage() == null ? "" : cause.getMessage();
        if (cause instanceof IllegalStateException && ("missingCredential".equals(msg) || "missingKey".equals(msg))) {
            return host.getString(R.string.err_missing_credential);
        }
        if (cause instanceof SocketTimeoutException) return host.getString(R.string.err_download_timeout);
        if (cause instanceof UnknownHostException) return host.getString(R.string.err_unknown_host);
        if (cause instanceof ConnectException) return host.getString(R.string.err_connect_failed);
        if (cause instanceof SSLException) return host.getString(R.string.err_tls_handshake);
        if ("redirectDowngrade".equals(msg) || "guideRedirectDowngrade".equals(msg)) {
            return host.getString(R.string.err_redirect_downgrade);
        }
        if ("playlistTooLarge".equals(msg) || "guideTooLarge".equals(msg)) {
            return host.getString(R.string.err_file_too_large);
        }
        if (cause instanceof GuideRefreshLog.ImportFailure) return host.getString(R.string.err_parse_failed);
        return cause.getClass().getSimpleName();
    }

    void reconcileIfNeeded() {
        if (host.catalog != null && reconcile) reconcileDirectory();
    }

    // A foreground change can race a successful transaction. Re-read only
    // after that worker has finished, without reviving its old menu.
    private void reconcileDirectory() {
        long session = host.foregroundSession;
        host.worker.execute(() -> {
            if (session != host.foregroundSession || !host.foreground) return;
            try {
                JSONObject snapshot = host.core.request("kind", "compactSnapshot");
                ChannelDirectory prepared = new ChannelDirectory(snapshot);
                host.clock.post(() -> {
                    if (!host.foreground || session != host.foregroundSession || host.core.isClosed()) return;
                    reconcile = false;
                    pendingSnapshot = snapshot;
                    pendingDirectory = prepared;
                    checkAuthorization();
                    publishWhenIdle();
                });
            } catch (IllegalStateException ignored) { /* Retry on a later foreground entry. */ }
        });
    }

    void publishWhenIdle() {
        host.clock.removeCallbacks(publishPending);
        if (!host.foreground || pendingSnapshot == null || host.isDestroyed() || host.isFinishing()) return;
        if (host.busy || host.playbackBusy || host.browsingSettings || !host.quiet()) {
            host.clock.postDelayed(publishPending, Core.Wake.RESUME.delay());
            return;
        }
        JSONObject snapshot = pendingSnapshot;
        ChannelDirectory directory = pendingDirectory;
        pendingSnapshot = null;
        pendingDirectory = null;
        if (host.catalogVersion != null && snapshot.optLong("catalog_version") < host.catalogVersion) return;
        try {
            host.applySnapshot(snapshot, directory);
            scheduleGuides(Core.Wake.INPUT);
        } catch (IllegalStateException e) {
            host.message(host.getString(R.string.can_t_load_channel_list));
        }
    }

    void dropPendingSnapshotOnTrim() {
        if (!host.foreground && pendingSnapshot != null) {
            pendingSnapshot = null;
            pendingDirectory = null;
            reconcile = true;
        }
    }

    JSONObject cachedPlaybackGuide(String id, long now) {
        PlaybackGuide cached = playbackGuide;
        if (cached == null || !id.equals(cached.channel()) || cached.revision() != playbackGuideRevision
                || now < cached.readAt()
                || now >= cached.data().optLong("wake_at", Long.MAX_VALUE)) return null;
        return cached.data();
    }

    void invalidatePlaybackGuide() {
        playbackGuideRevision++;
        playbackGuide = null;
        host.clock.removeCallbacks(preloadPlaybackGuide);
        if (host.programmeRulesEnabled && host.foreground && host.resumed && host.activeChannel() != null)
            host.clock.postDelayed(preloadPlaybackGuide, 180);
    }

    private void preparePlaybackGuide() {
        String channel = host.activeChannel();
        long revision = playbackGuideRevision;
        if (!host.programmeRulesEnabled || !host.foreground || !host.resumed || channel == null) return;
        host.programmeJob(() -> {
            if (!host.programmeRulesEnabled || revision != playbackGuideRevision) return;
            long now = Guides.now();
            JSONObject guide = cachedPlaybackGuide(channel, now);
            if (guide == null) guide = channelEntryGuide(channel, now);
            if (guide == null) return;
            long wake = guide.optLong("wake_at");
            host.clock.post(() -> {
                if (!host.foreground || !host.resumed || revision != playbackGuideRevision
                        || !channel.equals(host.activeChannel())) return;
                if (wake > now) host.clock.postDelayed(preloadPlaybackGuide,
                        Math.max(0L, wake * 1000 - System.currentTimeMillis()));
            });
        });
    }

    JSONObject channelEntryGuide(String id, long now) {
        if (host.core == null || host.core.isClosed()) return null;
        try {
            long revision = playbackGuideRevision;
            boolean currentTime = now == Guides.now();
            JSONObject result = host.core.request("kind", "channelGuide", "id", id, "now", now, "compact", true)
                    .optJSONObject("channel_guide");
            if (result != null && currentTime && revision == playbackGuideRevision) {
                playbackGuide = new PlaybackGuide(id, revision, now, result);
            }
            return result;
        } catch (IllegalStateException unavailable) {
            return null;
        }
    }

    void readPattern(JSONObject request, Consumer<JSONObject> show) {
        readProgramme(request, reply -> show.accept(reply.optJSONObject("programme_pattern")),
                R.string.frequency_unavailable_refresh_the_guide, null);
    }

    void readProgramme(JSONObject request, Consumer<JSONObject> show, Runnable failed) {
        readProgramme(request, show, R.string.reopen_this_page, failed);
    }

    private void readProgramme(JSONObject request, Consumer<JSONObject> show, int error, Runnable failed) {
        long page = host.pageGeneration;
        long requestId = ++programmeReadGeneration;
        host.programmeJob(() -> {
            if (page != host.pageGeneration || requestId != programmeReadGeneration) return;
            JSONObject reply;
            try { reply = host.core.send(request); }
            catch (IllegalStateException e) { reply = null; }
            JSONObject result = reply;
            host.runOnUiThread(() -> {
                if (page != host.pageGeneration || requestId != programmeReadGeneration
                        || !host.foreground || host.isFinishing() || host.isDestroyed()) return;
                if (result == null) {
                    if (failed != null) failed.run();
                    host.message(host.getString(error));
                } else show.accept(result);
            });
        });
    }

    <T> void prepareChannelSelection(Supplier<T> prepare, Consumer<T> ready) {
        long page = host.pageGeneration;
        host.programmeJob(() -> {
            if (page != host.pageGeneration) return;
            T result = prepare.get();
            host.clock.post(() -> {
                if (page == host.pageGeneration && host.foreground && !host.isDestroyed() && !host.isFinishing()) {
                    ready.accept(result);
                }
            });
        });
    }

    void importGuide(LiveActivity.GuideImport operation, Runnable back) {
        long session = host.foregroundSession;
        guideJob(() -> operation.run(() -> host.foreground && session == host.foregroundSession), back);
    }

    void refreshGuideBatch(List<Integer> feeds, Runnable back) {
        if (feeds.isEmpty()) { back.run(); return; }
        long session = host.foregroundSession;
        DownloadSession activeDownload = interruptDownloads();
        BooleanSupplier allowed = () -> host.foreground && session == host.foregroundSession && downloads == activeDownload;
        host.busy = true;
        host.waitingPage(R.string.working, feeds.size(), () -> {
            interruptDownloads();
            host.busy = false;
            back.run();
        });
        long page = host.pageGeneration;
        runForegroundDownload(activeDownload, () -> {
            int threads = Math.min(host.lowMemoryDevice ? 2 : 3, feeds.size());
            ExecutorService pool = Executors.newFixedThreadPool(threads);
            AtomicInteger completed = new AtomicInteger();
            AtomicInteger failedCount = new AtomicInteger();
            ArrayList<Future<?>> futures = new ArrayList<>(feeds.size());
            try {
                for (int id : feeds) {
                    futures.add(pool.submit(() -> activeDownload.run(() -> {
                        if (!allowed.getAsBoolean()) return;
                        try {
                            host.guides.refresh(id, false, allowed);
                        } catch (Exception e) {
                            failedCount.incrementAndGet();
                            Log.w("IPTV", "refreshGuide id=" + id + " failed: " + describeDownloadError(e));
                        }
                        int done = completed.incrementAndGet();
                        host.clock.post(() -> {
                            if (page == host.pageGeneration && session == host.foregroundSession)
                                host.waitingProgress(done, feeds.size());
                        });
                    })));
                }
                for (Future<?> f : futures) {
                    try { f.get(); } catch (Exception ignored) {}
                }
            } finally {
                pool.shutdownNow();
            }
            int failures = failedCount.get();
            host.runOnUiThread(() -> {
                if (session != host.foregroundSession || !host.foreground || host.isDestroyed() || host.isFinishing()) return;
                host.busy = false;
                invalidatePlaybackGuide();
                if (page == host.pageGeneration) {
                    back.run();
                    if (failures > 0) {
                        host.message(host.getString(R.string.refreshed_with_failures,
                                host.getString(R.string.refreshed), failures, feeds.size()));
                    } else {
                        host.message(host.getString(R.string.refreshed));
                    }
                }
            });
        });
    }

    void recheckSubscriptionGuide(JSONObject source, Runnable back) {
        long session = host.foregroundSession;
        BooleanSupplier allowed = () -> host.foreground && session == host.foregroundSession;
        runUpdate(source.optInt("slot"), 0, R.string.refreshed, () -> {
            try {
                return host.subscriptions.refresh(source, allowed, true);
            } finally {
                host.guides.recheckSourceGuide(host.subscriptions, source, allowed);
            }
        }, () -> {
            invalidatePlaybackGuide();
            back.run();
        });
    }

    void guideCandidates(Consumer<JSONArray> success, Runnable back) {
        JSONArray snapshot = host.sources;
        guideJob(() -> host.subscriptions.guideCandidates(snapshot), success, back);
    }

    void guideJob(Callable<String> operation, Runnable back) {
        guideJob(operation, notice -> { invalidatePlaybackGuide(); back.run(); host.message(notice); }, back);
    }

    <T> void guideJob(Callable<T> operation, Consumer<T> success, Runnable back) {
        job(operation, success, error -> {
            Log.w("IPTV", "guideJob failed: " + describeDownloadError(error));
            back.run();
            host.message(host.getString(R.string.check_the_url_and_content) + " (" + describeDownloadError(error) + ")");
        }, back);
    }

    <T> void job(Callable<T> operation, Consumer<T> success, Consumer<Exception> failed, Runnable onCancel) {
        job(0, progress -> operation.call(), success, failed, onCancel);
    }

    private <T> void job(int total, ForegroundWork<T> operation, Consumer<T> success,
                         Consumer<Exception> failed, Runnable onCancel) {
        long session = host.foregroundSession;
        DownloadSession activeDownload = interruptDownloads();
        host.busy = true;
        host.waitingPage(R.string.working, total, onCancel == null ? null : () -> {
            interruptDownloads();
            host.busy = false;
            onCancel.run();
        });
        long page = host.pageGeneration;
        runForegroundDownload(activeDownload, () -> {
            Runnable finish;
            try {
                T value = Objects.requireNonNull(operation.run(count -> host.clock.post(() -> {
                    if (page == host.pageGeneration && session == host.foregroundSession) host.waitingProgress(count, total);
                })));
                finish = () -> success.accept(value);
            } catch (Exception failure) { finish = () -> failed.accept(failure); }
            Runnable callback = finish;
            host.runOnUiThread(() -> {
                if (session != host.foregroundSession || !host.foreground || host.isDestroyed() || host.isFinishing()) return;
                host.busy = false;
                if (page != host.pageGeneration) return;
                try { callback.run(); }
                catch (IllegalStateException e) { host.settings(0); host.message(host.getString(R.string.reopen_this_page)); }
            });
        });
    }

    void schedulePreparation() {
        host.clock.removeCallbacks(prepareGuide);
        if (host.programmeRulesEnabled && host.foreground && !host.playbackBusy
                && host.guides != null && host.browsingSettings && host.browser != null)
            host.clock.postDelayed(prepareGuide, Core.Wake.INITIAL.delay());
    }

    private void prepareGuide() {
        if (!host.programmeRulesEnabled || !host.foreground || !host.browsingSettings
                || host.playbackBusy || host.browser == null) return;
        if (!host.quiet() || host.busy || host.updating) { schedulePreparation(); return; }
        long generation = guideGeneration;
        downloadJob(() -> {
            try {
                host.guides.prepare(() -> host.programmeRulesEnabled && host.foreground && generation == guideGeneration &&
                        host.browsingSettings && !host.playbackBusy && host.quiet());
            } catch (IllegalStateException ignored) { /* Normal wake will retry. */ }
        });
    }

    void pauseGuides() {
        host.clock.removeCallbacks(prepareGuide);
        guideGeneration++;
        host.clock.removeCallbacks(checkGuides);
    }

    void scheduleGuides(Core.Wake wake) {
        pauseGuides();
        if (!host.programmeRulesEnabled) return;
        if (host.guides != null && Core.canRefresh(host.foreground, host.busy || host.playbackBusy, host.browsingSettings))
            host.clock.postDelayed(checkGuides, Math.max(wake.delay(), firstGuide - SystemClock.elapsedRealtime()));
        else schedulePreparation();
    }

    void syncSourceGuidesInBackground() {
        if (!host.programmeRulesEnabled || host.guides == null || host.subscriptions == null
                || host.sources == null || host.sources.length() == 0) return;
        JSONArray snapshot = host.sources;
        long session = host.foregroundSession;
        downloadJob(() -> {
            boolean added = host.guides.syncSourceGuides(host.subscriptions, snapshot,
                    () -> host.programmeRulesEnabled && host.foreground && session == host.foregroundSession);
            if (added) {
                host.runOnUiThread(() -> {
                    if (host.foreground && session == host.foregroundSession) invalidatePlaybackGuide();
                });
            }
        });
    }

    // Keep playback reads on the programme queue. Only the network worker may repair a missing feed.
    boolean syncPlaybackGuide(String channel, ChannelGuideData data, int slot) {
        if (!host.foreground || host.playbackBusy || slot <= 0 || host.guides == null || host.subscriptions == null) return false;
        long now = SystemClock.elapsedRealtime();
        long retryAfter = guideSyncTimes.get(slot, -GUIDE_SYNC_INTERVAL_MS) + GUIDE_SYNC_INTERVAL_MS - now;
        if (retryAfter > 0) {
            host.statusHud.retryGuideSyncAfter(retryAfter);
            return false;
        }
        JSONObject source = host.sourcesController.source(slot);
        if (source == null || !pendingGuideSlots.add(slot)) return false;
        long session = host.foregroundSession;
        DownloadSession download = downloads;
        host.worker.execute(() -> {
            BooleanSupplier allowed = () ->
                    host.foreground && !host.playbackBusy && session == host.foregroundSession && !download.isCancelled();
            boolean completedAttempt = false;
            try {
                completedAttempt = download.call(() -> {
                    if (!allowed.getAsBoolean()) return false;
                    try {
                        host.guides.syncPlaybackFeed(host.subscriptions, source, data, false, allowed);
                    } catch (Exception ignored) { /* A failed request still counts toward the cooldown. */ }
                    return allowed.getAsBoolean();
                });
            } catch (Exception ignored) { /* A cancelled session never started the refresh. */ }
            boolean completed = completedAttempt;
            host.clock.post(() -> {
                if (session != host.foregroundSession) return;
                pendingGuideSlots.remove(slot);
                if (completed) guideSyncTimes.put(slot, SystemClock.elapsedRealtime());
                if (!host.foreground || host.statusHud == null || !host.statusHud.isOpen()
                        || host.playback.playingSource() != slot) return;
                if (channel.equals(host.activeChannel()) && !completed) host.statusHud.guideSyncDeferred();
                else host.statusHud.guideChanged();
            });
        });
        return true;
    }

    private void refreshGuides() {
        if (!host.programmeRulesEnabled) return;
        if (!host.quiet() || host.updating) {
            host.clock.postDelayed(checkGuides, Core.Wake.RESUME.delay());
            return;
        }
        if (!Core.canRefresh(host.foreground, host.busy || host.playbackBusy, host.browsingSettings)) return;
        long generation = guideGeneration;
        String current = host.activeChannel();
        JSONArray sourceSnapshot = host.sources;
        downloadJob(() -> {
            try {
                BooleanSupplier allowed = () -> host.programmeRulesEnabled && host.foreground && !host.playbackBusy
                        && host.quiet() && generation == guideGeneration;
                if (allowed.getAsBoolean()) {
                    host.guides.syncSourceGuides(host.subscriptions, sourceSnapshot, allowed);
                }
                if (allowed.getAsBoolean()) host.guides.due(allowed);
                if (allowed.getAsBoolean() && host.programmeRulesEnabled) {
                    host.core.request("kind", "prepareGuideWindow", "now", Guides.now(), "current", current);
                    if (allowed.getAsBoolean() && host.programmeRulesEnabled)
                        host.core.request("kind", "prepareCurated", "now", Guides.now());
                }
                if (allowed.getAsBoolean()) host.core.request("kind", "updateGuideCoverageSnapshot", "now", Guides.now());
            } catch (IllegalStateException ignored) { /* Retry on the next foreground check. */ }
            host.clock.post(() -> {
                if (generation == guideGeneration) {
                    invalidatePlaybackGuide();
                    scheduleGuides(host.quiet() ? Core.Wake.HOURLY : Core.Wake.RESUME);
                }
            });
        });
    }

    private void checkAuthorization() {
        if (host.selectedId == null || host.isDestroyed() || host.isFinishing()) return;
        JSONObject binding = host.core.request("kind", "playbackBinding",
                "original", host.selectedId.startsWith("raw:")).optJSONObject("playback_binding");
        if (binding != null && binding.optBoolean("stop")) host.stop();
    }

    void recoverSources(long id, JSONArray slots) {
        DownloadSession recovery = host.playback.recoveryDownload(id);
        if (recovery == null || recovery.isCancelled()) return;
        if (host.subscriptions == null) {
            // Early restoration can fail before prepareDirectory publishes its result.
            host.startDirectoryPreparation();
            host.worker.execute(() -> host.clock.post(() -> {
                if (!host.playback.recovering(id)) return;
                if (host.subscriptions == null) host.playback.refreshed(id);
                else recoverSources(id, slots);
            }));
            return;
        }
        long session = host.foregroundSession;
        long[] completed = new long[slots.length()];
        JSONObject[] inputs = new JSONObject[slots.length()];
        for (int i = 0; i < slots.length(); i++) {
            int slot = slots.optInt(i);
            completed[i] = host.subscriptions.generation(slot);
            inputs[i] = host.sourcesController.source(slot);
        }
        downloadJob(() -> recovery.run(() -> {
            BooleanSupplier valid = () -> !recovery.isCancelled()
                    && host.foreground && session == host.foregroundSession && host.playback.recovering(id);
            boolean changed = false;
            for (int i = 0; i < inputs.length && valid.getAsBoolean(); i++) {
                String trace = "refresh attempt=" + id + " slot=" + slots.optInt(i);
                if (inputs[i] == null || completed[i] != host.subscriptions.generation(slots.optInt(i))) {
                    AppLogStore.record("PLAYBACK", trace + (inputs[i] == null ? " missing" : " already-updated"));
                    continue;
                }
                long begin = SystemClock.elapsedRealtime();
                try {
                    JSONObject result = host.subscriptions.refresh(inputs[i], valid);
                    AppLogStore.record("PLAYBACK", trace + " changed=" + result.optBoolean("catalog_changed")
                            + " elapsedMS=" + (SystemClock.elapsedRealtime() - begin));
                    if (result.optBoolean("catalog_changed")) {
                        changed = true;
                        host.clock.post(this::checkAuthorization);
                    }
                } catch (Exception error) {
                    AppLogStore.record("PLAYBACK", trace + (recovery.isCancelled() ? " cancelled=" : " failed=")
                            + error.getClass().getSimpleName()
                            + " elapsedMS=" + (SystemClock.elapsedRealtime() - begin));
                }
            }
            // The core has already published the new routes. Do not block playback
            // on rebuilding menus for a large channel library.
            host.clock.post(() -> host.playback.refreshed(id));
            if (changed) {
                try {
                    JSONObject snapshot = host.core.request("kind", "compactSnapshot");
                    ChannelDirectory directory = new ChannelDirectory(snapshot);
                    host.clock.post(() -> {
                        if (session != host.foregroundSession || !host.foreground
                                || host.isDestroyed() || host.isFinishing()) return;
                        host.applySnapshot(snapshot, directory);
                        scheduleGuides(Core.Wake.INPUT);
                    });
                } catch (IllegalStateException ignored) { /* The core already owns the committed routes. */ }
            }
        }));
    }

    void runUpdate(int slot, int focus, int success, Callable<JSONObject> operation, Runnable back) {
        if (host.updating) { host.message(host.getString(R.string.refreshing_try_again_later)); return; }
        long session = host.foregroundSession;
        DownloadSession activeDownload = interruptDownloads();
        Runnable returnToSource = back != null ? back : () -> host.sourcesController.sourcesMenu(focus, slot);
        host.busy = true;
        host.waitingPage(R.string.updating, 0, () -> {
            interruptDownloads();
            host.busy = false;
            returnToSource.run();
        });
        long page = host.pageGeneration;
        runForegroundDownload(activeDownload, () -> {
            JSONObject result;
            Exception failure = null;
            try { result = operation.call(); }
            catch (Exception e) {
                failure = e;
                Log.w("IPTV", "sourceUpdate slot=" + slot + " failed: " + describeDownloadError(e));
                result = null;
            }
            // A failed reply can follow a successful commit. Reconcile on the worker.
            boolean failed = result == null;
            if (failed) {
                try { result = host.core.request("kind", "compactSnapshot"); }
                catch (IllegalStateException ignored) { /* Keep the previous directory. */ }
            }
            final JSONObject reply = result;
            final String reason = failure == null ? "" : describeDownloadError(failure);
            if (reply != null && reply.has("channels")) host.clock.post(this::checkAuthorization);
            final ChannelDirectory directory = reply != null && reply.has("channels") ? new ChannelDirectory(reply) : null;
            host.runOnUiThread(() -> {
                if (session != host.foregroundSession || !host.foreground || host.isDestroyed() || host.isFinishing()) return;
                host.busy = false;
                if (reply == null) {
                    if (page == host.pageGeneration) {
                        returnToSource.run();
                        host.message(host.getString(R.string.can_t_load_channel_list) + (reason.isEmpty() ? "" : " (" + reason + ")"));
                    }
                    return;
                }
                if (directory != null) host.applySnapshot(reply, directory);
                else if (reply.has("sources")) {
                    host.sources = reply.optJSONArray("sources");
                    host.guides.setSources(host.subscriptions, host.sources);
                }
                if (page == host.pageGeneration) {
                    returnToSource.run();
                    if (failed) {
                        host.message(host.getString(R.string.update_failed_previous_list_kept)
                                + (reason.isEmpty() ? "" : " (" + reason + ")"));
                    } else {
                        host.message(host.getString(reply.has("channels") ? success : R.string.up_to_date));
                    }
                }
                if (!failed && back == null) syncSourceGuidesInBackground();
            });
        });
    }

    void startRefresh() {
        long now = SystemClock.elapsedRealtime();
        if (!started) firstGuide = now + Core.Wake.INITIAL.delay();
        host.clock.removeCallbacks(checkDue);
        long freezeRemaining = started ? 0L : Math.max(0L, 5_000L - (now - coldStartAtMs));
        if (freezeRemaining > 0L) {
            host.clock.postDelayed(checkDue, freezeRemaining);
        } else {
            host.clock.post(checkDue);
        }
        scheduleGuides(started ? Core.Wake.RESUME : Core.Wake.INITIAL);
        started = true;
    }

    void rescheduleDueAfterResume() {
        host.clock.removeCallbacks(checkDue);
        host.clock.postDelayed(checkDue, Core.Wake.RESUME.delay());
    }

    private void refreshDue() {
        if (!host.foreground || host.subscriptions == null) return;
        host.clock.removeCallbacks(checkDue);
        if (host.updating || !host.quiet() || host.playbackBusy || host.busy || host.browsingSettings) {
            host.clock.postDelayed(checkDue, Core.Wake.RESUME.delay());
            return;
        }
        long generation = ++refreshGeneration;
        boolean occupied = host.busy || host.updating || host.playbackBusy;
        boolean browsing = host.browsingSettings;
        host.worker.execute(() -> {
            try {
                JSONObject plan = host.core.request("kind", "refreshPlan", "now", Guides.now(),
                        "busy", occupied, "browsing", browsing).optJSONObject("refresh_plan");
                host.runOnUiThread(() -> applyRefreshPlan(generation, plan));
            } catch (IllegalStateException e) {
                host.runOnUiThread(() -> {
                    if (host.foreground && generation == refreshGeneration) {
                        host.clock.postDelayed(checkDue, Core.Wake.RESUME.delay());
                    }
                });
            }
        });
    }

    private void applyRefreshPlan(long generation, JSONObject plan) {
        if (!host.foreground || generation != refreshGeneration) return;
        if (!host.quiet() || (plan.optBoolean("check_rules")
                && !Core.canRefresh(host.foreground, host.busy || host.updating || host.playbackBusy, host.browsingSettings))) {
            refreshDue();
            return;
        }
        host.clock.postDelayed(checkDue, plan.optLong("check_after") * 1000);
        if (!plan.optBoolean("check_rules")) return;
        JSONArray due = plan.optJSONArray("sources");
        host.updating = true;
        downloadJob(() -> {
            BooleanSupplier allowed = () -> generation == refreshGeneration
                    && host.quiet() && Core.canRefresh(host.foreground, host.playbackBusy, host.browsingSettings);
            boolean changed = false;
            JSONArray checkedSources = null;
            JSONObject latest = null;
            try {
                if (allowed.getAsBoolean() && host.channelNavigationEnabled) {
                    RuleMenu rules = host.ensureChannelRules();
                    if (rules != null) changed = rules.refreshDue(allowed);
                }
            } catch (IllegalStateException ignored) {}
            try {
                if (allowed.getAsBoolean() && host.programmeRulesEnabled) {
                    RuleMenu rules = host.ensureProgrammeRules();
                    if (rules != null) changed |= rules.refreshDue(allowed);
                }
            } catch (IllegalStateException ignored) {}
            if (changed) host.clock.post(this::checkAuthorization);
            for (int i = 0; i < due.length() && allowed.getAsBoolean(); i++) {
                try {
                    // Finish an already started download even if playback begins switching.
                    JSONObject result = host.subscriptions.refresh(due.optJSONObject(i),
                            () -> host.foreground && generation == refreshGeneration && !host.browsingSettings);
                    if (result.optBoolean("catalog_changed")) {
                        changed = true;
                        host.clock.post(this::checkAuthorization);
                    }
                    checkedSources = result.optJSONArray("sources");
                } catch (Exception ignored) { /* Preserve the last successful directory. */ }
            }
            // Publish one complete directory for all successful commits in this batch.
            ChannelDirectory prepared = null;
            if (changed) {
                try {
                    latest = host.core.request("kind", "compactSnapshot");
                    prepared = new ChannelDirectory(latest);
                } catch (IllegalStateException ignored) { /* Keep the previous display. */ }
            }
            final JSONObject snapshot = latest;
            final ChannelDirectory directory = prepared;
            final boolean needsReload = changed;
            final JSONArray metadata = checkedSources;
            host.runOnUiThread(() -> {
                if (generation != refreshGeneration || !host.foreground) return;
                host.updating = false;
                if (host.isDestroyed() || host.isFinishing()) return;
                if (!needsReload) {
                    if (metadata != null && allowed.getAsBoolean()) host.sources = metadata;
                    return;
                }
                if (directory == null) { host.message(host.getString(R.string.can_t_load_channel_list)); return; }
                pendingSnapshot = snapshot;
                pendingDirectory = directory;
                publishWhenIdle();
            });
        });
    }

    void onStop() {
        downloads.cancel();
        pendingGuideSlots.clear();
        guideSyncTimes.clear();
        reconcile |= host.busy || host.updating || (host.playback != null && host.playbackBusy);
        firstGuide = 0;
        host.clock.removeCallbacks(publishPending);
        pauseGuides();
        refreshGeneration++;
        host.clock.removeCallbacks(checkDue);
    }
}
