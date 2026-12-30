package local.beck.iptv;

import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.text.InputType;
import android.util.Base64;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;

final class RemoteAsrClient {
    enum Provider {
        LLAMA_LAN("llama_lan", "", "default"),
        OPENAI_WHISPER("openai_whisper", "https://api.openai.com/v1/audio/transcriptions", "whisper-1"),
        DASHSCOPE_QWEN("dashscope_qwen", "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions", "qwen3-asr-flash");

        final String id;
        final String defaultEndpoint;
        final String defaultModel;

        Provider(String id, String defaultEndpoint, String defaultModel) {
            this.id = id;
            this.defaultEndpoint = defaultEndpoint;
            this.defaultModel = defaultModel;
        }

        static Provider fromId(String raw) {
            if (raw != null) {
                for (Provider p : values()) {
                    if (p.id.equals(raw)) return p;
                }
            }
            return LLAMA_LAN;
        }

        Provider next() {
            Provider[] all = values();
            return all[(ordinal() + 1) % all.length];
        }

        String label(Context ctx) {
            return switch (this) {
                case LLAMA_LAN -> ctx.getString(R.string.speech_remote_provider_llama);
                case OPENAI_WHISPER -> ctx.getString(R.string.speech_remote_provider_openai);
                case DASHSCOPE_QWEN -> ctx.getString(R.string.speech_remote_provider_dashscope);
            };
        }
    }

    static final class Config {
        final boolean enabled;
        final Provider provider;
        final String endpoint;
        final String apiKey;
        final String model;

        Config(boolean enabled, Provider provider, String endpoint, String apiKey, String model) {
            this.enabled = enabled;
            this.provider = provider;
            this.endpoint = endpoint == null ? "" : endpoint.trim();
            this.apiKey = apiKey == null ? "" : apiKey.trim();
            this.model = model == null ? "" : model.trim();
        }

        boolean isReady() {
            if (!enabled || endpoint.isEmpty()) return false;
            android.net.Uri uri = android.net.Uri.parse(endpoint);
            if (uri.getHost() == null || uri.getHost().isEmpty() || uri.getUserInfo() != null) return false;
            if (!"https".equals(uri.getScheme()) &&
                    !(provider == Provider.LLAMA_LAN && apiKey.isEmpty() && "http".equals(uri.getScheme()))) return false;
            if (provider != Provider.LLAMA_LAN && apiKey.isEmpty()) return false;
            return true;
        }

        private String slot() {
            return "speech.remote.credential." + provider.id + "." + endpoint;
        }

        static synchronized Config load(Context ctx) {
            SharedPreferences prefs = ctx.getSharedPreferences("appearance", 0);
            Provider provider = Provider.fromId(prefs.getString("speech.remote.provider", Provider.LLAMA_LAN.id));
            String endpoint = prefs.getString("speech.remote.endpoint", "");
            String model = prefs.getString("speech.remote.model", "");
            boolean enabled = prefs.getBoolean("speech.remote.enabled", false);
            String key = prefs.getString("speech.remote.api_key", "");
            Config legacy = new Config(enabled, provider, endpoint, key, model);
            String ref = prefs.getString(legacy.slot(), null);
            if (ref == null) {
                if (!key.isEmpty() && !legacy.save(ctx)) return new Config(false, provider, endpoint, "", model);
                return legacy;
            }
            try {
                JSONObject credential = new SourceVault(ctx).read(ref);
                if (!legacy.slot().equals(credential.getString("slot"))) throw new java.io.IOException();
                return new Config(enabled, provider, endpoint, credential.getString("key"), model);
            } catch (Exception unavailable) {
                return new Config(false, provider, endpoint, "", model);
            }
        }

        boolean save(Context ctx) {
            synchronized (Config.class) {
                SharedPreferences prefs = ctx.getSharedPreferences("appearance", 0);
                SourceVault vault = new SourceVault(ctx);
                String old = prefs.getString(slot(), null);
                try {
                    String ref = apiKey.isEmpty() ? null : vault.insert(
                            new JSONObject().put("slot", slot()).put("key", apiKey));
                    if (!prefs.edit().putString(slot(), ref).remove("speech.remote.api_key")
                            .putBoolean("speech.remote.enabled", enabled)
                            .putString("speech.remote.provider", provider.id)
                            .putString("speech.remote.endpoint", endpoint)
                            .putString("speech.remote.model", model).commit()) return false;
                    if (old != null) vault.remove(old);
                    return true;
                } catch (Exception unavailable) {
                    return false;
                }
            }
        }

