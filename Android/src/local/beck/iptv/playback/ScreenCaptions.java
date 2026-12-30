package local.beck.iptv;

import ai.onnxruntime.OnnxTensor;
import ai.onnxruntime.OrtEnvironment;
import ai.onnxruntime.OrtSession;
import android.content.Context;
import android.graphics.Bitmap;
import android.os.Handler;
import android.os.Looper;
import java.nio.FloatBuffer;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Consumer;
import org.json.JSONObject;
import tve.engine.android.TVEnginePlayer;
import static local.beck.iptv.Core.fields;

/**
 * Zero-GMS on-screen hardcoded subtitle OCR for Android TV using ONNX Runtime + PP-OCRv4.
 * Captures ROI crops via PixelCopy at ~2.5 fps, applies a fast luma-MAD change gate,
 * runs DBNet detection + CTC recognition, and feeds observations into Rust Core's shared OCR stabilizer.
 */
final class ScreenCaptions {
    static final class TextBox {
        final String text;
        final float x, y, width, height;
        TextBox(String text, float x, float y, float width, float height) {
            this.text = text;
            this.x = x;
            this.y = y;
            this.width = width;
            this.height = height;
        }
    }

    interface CompanionListener {
        void onHeadline(String text, String language);
    }

    private static final float[] DET_MEAN = {0.485f, 0.456f, 0.406f};
    private static final float[] DET_STD = {0.229f, 0.224f, 0.225f};
    private static final float DET_THRESH = 0.30f;
    private static final int REC_HEIGHT = 48;

