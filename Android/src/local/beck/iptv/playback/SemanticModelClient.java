package local.beck.iptv;

import ai.onnxruntime.NodeInfo;
import ai.onnxruntime.OnnxJavaType;
import ai.onnxruntime.OnnxTensor;
import ai.onnxruntime.OnnxValue;
import ai.onnxruntime.OrtEnvironment;
import ai.onnxruntime.OrtSession;
import ai.onnxruntime.TensorInfo;
import android.content.Context;
import android.content.SharedPreferences;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.FloatBuffer;
import java.nio.ShortBuffer;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.text.Normalizer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.function.IntConsumer;
import org.json.JSONArray;
import org.json.JSONObject;

// Optional dedicated ONNX semantic boundary / end-of-turn models.
// Never downloaded by default; users opt in from Speech Model Settings when
// they want model-assisted clause completeness on top of the built-in rules.
final class SemanticModelClient {
    static final class FileSpec {
        final String fileName;
        final long size;
        final String sha256;
        final String url;

        FileSpec(String fileName, long size, String sha256, String url) {
            this.fileName = fileName;
            this.size = size;
            this.sha256 = sha256;
            this.url = url;
        }
    }

    enum Pack {
        SAT_1L_SM_ONNX(
                "sat_1l_sm_onnx",
                "SaT 1L Multilingual (ONNX) - 390 MB",
                4,
                new FileSpec[] {
                    new FileSpec(
                            "sat-1l-sm-optimized.onnx",
                            399_193_714L,
                            "7ba39f92d8060d6a85fc4485e7fb8678278f48284d1b7db73219e942740f51aa",
                            "https://huggingface.co/segment-any-text/sat-1l-sm/resolve/main/model_optimized.onnx"),
                    new FileSpec(
                            "xlmr-tokenizer.json",
                            9_096_718L,
                            "a898ea75433890f6610f4e470b8ebeb0c21dce5c8dd61f892eb09eb5919d2e2c",
                            "https://huggingface.co/FacebookAI/xlm-roberta-base/resolve/main/tokenizer.json")
                }),
        LIVEKIT_EOT_INTL_ONNX(
                "livekit_eot_intl_onnx",
                "LiveKit Turn Detector Q8 (ONNX) - 382 MB",
                4,
                new FileSpec[] {
                    new FileSpec(
                            "livekit-eot-v0.4.1-intl-q8.onnx",
                            396_316_457L,
                            "bd2c30776882138a1d95a07faddc13756fe1a35bef6323505f1124fca349bc9c",
                            "https://huggingface.co/livekit/turn-detector/resolve/v0.4.1-intl/onnx/model_q8.onnx"),
                    new FileSpec(
                            "livekit-vocab.json",
                            2_776_833L,
                            "ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910",
                            "https://huggingface.co/livekit/turn-detector/resolve/v0.4.1-intl/vocab.json"),
                    new FileSpec(
                            "livekit-merges.txt",
                            1_671_853L,
                            "8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5",
                            "https://huggingface.co/livekit/turn-detector/resolve/v0.4.1-intl/merges.txt")
                });

        final String id;
        final String displayName;
        final int minRamGB;
        final FileSpec[] files;

        Pack(String id, String displayName, int minRamGB, FileSpec[] files) {
            this.id = id;
            this.displayName = displayName;
            this.minRamGB = minRamGB;
            this.files = files;
        }

        File dir(Context ctx) {
            return new File(ctx.getNoBackupFilesDir(), "semantic-models");
        }

        File file(Context ctx, int index) {
            return new File(dir(ctx), files[index].fileName);
        }

        boolean installed(Context ctx) {
            File d = dir(ctx);
            for (FileSpec spec : files) {
                if (new File(d, spec.fileName).length() != spec.size) return false;
            }
            return true;
        }

        long totalBytes() {
            long sum = 0;
            for (FileSpec spec : files) sum += spec.size;
            return sum;
        }

        static Pack fromId(String raw) {
            if (raw != null) {
                for (Pack p : values()) {
                    if (p.id.equals(raw)) return p;
                }
            }
            return null;
        }
    }

    private static final String PREF_SELECTED = "speech.semantic.pack";

    static Pack selected(Context ctx) {
        SharedPreferences p = ctx.getSharedPreferences("appearance", 0);
        Pack pack = Pack.fromId(p.getString(PREF_SELECTED, ""));
        return (pack != null && pack.installed(ctx)) ? pack : null;
    }

