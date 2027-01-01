package local.beck.iptv;

import android.content.Context;
import android.os.SystemClock;
import android.util.Log;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.IntConsumer;
import static local.beck.iptv.Core.fields;

final class OfflineTranslator {
    private static final String TAG = "TVTranslate";
    enum Tier {
        OPUS("OPUS-MT · 73–82 MB", 1, null, "", 0L, ""),
        M2M("M2M100 418M · 496 MB", 2, null, "", 0L, ""),
        QWEN("Qwen2.5 0.5B · 491 MB", 2,
                "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/9217f5db79a29953eb74d5343926648285ec7e67/qwen2.5-0.5b-instruct-q4_k_m.gguf",
                "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db", 491400032L, "qwen-"),
        NMT("Argos NMT · JA→EN→ZH · 188 MB", 1, null, "", 0L, ""),
        GEMMA_1B("Gemma 3 1B · 806 MB", 3,
                "https://huggingface.co/ggml-org/gemma-3-1b-it-GGUF/resolve/f9c28bcd85737ffc5aef028638d3341d49869c27/gemma-3-1b-it-Q4_K_M.gguf",
                "8ccc5cd1f1b3602548715ae25a66ed73fd5dc68a210412eea643eb20eb75a135", 806058240L, "gemma3-1b-"),
        HYMT_Q4("HY-MT 1.8B · 1.1 GB", 4,
                "https://huggingface.co/tencent/HY-MT1.5-1.8B-GGUF/resolve/265b2e615a7dc9b06c435dc878829ad99a512ba2/HY-MT1.5-1.8B-Q4_K_M.gguf",
                "4383ac0c3c8e476de98ff979c2a3f069f8c4fb385e7860cf2d28da896cc477c7", 1133080512L, "hymt15-1.8b-"),
        GEMMA_4B("Gemma 3 4B - 2.5 GB", 6,
                "https://huggingface.co/ggml-org/gemma-3-4b-it-GGUF/resolve/d0976223747697cb51e056d85c532013931fe52e/gemma-3-4b-it-Q4_K_M.gguf",
                "882e8d2db44dc554fb0ea5077cb7e4bc49e7342a1f0da57901c0802ea21a0863", 2489757856L, "gemma3-4b-"),
        HYMT_7B_Q4("HY-MT 1.5 7B - 4.3 GB", 8,
                "https://huggingface.co/tencent/HY-MT1.5-7B-GGUF/resolve/main/HY-MT1.5-7B-Q4_K_M.gguf",
                "fc87637e4dd29547811a28170770c2ac17725fb7690b7c4aafa4f463c3e77568", 4624649312L, "hymt15-7b-");

        final String title, url, sha, prefix;
        final int minRamGB;
        final long size;
        Tier(String title, int minRamGB, String url, String sha, long size, String prefix) {
            this.title = title; this.minRamGB = minRamGB; this.url = url; this.sha = sha; this.size = size; this.prefix = prefix;
        }
        NmtTranslator.Family family() {
            switch (this) {
                case NMT: return NmtTranslator.Family.ARGOS;
                case OPUS: return NmtTranslator.Family.OPUS;
                case M2M: return NmtTranslator.Family.M2M;
                default: return null;
            }
        }
        File file(Context c) {
            switch (this) {
                case NMT: return NmtTranslator.root(c);
                case OPUS: return TranslationModelPacks.root(c);
                case M2M: return TranslationModelPacks.directory(c, TranslationModelPacks.M2M);
                default: return new File(c.getNoBackupFilesDir(), prefix + sha + ".gguf");
            }
        }
        boolean installed(Context c) {
            switch (this) {
                case NMT: return NmtTranslator.ready(c);
                case OPUS: return TranslationModelPacks.OPUS_STARTER.stream().allMatch(key -> TranslationModelPacks.ready(c, key));
                case M2M: return TranslationModelPacks.ready(c, TranslationModelPacks.M2M);
                default: return file(c).length() == size;
            }
        }
        boolean supported(Context c) { return deviceRamGB(c) >= minRamGB; }
    }

