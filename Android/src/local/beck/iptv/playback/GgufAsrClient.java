package local.beck.iptv;

import android.content.Context;
import android.content.SharedPreferences;
import android.text.InputType;
import android.widget.EditText;
import android.widget.LinearLayout;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.function.IntConsumer;
import org.json.JSONArray;
import org.json.JSONObject;

final class GgufAsrClient {
    static native boolean nativeAvailable();
    private static native long nativeOpen(String modelPath, String mmprojPath, int nThreads);
    private static native String nativeTranscribe(long handle, float[] pcm16k, int nSamples,
                                                  String languageHint, int timeoutMs);
    private static native void nativeCancel(long handle);
    private static native void nativeClose(long handle);

    static long openHandle(Context context, Pack pack) {
        int threads = Math.max(2, Math.min(4, Runtime.getRuntime().availableProcessors()));
        return nativeOpen(pack.modelFile(context).getAbsolutePath(),
                pack.mmprojFile(context).getAbsolutePath(), threads);
    }

    static void closeHandle(long handle) {
        if (handle != 0) nativeClose(handle);
    }

    static final class Visibility {
        private static final String PREF_HIDDEN = "speech.hidden_models";
        private static final String PREF_SHOWN = "speech.shown_models";
        private static final Set<String> DEFAULT_HIDDEN = new HashSet<>(Arrays.asList(
                "qwen3_asr_17b_q8_gguf"));

        static boolean isHidden(Context ctx, String id) {
            SharedPreferences p = ctx.getSharedPreferences("appearance", 0);
            Set<String> hidden = p.getStringSet(PREF_HIDDEN, null);
            Set<String> shown = p.getStringSet(PREF_SHOWN, null);
            if (hidden != null && hidden.contains(id)) return true;
            if (shown != null && shown.contains(id)) return false;
            return DEFAULT_HIDDEN.contains(id);
        }

        static void setHidden(Context ctx, String id, boolean shouldHide) {
            SharedPreferences p = ctx.getSharedPreferences("appearance", 0);
            Set<String> hidden = new HashSet<>(p.getStringSet(PREF_HIDDEN, new HashSet<>()));
            Set<String> shown = new HashSet<>(p.getStringSet(PREF_SHOWN, new HashSet<>()));
            if (shouldHide) {
                hidden.add(id);
                shown.remove(id);
            } else {
                hidden.remove(id);
                shown.add(id);
            }
            p.edit().putStringSet(PREF_HIDDEN, hidden).putStringSet(PREF_SHOWN, shown).apply();
        }
    }

    static final class Pack {
        final String id;
        final String displayName;
        final int minRamGB;
        final int sizeMB;
        final String modelUrl;
        final String modelFileName;
        final long modelSize;
        final String mmprojUrl;
        final String mmprojFileName;
        final long mmprojSize;
        final boolean isCustom;

        Pack(String id, String displayName, int minRamGB, int sizeMB,
             String modelUrl, String modelFileName, long modelSize,
             String mmprojUrl, String mmprojFileName, long mmprojSize, boolean isCustom) {
            this.id = id;
            this.displayName = displayName;
            this.minRamGB = minRamGB;
            this.sizeMB = sizeMB;
            this.modelUrl = modelUrl;
            this.modelFileName = modelFileName;
            this.modelSize = modelSize;
            this.mmprojUrl = mmprojUrl;
            this.mmprojFileName = mmprojFileName;
            this.mmprojSize = mmprojSize;
            this.isCustom = isCustom;
        }

        File dir(Context ctx) {
            return new File(new File(ctx.getNoBackupFilesDir(), "asr-gguf"), id);
        }

        File modelFile(Context ctx) { return new File(dir(ctx), modelFileName); }
        File mmprojFile(Context ctx) { return new File(dir(ctx), mmprojFileName); }

        boolean installed(Context ctx) {
            long m = modelFile(ctx).length();
            long p = mmprojFile(ctx).length();
            if (modelSize > 0 && mmprojSize > 0) return m == modelSize && p == mmprojSize;
            return m > 1_000_000L && p > 1_000_000L;
        }

        boolean supported(Context ctx) {
            return OfflineTranslator.deviceRamGB(ctx) >= minRamGB;
        }
    }

    private static final String PREF_SELECTED = "speech.gguf.pack";
    private static final String PREF_CUSTOM = "speech.gguf.custom_packs";

