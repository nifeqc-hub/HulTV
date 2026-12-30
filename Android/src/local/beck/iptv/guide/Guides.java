package local.beck.iptv;

import java.io.*;
import java.net.*;
import java.util.function.BooleanSupplier;
import org.json.*;
import static local.beck.iptv.Core.fields;

final class Guides {
    static final String LOCAL = "local-import";
    private final Core core;
    private final File cache;
    // Worker-confined. At most one temporary download is retained while browsing.
    private JSONObject staged;
    private boolean preparing;

    void discard() {
        if (staged != null) new File(staged.optString("file")).delete();
        staged = null;
    }

    void prepare(BooleanSupplier allowed) {
        if (staged != null || !allowed.getAsBoolean()) return;
        JSONArray ids = core.request("kind", "dueGuides", "now", now()).optJSONArray("due_guides");
        if (ids.length() == 0 || !allowed.getAsBoolean()) return;
        preparing = true;
        try { refresh(ids.optInt(0), true, allowed); }
        catch (Exception ignored) { /* Retry during the next ordinary check. */ }
        finally { preparing = false; }
    }
    private final SourceVault vault;

    Guides(Core core, File cache, SourceVault vault) {
        this.core = core;
        this.cache = cache;
        this.vault = vault;
        core.onGuideRead(this::prepareOwners);
    }

    private LiveSources subscriptions;
    private JSONArray sources;
    private boolean ownersReady;
    private long ownerHintGeneration;

    synchronized void setSources(LiveSources subscriptions, JSONArray sources) {
        this.subscriptions = subscriptions;
        this.sources = sources;
        ownersReady = false;
    }

    private synchronized void prepareOwners() {
        long currentHints = vault.hintGeneration();
        if (sources == null || (ownersReady && ownerHintGeneration == currentHints)) return;
        JSONObject snapshot = core.request("kind", "guideFeeds");
        JSONArray feeds = snapshot.optJSONArray("guide_feeds");
        if (feeds == null) return;
        JSONArray pairs = new JSONArray();
        java.util.Map<Integer, JSONArray> links = new java.util.HashMap<>();
        for (int i = 0; i < feeds.length(); i++) {
            JSONObject feed = feeds.optJSONObject(i);
            int id = feed.optInt("id");
            String owner = storedSubscriptionID(id);
            if ("".equals(owner)) continue;
            if (owner != null) pairs.put(new JSONArray().put(id).put(owner));
            String url = address(id);
            if (url.isEmpty()) continue;
            for (int j = 0; j < sources.length(); j++) {
                JSONObject source = sources.optJSONObject(j);
                String instance = source.optString("instance", "");
                if (source.isNull("kind") || instance.isEmpty() || instance.equals(owner)) continue;
                JSONArray addresses = links.get(j);
                if (addresses == null) {
                    addresses = subscriptions.guideAddresses(source);
                    links.put(j, addresses);
                }
                for (int k = 0; k < addresses.length(); k++) {
                    if (url.equals(addresses.optString(k))) pairs.put(new JSONArray().put(id).put(instance));
                }
            }
        }
        core.request("kind", "guideOwners", "owners", pairs, "version", snapshot.optJSONObject("guide_owner_version"));
        ownerHintGeneration = currentHints;
        ownersReady = true;
    }

    static long now() { return System.currentTimeMillis() / 1000; }

    JSONObject report() {
        return core.request("kind", "guideReport", "now", now()).optJSONObject("guide_report");
    }

    JSONObject sourceList() {
        return core.request("kind", "guideSourceList").optJSONObject("guide_report");
    }

    JSONObject access(int id) {
        return core.request("kind", "guideAccess", "id", id).optJSONObject("guide_access");
    }

    String address(int id) {
        try {
            JSONObject info = access(id);
            if (info == null) return "";
            String ref = info.optString("credential_ref", "");
            if (ref.isEmpty() || LOCAL.equals(ref)) return "";
            return vault.read(ref).optString("url", "");
        } catch (Exception ignored) { return ""; }
    }

    String storedSubscriptionID(int id) {
        try {
            JSONObject credentials = vault.read(access(id).getString("credential_ref"));
            return credentials.optString("guide_subscription_id", null);
        } catch (Exception unavailable) {
            return null;
        }
    }

