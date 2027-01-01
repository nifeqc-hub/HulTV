package local.beck.iptv;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.BlurMaskFilter;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.net.ConnectivityManager;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.TextPaint;
import android.text.TextUtils;
import android.view.View;
import android.view.animation.LinearInterpolator;

/** Playback stages and the brief programme title shown at first video output. */
final class PlaybackHudView extends View {
    enum LaunchMode {
        COLD_START(3),
        CHANNEL_SWITCH(2),
        TRANSLATION(2),
        CHANNEL_THEN_TRANSLATION(4),
        COLD_START_THEN_TRANSLATION(5);

        final int totalSteps;
        LaunchMode(int totalSteps) { this.totalSteps = totalSteps; }

        boolean isTranslation() { return this == TRANSLATION || completedChannelSteps() > 0; }
        int completedChannelSteps() {
            if (this == COLD_START_THEN_TRANSLATION) return COLD_START.totalSteps;
            return this == CHANNEL_THEN_TRANSLATION ? CHANNEL_SWITCH.totalSteps : 0;
        }
    }

    enum Stage {
        CATALOGUE(R.string.wait_loading_content),
        SPEECH_MODEL(R.string.playback_preparing_speech_model),
        CONNECTING(R.string.playback_connect_source),
        DECODING(R.string.playback_preparing_av),
        BUFFERING(R.string.playback_wait_data),
        CACHE(R.string.caption_prepare_cache),
        SUBTITLES(R.string.caption_wait_subtitles),
        DELAY(R.string.caption_prepare_buffer),
        PICTURE(R.string.caption_prepare_picture);

        final int label;
        Stage(int label) { this.label = label; }

        int step(LaunchMode mode) {
            if (this == SPEECH_MODEL) return 1;
            if (mode.isTranslation()) return mode.completedChannelSteps() + (this == CACHE ? 1 : 2);
            if (mode == LaunchMode.COLD_START) {
                if (this == CATALOGUE) return 1;
                return this == CONNECTING ? 2 : 3;
            }
            return this == CONNECTING ? 1 : 2;
        }
    }

    enum Phase { HIDDEN, LOADING, SHOWING_PROGRAM, FAILED, NEUTRAL }

    static final class ProgramInfo {
        final String title;

        ProgramInfo(String title) {
            this.title = title;
        }
    }

    private static final long ANTI_FLICKER_MS = 180L;
    private static final long TRANSLATION_GRACE_MS = 10_000L;
    private static final long SLOW_THRESHOLD_MS = 2_800L;
    private static final long PROGRAM_STAY_MS = 3_000L;
    private static final int AMBER = 0xfffbbf24;

    private final LiveActivity ui;
    private final Handler clock = new Handler(Looper.getMainLooper());
    private final TextPaint titleHalo = new TextPaint(Paint.ANTI_ALIAS_FLAG);
    private final TextPaint titleTight = new TextPaint(Paint.ANTI_ALIAS_FLAG);
    private final TextPaint subHalo = new TextPaint(Paint.ANTI_ALIAS_FLAG);
    private final TextPaint subTight = new TextPaint(Paint.ANTI_ALIAS_FLAG);
    private final Paint barHalo = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint barTight = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint barTrack = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint barFill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint spinnerShadow = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint spinnerStroke = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF rect = new RectF();

    private Phase phase = Phase.HIDDEN;
    private LaunchMode mode = LaunchMode.CHANNEL_SWITCH;
    private Stage stage = Stage.CONNECTING;
    private String engineName = "TVEngine";
    private String retryHint;
    private String terminalTitle = "";
    private String terminalMessage = "";
    private ProgramInfo program;
    private boolean isSlow;
    private boolean offline;
    private boolean alignRight;
    private boolean progressVisible;
    private boolean sessionActive;
    private long startMs;
    private float spinnerAngle;
    private SourceCaptions timingSource;
    private long programDeadlineMs;
    private ValueAnimator spinnerAnim;
    private long lastSpinnerDrawMs;
    private long elapsedTenths = -1;
    private java.util.Locale elapsedLocale;
    private String elapsedLabel;