    static void setSelected(Context ctx, Pack pack) {
        SharedPreferences.Editor ed = ctx.getSharedPreferences("appearance", 0).edit();
        if (pack == null) ed.remove(PREF_SELECTED);
        else ed.putString(PREF_SELECTED, pack.id);
        ed.apply();
    }

    static void removeAll(Context ctx, Pack keep) {
        for (Pack p : Pack.values()) {
            if (p == keep) continue;
            File d = p.dir(ctx);
            for (FileSpec spec : p.files) {
                File f = new File(d, spec.fileName);
                if (f.exists()) f.delete();
            }
        }
        if (keep == null) setSelected(ctx, null);
    }

    static void install(Context ctx, Pack pack, DownloadSession cancel, IntConsumer progress) throws Exception {
        File dir = pack.dir(ctx);
        if (!dir.exists() && !dir.mkdirs()) throw new IOException("mkdir-failed");
        if (pack.installed(ctx)) {
            setSelected(ctx, pack);
            progress.accept(100);
            return;
        }
        long totalBytes = pack.totalBytes();
        long completedBefore = 0;
        int lastPct = -1;
        for (FileSpec spec : pack.files) {
            File target = new File(dir, spec.fileName);
            if (target.length() == spec.size) {
                completedBefore += spec.size;
                continue;
            }
            File temp = new File(dir, spec.fileName + ".part");
            HttpURLConnection conn = null;
            try {
                conn = (HttpURLConnection) new URL(spec.url).openConnection();
                DownloadSession.begin(conn);
                conn.setConnectTimeout(15000);
                conn.setReadTimeout(30000);
                conn.setInstanceFollowRedirects(true);
                if (conn.getResponseCode() != 200) throw new IOException("http-" + conn.getResponseCode());
                MessageDigest digest = MessageDigest.getInstance("SHA-256");
                long count = 0;
                byte[] buf = new byte[32768];
                try (InputStream in = conn.getInputStream(); FileOutputStream out = new FileOutputStream(temp)) {
                    int n;
                    while ((n = in.read(buf)) > 0) {
                        if (cancel != null && cancel.isCancelled()) throw new IOException("cancelled");
                        count += n;
                        if (count > spec.size) throw new IOException("size-overflow");
                        digest.update(buf, 0, n);
                        out.write(buf, 0, n);
                        int pct = (int) Math.min(99, (completedBefore + count) * 100L / Math.max(1L, totalBytes));
                        if (pct != lastPct) {
                            lastPct = pct;
                            progress.accept(pct);
                        }
                    }
                }
                if (count != spec.size) throw new IOException("size-mismatch");
                String hash = String.format(Locale.ROOT, "%064x", new java.math.BigInteger(1, digest.digest()));
                if (!spec.sha256.equals(hash)) throw new IOException("sha256-mismatch");
                if (target.exists() && !target.delete()) throw new IOException("replace-failed");
                if (!temp.renameTo(target)) throw new IOException("rename-failed");
                completedBefore += spec.size;
            } catch (Exception err) {
                if (temp.exists()) temp.delete();
                throw err;
            } finally {
                if (conn != null) DownloadSession.end(conn);
            }
        }
        removeAll(ctx, pack);
        setSelected(ctx, pack);
        progress.accept(100);
    }

    // XLM-RoBERTa Unigram tokenizer (parses HuggingFace tokenizer.json model.vocab).
    private static final class XlmrUnigramTokenizer {
        private static final int BOS_ID = 0;
        private static final int EOS_ID = 2;
        private static final int UNK_ID = 3;
        private static final int MAX_LEN = 512;
        private static final char SPIECE = '\u2581';

        private final Map<String, Integer> pieceToId = new HashMap<>(262144);
        private final float[] scores;
        private final int maxPieceLen;

        private XlmrUnigramTokenizer(File tokenizerJson) throws Exception {
            byte[] raw = readAllBytes(tokenizerJson);
            JSONObject root = new JSONObject(new String(raw, StandardCharsets.UTF_8));
            JSONArray vocab = root.getJSONObject("model").getJSONArray("vocab");
            int n = vocab.length();
            float[] sc = new float[n];
            int maxLen = 1;
            for (int i = 0; i < n; i++) {
                JSONArray entry = vocab.getJSONArray(i);
                String piece = entry.getString(0);
                double score = entry.getDouble(1);
                pieceToId.put(piece, i);
                sc[i] = (float) score;
                if (piece.length() > maxLen) maxLen = piece.length();
            }
            this.scores = sc;
            this.maxPieceLen = Math.min(maxLen, 32);
        }

