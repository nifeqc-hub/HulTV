package local.beck.iptv;

import android.util.Log;
import java.util.ArrayList;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicInteger;
import org.json.JSONObject;

/**
 * Live source / subscription management screens and batch refresh flow for {@link LiveActivity}.
 */
final class LiveSourcesController {
    private final LiveActivity host;

    LiveSourcesController(LiveActivity host) {
        this.host = host;
    }

    JSONObject source(int slot) {
        for (int i = 0; i < host.sources.length(); i++) {
            JSONObject item = host.sources.optJSONObject(i);
            if (item.optInt("slot") == slot) return item;
        }
        return null;
    }

    private JSONObject sourceCredentials(int slot) {
        try {
            JSONObject sub = host.core.request("kind", "subscription", "slot", slot).optJSONObject("subscription");
            if (sub == null || sub.isNull("credential_ref")) return null;
            return host.vault.read(sub.getString("credential_ref"));
        } catch (Exception ignored) { return null; }
    }

    int nextSourceSlot() {
        int max = 0;
        for (int i = 0; i < host.sources.length(); i++) {
            max = Math.max(max, host.sources.optJSONObject(i).optInt("slot"));
        }
        return max + 1;
    }

    void sourcesMenu(int focus) {
        sourcesMenu(focus, 0);
    }

    void sourcesMenu(int focus, int selectedSlot) {
        sourcesMenu(focus, selectedSlot, null);
    }

    void sourcesMenu(int focus, int selectedSlot, String returnFocus) {
        host.settingsPresentation = true;
        host.settingsSection = SettingsRail.Section.CHANNELS.ordinal();
        int nextSlot = nextSourceSlot();
        boolean hasRefreshable = false;
        int exportableCount = 0;
        for (int i = 0; i < host.sources.length(); i++) {
            JSONObject s = host.sources.optJSONObject(i);
            if (s.optBoolean("enabled", true) && !s.isNull("kind") && !LiveSources.pending(s)) hasRefreshable = true;
            if (!"xtream".equals(s.optString("kind")) && s.optInt("channel_count") > 0) exportableCount++;
        }
        final int exportCount = exportableCount;
        ArrayList<SourceCardPanel.PillAction> headerActions = new ArrayList<>();
        if (hasRefreshable) {
            headerActions.add(new SourceCardPanel.PillAction(host.getString(R.string.refresh_all), false, this::refreshAllSources));
        }
        headerActions.add(new SourceCardPanel.PillAction(host.getString(R.string.subscription_transfer), false, () ->
                new SourceTransferDialog(host, host.core, nextSlot, exportCount, (label, text) ->
                        host.runUpdate(nextSlot, 0, R.string.imported, () -> {
                            JSONObject result = host.core.request("kind", "import", "slot", nextSlot,
                                    "name", label, "namespace", "", "text", text);
                            host.vault.replaceHints(result.optJSONObject("guide_links"));
                            return result;
                        })
                ).show()));

        if (!host.raw.isEmpty()) {
            headerActions.add(new SourceCardPanel.PillAction("original", host.getString(R.string.original_sources),
                    false, () -> host.directory(true, null, false)));
        }

        ArrayList<SourceCardPanel.CardItem> items = new ArrayList<>();
        for (int i = 0; i < host.sources.length(); i++) {
            JSONObject item = host.sources.optJSONObject(i);
            int slot = item.optInt("slot");
            int count = item.optInt("channel_count");
            boolean enabled = item.optBoolean("enabled", true);
            boolean pending = LiveSources.pending(item);
            boolean canRefresh = enabled && !item.isNull("kind") && !pending;
            String detail = !enabled ? host.getString(R.string.disabled)
                    : pending ? host.getString(R.string.details_needed)
                    : host.quantity(R.plurals.channel_count_unit, count);
            String kind = item.isNull("kind") ? "m3u" : item.optString("kind", "m3u");
            ArrayList<SourceCardPanel.CardAction> cardActions = new ArrayList<>();
            if (canRefresh) {
                cardActions.add(new SourceCardPanel.CardAction(host.getString(R.string.refresh),
                        SourceCardPanel.CardAction.TONE_REFRESH,
                        () -> host.runUpdate(slot, 0, R.string.refreshed,
                                () -> host.subscriptions.refresh(item, null), () -> sourcesMenu(0, slot))));
            }
            cardActions.add(new SourceCardPanel.CardAction(host.getString(R.string.action_edit),
                    SourceCardPanel.CardAction.TONE_EDIT,
                    () -> sourceEditor(slot, kind, 0)));
            cardActions.add(new SourceCardPanel.CardAction(host.getString(R.string.delete),
                    SourceCardPanel.CardAction.TONE_DELETE,
                    () -> confirmDeleteSource(slot, item.optString("name"))));
            items.add(new SourceCardPanel.CardItem(
                    "slot:" + slot,
                    item.optString("name"),
                    detail,
                    enabled && !pending && count > 0,
                    () -> sourcePage(slot, 0),
                    cardActions
            ));
        }
        String focusId = returnFocus != null ? returnFocus
                : selectedSlot > 0 ? "slot:" + selectedSlot : (items.isEmpty() ? "add" : items.get(0).id);
        SourceCardPanel cardPanel = new SourceCardPanel(
                host,
                host.getString(R.string.channel_sources),
                host.sources.length() > 0 ? host.getString(R.string.settings_source_count, host.sources.length()) : null,
                host.sources.length() > 0,
                headerActions,
                null,
                host.getString(R.string.add_subscription),
                () -> addSourceChoice(nextSlot),
                items,
                null,
                focusId
        );
        host.mountCardPanel(cardPanel, () -> host.channelSettings(0));
    }