    private final Runnable elapsedTick = new Runnable() {
        @Override public void run() {
            if (phase != Phase.LOADING) return;
            updateOffline();
            invalidate();
            clock.postDelayed(this, 200L);
        }
    };

    private final Runnable showLoadingTask = () -> {
        if (!sessionActive) return;
        progressVisible = true;
        phase = Phase.LOADING;
        startSpinning();
        restartSlowTimer();
        clock.removeCallbacks(elapsedTick);
        clock.postDelayed(elapsedTick, 200L);
        setHudVisible(true);
        invalidate();
    };

    private final Runnable slowTask = () -> {
        if (phase == Phase.LOADING && !mode.isTranslation()) {
            isSlow = true;
            invalidate();
        }
    };

    private final Runnable translationPoll = new Runnable() {
        @Override public void run() {
            if (!sessionActive || !mode.isTranslation() || timingSource == null) return;
            SourceCaptions.Timing timing = timingSource.translationTiming();
            if (timing != null) {
                Stage next = !timing.hasAudio ? Stage.CACHE
                        : !timing.subtitlesReady ? Stage.SUBTITLES
                        : Stage.PICTURE;
                if (stage != next) {
                    stage = next;
                    invalidate();
                }
            }
            clock.postDelayed(this, 250L);
        }
    };

    private final Runnable hideProgram = () -> {
        programDeadlineMs = 0;
        phase = Phase.HIDDEN;
        stopSpinning();
        setHudVisible(false);
    };

    private boolean hudShown;

    private void setHudVisible(boolean visible) {
        if (visible) {
            boolean wasShown = hudShown;
            hudShown = true;
            animate().cancel();
            setVisibility(VISIBLE);
            if (!wasShown && ValueAnimator.areAnimatorsEnabled()) {
                setAlpha(0f);
                animate().alpha(1f).setDuration(180)
                        .setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
            } else {
                setAlpha(1f);
            }
        } else {
            boolean wasShown = hudShown;
            hudShown = false;
            animate().cancel();
            if (wasShown && getVisibility() == VISIBLE && ValueAnimator.areAnimatorsEnabled()) {
                animate().alpha(0f).setDuration(180)
                        .setInterpolator(new android.view.animation.DecelerateInterpolator())
                        .withEndAction(() -> {
                            if (!hudShown) {
                                setVisibility(GONE);
                                setAlpha(1f);
                            }
                        }).start();
            } else {
                setAlpha(1f);
                setVisibility(GONE);
            }
        }
    }

    PlaybackHudView(LiveActivity ui) {
        super(ui);
        this.ui = ui;
        setFocusable(false);
        setClickable(false);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        setVisibility(GONE);

        float d = getResources().getDisplayMetrics().density;
        Typeface bold = Typeface.create("sans-serif-medium", Typeface.BOLD);
        Typeface medium = Typeface.create("sans-serif-medium", Typeface.NORMAL);

        configureTextPaint(titleHalo, 26 * d, bold, Color.WHITE, 5.5f * d, 0, 1.5f * d, 0x8c000000);
        configureTextPaint(titleTight, 26 * d, bold, Color.WHITE, 1.3f * d, 0, 0.8f * d, 0xe0000000);
        configureTextPaint(subHalo, 18 * d, medium, Color.WHITE, 4.5f * d, 0, 1.2f * d, 0x8c000000);
        configureTextPaint(subTight, 18 * d, medium, Color.WHITE, 1.1f * d, 0, 0.6f * d, 0xe0000000);
        subHalo.setFontFeatureSettings("tnum");
        subTight.setFontFeatureSettings("tnum");

        barHalo.setColor(0x85000000);
        barHalo.setMaskFilter(new BlurMaskFilter(4.5f * d, BlurMaskFilter.Blur.NORMAL));
        barTight.setColor(0xc8000000);
        barTight.setMaskFilter(new BlurMaskFilter(1.2f * d, BlurMaskFilter.Blur.NORMAL));
        barTrack.setColor(0x59ffffff);
        barFill.setColor(Color.WHITE);

        spinnerShadow.setStyle(Paint.Style.STROKE);
        spinnerShadow.setStrokeCap(Paint.Cap.ROUND);
        spinnerShadow.setColor(0xa6000000);
        spinnerShadow.setStrokeWidth(3.0f * d);

        spinnerStroke.setStyle(Paint.Style.STROKE);
        spinnerStroke.setStrokeCap(Paint.Cap.ROUND);
        spinnerStroke.setColor(Color.WHITE);
        spinnerStroke.setStrokeWidth(1.8f * d);
    }