    void manage(JSONObject report, int id, JSONObject edit) {
        String ref = access(id).optString("credential_ref");
        core.request("kind", "manageGuide", "id", id, "version", report.optLong("version"),
                "catalog", report.optLong("catalog"), "edit", edit);
        if ("delete".equals(edit.optString("operation")) && !LOCAL.equals(ref)) vault.remove(ref);
    }

    // The normal refresh loop pauses while a menu is visible. Check only the playing
    // subscription and the station selected by Rust, never all independent feeds.
    void syncPlaybackFeed(LiveSources subscriptions, JSONObject source, ChannelGuideData data,
                          boolean explicit, BooleanSupplier allowed) throws Exception {
        JSONObject station = data.guide == null ? null : data.guide.optJSONObject("station");
        int selected = station == null
                ? (data.guide == null ? -1 : data.guide.optInt("refresh_feed", -1))
                : station.optInt("feed", -1);
        boolean automatic = "automatic".equals(data.kind) || "unbound".equals(data.kind);
        boolean manual = "manual".equals(data.kind) || ("missing".equals(data.kind) && selected >= 0);
        if (!automatic && !manual) return;

        boolean checkLinks = automatic && (explicit || selected < 0 || !data.hasSummary());
        JSONArray links = checkLinks ? subscriptions.guideAddresses(source) : new JSONArray();
        if (selected < 0 && links.length() == 0) return;
        java.util.Set<String> missing = new java.util.HashSet<>();
        for (int i = 0; i < links.length(); i++) missing.add(links.getString(i));
        JSONArray candidates = new JSONArray();
        if (missing.isEmpty() && !explicit) {
            candidates.put(selected);
        } else {
            JSONArray feeds = core.request("kind", "guideFeeds").getJSONArray("guide_feeds");
            for (int i = 0; i < feeds.length() && allowed.getAsBoolean(); i++) {
                JSONObject feed = feeds.getJSONObject(i);
                int id = feed.getInt("id");
                boolean attached = !missing.isEmpty() && missing.remove(address(id));
                if ((attached || id == selected) && feed.optBoolean("enabled")) candidates.put(id);
            }
        }
        if (!allowed.getAsBoolean()) return;
        JSONArray due = explicit || candidates.length() == 0 ? candidates : core.request(
                "kind", "playbackGuideDue", "candidates", candidates, "now", now()).getJSONArray("due_guides");
        Exception firstFailure = null;
        for (int i = 0; i < due.length() && allowed.getAsBoolean(); i++) {
            int id = due.getInt(i);
            try { refresh(id, !explicit, allowed); }
            catch (Exception failure) {
                if (!allowed.getAsBoolean()) throw failure;
                if (firstFailure == null) firstFailure = failure;
            }
        }
        if (!missing.isEmpty() && allowed.getAsBoolean())
            syncSourceGuides(subscriptions, new JSONArray().put(source), allowed);
        if (firstFailure != null) throw firstFailure;
    }

    boolean syncSourceGuides(LiveSources subscriptions, JSONArray sources, BooleanSupplier allowed) {
        return syncSourceGuides(subscriptions, sources, allowed, 0);
    }

    void recheckSourceGuide(LiveSources subscriptions, JSONObject source, BooleanSupplier allowed) {
        if (!source.optBoolean("enabled", true) || !allowed.getAsBoolean()) return;
        int slot = source.optInt("slot");
        GuideRefreshLog.result(slot, "subscription_guide_links", "found", subscriptions.guideAddresses(source).length());
        syncSourceGuides(subscriptions, new JSONArray().put(source), allowed, slot);
    }