    private static final AtomicBoolean installing = new AtomicBoolean();
    private static final String SELECTED = "selected";
    private static android.content.SharedPreferences selection(Context c) {
        return c.getSharedPreferences("offline_translation", Context.MODE_PRIVATE);
    }
    static int deviceRamGB(Context c) {
        android.app.ActivityManager am = (android.app.ActivityManager) c.getSystemService(Context.ACTIVITY_SERVICE);
        if (am == null) return 2;
        android.app.ActivityManager.MemoryInfo info = new android.app.ActivityManager.MemoryInfo();
        am.getMemoryInfo(info);
        return Math.max(1, (int) Math.round(info.totalMem / 1073741824.0));
    }
    static Tier recommendedTier(Context c) {
        int ram = deviceRamGB(c);
        if (ram >= 8) return Tier.HYMT_7B_Q4;
        if (ram >= 6) return Tier.GEMMA_4B;
        if (ram >= 4) return Tier.HYMT_Q4;
        if (ram >= 3) return Tier.GEMMA_1B;
        return Tier.OPUS;
    }
    static Tier activeTier(Context c) {
        String selected = selection(c).getString(SELECTED, "");
        for (Tier t : Tier.values()) if (t.name().equals(selected) && t.installed(c)) return t;
        for (Tier t : new Tier[] { Tier.HYMT_7B_Q4, Tier.GEMMA_4B, Tier.HYMT_Q4, Tier.GEMMA_1B, Tier.QWEN, Tier.M2M, Tier.OPUS, Tier.NMT })
            if (t.installed(c)) return t;
        return null;
    }
    static File file(Context c) {
        Tier t = activeTier(c);
        return (t == null ? recommendedTier(c) : t).file(c);
    }
    static boolean ready(Context c) { return activeTier(c) != null; }
    static boolean removeAll(Context c, Tier keep) {
        boolean ok = true;
        for (Tier t : Tier.values()) {
            if (t == keep) continue;
            switch (t) {
                case NMT: ok &= NmtTranslator.removeAll(c); break;
                case OPUS: ok &= TranslationModelPacks.remove(c, true); break;
                case M2M: ok &= TranslationModelPacks.remove(c, false); break;
                default:
                    File f = t.file(c);
                    if (f.exists() && !f.delete()) ok = false;
            }
        }
        File legacyQ8 = new File(c.getNoBackupFilesDir(), "hymt15-1.8b-q8-6789b06d0902f2f5312c0e1703d56ccbddfcfb6c653d22519b7c720f7db9a98e.gguf");
        if (legacyQ8.exists()) legacyQ8.delete();
        if (keep == null) selection(c).edit().remove(SELECTED).apply();
        return ok;
    }

    static void install(Context c, AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        install(c, recommendedTier(c), cancelled, progress);
    }

    static void install(Context c, Tier tier, AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        if (!installing.compareAndSet(false, true)) throw new IOException("install-in-progress");
        Log.i(TAG, "offline-install start tier=" + tier.name() + " ramGB=" + deviceRamGB(c));
        try {
            switch (tier) {
                case NMT:
                    NmtTranslator.install(c, cancelled, progress);
                    break;
                case OPUS:
                    TranslationModelPacks.install(c, TranslationModelPacks.OPUS_STARTER, cancelled, progress);
                    break;
                case M2M:
                    TranslationModelPacks.install(c, java.util.Collections.singletonList(TranslationModelPacks.M2M), cancelled, progress);
                    break;
                default:
                    if (!tier.installed(c)) {
                        File dest = tier.file(c), tmp = new File(dest + ".part");
                        try {
                            long usable = dest.getParentFile().getUsableSpace();
                            if (usable < tier.size + 64_000_000L) {
                                throw new IOException("space-low:" + (usable / 1_048_576L) + "MB");
                            }
                            downloadVerified(tier.url, tmp, tier.size, tier.sha, cancelled, progress);
                            if (cancelled.get()) throw new InterruptedException();
                            if (dest.exists() && !dest.delete()) throw new IOException("replace-failed");
                            if (!tmp.renameTo(dest)) throw new IOException("move-failed");
                        } finally {
                            tmp.delete();
                        }
                    }
            }
            if (cancelled.get()) throw new InterruptedException();
            if (!tier.installed(c)) throw new IOException("install-verify-failed");
            removeAll(c, tier);
            selection(c).edit().putString(SELECTED, tier.name()).apply();
            Log.i(TAG, "offline-install done tier=" + tier.name());
            progress.accept(100);
        } catch (Exception e) {
            Log.w(TAG, "offline-install failed tier=" + tier.name() + " error=" + e.getClass().getSimpleName()
                    + (e.getMessage() != null ? ":" + e.getMessage() : ""));
            throw e;
        } finally {
            installing.set(false);
        }
    }

