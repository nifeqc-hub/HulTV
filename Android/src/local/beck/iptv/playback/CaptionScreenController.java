package local.beck.iptv;

import tve.engine.android.TVEnginePlayer;
import android.content.SharedPreferences;
import android.os.Build;
import android.os.Handler;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.FutureTask;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.function.IntConsumer;
import java.util.function.Supplier;
import org.json.JSONObject;

final class CaptionScreenController {
    // Never perform screen translation on the timeline's serial clock queue.
    // Each reader can have at most one pending replacement.
    private static final ThreadPoolExecutor SCREEN_TRANSLATIONS = new ThreadPoolExecutor(
            0, 1, 10, TimeUnit.SECONDS, new LinkedBlockingQueue<>(2), action -> {
                Thread thread = new Thread(action, "iptv.ocr.translate");
                thread.setPriority(Thread.MIN_PRIORITY + 1);
                return thread;
            });
    private static final class ScreenWork {
        private FutureTask<Void> task;
        private TranslationService.Request current;

        boolean submit(Consumer<TranslationService.Request> action) {
            cancel();
            TranslationService.Request request = new TranslationService.Request();
            current = request;
            task = new FutureTask<>(() -> action.accept(request), null);
            try {
                SCREEN_TRANSLATIONS.execute(task);
                return true;
            } catch (RejectedExecutionException full) {
                cancel();
                return false;
            }
        }

        void cancel() {
            if (task == null) return;
            task.cancel(true);
            SCREEN_TRANSLATIONS.remove(task);
            current.cancel();
            task = null;
            current = null;
        }
    }

    private final Core core;
    private final ViewGroup stage;
    private final SharedPreferences prefs;
    private final Handler main;
    private final ExecutorService worker;

    private ScreenCaptions screen;
    private ScreenCaptions companion;
    private long companionId;
    private final ScreenWork companionWork = new ScreenWork();
    private final ScreenWork snapshotWork = new ScreenWork();
    private final HashMap<String, String> companionCache = new HashMap<>();
    private TextView companionView;
    private FrameLayout snapshotLayer;
    private Runnable snapshotDismiss;
    private volatile long snapshotGeneration;
    private DownloadSession ocrModelDownload;

    CaptionScreenController(Core core, ViewGroup stage, SharedPreferences prefs, Handler main, ExecutorService worker) {
        this.core = core;
        this.stage = stage;
        this.prefs = prefs;
        this.main = main;
        this.worker = worker;
    }

    void refresh() {
        if (screen != null) screen.refresh();
    }

    boolean isScreenActive() {
        return screen != null;
    }

    void stopAll() {
        if (screen != null) screen.stop();
        screen = null;
        stopCompanionOcr();
        dismissSnapshotBubbles();
    }

    void cancelOcrModelDownload(IntConsumer onPercent) {
        if (ocrModelDownload != null) ocrModelDownload.cancel();
        ocrModelDownload = null;
        onPercent.accept(-1);
    }

    boolean ocrModelReady(String sourceLanguage, IntConsumer onPercent,
                          Runnable onInstalled, Runnable onFailed) {
        OcrModelStore.Pack pack = OcrModelStore.packForLanguage(sourceLanguage);
        if (pack.installed(stage.getContext())) return true;
        if (ocrModelDownload != null) return false;
        DownloadSession download = new DownloadSession();
        ocrModelDownload = download;
        onPercent.accept(0);
        new Thread(() -> {
            try {
                OcrModelStore.install(stage.getContext(), pack, download, pct -> main.post(() -> {
                    if (ocrModelDownload != download) return;
                    onPercent.accept(pct);
                }));
                main.post(() -> {
                    if (ocrModelDownload != download) return;
                    ocrModelDownload = null;
                    onPercent.accept(-1);
                    onInstalled.run();
                });
            } catch (Exception e) {
                main.post(() -> {
                    if (ocrModelDownload != download) return;
                    ocrModelDownload = null;
                    onPercent.accept(-1);
                    onFailed.run();
                });
            }
        }, "iptv.ocr.download").start();
        return false;
    }

    void recognizeScreen(TVEnginePlayer engine, JSONObject key, String sourceLanguage,
                         int region, Consumer<JSONObject> onOutput) {
        screen = new ScreenCaptions(core, engine, worker, key, sourceLanguage, region, stage.getContext(), onOutput);
        screen.start();
    }

