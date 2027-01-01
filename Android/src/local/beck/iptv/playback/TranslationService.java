package local.beck.iptv;

import android.os.SystemClock;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONObject;
import static local.beck.iptv.Core.fields;

// Live and screen translation share provider limits, but not HTTP cancellation.
final class TranslationService implements CaptionTranslation.Provider {
    private static final String TAG = "TVTranslate";
    static final class AuthenticationRejected extends IOException {}
    enum FailureKind { NONE, AUTH, QUOTA, DISCONNECTED }
    private volatile FailureKind lastFailureKind = FailureKind.NONE;
    FailureKind lastFailureKind() { return lastFailureKind; }

    enum Backend {
        FREE("free",0), OFFLINE("offline",1), LIBRE("LibreTranslate",1), DEEPLX("Custom Translate API",1),
        AZURE("Microsoft Azure",2), GOOGLE("Google Cloud",2), ALIYUN("Alibaba Cloud",2),
        BAIDU("Baidu",2), DEEPL("DeepL API Free",2),
        OPENAI("OpenAI",3), GEMINI("Google Gemini",3), CLAUDE("Anthropic Claude",3),
        DEEPSEEK("DeepSeek",3), GROK("xAI Grok",3), MISTRAL("Mistral AI",3),
        GROQ("Groq",3), OPENROUTER("OpenRouter",3), QWEN("Alibaba Qwen",3), ZHIPU("Zhipu GLM",3),
        HUNYUAN("Tencent HY-MT",3), CHAT("Chat Completions",3),
        GENERIC("Generic JSON API",2), LINGDONG("Lingdong Translate",2), SPEECH_MIRROR("Speech model mirror",-1);
        final String title;
        final int group;
        Backend(String title,int group) {
            this.title=title; this.group=group;
        }
        String id(){return name().toLowerCase(java.util.Locale.ROOT);}
        boolean aiCloud() {
            return this == OPENAI || this == GEMINI || this == CLAUDE || this == DEEPSEEK
                    || this == GROK || this == MISTRAL || this == GROQ || this == OPENROUTER
                    || this == QWEN || this == ZHIPU;
        }
        String wire() { return this == LIBRE || this == CHAT || usesProfileRequest() ? "custom" : id(); }
        boolean usesProfileRequest() { return this == GENERIC || this == LINGDONG; }
        boolean meteredCloud() { return group==0 || (group==2 && !usesProfileRequest()); }
        boolean cloud() { return meteredCloud() || aiCloud(); }
        boolean needsModel() { return this == HUNYUAN || this == CHAT; }
        String defaultModel() {
            return switch (this) {
                case OPENAI -> "gpt-4o-mini";
                case GEMINI -> "gemini-2.5-flash-lite";
                case CLAUDE -> "claude-haiku-4-5";
                case DEEPSEEK -> "deepseek-chat";
                case GROK -> "grok-3-mini";
                case MISTRAL -> "mistral-small-latest";
                case GROQ -> "llama-3.3-70b-versatile";
                case OPENROUTER -> "openai/gpt-4o-mini";
                case QWEN -> "qwen-turbo";
                case ZHIPU -> "glm-4-flash";
                case HUNYUAN -> "hy-mt";
                case SPEECH_MIRROR -> "base";
                default -> "";
            };
        }
    }
    final Backend backend;
    final String origin, model;
    private final TranslationVault store;
    private final String vault;
    private final OfflineTranslator offline;
    boolean joinsSpeech() {
        return (offline != null && offline.joinsSpeech()) || backend == Backend.LIBRE;
    }
    private final int requestBudgetMs, maxBodyBytes, correctiveMinMs;
    private static final long LAN_COLD_IDLE_MS = 120_000L;
    private static final int LAN_COLD_BUDGET_MS = 5_000;
    private static final int LAN_COLD_ATTEMPT_CAP_MS = 3_500;
    private final Core core;
    private final String endpoint;
    private final boolean lanEndpoint;
    static final class Request {
        private final AtomicReference<HttpURLConnection> active = new AtomicReference<>();
        void cancel() {
            HttpURLConnection connection = active.getAndSet(null);
            if (connection != null) Core.ASYNC.execute(connection::disconnect);
        }
    }
    private final Request live = new Request();
    private final Request warmupRequest = new Request();
    private final AtomicInteger failures = new AtomicInteger();
    private volatile long resume;
    private volatile long lastSuccessAt;

