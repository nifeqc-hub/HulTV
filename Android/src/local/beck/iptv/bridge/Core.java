package local.beck.iptv;

import java.nio.charset.StandardCharsets;
import org.json.*;
import java.util.function.BooleanSupplier;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.locks.ReentrantReadWriteLock;

final class Core implements AutoCloseable {
    static { System.loadLibrary("iptv"); }
    private static native long open(byte[] path, byte[] language, boolean showAdult, boolean allowResume);
    private static native byte[] call(long handle, byte[] input, byte[] guidePath, BooleanSupplier allowed);
    private static native byte[] tick(long handle, long attempt, long now);
    static native boolean canRefresh(boolean active, boolean busy, boolean browsing);
    static native long guideDeadline(int trigger, long now);
    enum Wake {
        INITIAL(0), RESUME(1), INPUT(2), HOURLY(3);
        private final int trigger;
        Wake(int trigger) { this.trigger = trigger; }
        long delay() {
            long now = System.currentTimeMillis();
            return guideDeadline(trigger, now) - now;
        }
    }
    private static native void dispose(long handle);
    // Rust schedules requests. Readers only pin the handle against disposal.
    private final ReentrantReadWriteLock lifetime = new ReentrantReadWriteLock();
    private volatile long handle;
    private final byte[] path;

    private volatile boolean closing;
    private volatile Runnable prepareOwners;

    static final ExecutorService ASYNC = Executors.newCachedThreadPool(r -> {
        Thread t = new Thread(r, "IPTVAsync");
        t.setDaemon(true);
        return t;
    });

    void onGuideRead(Runnable prepare) { prepareOwners = prepare; }
    private Future<?> disposal;

    boolean isClosed() { return closing || handle == 0; }

    Core(String file) {
        this(file, null, false, false);
    }

    Core(String file, String language, boolean showAdult, boolean allowResume) {
        path = file.getBytes(StandardCharsets.UTF_8);
        handle = open(path, language == null ? null : language.getBytes(StandardCharsets.UTF_8), showAdult, allowResume);
        if (handle == 0) throw new IllegalStateException("catalogUnavailable");
    }

    static JSONObject fields(Object... pairs) {
        JSONObject value = new JSONObject();
        try {
            for (int i = 0; i < pairs.length; i += 2) value.put((String)pairs[i], pairs[i + 1]);
        } catch (JSONException e) { throw new IllegalArgumentException(e); }
        return value;
    }

    JSONObject request(Object... pairs) {
        return send(fields(pairs));
    }

    private byte[] requestBytes(byte[] input, BooleanSupplier allowed) {
        if (isClosed()) throw new IllegalStateException("closed");
        lifetime.readLock().lock();
        try {
            if (isClosed()) throw new IllegalStateException("closed");
            return allowed == null ? call(handle, input, null, null)
                    : call(0, input, path, () -> !isClosed() && allowed.getAsBoolean());
        } finally {
            lifetime.readLock().unlock();
        }
    }

    JSONObject send(JSONObject request) {
        if (isClosed()) throw new IllegalStateException("closed");
        Runnable prepare = prepareOwners;
        if (prepare != null) {
            switch (request.optString("kind")) {
                case "ruleUsage": case "ruleMembers":
                    if (request.optBoolean("programme")) prepare.run();
                    break;
                case "programmeSelection":
                    if (!request.optBoolean("followed_only")) prepare.run();
                    break;
                case "guideReport": case "updateGuideCoverageSnapshot": case "guideBinding": case "bindGuide": case "channelGuide":
                case "guideCoverage": case "prepareGuideWindow": case "programmeWindow":
                case "guideWindow": case "programmeLibrary": case "dueGuides":
                    prepare.run();
                    break;
            }
        }
        return decode(requestBytes(request.toString().getBytes(StandardCharsets.UTF_8), null));
    }

    JSONObject mediaTick(long attempt, long now) {
        lifetime.readLock().lock();
        try {
            if (isClosed()) return null;
            byte[] reply = tick(handle, attempt, now);
            return reply == null ? null : decode(reply);
        } finally {
            lifetime.readLock().unlock();
        }
    }

    JSONObject importGuide(JSONObject update, BooleanSupplier allowed) {
        // This entry opens its own database, without the live business handle.
        java.util.Objects.requireNonNull(allowed);
        return decode(requestBytes(update.toString().getBytes(StandardCharsets.UTF_8), allowed));
    }

    private JSONObject decode(byte[] bytes) {
        if (bytes == null) throw new IllegalStateException("noReply");
        try {
            JSONObject reply = new JSONObject(new String(bytes, StandardCharsets.UTF_8));
            if (reply.has("error")) throw new IllegalStateException(reply.optString("error"));
            return reply;
        } catch (JSONException e) { throw new IllegalStateException("invalidReply"); }
    }

    // Shut admission synchronously. Only calls already inside JNI can delay disposal.
    synchronized Future<?> closeAsync() {
        if (disposal == null) {
            closing = true;
            disposal = ASYNC.submit(this::releaseHandle);
        }
        return disposal;
    }

    @Override public void close() {
        try {
            closeAsync().get();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (java.util.concurrent.ExecutionException e) {
            throw new RuntimeException(e.getCause() != null ? e.getCause() : e);
        }
    }

    private void releaseHandle() {
        lifetime.writeLock().lock();
        try {
            dispose(handle);
            handle = 0;
        } finally {
            lifetime.writeLock().unlock();
        }
    }
}