    private static List<Pack> fallbackBuiltins() {
        List<Pack> list = new ArrayList<>();
        list.add(new Pack(
                "rumble_2_flash_gguf", "Rumble 2 Flash Q5 - 475 MB", 4, 475,
                "https://huggingface.co/AtomicChat/Rumble-2-Flash-GGUF/resolve/main/Rumble-2-Flash-AD-Q5_K_M.gguf",
                "Rumble-2-Flash-AD-Q5_K_M.gguf", 283_424_640L,
                "https://huggingface.co/AtomicChat/Rumble-2-Flash-GGUF/resolve/main/mmproj-Rumble-2-Flash-Q8_0.gguf",
                "mmproj-Rumble-2-Flash-Q8_0.gguf", 214_393_024L, false));
        list.add(new Pack(
                "qwen3_asr_06b_q8_gguf", "Qwen3-ASR 0.6B Q8 - 972 MB", 4, 972,
                "https://huggingface.co/ggml-org/Qwen3-ASR-0.6B-GGUF/resolve/main/Qwen3-ASR-0.6B-Q8_0.gguf",
                "Qwen3-ASR-0.6B-Q8_0.gguf", 804_749_536L,
                "https://huggingface.co/ggml-org/Qwen3-ASR-0.6B-GGUF/resolve/main/mmproj-Qwen3-ASR-0.6B-Q8_0.gguf",
                "mmproj-Qwen3-ASR-0.6B-Q8_0.gguf", 214_392_544L, false));
        list.add(new Pack(
                "qwen3_asr_17b_q8_gguf", "Qwen3-ASR 1.7B Q8 - 2.4 GB", 6, 2404,
                "https://huggingface.co/ggml-org/Qwen3-ASR-1.7B-GGUF/resolve/main/Qwen3-ASR-1.7B-Q8_0.gguf",
                "Qwen3-ASR-1.7B-Q8_0.gguf", 2_165_035_232L,
                "https://huggingface.co/ggml-org/Qwen3-ASR-1.7B-GGUF/resolve/main/mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
                "mmproj-Qwen3-ASR-1.7B-Q8_0.gguf", 355_709_376L, false));
        return list;
    }

    private static volatile List<Pack> cachedBuiltins;

    private static List<Pack> builtinCatalog(Context ctx) {
        List<Pack> cached = cachedBuiltins;
        if (cached != null) return cached;
        List<Pack> out = new ArrayList<>();
        try (InputStream is = ctx.getAssets().open("SpeechModels.json")) {
            ByteArrayOutputStream buf = new ByteArrayOutputStream();
            byte[] tmp = new byte[4096];
            int n;
            while ((n = is.read(tmp)) > 0) buf.write(tmp, 0, n);
            JSONObject root = new JSONObject(buf.toString(StandardCharsets.UTF_8.name()));
            JSONArray models = root.optJSONArray("models");
            if (models != null) {
                for (int i = 0; i < models.length(); i++) {
                    JSONObject m = models.optJSONObject(i);
                    if (m == null || !"gguf_audio".equals(m.optString("backend"))) continue;
                    String mUrl = m.optString("model_url", "");
                    String pUrl = m.optString("mmproj_url", "");
                    String mFile = m.optString("model_file", "");
                    String pFile = m.optString("mmproj_file", "");
                    if (mUrl.isEmpty() || pUrl.isEmpty() || mFile.isEmpty() || pFile.isEmpty()) continue;
                    out.add(new Pack(
                            m.optString("id"), m.optString("name"),
                            m.optInt("min_ram_gb", 4), m.optInt("size_mb", 0),
                            mUrl, mFile, m.optLong("model_size", 0L),
                            pUrl, pFile, m.optLong("mmproj_size", 0L), false));
                }
            }
        } catch (Exception ignored) {}
        if (out.isEmpty()) out.addAll(fallbackBuiltins());
        cachedBuiltins = java.util.Collections.unmodifiableList(out);
        return cachedBuiltins;
    }

    static List<Pack> catalog(Context ctx) {
        List<Pack> out = new ArrayList<>(builtinCatalog(ctx));
        out.addAll(customCatalog(ctx));
        return out;
    }

    static List<Pack> customCatalog(Context ctx) {
        List<Pack> out = new ArrayList<>();
        String raw = ctx.getSharedPreferences("appearance", 0).getString(PREF_CUSTOM, "[]");
        try {
            JSONArray arr = new JSONArray(raw);
            for (int i = 0; i < arr.length(); i++) {
                JSONObject o = arr.optJSONObject(i);
                if (o == null) continue;
                out.add(new Pack(
                        o.optString("id"), o.optString("name"),
                        o.optInt("min_ram_gb", 4), 0,
                        o.optString("model_url"), o.optString("model_file", "model.gguf"), 0L,
                        o.optString("mmproj_url"), o.optString("mmproj_file", "mmproj.gguf"), 0L, true));
            }
        } catch (Exception ignored) {}
        return out;
    }

