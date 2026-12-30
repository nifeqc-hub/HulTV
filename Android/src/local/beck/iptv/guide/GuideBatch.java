package local.beck.iptv;

import android.content.Context;
import android.util.Log;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;
import org.json.*;
import static local.beck.iptv.Core.fields;

// Only explicitly provisioned preview builds accept a single matching manifest.
// No exported receiver, URL list or credentials in the APK.
final class GuideBatch {
    private static String hex(byte[] bytes) {
        StringBuilder value = new StringBuilder();
        for (byte b : bytes)
            value.append(String.format(Locale.ROOT, "%02x", b & 255));
        return value.toString();
    }

    static void consume(Context context, Core core, Guides guides, SourceVault vault, String expected) {
        File root = context.getExternalFilesDir(null);
        if (expected.isEmpty() || root == null) return;
        File manifest = new File(root, "GuideBatch-manifest.json");
        File done = new File(context.getNoBackupFilesDir(), "guide-" + expected);
        if (done.exists()) return;
        try {
            if (!manifest.isFile() || manifest.length() > 128 * 1024) throw new IOException();
            byte[] bytes = new byte[(int) manifest.length()];
            try (DataInputStream in = new DataInputStream(new FileInputStream(manifest))) {
                in.readFully(bytes);
            }
            if (!expected.equals(hex(MessageDigest.getInstance("SHA-256").digest(bytes)))) throw new IOException();
            JSONArray items = new JSONObject(new String(bytes, StandardCharsets.UTF_8)).getJSONArray("items");
            if (items.length() == 0 || items.length() > 64) throw new IOException();
            JSONObject before = guides.report();
            Map<String,Integer> existing = independent(guides, before);
            Set<String> seen = new HashSet<>(existing.keySet());
            JSONArray entries = new JSONArray();
            try {
                for (int i = 0; i < items.length(); i++) {
                    JSONObject item = items.getJSONObject(i);
                    String address = item.getString("url");
                    if (!seen.add(address)) continue;
                    LiveSources.checked(address);
                    entries.put(new JSONArray().put(item.getString("name")).put(
                            vault.insert(fields("url", address, "guide_subscription_id", ""))));
                }
                if (entries.length() > 0)
                    core.request("kind", "registerGuides", "version", before.getLong("version"), "items", entries);
            } catch (Exception failure) {
                for (int i = 0; i < entries.length(); i++) vault.remove(entries.getJSONArray(i).getString(1));
                throw failure;
            }
            Map<String,Integer> registered = independent(guides, guides.report());
            Log.i("GuideBatch", "registered=" + entries.length() + " independent=" + registered.size());
            JSONArray counts = new JSONArray(), offsets = new JSONArray();
            for (int i = 0; i < items.length(); i++) {
                JSONObject item = items.getJSONObject(i);
                int id = registered.get(item.getString("url"));
                JSONObject access = guides.access(id);
                JSONObject feed = access.getJSONObject("feed");
                File file = new File(root, "GuideBatch-" + i);
                if (feed.getBoolean("enabled") && feed.getBoolean("automatic") && feed.getInt("airings") == 0) {
                    try { seed(core, context, access, item, file); }
                    catch (Exception e) { Log.w("GuideBatch", "snapshot " + i + " " + e.getClass().getSimpleName()); }
                }
                file.delete();
                JSONObject saved = guides.access(id).getJSONObject("feed");
                counts.put(saved.getInt("airings"));
                offsets.put(saved.getInt("offset_minutes"));
                Log.i("GuideBatch", "processed=" + counts.length() + " rows=" + saved.getInt("airings"));
            }
            JSONObject after = guides.report();
            Log.i("GuideBatch", fields("before", before.getJSONArray("feeds").length(),
                    "after", after.getJSONArray("feeds").length(), "airings", counts, "offsets", offsets,
                    "liveBefore", before.optInt("live"), "live", after.optInt("live"), "total", after.optInt("total"),
                    "manualBefore", before.getJSONObject("counts").optInt("manual"),
                    "manual", after.getJSONObject("counts").optInt("manual")).toString());
            done.createNewFile();
            manifest.delete();
        } catch (Exception e) {
            Log.w("GuideBatch", "Import failed: " + e.getClass().getSimpleName());
        }
    }

    private static Map<String,Integer> independent(Guides guides, JSONObject report) throws JSONException {
        Map<String,Integer> result = new HashMap<>();
        JSONArray feeds = report.getJSONArray("feeds");
        for (int i = 0; i < feeds.length(); i++) {
            int id = feeds.getJSONObject(i).getInt("id");
            if ("".equals(guides.storedSubscriptionID(id))) result.put(guides.address(id), id);
        }
        return result;
    }

    private static void seed(Core core, Context context, JSONObject access, JSONObject item, File source) throws Exception {
        JSONObject feed = access.getJSONObject("feed");
        File copy = File.createTempFile("seed", ".xml", context.getCacheDir());
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (InputStream in = new FileInputStream(source); OutputStream out = new FileOutputStream(copy)) {
                int remaining = 32 * 1024 * 1024;
                byte[] buffer = new byte[65536];
                for (int n; (n = in.read(buffer)) != -1;) {
                    remaining -= n;
                    if (remaining < 0) throw new IOException();
                    digest.update(buffer, 0, n);
                    out.write(buffer, 0, n);
                }
            }
            if (!hex(digest.digest()).equals(item.getString("sha256"))) throw new IOException();
            core.importGuide(fields("id", feed.getInt("id"), "name", feed.getString("name"),
                    "namespace", feed.getString("namespace"), "credential_ref", access.getString("credential_ref"),
                    "expected_revision", feed.getLong("revision"), "file", copy.getAbsolutePath(),
                    "validation", fields("checked", Guides.now())), () -> true);
        } finally { copy.delete(); }
    }
}
