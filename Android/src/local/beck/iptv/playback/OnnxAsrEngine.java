package local.beck.iptv;

import ai.onnxruntime.OnnxTensor;
import ai.onnxruntime.OrtEnvironment;
import ai.onnxruntime.OrtSession;
import android.content.Context;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStreamReader;
import java.nio.FloatBuffer;
import java.nio.IntBuffer;
import java.nio.LongBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

final class OnnxAsrEngine {
    private static final int SAMPLE_RATE = 16000;
    private static final int N_FFT = 512;
    private static final int WIN_LEN = 400;
    private static final int HOP_LEN = 160;
    private static final int N_MELS = 128;
    private static final float PREEMPH = 0.97f;
    private static final int MAX_SYMBOLS_PER_STEP = 8;

    private static final float[] HANN = buildHannWindow(WIN_LEN);
    private static final float[][] MEL_FB = buildMelFilterbank(SAMPLE_RATE, N_FFT, N_MELS);

    private static float[] buildHannWindow(int n) {
        float[] w = new float[n];
        for (int i = 0; i < n; i++) {
            w[i] = (float) (0.5 - 0.5 * Math.cos(2.0 * Math.PI * i / (n - 1)));
        }
        return w;
    }

    private static double hzToMel(double hz) {
        double fSp = 200.0 / 3.0;
        double minLogHz = 1000.0;
        double minLogMel = minLogHz / fSp;
        double logStep = Math.log(6.4) / 27.0;
        return hz >= minLogHz
                ? minLogMel + Math.log(Math.max(hz, 1e-10) / minLogHz) / logStep
                : hz / fSp;
    }

    private static double melToHz(double mel) {
        double fSp = 200.0 / 3.0;
        double minLogHz = 1000.0;
        double minLogMel = minLogHz / fSp;
        double logStep = Math.log(6.4) / 27.0;
        return mel >= minLogMel
                ? minLogHz * Math.exp(logStep * (mel - minLogMel))
                : fSp * mel;
    }

    private static float[][] buildMelFilterbank(int sr, int nFft, int nMels) {
        int nFreqs = nFft / 2 + 1;
        float[][] fb = new float[nMels][nFreqs];
        double melMin = hzToMel(0.0);
        double melMax = hzToMel(sr / 2.0);
        double[] melPts = new double[nMels + 2];
        for (int i = 0; i < melPts.length; i++) {
            melPts[i] = melToHz(melMin + (melMax - melMin) * i / (nMels + 1));
        }
        double[] fftFreqs = new double[nFreqs];
        for (int k = 0; k < nFreqs; k++) fftFreqs[k] = (double) k * sr / nFft;
        for (int m = 0; m < nMels; m++) {
            double left = melPts[m];
            double center = melPts[m + 1];
            double right = melPts[m + 2];
            double norm = 2.0 / Math.max(1e-6, right - left);
            for (int k = 0; k < nFreqs; k++) {
                double f = fftFreqs[k];
                if (f >= left && f <= center) {
                    fb[m][k] = (float) ((f - left) / Math.max(1e-6, center - left) * norm);
                } else if (f > center && f <= right) {
                    fb[m][k] = (float) ((right - f) / Math.max(1e-6, right - center) * norm);
                }
            }
        }
        return fb;
    }

    private static void fftRadix2(float[] re, float[] im) {
        int n = re.length;
        for (int i = 1, j = 0; i < n; i++) {
            int bit = n >> 1;
            for (; (j & bit) != 0; bit >>= 1) j ^= bit;
            j ^= bit;
            if (i < j) {
                float tr = re[i]; re[i] = re[j]; re[j] = tr;
                float ti = im[i]; im[i] = im[j]; im[j] = ti;
            }
        }
        for (int len = 2; len <= n; len <<= 1) {
            double ang = -2.0 * Math.PI / len;
            float wlenR = (float) Math.cos(ang);
            float wlenI = (float) Math.sin(ang);
            for (int i = 0; i < n; i += len) {
                float wr = 1f, wi = 0f;
                int half = len >> 1;
                for (int j = 0; j < half; j++) {
                    int u = i + j, v = u + half;
                    float vr = re[v] * wr - im[v] * wi;
                    float vi = re[v] * wi + im[v] * wr;
                    re[v] = re[u] - vr;
                    im[v] = im[u] - vi;
                    re[u] += vr;
                    im[u] += vi;
                    float nextWr = wr * wlenR - wi * wlenI;
                    wi = wr * wlenI + wi * wlenR;
                    wr = nextWr;
                }
            }
        }
    }

