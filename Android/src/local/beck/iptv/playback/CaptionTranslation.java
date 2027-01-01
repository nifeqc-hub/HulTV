package local.beck.iptv;

import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import org.json.JSONObject;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.Executor;
import java.util.concurrent.Future;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import static local.beck.iptv.Core.fields;

// One active selection. The adapter receives only text and languages, never
// audio, the playback clock or a reference to the activity or player.
final class CaptionTranslation {
    private static final String TAG = "TVTranslate";
    enum Layout { translatedOnly, bilingual }
    interface Provider {
        String translate(String text, String source, String target) throws Exception;
        default String translate(String text, String source, String target, org.json.JSONArray context) throws Exception {
            return translate(text, source, target);
        }
        default void cancel() {}
    }

    private static final class InFlight {
        final Future<?> future;
        final Runnable timeout;
        InFlight(Future<?> future, Runnable timeout) {
            this.future = future;
            this.timeout = timeout;
        }
    }

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ThreadPoolExecutor jobs = new ThreadPoolExecutor(3, 3, 5, TimeUnit.SECONDS,
            new java.util.concurrent.LinkedBlockingQueue<>());
    private final Core core;
    private final Executor worker;
    private final Runnable clear, repaint;
    private JSONObject binding;
    private String target;
    private Provider provider;
    private Layout layout = Layout.translatedOnly;
    private boolean fallback;
    private boolean eager;
    private long generation, highestDispatchedTicket;
    // A native offline provider can keep running after Future.cancel(true) returns.
    private volatile boolean previewInFlight;
    private JSONObject deferredPreview;
    private final java.util.Map<Long, InFlight> inFlight = new java.util.HashMap<>();
    java.util.function.BiConsumer<Long, Integer> serviceTime;
    java.util.function.BiConsumer<Long, Long> measuredSpeech;
    long translatedPts = Long.MIN_VALUE;

    CaptionTranslation(Core core, Executor worker, Runnable clear, Runnable repaint) {
        this.core = core;
        this.worker = worker;
        this.clear = clear;
        this.repaint = repaint;
        jobs.allowCoreThreadTimeOut(true);
    }

    boolean unavailable;
    java.util.function.IntConsumer onServiceNotice;
    private int lastNotifiedNotice;
    int unavailableReasonRes() { return lastNotifiedNotice; }
    Runnable availabilityChanged = () -> {};
    Runnable startupReady = () -> {};
    java.util.function.Consumer<String> startupFailed = phase -> {};
    private boolean startupFailureReported;
    private boolean startupConfirmed;
    private String startupFailureCode = "caption-start-media";
    String startupFailureCode() { return startupFailureCode; }
    boolean isStartupConfirmed() { return startupConfirmed; }
    boolean active() { return provider != null; }
    long configurationGeneration() { return generation; }
    boolean bilingual() { return layout == Layout.bilingual; }
    String target() { return target == null ? "zh-Hans" : target; }
    TranslationService service() { return provider instanceof TranslationService ? (TranslationService)provider : null; }
    void disable() { if (active()) configure(null, null); }

    void authorize(String origin, String model, String language, Layout order) {
        TranslationService service = new TranslationService(core,origin,model);
        configure(language,order,false,service);
        if (service.isLanEndpoint()) {
            Core.ASYNC.execute(() -> service.warmup(language));
        }
    }

    TranslationVault store(android.content.Context context) { return new TranslationVault(context,core); }

    void activate(TranslationVault store, TranslationService.Backend choice, String language, Layout order)
            throws org.json.JSONException {
        TranslationService existing=service();
        if (existing!=null && existing.backend==choice && language.equals(target) && order!=layout) {
            setLayout(order);
            return;
        }
        TranslationService service = TranslationService.configured(store,choice,language);
        AppLogStore.translation(false, "activate backend=" + choice.id() + " target=" + language + " layout=" + order.name());
        configure(language,order,false,service);
        if (choice == TranslationService.Backend.OFFLINE) {
            jobs.execute(() -> {
                try {
                    service.prepareOffline();
                } catch (java.io.IOException | LinkageError unavailable) {
                    AppLogStore.translation(true, "prepareOffline failed error=" + unavailable.getClass().getSimpleName()
                            + (unavailable.getMessage() != null ? ":" + unavailable.getMessage() : ""));
                }
            });
        } else if (service.isLanEndpoint()) {
            Core.ASYNC.execute(() -> service.warmup(language));
        }
        RemoteAsrClient.warmupIfColdLan(store.context);
    }