        long[] encode(String text) {
            String norm = Normalizer.normalize(text == null ? "" : text, Normalizer.Form.NFKC).trim();
            if (norm.isEmpty()) return new long[] { BOS_ID, EOS_ID };
            StringBuilder sb = new StringBuilder(norm.length() + 8);
            sb.append(SPIECE);
            boolean prevSpace = true;
            for (int i = 0; i < norm.length(); i++) {
                char c = norm.charAt(i);
                if (Character.isWhitespace(c)) {
                    if (!prevSpace) {
                        sb.append(SPIECE);
                        prevSpace = true;
                    }
                } else {
                    sb.append(c);
                    prevSpace = false;
                }
            }
            String s = sb.toString();
            int n = s.length();
            float[] best = new float[n + 1];
            int[] backPos = new int[n + 1];
            int[] backId = new int[n + 1];
            Arrays.fill(best, Float.NEGATIVE_INFINITY);
            best[0] = 0f;
            for (int i = 0; i < n; i++) {
                if (best[i] == Float.NEGATIVE_INFINITY) continue;
                int limit = Math.min(n, i + maxPieceLen);
                boolean matched = false;
                for (int j = i + 1; j <= limit; j++) {
                    Integer id = pieceToId.get(s.substring(i, j));
                    if (id != null) {
                        float cand = best[i] + scores[id];
                        if (cand > best[j]) {
                            best[j] = cand;
                            backPos[j] = i;
                            backId[j] = id;
                        }
                        matched = true;
                    }
                }
                if (!matched) {
                    int next = Character.offsetByCodePoints(s, i, 1);
                    float cand = best[i] - 20f;
                    if (cand > best[next]) {
                        best[next] = cand;
                        backPos[next] = i;
                        backId[next] = UNK_ID;
                    }
                }
            }
            ArrayList<Integer> rev = new ArrayList<>();
            int cur = n;
            while (cur > 0) {
                rev.add(backId[cur]);
                cur = backPos[cur];
            }
            Collections.reverse(rev);
            int cap = Math.min(rev.size(), MAX_LEN - 2);
            int start = rev.size() - cap;
            long[] out = new long[cap + 2];
            out[0] = BOS_ID;
            for (int i = 0; i < cap; i++) out[i + 1] = rev.get(start + i);
            out[cap + 1] = EOS_ID;
            return out;
        }
    }

    // Qwen2 / GPT-2 byte-level BPE tokenizer for LiveKit Turn Detector.
    private static final class QwenBpeTokenizer {
        private static final long IM_START_ID = 151644L;
        private static final int MAX_TOKENS = 128;

        private final Map<String, Integer> vocab = new HashMap<>(163840);
        private final Map<String, Integer> mergeRank = new HashMap<>(163840);
        private final char[] byteToChar = new char[256];

        private QwenBpeTokenizer(File vocabFile, File mergesFile) throws Exception {
            initByteTable();
            byte[] rawVocab = readAllBytes(vocabFile);
            JSONObject obj = new JSONObject(new String(rawVocab, StandardCharsets.UTF_8));
            Iterator<String> it = obj.keys();
            while (it.hasNext()) {
                String k = it.next();
                vocab.put(k, obj.getInt(k));
            }
            try (BufferedReader br = new BufferedReader(
                    new InputStreamReader(new FileInputStream(mergesFile), StandardCharsets.UTF_8))) {
                String line;
                int rank = 0;
                while ((line = br.readLine()) != null) {
                    if (line.isEmpty() || line.startsWith("#")) continue;
                    mergeRank.put(line, rank++);
                }
            }
        }

        private void initByteTable() {
            boolean[] keep = new boolean[256];
            for (int b = '!'; b <= '~'; b++) keep[b] = true;
            for (int b = 0xA1; b <= 0xAC; b++) keep[b] = true;
            for (int b = 0xAE; b <= 0xFF; b++) keep[b] = true;
            int extra = 0;
            for (int b = 0; b < 256; b++) {
                if (keep[b]) byteToChar[b] = (char) b;
                else byteToChar[b] = (char) (256 + extra++);
            }
        }