    static float[] resampleTo16k(float[] samples, int count, int sourceRate) {
        if (sourceRate == SAMPLE_RATE) {
            return Arrays.copyOf(samples, count);
        }
        double ratio = (double) sourceRate / SAMPLE_RATE;
        int outCount = Math.max(1, (int) (count / ratio));
        float[] out = new float[outCount];
        for (int i = 0; i < outCount; i++) {
            double src = i * ratio;
            int idx = Math.min(count - 1, (int) src);
            int next = Math.min(count - 1, idx + 1);
            float frac = (float) (src - idx);
            out[i] = samples[idx] * (1f - frac) + samples[next] * frac;
        }
        return out;
    }

    // Returns [N_MELS * frames] laid out as [1, N_MELS, frames] for NeMo encoder.
    static float[] extractLogMel128(float[] pcm16k, int[] outFrames) {
        int n = pcm16k.length;
        int pad = N_FFT / 2;
        int frames = Math.max(1, 1 + n / HOP_LEN);
        outFrames[0] = frames;
        float[] pre = new float[n];
        if (n > 0) {
            pre[0] = pcm16k[0];
            for (int i = 1; i < n; i++) pre[i] = pcm16k[i] - PREEMPH * pcm16k[i - 1];
        }
        float[] feat = new float[N_MELS * frames];
        float[] re = new float[N_FFT];
        float[] im = new float[N_FFT];
        float[] power = new float[N_FFT / 2 + 1];
        int winOffset = (N_FFT - WIN_LEN) / 2;
        for (int t = 0; t < frames; t++) {
            Arrays.fill(re, 0f);
            Arrays.fill(im, 0f);
            int center = t * HOP_LEN;
            int start = center - pad;
            for (int i = 0; i < WIN_LEN; i++) {
                int sIdx = start + winOffset + i;
                if (sIdx >= 0 && sIdx < n) {
                    re[winOffset + i] = pre[sIdx] * HANN[i];
                }
            }
            fftRadix2(re, im);
            for (int k = 0; k < power.length; k++) {
                power[k] = re[k] * re[k] + im[k] * im[k];
            }
            for (int m = 0; m < N_MELS; m++) {
                float sum = 0f;
                float[] filter = MEL_FB[m];
                for (int k = 0; k < power.length; k++) {
                    if (filter[k] != 0f) sum += filter[k] * power[k];
                }
                feat[m * frames + t] = (float) Math.log(sum + 5.9604645e-8);
            }
        }
        // Per-feature mean/std normalization (NeMo standard).
        for (int m = 0; m < N_MELS; m++) {
            int row = m * frames;
            double sum = 0.0;
            for (int t = 0; t < frames; t++) sum += feat[row + t];
            double mean = sum / frames;
            double var = 0.0;
            for (int t = 0; t < frames; t++) {
                double d = feat[row + t] - mean;
                var += d * d;
            }
            float invStd = (float) (1.0 / (Math.sqrt(var / Math.max(1, frames - 1)) + 1e-5));
            for (int t = 0; t < frames; t++) {
                feat[row + t] = (feat[row + t] - (float) mean) * invStd;
            }
        }
        return feat;
    }

    static final class ParakeetSession {
        private final OrtEnvironment env;
        private final OrtSession.SessionOptions opts;
        private OrtSession encoder;
        private OrtSession decoder;
        private OrtSession joiner;
        private final String[] vocab;
        private final int blankId;