    private boolean syncSourceGuides(LiveSources subscriptions, JSONArray sources, BooleanSupplier allowed, int traceSlot) {
        if (subscriptions == null || sources == null || sources.length() == 0) return false;
        boolean addedAny = false;
        try {
            JSONArray candidates = subscriptions.guideCandidates(sources);
            if (traceSlot > 0) GuideRefreshLog.result(traceSlot, "guide_candidates", "found", candidates.length());
            if (candidates.length() == 0) return false;
            java.util.Set<String> existing = new java.util.HashSet<>();
            JSONArray feeds = core.request("kind", "guideFeeds").getJSONArray("guide_feeds");
            for (int i = 0; i < feeds.length() && allowed.getAsBoolean(); i++)
                existing.add(address(feeds.getJSONObject(i).getInt("id")));
            for (int i = 0; i < candidates.length() && allowed.getAsBoolean(); i++) {
                JSONObject item = candidates.optJSONObject(i);
                if (item == null) continue;
                String url = item.optString("address", "");
                if (url.isEmpty()) continue;
                if (existing.contains(url)) {
                    if (traceSlot > 0) GuideRefreshLog.result(traceSlot, "guide_source", "already_registered", 1);
                    continue;
                }
                try {
                    JSONObject state = sourceList();
                    if (state == null) break;
                    save(state, state.getInt("next"), item.optString("name", "EPG"),
                            item.optString("namespace", ""), url, false, item.optString("subscription_id"), allowed);
                    existing.add(url);
                    addedAny = true;
                    if (traceSlot > 0) GuideRefreshLog.result(traceSlot, "guide_source", "registered", 1);
                } catch (Exception failure) {
                    if (traceSlot > 0) GuideRefreshLog.failure(traceSlot, "guide_source", failure);
                }
            }
        } catch (Exception failure) {
            if (traceSlot > 0) GuideRefreshLog.failure(traceSlot, "guide_candidates", failure);
        }
        return addedAny;
    }

    void save(JSONObject preview, int id, String name, String namespace, String address, boolean once,
              BooleanSupplier allowed) throws Exception {
        String storedID = storedSubscriptionID(id);
        save(preview, id, name, namespace, address, once, storedID == null ? "" : storedID, allowed);
    }

    void save(JSONObject preview, int id, String name, String namespace, String address, boolean once,
              String subscriptionID, BooleanSupplier allowed) throws Exception {
        JSONObject state = sourceList();
        if (preview.getLong("version") != state.getLong("version") ||
                preview.getLong("catalog") != state.getLong("catalog")) throw new IOException();
        URL url = LiveSources.checked(address);
        JSONArray feeds = state.getJSONArray("feeds");
        for (int i = 0; i < feeds.length(); i++) {
            int otherID = feeds.getJSONObject(i).getInt("id");
            if (otherID == id) continue;
            String ref = access(otherID).getString("credential_ref");
            if (LOCAL.equals(ref)) continue;
            JSONObject stored;
            try { stored = vault.read(ref); }
            catch (Exception unavailable) { continue; }
            if (address.equals(stored.getString("url"))) throw new IOException("duplicateGuide");
        }
        JSONObject old = access(id);
        String ref = once ? LOCAL : vault.insert(fields("url", address, "guide_subscription_id", subscriptionID));
        try {
            download(url, id, name, namespace, ref, old,
                    old == null ? null : state.getLong("version"), allowed);
        } catch (Exception failure) {
            JSONObject stored = access(id);
            if (!once && (stored == null || !ref.equals(stored.optString("credential_ref")))) vault.remove(ref);
            throw failure;
        }
        synchronized (this) { ownersReady = false; }
        if (old != null && !LOCAL.equals(old.optString("credential_ref"))) vault.remove(old.getString("credential_ref"));
        if (once) core.request("kind", "automaticGuide", "id", id, "enabled", false);
    }

    void due(BooleanSupplier allowed) {
        JSONArray ids = core.request("kind", "dueGuides", "now", now()).optJSONArray("due_guides");
        if (staged != null) {
            boolean due = false;
            for (int i = 0; i < ids.length(); i++) due |= ids.optInt(i) == staged.optInt("id");
            if (!due) discard();
        }
        for (int i = 0; i < ids.length() && allowed.getAsBoolean(); i++) {
            try { refresh(ids.optInt(i), true, allowed); }
            catch (Exception ignored) { /* Failure belongs to this feed only. */ }
        }
    }

