package local.beck.iptv;

import android.content.Context;
import android.os.SystemClock;
import android.util.Log;
import java.io.*;
import java.net.*;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.IntConsumer;
import java.util.zip.*;

// Lightweight INT8 NMT translator (CTranslate2 + SentencePiece) for low-RAM Android TVs.
// Install the Japanese-to-Chinese path up front. Other pairs use the on-demand cache.
final class NmtTranslator {
    private static final String TAG = "TVTranslate";
    private static final class Pack {
        final String pair, url;
        final long size;
        Pack(String pair, String url, long size) { this.pair = pair; this.url = url; this.size = size; }
    }

    private static final Map<String, Pack> CATALOG = new HashMap<>();
    static {
        Pack[] all = {
            new Pack("en_zh", "https://argos-net.com/v1/translate-en_zh-1_9.argosmodel", 70743021L),
            new Pack("zh_en", "https://argos-net.com/v1/translate-zh_en-1_9.argosmodel", 74481402L),
            new Pack("ja_en", "https://argos-net.com/v1/translate-ja_en-1_1.argosmodel", 117155716L),
            new Pack("en_ja", "https://argos-net.com/v1/translate-en_ja-1_1.argosmodel", 120470284L),
            new Pack("es_en", "https://argos-net.com/v1/translate-es_en-1_9.argosmodel", 285208831L),
            new Pack("en_es", "https://argos-net.com/v1/translate-en_es-1_0.argosmodel", 87503191L),
            new Pack("ko_en", "https://argos-net.com/v1/translate-ko_en-1_1.argosmodel", 118852077L),
            new Pack("en_ko", "https://argos-net.com/v1/translate-en_ko-1_1.argosmodel", 120789009L),
            new Pack("fr_en", "https://argos-net.com/v1/translate-fr_en-1_9.argosmodel", 66585033L),
            new Pack("en_fr", "https://argos-net.com/v1/translate-en_fr-1_9.argosmodel", 65472327L),
            new Pack("de_en", "https://argos-net.com/v1/translate-de_en-1_3.argosmodel", 150512831L),
            new Pack("en_de", "https://argos-net.com/v1/translate-en_de-1_3.argosmodel", 150508297L),
            new Pack("it_en", "https://argos-net.com/v1/translate-it_en-1_0.argosmodel", 87190224L),
            new Pack("en_it", "https://argos-net.com/v1/translate-en_it-1_0.argosmodel", 87660780L),
        };
        for (Pack p : all) CATALOG.put(p.pair, p);
    }