        static String normalizeTurn(String text) {
            if (text == null || text.isEmpty()) return "";
            String norm = Normalizer.normalize(text.toLowerCase(Locale.ROOT), Normalizer.Form.NFKC);
            StringBuilder sb = new StringBuilder(norm.length());
            boolean prevSpace = true;
            for (int i = 0; i < norm.length(); ) {
                int cp = norm.codePointAt(i);
                i += Character.charCount(cp);
                int type = Character.getType(cp);
                boolean punct = (type == Character.CONNECTOR_PUNCTUATION
                        || type == Character.DASH_PUNCTUATION
                        || type == Character.START_PUNCTUATION
                        || type == Character.END_PUNCTUATION
                        || type == Character.INITIAL_QUOTE_PUNCTUATION
                        || type == Character.FINAL_QUOTE_PUNCTUATION
                        || type == Character.OTHER_PUNCTUATION);
                if (punct && cp != '\'' && cp != '-') continue;
                if (Character.isWhitespace(cp)) {
                    if (!prevSpace) {
                        sb.append(' ');
                        prevSpace = true;
                    }
                } else {
                    sb.appendCodePoint(cp);
                    prevSpace = false;
                }
            }
            return sb.toString().trim();
        }

        long[] encodeTurn(String previous, String current) {
            String prev = normalizeTurn(previous);
            String curr = normalizeTurn(current);
            String combined = prev.isEmpty() ? curr : (curr.isEmpty() ? prev : prev + " " + curr);
            if (combined.isEmpty()) return new long[0];
            ArrayList<Long> ids = new ArrayList<>(64);
            ids.add(IM_START_ID);
            encodeChunk("user\n" + combined, ids);
            int total = ids.size();
            int start = Math.max(0, total - MAX_TOKENS);
            long[] out = new long[total - start];
            for (int i = start; i < total; i++) out[i - start] = ids.get(i);
            return out;
        }

        private void encodeChunk(String text, List<Long> out) {
            // Split into whitespace-prefixed words so BPE stays fast and matches GPT-2/Qwen2 pre-tokenization.
            int n = text.length();
            int i = 0;
            while (i < n) {
                int start = i;
                if (text.charAt(i) == ' ' || text.charAt(i) == '\n') i++;
                while (i < n && text.charAt(i) != ' ' && text.charAt(i) != '\n') i++;
                bpeWord(text.substring(start, i), out);
            }
        }

        private void bpeWord(String piece, List<Long> out) {
            byte[] utf8 = piece.getBytes(StandardCharsets.UTF_8);
            if (utf8.length == 0) return;
            ArrayList<String> syms = new ArrayList<>(utf8.length);
            for (byte b : utf8) syms.add(String.valueOf(byteToChar[b & 0xFF]));
            while (syms.size() > 1) {
                int bestRank = Integer.MAX_VALUE;
                int bestIdx = -1;
                for (int i = 0; i + 1 < syms.size(); i++) {
                    Integer r = mergeRank.get(syms.get(i) + " " + syms.get(i + 1));
                    if (r != null && r < bestRank) {
                        bestRank = r;
                        bestIdx = i;
                    }
                }
                if (bestIdx < 0) break;
                String merged = syms.get(bestIdx) + syms.get(bestIdx + 1);
                syms.set(bestIdx, merged);
                syms.remove(bestIdx + 1);
            }
            for (String s : syms) {
                Integer id = vocab.get(s);
                if (id != null) out.add(id.longValue());
            }
        }
    }

    private static byte[] readAllBytes(File file) throws IOException {
        byte[] data = new byte[(int) file.length()];
        try (FileInputStream in = new FileInputStream(file)) {
            int off = 0;
            while (off < data.length) {
                int n = in.read(data, off, data.length - off);
                if (n <= 0) break;
                off += n;
            }
        }
        return data;
    }

    private static float halfToFloat(short h) {
        int bits = h & 0xFFFF;
        int sign = (bits >>> 15) & 1;
        int exp = (bits >>> 10) & 0x1F;
        int mant = bits & 0x3FF;
        if (exp == 0) {
            if (mant == 0) return sign == 0 ? 0f : -0f;
            float val = (float) (mant * Math.pow(2.0, -24.0));
            return sign == 0 ? val : -val;
        }
        if (exp == 31) {
            return mant == 0 ? (sign == 0 ? Float.POSITIVE_INFINITY : Float.NEGATIVE_INFINITY) : Float.NaN;
        }
        int fBits = (sign << 31) | ((exp + 112) << 23) | (mant << 13);
        return Float.intBitsToFloat(fBits);
    }