    private static void saveCustomCatalog(Context ctx, List<Pack> list) {
        JSONArray arr = new JSONArray();
        for (Pack p : list) {
            try {
                arr.put(new JSONObject()
                        .put("id", p.id)
                        .put("name", p.displayName)
                        .put("min_ram_gb", p.minRamGB)
                        .put("model_url", p.modelUrl)
                        .put("model_file", p.modelFileName)
                        .put("mmproj_url", p.mmprojUrl)
                        .put("mmproj_file", p.mmprojFileName));
            } catch (Exception ignored) {}
        }
        ctx.getSharedPreferences("appearance", 0).edit().putString(PREF_CUSTOM, arr.toString()).apply();
    }

    static Pack addCustom(Context ctx, String name, String modelUrl, String mmprojUrl) {
        String n = name == null ? "" : name.trim();
        String m = modelUrl == null ? "" : modelUrl.trim();
        String p = mmprojUrl == null ? "" : mmprojUrl.trim();
        if (n.isEmpty() || (!m.startsWith("http://") && !m.startsWith("https://"))
                || (!p.startsWith("http://") && !p.startsWith("https://"))) return null;
        String id = "custom_" + UUID.randomUUID().toString().substring(0, 8);
        String mFile = m.endsWith(".gguf") ? m.substring(m.lastIndexOf('/') + 1) : "model.gguf";
        String pFile = p.endsWith(".gguf") ? p.substring(p.lastIndexOf('/') + 1) : "mmproj.gguf";
        Pack pack = new Pack(id, n, 4, 0, m, mFile, 0L, p, pFile, 0L, true);
        List<Pack> list = customCatalog(ctx);
        list.add(pack);
        saveCustomCatalog(ctx, list);
        Visibility.setHidden(ctx, id, false);
        return pack;
    }

    static void removeCustom(Context ctx, Pack pack) {
        remove(ctx, pack);
        List<Pack> next = new ArrayList<>();
        for (Pack item : customCatalog(ctx)) {
            if (!item.id.equals(pack.id)) next.add(item);
        }
        saveCustomCatalog(ctx, next);
    }

    static void showAddCustomDialog(LiveActivity host, Runnable onAdded) {
        LinearLayout box = new LinearLayout(host);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(20 * host.getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad / 2, pad, pad / 2);

        LinearLayout.LayoutParams inputLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        inputLp.bottomMargin = host.dp(8);

        EditText nameInput = new EditText(host);
        nameInput.setHint(R.string.speech_custom_name);
        nameInput.setInputType(InputType.TYPE_CLASS_TEXT);
        MenuDialogs.styleInput(host, nameInput);
        box.addView(nameInput, new LinearLayout.LayoutParams(inputLp));

        EditText modelInput = new EditText(host);
        modelInput.setHint(R.string.speech_custom_model_url);
        modelInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        MenuDialogs.styleInput(host, modelInput);
        box.addView(modelInput, new LinearLayout.LayoutParams(inputLp));

        EditText mmprojInput = new EditText(host);
        mmprojInput.setHint(R.string.speech_custom_mmproj_url);
        mmprojInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        MenuDialogs.styleInput(host, mmprojInput);
        box.addView(mmprojInput, new LinearLayout.LayoutParams(inputLp));

        final android.app.AlertDialog[] holder = new android.app.AlertDialog[1];
        java.util.List<PhoneInputRelay.Field> relayFields = java.util.Arrays.asList(
                new PhoneInputRelay.Field(host.getString(R.string.speech_custom_name), nameInput, false),
                new PhoneInputRelay.Field(host.getString(R.string.speech_custom_model_url), modelInput, false),
                new PhoneInputRelay.Field(host.getString(R.string.speech_custom_mmproj_url), mmprojInput, false)
        );
        PhoneInputRelay.Session relay = PhoneInputRelay.start(host, host.getString(R.string.speech_add_custom_gguf),
                relayFields, values -> {
                    if (values.size() > 0) nameInput.setText(values.get(0).trim());
                    if (values.size() > 1) modelInput.setText(values.get(1).trim());
                    if (values.size() > 2) mmprojInput.setText(values.get(2).trim());
                    android.app.AlertDialog active = holder[0];
                    if (active != null && active.isShowing()) {
                        active.getButton(android.app.AlertDialog.BUTTON_POSITIVE).requestFocus();
                    }
                });
        android.view.View content = relay != null ? PhoneInputRelay.compose(host, box, relay) : box;
        if (relay != null) box.setPadding(0, pad / 4, 0, pad / 4);
        android.app.AlertDialog dialog = MenuDialogs.builder(host)
                .setTitle(R.string.speech_add_custom_gguf)
                .setView(content)
                .setPositiveButton(android.R.string.ok, (d, w) -> {
                    if (addCustom(host, nameInput.getText().toString(),
                            modelInput.getText().toString(),
                            mmprojInput.getText().toString()) != null && onAdded != null) {
                        onAdded.run();
                    }
                })
                .setNegativeButton(android.R.string.cancel, null)
                .show();
        holder[0] = dialog;
        PhoneInputRelay.widenForQr(host, dialog, relay);
        if (relay != null) relay.bindDismiss(dialog);
    }