    private static void configureTextPaint(TextPaint p, float sizePx, Typeface tf, int color,
                                           float radius, float dx, float dy, int shadowColor) {
        p.setTextSize(sizePx);
        p.setTypeface(tf);
        p.setColor(color);
        p.setShadowLayer(radius, dx, dy, shadowColor);
    }

    void beginSession(LaunchMode launchMode, String engine, ProgramInfo info, boolean immediate) {
        cancelTimers();
        programDeadlineMs = 0;
        timingSource = null;
        mode = launchMode;
        engineName = engine != null && !engine.isEmpty() ? engine : "TVEngine";
        program = info;
        stage = launchMode == LaunchMode.COLD_START ? Stage.CATALOGUE
                : launchMode.isTranslation() ? Stage.CACHE : Stage.CONNECTING;
        retryHint = null;
        isSlow = false;
        sessionActive = true;
        startMs = SystemClock.elapsedRealtime();
        updateOffline();

        if (immediate) {
            showLoadingTask.run();
        } else {
            progressVisible = false;
            phase = Phase.HIDDEN;
            stopSpinning();
            setHudVisible(false);
            clock.postDelayed(showLoadingTask, ANTI_FLICKER_MS);
        }
    }

    void enterSpeechModelWait(String modelName, String engine) {
        String label = modelName != null && !modelName.isEmpty() ? modelName
                : (engine != null && !engine.isEmpty() ? engine : "TVEngine");
        engineName = label;
        if (!sessionActive || stage != Stage.SPEECH_MODEL) {
            cancelTimers();
            programDeadlineMs = 0;
            timingSource = null;
            mode = LaunchMode.TRANSLATION;
            stage = Stage.SPEECH_MODEL;
            retryHint = null;
            isSlow = false;
            sessionActive = true;
            startMs = SystemClock.elapsedRealtime();
            progressVisible = true;
            phase = Phase.LOADING;
            startSpinning();
            clock.removeCallbacks(elapsedTick);
            clock.postDelayed(elapsedTick, 200L);
            setHudVisible(true);
        }
        invalidate();
    }

    void enterTranslationMode(SourceCaptions captions, String engine, boolean followsChannelLoad) {
        if (engine != null && !engine.isEmpty()) engineName = engine;
        boolean cold = mode == LaunchMode.COLD_START || mode == LaunchMode.COLD_START_THEN_TRANSLATION;
        LaunchMode nextMode = followsChannelLoad
                ? cold ? LaunchMode.COLD_START_THEN_TRANSLATION : LaunchMode.CHANNEL_THEN_TRANSLATION
                : LaunchMode.TRANSLATION;
        if (!sessionActive || mode != nextMode) {
            boolean continuesChannelLoad = followsChannelLoad && programDeadlineMs != 0;
            programDeadlineMs = 0;
            clock.removeCallbacks(hideProgram);
            if (!sessionActive && !continuesChannelLoad) startMs = SystemClock.elapsedRealtime();
            mode = nextMode;
            stage = Stage.CACHE;
            retryHint = null;
            isSlow = false;
            sessionActive = true;
            clock.removeCallbacks(showLoadingTask);
            if (!followsChannelLoad && !progressVisible) {
                phase = Phase.HIDDEN;
                stopSpinning();
                setHudVisible(false);
                clock.postDelayed(showLoadingTask, TRANSLATION_GRACE_MS);
            } else {
                progressVisible = true;
                phase = Phase.LOADING;
                startSpinning();
                clock.removeCallbacks(elapsedTick);
                clock.postDelayed(elapsedTick, 200L);
                setHudVisible(true);
                invalidate();
            }
        }
        if (timingSource != captions) {
            timingSource = captions;
            clock.removeCallbacks(translationPoll);
            clock.post(translationPoll);
        }
    }