    static void downloadVerified(String location, File tmp, long size, String sha,
                                 AtomicBoolean cancelled, IntConsumer progress) throws Exception {
        HttpURLConnection connection = null;
        try {
            URL url = new URL(location);
            for (int redirects=0; redirects<=5; redirects++) {
                if (!url.getProtocol().equals("https")) throw new IOException("non-https");
                if (cancelled.get()) throw new IOException("cancelled");
                connection = (HttpURLConnection)url.openConnection();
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
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long count=0, last=-1;
            try (InputStream in = connection.getInputStream(); FileOutputStream out = new FileOutputStream(tmp)) {
                byte[] buf = new byte[65536];
                for (int n; (n=in.read(buf))!=-1;) {
                    count+=n;
                    if (cancelled.get()) throw new IOException("cancelled");
                    if (count>size) throw new IOException("size-overflow:" + count + "/" + size);
                    digest.update(buf,0,n);
                    out.write(buf,0,n);
                    long percent=Math.min(99, count*100/size);
                    if (percent!=last) { last=percent; progress.accept((int)percent); }
                }
            }
            if (cancelled.get()) throw new IOException("cancelled");
            if (count!=size) throw new IOException("size-mismatch:" + count + "/" + size);
            String hash=String.format(java.util.Locale.ROOT,"%064x",new java.math.BigInteger(1,digest.digest()));
            if (!sha.equals(hash)) throw new IOException("sha256-mismatch");

        } finally {
            if (connection!=null) DownloadSession.end(connection);

        }
    }

    private final byte[] path;
    private final NmtTranslator nmt;
    private final Tier tier;
    boolean joinsSpeech() {
        return tier == Tier.HYMT_Q4 || tier == Tier.HYMT_7B_Q4 || tier.family() == NmtTranslator.Family.OPUS;
    }
    private long ptr;
    private boolean busy, retired, preparing;
    OfflineTranslator(Context context) {
        if (!local.beck.iptv.BuildFlags.LOCAL_AI) throw new IllegalStateException("missingModel");
        tier = activeTier(context);
        if (tier == null) throw new IllegalStateException("missingModel");
        Log.i(TAG, "offline-init tier=" + tier.name() + " ramGB=" + deviceRamGB(context)
                + " engine=" + (tier.family() != null ? tier.family().name() : "GGUF"));
        if (tier.family() != null) {
            nmt = new NmtTranslator(context, tier.family());
            path = null;
        } else {
            nmt = null;
            System.loadLibrary("speech");
            path = tier.file(context).getAbsolutePath().getBytes(StandardCharsets.UTF_8);
        }
    }
    private static native long create();
    private static native void prepareNative(long ptr, byte[] path);
    private static native void stop(long ptr);
    private static native void retireNative(long ptr);
    private static native void destroy(long ptr);
    private static native byte[] run(long ptr,byte[] path,byte[] instruction,byte[] text);
    static long createNative() { return create(); }
    static byte[] runNative(long ptr, byte[] path, byte[] instruction, byte[] text) { return run(ptr, path, instruction, text); }
    static void retireNativeHandle(long ptr) { retireNative(ptr); }
    static void destroyNative(long ptr) { destroy(ptr); }
    void prepare() throws IOException {
        if (nmt != null) {
            nmt.prepare();
            return;
        }
        synchronized (this) {
            if (retired || busy || ptr != 0) return;
            ptr = create();
            if (ptr == 0) throw new IOException("gguf-create-failed");
            busy = true;
            preparing = true;
        }
        try {
            prepareNative(ptr, path);
        } finally {
            synchronized (this) {
                preparing = false;
                busy = false;
                notifyAll();
                if (retired) retire();
            }
        }
    }
    synchronized void cancel() { if (ptr!=0) stop(ptr); }
    synchronized void retire() {
        retired=true;
        if (nmt != null) { nmt.retire(); return; }
        if (ptr != 0) retireNative(ptr);
        if (!busy && ptr!=0) {
            long release=ptr;
            ptr=0;
            Core.ASYNC.execute(() -> destroy(release));
        }
    }
    String translate(Core core,String text,String source,String target,org.json.JSONArray context) throws Exception {
        if (nmt != null) {
            String result = nmt.translate(text, source, target);
            return core.request("kind","translation","input",fields("action","cloud","op","offlineResult",
                    "target",target,"text",result)).getString("service_text");
        }
        boolean isHymt = tier == Tier.HYMT_Q4 || tier == Tier.HYMT_7B_Q4;
        org.json.JSONObject input = fields("action","cloud","op","instruction",
                "choice",isHymt ? "offline-hymt" : "offline",
                "source",source,"target",target,"text",text);
        if (tier != Tier.QWEN && !isHymt && context != null && context.length() > 0) input.put("context", context);
        if (isHymt && context != null && context.length() > 0)
            input.put("previous_caption", context.optString(context.length() - 1));
        org.json.JSONObject prepared = core.request("kind","translation","input",input);
        String instruction = prepared.getString("service_text");
        String line = prepared.optString("service_body", text);
        long startedAt = SystemClock.elapsedRealtime();
        synchronized (this) {
            while (preparing && !retired) wait();
            if (busy || retired || Thread.currentThread().isInterrupted()) throw new InterruptedException();
            if (ptr==0) {
                ptr=create();
                if (ptr==0) throw new IOException("gguf-create-failed");
                Log.i(TAG, "offline-gguf created tier=" + tier.name()
                        + " initMS=" + (SystemClock.elapsedRealtime() - startedAt));
            }
            busy=true;
        }
        try {
            byte[] bytes=run(ptr,path,instruction.getBytes(StandardCharsets.UTF_8),line.getBytes(StandardCharsets.UTF_8));
            if (Thread.currentThread().isInterrupted()) throw new InterruptedException();
            if (bytes==null) throw new IOException("gguf-run-null");
            Log.i(TAG, "offline-gguf done tier=" + tier.name() + " lang=" + source + "->" + target
                    + " elapsedMS=" + (SystemClock.elapsedRealtime() - startedAt));
            String result=StandardCharsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(bytes)).toString();
            return core.request("kind","translation","input",fields("action","cloud","op","offlineResult",
                    "target",target,"text",result)).getString("service_text");
        } finally {
            synchronized(this) { busy=false; if (retired) retire(); }
        }
    }
}
