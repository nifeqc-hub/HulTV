package local.beck.iptv;

import android.content.Context;
import android.os.Build;
import android.os.SystemClock;
import android.util.Log;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.ArrayDeque;
import java.util.Date;
import java.util.Locale;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.regex.Pattern;

/**
 * Flight-recorder style rolling log & uncaught crash recorder for Android TV.
 * Mirrors tvOS TVEFlightRecorder:
 * - Hot-path `record()` never touches disk; it only appends to an in-memory ring buffer
 *   and a 16 KB batch buffer.
 * - Background single-thread writer flushes batches lazily (every 5s or >=16KB),
 *   on app background (`flushAsync()`), on incident snapshots (`triggerIncident()`),
 *   or synchronously right before export/crash.
 * - Sanitization regexes only run when the user exports a diagnostic report.
 */
final class AppLogStore {
    private static final int MAX_RING_LINES = 300;
    private static final int PRE_INCIDENT_LINES = 120;
    private static final int BATCH_LIMIT_CHARS = 16 * 1024;
    private static final int MAX_LIVE_BYTES = 256 * 1024;
    private static final int MAX_INCIDENT_BYTES = 512 * 1024;
    private static final int MAX_REPORT_BYTES = 512 * 1024;
    private static final long FLUSH_DELAY_MS = 5_000L;
    private static final long INCIDENT_POST_WINDOW_MS = 5_000L;
    private static final long INCIDENT_COOLDOWN_MS = 10_000L;

    private static final Object LOCK = new Object();
    // Writers may also be called from report export. Never hold LOCK during file I/O.
    private static final Object FILE_LOCK = new Object();
    private static final ArrayDeque<String> RING = new ArrayDeque<>(MAX_RING_LINES);
    private static final StringBuilder LIVE_BATCH = new StringBuilder(4096);
    private static final StringBuilder INCIDENT_BATCH = new StringBuilder(2048);
    private static final SimpleDateFormat TIME_FMT = new SimpleDateFormat("HH:mm:ss.SSS", Locale.US);

