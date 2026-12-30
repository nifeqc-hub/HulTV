package local.beck.iptv;

import android.app.AlertDialog;
import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.media.MediaPlayer;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.FutureTask;
import java.util.function.Consumer;

/** Runs fixed samples without opening a channel, microphone, or live caption session. */
final class CaptionDiagnostics extends ScrollView {
    private static final String ASSETS = "Diagnostics/";
    private static final String AUTO = "auto";
    private static final List<String> LANGUAGES = SpeechCaptions.LANGUAGES.subList(0, SpeechCaptions.LANGUAGES.size() - 1);
    private static final java.util.concurrent.Executor TESTS = java.util.concurrent.Executors.newSingleThreadExecutor(task -> {
        Thread thread = new Thread(task, "iptv-caption-diagnostics");
        thread.setDaemon(true);
        return thread;
    });

    private enum Mode {
        SPEECH(R.string.caption_diag_speech), TEXT(R.string.caption_diag_text), PIPELINE(R.string.caption_diag_pipeline);
        final int title;
        Mode(int title) { this.title = title; }
    }

    record Turn(String text, int startMs, int endMs) {}
    record Cue(String text, int startMs, int endMs, int emittedMs) {}
    record Recognition(String model, String language, long loadMs, long processingMs, long firstMs, List<Cue> cues) {
        String transcript() {
            List<String> lines = new ArrayList<>();
            for (Cue cue : cues) lines.add(cue.text());
            return android.text.TextUtils.join("\n", lines);
        }

        boolean crossesGap(Sample sample) {
            return sample.turns().size() == 2 && cues.stream().anyMatch(cue ->
                    cue.startMs() < sample.turns().get(0).endMs() && cue.endMs() > sample.turns().get(1).startMs());
        }
    }

    record Sample(String audio, List<Turn> turns) {
        String reference() {
            List<String> lines = new ArrayList<>();
            for (Turn turn : turns) lines.add(turn.text());
            return android.text.TextUtils.join("\n", lines);
        }

        static Sample load(Context context, String language, boolean complex) throws Exception {
            JSONObject samples = new JSONObject(new String(read(context, "Samples.json"), StandardCharsets.UTF_8));
            JSONObject sample = samples.getJSONObject(language).getJSONObject(complex ? "complex" : "simple");
            JSONArray expected = sample.getJSONArray("turns");
            List<Turn> turns = new ArrayList<>();
            for (int i = 0; i < expected.length(); ++i) {
                JSONObject turn = expected.getJSONObject(i);
                turns.add(new Turn(turn.getString("text"), turn.getInt("startMs"), turn.getInt("endMs")));
            }
            return new Sample(sample.getString("audio"), turns);
        }
    }

    static byte[] read(Context context, String file) throws IOException {
        try (InputStream input = context.getAssets().open(ASSETS + file);
             ByteArrayOutputStream result = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[8192];
            for (int count; (count = input.read(buffer)) != -1;) result.write(buffer, 0, count);
            return result.toByteArray();
        }
    }

    static final class Issue extends IOException {
        final int label;
        Issue(int label) { this.label = label; }
    }

    private final LiveActivity activity;
    private final TranslationVault store;
    private final LinearLayout rows;
    private final LinearLayout results;
    private final List<Button> selectors = new ArrayList<>();
    private final Button listen, start, summary;
    private final TextView status;
    private Button modeRow, sourceRow, recognitionRow, targetRow, serviceRow, difficultyRow;
    private final TextView cloudNote;
    private final TextView fixtureNote;
    private Mode mode = Mode.SPEECH;
    private String source = "en", recognition = AUTO, target;
    private TranslationService.Backend backend;
    private boolean complex, expanded;
    private int outcome;
    private long elapsed = -1;
    private Test test;
    private MediaPlayer player;
    private AlertDialog choices;

