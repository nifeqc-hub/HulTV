package local.beck.iptv;

import android.net.Uri;
import java.io.*;
import java.net.*;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;
import org.json.JSONArray;
import java.util.function.BooleanSupplier;
import tve.engine.core.TVELiveProtocol;
import static local.beck.iptv.Core.fields;

final class LiveSources {
    private static volatile String defaultUserAgent = "MediaPlayer/1.0";
    private static volatile String globalUserAgent = "";

    static void setDefaultUserAgent(String raw) {
        String clean = sanitizeUserAgent(raw);
        if (!clean.isEmpty()) defaultUserAgent = clean;
    }

    static void setGlobalUserAgent(String raw) {
        globalUserAgent = sanitizeUserAgent(raw);
    }

    static String sanitizeUserAgent(String raw) {
        if (raw == null) return "";
        StringBuilder sb = new StringBuilder(Math.min(raw.length(), 256));
        for (int i = 0; i < raw.length() && sb.length() < 256; i++) {
            char c = raw.charAt(i);
            if (c >= 32 && c <= 126) sb.append(c);
        }
        return sb.toString().trim();
    }

    static String resolveUserAgent(String custom, String globalOverride) {
        String c = sanitizeUserAgent(custom);
        if (!c.isEmpty()) return c;
        String g = sanitizeUserAgent(globalOverride != null ? globalOverride : globalUserAgent);
        if (!g.isEmpty()) return g;
        return defaultUserAgent;
    }

    private final Core core;
    private final SourceVault vault;
    // Downloads serialize on LiveActivity's worker. A queued recovery joins any
    // refresh that finished after it was requested, including a failed download.
    private final java.util.concurrent.ConcurrentHashMap<Integer, Long> completed =
            new java.util.concurrent.ConcurrentHashMap<>();

    long generation(int slot) { return completed.getOrDefault(slot, 0L); }

    LiveSources(Core core, SourceVault vault) {
        this.core = core;
        this.vault = vault;
    }

    static boolean pending(JSONObject source) {
        return source != null && !source.isNull("kind") && source.isNull("last_success");
    }

    static URL checked(String address) throws IOException {
        URL url = new URL(address);
        if (!("http".equals(url.getProtocol()) || "https".equals(url.getProtocol()))
                || url.getHost().isEmpty() || url.getUserInfo() != null) throw new IOException();
        return url;
    }

    static URI checkedDirectStream(String rawAddress) throws IOException {
        if (rawAddress == null) throw new IOException("emptyAddress");
        try {
            return TVELiveProtocol.validateUrl(rawAddress);
        } catch (IllegalArgumentException e) {
            throw new IOException("unsupportedStreamUrl", e);
        }
    }

    private static URL resolveRedirect(URL base, String location) throws IOException {
        try {
            URI next = TVELiveProtocol.resolveLocationUri(base.toURI(), location);
            return checked(next.toString());
        } catch (URISyntaxException | IllegalArgumentException e) {
            throw new IOException("invalidRedirect", e);
        }
    }

    private static Uri.Builder panel(JSONObject credentials) throws Exception {
        String address = credentials.getString("url");
        checked(address);
        Uri base = Uri.parse(address);
        String path = base.getEncodedPath();
        path = path == null ? "" : path.replaceFirst("(/player_api[.]php)?/*$", "");
        return base.buildUpon().encodedPath(path).clearQuery().fragment(null);
    }

    static String stream(JSONObject credentials, String id) throws Exception {
        if (!id.matches("[1-9][0-9]*")) throw new IOException();
        return panel(credentials).appendPath("live").appendPath(credentials.getString("user"))
                .appendPath(credentials.getString("password")).appendPath(id + ".m3u8").build().toString();
    }

    private static String api(JSONObject credentials, String action) throws Exception {
        Uri.Builder b = endpoint(credentials, "player_api.php");
        if (action != null) b.appendQueryParameter("action", action);
        return fetch(b.build().toString(), null, null, credentials.optString("user_agent", ""));
    }

    private static Uri.Builder endpoint(JSONObject credentials, String path) throws Exception {
        Uri.Builder b = panel(credentials).appendPath(path);
        for (String field : new String[]{"user", "password"}) {
            String value = credentials.getString(field);
            if (value.isEmpty() || value.equals(".") || value.equals("..")) throw new IOException();
            b.appendQueryParameter(field.equals("user") ? "username" : field, value);
        }
        return b;
    }

    // Called on the worker only. Keep addresses in memory until the user chooses a host.
    JSONArray guideCandidates(JSONArray sources) throws Exception {
        JSONObject hints = new JSONObject();
        JSONObject bySlot = new JSONObject();
        for (int i = 0; i < sources.length(); i++) {
            JSONObject source = sources.getJSONObject(i);
            int slot = source.getInt("slot");
            String key = Integer.toString(slot);
            JSONArray addresses = guideAddresses(source);
            if (addresses.length() > 0) {
                hints.put(key, addresses);
                bySlot.put(key, source);
            }
        }
        JSONArray positions = core.request("kind", "guideCandidates", "hints", hints).getJSONArray("guide_candidates");
        JSONArray result = new JSONArray();
        for (int i = 0; i < positions.length(); i++) {
            JSONArray pair = positions.getJSONArray(i);
            String key = Integer.toString(pair.getInt(0));
            String address = hints.getJSONArray(key).getString(pair.getInt(1));
            JSONObject source = bySlot.getJSONObject(key);
            result.put(fields("name", source.getString("name"), "namespace", source.getString("namespace"),
                    "address", address, "host", checked(address).getHost(), "id", key + "." + pair.getInt(1),
                    "subscription_id", source.isNull("kind") ? "" : source.optString("instance")));
        }
        return result;
    }