    void startCompanionOcr(TVEnginePlayer engine, JSONObject key, String sourceLanguage,
                           Supplier<JSONObject> currentBinding,
                           BooleanSupplier translationActive,
                           Supplier<TranslationService> serviceSupplier,
                           Supplier<String> effectiveTarget,
                           BooleanSupplier isTop) {
        stopCompanionOcr();
        if (!BuildFlags.LOCAL_AI || engine == null || key == null) return;
        if (!OcrModelStore.packForLanguage(sourceLanguage).installed(stage.getContext())) return;
        long readerId = ++companionId;
        companion = new ScreenCaptions(core, engine, worker, key, sourceLanguage, 1, readerId, stage.getContext(), null,
                (text, lang) -> {
                    if (currentBinding.get() != key || companion == null || readerId != companionId) return;
                    handleCompanionText(text, lang, key, currentBinding,
                            translationActive, serviceSupplier, effectiveTarget, isTop);
                });
        companion.start();
    }

    void stopCompanionOcr() {
        if (companion != null) companion.stop();
        companion = null;
        companionWork.cancel();
        companionCache.clear();
        if (companionView != null) {
            stage.removeView(companionView);
            companionView = null;
        }
    }

    private void handleCompanionText(String text, String lang, JSONObject key,
                                     Supplier<JSONObject> currentBinding,
                                     BooleanSupplier translationActive,
                                     Supplier<TranslationService> serviceSupplier,
                                     Supplier<String> effectiveTarget,
                                     BooleanSupplier isTop) {
        companionWork.cancel();
        if (text == null || text.isEmpty()) {
            if (companionView != null) companionView.setVisibility(View.GONE);
            return;
        }
        String target = effectiveTarget.get();
        TranslationService service = serviceSupplier.get();
        if (!translationActive.getAsBoolean() || service == null || "und".equals(lang)
                || Locale.forLanguageTag(lang).getLanguage().equals(Locale.forLanguageTag(target).getLanguage())) {
            showCompanionHeadline(text, isTop.getAsBoolean());
            return;
        }
        String cacheKey = lang + "\0" + target + "\0" + text;
        String cached = companionCache.get(cacheKey);
        if (cached != null) {
            showCompanionHeadline(cached, isTop.getAsBoolean());
            return;
        }
        showCompanionHeadline(text, isTop.getAsBoolean());
        companionWork.submit(request -> {
            final String out;
            try { out = service.translate(request, text, lang, target, null); }
            catch (Exception ignored) { return; }
            if (out == null || out.isEmpty()) return;
            main.post(() -> {
                if (currentBinding.get() != key || companionWork.current != request || service != serviceSupplier.get()
                        || !target.equals(effectiveTarget.get())) return;
                if (companionCache.size() >= 24) companionCache.clear();
                companionCache.put(cacheKey, out);
                showCompanionHeadline(out, isTop.getAsBoolean());
            });
        });
    }

