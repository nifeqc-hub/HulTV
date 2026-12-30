package local.beck.iptv;

import android.content.Context;
import android.util.Log;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.Executor;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.IntConsumer;

final class TranslationModelPacks {
    private static final String TAG = "TVTranslate";
    static final String M2M = "m2m100";
    static final List<String> OPUS_STARTER = Arrays.asList("ja_en", "en_zh");
    private static final Set<String> pending = new HashSet<>();
    private static final Set<String> invalidated = new HashSet<>();
    private static final Executor downloads = Executors.newSingleThreadExecutor(r -> {
        Thread thread = new Thread(r, "iptv-translation-model-download");
        thread.setDaemon(true);
        return thread;
    });
    private static Map<String, Pack> catalog;

    private static final class Asset {
        final String name, sha256;
        final long size;
        Asset(String name, long size, String sha256) {
            this.name = name;
            this.size = size;
            this.sha256 = sha256;
        }
    }

    private static final class Pack {
        final String repo, revision;
        final List<Asset> assets;
        final long size;
        Pack(String repo, String revision, List<Asset> assets, long size) {
            this.repo = repo;
            this.revision = revision;
            this.assets = assets;
            this.size = size;
        }
    }

    private static synchronized Map<String, Pack> catalog(Context c) {
        if (catalog != null) return catalog;
        try (InputStream input = c.getAssets().open("TranslationModels.json")) {
            ByteArrayOutputStream json = new ByteArrayOutputStream();
            byte[] buffer = new byte[4096];
            for (int n; (n = input.read(buffer)) != -1;) json.write(buffer, 0, n);
            JSONObject data = new JSONObject(new String(json.toByteArray(), StandardCharsets.UTF_8));
            Map<String, Pack> result = new HashMap<>();
            var keys = data.keys();
            while (keys.hasNext()) {
                String key = keys.next();
                JSONObject row = data.getJSONObject(key);
                JSONArray files = row.getJSONArray("files");
                List<Asset> assets = new ArrayList<>(files.length());
                long size = 0;
                for (int i = 0; i < files.length(); i++) {
                    JSONObject item = files.getJSONObject(i);
                    long bytes = item.getLong("size");
                    assets.add(new Asset(item.getString("name"), bytes, item.getString("sha256")));
                    size += bytes;
                }
                result.put(key, new Pack(row.getString("repo"), row.getString("revision"), assets, size));
            }
            catalog = Collections.unmodifiableMap(result);
        } catch (Exception unreadable) {
            catalog = Collections.emptyMap();
        }
        return catalog;
    }

    static File root(Context c) { return new File(c.getNoBackupFilesDir(), "translation-model-packs"); }
    static File directory(Context c, String key) { return new File(root(c), key); }
    static boolean contains(Context c, String key) { return catalog(c).containsKey(key); }
    static boolean ready(Context c, String key) {
        Pack pack = catalog(c).get(key);
        if (pack == null) return false;
        File folder = directory(c, key);
        for (Asset asset : pack.assets) {
            File file = new File(folder, asset.name);
            if (!file.isFile() || file.length() != asset.size) return false;
        }
        return true;
    }

    static synchronized boolean remove(Context c, boolean opus) {
        boolean result = true;
        for (String key : catalog(c).keySet()) {
            if (opus == key.equals(M2M)) continue;
            if (pending.contains(key)) invalidated.add(key);
            result &= NmtTranslator.deleteTree(directory(c, key));
        }
        return result;
    }

    private static synchronized boolean begin(String key) { return pending.add(key); }
    private static synchronized void end(String key) { pending.remove(key); invalidated.remove(key); }

    static void install(Context c, List<String> keys, AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        List<String> missing = new ArrayList<>();
        long total = 0;
        for (String key : keys) {
            Pack pack = catalog(c).get(key);
            if (pack == null) throw new IOException("Unknown translation model");
            if (ready(c, key)) continue;
            missing.add(key);
            total += pack.size;
        }
        final long expected = total;
        long done = 0;
        for (String key : missing) {
            while (!begin(key)) {
                if (cancelled.get()) throw new InterruptedException();
                Thread.sleep(100);
            }
            try {
                Pack pack = catalog(c).get(key);
                long prior = done;
                installPack(c, key, pack, cancelled, percent ->
                        progress.accept((int)Math.min(99, (prior * 100 + pack.size * percent) / expected)));
                done += pack.size;
            } finally {
                end(key);
            }
        }
        if (cancelled.get()) throw new InterruptedException();
        for (String key : keys) {
            if (!ready(c, key)) throw new IOException("Model was not installed");
        }
        progress.accept(100);
    }

    static boolean prepare(Context c, List<String> keys, AtomicBoolean cancelled, DownloadSession downloadSession) {
        boolean ready = true;
        for (String key : keys) {
            if (cancelled.get()) return false;
            if (ready(c, key)) continue;
            ready = false;
            Pack pack = catalog(c).get(key);
            if (pack == null || !begin(key)) continue;
            Context app = c.getApplicationContext();
            downloads.execute(() -> {
                try {
                    downloadSession.run(() -> {
                        try { installPack(app, key, pack, cancelled, percent -> {}); }
                        catch (Exception e) {
                            Log.w(TAG, "pack-download failed key=" + key + " error=" + e.getClass().getSimpleName()
                                    + (e.getMessage() != null ? ":" + e.getMessage() : ""));
                        }
                    });
                } finally {
                    end(key);
                }
            });
        }
        return ready;
    }

    private static void installPack(Context c, String key, Pack pack, AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        if (cancelled.get()) throw new InterruptedException();
        if (ready(c, key)) return;
        File base = root(c);
        if (!base.isDirectory() && !base.mkdirs() && !base.isDirectory()) throw new IOException("Model directory");
        long usable = base.getUsableSpace();
        if (usable < pack.size + 64_000_000L) throw new IOException("space-low:" + (usable / 1_048_576L) + "MB");
        Log.i(TAG, "pack-download start key=" + key + " bytes=" + pack.size);
        File staging = new File(base, "." + key + "-" + System.nanoTime());
        if (!staging.mkdirs()) throw new IOException("Model staging directory");
        try {
            long done = 0;
            for (Asset asset : pack.assets) {
                String url = "https://huggingface.co/" + pack.repo + "/resolve/" + pack.revision + "/" + asset.name;
                long prior = done;
                OfflineTranslator.downloadVerified(url, new File(staging, asset.name), asset.size, asset.sha256,
                        cancelled, percent -> progress.accept((int)Math.min(99, (prior * 100 + asset.size * percent) / pack.size)));
                done += asset.size;
            }
            synchronized (TranslationModelPacks.class) {
                if (cancelled.get() || invalidated.contains(key)) throw new InterruptedException();
                File destination = directory(c, key);
                if (!NmtTranslator.deleteTree(destination)) throw new IOException("Model destination");
                if (!staging.renameTo(destination)) throw new IOException("Model move failed");
            }
            Log.i(TAG, "pack-download done key=" + key);
        } finally {
            NmtTranslator.deleteTree(staging);
        }
    }
}