    void dismissTranslationHold() {
        if (mode != LaunchMode.TRANSLATION) return;
        cancelTimers();
        sessionActive = false;
        progressVisible = false;
        timingSource = null;
        phase = Phase.HIDDEN;
        stopSpinning();
        setHudVisible(false);
    }

    void prepareCatalogue(String engine) {
        if (!sessionActive && phase != Phase.FAILED) beginSession(LaunchMode.COLD_START, engine, null, true);
    }

    void beginChannel(LaunchMode launchMode, String engine) {
        if (sessionActive && mode == LaunchMode.COLD_START && stage == Stage.CATALOGUE) {
            updateStage(Stage.CONNECTING, launchMode, engine);
        } else {
            beginSession(launchMode, engine, null, false);
        }
    }

    void updateStage(Stage next, LaunchMode launchMode, String engine) {
        updateProgress(next, launchMode, engine, null);
    }

    void updateRetry(String hint, LaunchMode launchMode, String engine) {
        updateProgress(Stage.CONNECTING, launchMode, engine, hint);
    }

    private void updateProgress(Stage next, LaunchMode launchMode, String engine, String hint) {
        if (engine != null && !engine.isEmpty()) engineName = engine;
        if (!sessionActive) beginSession(launchMode, engineName, program, false);
        if (mode.isTranslation()) {
            clock.removeCallbacks(translationPoll);
            timingSource = null;
            mode = launchMode;
        }
        if (stage != next || !java.util.Objects.equals(retryHint, hint)) {
            stage = next;
            retryHint = hint;
            isSlow = false;
            if (progressVisible) restartSlowTimer();
        }
        if (progressVisible) invalidate();
    }

    void updateProgram(ProgramInfo info) {
        program = info;
        if (phase == Phase.LOADING) invalidate();
        if (SystemClock.elapsedRealtime() < programDeadlineMs) showProgramOrHide();
    }

    void onFirstFrameRendered() {
        if (!sessionActive) return;
        cancelTimers();
        sessionActive = false;
        progressVisible = false;
        timingSource = null;
        stopSpinning();

        programDeadlineMs = SystemClock.elapsedRealtime() + PROGRAM_STAY_MS;
        showProgramOrHide();
        clock.postDelayed(hideProgram, PROGRAM_STAY_MS);
    }

    void onFailed(String title, String message) {
        showTerminal(Phase.FAILED, title, message);
    }

    void onNeutral(String title) {
        showTerminal(Phase.NEUTRAL, title, "");
    }

    private void showTerminal(Phase terminal, String title, String message) {
        cancelTimers();
        programDeadlineMs = 0;
        sessionActive = false;
        progressVisible = true;
        timingSource = null;
        stopSpinning();
        terminalTitle = title;
        terminalMessage = message;
        phase = terminal;
        setHudVisible(true);
        invalidate();
    }

    void dismiss() {
        cancelTimers();
        programDeadlineMs = 0;
        sessionActive = false;
        progressVisible = false;
        timingSource = null;
        stopSpinning();
        phase = Phase.HIDDEN;
        setHudVisible(false);
    }

    private void showProgramOrHide() {
        if (program == null) {
            phase = Phase.HIDDEN;
            setHudVisible(false);
            return;
        }
        phase = Phase.SHOWING_PROGRAM;
        setHudVisible(true);
        invalidate();
    }

    private void restartSlowTimer() {
        clock.removeCallbacks(slowTask);
        clock.postDelayed(slowTask, SLOW_THRESHOLD_MS);
    }

    private void cancelTimers() {
        clock.removeCallbacks(showLoadingTask);
        clock.removeCallbacks(elapsedTick);
        clock.removeCallbacks(slowTask);
        clock.removeCallbacks(translationPoll);
        clock.removeCallbacks(hideProgram);
    }

