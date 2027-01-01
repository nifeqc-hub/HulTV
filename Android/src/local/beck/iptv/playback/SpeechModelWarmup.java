package local.beck.iptv;

import android.content.Context;
import android.os.Process;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Consumer;

/**
 * Keeps at most one warm local speech recognition model session/handle in memory
 * so channel switches and pre-stream loading gates avoid repeated cold loads.
 */
final class SpeechModelWarmup {
    static final class Target {
        final String packId;
        final String displayName;
        final OnnxAsrModelStore.Pack onnxPack;
        final GgufAsrClient.Pack ggufPack;

        Target(OnnxAsrModelStore.Pack pack) {
            this.packId = pack.id;
            this.displayName = pack.displayName;
            this.onnxPack = pack;
            this.ggufPack = null;
        }

        Target(GgufAsrClient.Pack pack) {
            this.packId = pack.id;
            this.displayName = pack.displayName;
            this.onnxPack = null;
            this.ggufPack = pack;
        }
    }

    private static final Object LOCK = new Object();
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "iptv-speech-warmup");
        t.setDaemon(true);
        return t;
    });

    private static String warmPackId;
    private static String loadingPackId;
    private static String failedPackId;
    private static String loadingDisplayName;
    private static volatile Thread activeWorkerThread;
    private static OnnxAsrEngine.ParakeetSession warmOnnx;
    private static boolean onnxBorrowed;
    private static long warmGguf;
    private static boolean ggufBorrowed;
    private static final Map<String, List<Consumer<Boolean>>> waitersByPack = new HashMap<>();

    static boolean isWarm(String packId) {
        if (packId == null) return false;
        synchronized (LOCK) {
            return packId.equals(warmPackId) && (warmOnnx != null || warmGguf != 0 || onnxBorrowed || ggufBorrowed);
        }
    }

    static boolean isLoading(String packId) {
        if (packId == null) return false;
        synchronized (LOCK) {
            return waitersByPack.containsKey(packId) && !packId.equals(failedPackId);
        }
    }

    static boolean isFailed(String packId) {
        if (packId == null) return false;
        synchronized (LOCK) {
            return packId.equals(failedPackId);
        }
    }

    static void markFailed(String packId) {
        if (packId == null) return;
        synchronized (LOCK) {
            if (packId.equals(loadingPackId)) {
                loadingPackId = null;
                loadingDisplayName = null;
            }
            failedPackId = packId;
        }
    }

    static String loadingDisplayName() {
        synchronized (LOCK) {
            return loadingDisplayName;
        }
    }

    static void demoteToBackground() {
        Thread t = activeWorkerThread;
        if (t != null) {
            try { t.setPriority(Thread.MIN_PRIORITY); } catch (Exception ignored) {}
        }
    }

    static OnnxAsrEngine.ParakeetSession borrowOnnx(String packId) {
        synchronized (LOCK) {
            if (packId != null && packId.equals(warmPackId) && warmOnnx != null && !onnxBorrowed) {
                onnxBorrowed = true;
                return warmOnnx;
            }
            return null;
        }
    }

    static boolean returnOnnx(String packId, OnnxAsrEngine.ParakeetSession session) {
        if (session == null) return false;
        synchronized (LOCK) {
            if (packId != null && packId.equals(warmPackId) && warmOnnx == session) {
                onnxBorrowed = false;
                return true;
            }
            if (warmOnnx == null && warmGguf == 0 && !onnxBorrowed && !ggufBorrowed
                    && packId != null && waitersByPack.isEmpty()) {
                warmPackId = packId;
                warmOnnx = session;
                onnxBorrowed = false;
                return true;
            }
        }
        return false;
    }

    static long borrowGguf(String packId) {
        synchronized (LOCK) {
            if (packId != null && packId.equals(warmPackId) && warmGguf != 0 && !ggufBorrowed) {
                ggufBorrowed = true;
                return warmGguf;
            }
            return 0;
        }
    }

    static boolean returnGguf(String packId, long handle) {
        if (handle == 0) return false;
        synchronized (LOCK) {
            if (packId != null && packId.equals(warmPackId) && warmGguf == handle) {
                ggufBorrowed = false;
                return true;
            }
            if (warmOnnx == null && warmGguf == 0 && !onnxBorrowed && !ggufBorrowed
                    && packId != null && waitersByPack.isEmpty()) {
                warmPackId = packId;
                warmGguf = handle;
                ggufBorrowed = false;
                return true;
            }
        }
        return false;
    }

    static void evict(String packId) {
        evictCached(packId, true);
    }

    private static void evictCached(String packId, boolean clearFailure) {
        OnnxAsrEngine.ParakeetSession oldOnnx = null;
        long oldGguf = 0;
        synchronized (LOCK) {
            if (packId != null && !packId.equals(warmPackId)) return;
            if (!onnxBorrowed) {
                oldOnnx = warmOnnx;
                warmOnnx = null;
            }
            if (!ggufBorrowed) {
                oldGguf = warmGguf;
                warmGguf = 0;
            }
            if (!onnxBorrowed && !ggufBorrowed) warmPackId = null;
            if (clearFailure && (packId == null || packId.equals(failedPackId))) failedPackId = null;
        }
        if (oldOnnx != null) {
            try { oldOnnx.close(); } catch (Exception ignored) {}
        }
        if (oldGguf != 0) {
            try { GgufAsrClient.closeHandle(oldGguf); } catch (Exception ignored) {}
        }
    }

    static void warmup(Context context, Target target, boolean lowPriority, Consumer<Boolean> onDone) {
        if (target == null) {
            if (onDone != null) onDone.accept(false);
            return;
        }
        Context app = context.getApplicationContext();
        synchronized (LOCK) {
            if (target.packId.equals(warmPackId) && (warmOnnx != null || warmGguf != 0 || onnxBorrowed || ggufBorrowed)) {
                if (onDone != null) onDone.accept(true);
                return;
            }
            List<Consumer<Boolean>> pending = waitersByPack.get(target.packId);
            if (pending != null) {
                if (onDone != null) pending.add(onDone);
                return;
            }
            if (target.packId.equals(failedPackId)) failedPackId = null;
            loadingPackId = target.packId;
            loadingDisplayName = target.displayName;
            List<Consumer<Boolean>> callbacks = new ArrayList<>();
            if (onDone != null) callbacks.add(onDone);
            waitersByPack.put(target.packId, callbacks);
        }
        WORKER.execute(() -> {
            // Evict when this load starts. A queued request must not evict a
            // different model that is still publishing its result.
            evictCached(null, false);
            activeWorkerThread = Thread.currentThread();
            try {
                Process.setThreadPriority(lowPriority
                        ? Process.THREAD_PRIORITY_BACKGROUND
                        : Process.THREAD_PRIORITY_DEFAULT);
            } catch (Exception ignored) {}
            boolean ok = false;
            OnnxAsrEngine.ParakeetSession loadedOnnx = null;
            long loadedGguf = 0;
            try {
                if (target.onnxPack != null && target.onnxPack.installed(app)) {
                    loadedOnnx = new OnnxAsrEngine.ParakeetSession(target.onnxPack.dir(app));
                    ok = true;
                } else if (target.ggufPack != null && target.ggufPack.installed(app) && GgufAsrClient.isRuntimeAvailable()) {
                    loadedGguf = GgufAsrClient.openHandle(app, target.ggufPack);
                    ok = loadedGguf != 0;
                }
            } catch (Exception | LinkageError ignored) {
                ok = false;
            } finally {
                activeWorkerThread = null;
            }
            List<Consumer<Boolean>> callbacks;
            synchronized (LOCK) {
                if (ok) {
                    warmPackId = target.packId;
                    warmOnnx = loadedOnnx;
                    warmGguf = loadedGguf;
                    onnxBorrowed = false;
                    ggufBorrowed = false;
                    if (target.packId.equals(failedPackId)) failedPackId = null;
                } else {
                    failedPackId = target.packId;
                }
                if (target.packId.equals(loadingPackId)) {
                    loadingPackId = null;
                    loadingDisplayName = null;
                }
                callbacks = waitersByPack.remove(target.packId);
            }
            for (Consumer<Boolean> cb : callbacks) {
                try { cb.accept(ok); } catch (Exception ignored) {}
            }
        });
    }
}