    private static float readTensorFloatAt(OnnxTensor tensor, int index) {
        TensorInfo info = tensor.getInfo();
        if (info.type == OnnxJavaType.FLOAT16) {
            ShortBuffer sb = tensor.getByteBuffer().order(ByteOrder.nativeOrder()).asShortBuffer();
            if (index < 0 || index >= sb.limit()) return Float.NaN;
            return halfToFloat(sb.get(index));
        }
        FloatBuffer fb = tensor.getFloatBuffer();
        if (fb == null || index < 0 || index >= fb.limit()) return Float.NaN;
        return fb.get(index);
    }

    private static float readTensorLastFloat(OnnxTensor tensor) {
        TensorInfo info = tensor.getInfo();
        if (info.type == OnnxJavaType.FLOAT16) {
            ShortBuffer sb = tensor.getByteBuffer().order(ByteOrder.nativeOrder()).asShortBuffer();
            return sb.limit() > 0 ? halfToFloat(sb.get(sb.limit() - 1)) : Float.NaN;
        }
        FloatBuffer fb = tensor.getFloatBuffer();
        return (fb != null && fb.limit() > 0) ? fb.get(fb.limit() - 1) : Float.NaN;
    }

    private static float livekitThreshold(String language) {
        if (language == null) return 0.01f;
        String base = language.toLowerCase(Locale.ROOT);
        int dash = base.indexOf('-');
        if (dash > 0) base = base.substring(0, dash);
        switch (base) {
            case "zh": return 0.0066f;
            case "ja": return 0.0096f;
            case "ko": return 0.0156f;
            case "es": return 0.0058f;
            case "en": return 0.0110f;
            case "de": return 0.0062f;
            case "fr": return 0.0078f;
            case "it": return 0.0037f;
            case "pt": return 0.0069f;
            case "nl": return 0.0077f;
            case "ru": return 0.0032f;
            default: return 0.0100f;
        }
    }

    static final class Classifier {
        private static final float SAT_THRESHOLD = 0.25f;

        private final Pack pack;
        private final File modelFile;
        private final File aux1;
        private final File aux2;
        private OrtSession.SessionOptions opts;
        private OrtSession session;
        private XlmrUnigramTokenizer xlmrTokenizer;
        private QwenBpeTokenizer qwenTokenizer;
        private volatile boolean retired;
        private volatile boolean failed;
        private volatile boolean ready;
        private final java.util.concurrent.ExecutorService runner =
                java.util.concurrent.Executors.newSingleThreadExecutor(r -> {
                    Thread t = new Thread(r, "iptv-semantic");
                    t.setDaemon(true);
                    return t;
                });

        private Classifier(Pack pack, File modelFile, File aux1, File aux2) {
            this.pack = pack;
            this.modelFile = modelFile;
            this.aux1 = aux1;
            this.aux2 = aux2;
        }

        static Classifier createIfSelected(Context ctx) {
            Pack pack = selected(ctx);
            if (pack == null || !pack.installed(ctx)) return null;
            File model = pack.file(ctx, 0);
            File a1 = pack.files.length > 1 ? pack.file(ctx, 1) : null;
            File a2 = pack.files.length > 2 ? pack.file(ctx, 2) : null;
            Classifier c = new Classifier(pack, model, a1, a2);
            c.warmupAsync();
            return c;
        }

        private void warmupAsync() {
            try {
                runner.execute(() -> {
                    if (!retired) ensureLoaded();
                });
            } catch (Throwable ignored) {}
        }

        private boolean ensureLoaded() {
            if (retired || failed) return false;
            if (session != null) {
                ready = true;
                return true;
            }
            try {
                if (pack == Pack.SAT_1L_SM_ONNX) {
                    xlmrTokenizer = new XlmrUnigramTokenizer(aux1);
                } else {
                    qwenTokenizer = new QwenBpeTokenizer(aux1, aux2);
                }
                OrtEnvironment env = OrtEnvironment.getEnvironment();
                OrtSession.SessionOptions so = new OrtSession.SessionOptions();
                so.setIntraOpNumThreads(2);
                so.setInterOpNumThreads(1);
                so.setOptimizationLevel(OrtSession.SessionOptions.OptLevel.ALL_OPT);
                OrtSession s = env.createSession(modelFile.getAbsolutePath(), so);
                if (retired) {
                    try { s.close(); } catch (Exception ignored) {}
                    try { so.close(); } catch (Exception ignored) {}
                    return false;
                }
                opts = so;
                session = s;
                ready = true;
                return true;
            } catch (Throwable ignored) {
                failed = true;
                return false;
            }
        }