    private final Core core;
    private final TVEnginePlayer engine;
    private final ExecutorService worker;
    private final JSONObject key;
    private final String language;
    private final int region;
    private final boolean companion;
    private final long readerId;
    private final Context context;
    private final Consumer<JSONObject> onUpdate;
    private final CompanionListener onCompanion;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final ScheduledExecutorService scheduler = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(r, "iptv.captions.ocr");
        t.setPriority(Thread.MIN_PRIORITY + 1);
        return t;
    });
    private final AtomicBoolean stopped = new AtomicBoolean(false);
    private final AtomicBoolean busy = new AtomicBoolean(false);

    private OrtEnvironment env;
    private OrtSession.SessionOptions sessionOptions;
    private OrtSession detSession;
    private OrtSession recSession;
    private String detInputName;
    private String recInputName;
    private List<String> dict = Collections.emptyList();
    private byte[] lastLuma;
    private long lastOcrNs;
    private long sequence;

    ScreenCaptions(Core core, TVEnginePlayer engine, ExecutorService worker, JSONObject key,
                   String language, int region, Context context, Consumer<JSONObject> onUpdate) {
        this(core, engine, worker, key, language, region, 0, context, onUpdate, null);
    }

    ScreenCaptions(Core core, TVEnginePlayer engine, ExecutorService worker, JSONObject key,
                   String language, int region, long readerId, Context context,
                   Consumer<JSONObject> onUpdate, CompanionListener onCompanion) {
        this.core = core;
        this.engine = engine;
        this.worker = worker;
        this.key = key;
        this.language = language;
        this.region = region;
        this.readerId = readerId;
        this.companion = readerId != 0;
        this.context = context.getApplicationContext();
        this.onUpdate = onUpdate;
        this.onCompanion = onCompanion;
    }

    void start() {
        if (!companion) {
            worker.execute(() -> {
                try { core.request("kind", "subtitles", "input", fields("binding", key, "action", "bind")); }
                catch (IllegalStateException ignored) {}
            });
        }
        scheduler.execute(this::initSessions);
        scheduler.scheduleAtFixedRate(this::tick, 300L, companion ? 650L : 400L, TimeUnit.MILLISECONDS);
    }

    void refresh() {
        if (stopped.get()) return;
        worker.execute(() -> {
            JSONObject result;
            try { result = core.request("kind", "subtitles", "input", fields("binding", key, "action", "ocrRefresh")); }
            catch (IllegalStateException ignored) { return; }
            if (result != null && !result.optBoolean("unchanged", false) && !stopped.get()) {
                main.post(() -> { if (!stopped.get()) onUpdate.accept(result); });
            }
        });
    }

    void stop() {
        if (!stopped.compareAndSet(false, true)) return;
        scheduler.execute(this::closeSessions);
        scheduler.shutdown();
    }

    private void closeSessions() {
        try { if (detSession != null) detSession.close(); } catch (Exception ignored) {}
        try { if (recSession != null) recSession.close(); } catch (Exception ignored) {}
        try { if (sessionOptions != null) sessionOptions.close(); } catch (Exception ignored) {}
        detSession = null;
        recSession = null;
        sessionOptions = null;
    }

    private void initSessions() {
        if (stopped.get() || !BuildFlags.LOCAL_AI || android.os.Build.VERSION.SDK_INT < 24) return;
        OcrModelStore.Pack pack = OcrModelStore.packForLanguage(language);
        if (!pack.installed(context)) return;
        try {
            env = OrtEnvironment.getEnvironment();
            OrtSession.SessionOptions opts = sessionOptions = new OrtSession.SessionOptions();
            opts.setIntraOpNumThreads(2);
            opts.setInterOpNumThreads(1);
            detSession = env.createSession(OcrModelStore.detFile(context).getAbsolutePath(), opts);
            recSession = env.createSession(pack.recFile(context).getAbsolutePath(), opts);
            detInputName = detSession.getInputNames().iterator().next();
            recInputName = recSession.getInputNames().iterator().next();
            dict = loadDictionary(recSession);
        } catch (Throwable ignored) {
            closeSessions();
        }
    }

    private static List<String> loadDictionary(OrtSession session) {
        List<String> chars = new ArrayList<>();
        chars.add(""); // CTC blank token at index 0
        try {
            Map<String, String> meta = session.getMetadata().getCustomMetadata();
            String raw = meta.get("character");
            if (raw != null && !raw.isEmpty()) {
                for (String line : raw.split("\n")) {
                    if (!line.isEmpty()) chars.add(line);
                }
            }
        } catch (Throwable ignored) {}
        chars.add(" ");
        return chars;
    }

    private void tick() {
        if (stopped.get() || detSession == null || recSession == null || dict.size() <= 2) return;
        if (!busy.compareAndSet(false, true)) return;
        float topFrac = region == 1 ? 0.03f : (region == 2 ? 0.03f : 0.67f);
        float bottomFrac = region == 1 ? 0.33f : (region == 2 ? 0.97f : 0.97f);
        engine.captureVideoFrame(topFrac, bottomFrac, 640, bitmap -> {
            if (bitmap == null || stopped.get()) {
                if (bitmap != null) bitmap.recycle();
                busy.set(false);
                return null;
            }
            try {
                scheduler.execute(() -> {
                    try {
                        processFrame(bitmap);
                    } finally {
                        bitmap.recycle();
                        busy.set(false);
                    }
                });
            } catch (RejectedExecutionException closed) {
                // The reader can be stopped between the PixelCopy callback
                // checking stopped and handing the frame to the scheduler.
                bitmap.recycle();
                busy.set(false);
            }
            return null;
        });
    }

    private void processFrame(Bitmap bitmap) {
        if (stopped.get()) return;
        long nowNs = System.nanoTime();
        byte[] sample = sampleLumaGrid(bitmap);
        boolean changed = isSignificantlyChanged(sample);
        if (!changed && lastOcrNs != 0 && nowNs - lastOcrNs < 1_200_000_000L) return;
        lastLuma = sample;
        lastOcrNs = nowNs;

        OcrResult result = recognize(bitmap);
        if (stopped.get()) return;
        long seq = ++sequence;
        long observedUs = nowNs / 1_000L;
        String lang = "auto".equals(language) ? "und" : language;
        String action = companion ? "ocrCompanion" : "ocr";
        worker.execute(() -> {
            if (stopped.get()) return;
            JSONObject reply;
            try {
                reply = core.request("kind", "subtitles", "input", fields(
                        "action", action,
                        "binding", key,
                        "reader_id", readerId,
                        "sequence", seq,
                        "observed_us", observedUs,
                        "text", result.text,
                        "language", lang,
                        "confidence", result.confidence));
            } catch (IllegalStateException ignored) { return; }
            if (reply != null && !reply.optBoolean("unchanged", false) && !stopped.get()) {
                main.post(() -> {
                    if (stopped.get()) return;
                    if (companion && onCompanion != null) {
                        String headline = reply.isNull("companion_text") ? "" : reply.optString("companion_text", "");
                        String cLang = reply.optString("companion_language", "und");
                        onCompanion.onHeadline(headline, cLang);
                    } else if (onUpdate != null) {
                        onUpdate.accept(reply);
                    }
                });
            }
        });
    }

    private static final class OcrResult {
        final String text;
        final float confidence;
        OcrResult(String text, float confidence) { this.text = text; this.confidence = confidence; }
    }

    private static final class Box {
        final int x0, y0, x1, y1;
        Box(int x0, int y0, int x1, int y1) { this.x0 = x0; this.y0 = y0; this.x1 = x1; this.y1 = y1; }
    }

    private OcrResult recognize(Bitmap bitmap) {
        try {
            List<Box> boxes = detectBoxes(bitmap);
            if (boxes.isEmpty()) return new OcrResult("", 0f);
            boxes.sort(Comparator.comparingInt((Box b) -> (b.y0 + b.y1) / 2).thenComparingInt(b -> b.x0));
            StringBuilder sb = new StringBuilder();
            float confSum = 0f;
            int count = 0;
            for (Box box : boxes) {
                int bw = box.x1 - box.x0;
                int bh = box.y1 - box.y0;
                if (bw < 8 || bh < 6) continue;
                Bitmap crop = Bitmap.createBitmap(bitmap, box.x0, box.y0, bw, bh);
                try {
                    OcrResult line = recognizeCrop(crop);
                    if (!line.text.isEmpty() && line.confidence >= 0.35f) {
                        if (sb.length() > 0) sb.append('\n');
                        sb.append(line.text);
                        confSum += line.confidence;
                        count++;
                    }
                } finally {
                    crop.recycle();
                }
            }
            return count == 0 ? new OcrResult("", 0f) : new OcrResult(sb.toString(), confSum / count);
        } catch (Throwable ignored) {
            return new OcrResult("", 0f);
        }
    }

    private List<Box> detectBoxes(Bitmap src) throws Exception {
        int inW = Math.max(32, ((src.getWidth() + 31) / 32) * 32);
        int inH = Math.max(32, ((src.getHeight() + 31) / 32) * 32);
        Bitmap resized = (inW == src.getWidth() && inH == src.getHeight())
                ? src : Bitmap.createScaledBitmap(src, inW, inH, true);
        int[] pixels = new int[inW * inH];
        resized.getPixels(pixels, 0, inW, 0, 0, inW, inH);
        if (resized != src) resized.recycle();

        FloatBuffer input = FloatBuffer.allocate(3 * inH * inW);
        int plane = inH * inW;
        for (int i = 0; i < plane; i++) {
            int p = pixels[i];
            float r = ((p >> 16) & 0xff) / 255f;
            float g = ((p >> 8) & 0xff) / 255f;
            float b = (p & 0xff) / 255f;
            input.put(i, (r - DET_MEAN[0]) / DET_STD[0]);
            input.put(plane + i, (g - DET_MEAN[1]) / DET_STD[1]);
            input.put(2 * plane + i, (b - DET_MEAN[2]) / DET_STD[2]);
        }
        input.rewind();

        long[] shape = {1, 3, inH, inW};
        try (OnnxTensor tensor = OnnxTensor.createTensor(env, input, shape);
             OrtSession.Result out = detSession.run(Collections.singletonMap(detInputName, tensor))) {
            float[][][][] prob = (float[][][][]) out.get(0).getValue();
            return connectedBoxes(prob[0][0], inW, inH, src.getWidth(), src.getHeight());
        }
    }

    private static List<Box> connectedBoxes(float[][] map, int mapW, int mapH, int srcW, int srcH) {
        boolean[] visited = new boolean[mapW * mapH];
        List<Box> boxes = new ArrayList<>();
        ArrayDeque<Integer> q = new ArrayDeque<>();
        float sx = srcW / (float) mapW;
        float sy = srcH / (float) mapH;

        for (int y = 0; y < mapH; y += 2) {
            for (int x = 0; x < mapW; x += 2) {
                int idx = y * mapW + x;
                if (visited[idx] || map[y][x] < DET_THRESH) continue;
                int minX = x, maxX = x, minY = y, maxY = y, area = 0;
                visited[idx] = true;
                q.clear();
                q.add(idx);
                while (!q.isEmpty()) {
                    int cur = q.poll();
                    int cx = cur % mapW;
                    int cy = cur / mapW;
                    area++;
                    if (cx < minX) minX = cx;
                    if (cx > maxX) maxX = cx;
                    if (cy < minY) minY = cy;
                    if (cy > maxY) maxY = cy;
                    if (cx > 0 && !visited[cur - 1] && map[cy][cx - 1] >= DET_THRESH) { visited[cur - 1] = true; q.add(cur - 1); }
                    if (cx + 1 < mapW && !visited[cur + 1] && map[cy][cx + 1] >= DET_THRESH) { visited[cur + 1] = true; q.add(cur + 1); }
                    if (cy > 0 && !visited[cur - mapW] && map[cy - 1][cx] >= DET_THRESH) { visited[cur - mapW] = true; q.add(cur - mapW); }
                    if (cy + 1 < mapH && !visited[cur + mapW] && map[cy + 1][cx] >= DET_THRESH) { visited[cur + mapW] = true; q.add(cur + mapW); }
                }
                if (area < 24) continue;
                int padX = Math.max(4, (maxY - minY) / 3);
                int padY = Math.max(3, (maxY - minY) / 4);
                int bx0 = Math.max(0, (int) ((minX - padX) * sx));
                int by0 = Math.max(0, (int) ((minY - padY) * sy));
                int bx1 = Math.min(srcW, (int) ((maxX + padX) * sx));
                int by1 = Math.min(srcH, (int) ((maxY + padY) * sy));
                if (bx1 - bx0 >= 12 && by1 - by0 >= 8) {
                    boxes.add(new Box(bx0, by0, bx1, by1));
                    if (boxes.size() >= 8) return boxes;
                }
            }
        }
        return boxes;
    }

    private OcrResult recognizeCrop(Bitmap crop) throws Exception {
        int targetW = Math.max(16, Math.min(640, Math.round(crop.getWidth() * (REC_HEIGHT / (float) crop.getHeight()))));
        Bitmap resized = Bitmap.createScaledBitmap(crop, targetW, REC_HEIGHT, true);
        int[] pixels = new int[targetW * REC_HEIGHT];
        resized.getPixels(pixels, 0, targetW, 0, 0, targetW, REC_HEIGHT);
        resized.recycle();

        FloatBuffer input = FloatBuffer.allocate(3 * REC_HEIGHT * targetW);
        int plane = REC_HEIGHT * targetW;
        for (int i = 0; i < plane; i++) {
            int p = pixels[i];
            input.put(i, (((p >> 16) & 0xff) / 255f - 0.5f) / 0.5f);
            input.put(plane + i, (((p >> 8) & 0xff) / 255f - 0.5f) / 0.5f);
            input.put(2 * plane + i, ((p & 0xff) / 255f - 0.5f) / 0.5f);
        }
        input.rewind();

        long[] shape = {1, 3, REC_HEIGHT, targetW};
        try (OnnxTensor tensor = OnnxTensor.createTensor(env, input, shape);
             OrtSession.Result out = recSession.run(Collections.singletonMap(recInputName, tensor))) {
            float[][][] logits = (float[][][]) out.get(0).getValue();
            float[][] seq = logits[0];
            StringBuilder text = new StringBuilder();
            int prev = 0;
            float confSum = 0f;
            int count = 0;
            for (float[] step : seq) {
                int bestIdx = 0;
                float bestVal = step[0];
                for (int c = 1; c < step.length; c++) {
                    if (step[c] > bestVal) {
                        bestVal = step[c];
                        bestIdx = c;
                    }
                }
                if (bestIdx != 0 && bestIdx != prev && bestIdx < dict.size()) {
                    text.append(dict.get(bestIdx));
                    confSum += Math.max(0f, Math.min(1f, bestVal));
                    count++;
                }
                prev = bestIdx;
            }
            return count == 0 ? new OcrResult("", 0f) : new OcrResult(text.toString().trim(), confSum / count);
        }
    }

    private static byte[] sampleLumaGrid(Bitmap bitmap) {
        int cols = 32, rows = 12;
        byte[] grid = new byte[cols * rows];
        int w = bitmap.getWidth(), h = bitmap.getHeight();
        for (int r = 0; r < rows; r++) {
            int y = Math.min(h - 1, h * r / rows);
            for (int c = 0; c < cols; c++) {
                int x = Math.min(w - 1, w * c / cols);
                int p = bitmap.getPixel(x, y);
                int luma = (((p >> 16) & 0xff) * 77 + ((p >> 8) & 0xff) * 150 + (p & 0xff) * 29) >> 8;
                grid[r * cols + c] = (byte) luma;
            }
        }
        return grid;
    }

    private boolean isSignificantlyChanged(byte[] current) {
        if (lastLuma == null || lastLuma.length != current.length) return true;
        int diff = 0;
        for (int i = 0; i < current.length; i++) {
            diff += Math.abs((current[i] & 0xff) - (lastLuma[i] & 0xff));
        }
        return (diff / (double) current.length) >= 3.5;
    }

    /** One-shot full-screen OCR snapshot returning normalized top-left text boxes for floating bubble translation. */
    static void captureFullScreen(TVEnginePlayer engine, Context context, String language, Consumer<List<TextBox>> callback) {
        Handler main = new Handler(Looper.getMainLooper());
        if (!local.beck.iptv.BuildFlags.LOCAL_AI || android.os.Build.VERSION.SDK_INT < 24) {
            main.post(() -> callback.accept(Collections.emptyList()));
            return;
        }
        OcrModelStore.Pack pack = OcrModelStore.packForLanguage(language);
        if (engine == null || !pack.installed(context)) {
            main.post(() -> callback.accept(Collections.emptyList()));
            return;
        }
        engine.captureVideoFrame(0.02f, 0.98f, 960, bitmap -> {
            if (bitmap == null) {
                main.post(() -> callback.accept(Collections.emptyList()));
                return null;
            }
            new Thread(() -> {
                List<TextBox> out = new ArrayList<>();
                OrtSession det = null, rec = null;
                OrtSession.SessionOptions opts = null;
                try {
                    OrtEnvironment ort = OrtEnvironment.getEnvironment();
                    opts = new OrtSession.SessionOptions();
                    opts.setIntraOpNumThreads(2);
                    opts.setInterOpNumThreads(1);
                    det = ort.createSession(OcrModelStore.detFile(context).getAbsolutePath(), opts);
                    rec = ort.createSession(pack.recFile(context).getAbsolutePath(), opts);
                    List<String> chars = loadDictionary(rec);
                    if (chars.size() > 2) {
                        ScreenCaptions helper = new ScreenCaptions(null, engine, null, null, language, 2, 0, context, null, null);
                        helper.env = ort;
                        helper.detSession = det;
                        helper.recSession = rec;
                        helper.detInputName = det.getInputNames().iterator().next();
                        helper.recInputName = rec.getInputNames().iterator().next();
                        helper.dict = chars;
                        List<Box> boxes = helper.detectBoxes(bitmap);
                        boxes.sort(Comparator.comparingInt((Box b) -> (b.y0 + b.y1) / 2).thenComparingInt(b -> b.x0));
                        float bwAll = Math.max(1f, bitmap.getWidth());
                        float bhAll = Math.max(1f, bitmap.getHeight());
                        List<TextBox> raw = new ArrayList<>();
                        for (Box box : boxes) {
                            int bw = box.x1 - box.x0, bh = box.y1 - box.y0;
                            if (bw < 14 || bh < 10) continue;
                            Bitmap crop = Bitmap.createBitmap(bitmap, box.x0, box.y0, bw, bh);
                            try {
                                OcrResult line = helper.recognizeCrop(crop);
                                String text = line.text == null ? "" : line.text.trim();
                                float minConf = text.length() <= 4 ? 0.72f : 0.58f;
                                if (text.length() >= 2 && line.confidence >= minConf && !isSnapshotNoise(text)) {
                                    raw.add(new TextBox(text, box.x0 / bwAll, 0.02f + (box.y0 / bhAll) * 0.96f,
                                            bw / bwAll, (bh / bhAll) * 0.96f));
                                }
                            } finally {
                                crop.recycle();
                            }
                        }
                        // Merge fragments on the same visual line before translation.
                        for (TextBox item : raw) {
                            if (!out.isEmpty()) {
                                TextBox prev = out.get(out.size() - 1);
                                float prevMidY = prev.y + prev.height / 2f;
                                float itemMidY = item.y + item.height / 2f;
                                float avgH = (prev.height + item.height) / 2f;
                                float gap = item.x - (prev.x + prev.width);
                                if (Math.abs(prevMidY - itemMidY) <= avgH * 0.5f && gap >= -avgH * 0.4f && gap <= avgH * 1.8f) {
                                    float nx = Math.min(prev.x, item.x);
                                    float nr = Math.max(prev.x + prev.width, item.x + item.width);
                                    float ny = Math.min(prev.y, item.y);
                                    float nb = Math.max(prev.y + prev.height, item.y + item.height);
                                    out.set(out.size() - 1, new TextBox(prev.text + " " + item.text, nx, ny, nr - nx, nb - ny));
                                    continue;
                                }
                            }
                            out.add(item);
                            if (out.size() >= 10) break;
                        }
                    }
                } catch (Throwable ignored) {
                } finally {
                    try { if (det != null) det.close(); } catch (Exception ignored) {}
                    try { if (rec != null) rec.close(); } catch (Exception ignored) {}
                    try { if (opts != null) opts.close(); } catch (Exception ignored) {}
                    bitmap.recycle();
                }
                main.post(() -> callback.accept(out));
            }, "iptv.ocr.snapshot").start();
            return null;
        });
    }

    private static boolean isSnapshotNoise(String s) {
        String upper = s.trim().toUpperCase(java.util.Locale.ROOT);
        if (upper.equals("HD") || upper.equals("UHD") || upper.equals("4K") || upper.equals("8K")
                || upper.equals("LIVE") || upper.equals("REC") || upper.equals("SD") || upper.equals("TV")) {
            return true;
        }
        int letters = 0;
        boolean asciiOnly = true;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c > 127) asciiOnly = false;
            if (Character.isLetter(c)) letters++;
        }
        if (letters == 0) return true;
        return asciiOnly && letters <= 2;
    }
}