    JSONArray guideAddresses(JSONObject source) {
        int slot = source.optInt("slot");
        if (pending(source)) return new JSONArray();
        try {
            if ("xtream".equals(source.optString("kind"))) {
                JSONObject identity = subscription(slot);
                JSONObject login = vault.read(identity.getString("credential_ref"));
                return new JSONArray().put(endpoint(login, "xmltv.php").build().toString());
            }
            return vault.guideHints(slot);
        } catch (Exception unavailable) {
            return new JSONArray();
        }
    }

    static String rules(String address) throws Exception {
        return fetch(address, null, null);
    }

    static String fetch(String address, JSONObject previous, JSONObject metadata) throws Exception {
        return fetch(address, previous, metadata, null);
    }

    static boolean sameOrigin(URL current, URL next) {
        int currentPort = current.getPort() < 0 ? current.getDefaultPort() : current.getPort();
        int nextPort = next.getPort() < 0 ? next.getDefaultPort() : next.getPort();
        return current.getProtocol().equals(next.getProtocol())
                && current.getHost().equalsIgnoreCase(next.getHost()) && currentPort == nextPort;
    }

    private static String decodeText(byte[] raw) {
        String text;
        try {
            text = StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
                    .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(raw)).toString();
        } catch (java.nio.charset.CharacterCodingException ignored) {
            try {
                text = java.nio.charset.Charset.forName("GB18030").newDecoder()
                        .onMalformedInput(java.nio.charset.CodingErrorAction.REPLACE)
                        .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPLACE)
                        .decode(ByteBuffer.wrap(raw)).toString();
            } catch (Exception fallback) {
                text = new String(raw, StandardCharsets.UTF_8);
            }
        }
        return text.startsWith("\uFEFF") ? text.substring(1) : text;
    }

    static String fetch(String address, JSONObject previous, JSONObject metadata, String userAgent) throws Exception {
        URL url = checked(address);
        JSONObject validators = previous;
        long deadline = System.currentTimeMillis() + 25_000L;
        for (int hop = 0; hop <= 5; hop++) {
            HttpURLConnection http = (HttpURLConnection) url.openConnection();
            DownloadSession.begin(http);
            try {
                http.setInstanceFollowRedirects(false);
                http.setUseCaches(false);
                http.setConnectTimeout(DownloadSession.timeout(8000));
                http.setReadTimeout(DownloadSession.timeout(12000));
                http.setRequestProperty("User-Agent", resolveUserAgent(userAgent, null));
                if (validators != null) {
                    if (!validators.isNull("etag")) http.setRequestProperty("If-None-Match", validators.getString("etag"));
                    if (!validators.isNull("modified")) http.setRequestProperty("If-Modified-Since", validators.getString("modified"));
                }
                int status = http.getResponseCode();
                DownloadSession.check();
                if (status == 304 && validators != null &&
                        (!validators.isNull("etag") || !validators.isNull("modified"))) return null;
                if (status == 301 || status == 302 || status == 303 || status == 307 || status == 308) {
                    String location = http.getHeaderField("Location");
                    if (location == null || location.trim().isEmpty()) throw new IOException("redirectMissingLocation");
                    URL next = resolveRedirect(url, location);
                    if ("https".equals(url.getProtocol()) && !"https".equals(next.getProtocol()))
                        throw new IOException("redirectDowngrade");
                    if (!sameOrigin(url, next)) validators = null;
                    url = next;
                    continue;
                }
                if (status < 200 || status >= 300) throw new GuideRefreshLog.HttpFailure(status);
                if (metadata != null) metadata.put("base", url.toString()).put("etag", http.getHeaderField("ETag"))
                        .put("modified", http.getHeaderField("Last-Modified"));
                try (InputStream input = http.getInputStream()) {
                    ByteArrayOutputStream out = new ByteArrayOutputStream();
                    byte[] buffer = new byte[32768];
                    for (int n; (n = input.read(buffer)) >= 0;) {
                        DownloadSession.check();
                        if (System.currentTimeMillis() > deadline) throw new SocketTimeoutException("downloadDeadline");
                        if (out.size() + n > 8 * 1024 * 1024 || Thread.currentThread().isInterrupted()) throw new IOException("playlistTooLarge");
                        out.write(buffer, 0, n);
                    }
                    DownloadSession.check();
                    return decodeText(out.toByteArray());
                }
            } finally { DownloadSession.end(http); }
        }
        throw new IOException("tooManyRedirects");
    }

    private JSONObject subscription(int slot) {
        return core.request("kind", "subscription", "slot", slot).optJSONObject("subscription");
    }

    JSONObject refresh(JSONObject source, BooleanSupplier allowed) throws Exception {
        return refresh(source, allowed, false);
    }

    JSONObject refresh(JSONObject source, BooleanSupplier allowed, boolean recheckGuideHints) throws Exception {
        int slot = source.getInt("slot");
        if (allowed != null && !source.optBoolean("enabled", true)) throw new InterruptedIOException();
        JSONObject old = subscription(slot);
        if (old == null) {
            if (recheckGuideHints) GuideRefreshLog.result(slot, "subscription", "missing", 0);
            throw new IOException();
        }
        if (allowed != null && (!allowed.getAsBoolean()
                || old.optLong("last_success") != source.optLong("last_success"))) {
            if (recheckGuideHints) GuideRefreshLog.result(slot, "subscription", "refresh_superseded", 0);
            throw new InterruptedIOException();
        }
        try {
            JSONObject credentials;
            try {
                credentials = vault.read(old.getString("credential_ref"));
            } catch (Exception failure) {
                if (recheckGuideHints) GuideRefreshLog.failure(slot, "subscription_credentials", failure);
                throw failure;
            }
            return update(slot, source.getString("name"), source.getString("namespace"),
                    old.getString("kind"), credentials, old, true, allowed,
                    recheckGuideHints);
        } finally {
            completed.merge(slot, 1L, Long::sum);
        }
    }

    JSONObject save(int slot, String name, String namespace, String kind, JSONObject credentials) throws Exception {
        return update(slot, name, namespace, kind, credentials, subscription(slot), false, null, false);
    }

    private JSONObject update(int slot, String name, String namespace, String kind, JSONObject credentials,
                           JSONObject old, boolean refresh, BooleanSupplier allowed, boolean recheckGuideHints) throws Exception {
        long revision = old == null ? 0 : old.getLong("revision");
        JSONObject update = fields("slot", slot, "name", name, "namespace", namespace,
                "kind", kind, "expected_revision", revision);
        String body;
        if (kind.equals("xtream")) {
            core.request("kind", "validateXtream", "text", api(credentials, null));
            update.put("categories", api(credentials, "get_live_categories"));
            body = api(credentials, "get_live_streams");
        } else {
            String liveInput = credentials.optString("live_input", "");
            if ("direct".equals(liveInput)) {
                body = directLineup(credentials, name);
            } else if ("hdhomerun".equals(liveInput)) {
                body = hdHomeRunLineup(credentials);
            } else if ("tvheadend".equals(liveInput)) {
                body = tvheadendLineup(credentials);
            } else if ("enigma2".equals(liveInput)) {
                body = enigma2Lineup(credentials);
            } else if ("boxcast".equals(liveInput)) {
                body = boxCastLineup(credentials, name);
            } else if ("mirakurun".equals(liveInput)) {
                body = mirakurunLineup(credentials);
            } else if ("nextpvr".equals(liveInput)) {
                body = nextPvrLineup(credentials);
            } else if ("dvbviewer".equals(liveInput)) {
                body = dvbViewerLineup(credentials);
            } else if ("fritzbox".equals(liveInput)) {
                body = fritzBoxLineup(credentials);
            } else if ("channels_dvr".equals(liveInput)) {
                body = channelsDvrLineup(credentials);
            } else if ("jellyfin".equals(liveInput) || "emby".equals(liveInput)) {
                body = mediaServerLineup(credentials, liveInput);
            } else if ("plex".equals(liveInput)) {
                body = plexLineup(credentials);
            } else {
                // A 304 has no header to recover after a missing local hint cache.
                JSONObject validators = refresh && !recheckGuideHints && vault.hasGuideHints(slot) ? old : null;
                try {
                    body = fetch(credentials.getString("url"), validators, update, credentials.optString("user_agent", ""));
                } catch (Exception failure) {
                    if (recheckGuideHints) GuideRefreshLog.failure(slot, "subscription_download", failure);
                    throw failure;
                }
            }
        }
        if (allowed != null && !allowed.getAsBoolean()) throw new InterruptedIOException();
        long now = System.currentTimeMillis() / 1000;
        JSONObject reply;
        if (body == null) {
            return core.request("kind", "unchangedSource", "slot", slot, "revision", revision, "checked_at", now);
        }
        if (kind.equals("once")) {
            reply = core.request("kind", "import", "slot", slot, "name", name, "namespace", namespace,
                    "text", body, "base", update.getString("base"));
        } else {
            String ref = refresh ? old.getString("credential_ref") : vault.insert(credentials);
            try {
                update.put("credential_ref", ref).put("body", body).put("checked_at", now);
                reply = core.request("kind", allowed == null ? "commitSource" : "refreshSource", "update", update);
            } catch (Exception failure) {
                if (recheckGuideHints) GuideRefreshLog.failure(slot, "subscription_import", failure);
                // A reply may fail after the transaction committed.
                JSONObject stored = subscription(slot);
                if (!refresh && (stored == null || !ref.equals(stored.optString("credential_ref")))) vault.remove(ref);
                throw failure;
            }
        }
        if (!refresh && old != null) vault.remove(old.getString("credential_ref"));
        vault.replaceHints(reply.optJSONObject("guide_links"));
        return reply;
    }

    private static String directLineup(JSONObject credentials, String name) throws Exception {
        URI u = checkedDirectStream(credentials.getString("url"));
        String chName = (name != null && !name.isEmpty()) ? name : u.getHost();
        JSONArray arr = new JSONArray();
        arr.put(fields("name", chName, "url", u.toString()));
        return arr.toString();
    }

    private static String hdHomeRunLineup(JSONObject credentials) throws Exception {
        String raw = credentials.getString("url").trim();
        if (!raw.contains("://")) raw = "http://" + raw;
        URL base = checked(raw);
        Uri lineupUri = Uri.parse(base.toString()).buildUpon().path("/lineup.json").clearQuery().fragment(null).build();
        String body = fetch(lineupUri.toString(), null, null, credentials.optString("user_agent", ""));
        JSONArray lineup = new JSONArray(body);
        JSONArray rows = new JSONArray();
        java.util.HashSet<String> seen = new java.util.HashSet<>();
        for (int i = 0; i < lineup.length(); i++) {
            JSONObject entry = lineup.optJSONObject(i);
            if (entry == null || entry.optInt("DRM", 0) != 0) continue;
            String num = entry.optString("GuideNumber", "").trim();
            String chName = entry.optString("GuideName", "").trim();
            String streamUrl = entry.optString("URL", "").trim();
            if (num.isEmpty() || chName.isEmpty() || streamUrl.isEmpty() || !seen.add(num)) continue;
            Uri rewritten = Uri.parse(streamUrl).buildUpon().encodedAuthority(base.getAuthority()).build();
            rows.put(fields("name", chName, "tvg-id", num, "tvg-chno", num, "url", rewritten.toString()));
        }
        if (rows.length() == 0) throw new IOException("empty tuner");
        return rows.toString();
    }

    private static String mirakurunLineup(JSONObject credentials) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String url = baseUri.buildUpon().encodedPath(root + "/api/channels").clearQuery().fragment(null).build().toString();
        String body = fetch(url, null, null, credentials.optString("user_agent", ""));
        JSONArray list = new JSONArray(body);
        JSONArray rows = new JSONArray();
        for (int i = 0; i < list.length(); i++) {
            JSONObject entry = list.optJSONObject(i);
            if (entry == null) continue;
            String type = entry.optString("type", "").trim();
            String channel = entry.optString("channel", "").trim();
            String fallbackName = entry.optString("name", channel).trim();
            String group = "GR".equals(type) ? "GR" : (type.isEmpty() ? "Mirakurun" : type);
            JSONArray services = entry.optJSONArray("services");
            if (services != null && services.length() > 0) {
                for (int s = 0; s < services.length(); s++) {
                    JSONObject svc = services.optJSONObject(s);
                    if (svc == null || !svc.has("id")) continue;
                    long svcId = svc.optLong("id", -1);
                    if (svcId < 0) continue;
                    String svcName = svc.optString("name", fallbackName).trim();
                    if (svcName.isEmpty()) continue;
                    String streamUrl = baseUri.buildUpon().encodedPath(root + "/api/services/" + svcId + "/stream")
                            .clearQuery().fragment(null).build().toString();
                    rows.put(fields("name", svcName, "group", group, "tvg-id", Long.toString(svcId), "url", streamUrl));
                }
            } else if (!type.isEmpty() && !channel.isEmpty() && !fallbackName.isEmpty()) {
                String streamUrl = baseUri.buildUpon().encodedPath(root + "/api/channels/" + type + "/" + channel + "/stream")
                        .clearQuery().fragment(null).build().toString();
                rows.put(fields("name", fallbackName, "group", group, "tvg-id", type + "-" + channel, "url", streamUrl));
            }
        }
        if (rows.length() == 0) throw new IOException("empty mirakurun");
        return rows.toString();
    }

    private static String nextPvrLineup(JSONObject credentials) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String m3uUrl = baseUri.buildUpon().encodedPath(root + "/channels").clearQuery().fragment(null).build().toString();
        String body = fetch(m3uUrl, null, null, credentials.optString("user_agent", ""));
        if (body == null || body.isEmpty()) throw new IOException("empty nextpvr");
        String lower = body.toLowerCase(java.util.Locale.ROOT);
        if (!lower.contains("url-tvg") && !lower.contains("x-tvg-url") && body.contains("#EXTM3U")) {
            String guideUrl = baseUri.buildUpon().encodedPath(root + "/service")
                    .clearQuery().appendQueryParameter("method", "channel.xmltv").fragment(null).build().toString();
            body = body.replaceFirst("#EXTM3U", "#EXTM3U x-tvg-url=\"" + guideUrl + "\"");
        }
        return body;
    }

    private static String dvbViewerLineup(JSONObject credentials) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String m3uUrl = baseUri.buildUpon().encodedPath(root + "/api/getchannelsm3u.html").clearQuery().fragment(null).build().toString();
        String body = fetch(m3uUrl, null, null, credentials.optString("user_agent", ""));
        if (body == null || body.isEmpty()) throw new IOException("empty dvbviewer");
        String lower = body.toLowerCase(java.util.Locale.ROOT);
        if (!lower.contains("url-tvg") && !lower.contains("x-tvg-url") && body.contains("#EXTM3U")) {
            String guideUrl = baseUri.buildUpon().encodedPath(root + "/api/epg.html")
                    .clearQuery().appendQueryParameter("lvl", "2").fragment(null).build().toString();
            body = body.replaceFirst("#EXTM3U", "#EXTM3U x-tvg-url=\"" + guideUrl + "\"");
        }
        return body;
    }

    private static String fritzBoxLineup(JSONObject credentials) throws Exception {
        String raw = credentials.getString("url").trim();
        if (!raw.contains("://")) raw = "http://" + raw;
        URL base = checked(raw);
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        StringBuilder merged = new StringBuilder("#EXTM3U\n");
        boolean found = false;
        for (String path : new String[]{"/dvb/m3u/tvhd.m3u", "/dvb/m3u/tvsd.m3u"}) {
            try {
                String m3uUrl = baseUri.buildUpon().encodedPath(root + path).clearQuery().fragment(null).build().toString();
                String body = fetch(m3uUrl, null, null, credentials.optString("user_agent", ""));
                if (body == null || body.isEmpty()) continue;
                found = true;
                for (String line : body.split("\\r?\\n")) {
                    if (line.startsWith("#EXTM3U")) continue;
                    merged.append(line).append('\n');
                }
            } catch (Exception ignored) {}
        }
        if (!found) throw new IOException("empty fritzbox");
        return merged.toString();
    }

    private static String tvheadendLineup(JSONObject credentials) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        String user = credentials.optString("user", "");
        String pass = credentials.optString("password", "");
        if (user.isEmpty() || pass.isEmpty()) throw new IOException("missing tvheadend login");
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String gridUrl = baseUri.buildUpon().encodedPath(root + "/api/channel/grid")
                .clearQuery().appendQueryParameter("limit", "9999").fragment(null).build().toString();
        String body = fetchBasicAuth(gridUrl, user, pass, credentials.optString("user_agent", ""));
        JSONArray entries = new JSONObject(body).optJSONArray("entries");
        if (entries == null || entries.length() == 0) throw new IOException("empty tvheadend");
        JSONArray rows = new JSONArray();
        for (int i = 0; i < entries.length(); i++) {
            JSONObject e = entries.optJSONObject(i);
            if (e == null || !e.optBoolean("enabled", true)) continue;
            String uuid = e.optString("uuid", "").trim();
            String chName = e.optString("name", "").trim();
            if (uuid.isEmpty() || chName.isEmpty()) continue;
            String cleanUrl = baseUri.buildUpon().encodedPath(root + "/stream/channel/" + uuid)
                    .clearQuery().fragment(null).build().toString();
            JSONObject row = fields("name", chName, "group", "Tvheadend", "tvg-id", uuid, "url", cleanUrl);
            int num = e.optInt("number", 0);
            if (num > 0) row.put("tvg-chno", Integer.toString(num));
            rows.put(row);
        }
        if (rows.length() == 0) throw new IOException("empty tvheadend");
        return rows.toString();
    }

    private static String enigma2Lineup(JSONObject credentials) throws Exception {
        String raw = credentials.getString("url").trim();
        if (!raw.contains("://")) raw = "http://" + raw;
        URL base = checked(raw);
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String streamBase = "http://" + base.getHost() + ":8001/";
        JSONArray rows = new JSONArray();
        try {
            String apiUrl = baseUri.buildUpon().encodedPath(root + "/api/getallservices").clearQuery().fragment(null).build().toString();
            String body = fetch(apiUrl, null, null, credentials.optString("user_agent", ""));
            JSONArray bouquets = new JSONObject(body).optJSONArray("services");
            if (bouquets != null) {
                for (int b = 0; b < bouquets.length(); b++) {
                    JSONObject bouquet = bouquets.optJSONObject(b);
                    if (bouquet == null) continue;
                    String group = bouquet.optString("servicename", "Enigma2").trim();
                    if (group.isEmpty()) group = "Enigma2";
                    JSONArray subs = bouquet.optJSONArray("subservices");
                    if (subs == null) continue;
                    for (int s = 0; s < subs.length(); s++) {
                        JSONObject svc = subs.optJSONObject(s);
                        if (svc == null) continue;
                        String ref = svc.optString("servicereference", "").trim();
                        String chName = svc.optString("servicename", "").trim();
                        if (ref.isEmpty() || chName.isEmpty() || ref.startsWith("1:64:")) continue;
                        rows.put(fields("name", chName, "group", group, "tvg-id", ref, "url", streamBase + ref));
                    }
                }
            }
        } catch (Exception ignored) {}
        if (rows.length() == 0) {
            String xmlUrl = baseUri.buildUpon().encodedPath(root + "/web/getallservices").clearQuery().fragment(null).build().toString();
            String xml = fetch(xmlUrl, null, null, credentials.optString("user_agent", ""));
            if (xml != null && !xml.isEmpty()) {
                java.util.regex.Matcher bMatcher = java.util.regex.Pattern.compile(
                        "<e2bouquet>(.*?)</e2bouquet>", java.util.regex.Pattern.DOTALL).matcher(xml);
                java.util.regex.Pattern namePat = java.util.regex.Pattern.compile(
                        "<e2servicename>(.*?)</e2servicename>", java.util.regex.Pattern.DOTALL);
                java.util.regex.Pattern svcPat = java.util.regex.Pattern.compile(
                        "<e2service>\\s*<e2servicereference>(.*?)</e2servicereference>\\s*<e2servicename>(.*?)</e2servicename>\\s*</e2service>",
                        java.util.regex.Pattern.DOTALL);
                while (bMatcher.find()) {
                    String block = bMatcher.group(1);
                    java.util.regex.Matcher nMatcher = namePat.matcher(block);
                    String group = nMatcher.find() ? nMatcher.group(1).trim() : "Enigma2";
                    if (group.isEmpty()) group = "Enigma2";
                    java.util.regex.Matcher sMatcher = svcPat.matcher(block);
                    while (sMatcher.find()) {
                        String ref = sMatcher.group(1).trim();
                        String chName = sMatcher.group(2).trim();
                        if (ref.isEmpty() || chName.isEmpty() || ref.startsWith("1:64:")) continue;
                        rows.put(fields("name", chName, "group", group, "tvg-id", ref, "url", streamBase + ref));
                    }
                }
            }
        }
        if (rows.length() == 0) throw new IOException("empty enigma2");
        return rows.toString();
    }

    private static String boxCastLineup(JSONObject credentials, String name) throws Exception {
        String channelId = credentials.getString("url").trim();
        if (!channelId.matches("[A-Za-z0-9_-]{3,64}")) throw new IOException("invalid boxcast channel");
        String url = "https://api.boxcast.com/channels/" + channelId + "/broadcasts";
        String body = fetch(url, null, null, credentials.optString("user_agent", ""));
        new JSONArray(body); // validate response
        String chName = (name != null && !name.isEmpty()) ? name : "BoxCast";
        JSONArray rows = new JSONArray();
        rows.put(fields("name", chName, "group", "BoxCast", "tvg-id", channelId,
                "url", "https://api.boxcast.com/channels/" + channelId));
        return rows.toString();
    }

    private static String fetchBasicAuth(String address, String user, String pass, String ua) throws Exception {
        HttpURLConnection http = (HttpURLConnection) checked(address).openConnection();
        DownloadSession.begin(http);
        try {
            http.setConnectTimeout(DownloadSession.timeout(8000));
            http.setReadTimeout(DownloadSession.timeout(12000));
            http.setRequestProperty("User-Agent", resolveUserAgent(ua, null));
            String auth = android.util.Base64.encodeToString(
                    (user + ":" + pass).getBytes(StandardCharsets.UTF_8), android.util.Base64.NO_WRAP);
            http.setRequestProperty("Authorization", "Basic " + auth);
            int code = http.getResponseCode();
            if (code < 200 || code >= 300) throw new IOException("HTTP " + code);
            try (InputStream in = http.getInputStream()) {
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int n;
                while ((n = in.read(chunk)) > 0) {
                    DownloadSession.check();
                    buf.write(chunk, 0, n);
                }
                return buf.toString("UTF-8");
            }
        } finally {
            DownloadSession.end(http);
            http.disconnect();
        }
    }

    private static String channelsDvrLineup(JSONObject credentials) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String m3uUrl = baseUri.buildUpon().encodedPath(root + "/devices/ANY/channels.m3u")
                .clearQuery().appendQueryParameter("format", "ts").fragment(null).build().toString();
        String body = fetch(m3uUrl, null, null, credentials.optString("user_agent", ""));
        if (body == null || body.isEmpty()) throw new IOException("empty channels dvr");
        String lower = body.toLowerCase(java.util.Locale.ROOT);
        if (!lower.contains("url-tvg") && !lower.contains("x-tvg-url") && body.contains("#EXTM3U")) {
            String guideUrl = baseUri.buildUpon().encodedPath(root + "/devices/ANY/guide/xmltv")
                    .clearQuery().fragment(null).build().toString();
            body = body.replaceFirst("#EXTM3U", "#EXTM3U x-tvg-url=\"" + guideUrl + "\"");
        }
        return body;
    }

    private static String mediaServerLineup(JSONObject credentials, String liveInput) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        String token = credentials.optString("password", "").trim();
        if (token.isEmpty()) throw new IOException("missing api key");
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        String url = baseUri.buildUpon().encodedPath(root + "/LiveTv/Channels")
                .clearQuery().appendQueryParameter("api_key", token)
                .appendQueryParameter("EnableUserData", "false").fragment(null).build().toString();
        String body = fetch(url, null, null, credentials.optString("user_agent", ""));
        JSONArray items = new JSONObject(body).optJSONArray("Items");
        if (items == null || items.length() == 0) throw new IOException("empty channels");
        String group = "emby".equals(liveInput) ? "Emby Live TV" : "Jellyfin Live TV";
        JSONArray rows = new JSONArray();
        for (int i = 0; i < items.length(); i++) {
            JSONObject item = items.optJSONObject(i);
            if (item == null) continue;
            String id = item.optString("Id", "").trim();
            String chName = item.optString("Name", "").trim();
            if (id.isEmpty() || chName.isEmpty()) continue;
            String cleanUrl = baseUri.buildUpon().encodedPath(root + "/LiveTv/Channels/" + id)
                    .clearQuery().fragment(null).build().toString();
            JSONObject row = fields("name", chName, "group", group, "tvg-id", id, "url", cleanUrl);
            String num = item.optString("ChannelNumber", item.optString("Number", "")).trim();
            if (!num.isEmpty()) row.put("tvg-chno", num);
            rows.put(row);
        }
        if (rows.length() == 0) throw new IOException("empty channels");
        return rows.toString();
    }

    private static String plexLineup(JSONObject credentials) throws Exception {
        URL base = checked(credentials.getString("url").trim());
        String token = credentials.optString("password", "").trim();
        if (token.isEmpty()) throw new IOException("missing plex token");
        Uri baseUri = Uri.parse(base.toString());
        String root = baseUri.getEncodedPath();
        root = root == null ? "" : root.replaceAll("/+$", "");
        JSONObject dvrsResp = fetchJson(baseUri.buildUpon().encodedPath(root + "/livetv/dvrs")
                .clearQuery().appendQueryParameter("X-Plex-Token", token).fragment(null).build().toString(),
                "X-Plex-Token", token, credentials.optString("user_agent", ""), "GET");
        JSONArray dvrs = dvrsResp.optJSONObject("MediaContainer") != null
                ? dvrsResp.optJSONObject("MediaContainer").optJSONArray("Dvr") : null;
        if (dvrs == null || dvrs.length() == 0) throw new IOException("empty plex dvrs");
        JSONArray rows = new JSONArray();
        for (int d = 0; d < dvrs.length(); d++) {
            JSONObject dvr = dvrs.optJSONObject(d);
            if (dvr == null) continue;
            String dvrKey = dvr.optString("key", "").trim();
            if (dvrKey.isEmpty()) continue;
            JSONObject chResp = fetchJson(baseUri.buildUpon().encodedPath(root + "/livetv/dvrs/" + dvrKey + "/channels")
                    .clearQuery().appendQueryParameter("X-Plex-Token", token).fragment(null).build().toString(),
                    "X-Plex-Token", token, credentials.optString("user_agent", ""), "GET");
            JSONArray channels = chResp.optJSONObject("MediaContainer") != null
                    ? chResp.optJSONObject("MediaContainer").optJSONArray("Channel") : null;
            if (channels == null) continue;
            for (int c = 0; c < channels.length(); c++) {
                JSONObject ch = channels.optJSONObject(c);
                if (ch == null) continue;
                String vcn = ch.optString("vcn", ch.optString("channelVcn", ch.optString("key", ""))).trim();
                String title = ch.optString("title", ch.optString("callSign", vcn)).trim();
                if (vcn.isEmpty() || title.isEmpty()) continue;
                String tuneUrl = baseUri.buildUpon().encodedPath(root + "/livetv/dvrs/" + dvrKey + "/tune")
                        .clearQuery().appendQueryParameter("channelIdentifier", vcn).fragment(null).build().toString();
                rows.put(fields("name", title, "group", "Plex Live TV", "tvg-id", vcn, "tvg-chno", vcn, "url", tuneUrl));
            }
        }
        if (rows.length() == 0) throw new IOException("empty plex channels");
        return rows.toString();
    }

    static String playableUrl(JSONObject credentials, String address) throws Exception {
        if (credentials == null) return address;
        String liveInput = credentials.optString("live_input", "");
        if ("jellyfin".equals(liveInput) || "emby".equals(liveInput)) {
            URL base = checked(credentials.getString("url").trim());
            String token = credentials.optString("password", "").trim();
            if (token.isEmpty()) throw new IOException("missing api key");
            Uri parsed = Uri.parse(address);
            String id = parsed.getLastPathSegment();
            if (id == null || id.isEmpty()) throw new IOException("invalid channel id");
            Uri baseUri = Uri.parse(base.toString());
            String root = baseUri.getEncodedPath();
            root = root == null ? "" : root.replaceAll("/+$", "");
            try {
                String infoUrl = baseUri.buildUpon().encodedPath(root + "/Items/" + id + "/PlaybackInfo")
                        .clearQuery().appendQueryParameter("api_key", token).fragment(null).build().toString();
                JSONObject info = fetchJson(infoUrl, "X-Emby-Token", token, credentials.optString("user_agent", ""), "POST");
                JSONArray sources = info.optJSONArray("MediaSources");
                if (sources != null && sources.length() > 0) {
                    JSONObject first = sources.optJSONObject(0);
                    String candidate = first != null ? first.optString("DirectStreamUrl", first.optString("TranscodingUrl", "")) : "";
                    if (!candidate.isEmpty()) {
                        String resolved = new URL(base, candidate).toString();
                        if (!resolved.toLowerCase(java.util.Locale.ROOT).contains("api_key=")) {
                            resolved = Uri.parse(resolved).buildUpon().appendQueryParameter("api_key", token).build().toString();
                        }
                        return resolved;
                    }
                }
            } catch (Exception ignored) { /* Fallback to standard master.m3u8 */ }
            return baseUri.buildUpon().encodedPath(root + "/Videos/" + id + "/master.m3u8")
                    .clearQuery().appendQueryParameter("api_key", token)
                    .appendQueryParameter("MediaSourceId", id).fragment(null).build().toString();
        }
        if ("plex".equals(liveInput)) {
            URL base = checked(credentials.getString("url").trim());
            String token = credentials.optString("password", "").trim();
            if (token.isEmpty()) throw new IOException("missing plex token");
            String tuneUrl = Uri.parse(address).buildUpon().appendQueryParameter("X-Plex-Token", token).build().toString();
            JSONObject resp = fetchJson(tuneUrl, "X-Plex-Token", token, credentials.optString("user_agent", ""), "POST");
            JSONArray meta = resp.optJSONObject("MediaContainer") != null
                    ? resp.optJSONObject("MediaContainer").optJSONArray("Metadata") : null;
            if (meta != null && meta.length() > 0) {
                JSONArray media = meta.getJSONObject(0).optJSONArray("Media");
                if (media != null && media.length() > 0) {
                    JSONArray parts = media.getJSONObject(0).optJSONArray("Part");
                    if (parts != null && parts.length() > 0) {
                        String partKey = parts.getJSONObject(0).optString("key", "");
                        if (!partKey.isEmpty()) {
                            String resolved = new URL(base, partKey).toString();
                            if (!resolved.contains("X-Plex-Token=")) {
                                resolved = Uri.parse(resolved).buildUpon().appendQueryParameter("X-Plex-Token", token).build().toString();
                            }
                            return resolved;
                        }
                    }
                }
            }
            throw new IOException("plex tune failed");
        }
        if ("tvheadend".equals(liveInput)) {
            URL base = checked(credentials.getString("url").trim());
            String user = credentials.optString("user", "");
            String pass = credentials.optString("password", "");
            String uuid = Uri.parse(address).getLastPathSegment();
            if (uuid == null || uuid.isEmpty() || user.isEmpty() || pass.isEmpty()) throw new IOException("invalid tvheadend");
            Uri baseUri = Uri.parse(base.toString());
            String root = baseUri.getEncodedPath();
            root = root == null ? "" : root.replaceAll("/+$", "");
            String ticketUrl = baseUri.buildUpon().encodedPath(root + "/playlist/auth/channel/" + uuid)
                    .clearQuery().fragment(null).build().toString();
            String m3u = fetchBasicAuth(ticketUrl, user, pass, credentials.optString("user_agent", ""));
            for (String line : m3u.split("\\r?\\n")) {
                String s = line.trim();
                if (s.isEmpty() || s.startsWith("#")) continue;
                String ticket = Uri.parse(s).getQueryParameter("ticket");
                if (ticket != null && !ticket.isEmpty()) {
                    return Uri.parse(address).buildUpon().appendQueryParameter("ticket", ticket).build().toString();
                }
            }
            throw new IOException("tvheadend ticket missing");
        }
        if ("boxcast".equals(liveInput)) {
            String channelId = credentials.getString("url").trim();
            String body = fetch("https://api.boxcast.com/channels/" + channelId + "/broadcasts",
                    null, null, credentials.optString("user_agent", ""));
            JSONArray broadcasts = new JSONArray(body);
            for (int i = 0; i < broadcasts.length(); i++) {
                JSONObject b = broadcasts.optJSONObject(i);
                if (b == null || b.optBoolean("is_private", false) || b.optBoolean("is_ticketed", false)) continue;
                String bid = b.optString("id", "").trim();
                if (bid.isEmpty()) continue;
                String viewBody = fetch("https://api.boxcast.com/broadcasts/" + bid + "/view?channel_id=" + channelId,
                        null, null, credentials.optString("user_agent", ""));
                JSONObject view = new JSONObject(viewBody);
                String playlist = view.optString("playlist", "");
                if ("live".equals(view.optString("status")) && playlist.startsWith("https://")) {
                    return playlist;
                }
            }
            throw new IOException("boxcast off air");
        }
        return address;
    }

    private static JSONObject fetchJson(String address, String headerName, String token, String ua, String method) throws Exception {
        HttpURLConnection http = (HttpURLConnection) checked(address).openConnection();
        DownloadSession.begin(http);
        try {
            http.setRequestMethod(method);
            http.setConnectTimeout(DownloadSession.timeout(8000));
            http.setReadTimeout(DownloadSession.timeout(10000));
            http.setRequestProperty("Accept", "application/json");
            http.setRequestProperty("User-Agent", resolveUserAgent(ua, null));
            if (headerName != null && token != null && !token.isEmpty()) {
                http.setRequestProperty(headerName, token);
            }
            if ("POST".equals(method)) {
                http.setDoOutput(true);
                http.setRequestProperty("Content-Type", "application/json");
                try (OutputStream out = http.getOutputStream()) {
                    out.write("{}".getBytes(StandardCharsets.UTF_8));
                }
            }
            int code = http.getResponseCode();
            if (code < 200 || code >= 300) throw new IOException("HTTP " + code);
            try (InputStream in = http.getInputStream()) {
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int n;
                while ((n = in.read(chunk)) > 0) {
                    DownloadSession.check();
                    buf.write(chunk, 0, n);
                }
                return new JSONObject(buf.toString("UTF-8"));
            }
        } finally {
            DownloadSession.end(http);
            http.disconnect();
        }
    }
}