    private void startSpinning() {
        if (spinnerAnim != null && spinnerAnim.isRunning()) return;
        lastSpinnerDrawMs = 0;
        spinnerAnim = ValueAnimator.ofFloat(0f, 360f);
        spinnerAnim.setDuration(850L);
        spinnerAnim.setRepeatCount(ValueAnimator.INFINITE);
        spinnerAnim.setInterpolator(new LinearInterpolator());
        spinnerAnim.addUpdateListener(a -> {
            spinnerAngle = (float) a.getAnimatedValue();
            long now = SystemClock.uptimeMillis();
            // This arc shares a Canvas with the labels and progress bar.
            if (phase == Phase.LOADING && now - lastSpinnerDrawMs >= 32) {
                lastSpinnerDrawMs = now;
                invalidate();
            }
        });
        spinnerAnim.start();
    }

    private void stopSpinning() {
        if (spinnerAnim != null) {
            spinnerAnim.cancel();
            spinnerAnim = null;
        }
    }

    @SuppressWarnings("deprecation")
    private void updateOffline() {
        ConnectivityManager cm = (ConnectivityManager) ui.getSystemService(Context.CONNECTIVITY_SERVICE);
        if (cm == null) {
            offline = false;
        } else if (android.os.Build.VERSION.SDK_INT >= 23) {
            offline = cm.getActiveNetwork() == null;
        } else {
            android.net.NetworkInfo info = cm.getActiveNetworkInfo();
            offline = info == null || !info.isConnected();
        }
    }

    @Override protected void onDetachedFromWindow() {
        dismiss();
        super.onDetachedFromWindow();
    }

    private int screenEdge;

    void setAlignRight(boolean value) {
        if (alignRight == value) return;
        alignRight = value;
        invalidate();
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        super.onMeasure(widthSpec, heightSpec);
        screenEdge = TvScreenInsets.edge(this, getMeasuredWidth(), getMeasuredHeight());
    }