    private void confirmDeleteSource(int slot, String name) {
        new MenuDialogs(host).confirm(
                host.getString(R.string.delete_source) + " · " + name,
                host.getString(R.string.delete), () -> {
                    try {
                        JSONObject old = host.core.request("kind", "subscription", "slot", slot).optJSONObject("subscription");
                        JSONObject reply = host.core.request("kind", "removeSource", "slot", slot);
                        if (old != null && !old.isNull("credential_ref")) host.vault.remove(old.getString("credential_ref"));
                        host.vault.clearHints(slot);
                        if (reply.has("channels")) host.applySnapshot(reply, new ChannelDirectory(reply));
                        else host.sources = reply.optJSONArray("sources");
                        int adjacentSlot = 0;
                        for (int j = 0; j < host.sources.length(); j++) {
                            adjacentSlot = host.sources.optJSONObject(j).optInt("slot");
                            if (adjacentSlot > slot) break;
                        }
                        sourcesMenu(0, adjacentSlot);
                    } catch (Exception e) {
                        host.message(host.getString(R.string.couldn_t_delete));
                    }
                });
    }

    void addSourceChoice(int slot) {
        new LanSubscriptionDialog(host, slot, (kind, name, scope, credentials) ->
                host.runUpdate(slot, 0, R.string.subscription_saved, () ->
                        host.subscriptions.save(slot, name, scope, kind, credentials)),
                (label, text) -> host.runUpdate(slot, 0, R.string.imported, () -> {
                    JSONObject result = host.core.request("kind", "import", "slot", slot,
                            "name", label, "namespace", "", "text", text);
                    host.vault.replaceHints(result.optJSONObject("guide_links"));
                    return result;
                })
        ).show();
    }