    boolean refresh(int id, boolean automatic, BooleanSupplier allowed) throws Exception {
        JSONObject previous = access(id);
        if (previous == null) throw new IOException();
        JSONObject feed = previous.getJSONObject("feed");
        String ref = previous.getString("credential_ref");
        if (LOCAL.equals(ref) || (automatic && (!feed.getBoolean("enabled") || !feed.getBoolean("automatic")))) return false;
        try {
            if (staged != null && staged.optInt("id") == id) {
                try {
                    if (allowed.getAsBoolean() && core.request("kind", "reuseStagedGuide", "update", staged, "now", now())
                            .optBoolean("reuse_staged_guide")) {
                        core.importGuide(staged, allowed);
                        return true;
                    }
                } finally { discard(); }
            }
            URL url = LiveSources.checked(vault.read(ref).getString("url"));
            return download(url, id, feed.getString("name"), feed.getString("namespace"), ref, previous, null, allowed);
        } catch (Exception e) {
            if (!preparing && allowed.getAsBoolean()) core.request("kind", "failedGuide", "id", id, "revision", feed.getLong("revision"));
            throw e;
        }
    }

    private boolean download(URL url, int id, String name, String namespace, String ref, JSONObject old,
                             Long replacement, BooleanSupplier allowed) throws Exception {
        long revision = old == null ? 0 : old.getJSONObject("feed").getLong("revision");
        boolean conditional = replacement == null && old != null && (!old.isNull("etag") || !old.isNull("modified"));
        boolean retried = false;
        long deadline = System.currentTimeMillis() + 45_000L;
        for (int hop = 0; hop <= 5 && allowed.getAsBoolean(); hop++) {
            HttpURLConnection http = (HttpURLConnection) url.openConnection();
            DownloadSession.begin(http);
            try {
                http.setInstanceFollowRedirects(false);
                http.setUseCaches(false);
                http.setConnectTimeout(8000);
                http.setReadTimeout(20000);
                http.setRequestProperty("User-Agent", LiveSources.resolveUserAgent(null, null));
                if (conditional) {
                    if (!old.isNull("etag")) http.setRequestProperty("If-None-Match", old.getString("etag"));
                    if (!old.isNull("modified")) http.setRequestProperty("If-Modified-Since", old.getString("modified"));
                }
                int status = http.getResponseCode();
                DownloadSession.check();
                if (!allowed.getAsBoolean()) throw new InterruptedIOException();
                JSONObject validation = fields("checked", now(), "etag", http.getHeaderField("ETag"),
                        "modified", http.getHeaderField("Last-Modified"));
                if (status == 304) {
                    if (conditional) {
                        core.request("kind", "unchangedGuide", "id", id, "revision", revision, "validation", validation);
                        return false;
                    }
                    if (retried) throw new IOException();
                    retried = true;
                    continue;
                }
                if (status == 301 || status == 302 || status == 303 || status == 307 || status == 308) {
                    String location = http.getHeaderField("Location");
                    if (location == null) throw new IOException("guideRedirectMissingLocation");
                    URL next = LiveSources.checked(new URL(url, location).toString());
                    if ("https".equals(url.getProtocol()) && !"https".equals(next.getProtocol()))
                        throw new IOException("guideRedirectDowngrade");
                    if (!LiveSources.sameOrigin(url, next)) {
                        conditional = false;
                    }
                    url = next;
                    continue;
                }
                if (status < 200 || status >= 300) throw new GuideRefreshLog.HttpFailure(status);
                File file = File.createTempFile("xmltv-", ".tmp", cache);
                try {
                    int remaining = 64 * 1024 * 1024;
                    try (InputStream input = http.getInputStream(); OutputStream out = new FileOutputStream(file)) {
                        byte[] buffer = new byte[32768];
                        for (int n; (n = input.read(buffer)) >= 0;) {
                            DownloadSession.check();
                            if (System.currentTimeMillis() > deadline) throw new SocketTimeoutException("guideDeadline");
                            remaining -= n;
                            if (remaining < 0 || !allowed.getAsBoolean()) throw new IOException("guideTooLarge");
                            out.write(buffer, 0, n);
                        }
                    }
                    if (!allowed.getAsBoolean()) throw new InterruptedIOException();
                    JSONObject update = fields("id", id, "name", name, "namespace", namespace, "credential_ref", ref,
                            "expected_revision", revision, "replacement_version", replacement,
                            "file", file.getAbsolutePath(), "validation", validation);
                    if (preparing) {
                        staged = update;
                        file = null;
                    } else {
                        try { core.importGuide(update, allowed); }
                        catch (IllegalStateException rejected) { throw new GuideRefreshLog.ImportFailure(rejected); }
                    }
                    return true;
                } finally { if (file != null) file.delete(); }
            } finally { DownloadSession.end(http); }
        }
        throw new IOException();
    }
}