    TranslationService(Core core, String origin, String model) {
        this(core,origin,model,model.isEmpty()?Backend.LIBRE:Backend.CHAT,null,"");
    }

    static TranslationService configured(TranslationVault store, Backend backend, String target)
            throws org.json.JSONException {
        if ("zh-Hant".equals(target) && (backend == Backend.LIBRE || backend == Backend.ALIYUN))
            throw new IllegalArgumentException("unsupportedTranslationTarget");
        String vault = backend == Backend.OFFLINE ? "{}" : store.read();
        JSONObject profile = new JSONObject(vault).optJSONObject(backend.id());
        String origin = profile == null ? "" : profile.optString("origin");
        String model = profile == null ? "" : profile.optString("model");
        return new TranslationService(store.core, origin, model, backend, store, vault);
    }
    TranslationService(Core core,String origin,String model,Backend backend,TranslationVault store,String vault) {
        this.core=core;
        this.origin=origin;
        this.model=model;
        this.backend=backend;
        this.store=store;
        this.vault=backend.cloud() || backend.usesProfileRequest() ? vault : "";
        if (backend == Backend.OFFLINE && !local.beck.iptv.BuildFlags.LOCAL_AI) {
            throw new IllegalStateException("missingModel");
        }
        offline=backend==Backend.OFFLINE ? new OfflineTranslator(store.context) : null;
        if (backend.cloud() || offline!=null || backend.usesProfileRequest()) {
            if (offline == null) store.call("activate",backend.id(),"vault",vault);
            endpoint="";
            lanEndpoint = false;
            requestBudgetMs = backend.aiCloud() ? 6000 : 3500;
            maxBodyBytes=16384;
            correctiveMinMs=0;
            return;
        }
        if (backend.needsModel()==model.isEmpty()) throw new IllegalStateException("invalidTranslation");
        JSONObject policy = core.request("kind","translation","input",fields("action","service",
                "operation","connect","origin",origin,"model",model,"backend",backend.wire()));
        endpoint = policy.optString("service_url");
        requestBudgetMs = policy.optInt("service_budget_ms");
        maxBodyBytes = policy.optInt("service_max_body_bytes");
        correctiveMinMs = policy.optInt("service_corrective_min_ms");
        if (endpoint.isEmpty() || requestBudgetMs <= 0 || maxBodyBytes <= 0)
            throw new IllegalStateException("invalidTranslation");
        android.net.Uri parsedEndpoint = android.net.Uri.parse(endpoint);
        lanEndpoint = RemoteAsrClient.Config.isLanHost(parsedEndpoint.getHost());
    }

    private volatile boolean retired;
    private final java.util.Set<Request> activeRequests = java.util.Collections.newSetFromMap(
            new java.util.concurrent.ConcurrentHashMap<>());

    boolean isOffline() { return offline != null; }

    boolean isLanEndpoint() { return lanEndpoint; }

    String endpoint() { return endpoint; }

    private boolean isColdLan(long now) {
        if (!lanEndpoint) return false;
        long last = lastSuccessAt;
        return last == 0 || now - last >= LAN_COLD_IDLE_MS;
    }

    void retire() {
        retired = true;
        warmupRequest.cancel();
        cancel();
        if (offline != null) offline.retire();
    }

    void prepareOffline() throws java.io.IOException { if (!retired && offline != null) offline.prepare(); }

    void warmup(String target) {
        if (retired || !lanEndpoint || offline != null) return;
        long startedAt = SystemClock.elapsedRealtime();
        if (!isColdLan(startedAt) || startedAt < resume) return;
        String dst = (target == null || target.isEmpty()) ? "zh-Hans" : target;
        boolean targetEnglish = dst.toLowerCase(java.util.Locale.ROOT).startsWith("en");
        String src = targetEnglish ? "fr" : "en";
        String sample = targetEnglish ? "Bonjour" : "Hello";
        try {
            request(warmupRequest, sample, src, dst, null, startedAt + LAN_COLD_BUDGET_MS, false, true);
            lastSuccessAt = SystemClock.elapsedRealtime();
            AppLogStore.translation(false, "warmup-ok backend=" + backend.id()
                    + " elapsedMS=" + (SystemClock.elapsedRealtime() - startedAt));
        } catch (Exception ignored) {
            if (!retired && !(ignored instanceof InterruptedException)) {
                AppLogStore.translation(false, "warmup-skip backend=" + backend.id()
                        + " elapsedMS=" + (SystemClock.elapsedRealtime() - startedAt)
                        + " error=" + ignored.getClass().getSimpleName());
            }
        }
    }