    private static final int MAX_CACHED_PAIRS = 4;
    private static final List<String> STARTER_PAIRS = Arrays.asList("en_zh", "ja_en");
    private static final AtomicBoolean installing = new AtomicBoolean();
    private static final Set<String> onDemandInFlight = Collections.newSetFromMap(new ConcurrentHashMap<>());
    private static final ExecutorService ON_DEMAND_POOL = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "iptv-nmt-download");
        t.setDaemon(true);
        return t;
    });

    static File root(Context c) { return new File(c.getNoBackupFilesDir(), "nmt"); }
    private static File pairDir(Context c, String pair) { return new File(root(c), pair); }

    static boolean pairReady(Context c, String pair) {
        File dir = pairDir(c, pair);
        return new File(dir, "model/model.bin").isFile() && new File(dir, "sentencepiece.model").isFile();
    }

    static boolean ready(Context c) {
        File base = root(c);
        File[] dirs = base.listFiles();
        if (dirs == null) return false;
        for (File dir : dirs) {
            if (dir.isDirectory() && pairReady(c, dir.getName())) return true;
        }
        return false;
    }

    static boolean starterReady(Context c) {
        return STARTER_PAIRS.stream().allMatch(pair -> pairReady(c, pair));
    }

    static boolean removeAll(Context c) {
        return deleteTree(root(c));
    }

    static boolean deleteTree(File f) {
        if (f == null || !f.exists()) return true;
        File[] children = f.listFiles();
        boolean ok = true;
        if (children != null) {
            for (File child : children) ok &= deleteTree(child);
        }
        return f.delete() && ok;
    }

    static void install(Context c, AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        if (!installing.compareAndSet(false, true)) throw new IOException();
        try {
            List<Pack> missing = new ArrayList<>();
            long total = 0;
            for (String pair : STARTER_PAIRS) {
                if (pairReady(c, pair)) continue;
                Pack pack = CATALOG.get(pair);
                missing.add(pack);
                total += pack.size;
            }
            long completed = 0;
            final long totalBytes = total;
            for (Pack pack : missing) {
                while (!onDemandInFlight.add(pack.pair)) {
                    if (cancelled.get()) throw new IOException();
                    Thread.sleep(100);
                }
                try {
                    if (cancelled.get()) throw new IOException();
                    final long prior = completed;
                    installPair(c, pack.pair, cancelled, percent ->
                            progress.accept((int)Math.min(99, (prior * 100 + pack.size * percent) / totalBytes)));
                    completed += pack.size;
                } finally {
                    onDemandInFlight.remove(pack.pair);
                }
            }
            progress.accept(100);
        } finally {
            installing.set(false);
        }
    }

    private static void installPair(Context c, String pair, AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        Pack pack = CATALOG.get(pair);
        if (pack == null) throw new IOException();
        if (pairReady(c, pair)) {
            if (progress != null) progress.accept(100);
            return;
        }
        File base = root(c);
        if (!base.exists() && !base.mkdirs()) throw new IOException();
        File staging = new File(base, pair + ".staging");
        File dest = pairDir(c, pair);
        try {
            deleteTree(staging);
            if (!staging.mkdirs()) throw new IOException();
            long usable = base.getUsableSpace();
            if (usable < pack.size * 2 + 64_000_000L) throw new IOException("space-low:" + (usable / 1_048_576L) + "MB");
            Log.i(TAG, "nmt-download start pair=" + pair + " bytes=" + pack.size);
            File zipFile = new File(staging, pair + ".zip");
            download(pack.url, zipFile, pack.size, cancelled, progress);
            if (cancelled.get()) throw new IOException("cancelled");
            File extracted = new File(staging, "out");
            extractArgosModel(zipFile, extracted, cancelled);
            zipFile.delete();
            if (cancelled.get()) throw new IOException("cancelled");
            if (progress != null) progress.accept(100);
            deleteTree(dest);
            if (!extracted.renameTo(dest)) throw new IOException("rename-failed");
            dest.setLastModified(System.currentTimeMillis());
            evictLru(c, pair);
            Log.i(TAG, "nmt-download done pair=" + pair);
        } finally {
            deleteTree(staging);
        }
    }

    private static void evictLru(Context c, String keepPair) {
        File[] dirs = root(c).listFiles(f -> f.isDirectory() && CATALOG.containsKey(f.getName()));
        if (dirs == null || dirs.length <= MAX_CACHED_PAIRS) return;
        Arrays.sort(dirs, Comparator.comparingLong(File::lastModified));
        int toRemove = dirs.length - MAX_CACHED_PAIRS;
        for (File dir : dirs) {
            if (toRemove <= 0) break;
            if (dir.getName().equals(keepPair) || STARTER_PAIRS.contains(dir.getName())) continue;
            deleteTree(dir);
            toRemove--;
        }
    }

    private void ensurePairAsync(String pair) {
        Context c = context;
        if (retired.get()) return;
        if (!CATALOG.containsKey(pair) || pairReady(c, pair)) return;
        if (!onDemandInFlight.add(pair)) return;
        Context app = c.getApplicationContext();
        ON_DEMAND_POOL.execute(() -> {
            try {
                modelDownloads.run(() -> {
                    try { installPair(app, pair, retired, null); }
                    catch (Exception e) {
                        Log.w(TAG, "nmt-download failed pair=" + pair + " error=" + e.getClass().getSimpleName()
                                + (e.getMessage() != null ? ":" + e.getMessage() : ""));
                    }
                });
            } finally {
                onDemandInFlight.remove(pair);
            }
        });
    }

    private static void download(String urlText, File dest, long expectedSize, AtomicBoolean cancelled,
                                 IntConsumer progress) throws Exception {
        HttpURLConnection connection = null;
        try {
            URL url = new URL(urlText);
            for (int redirects = 0; redirects <= 5; redirects++) {
                if (!url.getProtocol().equals("https")) throw new IOException("non-https");
                if (cancelled.get()) throw new IOException("cancelled");
                connection = (HttpURLConnection) url.openConnection();
                DownloadSession.begin(connection);
                connection.setInstanceFollowRedirects(false);
                connection.setUseCaches(false);
                connection.setConnectTimeout(12000);
                connection.setReadTimeout(20000);
                int status = connection.getResponseCode();
                if (status == 200) break;
                if (status < 300 || status > 399 || redirects == 5) {
                    throw new IOException("http-" + status + (redirects == 5 ? "-redirects" : ""));
                }
                url = new URL(url, connection.getHeaderField("Location"));
                DownloadSession.end(connection);
            }
            long count = 0, last = -1;
            try (InputStream in = connection.getInputStream(); FileOutputStream out = new FileOutputStream(dest)) {
                byte[] buf = new byte[65536];
                for (int n; (n = in.read(buf)) != -1;) {
                    count += n;
                    if (cancelled.get()) throw new IOException("cancelled");
                    if (count > expectedSize + 1_048_576L) throw new IOException("size-overflow:" + count);
                    out.write(buf, 0, n);
                    if (progress != null) {
                        long percent = Math.min(99, count * 100 / Math.max(1L, expectedSize));
                        if (percent != last) {
                            last = percent;
                            progress.accept((int) percent);
                        }
                    }
                }
            }
            if (cancelled.get()) throw new IOException("cancelled");
            if (count == 0) throw new IOException("empty-download");
        } finally {
            if (connection != null) DownloadSession.end(connection);
        }
    }

    private static void extractArgosModel(File zipFile, File outDir, AtomicBoolean cancelled) throws Exception {
        if (!outDir.mkdirs()) throw new IOException();
        String canonicalRoot = outDir.getCanonicalPath() + File.separator;
        long totalExtracted = 0;
        try (ZipInputStream zis = new ZipInputStream(new BufferedInputStream(new FileInputStream(zipFile)))) {
            byte[] buf = new byte[65536];
            for (ZipEntry entry; (entry = zis.getNextEntry()) != null;) {
                if (cancelled.get()) throw new IOException();
                String name = entry.getName();
                int slash = name.indexOf('/');
                if (slash < 0 || slash + 1 >= name.length()) continue;
                String rel = name.substring(slash + 1);
                if (!(rel.equals("sentencepiece.model") || rel.startsWith("model/"))) continue;
                if (entry.isDirectory()) continue;
                File target = new File(outDir, rel);
                if (!target.getCanonicalPath().startsWith(canonicalRoot)) throw new IOException();
                File parent = target.getParentFile();
                if (parent != null && !parent.exists() && !parent.mkdirs()) throw new IOException();
                try (FileOutputStream out = new FileOutputStream(target)) {
                    for (int n; (n = zis.read(buf)) != -1;) {
                        totalExtracted += n;
                        if (cancelled.get() || totalExtracted > 450_000_000L) throw new IOException();
                        out.write(buf, 0, n);
                    }
                }
            }
        }
        if (!new File(outDir, "model/model.bin").isFile() || !new File(outDir, "sentencepiece.model").isFile()) {
            throw new IOException();
        }
    }

    private static native long create(byte[] modelDir, byte[] sourceTokenizer, byte[] targetTokenizer, int family);
    private static native byte[] translateNative(long ptr, byte[] text, byte[] source, byte[] target);
    private static native void destroy(long ptr);

    enum Family { ARGOS, OPUS, M2M }
    private final Family family;
    private final Context context;
    private final Map<String, Long> sessions = new HashMap<>();
    private boolean busy;
    private final AtomicBoolean retired = new AtomicBoolean();
    private final DownloadSession modelDownloads = new DownloadSession();
    private String scriptTag;
    private java.util.function.UnaryOperator<String> script;

    NmtTranslator(Context context, Family family) {
        if (!local.beck.iptv.BuildFlags.LOCAL_AI) throw new IllegalStateException("missingModel");
        this.family = family;
        System.loadLibrary("nmt");
        this.context = context.getApplicationContext();
    }

    private static String normalizeLang(String tag) {
        if (tag == null) return "";
        String lower = tag.toLowerCase(Locale.ROOT);
        int dash = lower.indexOf('-');
        String base = dash > 0 ? lower.substring(0, dash) : lower;
        if (base.equals("chi") || base.equals("zho")) return "zh";
        if (base.equals("eng")) return "en";
        if (base.equals("jpn")) return "ja";
        if (base.equals("kor")) return "ko";
        if (base.equals("spa")) return "es";
        if (base.equals("fra") || base.equals("fre")) return "fr";
        if (base.equals("deu") || base.equals("ger")) return "de";
        if (base.equals("ita")) return "it";
        return base;
    }

    synchronized void retire() {
        retired.set(true);
        modelDownloads.cancel();
        if (!busy && !sessions.isEmpty()) {
            List<Long> release = new ArrayList<>(sessions.values());
            sessions.clear();
            Core.ASYNC.execute(() -> release.forEach(NmtTranslator::destroy));
        }
    }

    private static byte[] utf8(String value) { return value.getBytes(StandardCharsets.UTF_8); }

    private long session(String pair) throws IOException {
        File dir = family == Family.ARGOS ? pairDir(context, pair) : TranslationModelPacks.directory(context, pair);
        File modelDir = family == Family.ARGOS ? new File(dir, "model") : dir;
        final String sp;
        switch (family) {
            case ARGOS: sp = "sentencepiece.model"; break;
            case OPUS: sp = "source.spm"; break;
            default: sp = "sentencepiece.bpe.model"; break;
        }
        File spFile = new File(dir, sp);
        String targetSp = family == Family.OPUS ? new File(dir, "target.spm").getAbsolutePath() : "";
        if (!new File(modelDir, "model.bin").isFile() || !spFile.isFile()) {
            throw new IOException("nmt-files-missing:" + pair);
        }
        dir.setLastModified(System.currentTimeMillis());
        Long handle = sessions.get(pair);
        if (handle == null) {
            if (family != Family.OPUS) {
                sessions.values().forEach(NmtTranslator::destroy);
                sessions.clear();
            }
            long loadStart = SystemClock.elapsedRealtime();
            handle = create(utf8(modelDir.getAbsolutePath()), utf8(spFile.getAbsolutePath()),
                    utf8(targetSp), family.ordinal());
            if (handle == 0) throw new IOException("nmt-create-failed:" + pair);
            Log.i(TAG, "nmt-load family=" + family.name() + " pair=" + pair
                    + " loadMS=" + (SystemClock.elapsedRealtime() - loadStart));
            sessions.put(pair, handle);
        }
        return handle;
    }

    void prepare() throws IOException {
        final String pair;
        if (family == Family.M2M && TranslationModelPacks.ready(context, TranslationModelPacks.M2M)) {
            pair = TranslationModelPacks.M2M;
        } else if (family == Family.OPUS && TranslationModelPacks.ready(context, "en_zh")) {
            pair = "en_zh";
        } else {
            return;
        }
        synchronized (this) {
            if (busy || retired.get() || Thread.currentThread().isInterrupted()) return;
            busy = true;
        }
        try {
            session(pair);
        } finally {
            finish();
        }
    }

    private synchronized void finish() {
        busy = false;
        if (retired.get()) retire();
    }

    private String translateHop(String pair, String text, String source, String target) throws Exception {
        if (retired.get() || Thread.currentThread().isInterrupted()) throw new InterruptedException();
        byte[] bytes = translateNative(session(pair), utf8(text), utf8(source), utf8(target));
        if (retired.get() || Thread.currentThread().isInterrupted()) throw new InterruptedException();
        if (bytes == null) throw new IOException();
        return StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)).toString().trim();
    }

    String translate(String text, String source, String target) throws Exception {
        String src = normalizeLang(source), dst = normalizeLang(target);
        if (src.isEmpty() || dst.isEmpty() || src.equals(dst)) throw new IOException();
        synchronized (this) {
            if (busy || retired.get() || Thread.currentThread().isInterrupted()) throw new InterruptedException();
            busy = true;
        }
        try {
            return translateRoute(text, src, dst, target);
        } finally {
            finish();
        }
    }

    private String translateRoute(String text, String src, String dst, String target) throws Exception {
        long routeStart = SystemClock.elapsedRealtime();
        if (family == Family.M2M) {
            if (!TranslationModelPacks.ready(context, TranslationModelPacks.M2M)) throw new IOException("Missing M2M100");
            String result = translateHop(TranslationModelPacks.M2M, text, src, dst);
            Log.i(TAG, "nmt-done family=M2M route=" + src + "->" + dst
                    + " elapsedMS=" + (SystemClock.elapsedRealtime() - routeStart));
            if (!dst.equals("zh")) return result;
            if (!target.equals(scriptTag)) {
                script = ChineseScript.convert(context.getAssets(), target);
                scriptTag = target;
            }
            return script.apply(result);
        }
        String direct = src + "_" + dst;
        String toEnglish = src + "_en", fromEnglish = "en_" + dst;
        List<String> keys;
        if (family == Family.OPUS) {
            keys = TranslationModelPacks.contains(context, direct) ? Collections.singletonList(direct) : Arrays.asList(toEnglish, fromEnglish);
            for (String key : keys) {
                if (!TranslationModelPacks.contains(context, key)) throw new IOException("Unsupported OPUS-MT route:" + key);
            }
            if (!TranslationModelPacks.prepare(context, keys, retired, modelDownloads)) {
                Log.i(TAG, "nmt-pending-download family=OPUS keys=" + String.join(",", keys));
                throw new IOException("downloadingPair");
            }
            Iterator<Map.Entry<String, Long>> iterator = sessions.entrySet().iterator();
            while (iterator.hasNext()) {
                Map.Entry<String, Long> session = iterator.next();
                if (!keys.contains(session.getKey())) {
                    destroy(session.getValue());
                    iterator.remove();
                }
            }
        } else {
            keys = CATALOG.containsKey(direct) ? Collections.singletonList(direct) : Arrays.asList(toEnglish, fromEnglish);
            boolean missing = false;
            for (String key : keys) {
                if (!CATALOG.containsKey(key)) throw new IOException("Unsupported Argos route:" + key);
                if (!pairReady(context, key)) {
                    ensurePairAsync(key);
                    missing = true;
                }
            }
            if (missing) {
                Log.i(TAG, "nmt-pending-download family=ARGOS keys=" + String.join(",", keys));
                throw new IOException("downloadingPair");
            }
        }
        String outputTag = family == Family.OPUS && dst.equals("zh") ? ("zh-Hant".equalsIgnoreCase(target) ? "zh-hant" : "zh-hans") : dst;
        if (keys.size() == 1) {
            String out = translateHop(keys.get(0), text, src, outputTag);
            Log.i(TAG, "nmt-done family=" + family.name() + " route=" + keys.get(0)
                    + " hops=1 elapsedMS=" + (SystemClock.elapsedRealtime() - routeStart));
            return out;
        }
        String english = translateHop(keys.get(0), text, src, "en");
        if (english.isEmpty()) throw new IOException("nmt-hop1-empty:" + keys.get(0));
        long hop1Ms = SystemClock.elapsedRealtime() - routeStart;
        String out = translateHop(keys.get(1), english, "en", outputTag);
        Log.i(TAG, "nmt-done family=" + family.name() + " route=" + keys.get(0) + "+" + keys.get(1)
                + " hops=2 hop1MS=" + hop1Ms + " totalMS=" + (SystemClock.elapsedRealtime() - routeStart));
        return out;
    }
}