    void configure(String target, Provider provider) {
        configure(target, Layout.translatedOnly, false, provider);
    }

    void configure(String target, Layout layout, boolean fallback, Provider provider) {
        cancel();
        translatedPts = Long.MIN_VALUE;
        if (service()!=null) service().retire();
        unavailable = false;
        lastNotifiedNotice = 0;
        this.target = provider == null ? null : target;
        this.provider = target == null ? null : provider;
        this.layout = layout;
        this.fallback = fallback;
        clear.run();
        if (binding != null) {
            configureBinding();
            repaint.run();
        }
    }

    void setLayout(Layout value) {
        if (provider == null || layout == value) return;
        layout = value;
        if (binding == null) return;
        JSONObject event = fields("binding",binding,"action","translationLayout",
                "generation",generation,"layout",layout.name());
        worker.execute(() -> request(event));
        repaint.run();
    }

    void bind(JSONObject key) {
        bind(key, false);
    }

    void bind(JSONObject key, boolean previewSpeech) {
        // Rebinding the same key still advances the timeline generation.
        cancel();
        translatedPts = Long.MIN_VALUE;
        unavailable = false;
        lastNotifiedNotice = 0;
        binding = key;
        eager = previewSpeech;
        if (provider != null) configureBinding();
    }

    private int maxInFlight() {
        TranslationService svc = service();
        return (eager && svc != null && !svc.isOffline()) ? 3 : 1;
    }

    private void configureBinding() {
        startupConfirmed = false;
        startupFailureReported = false;
        startupFailureCode = "caption-start-media";
        int concurrency = maxInFlight();
        JSONObject event = fields("binding",binding,"action","translate","generation",++generation,
                "target",target,"layout",layout.name(),"fallback",fallback,"eager",eager,
                "require_speech_translation",eager,
                "joined_speech",eager && service()!=null && service().joinsSpeech(),
                "readonly_speech",eager && service()!=null && service().joinsSpeech(),
                "semantic_hold",eager,
                "max_in_flight",concurrency);
        if (eager && serviceTime != null) serviceTime.accept(generation, 0);
        worker.execute(() -> request(event));
    }

    private JSONObject request(JSONObject event) {
        return SourceCaptions.requestTimeline(core, event);
    }

    void unbind() {
        cancel();
        translatedPts = Long.MIN_VALUE;
        binding = null;
        eager = false;
    }

    void cancel() {
        deferredPreview = null;
        if (!inFlight.isEmpty()) {
            for (InFlight entry : inFlight.values()) {
                entry.future.cancel(true);
                main.removeCallbacks(entry.timeout);
            }
            inFlight.clear();
            if (provider != null) provider.cancel();
        }
        highestDispatchedTicket = 0;
    }

    // Only the clock may paint. Cue and provider replies can start work on
    // the next buffered sentence without changing the visible subtitle.
    void acceptEager(JSONObject output) {
        if (eager && (output.has("translation_jobs") || output.has("translation_job")
                || output.has("caption_start_phase"))) accept(output);
    }

    void failStartup(String phase) {
        if (startupFailureReported) return;
        startupFailureReported = true;
        startupFailureCode = phase;
        startupFailed.accept(phase);
    }