    CaptionDiagnostics(LiveActivity activity, Core core, SourceCaptions captions) {
        super(activity);
        this.activity = activity;
        store = new TranslationVault(activity, core);
        backend = captions.preferredBackend(store);
        target = captions.effectiveTarget();
        if (target.equals(source)) source = "ja";
        setFillViewport(true);
        setVerticalScrollBarEnabled(false);
        setClipToPadding(false);
        rows = column();
        int inset = dp(18);
        rows.setPadding(inset, dp(10), inset, dp(22));
        addView(rows);
        modeRow = selector(() -> {
            Mode[] modes = Mode.values();
            choose(R.string.caption_diag_mode, Arrays.stream(modes).map(m -> str(m.title)).toArray(String[]::new),
                    mode.ordinal(), index -> mode = modes[index]);
        });
        sourceRow = selector(() -> chooseLanguage(R.string.caption_diag_source, LANGUAGES, source, value -> source = value));
        recognitionRow = selector(() -> chooseLanguage(R.string.caption_diag_recognition, recognitionLanguages(),
                recognition, value -> recognition = value));
        targetRow = selector(() -> {
            List<String> targets = new ArrayList<>(LANGUAGES);
            if (!targets.contains(target)) targets.add(target);
            chooseLanguage(R.string.caption_diag_target, targets, target, value -> target = value);
        });
        serviceRow = selector(() -> {
            TranslationService.Backend[] services = Arrays.stream(TranslationService.Backend.values())
                    .filter(service -> service != TranslationService.Backend.SPEECH_MIRROR)
                    .toArray(TranslationService.Backend[]::new);
            choose(R.string.caption_diag_service, Arrays.stream(services).map(this::serviceName).toArray(String[]::new),
                    backend.ordinal(), index -> backend = services[index]);
        });
        difficultyRow = selector(() -> choose(R.string.caption_diag_difficulty,
                new String[]{str(R.string.caption_diag_simple), str(R.string.caption_diag_complex)},
                complex ? 1 : 0, index -> complex = index == 1));
        listen = button(this::listen, dp(14));
        listen.setText(R.string.caption_diag_listen);
        start = button(() -> {
            if (test == null) run();
            else {
                stopTest();
                finish(R.string.caption_diag_cancelled, -1);
            }
        }, 0);
        status = label("", false);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        rows.addView(status, noteParams(dp(12), dp(4)));
        summary = button(() -> { expanded = !expanded; update(); }, dp(6));
        fixtureNote = label(str(R.string.caption_diag_fixture_note), false);
        fixtureNote.setLineSpacing(0f, 1.25f);
        rows.addView(fixtureNote, noteParams(dp(12), dp(4)));
        cloudNote = label(str(R.string.caption_diag_cloud_note), false);
        cloudNote.setLineSpacing(0f, 1.25f);
        rows.addView(cloudNote, noteParams(dp(6), dp(4)));
        results = column();
        rows.addView(results, noteParams(dp(10), 0));
        update();
    }

    private static List<String> recognitionLanguages() {
        List<String> values = new ArrayList<>(LANGUAGES);
        values.add(0, AUTO);
        return values;
    }

    private LinearLayout column() {
        LinearLayout column = new LinearLayout(activity);
        column.setOrientation(LinearLayout.VERTICAL);
        return column;
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }
    private String str(int id) { return activity.getString(id); }
    private String name(String value) {
        if (AUTO.equals(value)) return str(R.string.caption_diag_auto);
        Locale language = Locale.forLanguageTag(value);
        String label = language.getDisplayName(language);
        return label.isEmpty() ? value : label;
    }

    private String serviceName(TranslationService.Backend value) {
        return switch (value) {
            case OFFLINE -> str(R.string.caption_diag_offline);
            case FREE -> str(R.string.caption_diag_free);
            case GENERIC -> str(R.string.tr_generic_api);
            default -> value.title;
        };
    }