    private static final ScheduledExecutorService WRITER = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(() -> {
            try { android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND); }
            catch (SecurityException ignored) {}
            r.run();
        }, "iptv-log-writer");
        t.setDaemon(true);
        return t;
    });

    private static final Pattern HTTP_FAILURE = Pattern.compile("^http .* status=[45][0-9]{2} ");
    private static final Pattern URL_PATTERN = Pattern.compile(
            "(?i)(?:https?|rtsps?|rtmps?|udp|rtp|igmp|srt)://[^\\s\"'<>]+");
    // Older versions logged the last 48 characters, often without a URL scheme.
    private static final Pattern LEGACY_ADDRESS = Pattern.compile(
            "(?i)(hls-speculative-start url=|retry_channel=)[^\\r\\n]*");
    private static final Pattern SECRET_HEADER = Pattern.compile(
            "(?i)\\b(?:authorization|proxy-authorization|cookie|set-cookie|x-api-key|x-emby-token|x-plex-token|referer|user-agent)[ \\t]*:[ \\t]*[^\\r\\n]*");
    private static final Pattern BEARER_PATTERN = Pattern.compile(
            "(?i)((?:Bearer|Basic)\\s+)[^\\s,;]+");
    private static final Pattern SECRET_PARAM_PATTERN = Pattern.compile(
            "(?i)((?:api[_-]?key|token|password|passwd|secret|authorization|\\bcookie)[\"']?[ \\t]*[=:][ \\t]*[\"']?)([^\\s,;\"'&]+)");
    private static final Pattern SK_KEY_PATTERN = Pattern.compile(
            "\\bsk-[A-Za-z0-9_\\-]{12,}\\b");

    private static volatile boolean installed;
    private static File logDir;
    private static ScheduledFuture<?> pendingFlush;
    private static long postCaptureUntilMs;
    private static long lastIncidentMs = -1;

    static final class Report {
        final String filename;
        final String text;
        final boolean hasCrash;
        final int lineCount;
        final String previewTail;

        Report(String filename, String text, boolean hasCrash, int lineCount, String previewTail) {
            this.filename = filename;
            this.text = text;
            this.hasCrash = hasCrash;
            this.lineCount = lineCount;
            this.previewTail = previewTail;
        }
    }

    private AppLogStore() {}

    static void install(Context context) {
        if (installed || context == null) return;
        synchronized (LOCK) {
            if (installed) return;
            installed = true;
            File dir = new File(context.getApplicationContext().getFilesDir(), "logs");
            if (!dir.exists()) dir.mkdirs();
            logDir = dir;

            Thread.UncaughtExceptionHandler previous = Thread.getDefaultUncaughtExceptionHandler();
            Thread.setDefaultUncaughtExceptionHandler((thread, throwable) -> {
                try {
                    writeCrash(thread, throwable);
                } catch (Throwable ignored) {}
                if (previous != null) previous.uncaughtException(thread, throwable);
            });
            tve.engine.core.TVEAndroidLog.sink = msg -> {
                recordEngine(msg);
                return kotlin.Unit.INSTANCE;
            };
        }
        record("APP", "launch model=" + Build.MANUFACTURER + " " + Build.MODEL
                + " android=" + Build.VERSION.RELEASE + " sdk=" + Build.VERSION.SDK_INT);
    }

    static void recordEngine(String msg) {
        if (msg == null) return;
        boolean incident = msg.startsWith("stop ") || msg.startsWith("format configure-failed")
                || msg.contains("error=") || HTTP_FAILURE.matcher(msg).find();
        append("TVE", msg, incident);
    }

    static void translation(boolean warn, String msg) {
        if (msg == null) return;
        if (warn) {
            Log.w("TVTranslate", msg);
            triggerIncident("TRANSLATION", msg);
        } else {
            Log.i("TVTranslate", msg);
            record("TRANSLATION", msg);
        }
    }

    static boolean hasRecentCrash(Context context) {
        File dir = ensureDir(context);
        File crash = new File(dir, "last-crash.log");
        return crash.exists() && crash.length() > 0;
    }

    /** Zero-I/O hot-path log append into memory ring buffer + lazy background batch flush. */
    static void record(String tag, String message) {
        append(tag, message, false);
    }

    static void triggerIncident(String tag, String message) {
        append(tag, message, true);
    }

    private static void append(String tag, String message, boolean incident) {
        if (tag == null || message == null) return;
        String safeMsg = message.replace('\n', ' ').replace('\r', ' ');
        long nowMono = SystemClock.elapsedRealtime();
        boolean flushNow = false;
        synchronized (LOCK) {
            String ts = TIME_FMT.format(new Date());
            // Rate-limit context copies only. A burst of failures must retain every event.
            boolean snapshot = incident && (lastIncidentMs < 0 || nowMono - lastIncidentMs >= INCIDENT_COOLDOWN_MS);
            if (incident) postCaptureUntilMs = Math.max(postCaptureUntilMs, nowMono + INCIDENT_POST_WINDOW_MS);
            if (snapshot) {
                lastIncidentMs = nowMono;
                INCIDENT_BATCH.append("\n=== INCIDENT [").append(tag).append("] ").append(ts)
                        .append(' ').append(safeMsg).append(" ===\n");
                int skip = Math.max(0, RING.size() - PRE_INCIDENT_LINES);
                for (String previous : RING) if (skip-- <= 0) INCIDENT_BATCH.append(previous).append('\n');
            }
            String line = "[" + ts + "] [" + (incident ? "INCIDENT:" : "") + tag + "] " + safeMsg;
            if (RING.size() >= MAX_RING_LINES) RING.removeFirst();
            RING.addLast(line);
            LIVE_BATCH.append(line).append('\n');
            if (nowMono <= postCaptureUntilMs) {
                if (incident) INCIDENT_BATCH.append(">>> ");
                INCIDENT_BATCH.append(line).append('\n');
            }
            if (snapshot || LIVE_BATCH.length() >= BATCH_LIMIT_CHARS || INCIDENT_BATCH.length() >= BATCH_LIMIT_CHARS) {
                flushNow = true;
                cancelPendingFlushLocked();
            } else if (pendingFlush == null) {
                pendingFlush = WRITER.schedule(AppLogStore::flushBatches, FLUSH_DELAY_MS, TimeUnit.MILLISECONDS);
            }
        }
        if (flushNow) {
            WRITER.execute(AppLogStore::flushBatches);
        }
    }

    /** Called on app background (onStop) to flush buffered entries off the UI thread. */
    static void flushAsync() {
        synchronized (LOCK) {
            if (LIVE_BATCH.length() == 0 && INCIDENT_BATCH.length() == 0) return;
            cancelPendingFlushLocked();
        }
        WRITER.execute(AppLogStore::flushBatches);
    }

    static Report buildReport(Context context, String appVersion) {
        File dir = ensureDir(context);
        String stamp = new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(new Date());
        String iso = new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ssZ", Locale.US).format(new Date());
        String filename = "hultv-android-log-" + stamp + ".txt";

        String crashRaw = readFile(new File(dir, "last-crash.log")).trim();
        String incidentsRaw, liveRaw;
        synchronized (FILE_LOCK) {
            writeBatches();
            incidentsRaw = readFile(new File(dir, "app-incidents.log")).trim();
            liveRaw = readFile(new File(dir, "app-live.log")).trim();
        }
        String logcatRaw = readAppLogcat().trim();
        boolean hasCrash = !crashRaw.isEmpty() || liveRaw.contains("[CRASH]");

        android.util.DisplayMetrics dm = context.getApplicationContext().getResources().getDisplayMetrics();
        long heapMaxMb = Runtime.getRuntime().maxMemory() / (1024L * 1024L);
        String abis = android.text.TextUtils.join(",", Build.SUPPORTED_ABIS);
        boolean lowMem = RetroSignalArtwork.isLowMemoryDevice(context);

        StringBuilder sb = new StringBuilder(16384);
        sb.append("=== HulTV Diagnostic Log (Android TV) ===\n")
                .append("Time: ").append(iso).append('\n')
                .append("Version: ").append(appVersion).append('\n')
                .append("Device: ").append(Build.MANUFACTURER).append(' ').append(Build.MODEL)
                .append(" (Android ").append(Build.VERSION.RELEASE).append(", API ").append(Build.VERSION.SDK_INT).append(")\n")
                .append("ABIs: ").append(abis).append(" | LowMemoryProfile: ").append(lowMem ? "YES" : "NO")
                .append(" | HeapMax: ").append(heapMaxMb).append(" MB\n")
                .append("Display: ").append(dm.widthPixels).append('x').append(dm.heightPixels)
                .append(" @").append(dm.densityDpi).append("dpi (density=").append(dm.density).append(")\n")
                .append("Interface: ").append(InterfaceSize.read(context.getSharedPreferences("appearance", 0)))
                .append(" @").append(context.getResources().getDisplayMetrics().densityDpi)
                .append("dpi fontScale=").append(context.getResources().getConfiguration().fontScale).append('\n')
                .append("CrashDetected: ").append(hasCrash ? "YES" : "NO").append('\n')
                .append("Playback diagnostics v2: IDs are per process. Count attempts in LIVE LOG only. INCIDENTS repeat context.\n")
                .append("Sanitized: addresses and sensitive headers redacted.\n");

        if (!crashRaw.isEmpty()) {
            sb.append("\n=== LAST CRASH (last-crash.log) ===\n").append(sanitize(crashRaw)).append('\n');
        }
        if (!incidentsRaw.isEmpty()) {
            sb.append("\n=== INCIDENTS (app-incidents.log) ===\n").append(sanitize(incidentsRaw)).append('\n');
        }
        if (!logcatRaw.isEmpty()) {
            sb.append("\n=== RECENT LOGCAT ===\n").append(sanitize(logcatRaw)).append('\n');
        } else {
            sb.append("\n=== RECENT LOGCAT ===\nUnavailable or empty. Playback events are recorded in LIVE LOG.\n");
        }
        // Keep the complete live timeline at the tail even when repeated snapshots fill the report.
        if (!liveRaw.isEmpty()) {
            sb.append("\n=== LIVE LOG (app-live.log) ===\n").append(sanitize(liveRaw)).append('\n');
        }
        if (crashRaw.isEmpty() && incidentsRaw.isEmpty() && liveRaw.isEmpty() && logcatRaw.isEmpty()) {
            sb.append("\n(No diagnostic entries recorded yet.)\n");
        }

        String full = sb.toString();
        if (full.length() > MAX_REPORT_BYTES) {
            full = full.substring(0, MAX_REPORT_BYTES / 4)
                    + "\n\n... [truncated for size] ...\n\n"
                    + full.substring(full.length() - MAX_REPORT_BYTES * 2 / 3);
        }

        String[] lines = full.split("\n", -1);
        int tailStart = Math.max(0, lines.length - 80);
        StringBuilder tail = new StringBuilder();
        for (int i = tailStart; i < lines.length; i++) {
            if (i > tailStart) tail.append('\n');
            tail.append(lines[i]);
        }
        return new Report(filename, full, hasCrash, lines.length, tail.toString());
    }

    static String sanitize(String raw) {
        if (raw == null || raw.isEmpty()) return "";
        String out = LEGACY_ADDRESS.matcher(raw).replaceAll("$1<redacted>");
        out = URL_PATTERN.matcher(out).replaceAll("<redacted-url>");
        out = SECRET_HEADER.matcher(out).replaceAll("<redacted-header>");
        out = BEARER_PATTERN.matcher(out).replaceAll("$1<redacted>");
        out = SECRET_PARAM_PATTERN.matcher(out).replaceAll("$1<redacted>");
        out = SK_KEY_PATTERN.matcher(out).replaceAll("<redacted-key>");
        return out;
    }

    private static void cancelPendingFlushLocked() {
        if (pendingFlush != null) {
            pendingFlush.cancel(false);
            pendingFlush = null;
        }
    }

    private static void flushBatches() {
        synchronized (FILE_LOCK) { writeBatches(); }
    }

    private static void writeBatches() {
        File dir;
        String liveText;
        String incidentText;
        synchronized (LOCK) {
            cancelPendingFlushLocked();
            dir = logDir;
            liveText = LIVE_BATCH.length() > 0 ? LIVE_BATCH.toString() : null;
            LIVE_BATCH.setLength(0);
            incidentText = INCIDENT_BATCH.length() > 0 ? INCIDENT_BATCH.toString() : null;
            INCIDENT_BATCH.setLength(0);
        }
        if (dir == null) return;
        if (liveText != null) appendRolling(new File(dir, "app-live.log"), liveText, MAX_LIVE_BYTES);
        if (incidentText != null) appendRolling(new File(dir, "app-incidents.log"), incidentText, MAX_INCIDENT_BYTES);
    }

    private static File ensureDir(Context context) {
        synchronized (LOCK) {
            if (logDir != null) return logDir;
            File dir = new File(context.getApplicationContext().getFilesDir(), "logs");
            if (!dir.exists()) dir.mkdirs();
            logDir = dir;
            return dir;
        }
    }

    private static void writeCrash(Thread thread, Throwable throwable) {
        File dir = logDir;
        if (dir == null) return;
        StringBuilder sb = new StringBuilder(4096);
        String ts = new SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS", Locale.US).format(new Date());
        sb.append("[CRASH] time=").append(ts)
                .append(" thread=").append(thread == null ? "unknown" : thread.getName()).append('\n');
        StringWriter sw = new StringWriter();
        throwable.printStackTrace(new PrintWriter(sw));
        sb.append(sw.toString()).append('\n');
        synchronized (LOCK) {
            if (!RING.isEmpty()) {
                sb.append("--- Recent Events ---\n");
                for (String line : RING) sb.append(line).append('\n');
            }
        }
        File crashFile = new File(dir, "last-crash.log");
        try (FileOutputStream out = new FileOutputStream(crashFile, false)) {
            out.write(sb.toString().getBytes(StandardCharsets.UTF_8));
            out.flush();
        } catch (IOException ignored) {}
    }

    private static void appendRolling(File file, String text, int maxBytes) {
        byte[] data = text.getBytes(StandardCharsets.UTF_8);
        try {
            if (file.exists() && file.length() + data.length > maxBytes) {
                String existing = readFile(file);
                int keep = Math.max(0, existing.length() / 2);
                String trimmed = existing.substring(existing.length() - keep) + text;
                try (FileOutputStream out = new FileOutputStream(file, false)) {
                    out.write(trimmed.getBytes(StandardCharsets.UTF_8));
                }
                return;
            }
            try (FileOutputStream out = new FileOutputStream(file, true)) {
                out.write(data);
            }
        } catch (IOException ignored) {}
    }

    private static String readFile(File file) {
        if (file == null || !file.exists()) return "";
        try (FileInputStream in = new FileInputStream(file)) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
            return out.toString(StandardCharsets.UTF_8.name());
        } catch (IOException e) {
            return "";
        }
    }

    private static String readAppLogcat() {
        int pid = android.os.Process.myPid();
        if (Build.VERSION.SDK_INT >= 24) {
            String filtered = readLogcat(pid, true);
            if (!filtered.isEmpty()) return filtered;
        }
        // Some TV firmware lacks --pid. Never include other processes in the export.
        return readLogcat(pid, false);
    }

    private static String readLogcat(int pid, boolean usePid) {
        Process process = null;
        Pattern ownLine = Pattern.compile("^\\d{2}-\\d{2}\\s+[0-9:.]+\\s+" + pid + "\\s+");
        try {
            ProcessBuilder pb = new ProcessBuilder("logcat", "-d", "-v", "threadtime", "-t", "300");
            if (usePid) pb.command().add("--pid=" + pid);
            process = pb.redirectErrorStream(true).start();
            StringBuilder sb = new StringBuilder();
            try (BufferedReader reader = new BufferedReader(
                    new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = reader.readLine()) != null) {
                    if (ownLine.matcher(line).find() && sb.length() < 64 * 1024) sb.append(line).append('\n');
                }
            }
            return sb.toString();
        } catch (Exception e) {
            Log.d("AppLogStore", "logcat unavailable: " + e.getClass().getSimpleName());
            return "";
        } finally {
            if (process != null) process.destroy();
        }
    }
}