    @Override protected void onDraw(Canvas canvas) {
        if (phase == Phase.HIDDEN) return;
        float d = getResources().getDisplayMetrics().density;
        float rightEdge = getWidth() - screenEdge;
        float available = alignRight
                ? Math.max(0, getWidth() / 2f - screenEdge - 16f * d)
                : Math.max(0, getWidth() - 2 * screenEdge);
        float barWidth = Math.min(280f * d, available);
        float x = alignRight ? rightEdge - barWidth : screenEdge;
        float barHeight = 3.5f * d;
        float gap = 4f * d;
        float bottomY = getHeight() - screenEdge;
        float barTop = bottomY - barHeight;
        float subBaseline = barTop - 10f * d;
        float titleBaseline = subBaseline - 22f * d;

        String primary;
        String secondary;
        int subColor = Color.WHITE;
        boolean drawSpinner = false;
        String stageLabel = ui.getString(stage.label);
        int activeStep = stage.step(mode);

        switch (phase) {
            case LOADING: {
                long elapsedMs = Math.max(0L, SystemClock.elapsedRealtime() - startMs);
                long tenths = (elapsedMs + 50) / 100;
                java.util.Locale locale = ui.interfaceLocale();
                if (elapsedTenths != tenths || !locale.equals(elapsedLocale)) {
                    elapsedTenths = tenths;
                    elapsedLocale = locale;
                    elapsedLabel = String.format(locale, "%.1fs", tenths / 10.0);
                }
                String elapsedStr = elapsedLabel;
                String progress = activeStep + "/" + mode.totalSteps + " \u00b7 " + elapsedStr;
                primary = stage == Stage.SPEECH_MODEL ? stageLabel
                        : retryHint != null ? retryHint : program != null ? program.title : stageLabel;
                if (stage == Stage.SPEECH_MODEL) {
                    secondary = engineName + " \u00b7 " + elapsedStr;
                } else if (offline) {
                    secondary = ui.getString(R.string.playback_network_offline) + " \u00b7 " + elapsedStr;
                } else if (retryHint != null) {
                    secondary = engineName + " \u00b7 " + elapsedStr;
                } else if (isSlow && stage == Stage.CONNECTING) {
                    secondary = ui.getString(R.string.playback_waiting_for_response) + " \u00b7 " + progress;
                } else if (program != null) {
                    secondary = stageLabel + " \u00b7 " + progress;
                } else {
                    secondary = engineName + " \u00b7 " + progress;
                }
                drawSpinner = true;
                break;
            }
            case SHOWING_PROGRAM:
                if (program == null || SystemClock.elapsedRealtime() >= programDeadlineMs) return;
                primary = program.title;
                secondary = "";
                titleBaseline = bottomY - titleTight.descent();
                break;
            case NEUTRAL:
                primary = terminalTitle;
                secondary = "";
                titleBaseline = bottomY - titleTight.descent();
                break;
            case FAILED:
                primary = terminalTitle;
                secondary = terminalMessage;
                subColor = AMBER;
                break;
            default:
                return;
        }

        // 1. Primary title with dual soft shadow
        float textWidth = phase == Phase.FAILED || phase == Phase.NEUTRAL || (phase == Phase.LOADING && retryHint != null)
                ? available : Math.min(available, barWidth + 80f * d);
        CharSequence clippedTitle = TextUtils.ellipsize(primary, titleTight, textWidth, TextUtils.TruncateAt.END);
        float titleX = alignRight
                ? rightEdge - titleTight.measureText(clippedTitle, 0, clippedTitle.length())
                : x;
        canvas.drawText(clippedTitle, 0, clippedTitle.length(), titleX, titleBaseline, titleHalo);
        canvas.drawText(clippedTitle, 0, clippedTitle.length(), titleX, titleBaseline, titleTight);

        if (phase == Phase.SHOWING_PROGRAM || phase == Phase.NEUTRAL) return;

        // 2. Spinner + secondary line with dual soft shadow
        float spinSize = 12f * d;
        float spinGap = 7.5f * d;
        float maxSubWidth = Math.max(0, textWidth - (drawSpinner ? spinSize + spinGap : 0));
        CharSequence clippedSub = TextUtils.ellipsize(secondary, subTight, maxSubWidth, TextUtils.TruncateAt.END);
        float subTextWidth = subTight.measureText(clippedSub, 0, clippedSub.length());
        float subStartX = alignRight
                ? rightEdge - subTextWidth - (drawSpinner ? spinSize + spinGap : 0)
                : x;
        float subX = subStartX;
        if (drawSpinner) {
            float spinTop = subBaseline - spinSize + 1.5f * d;
            rect.set(subStartX, spinTop, subStartX + spinSize, spinTop + spinSize);
            canvas.drawArc(rect, spinnerAngle - 90f, 260f, false, spinnerShadow);
            canvas.drawArc(rect, spinnerAngle - 90f, 260f, false, spinnerStroke);
            subX = subStartX + spinSize + spinGap;
        }
        subHalo.setColor(subColor);
        subTight.setColor(subColor);
        canvas.drawText(clippedSub, 0, clippedSub.length(), subX, subBaseline, subHalo);
        canvas.drawText(clippedSub, 0, clippedSub.length(), subX, subBaseline, subTight);

        // 3. Only completed steps are filled. The spinner marks work in progress.
        float r = barHeight / 2f;
        barFill.setColor(Color.WHITE);
        int total = mode.totalSteps;
        float segWidth = (barWidth - gap * (total - 1)) / total;
        for (int i = 1; i <= total; i++) {
            boolean active = i == activeStep;
            float segX = x + (i - 1) * (segWidth + gap);
            drawBar(canvas, segX, barTop, segWidth, barHeight, r, i < activeStep, active, d);
        }
    }

    private void drawBar(Canvas canvas, float x, float y, float w, float h, float r, boolean filled, boolean active, float d) {
        rect.set(x, y + 1.0f * d, x + w, y + h + 1.0f * d);
        canvas.drawRoundRect(rect, r, r, barHalo);
        rect.set(x, y + 0.5f * d, x + w, y + h + 0.5f * d);
        canvas.drawRoundRect(rect, r, r, barTight);
        rect.set(x, y, x + w, y + h);
        barTrack.setColor(active && phase == Phase.FAILED ? AMBER : Color.WHITE);
        barTrack.setAlpha(active ? 166 : 77);
        canvas.drawRoundRect(rect, r, r, barTrack);
        if (filled) {
            canvas.drawRoundRect(rect, r, r, barFill);
        }
    }
}