    boolean accept(JSONObject output) {
        if (active() && eager && !startupConfirmed && !startupFailureReported
                && generation == output.optLong("translation_generation")
                && output.has("caption_start_phase")) {
            String phase = output.optString("caption_start_phase");
            if ("ready".equals(phase)) {
                startupConfirmed = true;
                startupFailureCode = "caption-start-media";
                startupReady.run();
            } else {
                startupFailureCode = phase;
                if (output.optBoolean("caption_start_timed_out")) {
                    failStartup(phase);
                }
            }
        }
        if (provider == null) return !output.has("translation_generation");
        if (generation != output.optLong("translation_generation")
                || !layout.name().equals(output.optString("translation_layout"))) return false;
        org.json.JSONArray offered = output.optJSONArray("translation_jobs");
        JSONObject single = output.optJSONObject("translation_job");
        if ((offered == null || offered.length() == 0) && single == null) {
            deferredPreview = null;
            if (!eager) cancel();
            return true;
        }
        if (!eager) {
            JSONObject job = single != null ? single : offered.optJSONObject(0);
            if (job == null) return true;
            long id = job.optLong("ticket");
            long epoch = job.optLong("generation");
            if (id <= 0 || epoch != generation || !target.equals(job.optString("target"))) return false;
            if (inFlight.containsKey(id)) return true;
            cancel();
            startJob(job, false);
            return true;
        }
        int limit = maxInFlight();
        boolean serialNative = limit == 1;
        int count = offered != null && offered.length() > 0 ? offered.length() : 1;
        for (int i = 0; i < count; i++) {
            JSONObject job = offered != null && offered.length() > 0 ? offered.optJSONObject(i) : single;
            if (job == null) continue;
            long id = job.optLong("ticket");
            long epoch = job.optLong("generation");
            if (id <= 0 || epoch != generation || !target.equals(job.optString("target"))) return false;
            if (inFlight.containsKey(id) || id <= highestDispatchedTicket) continue;
            if (inFlight.size() < limit && (!serialNative || !previewInFlight)) {
                startJob(job, serialNative);
            } else {
                long deferredMax = latestTicket(deferredPreview);
                if (deferredPreview == null || id >= deferredMax) deferredPreview = output;
                break;
            }
        }
        return true;
    }

    private static long latestTicket(JSONObject output) {
        if (output == null) return 0;
        org.json.JSONArray arr = output.optJSONArray("translation_jobs");
        if (arr != null && arr.length() > 0) {
            JSONObject last = arr.optJSONObject(arr.length() - 1);
            if (last != null) return last.optLong("ticket");
        }
        JSONObject single = output.optJSONObject("translation_job");
        return single != null ? single.optLong("ticket") : 0;
    }

    private void startJob(JSONObject job, boolean serialNative) {
        long id = job.optLong("ticket");
        long epoch = job.optLong("generation");
        highestDispatchedTicket = Math.max(highestDispatchedTicket, id);
        Provider adapter = provider;
        JSONObject key = binding;
        long onset = job.optLong("speech_onset_us", Long.MIN_VALUE);
        org.json.JSONArray context = job.optJSONArray("context");
        long startedAt = android.os.SystemClock.elapsedRealtime();
        String srcLang = job.optString("source");
        String dstLang = job.optString("target");
        long cueId = job.optLong("cue_id", -1L);
        Log.i(TAG, "req ticket=" + id + " cue_id=" + cueId + " gen=" + epoch
                + " lang=" + srcLang + "->" + dstLang
                + " onset_ms=" + (onset == Long.MIN_VALUE ? "-" : String.valueOf(onset / 1000L)));
        Future<?> future = jobs.submit(() -> {
            String text = null;
            String failReason = null;
            if (serialNative) previewInFlight = true;
            try {
                text = adapter.translate(job.optString("text"), srcLang, dstLang, context);
                if (text == null) failReason = "null-or-cooldown";
            } catch (InterruptedException cancelled) {
                Log.i(TAG, "cancelled ticket=" + id + " gen=" + epoch + " lang=" + srcLang + "->" + dstLang
                        + " elapsedMS=" + (android.os.SystemClock.elapsedRealtime() - startedAt));
                return;
            } catch (Exception unavailable) {
                failReason = unavailable.getClass().getSimpleName()
                        + (unavailable.getMessage() != null ? ":" + unavailable.getMessage() : "");
            } finally {
                if (serialNative) {
                    previewInFlight = false;
                    // Wake the current preview, even after a channel change.
                    main.post(() -> {
                        if (eager && binding != null && provider != null && inFlight.isEmpty()) {
                            resumePreview();
                            repaint.run();
                        }
                    });
                }
            }
            String result = text;
            String reason = failReason;
            main.post(() -> finish(key, epoch, id, onset, result, startedAt, srcLang, dstLang, reason));
        });
        int budget = job.optInt("display_budget_ms", 5000);
        Runnable jobTimeout = () -> finish(key, epoch, id, onset, null, startedAt, srcLang, dstLang,
                budget < 5000 ? "display_deadline" : "timeout-5000ms");
        inFlight.put(id, new InFlight(future, jobTimeout));
        main.postDelayed(jobTimeout, budget);
    }