    static Pack findById(Context ctx, String raw) {
        if (raw == null || raw.isEmpty()) return null;
        for (Pack p : catalog(ctx)) {
            if (p.id.equals(raw)) return p;
        }
        return null;
    }

    static boolean isRuntimeAvailable() {
        try {
            System.loadLibrary("speech");
            return nativeAvailable();
        } catch (LinkageError | RuntimeException ignored) {
            return false;
        }
    }

    static Pack selected(Context ctx) {
        SharedPreferences p = ctx.getSharedPreferences("appearance", 0);
        Pack pack = findById(ctx, p.getString(PREF_SELECTED, ""));
        if (pack != null && pack.installed(ctx)) return pack;
        return null;
    }

    static void setSelected(Context ctx, Pack pack) {
        SharedPreferences.Editor editor = ctx.getSharedPreferences("appearance", 0).edit();
        if (pack != null) editor.putBoolean("speech.remote.enabled", false).remove("speech.onnx.pack");
        editor.putString(PREF_SELECTED, pack == null ? "" : pack.id).apply();
    }

    static Pack active(Context ctx) {
        if (!isRuntimeAvailable()) return null;
        return selected(ctx);
    }

    static void remove(Context ctx, Pack pack) {
        Pack cur = selected(ctx);
        if (cur != null && cur.id.equals(pack.id)) setSelected(ctx, null);
        File d = pack.dir(ctx);
        if (d.isDirectory()) {
            File[] children = d.listFiles();
            if (children != null) {
                for (File f : children) f.delete();
            }
            d.delete();
        }
    }

    static void install(Context ctx, Pack pack, DownloadSession session, IntConsumer progress) throws Exception {
        session.call(() -> {
            File dir = pack.dir(ctx);
            if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("mkdir failed");
            if (pack.installed(ctx)) {
                setSelected(ctx, pack);
                progress.accept(100);
                return null;
            }
            long expectedBytes = pack.modelSize + pack.mmprojSize;
            if (expectedBytes > 0 && dir.getUsableSpace() < expectedBytes + 64_000_000L) {
                throw new IOException("insufficient space");
            }
            String[] names = {pack.modelFileName, pack.mmprojFileName};
            String[] urls = {pack.modelUrl, pack.mmprojUrl};
            long[] sizes = {pack.modelSize, pack.mmprojSize};
            long total = 0;
            int lastPct = -1;
            for (int idx = 0; idx < names.length; idx++) {
                String name = names[idx];
                long expectedFileSize = sizes[idx];
                DownloadSession.check();
                File dest = new File(dir, name);
                if (dest.isFile() && ((expectedFileSize > 0 && dest.length() == expectedFileSize)
                        || (expectedFileSize == 0 && dest.length() > 1_000_000L))) {
                    total += dest.length();
                    continue;
                }
                File tmp = new File(dir, name + ".part");
                if (tmp.exists()) tmp.delete();
                HttpURLConnection conn = null;
                try {
                    URL url = new URL(urls[idx]);
                    for (int r = 0; r <= 5; r++) {
                        DownloadSession.check();
                        String proto = url.getProtocol();
                        if (!"https".equals(proto) && !("http".equals(proto) && pack.isCustom)) {
                            throw new IOException("unsupported scheme");
                        }
                        conn = (HttpURLConnection) url.openConnection();
                        conn.setInstanceFollowRedirects(false);
                        conn.setUseCaches(false);
                        conn.setConnectTimeout(15000);
                        conn.setReadTimeout(30000);
                        DownloadSession.begin(conn);
                        int code = conn.getResponseCode();
                        if (code == 200) break;
                        if (code < 300 || code > 399 || r == 5) throw new IOException("http " + code);
                        url = new URL(url, conn.getHeaderField("Location"));
                        DownloadSession.end(conn);
                        conn = null;
                    }
                    long contentLen = conn.getContentLengthLong();
                    try (InputStream in = conn.getInputStream(); FileOutputStream out = new FileOutputStream(tmp)) {
                        byte[] buf = new byte[65536];
                        int n;
                        long fileRead = 0;
                        while ((n = in.read(buf)) != -1) {
                            DownloadSession.check();
                            out.write(buf, 0, n);
                            total += n;
                            fileRead += n;
                            int pct = expectedBytes > 0
                                    ? (int) Math.min(99, total * 100 / Math.max(1L, expectedBytes))
                                    : (int) Math.min(99, idx * 50 + (contentLen > 0 ? fileRead * 50 / contentLen : 25));
                            if (pct != lastPct) {
                                lastPct = pct;
                                progress.accept(pct);
                            }
                        }
                    }
                    DownloadSession.check();
                    if (expectedFileSize > 0 && tmp.length() != expectedFileSize) throw new IOException("size mismatch");
                    if (expectedFileSize == 0 && tmp.length() <= 1_000_000L) throw new IOException("file too small");
                    if (dest.exists()) dest.delete();
                    if (!tmp.renameTo(dest)) throw new IOException("rename failed");
                } finally {
                    if (conn != null) DownloadSession.end(conn);
                    if (tmp.exists()) tmp.delete();
                }
            }
            setSelected(ctx, pack);
            progress.accept(100);
            return null;
        });
    }