    @Override public void cancel() {
        if (offline!=null) offline.cancel();
        live.cancel();
        for (Request req : activeRequests) req.cancel();
    }

    private void check(Request owner, HttpURLConnection connection) throws InterruptedException {
        if (retired || Thread.currentThread().isInterrupted() || owner.active.get() != connection)
            throw new InterruptedException();
    }

    @Override public String translate(String text, String source, String target) throws Exception {
        return translate(text, source, target, null);
    }

    @Override public String translate(String text, String source, String target, org.json.JSONArray context) throws Exception {
        if (offline != null) return translate(live, text, source, target, context);
        Request req = new Request();
        activeRequests.add(req);
        try {
            return translate(req, text, source, target, context);
        } finally {
            activeRequests.remove(req);
        }
    }

    String translate(Request owner, String text, String source, String target, org.json.JSONArray context) throws Exception {
        if (retired || Thread.currentThread().isInterrupted()) return null;
        long nowCheck = SystemClock.elapsedRealtime();
        if (nowCheck < resume) {
            Log.w(TAG, "cooldown-skip backend=" + backend.id() + " lang=" + source + "->" + target
                    + " remainMS=" + (resume == Long.MAX_VALUE ? -1L : resume - nowCheck));
            return null;
        }
        if (offline!=null) return offline.translate(core,text,source,target,context);
        boolean coldLan = isColdLan(nowCheck);
        int effectiveBudgetMs = coldLan ? Math.max(requestBudgetMs, LAN_COLD_BUDGET_MS) : requestBudgetMs;
        long deadline = nowCheck + effectiveBudgetMs;
        if (backend.cloud()) {
            try {
                String result = request(owner,text,source,target,context,deadline,false,false);
                lastSuccessAt = SystemClock.elapsedRealtime();
                return result;
            } catch (Exception first) {
                String firstMsg = first.getMessage();
                boolean contentError = first instanceof IllegalStateException
                        && ("translationWrongScript".equals(firstMsg) || "invalidTranslation".equals(firstMsg));
                if (retired || contentError || first instanceof InterruptedException || first instanceof AuthenticationRejected
                        || Thread.currentThread().isInterrupted()
                        || SystemClock.elapsedRealtime() < resume
                        || deadline - SystemClock.elapsedRealtime() < 1500) throw first;
                Log.i(TAG, "transient-retry backend=" + backend.id() + " lang=" + source + "->" + target
                        + " error=" + first.getClass().getSimpleName());
                Thread.sleep(300);
                String result = request(owner,text,source,target,context,deadline,false,false);
                lastSuccessAt = SystemClock.elapsedRealtime();
                return result;
            }
        }
        try {
            String result;
            try {
                result = request(owner, text, source, target, context, deadline, false, coldLan);
            } catch (IllegalStateException failure) {
                if (correctiveMinMs <= 0 || !"translationWrongScript".equals(failure.getMessage())
                        || deadline - SystemClock.elapsedRealtime() < correctiveMinMs) throw failure;
                Log.i(TAG, "corrective-retry backend=" + backend.id() + " lang=" + source + "->" + target);
                result = request(owner, text, source, target, context, deadline, true, false);
            } catch (Exception first) {
                String firstMsg = first.getMessage();
                boolean contentError = first instanceof IllegalStateException
                        && ("translationWrongScript".equals(firstMsg) || "invalidTranslation".equals(firstMsg));
                long minRetryRemain = lanEndpoint ? 1200 : 1500;
                if (retired || contentError || first instanceof InterruptedException || first instanceof AuthenticationRejected
                        || Thread.currentThread().isInterrupted()
                        || SystemClock.elapsedRealtime() < resume
                        || deadline - SystemClock.elapsedRealtime() < minRetryRemain) throw first;
                Log.i(TAG, "transient-retry backend=" + backend.id() + " lang=" + source + "->" + target
                        + " error=" + first.getClass().getSimpleName());
                Thread.sleep(300);
                result = request(owner, text, source, target, context, deadline, false, false);
            }
            failures.set(0);
            lastFailureKind = FailureKind.NONE;
            lastSuccessAt = SystemClock.elapsedRealtime();
            return result;
        } catch (Exception failure) {
            long now = SystemClock.elapsedRealtime();
            if (failure instanceof AuthenticationRejected) {
                lastFailureKind = FailureKind.AUTH;
            }
            String msg = failure.getMessage();
            boolean contentError = failure instanceof IllegalStateException
                    && ("translationWrongScript".equals(msg) || "invalidTranslation".equals(msg));
            if (!contentError && !(failure instanceof InterruptedException) && !Thread.currentThread().isInterrupted()
                    && failures.incrementAndGet() >= 3 && resume <= now) {
                resume = now + 20000;
                if (lastFailureKind == FailureKind.NONE) lastFailureKind = FailureKind.DISCONNECTED;
                Log.w(TAG, "cooldown-enter backend=" + backend.id() + " failures=" + failures
                        + " waitMS=20000 error=" + failure.getClass().getSimpleName());
            }
            throw failure;
        }
    }

