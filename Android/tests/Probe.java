package local.beck.iptv;

import android.app.Activity;
import android.os.Bundle;
import java.io.*;
import java.nio.file.Files;
import java.nio.charset.StandardCharsets;
import org.json.*;

// Compiled only into the dedicated simulator probe APK.
public final class Probe extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (getIntent().getBooleanExtra("translationFaults",false)) {
            new Thread(() -> {
                try (Core core = new Core(":memory:")) {
                    String[] cases = {"401","403","456","429","503","500","redirect","oversize","timeout","ready"};
                    int[] attempts = {2,2,2,2,2,4,1,1,1,1};
                    for (int i = 0; i < cases.length; i++) {
                        TranslationService service = new TranslationService(core,"http://127.0.0.1:18775","");
                        for (int j = 0; j < attempts[i]; j++) {
                            String value = null;
                            try { value = service.translate(cases[i],"en","zh-Hans"); }
                            catch (Exception unavailable) { /* expected for failing services */ }
                            require("ready".equals(cases[i]) ? "就绪".equals(value) : value == null);
                        }
                    }
                    android.util.Log.i("IPTVCaptionProbe","PASS faults phase=1");
                } catch (Throwable error) { android.util.Log.e("IPTVCaptionProbe","FAIL faults phase=1"); }
                runOnUiThread(this::finish);
            }).start();
            return;
        }
        if (getIntent().getBooleanExtra("tveCaptionFixture", false) || getIntent().getBooleanExtra("speechFixture", false)) {
            verifyEngineCaptions();
            return;
        }
        if (getIntent().getBooleanExtra("captionFixture", false)) {
            verifyCaptions();
            return;
        }
        new Thread(() -> {
            try {
                if (getIntent().getBooleanExtra("capacityFixture", false)) {
                    File result = new File(getFilesDir(), "capacity.txt");
                    Files.deleteIfExists(result.toPath());
                    String report = CapacityProbe.measure(new File(getFilesDir(), "capacity").toPath(), getCacheDir().toPath());
                    Files.write(result.toPath(), report.getBytes(StandardCharsets.UTF_8));
                } else if (getIntent().getBooleanExtra("engineFixture", false)) {
                    try (Core core = new Core(new File(getFilesDir(), "catalog.sqlite").getPath())) {
                        String text = LiveSources.rules("http://127.0.0.1:18768/list.m3u");
                        require(core.request("kind", "import", "slot", 1, "namespace", "test",
                                "name", "Local", "text", text).getJSONArray("channels").length() == 2);
                        Files.write(new File(getFilesDir(), "fixture-ok").toPath(), new byte[] {1});
                    }
                } else if (getIntent().getBooleanExtra("fanoutFixture", false)) {
                    verifyFanout();
                } else if (getIntent().getBooleanExtra("menuFixture", false)) {
                    verifyDirectory();
                } else if (getIntent().getBooleanExtra("sourceFixture", false)) {
                    verifySources();
                } else if (getIntent().getBooleanExtra("hintFixture", false) ||
                        getIntent().getBooleanExtra("localFixture", false) ||
                        getIntent().getBooleanExtra("discoveryFixture", false) ||
                        getIntent().getBooleanExtra("guideFixture", false)) {
                    try (Core core = new Core(new File(getFilesDir(), "catalog.sqlite").getPath())) {
                        String base = "http://127.0.0.1:18767/";
                        LiveSources sources = new LiveSources(core, new SourceVault(this));
                        sources.save(1, "M3U 1", "fixture", "once", Core.fields("url", base + "primary.m3u"));
                        sources.save(2, "M3U 2", "fixture", "once", Core.fields("url", base + "backup.m3u"));
                        if (getIntent().getBooleanExtra("directoryFixture", false)) {
                            JSONArray rules = new JSONArray();
                            for (String id : new String[]{"A","B","C","D"}) {
                                rules.put(Core.fields("field","channelId","equals",id,"target",Core.fields(
                                        "key",id,"name","Path " + id,"group","Test",
                                        "provider",id.equals("C") ? "News" : "League",
                                        "region",id.equals("B") ? "West" : "East","nonRegular",id.equals("D"))));
                            }
                            String text = Core.fields("version",1,"id","menu","name","Menu","rules",rules).toString();
                            long token = core.request("kind","previewRules","text",text).getJSONObject("preview").getLong("token");
                            core.request("kind","installRules","token",token);
                        }
                        if (getIntent().getBooleanExtra("displayFixture", false)) {
                            JSONArray rules = new JSONArray();
                            rules.put(Core.fields("field","channelId","equals","A","target",Core.fields(
                                    "key","a","name","Sports","group","Test","localizedNames",Core.fields("zh-Hans","体育台"))));
                            rules.put(Core.fields("field","channelId","equals","B","target",Core.fields(
                                    "key","b","name","Restricted","group","Test","adult",true)));
                            String text = Core.fields("version",1,"id","display","name","Display","rules",rules).toString();
                            long token = core.request("kind","previewRules","text",text).getJSONObject("preview").getLong("token");
                            core.request("kind","installRules","token",token);
                        }
                        Guides guides = new Guides(core, getCacheDir(), new SourceVault(this));
                        if (getIntent().getBooleanExtra("hintFixture", false)) {
                            JSONArray slots = core.request("kind", "snapshot").getJSONArray("sources");
                            JSONArray hints = sources.guideCandidates(slots);
                            require(hints.length() == 1 && guides.report().getJSONArray("feeds").length() == 0);
                            require(hints.getJSONObject(0).getString("address").equals(base + "guide.xml.gz"));
                            require("fixture".equals(hints.getJSONObject(0).getString("namespace")));
                            String storage = new String(Files.readAllBytes(new File(getApplicationInfo().dataDir,
                                    "shared_prefs/iptv.live.sources.xml").toPath()), StandardCharsets.UTF_8);
                            require(!storage.contains("127.0.0.1") && !storage.contains("guide.xml.gz"));
                        } else if (getIntent().getBooleanExtra("guideFixture", false)) verifyGuide(core, guides, base);
                        else if (getIntent().getBooleanExtra("discoveryFixture", false)) {
                            guides.save(guides.report(), 1, "Local", "fixture", base + "extended", true, () -> true);
                            require(guides.report().getInt("live") == 4);
                            long preview = core.request("kind", "previewProgrammePack", "text", LiveSources.rules(base + "rules"))
                                    .getJSONObject("programme_preview").getLong("token");
                            core.request("kind", "installProgrammePack", "token", preview);
                            String id = core.request("kind", "snapshot").getJSONArray("channels").getJSONObject(0).getString("id");
                            long version = guides.report().getLong("version");
                            guides.manage(guides.report(), 1, Core.fields("operation", "rename", "name", "Guide"));
                            boolean rejected = false;
                            try {
                                core.request("kind", "bindGuide", "id", id, "feed", 1, "station", "C", "expected", version);
                            } catch (IllegalStateException error) { rejected = "staleGuideSource".equals(error.getMessage()); }
                            require(rejected && core.request("kind", "guideBinding", "id", id)
                                    .getJSONObject("guide_binding").getString("kind").equals("automatic"));
                        }
                        else guides.save(guides.report(), 1, "XMLTV", "fixture", base + "guide.xml.gz", true, () -> true);
                        Files.write(new File(getFilesDir(), "fixture-ok").toPath(), new byte[] {1});
                    }
                } else {
                    File root = Files.createTempDirectory(getCacheDir().toPath(), "replay").toFile();
                    try (Core core = new Core(new File(root, "catalog.sqlite").getPath())) {
                        JSONArray steps = new JSONArray(new String(Files.readAllBytes(
                                new File(getFilesDir(), "decisions.json").toPath()), StandardCharsets.UTF_8));
                        JSONArray results = new JSONArray();
                        for (int i = 0; i < steps.length(); i++) {
                            JSONObject row = steps.getJSONObject(i);
                            boolean guide = row.has("xml");
                            if (guide) {
                                File file = new File(root, "input.xml");
                                Files.write(file.toPath(), row.remove("xml").toString().getBytes(StandardCharsets.UTF_8));
                                row.put("file", file.getAbsolutePath());
                            }
                            results.put(guide ? core.importGuide(row, () -> true) : core.send(row));
                        }
                        Files.write(new File(getFilesDir(), "reply.json").toPath(),
                                results.toString().getBytes(StandardCharsets.UTF_8));
                    } finally {
                        File[] files = root.listFiles();
                        if (files != null) for (File child : files) child.delete();
                        root.delete();
                    }
                }
            } catch (Exception e) {
                android.util.Log.e("IPTVProbe", "Fixture failed", e);
            } finally { runOnUiThread(this::finish); }
        }).start();
    }

    // Only available in the isolated probe APK, for the loopback fixtures below.
    private boolean realTranslation() { return getIntent().getBooleanExtra("realTranslation",false); }
    private boolean chatTranslation() { return getIntent().getBooleanExtra("chatTranslation",false); }

    private boolean testTranslation(SourceCaptions captions) {
        if (realTranslation()) {
            captions.translation.authorize(chatTranslation() ? "http://127.0.0.1:18774" : "http://127.0.0.1:18773",
                    chatTranslation() ? "qwen" : "", "zh-Hans", CaptionTranslation.Layout.translatedOnly);
            return true;
        }
        if (!getIntent().getBooleanExtra("translationFixture",false)) return false;
        boolean slow = getIntent().getBooleanExtra("lateTranslation", false);
        java.util.concurrent.atomic.AtomicInteger calls = new java.util.concurrent.atomic.AtomicInteger();
        captions.translation.configure("zh-Hans",
                (text, source, target) -> {
                    if (slow && calls.incrementAndGet() == 1) {
                        // Simulate an adapter whose first completion cannot be cancelled.
                        android.os.SystemClock.sleep(2200);
                        android.util.Log.i("IPTVCaptionProbe", "late provider returned");
                        return "上一句还没结束。";
                    }
                    Thread.sleep(135);
                    if (!source.startsWith("en") || !target.equals("zh-Hans")) return null;
                    if (text.trim().equals("Not over yet.")) return "比赛还没结束。";
                    if (text.trim().equals("One more minute.")) return "还有一分钟。";
                    if (text.toLowerCase(java.util.Locale.US).contains("news")) return "早上好，欢迎收看早间新闻。";
                    return null;
                });
        return true;
    }

    private void verifyEngineCaptions() {
        android.widget.FrameLayout stage = new android.widget.FrameLayout(this);
        setContentView(stage);
        Core core = new Core(":memory:");
        SourceCaptions captions = new SourceCaptions(core, stage);
        boolean translating = testTranslation(captions);
        captions.setFeatureEnabled(true, false);
        captions.setFeatureEnabled(translating, true);
        if (translating) captions.translation.setLayout(CaptionTranslation.Layout.bilingual);
        CaptionStyle style = captions.style;
        style.reset();
        android.widget.TextView sample = new android.widget.TextView(this);
        style.apply(sample,720);
        float baseSize = sample.getTextSize();
        boolean transparent = ((android.graphics.drawable.ColorDrawable) sample.getBackground()).getColor() == 0;
        for (int i=0; i<style.count(); i++) style.next(i);
        new CaptionStyle(this).apply(sample,720);
        boolean changed = sample.getTextSize() > baseSize && sample.getLetterSpacing() > 0
                && sample.getLineSpacingExtra() > 0 && sample.getCurrentTextColor() == 0xff000000
                && sample.getTypeface().equals(android.graphics.Typeface.SERIF)
                && ((android.graphics.drawable.ColorDrawable) sample.getBackground()).getColor() == 0x1affffff;
        style.next(5);
        style.apply(sample,720);
        changed &= sample.getCurrentTextColor() == 0xff000000
                && ((android.graphics.drawable.ColorDrawable) sample.getBackground()).getColor() == 0x1a000000;
        style.reset();
        if (!transparent || !changed || style.value(6) != 100) {
            android.util.Log.e("IPTVCaptionProbe","FAIL style");
            core.closeAsync();
            finish();
            return;
        }
        android.util.Log.i("IPTVCaptionProbe","PASS style");
        String base = "http://127.0.0.1:18769/master.m3u8";
        boolean measure = getIntent().getBooleanExtra("measureSync", false);
        boolean recoverSpeech = getIntent().getBooleanExtra("speechRecovery", false);
        boolean baseline = getIntent().getBooleanExtra("baseline", false);
        boolean speech = getIntent().getBooleanExtra("speechFixture", false);
        int prerollMs = getIntent().getIntExtra("speechPrerollMs", 0);
        boolean translationPathOnly = getIntent().getBooleanExtra("translationPathOnly", false);
        // Only the isolated loopback fixture can install a synthetic slow tap.
        String trial = getIntent().getStringExtra("audioTrial");
        int stopAfter = getIntent().getIntExtra("stopAfter", 0);
        int stallMs = Math.min(3000, Math.max(0, getIntent().getIntExtra("stallMs", 0)));
        String language = getIntent().getStringExtra("speechLanguage");
        class Check implements Runnable {
            EngineSession session;
            int phase, ticks;
            long start, firstSession, attempt;
            boolean recovered;
            volatile boolean injected;
            boolean sawText;
            int originalY = -1;
            long initialGeneration;
            long halfwayVideo = -1, halfwayAudio = -1;
            volatile long lastTapUs = -1;
            volatile int tapped;
            String lastSpeechText = "";

            int presented, cleared, lastRows;
            long speechShown = -1, speechCleared = -1;
            boolean badTiming;
            final android.view.ViewTreeObserver.OnPreDrawListener observer = () -> {
                if (session == null || stage.getChildCount() == 0) return true;
                int count = 0;
                if (stage.getChildCount() > 1) {
                    android.widget.LinearLayout lines = (android.widget.LinearLayout) stage.getChildAt(1);
                    for (int i=0; i<lines.getChildCount(); i++) {
                        if (!((android.widget.TextView)lines.getChildAt(i)).getText().toString().trim().isEmpty()) count++;
                    }
                }
                if (count == lastRows) return true;
                lastRows = count;
                long pos = session.player().currentRenderClock().getRenderTimeUs();
                android.util.Log.i("IPTVCaptionProbe","preDraw rows=" + count + " ptsUs=" + pos);
                if (speech && count == 2 && speechShown < 0) speechShown = pos;
                if (speech && count == 0 && speechShown >= 0) speechCleared = pos;
                if (!speech && count == 2) {
                    long delta = pos - (1000000L + 3000000L * presented++);
                    badTiming |= delta < 0 || delta > 400000L;
                } else if (!speech && count == 0) {
                    long delta = pos - (2000000L + 3000000L * cleared++);
                    badTiming |= delta < 0 || delta >= 100000L;
                }
                return true;
            };

            void startTrial() {
                initialGeneration = session.player().getSessionGeneration();
                android.util.Log.i("IPTVAudioProbe", "begin mode=" + trial + " generation=" + initialGeneration
                        + " session=" + firstSession + " stallMs=" + stallMs);
                if ("asr".equals(trial)) captions.recognize("en");
                else if ("tap".equals(trial)) {
                    session.player().setOnAudioPcmFrame(frame -> {
                        lastTapUs = frame.getRenderPtsUs();
                        tapped++;
                        if (stallMs > 0 && !injected && lastTapUs >= 2_000_000L) {
                            injected = true;
                            android.util.Log.i("IPTVAudioProbe", "inject ptsUs=" + lastTapUs + " ms=" + stallMs);
                            android.os.SystemClock.sleep(stallMs);
                        }
                        return kotlin.Unit.INSTANCE;
                    });
                }
            }

            void failover() {
                JSONObject release = core.request("kind","media","attempt",attempt,
                        "event","failure","now",5000).optJSONObject("command");
                if (release == null || !"release".equals(release.optString("kind"))) {
                    end("FAIL release");
                    return;
                }
                captions.detach(true);
                if (stage.getChildCount() != 1 || session.player().getOnAudioPcmFrame() != null) {
                    end("FAIL stale");
                    return;
                }
                session.stop(() -> {
                    JSONObject command = core.request("kind","media","attempt",attempt,
                            "event","released","now",5050).optJSONObject("command");
                    if (command == null || !"start".equals(command.optString("kind")) ||
                            !command.optBoolean("continuing") || command.optLong("attempt") == attempt) {
                        end("FAIL fallback");
                        return;
                    }
                    // The probe does not own a system surface. Drive its same-line
                    // failure through Rust, then play the backup on a real TVE session.
                    if (!"system".equals(command.optString("engine"))) { end("FAIL system"); return; }
                    long fallback = command.optLong("attempt");
                    captions.resumeSpeech();
                    if (!captions.speechLanguage().isEmpty()) { end("FAIL dormant"); return; }
                    core.request("kind","media","attempt",fallback,"event","failure","now",5100);
                    captions.detach(true);
                    command = core.request("kind","media","attempt",fallback,
                            "event","released","now",5150).optJSONObject("command");
                    if (command == null || !"tvEngine".equals(command.optString("engine"))
                            || !command.optBoolean("continuing")
                            || !command.optString("address").contains("backup.m3u8")) {
                        end("FAIL backup");
                        return;
                    }
                    recovered = true;
                    phase = ticks = 0;
                    attempt = command.optLong("attempt");
                    session = new EngineSession(0L, stage, () -> {}, failureCode -> end("FAIL player"), () -> {}, () -> {}, notice -> {});
                    captions.attach(session.player(), attempt, "");
                    session.attach(stage);
                    session.player().setAudioPrerollMs(prerollMs);
                    session.play(command.optString("address"), "");
                    captions.resumeSpeech();
                    stage.post(this);
                });
            }
            boolean done;
            void end(String reason) {
                if (done) return;
                done = true;
                if (measure && stage.getViewTreeObserver().isAlive())
                    stage.getViewTreeObserver().removeOnPreDrawListener(observer);
                if ("tap".equals(trial)) session.player().setOnAudioPcmFrame(null);
                captions.detach();
                session.stop(() -> {
                    if (stopAfter > 0) android.util.Log.i("IPTVAudioProbe", "stop completed");
                    core.closeAsync();
                    finish();
                });
                android.util.Log.i("IPTVCaptionProbe", reason + " TVE phase=" + phase);
            }
            public void run() {
                if (done) return;
                if (measure && ticks == 0) stage.getViewTreeObserver().addOnPreDrawListener(observer);
                if (++ticks > (prerollMs > 0 ? 600 : 360)) { end("FAIL timeout"); return; }
                if (speech) {
                    boolean playing = session.player().getState() == tve.engine.android.TVEnginePlayer.State.PLAYING;
                    if (phase == 0 && prerollMs > 0 && !recovered && captions.speechLanguage().isEmpty()
                            && session.player().currentRenderClock().getSourceRevision() != 0)
                        captions.recognize(language == null ? "en" : language);
                    if (phase == 0 && playing) {
                        firstSession = session.player().currentRenderClock().getSessionId();
                        if (trial != null) startTrial();
                        else if (recovered) captions.resumeSpeech();
                        else if (!baseline && captions.speechLanguage().isEmpty())
                            captions.recognize(language == null ? "en" : language);
                        phase++;
                        start = android.os.SystemClock.elapsedRealtime();
                    } else if (phase == 1 && session.player().currentRenderClock().getSessionId() != firstSession) {
                        android.util.Log.i("IPTVAudioProbe", "change generation=" + session.player().getSessionGeneration()
                                + " session=" + session.player().currentRenderClock().getSessionId()
                                + " previous=" + firstSession + " state=" + session.player().getState());
                        end("FAIL renderer restart");
                        return;
                    } else if (phase == 1 && trial != null) {
                        if (stopAfter > 0 && android.os.SystemClock.elapsedRealtime() - start >= stopAfter) {
                            end("STOP requested");
                            return;
                        }
                        long position = session.player().currentRenderClock().getRenderTimeUs();
                        sawText |= stage.getChildCount() > 1;
                        var stats = session.player().getPlaybackStats();
                        if (halfwayVideo < 0 && position >= 5_000_000L) {
                            halfwayVideo = stats.getVideoFrames();
                            halfwayAudio = stats.getAudioSamples();
                        }
                        // This fixture uses 48 kHz AAC-LC with 1024 frames per access unit.
                        // A clock extrapolating through starvation cannot prove delivery.
                        boolean delivered = stats.getAudioSamples() * 1024L >= 10L * 48_000L;
                        if (playing && position >= 10_000_000L && delivered) {
                            android.util.Log.i("IPTVAudioProbe", "finish clock=" + position + " tapCount=" + tapped
                                    + " elapsedMs=" + (android.os.SystemClock.elapsedRealtime() - start)
                                    + " video=" + stats.getVideoFrames() + " audio=" + stats.getAudioSamples()
                                    + " late=" + stats.getLateVideoFrames() + " moving=" + stats.getAudioProgressing()
                                    + " lastTapUs=" + lastTapUs + " " + captions.speechMetrics());
                            boolean ok = initialGeneration == session.player().getSessionGeneration()
                                    && halfwayVideo > 0 && stats.getVideoFrames() > halfwayVideo
                                    && halfwayAudio > 0 && stats.getAudioSamples() > halfwayAudio
                                    && ("off".equals(trial) || ("asr".equals(trial) && sawText && "en".equals(captions.speechLanguage()))
                                    || ("tap".equals(trial) && tapped > 0 && (stallMs == 0 || injected)));
                            end(ok ? "PASS" : "FAIL trial");
                            return;
                        }
                    } else if (phase == 1 && baseline && playing &&
                               session.player().currentRenderClock().getRenderTimeUs() >= 10_000_000) {
                        end("PASS");
                        return;
                    } else if (phase == 3 && speechCleared >= 0) {
                        long read = speechCleared - speechShown;
                        android.util.Log.i("IPTVCaptionProbe","readUs=" + read);
                        if (read < 600000L || !playing) { end("FAIL speech reading"); return; }
                        captions.choose(null);
                        phase = 2;
                        stage.postDelayed(this, 600);
                        return;
                    } else if (phase == 1 && stage.getChildCount() > 1) {
                        android.widget.LinearLayout lines = (android.widget.LinearLayout) stage.getChildAt(1);
                        StringBuilder text = new StringBuilder();
                        for (int i = 0; i < lines.getChildCount(); i++)
                            text.append(((android.widget.TextView) lines.getChildAt(i)).getText());
                        String line = text.toString().toLowerCase(java.util.Locale.US);
                        if (prerollMs > 0 && !line.trim().isEmpty() && !line.equals(lastSpeechText)) {
                            lastSpeechText = line;
                            android.util.Log.i("IPTVCaptionProbe", "timed cue fromStartUs="
                                    + captions.speechOffset() + " text=" + line);
                        }
                        boolean match;
                        switch (language == null ? "en" : language) {
                            case "zh-Hans": match = line.contains("新闻"); break;
                            case "zh-Hant": match = line.contains("新聞"); break;
                            case "ja": match = line.contains("ニュース"); break;
                            case "es": match = line.contains("noticias"); break;
                            default: match = line.contains("morning") && line.contains("news");
                        }
                        if (translating) match &= line.contains(realTranslation() ? "新闻" : "早间新闻");
                        if (match) {
                            if (captions.speechOffset() < 0) { end("FAIL early"); return; }
                            android.util.Log.i("IPTVCaptionProbe", "PASS speech words elapsedMs="
                                    + (android.os.SystemClock.elapsedRealtime() - start)
                                    + " renderLagUs=" + captions.speechLag() + " fromStartUs=" + captions.speechOffset()
                                    + " observedUs="
                                    + session.player().currentRenderClock().getRenderTimeUs() + " recovered=" + recovered);
                            if (recoverSpeech && !recovered) { failover(); return; }
                            if (measure) {
                                phase = 3;
                                stage.postDelayed(this, 50);
                                return;
                            }
                            captions.choose(null);
                            phase++;
                            stage.postDelayed(this, 600);
                            return;
                        }
                    } else if (phase == 2) {
                        end(playing && stage.getChildCount() == 1 && captions.speechLanguage().isEmpty()
                                && session.player().getOnAudioPcmFrame() == null ? "PASS" : "FAIL cleanup");
                        return;
                    }
                    if (phase == 1 && ticks % 25 == 0) {
                        android.util.Log.i("IPTVCaptionProbe", captions.speechMetrics() + " clock="
                                + session.player().currentRenderClock().getRenderTimeUs());
                    }
                    if (captions.speechFailed()) { end("FAIL speech"); return; }
                    stage.postDelayed(this, 50);
                    return;
                }
                if (phase == 0 && session.player().getState() == tve.engine.android.TVEnginePlayer.State.PLAYING) {
                    for (SourceCaptions.Track t : captions.tracks()) {
                        if (t.label(java.util.Locale.US).equals(translating ? "English" : "Chinese + English")) {
                            if (!captions.choose(t)) { end("FAIL select"); return; }
                            phase++;
                            break;
                        }
                    }
                    if (phase == 0) { end("FAIL tracks"); return; }
                }
                if (measure && phase == 1) {
                    var stats = session.player().getPlaybackStats();
                    long pos = session.player().currentRenderClock().getRenderTimeUs();
                    if (pos >= 8250000L) {
                        android.util.Log.i("IPTVCaptionProbe","video=" + stats.getVideoFrames() + " audio=" + stats.getAudioSamples());
                        end(!badTiming && presented == 3 && cleared == 3 &&
                                stats.getVideoFrames() > halfwayVideo && halfwayVideo > 0 &&
                                stats.getAudioSamples() > halfwayAudio && halfwayAudio > 0 ? "PASS" : "FAIL sync");
                        return;
                    }
                    if (pos >= 4000000L && halfwayVideo < 0) {
                        halfwayVideo = stats.getVideoFrames();
                        halfwayAudio = stats.getAudioSamples();
                    }
                    stage.postDelayed(this, 50);
                    return;
                }
                if (stage.getChildCount() > 1) {
                    android.widget.LinearLayout lines = (android.widget.LinearLayout) stage.getChildAt(1);
                    String first = ((android.widget.TextView) lines.getChildAt(0)).getText().toString();
                    if (translating) {
                        String second = lines.getChildCount() == 2 ?
                                ((android.widget.TextView) lines.getChildAt(1)).getText().toString() : "";
                        if (first.contains("上一句") || second.contains("上一句")) {
                            end("FAIL stale translation");
                            return;
                        }
                        if (phase == 1 && first.contains("Not over") && lines.getChildAt(0).isLaidOut()) {
                            int[] location = new int[2];
                            lines.getChildAt(0).getLocationOnScreen(location);
                            if (second.trim().isEmpty()) originalY = location[1];
                            if (translationPathOnly ? second.codePoints().anyMatch(cp ->
                                    Character.UnicodeScript.of(cp) == Character.UnicodeScript.HAN)
                                    : second.contains(realTranslation() ? (chatTranslation() ? "尚未过" : "还没完") : "比赛")) {
                                if (originalY >= 0 && Math.abs(originalY - location[1]) > 1) {
                                    end("FAIL row shift " + originalY + " to " + location[1]);
                                    return;
                                }
                                if (originalY >= 0) android.util.Log.i("IPTVCaptionProbe","PASS original y=" + originalY + " after=" + location[1]);
                                android.util.Log.i("IPTVCaptionProbe", "PASS TVE translated clock="
                                        + session.player().currentRenderClock().getRenderTimeUs());
                                if (translationPathOnly) android.util.Log.i("IPTVCaptionProbe", "translated=" + second);
                                phase = 4;
                            }
                        }
                    } else if (phase == 1 && lines.getChildCount() == 2 && first.contains("比赛")
                            && ((android.widget.TextView) lines.getChildAt(1)).getText().toString().contains("Not over")) {
                        phase = 2;
                    } else if (phase == 2 && lines.getChildCount() == 1 && first.contains("比赛")) {
                        phase = 4;
                    }
                } else if (phase == 4) {
                    captions.choose(null);
                    end(captions.selected() == -1 ? "PASS" : "FAIL disable");
                    return;
                }
                stage.postDelayed(this, 50);
            }
        }
        Check check = new Check();
        try {
            String header = "#EXTM3U\n#EXTINF:-1 tvg-id=\"speech.b3\",Fixture\n";
            if (recoverSpeech) core.request("kind","import","slot",2,"namespace","test","name","Fallback",
                    "text",header+base.replace("master","backup")+"\n");
            String id = core.request("kind","import","slot",1,"namespace","test","name","Fixture",
                    "text",header+base+"\n").getJSONArray("channels").getJSONObject(0).getString("id");
            JSONObject command = core.request("kind","select","id",id,"now",0).getJSONObject("command");
            long attempt = command.getLong("attempt");
            check.attempt = attempt;
            check.session = new EngineSession(0L, stage, () -> {}, failureCode -> check.end("FAIL player"), () -> {}, () -> {}, notice -> {});
            captions.attach(check.session.player(), attempt, "");
            check.session.attach(stage);
            check.session.player().setAudioPrerollMs(prerollMs);
            check.session.play(command.getString("address"),"");
            stage.post(check);
        } catch (Exception e) {
            android.util.Log.e("IPTVCaptionProbe","FAIL " + e.getClass().getSimpleName());
            core.closeAsync();
            finish();
        }
    }

    private void verifyCaptions() {
        android.widget.FrameLayout stage = new android.widget.FrameLayout(this);
        setContentView(stage);
        android.media.MediaPlayer player = new android.media.MediaPlayer();
        Core core = new Core(":memory:");
        SourceCaptions captions = new SourceCaptions(core, stage);
        boolean translating = testTranslation(captions);
        captions.setFeatureEnabled(true, false);
        captions.setFeatureEnabled(translating, true);
        String base = "http://127.0.0.1:18768/with-text.mp4";
        class Check implements Runnable {
            int phase, ticks;
            boolean done;
            void end(String reason) {
                if (done) return;
                done = true;
                captions.detach();
                player.release();
                core.closeAsync();
                android.util.Log.i("IPTVCaptionProbe", reason + " phase=" + phase);
                finish();
            }
            public void run() {
                if (done) return;
                if (++ticks > 245) { end("FAIL timeout"); return; }
                android.widget.LinearLayout lines = (android.widget.LinearLayout) stage.getChildAt(0);
                if (lines != null && lines.getChildCount() != 0) {
                    String first = ((android.widget.TextView) lines.getChildAt(0)).getText().toString();
                    if (translating) {
                        String second = lines.getChildCount() == 2 ?
                                ((android.widget.TextView) lines.getChildAt(1)).getText().toString() : "";
                        if (phase == 0 && first.contains("One more minute")) {
                            end("FAIL source shown in translated-only mode");
                            return;
                        }
                        if (phase == 0 && lines.getChildCount() == 1 && first.contains(realTranslation() ? "一分钟" : "还有一分钟")) {
                            android.util.Log.i("IPTVCaptionProbe", "PASS default translated only");
                            phase++;
                            captions.translation.setLayout(CaptionTranslation.Layout.bilingual);
                        } else if (phase == 1 && first.contains("One more minute") && second.contains(realTranslation() ? "一分钟" : "还有一分钟")) {
                            android.util.Log.i("IPTVCaptionProbe", "PASS MediaPlayer original first");
                            phase++;
                        } else if (phase == 3 && first.contains("One more minute")) {
                            captions.choose(null);
                            end(stage.getChildCount() == 0 ? "PASS" : "FAIL disable");
                            return;
                        }
                    } else if (phase == 0 && lines.getChildCount() == 2 && first.contains("比赛")
                            && ((android.widget.TextView) lines.getChildAt(1)).getText().toString().contains("Not over")) {
                        captions.flipPosition();
                        phase = 2;
                    } else if (phase == 3 && first.contains("One more minute")) {
                        captions.choose(null);
                        end(stage.getChildCount() == 0 ? "PASS" : "FAIL disable");
                        return;
                    }
                } else if (phase == 2) {
                    phase++;
                    if (translating) captions.translation.configure(null, null);
                    else captions.choose(captions.tracks().get(1));
                }
                stage.postDelayed(this, 100);
            }
        }
        Check check = new Check();
        try {
            String id = core.request("kind","import","slot",1,"namespace","test","name","Fixture",
                    "text","#EXTM3U\n#EXTINF:-1,Fixture\n"+base+"\n")
                    .getJSONArray("channels").getJSONObject(0).getString("id");
            long attempt = core.request("kind","retryEngine","engine","system","id",id,"now",0)
                    .getJSONObject("command").getLong("attempt");
            player.setOnPreparedListener(p -> {
                captions.attach(p, attempt);
                java.util.List<SourceCaptions.Track> tracks = captions.tracks();
                if (tracks.size() != 2) { check.end("FAIL tracks=" + tracks.size()); return; }
                if (!captions.choose(tracks.get(translating ? 1 : 0))) { check.end("FAIL select"); return; }
                p.start();
                stage.post(check);
            });
            player.setOnErrorListener((p,w,e) -> { check.end("FAIL player " + w + "/" + e); return true; });
            player.setVolume(0,0);
            player.setDataSource(base);
            player.prepareAsync();
            stage.postDelayed(() -> check.end("FAIL startup"), 32000);
        } catch (Exception e) { check.end("FAIL " + e.getClass().getSimpleName()); }
    }

    private void verifyFanout() throws Exception {
        String base = "http://127.0.0.1:18767/";
        try (Core core = new Core(new File(getFilesDir(), "catalog.sqlite").getPath())) {
            StringBuilder text = new StringBuilder("#EXTM3U\n");
            for (int i = 0; i < 97; i++) {
                text.append("#EXTINF:-1 tvg-id=\"id").append(i).append("\",Station ").append(i)
                        .append("\n").append(base).append("b.m3u8?id=").append(i).append("\n");
            }
            JSONArray channels = core.request("kind", "import", "slot", 1, "namespace", "test",
                    "name", "Test", "text", text.toString()).getJSONArray("channels");
            require(channels.length() == 97);
            Guides guides = new Guides(core, getCacheDir(), new SourceVault(this));
            guides.save(guides.report(), 1, "Guide", "test", base + "other.xml", true, () -> true);
            for (int i = 0; i < channels.length(); i++) {
                core.request("kind", "bindGuide", "id", channels.getJSONObject(i).getString("id"),
                        "feed", 1, "station", "fixture-a", "expected", guides.report().getLong("version"));
            }
            require(guides.report().getInt("live") == 97);
            Files.write(new File(getFilesDir(), "fixture-ok").toPath(), new byte[] {1});
        }
    }

    private void verifyDirectory() throws Exception {
        try (Core core = new Core(new File(getFilesDir(), "catalog.sqlite").getPath())) {
            for (int slot = 1; slot <= 2; slot++) {
                StringBuilder text = new StringBuilder("#EXTM3U\n");
                for (int i = 0; i < 1000; i++) {
                    text.append("#EXTINF:-1 tvg-id=\"").append(i).append("\" group-title=\"Sports Network\",Channel ")
                            .append(i).append("\nhttp://127.0.0.1:18767/").append(slot).append('/').append(i).append(".m3u8\n");
                }
                core.request("kind", "import", "slot", slot, "name", "International Television", "namespace", "bench", "text", text.toString());
            }
            JSONArray rules = new JSONArray();
            for (int i = 0; i < 4; i++) {
                String[] names = {"International Sports Network HD", "国际体育赛事高清直播频道", "West Network", "Local Stream"};
                rules.put(Core.fields("field","channelId","equals", Integer.toString(i),"target",Core.fields(
                        "key","test" + i,"name",names[i],"group","Sports Network",
                        "region",i == 2 ? "West" : "North East", "nonRegular",i == 3)));
            }
            String text = Core.fields("version",1,"id","menu","name","Menu","rules",rules).toString();
            long token = core.request("kind","previewRules","text",text).getJSONObject("preview").getLong("token");
            JSONObject snapshot = core.request("kind","installRules","token",token);
            require(snapshot.getJSONArray("channels").length() == 1000);
            require(snapshot.getJSONArray("raw_channels").length() == 2000);
            long[] samples = new long[20];
            for (int i = 0; i < samples.length; i++) {
                long start = System.nanoTime();
                ChannelDirectory directory = new ChannelDirectory(snapshot);
                require(directory.locations.size() == 3000);
                samples[i] = System.nanoTime() - start;
            }
            java.util.Arrays.sort(samples);
            android.util.Log.i("IPTVProbe","directory index only P95 ns " + samples[18]);
            Files.write(new File(getFilesDir(), "fixture-ok").toPath(), new byte[] {1});
        }
    }

    private static boolean due(Core core, JSONObject source, long now) {
        JSONArray sources = core.request("kind", "refreshPlan", "now", now).optJSONObject("refresh_plan").optJSONArray("sources");
        for (int i = 0; i < sources.length(); i++)
            if (sources.optJSONObject(i).optInt("slot") == source.optInt("slot")) return true;
        return false;
    }

    private static void require(boolean success) {
        if (!success) throw new IllegalStateException("sourceCheck");
    }

    private void verifySources() throws Exception {
        String base = "http://127.0.0.1:18767/";
        File db = new File(getFilesDir(), "catalog.sqlite");
        SourceVault vault = new SourceVault(this);
        try (Core core = new Core(db.getAbsolutePath())) {
            LiveSources sources = new LiveSources(core, vault);
            sources.save(1, "Alpha feed", "ns", "m3u", Core.fields("url", base + "list?key=demoPrivate"));
            JSONObject prior = core.request("kind", "subscription", "slot", 1).getJSONObject("subscription");
            String ref = prior.getString("credential_ref");
            JSONObject snapshot = core.request("kind", "snapshot");
            JSONObject first = snapshot.getJSONArray("sources").getJSONObject(0);
            require(!sources.refresh(first, null).has("channels"));
            require(core.request("kind", "snapshot").getJSONArray("channels").toString()
                    .equals(snapshot.getJSONArray("channels").toString()));
            for (String path : new String[]{"bad", "redirect", "panel"}) {
                boolean rejected = false;
                try {
                    sources.save(1, "Rejected", "", path.equals("panel") ? "xtream" : "m3u",
                            Core.fields("url", base + path, "user", "user", "password", "invalid"));
                } catch (Exception expected) { rejected = true; }
                require(rejected && ref.equals(core.request("kind", "subscription", "slot", 1)
                        .getJSONObject("subscription").getString("credential_ref")));
                require(!sources.refresh(first, null).has("channels"));
            }
            JSONObject account = Core.fields("url", base + "panel/player_api.php", "user", "user", "password", "a+b");
            sources.save(2, "Panel", "", "xtream", account);
            require(core.request("kind", "snapshot").getJSONArray("channels").length() == 2);
            String stream = LiveSources.stream(account, "77");
            require(stream.equals(base + "panel/live/user/a%2Bb/77.m3u8"));
            if (getIntent().getBooleanExtra("backupChecks", false)) {
                verifyBackup(core, vault, ref);
                Files.write(new File(getFilesDir(), "backup-ok").toPath(), new byte[] {1});
                return;
            }
            long time = first.getLong("last_success");
            require(!due(core, first, time + 86400) && due(core, first, time + 86401));
            long rev = core.request("kind", "subscription", "slot", 1).getJSONObject("subscription").getLong("revision");
            core.request("kind", "unchangedSource", "slot", 1, "revision", rev, "checked_at", time - 90000);
        }
        String data = new String(Files.readAllBytes(db.toPath()), StandardCharsets.ISO_8859_1);
        require(!data.contains("demoPrivate") && !data.contains("a+b") && !data.contains("player_api.php"));
        Files.write(new File(getFilesDir(), "sources-ok").toPath(), new byte[] {1});
    }

    private void verifyBackup(Core core, SourceVault vault, String ref) throws Exception {
        File dir = Files.createTempDirectory(getCacheDir().toPath(), "backup").toFile();
        File file = new File(dir, "configuration.iptvbackup");
        BackupStore store = new BackupStore(dir, core, vault);
        try {
            store.create(false);
            byte[] bytes = Files.readAllBytes(file.toPath());
            String document = new String(bytes, 32, bytes.length - 32, StandardCharsets.UTF_8);
            for (String secret : new String[]{"127.0.0.1", "demoPrivate", "a+b", "credential_ref", ref})
                require(!document.contains(secret));
            JSONObject preview = store.preview();
            require(!preview.getBoolean("compact"));
            require(preview.getInt("pending") == 0 && preview.getInt("sources") == 2);
            store.cancel(preview.getLong("token"));
            bytes[0] ^= 1;
            Files.write(file.toPath(), bytes);
            try { store.preview(); require(false); }
            catch (IllegalStateException e) { require("invalidBackup".equals(e.getMessage())); }
            try (RandomAccessFile output = new RandomAccessFile(file, "rw")) {
                output.setLength(16 * 1024 * 1024 + 33);
            }
            try { store.preview(); require(false); }
            catch (IllegalStateException e) { require("backupLimit".equals(e.getMessage())); }
            store.create(false);
            vault.remove(ref);
            JSONObject missing = store.preview();
            require(missing.getInt("pending") == 1);
            JSONObject snapshot = store.restore(missing.getLong("token"));
            JSONObject first = snapshot.getJSONArray("sources").getJSONObject(0);
            require(LiveSources.pending(first) && !due(core, first, Guides.now()));
            require(snapshot.getJSONArray("channels").length() == 1);
        } finally {
            file.delete();
            dir.delete();
        }
    }

    private void verifyGuide(Core core, Guides guides, String base) throws Exception {
        guides.save(guides.report(), 1, "Local", "fixture", base + "feed", false, () -> true);
        require(guides.report().getInt("live") == 4);
        long version = guides.report().getLong("version");
        require(!guides.refresh(1, false, () -> true));
        require(guides.report().getLong("version") == version);
        boolean rejected = false;
        try { guides.refresh(1, false, () -> true); }
        catch (Exception expected) { rejected = true; }
        require(rejected && guides.access(1).getJSONObject("feed").getBoolean("failed"));
        require(guides.report().getInt("live") == 4 && guides.report().getLong("version") == version);
        require(!guides.refresh(1, false, () -> true));
        require(!guides.access(1).getJSONObject("feed").getBoolean("failed"));
        guides.save(guides.report(), 2, "Second", "other", base + "guide.xml.gz", true, () -> true);
        require(!guides.access(2).getJSONObject("feed").getBoolean("automatic"));
        guides.manage(guides.report(), 2, Core.fields("operation", "rename", "name", "Renamed"));
        guides.manage(guides.report(), 2, Core.fields("operation", "move", "up", true));
        require(guides.report().getJSONArray("feeds").getJSONObject(0).getString("name").equals("Renamed"));
        guides.manage(guides.report(), 2, Core.fields("operation", "enable", "enabled", false));
        guides.manage(guides.report(), 2, Core.fields("operation", "delete"));
        require(guides.access(2) == null);
        long revision = guides.access(1).getJSONObject("feed").getLong("revision");
        core.request("kind", "unchangedGuide", "id", 1, "revision", revision,
                "validation", Core.fields("checked", Guides.now() - 9000));
        require(core.request("kind", "dueGuides", "now", Guides.now()).getJSONArray("due_guides").getInt(0) == 1);
        guides.due(() -> false);
        require(guides.access(1).getJSONObject("feed").getLong("checked") < Guides.now() - 7200);
    }
}