    static final class Decoder {
        private final Context context;
        private final Pack pack;
        private final String languageHint;
        private final Object inferLock = new Object();
        private volatile long handle = 0;

        Decoder(Context context, Pack pack, String language) {
            this.context = context.getApplicationContext();
            this.pack = pack;
            this.languageHint = language == null ? "auto" : language;
        }

        void cancel() {
            long h = handle;
            if (h != 0) nativeCancel(h);
        }

        void close() {
            cancel();
            synchronized (inferLock) {
                long h = handle;
                handle = 0;
                if (h != 0 && !SpeechModelWarmup.returnGguf(pack.id, h)) {
                    nativeClose(h);
                }
            }
        }

        void prepare() throws java.io.IOException {
            synchronized (inferLock) {
                long warm = SpeechModelWarmup.borrowGguf(pack.id);
                if (warm != 0) {
                    handle = warm;
                    return;
                }
                handle = openHandle(context, pack);
                if (handle == 0) throw new java.io.IOException("gguf_open");
            }
        }

        void transcribe(float[] audio, long[] span, RemoteAsrClient.Emitter emitter) {
            long startUs = span[0];
            long endUs = span[1];
            long onsetUs = Math.max(startUs, Math.min(span[4], endUs - 1));
            long pauseMs = span[5];
            String reason = span[8] == 2 ? "window_short_pause" : span[8] == 1 ? "window_limit" : "end_pause";
            long t0 = System.nanoTime();
            try {
                String raw;
                synchronized (inferLock) {
                    long h = handle;
                    if (h == 0) {
                        emitter.emit("", startUs, endUs, pauseMs, languageHint, 0, "gguf_error");
                        return;
                    }
                    String hint = languageHint.startsWith("zh") ? "zh" : languageHint;
                    raw = nativeTranscribe(h, audio, audio.length, hint, 5000);
                }
                long elapsedUs = (System.nanoTime() - t0) / 1000L;
                if (raw == null) {
                    emitter.emit("", startUs, endUs, pauseMs, languageHint, elapsedUs, "gguf_error");
                    return;
                }
                String fallbackLang = languageHint;
                String[] parsed = RemoteAsrClient.parseAsrTag(raw, fallbackLang);
                boolean usable = !parsed[0].isEmpty();
                long boundedEndUs = Math.max(onsetUs + 20_000L, endUs - Math.min(pauseMs, 480L) * 1_000L);
                emitter.emit(usable ? parsed[0] : "", onsetUs, boundedEndUs, pauseMs, parsed[1], elapsedUs,
                        usable ? reason : "gguf_empty");
            } catch (LinkageError | RuntimeException e) {
                emitter.emit("", startUs, endUs, pauseMs, languageHint, 0, "gguf_error");
            }
        }
    }
}
