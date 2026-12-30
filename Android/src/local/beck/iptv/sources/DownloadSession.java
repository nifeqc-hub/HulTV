package local.beck.iptv;

import java.io.InterruptedIOException;
import java.net.HttpURLConnection;
import java.net.SocketTimeoutException;
import android.os.SystemClock;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

// One foreground lifetime on the catalogue worker(s). Static fetch helpers
// share the task's cancellation scope without retaining an Activity globally.
final class DownloadSession {
    private static final ThreadLocal<DownloadSession> current = new ThreadLocal<>();
    private final long deadlineMs;
    private volatile boolean cancelled;
    private final Set<DownloadSession> children = new HashSet<>();

    DownloadSession() { this(Long.MAX_VALUE); }
    DownloadSession(long deadlineMs) { this.deadlineMs = deadlineMs; }

    static int timeout(int normalMs) throws InterruptedIOException {
        DownloadSession session = current.get();
        if (session == null || session.deadlineMs == Long.MAX_VALUE) return normalMs;
        long remaining = session.deadlineMs - SystemClock.elapsedRealtime();
        if (remaining <= 0) throw new SocketTimeoutException("recoveryDeadline");
        if (session.cancelled) throw new InterruptedIOException();
        return (int) Math.min(normalMs, remaining);
    }

    private final Set<HttpURLConnection> active = new HashSet<>();

    void run(Runnable task) {
        if (isCancelled()) return;
        DownloadSession parent = current.get();
        if (parent == this) { task.run(); return; }
        if (parent != null) synchronized (parent) {
            if (parent.isCancelled()) return;
            parent.children.add(this);
        }
        current.set(this);
        try { if (!isCancelled()) task.run(); }
        finally {
            if (parent == null) current.remove();
            else {
                current.set(parent);
                synchronized (parent) { parent.children.remove(this); }
            }
        }
    }

    <T> T call(java.util.concurrent.Callable<T> task) throws Exception {
        if (isCancelled()) throw new InterruptedIOException();
        DownloadSession previous = current.get();
        current.set(this);
        try { return task.call(); }
        finally {
            if (previous == null) current.remove();
            else current.set(previous);
        }
    }

    static void check() throws InterruptedIOException {
        DownloadSession session = current.get();
        if (session != null && session.isCancelled()) throw new InterruptedIOException();
    }

    boolean isCancelled() {
        return cancelled || (deadlineMs != Long.MAX_VALUE && SystemClock.elapsedRealtime() >= deadlineMs);
    }

    static void begin(HttpURLConnection http) throws InterruptedIOException {
        DownloadSession session = current.get();
        if (session == null) return;
        synchronized (session) {
            check();
            session.active.add(http);
        }
    }

    static void end(HttpURLConnection http) {
        DownloadSession session = current.get();
        if (session != null) synchronized (session) {
            session.active.remove(http);
        }
        http.disconnect();
    }

    void cancel() {
        List<HttpURLConnection> snapshot;
        List<DownloadSession> nested;
        synchronized (this) {
            if (cancelled) return;
            cancelled = true;
            snapshot = new ArrayList<>(active);
            active.clear();
            nested = new ArrayList<>(children);
            children.clear();
        }
        for (DownloadSession child : nested) child.cancel();
        if (snapshot.isEmpty()) return;
        Core.ASYNC.execute(() -> {
            for (HttpURLConnection connection : snapshot) {
                try { connection.disconnect(); } catch (Exception ignored) {}
            }
        });
    }
}