        String statusSummary(Context ctx) {
            if (!enabled) return ctx.getString(R.string.disabled);
            return isReady() ? provider.label(ctx) : ctx.getString(R.string.speech_remote_incomplete);
        }
    }

    static void showConfigDialog(LiveActivity host, Runnable onSaved) {
        Config cur = Config.load(host);
        LinearLayout box = new LinearLayout(host);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(20 * host.getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad / 2, pad, pad / 2);

        CheckBox enableBox = new CheckBox(host);
        enableBox.setText(R.string.speech_remote_enabled);
        enableBox.setChecked(cur.enabled);
        box.addView(enableBox);

        final Provider[] selected = {cur.provider};
        Button providerBtn = new Button(host);
        providerBtn.setText(host.getString(R.string.speech_remote_provider) + ": " + selected[0].label(host));
        box.addView(providerBtn);

        EditText endpointInput = new EditText(host);
        endpointInput.setHint(R.string.speech_remote_endpoint);
        endpointInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        endpointInput.setText(cur.endpoint.isEmpty() ? cur.provider.defaultEndpoint : cur.endpoint);
        box.addView(endpointInput);

        EditText keyInput = new EditText(host);
        keyInput.setHint(R.string.speech_remote_api_key);
        keyInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        keyInput.setText(cur.apiKey);
        box.addView(keyInput);
        endpointInput.addTextChangedListener(new android.text.TextWatcher() {
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            public void onTextChanged(CharSequence s, int start, int before, int count) {
                keyInput.setText("");
            }
            public void afterTextChanged(android.text.Editable s) {}
        });

        EditText modelInput = new EditText(host);
        modelInput.setHint(R.string.speech_remote_model);
        modelInput.setInputType(InputType.TYPE_CLASS_TEXT);
        modelInput.setText(cur.model.isEmpty() ? cur.provider.defaultModel : cur.model);
        box.addView(modelInput);

        TextView note = new TextView(host);
        note.setText(R.string.speech_remote_api_note);
        note.setPadding(0, pad / 2, 0, 0);
        box.addView(note);

        providerBtn.setOnClickListener(v -> {
            Provider prev = selected[0];
            Provider next = prev.next();
            keyInput.setText("");
            selected[0] = next;
            providerBtn.setText(host.getString(R.string.speech_remote_provider) + ": " + next.label(host));
            String ep = endpointInput.getText().toString().trim();
            if (ep.isEmpty() || ep.equals(prev.defaultEndpoint)) endpointInput.setText(next.defaultEndpoint);
            String md = modelInput.getText().toString().trim();
            if (md.isEmpty() || md.equals(prev.defaultModel)) modelInput.setText(next.defaultModel);
        });

        AlertDialog dialog = MenuDialogs.builder(host)
                .setTitle(R.string.speech_remote_api)
                .setView(box)
                .setPositiveButton(android.R.string.ok, null)
                .setNegativeButton(android.R.string.cancel, null)
                .show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            Config config = new Config(enableBox.isChecked(), selected[0],
                    endpointInput.getText().toString(), keyInput.getText().toString(),
                    modelInput.getText().toString());
            if (config.enabled && !config.isReady()) {
                note.setText(R.string.speech_remote_incomplete);
                return;
            }
            if (!config.save(host)) {
                note.setText(R.string.tr_save_failed);
                return;
            }
            dialog.dismiss();
            if (onSaved != null) onSaved.run();
        });
    }

    static final class Result {
        final String text;
        final String detectedLanguage;
        final long elapsedUs;

        Result(String text, String detectedLanguage, long elapsedUs) {
            this.text = text;
            this.detectedLanguage = detectedLanguage;
            this.elapsedUs = elapsedUs;
        }
    }

    private final Config config;
    private static final java.util.concurrent.ScheduledExecutorService DEADLINES =
            java.util.concurrent.Executors.newSingleThreadScheduledExecutor();
    private volatile boolean cancelled;
    private volatile HttpURLConnection activeConn;

    RemoteAsrClient(Config config) {
        this.config = config;
    }

    void cancel() {
        cancelled = true;
        HttpURLConnection c = activeConn;
        activeConn = null;
        if (c != null) {
            try { c.disconnect(); } catch (Exception ignored) {}
        }
    }

    static byte[] encodeWav16k(float[] samples, int count, int sourceRate) {
        short[] pcm16;
        if (sourceRate == 16000) {
            pcm16 = new short[count];
            for (int i = 0; i < count; i++) {
                float v = Math.max(-1f, Math.min(1f, samples[i]));
                pcm16[i] = (short) (v * 32767f);
            }
        } else {
            double ratio = (double) sourceRate / 16000.0;
            int outCount = Math.max(1, (int) (count / ratio));
            pcm16 = new short[outCount];
            for (int i = 0; i < outCount; i++) {
                double src = i * ratio;
                int idx = Math.min(count - 1, (int) src);
                int next = Math.min(count - 1, idx + 1);
                float frac = (float) (src - idx);
                float val = samples[idx] * (1f - frac) + samples[next] * frac;
                pcm16[i] = (short) (Math.max(-1f, Math.min(1f, val)) * 32767f);
            }
        }
        int dataBytes = pcm16.length * 2;
        byte[] wav = new byte[44 + dataBytes];
        writeAscii(wav, 0, "RIFF");
        writeLe32(wav, 4, 36 + dataBytes);
        writeAscii(wav, 8, "WAVE");
        writeAscii(wav, 12, "fmt ");
        writeLe32(wav, 16, 16);
        writeLe16(wav, 20, 1);
        writeLe16(wav, 22, 1);
        writeLe32(wav, 24, 16000);
        writeLe32(wav, 28, 32000);
        writeLe16(wav, 32, 2);
        writeLe16(wav, 34, 16);
        writeAscii(wav, 36, "data");
        writeLe32(wav, 40, dataBytes);
        int pos = 44;
        for (short s : pcm16) {
            wav[pos++] = (byte) (s & 0xff);
            wav[pos++] = (byte) ((s >>> 8) & 0xff);
        }
        return wav;
    }

    private static void writeAscii(byte[] dst, int off, String s) {
        for (int i = 0; i < s.length(); i++) dst[off + i] = (byte) s.charAt(i);
    }

    private static void writeLe16(byte[] dst, int off, int v) {
        dst[off] = (byte) (v & 0xff);
        dst[off + 1] = (byte) ((v >>> 8) & 0xff);
    }

    private static void writeLe32(byte[] dst, int off, int v) {
        dst[off] = (byte) (v & 0xff);
        dst[off + 1] = (byte) ((v >>> 8) & 0xff);
        dst[off + 2] = (byte) ((v >>> 16) & 0xff);
        dst[off + 3] = (byte) ((v >>> 24) & 0xff);
    }

    private static String mapAsrLanguage(String name) {
        return switch (name.toLowerCase(Locale.ROOT)) {
            case "chinese", "mandarin", "zh", "zh-hans", "zh-hant" -> "zh";
            case "english", "en" -> "en";
            case "japanese", "ja" -> "ja";
            case "spanish", "es" -> "es";
            case "korean", "ko" -> "ko";
            case "french", "fr" -> "fr";
            case "german", "de" -> "de";
            case "italian", "it" -> "it";
            default -> null;
        };
    }

    static String[] parseAsrTag(String raw, String fallbackLang) {
        String trimmed = raw == null ? "" : raw.trim();
        int idx = trimmed.indexOf("<asr_text>");
        if (idx >= 0) {
            String prefix = trimmed.substring(0, idx)
                    .replace("language", "").replace("Language", "").trim();
            String mapped = mapAsrLanguage(prefix);
            return new String[] {cleanTranscript(trimmed.substring(idx + 10)), mapped != null ? mapped : fallbackLang};
        }
        if (trimmed.length() > 9 && trimmed.regionMatches(true, 0, "language ", 0, 9)) {
            String rest = trimmed.substring(9).trim();
            int sep = 0;
            while (sep < rest.length() && (Character.isLetter(rest.charAt(sep)) || rest.charAt(sep) == '-')) sep++;
            String langToken = rest.substring(0, sep);
            String mapped = mapAsrLanguage(langToken);
            boolean hasTagBoundary = sep == rest.length()
                    || ".:\u3002\uFF1A".indexOf(rest.charAt(sep)) >= 0;
            if (mapped != null || (!langToken.isEmpty() && hasTagBoundary)) {
                int bodyStart = sep;
                while (bodyStart < rest.length()) {
                    char c = rest.charAt(bodyStart);
                    if (c == ' ' || c == '.' || c == ':' || c == ',' || c == '\t' || c == '\n'
                            || c == '\u3002' || c == '\uFF1A') {
                        bodyStart++;
                    } else {
                        break;
                    }
                }
                return new String[] {cleanTranscript(rest.substring(bodyStart)), mapped != null ? mapped : fallbackLang};
            }
        }
        return new String[] {cleanTranscript(trimmed), fallbackLang};
    }

    static String cleanTranscript(String raw) {
        if (raw == null) return "";
        String cleaned = raw.replaceAll("<\\|[^|>]*\\|>", "").trim();
        if (cleaned.isEmpty()) return "";
        if ((cleaned.startsWith("[") && cleaned.endsWith("]"))
                || (cleaned.startsWith("(") && cleaned.endsWith(")"))
                || (cleaned.startsWith("\u266a") && cleaned.endsWith("\u266a"))) {
            return "";
        }
        boolean hasWord = false;
        for (int i = 0; i < cleaned.length(); i++) {
            if (Character.isLetterOrDigit(cleaned.charAt(i))) {
                hasWord = true;
                break;
            }
        }
        return hasWord ? cleaned : "";
    }

    private String resolvedUrl() {
        String raw = config.endpoint;
        if (raw.isEmpty()) return null;
        try {
            URL u = new URL(raw);
            String path = u.getPath();
            if (path == null || path.isEmpty() || "/".equals(path)) {
                String suffix = config.provider == Provider.OPENAI_WHISPER
                        ? "/v1/audio/transcriptions"
                        : "/v1/chat/completions";
                return raw.endsWith("/") ? raw.substring(0, raw.length() - 1) + suffix : raw + suffix;
            }
            return raw;
        } catch (Exception e) {
            return null;
        }
    }

    Result transcribe(float[] samples, int count, int sampleRate, String languageHint) {
        String targetUrl = resolvedUrl();
        if (targetUrl == null) return null;
        byte[] wav = encodeWav16k(samples, count, sampleRate);
        long startNs = System.nanoTime();
        HttpURLConnection conn = null;
        java.util.concurrent.ScheduledFuture<?> timeout = null;
        try {
            conn = (HttpURLConnection) new URL(targetUrl).openConnection();
            activeConn = conn;
            if (cancelled) return null;
            HttpURLConnection current = conn;
            timeout = DEADLINES.schedule(current::disconnect, 5, java.util.concurrent.TimeUnit.SECONDS);
            conn.setInstanceFollowRedirects(false);
            conn.setRequestMethod("POST");
            conn.setConnectTimeout(4500);
            conn.setReadTimeout(5000);
            conn.setDoOutput(true);
            if (!config.apiKey.isEmpty()) {
                conn.setRequestProperty("Authorization", "Bearer " + config.apiKey);
            }
            String effectiveModel = config.model.isEmpty() ? config.provider.defaultModel : config.model;
            if (config.provider == Provider.OPENAI_WHISPER) {
                String boundary = "IPTVAsrBoundary" + System.nanoTime();
                conn.setRequestProperty("Content-Type", "multipart/form-data; boundary=" + boundary);
                ByteArrayOutputStream body = new ByteArrayOutputStream();
                appendPart(body, boundary, "model", effectiveModel);
                appendPart(body, boundary, "response_format", "verbose_json");
                if (languageHint != null && !languageHint.isEmpty() && !"auto".equals(languageHint)) {
                    String code = languageHint.startsWith("zh") ? "zh" : languageHint;
                    appendPart(body, boundary, "language", code);
                }
                body.write(("--" + boundary + "\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n").getBytes(StandardCharsets.UTF_8));
                body.write(wav);
                body.write(("\r\n--" + boundary + "--\r\n").getBytes(StandardCharsets.UTF_8));
                byte[] outBytes = body.toByteArray();
                conn.setFixedLengthStreamingMode(outBytes.length);
                try (OutputStream os = conn.getOutputStream()) { os.write(outBytes); }
            } else {
                conn.setRequestProperty("Content-Type", "application/json");
                String b64 = Base64.encodeToString(wav, Base64.NO_WRAP);
                JSONObject payload = new JSONObject()
                        .put("model", effectiveModel)
                        .put("messages", new JSONArray().put(new JSONObject()
                                .put("role", "user")
                                .put("content", new JSONArray().put(new JSONObject()
                                        .put("type", "input_audio")
                                        .put("input_audio", new JSONObject()
                                                .put("data", b64)
                                                .put("format", "wav"))))))
                        .put("temperature", 0)
                        .put("max_tokens", 128);
                if (config.provider == Provider.LLAMA_LAN && !"auto".equals(languageHint)) {
                    payload.put("language", languageHint);
                }
                byte[] outBytes = payload.toString().getBytes(StandardCharsets.UTF_8);
                conn.setFixedLengthStreamingMode(outBytes.length);
                try (OutputStream os = conn.getOutputStream()) { os.write(outBytes); }
            }
            int code = conn.getResponseCode();
            if (code < 200 || code >= 300) return null;
            ByteArrayOutputStream respBuf = new ByteArrayOutputStream();
            try (InputStream is = conn.getInputStream()) {
                byte[] buf = new byte[4096];
                int n;
                while ((n = is.read(buf)) > 0) {
                    if (respBuf.size() + n > 1_048_576 || cancelled) return null;
                    respBuf.write(buf, 0, n);
                }
            }
            long elapsedUs = (System.nanoTime() - startNs) / 1000L;
            if (elapsedUs > 5_000_000L || cancelled) return null;
            JSONObject json = new JSONObject(respBuf.toString(StandardCharsets.UTF_8.name()));
            String fallbackLang = "auto".equals(languageHint) ? "" : languageHint;
            if (config.provider == Provider.OPENAI_WHISPER) {
                String text = cleanTranscript(json.optString("text", ""));
                String lang = json.optString("language", fallbackLang).toLowerCase(Locale.ROOT);
                return new Result(text, mapAsrLanguage(lang) == null ? fallbackLang : mapAsrLanguage(lang), elapsedUs);
            }
            JSONArray choices = json.optJSONArray("choices");
            if (choices != null && choices.length() > 0) {
                JSONObject msg = choices.optJSONObject(0).optJSONObject("message");
                if (msg != null) {
                    String[] parsed = parseAsrTag(msg.optString("content", ""), fallbackLang);
                    return new Result(parsed[0], parsed[1], elapsedUs);
                }
            }
            return null;
        } catch (Exception e) {
            return null;
        } finally {
            if (timeout != null) timeout.cancel(false);
            if (activeConn == conn) activeConn = null;
            if (conn != null) conn.disconnect();
        }
    }

    private static void appendPart(ByteArrayOutputStream out, String boundary, String name, String value) throws Exception {
        out.write(("--" + boundary + "\r\nContent-Disposition: form-data; name=\"" + name + "\"\r\n\r\n" + value + "\r\n").getBytes(StandardCharsets.UTF_8));
    }

    interface Emitter {
        void emit(String text, long startUs, long endUs, long pauseMs, String detectedLang, long elapsedUs, String reason);
    }

    static final class Decoder {
        private final RemoteAsrClient client;
        private final String languageHint;

        private int consecutiveFailures = 0;
        private long cooldownUntilNs = 0;

        Decoder(Config config, String language) {
            this.client = new RemoteAsrClient(config);
            this.languageHint = language == null ? "auto" : language;
        }

        void cancel() {
            client.cancel();
        }

        void transcribe(float[] audio, long[] span, RemoteAsrClient.Emitter emitter) {
            long startUs = span[0];
            long endUs = span[1];
            long onsetUs = Math.max(startUs, Math.min(span[4], endUs - 1));
            long pauseMs = span[5];
            String reason = span[8] == 2 ? "window_short_pause" : span[8] == 1 ? "window_limit" : "end_pause";
            if (System.nanoTime() < cooldownUntilNs) return;
            Result res = client.transcribe(audio, audio.length, 16000, languageHint);
            if (res == null) {
                consecutiveFailures++;
                if (consecutiveFailures >= 5) {
                    cooldownUntilNs = System.nanoTime() + 10_000_000_000L;
                }
                emitter.emit("", startUs, endUs, pauseMs, languageHint, 0, "remote_error");
                return;
            }
            consecutiveFailures = 0;
            String cleaned = cleanTranscript(res.text);
            boolean usable = !cleaned.isEmpty();
            long boundedEndUs = Math.max(onsetUs + 20_000L, endUs - Math.min(pauseMs, 480L) * 1_000L);
            String lang = res.detectedLanguage.isEmpty()
                    ? languageHint
                    : res.detectedLanguage;
            emitter.emit(usable ? cleaned : "", onsetUs, boundedEndUs, pauseMs, lang, res.elapsedUs,
                    usable ? reason : "remote_empty");
        }
    }
}