        ParakeetSession(File modelDir) throws Exception {
            this.env = OrtEnvironment.getEnvironment();
            this.opts = new OrtSession.SessionOptions();
            try {
                int cores = Runtime.getRuntime().availableProcessors();
                this.opts.setIntraOpNumThreads(Math.max(2, Math.min(4, cores)));
                this.opts.setInterOpNumThreads(1);
                this.opts.setOptimizationLevel(OrtSession.SessionOptions.OptLevel.ALL_OPT);
                this.encoder = env.createSession(new File(modelDir, "encoder.int8.onnx").getAbsolutePath(), opts);
                this.decoder = env.createSession(new File(modelDir, "decoder.int8.onnx").getAbsolutePath(), opts);
                this.joiner = env.createSession(new File(modelDir, "joiner.int8.onnx").getAbsolutePath(), opts);
                List<String> tokens = new ArrayList<>(8200);
                int blank = -1;
                try (BufferedReader br = new BufferedReader(new InputStreamReader(
                        new FileInputStream(new File(modelDir, "tokens.txt")), StandardCharsets.UTF_8))) {
                    String line;
                    while ((line = br.readLine()) != null) {
                        int sp = line.lastIndexOf(' ');
                        if (sp <= 0) continue;
                        String sym = line.substring(0, sp);
                        int id = Integer.parseInt(line.substring(sp + 1).trim());
                        while (tokens.size() <= id) tokens.add("");
                        tokens.set(id, sym);
                        if ("<blk>".equals(sym)) blank = id;
                    }
                }
                this.vocab = tokens.toArray(new String[0]);
                this.blankId = blank >= 0 ? blank : (vocab.length - 1);
            } catch (Exception | LinkageError e) {
                close();
                throw e;
            }
        }

        String transcribe(float[] pcm, int count, int rate) throws Exception {
            long deadline = System.nanoTime() + 5_000_000_000L;
            float[] pcm16k = resampleTo16k(pcm, count, rate);
            int[] framesBox = new int[1];
            float[] features = extractLogMel128(pcm16k, framesBox);
            int numFrames = framesBox[0];

            float[] encFlat;
            int encDim = 1024;
            int encLen;
            try (OnnxTensor sigTensor = OnnxTensor.createTensor(env, FloatBuffer.wrap(features),
                         new long[] {1, N_MELS, numFrames});
                 OnnxTensor lenTensor = OnnxTensor.createTensor(env, LongBuffer.wrap(new long[] {numFrames}),
                         new long[] {1})) {
                Map<String, OnnxTensor> encIn = new HashMap<>();
                encIn.put("audio_signal", sigTensor);
                encIn.put("length", lenTensor);
                try (OrtSession.Result encOut = encoder.run(encIn)) {
                    float[][][] out3 = (float[][][]) encOut.get(0).getValue();
                    long[] outLens = (long[]) encOut.get(1).getValue();
                    encDim = out3[0].length;
                    encLen = (int) Math.min(outLens[0], out3[0][0].length);
                    encFlat = new float[encDim * encLen];
                    for (int d = 0; d < encDim; d++) {
                        System.arraycopy(out3[0][d], 0, encFlat, d * encLen, encLen);
                    }
                }
            }

            float[] stateH = new float[2 * 640];
            float[] stateC = new float[2 * 640];
            float[] decOut = runDecoderStep(blankId, stateH, stateC);
            float[] encFrame = new float[encDim];
            StringBuilder sb = new StringBuilder();
            int t = 0;
            while (t < encLen) {
                int emitted = 0;
                while (t < encLen && emitted < MAX_SYMBOLS_PER_STEP) {
                    if (System.nanoTime() >= deadline) throw new java.util.concurrent.TimeoutException();
                    for (int d = 0; d < encDim; d++) encFrame[d] = encFlat[d * encLen + t];
                    float[] logits = runJoinerStep(encFrame, encDim, decOut);
                    int bestTok = argmax(logits, 0, vocab.length);
                    int durCount = logits.length - vocab.length;
                    int durStep = durCount > 0 ? argmax(logits, vocab.length, durCount) : 1;
                    if (bestTok != blankId) {
                        String piece = vocab[bestTok];
                        if (piece != null && !piece.startsWith("<")) {
                            sb.append(piece.replace('\u2581', ' '));
                        }
                        decOut = runDecoderStep(bestTok, stateH, stateC);
                        emitted++;
                        if (durStep > 0) {
                            t += durStep;
                            break;
                        }
                    } else {
                        t += Math.max(1, durStep);
                        break;
                    }
                }
                if (emitted >= MAX_SYMBOLS_PER_STEP) t++;
            }
            return sb.toString().trim();
        }

