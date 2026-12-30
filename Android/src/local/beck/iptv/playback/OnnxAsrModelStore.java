package local.beck.iptv;

import android.content.Context;
import android.content.SharedPreferences;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Arrays;
import java.util.List;
import java.util.function.IntConsumer;

final class OnnxAsrModelStore {
    enum Pack {
        PARAKEET_TDT_V3(
                "parakeet_tdt_v3",
                "Parakeet TDT v3 (ONNX)",
                4,
                640,
                "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/",
                new String[] {"encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"},
                new String[] {"en", "es", "fr", "de", "it"});

        final String id;
        final String displayName;
        final int minRamGB;
        final int sizeMB;
        final String baseUrl;
        final String[] files;
        final List<String> languages;

        Pack(String id, String displayName, int minRamGB, int sizeMB, String baseUrl,
             String[] files, String[] languages) {
            this.id = id;
            this.displayName = displayName;
            this.minRamGB = minRamGB;
            this.sizeMB = sizeMB;
            this.baseUrl = baseUrl;
            this.files = files;
            this.languages = Arrays.asList(languages);
        }

        File dir(Context ctx) {
            return new File(new File(ctx.getNoBackupFilesDir(), "asr-onnx"), id);
        }

        private boolean valid(File file, String name) {
            long bytes = switch (name) {
                case "encoder.int8.onnx" -> 653312901L;
                case "decoder.int8.onnx" -> 11845274L;
                case "joiner.int8.onnx" -> 6355277L;
                case "tokens.txt" -> 93939L;
                default -> -1L;
            };
            return file.isFile() && file.length() == bytes;
        }

        boolean installed(Context ctx) {
            File d = dir(ctx);
            if (!d.isDirectory()) return false;
            for (String f : files) {
                File file = new File(d, f);
                if (!valid(file, f)) return false;
            }
            return true;
        }

        boolean supported(Context ctx) {
            return OfflineTranslator.deviceRamGB(ctx) >= minRamGB;
        }

        boolean supportsLanguage(String lang) {
            if (lang == null || lang.isEmpty() || "auto".equals(lang)) return false;
            return languages.contains(lang);
        }

        static Pack fromId(String id) {
            if (id != null) {
                for (Pack p : values()) {
                    if (p.id.equals(id)) return p;
                }
            }
            return null;
        }
    }

    private static final String PREF_SELECTED = "speech.onnx.pack";

    static Pack selected(Context ctx) {
        SharedPreferences p = ctx.getSharedPreferences("appearance", 0);
        Pack pack = Pack.fromId(p.getString(PREF_SELECTED, ""));
        if (pack != null && pack.installed(ctx)) return pack;
        return null;
    }

    static void setSelected(Context ctx, Pack pack) {
        SharedPreferences.Editor editor = ctx.getSharedPreferences("appearance", 0).edit();
        if (pack != null) editor.putBoolean("speech.remote.enabled", false).remove("speech.gguf.pack");
        editor.putString(PREF_SELECTED, pack == null ? "" : pack.id).apply();
    }

    static Pack activeForLanguage(Context ctx, String language) {
        Pack pack = selected(ctx);
        if (pack != null && pack.supportsLanguage(language)) return pack;
        return null;
    }

    static void remove(Context ctx, Pack pack) {
        if (selected(ctx) == pack) setSelected(ctx, null);
        File d = pack.dir(ctx);
        if (d.isDirectory()) {
            File[] children = d.listFiles();
            if (children != null) {
                for (File child : children) child.delete();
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
            long expectedBytes = pack.sizeMB * 1_048_576L;
            if (dir.getUsableSpace() < expectedBytes + 64_000_000L) {
                throw new IOException("insufficient space");
            }
            long totalDownloaded = 0;
            int lastPercent = -1;
            for (String fileName : pack.files) {
                DownloadSession.check();
                File dest = new File(dir, fileName);
                if (pack.valid(dest, fileName)) {
                    totalDownloaded += dest.length();
                    continue;
                }
                File tmp = new File(dir, fileName + ".part");
                if (tmp.exists()) tmp.delete();
                HttpURLConnection conn = null;
                try {
                    URL url = new URL(pack.baseUrl + fileName);
                    for (int r = 0; r <= 5; r++) {
                        DownloadSession.check();
                        if (!"https".equals(url.getProtocol())) throw new IOException("non-https");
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
                    try (InputStream in = conn.getInputStream(); FileOutputStream out = new FileOutputStream(tmp)) {
                        byte[] buf = new byte[65536];
                        int n;
                        while ((n = in.read(buf)) != -1) {
                            DownloadSession.check();
                            out.write(buf, 0, n);
                            totalDownloaded += n;
                            int pct = (int) Math.min(99, totalDownloaded * 100 / Math.max(1L, expectedBytes));
                            if (pct != lastPercent) {
                                lastPercent = pct;
                                progress.accept(pct);
                            }
                        }
                    }
                    DownloadSession.check();
                    if (!pack.valid(tmp, fileName)) throw new IOException("invalid ASR asset size");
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
}