    private LinearLayout.LayoutParams noteParams(int topMargin, int bottomMargin) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.topMargin = topMargin;
        lp.bottomMargin = bottomMargin;
        lp.leftMargin = dp(4);
        lp.rightMargin = dp(4);
        return lp;
    }

    private Button button(Runnable click) {
        return button(click, 0);
    }

    private Button button(Runnable click, int topMargin) {
        Button button = new Button(activity);
        button.setAllCaps(false);
        button.setGravity(android.view.Gravity.CENTER_VERTICAL | android.view.Gravity.START);
        button.setMinimumHeight(dp(48));
        button.setTextSize(15.5f);
        button.setPaddingRelative(dp(16), dp(11), dp(16), dp(11));
        android.graphics.drawable.StateListDrawable background = new android.graphics.drawable.StateListDrawable();
        background.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.highlight(button, 12));
        background.addState(new int[0], MenuMaterial.cardRow(button, 12));
        button.setBackground(background);
        button.setTextColor(MenuMaterial.rowPrimaryColor(button));
        button.setOnClickListener(v -> click.run());
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.topMargin = topMargin;
        lp.bottomMargin = dp(10);
        rows.addView(button, lp);
        return button;
    }

    private Button selector(Runnable click) {
        Button button = button(click);
        selectors.add(button);
        return button;
    }

    private TextView label(String text, boolean title) {
        TextView label = new TextView(activity);
        label.setText(text);
        label.setTextSize(title ? 15.5f : 14f);
        label.setTextColor(title ? MenuMaterial.primaryInk(activity) : MenuMaterial.secondaryInk(activity));
        label.setPaddingRelative(dp(14), dp(5), dp(14), dp(5));
        if (title) label.setTypeface(android.graphics.Typeface.DEFAULT, android.graphics.Typeface.BOLD);
        return label;
    }

    private void row(Button row, int title, String value) { row.setText(str(title) + "  ·  " + value + "  ›"); }

    private void update() {
        row(modeRow, R.string.caption_diag_mode, str(mode.title));
        row(sourceRow, R.string.caption_diag_source, name(source));
        row(recognitionRow, R.string.caption_diag_recognition, name(recognition));
        row(targetRow, R.string.caption_diag_target, name(target));
        row(serviceRow, R.string.caption_diag_service, serviceName(backend));
        row(difficultyRow, R.string.caption_diag_difficulty, str(complex ? R.string.caption_diag_complex : R.string.caption_diag_simple));
        recognitionRow.setVisibility(mode == Mode.TEXT ? GONE : VISIBLE);
        listen.setVisibility(mode == Mode.TEXT ? GONE : VISIBLE);
        fixtureNote.setVisibility(mode == Mode.TEXT ? GONE : VISIBLE);
        targetRow.setVisibility(mode == Mode.SPEECH ? GONE : VISIBLE);
        serviceRow.setVisibility(mode == Mode.SPEECH ? GONE : VISIBLE);
        cloudNote.setVisibility(mode == Mode.SPEECH || backend == TranslationService.Backend.OFFLINE ? GONE : VISIBLE);
        for (Button selector : selectors) selector.setEnabled(test == null);
        listen.setEnabled(test == null);
        start.setText(test == null ? R.string.caption_diag_run : R.string.caption_diag_cancel);
        String detail = outcome == 0 ? "" : str(outcome) + (elapsed < 0 ? "" : " · " + elapsed + " ms");
        boolean hasDetails = outcome != 0 && results.getChildCount() > 0;
        status.setVisibility(test != null || (outcome != 0 && !hasDetails) ? VISIBLE : GONE);
        status.setText(test != null ? str(R.string.caption_diag_running) : detail);
        summary.setVisibility(hasDetails ? VISIBLE : GONE);
        if (hasDetails) {
            summary.setText(str(expanded ? R.string.caption_diag_hide_details : R.string.caption_diag_summary)
                    + "  ·  " + detail + (expanded ? "" : "  ›"));
        }
        results.setVisibility(hasDetails && expanded ? VISIBLE : GONE);
    }

    private void chooseLanguage(int title, List<String> values, String selected, Consumer<String> action) {
        choose(title, values.stream().map(this::name).toArray(String[]::new), values.indexOf(selected),
                index -> action.accept(values.get(index)));
    }

    private void choose(int title, String[] labels, int current, java.util.function.IntConsumer action) {
        View opener = findFocus();
        choices = MenuDialogs.options(activity, title, labels, current, index -> {
            action.accept(index);
            stopPlayer();
            resetResults();
            update();
        });
        choices.setOnDismissListener(dialog -> {
            choices = null;
            if (opener != null && opener.isShown()) opener.requestFocus();
            else if (isShown()) modeRow.requestFocus();
        });
        choices.show();
    }

    private void listen() {
        if (player != null) { stopPlayer(); return; }
        try {
            Sample sample = Sample.load(activity, source, complex);
            try (AssetFileDescriptor audio = activity.getAssets().openFd(ASSETS + sample.audio())) {
                player = new MediaPlayer();
                player.setAudioAttributes(new android.media.AudioAttributes.Builder()
                        .setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                        .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SPEECH).build());
                player.setDataSource(audio.getFileDescriptor(), audio.getStartOffset(), audio.getLength());
                player.setOnPreparedListener(ready -> { if (player == ready) ready.start(); });
                player.setOnCompletionListener(done -> { if (player == done) stopPlayer(); });
                player.setOnErrorListener((failed, what, extra) -> {
                    if (player == failed) {
                        stopPlayer();
                        addResult(R.string.caption_diag_sample_error, "");
                    }
                    return true;
                });
                player.prepareAsync();
            }
        } catch (Exception error) {
            stopPlayer();
            addResult(R.string.caption_diag_sample_error, "");
        }
    }

    private void stopPlayer() {
        if (player != null) player.release();
        player = null;
    }

    private void addResult(int key, String body) {
        LinearLayout card = column();
        card.setFocusable(true);
        card.addView(label(str(key), true));
        if (!body.isEmpty()) card.addView(label(body, false));
        card.setOnFocusChangeListener((view, focused) -> {
            card.setBackground(focused ? MenuMaterial.cardRow(card, 12) : null);
            if (focused) card.requestRectangleOnScreen(new android.graphics.Rect(0, 0, card.getWidth(),
                    Math.min(card.getHeight(), getHeight())));
        });
        card.setContentDescription(str(key) + " " + body);
        results.addView(card);
    }

    private void resetResults() {
        results.removeAllViews();
        outcome = 0;
        elapsed = -1;
        expanded = false;
    }

    private void finish(int status, long duration) {
        outcome = status;
        elapsed = duration;
        update();
        if (start.hasFocus() && summary.getVisibility() == VISIBLE) summary.requestFocus();
    }

    private void run() {
        stopPlayer();
        resetResults();
        if (mode != Mode.SPEECH && source.equals(target)) {
            addResult(R.string.caption_diag_same_language, "");
            expanded = true;
            finish(R.string.caption_diag_incomplete, -1);
            return;
        }
        test = new Test(mode, source, recognition, target, complex, backend);
        update();
        TESTS.execute(test.task);
    }

    private void stopTest() {
        if (test == null) return;
        Test current = test;
        test = null;
        current.task.cancel(true);
        current.speech.cancel();
        if (current.service != null) current.service.retire();
        update();
    }

    void suspend() {
        if (choices != null) choices.dismiss();
        stopPlayer();
        stopTest();
    }

    @Override protected void onDetachedFromWindow() {
        suspend();
        super.onDetachedFromWindow();
    }

    private final class Test {
        private final SpeechCaptions.DiagnosticSession speech = new SpeechCaptions.DiagnosticSession();
        private volatile TranslationService service;
        private final FutureTask<Void> task;

        Test(Mode mode, String source, String recognition, String target, boolean complex, TranslationService.Backend backend) {
            task = new FutureTask<>(() -> {
                long began = SystemClock.elapsedRealtime();
                int status = R.string.caption_diag_incomplete;
                try {
                    Sample sample;
                    try { sample = Sample.load(activity, source, complex); }
                    catch (Exception failure) { throw new Issue(R.string.caption_diag_sample_error); }
                    result(R.string.caption_diag_reference, sample.reference());
                    Recognition output = null;
                    if (mode != Mode.TEXT) {
                        output = SpeechCaptions.diagnose(activity, sample, recognition, speech);
                        showRecognition(sample, output);
                    }
                    if (mode != Mode.SPEECH) {
                        if (Thread.currentThread().isInterrupted()) return null;
                        service = TranslationService.configured(store, backend, target);
                        List<String> reference = new ArrayList<>();
                        for (Turn turn : sample.turns()) reference.add(turn.text());
                        translate(reference, source, target, R.string.caption_diag_reference_translation);
                        if (output != null && !output.transcript().isEmpty()) {
                            String detected = output.language().isEmpty() ? source : output.language();
                            List<String> recognized = new ArrayList<>();
                            for (Cue cue : output.cues()) recognized.add(cue.text());
                            translate(recognized, detected, target, R.string.caption_diag_speech_translation);
                        }
                    }
                    status = R.string.caption_diag_completed;
                } catch (Issue issue) {
                    result(issue.label, "");
                } catch (TranslationService.AuthenticationRejected rejected) {
                    result(R.string.tr_auth_rejected, "");
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                } catch (Exception | LinkageError error) {
                    result(R.string.caption_diag_translation_error, "");
                } finally {
                    long duration = SystemClock.elapsedRealtime() - began;
                    int outcome = status;
                    if (service != null) service.retire();
                    post(() -> {
                        if (test == this) {
                            test = null;
                            finish(outcome, duration);
                        }
                    });
                }
                return null;
            });
        }

        private String millis(long value) { return value + " ms"; }

        private String memoryLoadSummary() {
            android.os.Debug.MemoryInfo mem = new android.os.Debug.MemoryInfo();
            android.os.Debug.getMemoryInfo(mem);
            long usedMB = mem.getTotalPss() / 1024L;
            return "RAM " + usedMB + "MB/" + OfflineTranslator.deviceRamGB(activity) + "GB";
        }

        private void showRecognition(Sample sample, Recognition output) {
            String transcript = output.transcript();
            result(R.string.caption_diag_transcript, transcript.isEmpty() ? str(R.string.caption_diag_no_speech) : transcript);
            long audioMs = 1L;
            if (!sample.turns().isEmpty()) audioMs = Math.max(audioMs, sample.turns().get(sample.turns().size() - 1).endMs());
            else if (!output.cues().isEmpty()) audioMs = Math.max(audioMs, output.cues().get(output.cues().size() - 1).endMs());
            String rtf = String.format(Locale.US, "RTF %.2fx", (double) output.processingMs() / (double) audioMs);
            String timing = output.model() + "  ·  " + name(output.language())
                    + "  ·  " + str(R.string.caption_diag_model_load) + " " + millis(output.loadMs())
                    + "  ·  " + str(R.string.caption_diag_processing) + " " + millis(output.processingMs())
                    + "  ·  " + rtf + "  ·  " + memoryLoadSummary();
            if (output.firstMs() >= 0)
                timing += "  ·  " + str(R.string.caption_diag_first_text) + " " + millis(output.firstMs());
            result(R.string.caption_diag_recognition_timing, timing);
            List<String> timeline = new ArrayList<>();
            if (output.crossesGap(sample)) timeline.add(str(R.string.caption_diag_gap_crossed));
            for (Cue cue : output.cues()) {
                timeline.add(cue.startMs() + " – " + millis(cue.endMs()) + "  ·  +"
                        + millis(Math.max(0, cue.emittedMs() - cue.endMs())) + "\n" + cue.text());
            }
            if (!timeline.isEmpty()) result(R.string.caption_diag_timeline, android.text.TextUtils.join("\n", timeline));
        }

        private void translate(List<String> inputs, String source, String target, int key) throws InterruptedException {
            long began = SystemClock.elapsedRealtime();
            List<String> translated = new ArrayList<>();
            for (String input : inputs) {
                long start = SystemClock.elapsedRealtime();
                String text;
                try {
                    text = service.translate(input, source, target);
                    if (text == null || text.trim().isEmpty()) throw new IOException();
                } catch (InterruptedException cancelled) { throw cancelled; }
                catch (TranslationService.AuthenticationRejected rejected) { text = str(R.string.tr_auth_rejected); }
                catch (Exception failure) {
                    if (Thread.currentThread().isInterrupted()) throw new InterruptedException();
                    String message = failure.getMessage();
                    int label = message != null && message.startsWith("Unsupported ")
                            ? R.string.caption_diag_unsupported
                            : "downloadingPair".equals(message) ? R.string.caption_diag_pairs_pending
                            : R.string.caption_diag_translation_error;
                    text = str(label);
                }
                translated.add(millis(SystemClock.elapsedRealtime() - start) + "  ·  " + text);
            }
            OfflineTranslator.Tier tier = service.backend == TranslationService.Backend.OFFLINE
                    ? OfflineTranslator.activeTier(activity) : null;
            String engineName = tier == null ? serviceName(service.backend) : tier.title;
            long totalMs = SystemClock.elapsedRealtime() - began;
            long avgMs = inputs.isEmpty() ? 0L : totalMs / inputs.size();
            result(key, engineName + "  ·  " + millis(totalMs) + "  ·  avg " + millis(avgMs)
                    + "  ·  " + memoryLoadSummary()
                    + "\n" + android.text.TextUtils.join("\n", translated));
        }

        private void result(int key, String body) {
            post(() -> { if (test == this) addResult(key, body); });
        }
    }
}