    private void refreshAllSources() {
        if (host.updating) { host.message(host.getString(R.string.refreshing_try_again_later)); return; }
        int returnRow = host.focusedRow();
        ArrayList<JSONObject> targets = new ArrayList<>();
        for (int i = 0; i < host.sources.length(); i++) {
            JSONObject item = host.sources.optJSONObject(i);
            if (item != null && item.optBoolean("enabled", true) && !item.isNull("kind") && !LiveSources.pending(item))
                targets.add(item);
        }
        if (targets.isEmpty()) return;
        long session = host.foregroundSession;
        DownloadSession activeDownload = host.interruptDownloads();
        host.busy = true;
        host.waitingPage(R.string.updating, targets.size(), () -> {
            host.interruptDownloads();
            host.busy = false;
            sourcesMenu(returnRow);
        });
        long page = host.pageGeneration;
        host.runForegroundDownload(activeDownload, () -> {
            int threads = Math.min(host.lowMemoryDevice ? 2 : 3, targets.size());
            ExecutorService pool = Executors.newFixedThreadPool(threads);
            AtomicInteger completed = new AtomicInteger();
            AtomicInteger failedCount = new AtomicInteger();
            ArrayList<Future<?>> futures = new ArrayList<>(targets.size());
            try {
                for (JSONObject target : targets) {
                    futures.add(pool.submit(() -> activeDownload.run(() -> {
                        try {
                            host.subscriptions.refresh(target, null);
                        } catch (Exception e) {
                            failedCount.incrementAndGet();
                            Log.w("IPTV", "refreshAll slot=" + target.optInt("slot")
                                    + " failed: " + host.describeDownloadError(e));
                        }
                        int done = completed.incrementAndGet();
                        host.clock.post(() -> {
                            if (page == host.pageGeneration && session == host.foregroundSession)
                                host.waitingProgress(done, targets.size());
                        });
                    })));
                }
                for (Future<?> f : futures) {
                    try { f.get(); } catch (Exception ignored) {}
                }
            } finally {
                pool.shutdownNow();
            }
            JSONObject latest = null;
            try { latest = host.core.request("kind", "compactSnapshot"); } catch (IllegalStateException ignored) {}
            final JSONObject reply = latest;
            final ChannelDirectory dir = reply != null && reply.has("channels") ? new ChannelDirectory(reply) : null;
            final int failures = failedCount.get();
            host.runOnUiThread(() -> {
                if (session != host.foregroundSession || !host.foreground || host.isDestroyed() || host.isFinishing()) return;
                host.busy = false;
                if (reply != null && dir != null) host.applySnapshot(reply, dir);
                if (page == host.pageGeneration) {
                    sourcesMenu(returnRow);
                    if (failures > 0) {
                        host.message(host.getString(R.string.refreshed_with_failures, host.getString(R.string.refreshed), failures, targets.size()));
                    } else {
                        host.message(host.getString(R.string.refreshed));
                    }
                }
                host.syncSourceGuidesInBackground();
            });
        });
    }

    private void sourcePage(int slot, int focus) {
        JSONObject item = source(slot);
        if (item == null) { sourcesMenu(0); return; }
        host.page(item.optString("name"), () -> sourcesMenu(0, slot));
        if (!item.isNull("kind") && !LiveSources.pending(item)) {
            host.add(host.getString(R.string.refresh_now), () -> host.runUpdate(slot, 0, R.string.refreshed,
                    () -> host.subscriptions.refresh(item, null), () -> sourcePage(slot, 0)));
        }
        int start = host.actions.size();
        String editLabel = LiveSources.pending(item) ? host.getString(R.string.re_enter) : host.getString(R.string.edit_subscription);
        String kind = item.isNull("kind") ? "m3u" : item.optString("kind", "m3u");
        host.add(editLabel, () -> sourceEditor(slot, kind, start));
        boolean enabled = item.optBoolean("enabled", true);
        host.add(host.getString(enabled ? R.string.disable : R.string.enable), () -> {
            JSONObject reply = host.core.request("kind", "setSourceEnabled", "slot", slot, "enabled", !enabled);
            host.applySnapshot(reply);
            sourcePage(slot, start + 1);
        });
        host.add(host.getString(R.string.delete_source), () -> confirmDeleteSource(slot, item.optString("name")));
        host.show(Math.min(focus, host.actions.size() - 1));
    }

    void cancelUpload() {
        host.clearZapCover(false);
        LanSubscriptionDialog.dismissActive();
        SourceTransferDialog.dismissActive();
    }

    private void sourceEditor(int slot, String kind, int focus) {
        JSONObject item = source(slot);
        String name = item == null ? (kind.equals("xtream") ? "Xtream " : "M3U ") + slot : item.optString("name");
        String scope = item == null ? "" : item.optString("namespace");
        String title = item == null ? host.getString(R.string.add_subscription) : host.getString(R.string.replace_subscription);
        JSONObject creds = sourceCredentials(slot);
        String presetUrl = creds == null ? "" : creds.optString("url", creds.optString("server", ""));
        String presetUser = creds == null ? "" : creds.optString("user", "");
        String presetUa = creds == null ? "" : creds.optString("user_agent", "");
        String presetType = (creds != null && !creds.optString("live_input", "").isEmpty())
                ? creds.optString("live_input") : kind;
        long page = host.pageGeneration;
        new LanSubscriptionDialog(host, slot, title, name, scope, presetUrl, presetType, presetUser, presetUa,
                (chosenKind, label, namespace, newCreds) ->
                        host.runUpdate(slot, focus, R.string.subscription_saved,
                                () -> host.subscriptions.save(slot, label, namespace, chosenKind, newCreds),
                                () -> sourcePage(slot, focus))
        ).show(() -> {
            if (page == host.pageGeneration && host.foreground) host.restoreListFocus(focus);
        });
    }
}