        String classify(String previous, String current) {
            return classify(previous, current, null);
        }

        String classify(String previous, String current, String language) {
            if (retired || !ready || current == null || current.trim().isEmpty()) return null;
            try {
                java.util.concurrent.Future<String> fut = runner.submit(() -> {
                    if (retired || session == null) return null;
                    try {
                        OrtEnvironment env = OrtEnvironment.getEnvironment();
                        if (pack == Pack.SAT_1L_SM_ONNX) {
                            return runSat(env, previous, current);
                        }
                        return runLivekit(env, previous, current, language);
                    } catch (Throwable ignored) {
                        return null;
                    }
                });
                return fut.get(120L, java.util.concurrent.TimeUnit.MILLISECONDS);
            } catch (Throwable ignored) {
                return null;
            }
        }

        private String runSat(OrtEnvironment env, String previous, String current) throws Exception {
            String combined = (previous != null && !previous.trim().isEmpty())
                    ? previous.trim() + " " + current.trim()
                    : current.trim();
            long[] ids = xlmrTokenizer.encode(combined);
            if (ids.length < 3) return null;
            long[] shape = new long[] { 1L, ids.length };
            OnnxTensor idsTensor = OnnxTensor.createTensor(env, new long[][] { ids });
            OnnxTensor maskTensor = createAttentionMask(env, ids.length);
            Map<String, OnnxTensor> inputs = new HashMap<>(2);
            inputs.put("input_ids", idsTensor);
            if (maskTensor != null) inputs.put("attention_mask", maskTensor);
            try (OrtSession.Result res = session.run(inputs)) {
                OnnxValue val = res.get(0);
                if (!(val instanceof OnnxTensor)) return null;
                float logit = readTensorFloatAt((OnnxTensor) val, ids.length - 2);
                if (Float.isNaN(logit)) return null;
                double prob = 1.0 / (1.0 + Math.exp(-logit));
                return prob >= SAT_THRESHOLD ? "complete" : "continue";
            } finally {
                idsTensor.close();
                if (maskTensor != null) maskTensor.close();
            }
        }

        private OnnxTensor createAttentionMask(OrtEnvironment env, int len) throws Exception {
            NodeInfo maskInfo = session.getInputInfo().get("attention_mask");
            if (maskInfo == null || !(maskInfo.getInfo() instanceof TensorInfo)) return null;
            OnnxJavaType type = ((TensorInfo) maskInfo.getInfo()).type;
            long[] shape = new long[] { 1L, len };
            if (type == OnnxJavaType.FLOAT16) {
                ByteBuffer buf = ByteBuffer.allocateDirect(len * 2).order(ByteOrder.nativeOrder());
                for (int i = 0; i < len; i++) buf.putShort((short) 0x3C00);
                buf.rewind();
                return OnnxTensor.createTensor(env, buf, shape, OnnxJavaType.FLOAT16);
            }
            if (type == OnnxJavaType.FLOAT) {
                float[][] mask = new float[1][len];
                Arrays.fill(mask[0], 1.0f);
                return OnnxTensor.createTensor(env, mask);
            }
            long[][] mask = new long[1][len];
            Arrays.fill(mask[0], 1L);
            return OnnxTensor.createTensor(env, mask);
        }

        private String runLivekit(OrtEnvironment env, String previous, String current, String language) throws Exception {
            long[] ids = qwenTokenizer.encodeTurn(previous, current);
            if (ids.length == 0) return null;
            OnnxTensor idsTensor = OnnxTensor.createTensor(env, new long[][] { ids });
            try (OrtSession.Result res = session.run(Collections.singletonMap("input_ids", idsTensor))) {
                OnnxValue val = res.get(0);
                if (!(val instanceof OnnxTensor)) return null;
                float prob = readTensorLastFloat((OnnxTensor) val);
                if (Float.isNaN(prob)) return null;
                return prob >= livekitThreshold(language) ? "complete" : "continue";
            } finally {
                idsTensor.close();
            }
        }

        void retire() {
            retired = true;
            ready = false;
            try {
                runner.execute(() -> {
                    OrtSession s = session;
                    OrtSession.SessionOptions so = opts;
                    session = null;
                    opts = null;
                    xlmrTokenizer = null;
                    qwenTokenizer = null;
                    if (s != null) try { s.close(); } catch (Exception ignored) {}
                    if (so != null) try { so.close(); } catch (Exception ignored) {}
                });
                runner.shutdown();
            } catch (Throwable ignored) {}
        }
    }
}