    private void showCompanionHeadline(String text, boolean top) {
        if (companionView == null) {
            TextView tv = new TextView(stage.getContext());
            tv.setTextColor(0xFFFFFFFF);
            tv.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, android.util.TypedValue.applyDimension(
                    android.util.TypedValue.COMPLEX_UNIT_SP, 18f,
                    stage.getContext().getApplicationContext().getResources().getDisplayMetrics()));
            tv.setMaxLines(2);
            tv.setGravity(Gravity.CENTER);
            tv.setPadding(28, 12, 28, 12);
            android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable();
            bg.setColor(0xB8000000);
            bg.setCornerRadius(999f);
            tv.setBackground(bg);
            FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                    (top ? Gravity.BOTTOM : Gravity.TOP) | Gravity.CENTER_HORIZONTAL);
            lp.topMargin = 36;
            lp.bottomMargin = 36;
            stage.addView(tv, lp);
            companionView = tv;
        }
        companionView.setText(text);
        companionView.setVisibility(View.VISIBLE);
    }

    int snapshotKey() {
        return BuildFlags.LOCAL_AI && Build.VERSION.SDK_INT >= 24 ? prefs.getInt("translation.snapshotKey", 0) : 0;
    }

    void setSnapshotKey(int key) {
        if (key != 0 && !SnapshotShortcut.allowed(key)) return;
        prefs.edit().putInt("translation.snapshotKey", key).apply();
        dismissSnapshotBubbles();
    }

    private void snapshotMessage(int message) {
        if (stage.getContext() instanceof LiveActivity host && host.overlays != null) {
            host.overlays.showSpeechModelNotice(message);
            return;
        }
        android.widget.Toast.makeText(stage.getContext(), message, android.widget.Toast.LENGTH_SHORT).show();
    }

    boolean hasSnapshotBubbles() {
        return snapshotLayer != null && snapshotLayer.getVisibility() == View.VISIBLE;
    }

    void dismissSnapshotBubbles() {
        snapshotGeneration++;
        snapshotWork.cancel();
        if (snapshotDismiss != null) {
            main.removeCallbacks(snapshotDismiss);
            snapshotDismiss = null;
        }
        if (snapshotLayer != null) {
            stage.removeView(snapshotLayer);
            snapshotLayer = null;
        }
    }

    void translateCurrentScreen(TVEnginePlayer engine, boolean translationFeatureEnabled,
                                Supplier<String> source, Supplier<String> effectiveTarget, CaptionTranslation translation,
                                Function<TranslationVault, TranslationService.Backend> preferredBackend,
                                BooleanSupplier ensureOcrReady, Runnable onStateChanged) {
        dismissSnapshotBubbles();
        if (!BuildFlags.LOCAL_AI || !translationFeatureEnabled) return;
        if (engine == null || Build.VERSION.SDK_INT < 24) {
            snapshotMessage(R.string.snapshot_engine);
            return;
        }
        final TranslationService active = translation.service();
        if (!ensureOcrReady.getAsBoolean()) {
            snapshotMessage(R.string.snapshot_download);
            onStateChanged.run();
            return;
        }
        final long gen = ++snapshotGeneration;
        final String src = source.get(), tgt = effectiveTarget.get();
        snapshotLayer = new FrameLayout(stage.getContext());
        FrameLayout.LayoutParams spinner = new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.END);
        spinner.setMargins(32, 32, 32, 32);
        snapshotLayer.addView(new android.widget.ProgressBar(stage.getContext()), spinner);
        stage.addView(snapshotLayer, new ViewGroup.LayoutParams(-1, -1));
        snapshotDismiss = this::dismissSnapshotBubbles;
        main.postDelayed(snapshotDismiss, 30000);
        ScreenCaptions.captureFullScreen(engine, stage.getContext(), src, boxes -> {
            if (gen != snapshotGeneration) return;
            if (boxes.isEmpty()) {
                dismissSnapshotBubbles();
                snapshotMessage(R.string.snapshot_empty);
                return;
            }
            TranslationVault store = translation.store(stage.getContext());
            boolean accepted = snapshotWork.submit(request -> {
                if (gen != snapshotGeneration) return;
                final TranslationService service;
                try {
                    service = active != null ? active : TranslationService.configured(store, preferredBackend.apply(store), tgt);
                } catch (Exception missing) {
                    main.post(() -> {
                        if (gen != snapshotGeneration) return;
                        dismissSnapshotBubbles();
                        snapshotMessage(R.string.tr_setup);
                    });
                    return;
                }
                List<ScreenCaptions.TextBox> translated = new ArrayList<>();
                String sourceLang = "auto".equals(src) ? "und" : src;
                try {
                    if (service.isOffline() || boxes.size() <= 1) {
                        for (ScreenCaptions.TextBox b : boxes) {
                            if (gen != snapshotGeneration) return;
                            try {
                                String result = service.translate(request, b.text, sourceLang, tgt, null);
                                String text = SnapshotLayout.translatedText(b.text, result);
                                if (!text.isEmpty()) {
                                    translated.add(new ScreenCaptions.TextBox(text, b.x, b.y, b.width, b.height));
                                }
                            } catch (Exception ignored) { /* Leave the source text visible. */ }
                        }
                    } else {
                        String[] results = new String[boxes.size()];
                        java.util.concurrent.ExecutorService pool =
                                java.util.concurrent.Executors.newFixedThreadPool(Math.min(3, boxes.size()));
                        List<java.util.concurrent.Future<?>> tasks = new ArrayList<>(boxes.size());
                        try {
                            for (int i = 0; i < boxes.size(); i++) {
                                final int idx = i;
                                final ScreenCaptions.TextBox b = boxes.get(i);
                                tasks.add(pool.submit(() -> {
                                    if (gen != snapshotGeneration) return;
                                    try {
                                        results[idx] = service.translate(b.text, sourceLang, tgt, null);
                                    } catch (Exception ignored) { /* Leave the source text visible. */ }
                                }));
                            }
                            for (java.util.concurrent.Future<?> task : tasks) {
                                if (gen != snapshotGeneration) return;
                                try { task.get(); } catch (Exception ignored) {}
                            }
                        } finally {
                            pool.shutdownNow();
                        }
                        if (gen != snapshotGeneration) return;
                        for (int i = 0; i < boxes.size(); i++) {
                            ScreenCaptions.TextBox b = boxes.get(i);
                            String text = SnapshotLayout.translatedText(b.text, results[i]);
                            if (!text.isEmpty()) {
                                translated.add(new ScreenCaptions.TextBox(text, b.x, b.y, b.width, b.height));
                            }
                        }
                    }
                } finally {
                    if (active == null) service.retire();
                }
                main.post(() -> {
                    if (gen != snapshotGeneration) return;
                    if (active != translation.service() || !tgt.equals(effectiveTarget.get()) || !src.equals(source.get())) {
                        dismissSnapshotBubbles();
                        return;
                    }
                    if (translated.isEmpty()) snapshotMessage(R.string.snapshot_failed);
                    showSnapshotBubbles(translated);
                });
            });
            if (!accepted) {
                dismissSnapshotBubbles();
                snapshotMessage(R.string.snapshot_failed);
            }
        });
    }

    private void showSnapshotBubbles(List<ScreenCaptions.TextBox> boxes) {
        dismissSnapshotBubbles();
        int width = stage.getWidth(), height = stage.getHeight();
        if (boxes.isEmpty() || width <= 0 || height <= 0) return;
        SnapshotLayout layout = new SnapshotLayout(width, height);
        for (ScreenCaptions.TextBox b : boxes) {
            layout.add(b.text, b.x, b.y, b.width, b.height);
        }
        FrameLayout layer = new FrameLayout(stage.getContext());
        for (SnapshotLayout.Label label : layout.readingOrder()) {
            SnapshotLayout.Lane lane = layout.lane(label);
            TextView tv = new TextView(stage.getContext());
            tv.setText(label.text());
            tv.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, layout.fontSize(label));
            tv.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
            tv.setTextColor(android.graphics.Color.WHITE);
            tv.setGravity(Gravity.CENTER);
            tv.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG);
            tv.setIncludeFontPadding(false);
            if (Build.VERSION.SDK_INT >= 28) tv.setFallbackLineSpacing(true);
            tv.setMaxLines(2);
            tv.setEllipsize(android.text.TextUtils.TruncateAt.END);
            android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable();
            bg.setColor(0xFF18191C);
            bg.setCornerRadius(layout.px(10));
            tv.setBackground(bg);
            tv.setPadding(layout.px(14), layout.px(7), layout.px(14), layout.px(7));
            tv.setMinWidth(layout.minWidth(label, lane));
            tv.setMinHeight(layout.minHeight(label));
            int maxWidth = View.MeasureSpec.makeMeasureSpec(lane.maxWidth(), View.MeasureSpec.AT_MOST);
            int freeHeight = View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED);
            tv.measure(maxWidth, freeHeight);
            android.text.Layout lines = tv.getLayout();
            if (lines != null && lines.getLineCount() > 0 &&
                    lines.getEllipsisCount(lines.getLineCount() - 1) > 0) {
                tv.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, tv.getTextSize() * 0.86f);
                tv.measure(maxWidth, freeHeight);
            }
            SnapshotLayout.Rect position = layout.place(label, lane, tv.getMeasuredWidth(), tv.getMeasuredHeight());
            if (position == null) continue;
            FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(
                    position.width(), position.height(), Gravity.TOP | Gravity.LEFT);
            lp.leftMargin = position.left();
            lp.topMargin = position.top();
            layer.addView(tv, lp);
        }
        if (layer.getChildCount() == 0) return;
        stage.addView(layer, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        snapshotLayer = layer;
        snapshotDismiss = this::dismissSnapshotBubbles;
        main.postDelayed(snapshotDismiss, 8_000L);
    }
}