        private float[] runDecoderStep(int tokenId, float[] stateH, float[] stateC) throws Exception {
            try (OnnxTensor tgt = OnnxTensor.createTensor(env, IntBuffer.wrap(new int[] {tokenId}), new long[] {1, 1});
                 OnnxTensor tgtLen = OnnxTensor.createTensor(env, IntBuffer.wrap(new int[] {1}), new long[] {1});
                 OnnxTensor hIn = OnnxTensor.createTensor(env, FloatBuffer.wrap(stateH), new long[] {2, 1, 640});
                 OnnxTensor cIn = OnnxTensor.createTensor(env, FloatBuffer.wrap(stateC), new long[] {2, 1, 640})) {
                Map<String, OnnxTensor> in = new HashMap<>();
                in.put("targets", tgt);
                in.put("target_length", tgtLen);
                in.put("states.1", hIn);
                in.put("onnx::Slice_3", cIn);
                try (OrtSession.Result out = decoder.run(in)) {
                    float[][][] dec3 = (float[][][]) out.get(0).getValue();
                    float[][][] nextH = (float[][][]) out.get(2).getValue();
                    float[][][] nextC = (float[][][]) out.get(3).getValue();
                    float[] decVec = new float[640];
                    for (int i = 0; i < 640; i++) decVec[i] = dec3[0][i][0];
                    for (int l = 0; l < 2; l++) {
                        System.arraycopy(nextH[l][0], 0, stateH, l * 640, 640);
                        System.arraycopy(nextC[l][0], 0, stateC, l * 640, 640);
                    }
                    return decVec;
                }
            }
        }

        private float[] runJoinerStep(float[] encFrame, int encDim, float[] decVec) throws Exception {
            try (OnnxTensor encT = OnnxTensor.createTensor(env, FloatBuffer.wrap(encFrame), new long[] {1, encDim, 1});
                 OnnxTensor decT = OnnxTensor.createTensor(env, FloatBuffer.wrap(decVec), new long[] {1, 640, 1})) {
                Map<String, OnnxTensor> in = new HashMap<>();
                in.put("encoder_outputs", encT);
                in.put("decoder_outputs", decT);
                try (OrtSession.Result out = joiner.run(in)) {
                    float[][][][] logits4 = (float[][][][]) out.get(0).getValue();
                    return logits4[0][0][0];
                }
            }
        }

        private static int argmax(float[] arr, int offset, int len) {
            int best = 0;
            float bestVal = Float.NEGATIVE_INFINITY;
            for (int i = 0; i < len; i++) {
                float v = arr[offset + i];
                if (v > bestVal) {
                    bestVal = v;
                    best = i;
                }
            }
            return best;
        }

        void close() {
            try { if (encoder != null) encoder.close(); } catch (Exception ignored) {}
            try { if (decoder != null) decoder.close(); } catch (Exception ignored) {}
            try { if (joiner != null) joiner.close(); } catch (Exception ignored) {}
            try { opts.close(); } catch (Exception ignored) {}
        }
    }

    static final class Decoder {
        private final Context context;
        private final OnnxAsrModelStore.Pack pack;
        private final String languageHint;
        private ParakeetSession session;

        Decoder(Context context, OnnxAsrModelStore.Pack pack, String language) {
            this.context = context.getApplicationContext();
            this.pack = pack;
            this.languageHint = language == null ? "auto" : language;
        }

        void close() {
            if (session != null) {
                ParakeetSession s = session;
                session = null;
                if (!SpeechModelWarmup.returnOnnx(pack.id, s)) {
                    s.close();
                }
            }
        }

        void prepare() throws Exception {
            ParakeetSession warm = SpeechModelWarmup.borrowOnnx(pack.id);
            if (warm != null) {
                session = warm;
                return;
            }
            session = new ParakeetSession(pack.dir(context));
        }

        void transcribe(float[] audio, long[] span, RemoteAsrClient.Emitter emitter) {
            long startUs = span[0];
            long endUs = span[1];
            long onsetUs = Math.max(startUs, Math.min(span[4], endUs - 1));
            long pauseMs = span[5];
            String reason = span[8] == 2 ? "window_short_pause" : span[8] == 1 ? "window_limit" : "end_pause";
            long t0 = System.nanoTime();
            try {
                String text = RemoteAsrClient.cleanTranscript(session.transcribe(audio, audio.length, 16000));
                long elapsedUs = (System.nanoTime() - t0) / 1000L;
                long boundedEndUs = Math.max(onsetUs + 20_000L, endUs - Math.min(pauseMs, 480L) * 1_000L);
                String lang = languageHint;
                emitter.emit(text, onsetUs, boundedEndUs, pauseMs, lang, elapsedUs,
                        text.isEmpty() ? "onnx_empty" : reason);
            } catch (Exception e) {
                emitter.emit("", startUs, endUs, pauseMs, languageHint, 0, "onnx_error");
            }
        }
    }
}
