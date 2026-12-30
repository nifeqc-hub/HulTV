package local.beck.iptv;

import android.content.Context;
import org.json.JSONObject;
import java.io.*;
import java.net.*;
import java.security.MessageDigest;
import java.util.function.IntConsumer;

final class SpeechModelStore {
    enum Tier {
        TINY(-1, 1, "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny-q5_1.bin",
                "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7", 32152673L),
        BASE(0, 1, "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
                "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898", 59707625L),
        SMALL(1, 3, "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
                "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb", 190085487L),
        TURBO(2, 6, "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
                "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2", 574041195L);

        final int preset, minRamGB;
        final String url, sha;
        final long size;
        Tier(int preset, int minRamGB, String url, String sha, long size) {
            this.preset = preset;
            this.minRamGB = minRamGB;
            this.url = url;
            this.sha = sha;
            this.size = size;
        }
        File file(Context c) {
            return new File(c.getNoBackupFilesDir(), "whisper-" + name().toLowerCase(java.util.Locale.ROOT) + "-" + sha + ".bin");
        }
        boolean installed(Context c) {
            File f = file(c);
            return f.length() == size;
        }
        boolean supported(Context c) {
            return OfflineTranslator.deviceRamGB(c) >= minRamGB;
        }
    }

    private static final java.util.concurrent.locks.ReentrantLock installing = new java.util.concurrent.locks.ReentrantLock();

    static Tier active(Context c) {
        if (Tier.TURBO.installed(c)) return Tier.TURBO;
        if (Tier.SMALL.installed(c)) return Tier.SMALL;
        if (Tier.TINY.installed(c)) return Tier.TINY;
        return Tier.BASE;
    }

    static JSONObject mirror(Context context) {
        try { return new JSONObject(new TranslationVault(context, null).read()).optJSONObject("speech_mirror"); }
        catch (Exception unavailable) { return null; }
    }

    static void removeDownloaded(Context c, Tier keep) {
        for (Tier t : Tier.values()) {
            if (t == keep) continue;
            File f = t.file(c);
            if (f != null && f.exists()) f.delete();
        }
    }

    static void install(Context c, Tier tier, DownloadSession session, IntConsumer progress) throws Exception {
        session.call(() -> {
            install(c, tier, progress, true);
            return null;
        });
    }

    static void ensureBase(Context c, DownloadSession session, IntConsumer progress) throws Exception {
        session.call(() -> {
            install(c, Tier.BASE, progress, false);
            return null;
        });
    }

    private static void install(Context c, Tier tier, IntConsumer progress, boolean selected) throws Exception {
        File dest = tier.file(c), tmp = new File(dest + ".part");
        while (!installing.tryLock(200, java.util.concurrent.TimeUnit.MILLISECONDS)) {
            DownloadSession.check();
        }
        HttpURLConnection connection = null;
        try {
            DownloadSession.check();
            if ((!selected && active(c).installed(c)) || tier.installed(c)) {
                if (selected) removeDownloaded(c, tier);
                progress.accept(100);
                return;
            }
            if (tmp.exists() && !tmp.delete()) throw new IOException();
            if (dest.getParentFile().getUsableSpace() < tier.size + 64_000_000L) throw new IOException();
            JSONObject mirror = mirror(c);
            String address = mirror != null && tier.name().equalsIgnoreCase(mirror.optString("model"))
                    ? mirror.getString("origin") : tier.url;
            URL url = new URL(address);
            for (int redirects = 0; redirects <= 5; redirects++) {
                DownloadSession.check();
                if (!url.getProtocol().equals("https") || url.getHost().isEmpty() || url.getUserInfo() != null)
                    throw new IOException();
                connection = (HttpURLConnection) url.openConnection();
                connection.setInstanceFollowRedirects(false);
                connection.setUseCaches(false);
                connection.setConnectTimeout(12000);
                connection.setReadTimeout(20000);
                DownloadSession.begin(connection);
                int status = connection.getResponseCode();
                if (status == 200) break;
                if (status < 300 || status > 399 || redirects == 5) throw new IOException();
                url = new URL(url, connection.getHeaderField("Location"));
                DownloadSession.end(connection);
                connection = null;
            }
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long count = 0, last = -1;
            try (InputStream in = connection.getInputStream(); FileOutputStream out = new FileOutputStream(tmp)) {
                byte[] buf = new byte[65536];
                for (int n; (n = in.read(buf)) != -1;) {
                    count += n;
                    DownloadSession.check();
                    if (count > tier.size) throw new IOException();
                    digest.update(buf, 0, n);
                    out.write(buf, 0, n);
                    long percent = Math.min(99, count * 100 / tier.size);
                    if (percent != last) {
                        last = percent;
                        progress.accept((int) percent);
                    }
                }
            }
            DownloadSession.check();
            if (count != tier.size) throw new IOException();
            progress.accept(100);
            String hash = String.format(java.util.Locale.ROOT, "%064x", new java.math.BigInteger(1, digest.digest()));
            DownloadSession.check();
            if (!tier.sha.equals(hash)) throw new IOException();
            if (dest.exists() && !dest.delete()) throw new IOException("replace failed");
            if (!tmp.renameTo(dest)) throw new IOException("move failed");
            if (selected) removeDownloaded(c, tier);
        } finally {
            try {
                if (connection != null) DownloadSession.end(connection);
                tmp.delete();
            } finally {
                installing.unlock();
            }
        }
    }
}
