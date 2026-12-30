package local.beck.iptv;

import android.content.Context;
import java.io.*;
import java.net.*;
import java.security.MessageDigest;
import java.util.Locale;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.IntConsumer;
import org.json.JSONObject;

/**
 * Zero-GMS on-demand store for PaddleOCR (PP-OCRv4 / PP-OCRv3) ONNX models on Android TV.
 * Shares the same DownloadSession cancellation and atomic .part replacement pattern as SpeechModelStore.
 */
final class OcrModelStore {
    static final String BASE_URL = "https://huggingface.co/SWHL/RapidOCR/resolve/main/";
    static final String DET_FILE = "ch_PP-OCRv4_det_infer.onnx";
    static final String DET_PATH = "PP-OCRv4/" + DET_FILE;

    enum Pack {
        CJK("cjk", "PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx", "ch_PP-OCRv4_rec_infer.onnx"),
        LATIN("latin", "PP-OCRv4/en_PP-OCRv4_rec_infer.onnx", "en_PP-OCRv4_rec_infer.onnx"),
        JAPANESE("ja", "PP-OCRv3/japan_PP-OCRv3_rec_infer.onnx", "japan_PP-OCRv3_rec_infer.onnx"),
        KOREAN("ko", "PP-OCRv3/korean_PP-OCRv3_rec_infer.onnx", "korean_PP-OCRv3_rec_infer.onnx");

        final String id;
        final String remotePath;
        final String fileName;

        Pack(String id, String remotePath, String fileName) {
            this.id = id;
            this.remotePath = remotePath;
            this.fileName = fileName;
        }

        File recFile(Context c) {
            return new File(dir(c), fileName);
        }

        boolean installed(Context c) {
            return detFile(c).length() > 65_536L && recFile(c).length() > 65_536L;
        }
    }

    private static final ReentrantLock installing = new ReentrantLock();

    static File dir(Context c) {
        File d = new File(c.getNoBackupFilesDir(), "ocr-models");
        if (!d.exists()) d.mkdirs();
        return d;
    }

    static File detFile(Context c) {
        return new File(dir(c), DET_FILE);
    }

    static Pack packForLanguage(String lang) {
        if (lang == null || lang.isEmpty() || "auto".equals(lang)) return Pack.CJK;
        String lower = lang.toLowerCase(Locale.ROOT);
        if (lower.startsWith("ja")) return Pack.JAPANESE;
        if (lower.startsWith("ko")) return Pack.KOREAN;
        if (lower.startsWith("zh")) return Pack.CJK;
        if (lower.startsWith("en") || lower.startsWith("fr") || lower.startsWith("de")
                || lower.startsWith("es") || lower.startsWith("it") || lower.startsWith("pt")) {
            return Pack.LATIN;
        }
        return Pack.CJK;
    }

    static long installedBytes(Context c) {
        File[] files = dir(c).listFiles();
        if (files == null) return 0L;
        long total = 0L;
        for (File f : files) if (f.isFile()) total += f.length();
        return total;
    }

    static void removeAll(Context c) {
        File[] files = dir(c).listFiles();
        if (files == null) return;
        for (File f : files) if (f.isFile()) f.delete();
    }

    static void install(Context c, Pack pack, DownloadSession session, IntConsumer progress) throws Exception {
        session.call(() -> {
            installLocked(c, pack, progress);
            return null;
        });
    }

    private static String mirrorBase(Context c) {
        try {
            JSONObject obj = new JSONObject(new TranslationVault(c, null).read()).optJSONObject("ocr_mirror");
            String origin = obj == null ? "" : obj.optString("origin", "").trim();
            if (origin.startsWith("https://")) return origin.endsWith("/") ? origin : origin + "/";
        } catch (Exception ignored) {}
        return BASE_URL;
    }

    private static void installLocked(Context c, Pack pack, IntConsumer progress) throws Exception {
        while (!installing.tryLock(200, java.util.concurrent.TimeUnit.MILLISECONDS)) {
            DownloadSession.check();
        }
        try {
            DownloadSession.check();
            if (pack.installed(c)) {
                progress.accept(100);
                return;
            }
            String base = mirrorBase(c);
            File det = detFile(c);
            File rec = pack.recFile(c);
            boolean needDet = det.length() <= 65_536L;
            boolean needRec = rec.length() <= 65_536L;
            if (needDet) {
                downloadFile(base + DET_PATH, det, p -> progress.accept(needRec ? p / 2 : p));
            }
            if (needRec) {
                downloadFile(base + pack.remotePath, rec, p -> progress.accept(needDet ? 50 + p / 2 : p));
            }
            progress.accept(100);
        } finally {
            installing.unlock();
        }
    }

    private static void downloadFile(String address, File dest, IntConsumer progress) throws Exception {
        File tmp = new File(dest.getPath() + ".part");
        if (tmp.exists() && !tmp.delete()) throw new IOException("Cannot remove temp OCR file");
        File parent = dest.getParentFile();
        if (parent != null && !parent.exists() && !parent.mkdirs()) throw new IOException("Cannot create OCR dir");
        if (parent != null && parent.getUsableSpace() < 32_000_000L) throw new IOException("Insufficient storage");

        HttpURLConnection connection = null;
        try {
            URL url = new URL(address);
            for (int redirects = 0; redirects <= 5; redirects++) {
                DownloadSession.check();
                if (!"https".equals(url.getProtocol()) || url.getHost().isEmpty() || url.getUserInfo() != null) {
                    throw new IOException("Unsafe OCR model URL");
                }
                connection = (HttpURLConnection) url.openConnection();
                connection.setInstanceFollowRedirects(false);
                connection.setUseCaches(false);
                connection.setConnectTimeout(12_000);
                connection.setReadTimeout(20_000);
                DownloadSession.begin(connection);
                int status = connection.getResponseCode();
                if (status == 200) break;
                if (status < 300 || status > 399 || redirects == 5) throw new IOException("HTTP " + status);
                url = new URL(url, connection.getHeaderField("Location"));
                DownloadSession.end(connection);
                connection = null;
            }
            long expected = connection.getContentLengthLong();
            long count = 0L;
            long lastPct = -1L;
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (InputStream in = connection.getInputStream(); FileOutputStream out = new FileOutputStream(tmp)) {
                byte[] buf = new byte[65_536];
                for (int n; (n = in.read(buf)) != -1;) {
                    DownloadSession.check();
                    out.write(buf, 0, n);
                    digest.update(buf, 0, n);
                    count += n;
                    if (expected > 0) {
                        long pct = Math.min(99L, (count * 100L) / expected);
                        if (pct != lastPct) {
                            lastPct = pct;
                            progress.accept((int) pct);
                        }
                    }
                }
                out.getFD().sync();
            }
            DownloadSession.check();
            if (count <= 65_536L || (expected > 0 && count != expected)) {
                throw new IOException("Incomplete OCR model download");
            }
            if (dest.exists() && !dest.delete()) throw new IOException("replace failed");
            if (!tmp.renameTo(dest)) throw new IOException("move failed");
        } catch (Exception e) {
            if (tmp.exists()) tmp.delete();
            throw e;
        } finally {
            if (connection != null) DownloadSession.end(connection);
        }
    }
}