    private void resumePreview() {
        if (deferredPreview == null) return;
        if (maxInFlight() == 1 && (!inFlight.isEmpty() || previewInFlight)) return;
        if (inFlight.size() >= maxInFlight()) return;
        JSONObject offer = deferredPreview;
        deferredPreview = null;
        acceptEager(offer);
    }

    private void finish(JSONObject key, long epoch, long id, long onset, String text,
                        long startedAt, String srcLang, String dstLang, String failReason) {
        InFlight entry = binding == key && epoch == generation ? inFlight.remove(id) : null;
        if (entry == null) return;
        long completedAt = android.os.SystemClock.elapsedRealtime();
        long elapsedMs = completedAt - startedAt;
        if (text != null) {
            lastNotifiedNotice = 0;
            AppLogStore.translation(false, "done ticket=" + id + " gen=" + epoch + " lang=" + srcLang + "->" + dstLang
                    + " elapsedMS=" + elapsedMs + " outChars=" + text.length());
        } else {
            AppLogStore.translation(true, "failed ticket=" + id + " gen=" + epoch + " lang=" + srcLang + "->" + dstLang
                    + " elapsedMS=" + elapsedMs + " reason=" + (failReason != null ? failReason : "unknown"));
            if (!"display_deadline".equals(failReason)) {
                TranslationService activeService = service();
                TranslationService.FailureKind kind = activeService != null
                        ? activeService.lastFailureKind() : TranslationService.FailureKind.NONE;
                int noticeRes = switch (kind) {
                    case AUTH -> R.string.caption_error_translation_auth;
                    case QUOTA -> R.string.caption_error_translation_quota;
                    case DISCONNECTED -> R.string.caption_error_translation_disconnected;
                    case NONE -> 0;
                };
                if (noticeRes != 0 && noticeRes != lastNotifiedNotice) {
                    lastNotifiedNotice = noticeRes;
                    if (onServiceNotice != null) onServiceNotice.accept(noticeRes);
                }
            }
        }
        if (!"display_deadline".equals(failReason) && unavailable != (text == null)) {
            unavailable = text == null;
            availabilityChanged.run();
        }
        entry.future.cancel(true);
        main.removeCallbacks(entry.timeout);
        if (maxInFlight() == 1 && provider != null) provider.cancel();
        // Keep the ticket until the next clock confirms the reply was consumed.
        worker.execute(() -> {
            JSONObject reply = request(fields("binding",key,"action","translated","generation",epoch,
                    "ticket",id,"service_ms",Math.max(0L, elapsedMs),"text",text,"complete",text != null));
            if (reply != null) {
                String rejection = reply.optString("translation_rejection", "");
                if (!rejection.isEmpty()) {
                    AppLogStore.translation(true, "rejected ticket=" + id + " gen=" + epoch + " reason=" + rejection);
                }
                String warning = reply.optString("translation_warning", "");
                if (!warning.isEmpty()) {
                    AppLogStore.translation(false, "warning ticket=" + id + " gen=" + epoch + " warning=" + warning);
                }
            }
            if (reply != null && reply.optBoolean("refresh_clock")) main.post(() -> {
                if (binding != key || epoch != generation || (!eager && highestDispatchedTicket != id)) return;
                if ("queued".equals(reply.optString("status")) && onset != Long.MIN_VALUE) {
                    translatedPts = Math.max(translatedPts, onset);
                    if (eager && serviceTime != null) serviceTime.accept(epoch, (int) elapsedMs);
                    if (measuredSpeech != null) measuredSpeech.accept(onset, completedAt);
                }
                acceptEager(reply);
                repaint.run();
            });
        });
        resumePreview();
    }
}