    private String request(Request owner, String text, String source, String target, org.json.JSONArray context, long deadline, boolean corrective, boolean coldLan) throws Exception {
        if (retired || Thread.currentThread().isInterrupted()) throw new InterruptedException();
        JSONObject encodeInput = fields("action","service",
                "operation","encode","source",source,"target",target,"model",model,"text",text,
                "backend",backend.wire(),"corrective",corrective);
        if (context != null && context.length() > 0) encodeInput.put("context", context);
        boolean managed = backend.cloud() || backend.usesProfileRequest();
        JSONObject encoded = backend.cloud() ? store.reserve(vault,backend.id(),text,source,target,context)
                : backend.usesProfileRequest() ? store.call("genericRequest",backend.id(),
                        "vault",vault,"text",text,"source",source,"target",target)
                : core.request("kind","translation","input",encodeInput);
        String body = encoded.getString("service_body");
        String url = managed ? encoded.getString("service_url") : endpoint;
        String provider = encoded.optString("service_provider");
        if (managed) {
            android.net.Uri parsed = android.net.Uri.parse(url);
            boolean allowedScheme = "https".equals(parsed.getScheme())
                    || ("http".equals(parsed.getScheme()) && RemoteAsrClient.Config.isLanHost(parsed.getHost()));
            if (!allowedScheme || (backend.cloud() && provider.isEmpty())) throw new IOException();
        }
        boolean reported=false;
        long startedAt = SystemClock.elapsedRealtime();
        long remaining = deadline - startedAt;
        if (remaining <= 0) throw new java.net.SocketTimeoutException("budget-exhausted");
        HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
        owner.active.set(connection);
        try {
            check(owner, connection);
            connection.setInstanceFollowRedirects(false);
            connection.setUseCaches(false);
            connection.setConnectTimeout((int)Math.min(1300, remaining));
            long readCap = lanEndpoint
                    ? (coldLan ? LAN_COLD_ATTEMPT_CAP_MS : remaining)
                    : 2200;
            connection.setReadTimeout((int)Math.min(readCap, remaining));
            connection.setRequestMethod("POST");
            connection.setDoOutput(true);
            connection.setRequestProperty("Content-Type","application/json");
            connection.setRequestProperty("Cache-Control","no-store");
            if (managed) {
                JSONObject headers=encoded.getJSONObject("service_headers");
                java.util.Iterator<String> names=headers.keys();
                while(names.hasNext()) {
                    String header=names.next();
                    connection.setRequestProperty(header,headers.getString(header));
                }
            }
            byte[] request = body.getBytes(StandardCharsets.UTF_8);
            connection.setFixedLengthStreamingMode(request.length);
            try (OutputStream out = connection.getOutputStream()) {
                check(owner, connection);
                out.write(request);
            }
            int status = connection.getResponseCode();
            if (status != 200) {
                check(owner, connection);
                String retryAfter = connection.getHeaderField("Retry-After");
                AppLogStore.translation(true, "http backend=" + backend.id() + " model=" + model
                        + " lang=" + source + "->" + target + " status=" + status
                        + " retryAfter=" + (retryAfter == null ? "-" : retryAfter)
                        + " corrective=" + corrective
                        + " elapsedMS=" + (SystemClock.elapsedRealtime() - startedAt));
                if (status == 429) lastFailureKind = FailureKind.QUOTA;
                if (status == 401 || status == 403) lastFailureKind = FailureKind.AUTH;
                if (backend.cloud()) {
                    reported=true;
                    try {
                        store.call("result",provider,"status",status,"target",target,
                                "retry",retryAfter==null?"":retryAfter);
                    } finally {
                        if (status == 401 || status == 403) throw new AuthenticationRejected();
                    }
                    throw new IOException("http-" + status);
                }
                JSONObject policy = core.request("kind","translation","input",fields("action","service",
                        "operation","responsePolicy","status",status,"backend",backend.wire(),
                        "retry_after",retryAfter));
                long wait = policy.optLong("service_retry_ms");
                boolean blocked = policy.optBoolean("service_blocked");
                if (blocked) { resume = Long.MAX_VALUE; lastFailureKind = FailureKind.QUOTA; }
                else if (wait > 0) { resume = SystemClock.elapsedRealtime() + wait; lastFailureKind = FailureKind.QUOTA; }
                if (blocked || wait > 0) {
                    AppLogStore.translation(true, "policy backend=" + backend.id() + " blocked=" + blocked + " waitMS=" + wait);
                }
                if (status == 401 || status == 403) throw new AuthenticationRejected();
                throw new IOException("http-" + status);
            }
            if (connection.getContentLength() > maxBodyBytes) throw new IOException("body-too-large");
            ByteArrayOutputStream data = new ByteArrayOutputStream();
            try (InputStream in = connection.getInputStream()) {
                byte[] buffer = new byte[2048];
                for (int n; (n = in.read(buffer)) != -1;) {
                    check(owner, connection);
                    if (SystemClock.elapsedRealtime() >= deadline) throw new java.net.SocketTimeoutException("read-deadline");
                    if (data.size() + n > maxBodyBytes) throw new IOException("body-too-large");
                    data.write(buffer,0,n);
                }
            }
            check(owner, connection);
            if (SystemClock.elapsedRealtime() >= deadline) throw new java.net.SocketTimeoutException("read-deadline");
            String json = StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(data.toByteArray())).toString();
            if (backend.cloud()) {
                reported=true;
                return store.call("result",provider,"target",target,"status",status,"body",json).getString("service_text");
            }
            if (backend.usesProfileRequest()) {
                String retryAfter = connection.getHeaderField("Retry-After");
                JSONObject reply = store.call("genericResponse",backend.id(),
                        "vault",vault,"target",target,"body",json,"retry",retryAfter == null ? "" : retryAfter);
                if (reply.optBoolean("service_blocked")) resume = Long.MAX_VALUE;
                else if (reply.optLong("service_retry_ms") > 0)
                    resume = SystemClock.elapsedRealtime() + reply.optLong("service_retry_ms");
                int serviceStatus = reply.optInt("service_status");
                if (serviceStatus == 401 || serviceStatus == 403) throw new AuthenticationRejected();
                if (serviceStatus != 0) throw new IOException("api-" + serviceStatus);
                return reply.getString("service_text");
            }
            return core.request("kind","translation","input",fields("action","service",
                    "operation","decode","model",model,"backend",backend.wire(),
                    "target",target,"body",json)).getString("service_text");
        } catch (Exception failure) {
            check(owner, connection);
            if (!(failure instanceof InterruptedException)) {
                AppLogStore.translation(true, "request-error backend=" + backend.id() + " model=" + model
                        + " lang=" + source + "->" + target + " corrective=" + corrective
                        + " elapsedMS=" + (SystemClock.elapsedRealtime() - startedAt)
                        + " error=" + failure.getClass().getSimpleName()
                        + (failure.getMessage() != null ? ":" + failure.getMessage() : ""));
            }
            if (backend.cloud() && !reported) {
                try {store.call("result",provider,"status",0);} catch (IllegalStateException ignored) {}
            }
            throw failure;
        } finally {
            if (owner.active.compareAndSet(connection, null)) connection.disconnect();
        }
    }
}
