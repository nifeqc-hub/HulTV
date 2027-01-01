package local.beck.iptv;

import tve.engine.android.TVEnginePlayer;
import android.os.Build;
import android.os.Handler;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.function.BooleanSupplier;
import org.json.JSONArray;
import org.json.JSONObject;

final class CaptionOverlayRenderer {
    private static final String LOG_TAG = "IPTV.Caption";

    private final ViewGroup stage;
    private final CaptionStyle style;
    private final Handler main;
    private final Runnable onPresentationChanged;
    private final LinearLayout overlay;
    // At most two blocks, scoped to this selection. Keep the original view
    // attached when a translation replaces its reserved second block.
    private final TextView[] blocks = new TextView[2];

    private boolean reservesTranslation;
    private String drawn = "";
    private JSONArray rows;
    private boolean lifted;

    private long shownTranslation;
    private long nativeCueStartedAtMs;
    private long shownSpeechStart = Long.MIN_VALUE;
    private long shownSpeechUntil = Long.MIN_VALUE;
    private long presentationPtsUs = Long.MIN_VALUE;
    private long presentationTranslation;
    private long presentationSequence;
    private int visibleCaptionRows;
    private boolean presentationVisible;
    private long lastDroppedSpeechOnset = Long.MIN_VALUE;
    private long lastLoggedTranslationId = -1;
    private TVEnginePlayer activeEngine;
    private JSONObject activeBinding;
    private JSONObject firstTranslatedFrameBinding;
    private ViewTreeObserver presentationObserver;
    private final ViewTreeObserver.OnPreDrawListener presentationDraw = () -> {
        cancelPresentationDraw();
        measureCaptionFrame();
        return true;
    };
    private Long displayedCaptionErrorUs;

    CaptionOverlayRenderer(ViewGroup stage, CaptionStyle style, Handler main,
                           BooleanSupplier isTop, BooleanSupplier isReverse,
                           Runnable onPresentationChanged) {
        this.stage = stage;
        this.style = style;
        this.main = main;
        this.onPresentationChanged = onPresentationChanged;
        overlay = new LinearLayout(stage.getContext());
        overlay.setOrientation(LinearLayout.VERTICAL);
        overlay.setGravity(Gravity.CENTER_HORIZONTAL);
        overlay.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        stage.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            if (rows != null && (r - l != or - ol || b - t != ob - ot)) {
                render(isTop.getAsBoolean(), isReverse.getAsBoolean());
            }
        });
    }

    private static void logInfo(String msg) {
        android.util.Log.i(LOG_TAG, msg);
        AppLogStore.record("CAPTION", msg);
    }

    private static void logWarn(String msg) {
        android.util.Log.w(LOG_TAG, msg);
        AppLogStore.triggerIncident("CAPTION", msg);
    }

    void resetLogTracking() {
        lastDroppedSpeechOnset = Long.MIN_VALUE;
        lastLoggedTranslationId = -1;
    }

    Long displayedCaptionErrorUs() {
        return displayedCaptionErrorUs;
    }

    private void setDisplayedCaptionErrorUs(Long value) {
        if (java.util.Objects.equals(displayedCaptionErrorUs, value)) return;
        displayedCaptionErrorUs = value;
        onPresentationChanged.run();
    }

    void onPositionFlipped(boolean top, boolean reverse) {
        if (reservesTranslation) render(top, reverse);
        else place(top);
    }

    void lifted(boolean value, boolean top) {
        if (value == lifted) return;
        lifted = value;
        place(top);
    }

    void refreshStyle(boolean top, boolean reverse) {
        overlay.removeAllViews();
        if (rows != null) render(top, reverse);
    }

    void reset() {
        nativeCueStartedAtMs = 0;
        activeEngine = null;
        activeBinding = null;
        firstTranslatedFrameBinding = null;
        clearView();
        overlay.removeAllViews();
        java.util.Arrays.fill(blocks, null);
    }

    private void cancelPresentationDraw() {
        if (presentationObserver != null && presentationObserver.isAlive()) {
            presentationObserver.removeOnPreDrawListener(presentationDraw);
        }
        presentationObserver = null;
    }

    private void measureCaptionFrame() {
        if (!presentationVisible || Build.VERSION.SDK_INT < 29 || activeEngine == null || activeBinding == null
                || !overlay.isHardwareAccelerated() || !overlay.isShown()) return;
        long sequence = presentationSequence;
        long expected = presentationPtsUs;
        long ticket = presentationTranslation;
        TVEnginePlayer player = activeEngine;
        JSONObject key = activeBinding;
        overlay.getViewTreeObserver().registerFrameCommitCallback(() -> {
            long committedNs = System.nanoTime();
            main.post(() -> {
                if (sequence != presentationSequence || activeEngine != player
                        || activeBinding != key || !overlay.isShown()) return;
                tve.engine.android.TVERenderClockSnapshot clock = player.currentRenderClock();
                if (clock.isPlaying() && key.optLong("epoch") == clock.getSessionId()
                        && key.optLong("source_revision") == clock.getSourceRevision()) {
                    long sinceCommitUs = Math.round((clock.getHostUptimeNs() - committedNs)
                            * (double) clock.getRate() / 1_000);
                    long clockErrorUs = clock.getRenderTimeUs() - sinceCommitUs - expected;
                    setDisplayedCaptionErrorUs(clockErrorUs);
                    if (ticket > 0 && firstTranslatedFrameBinding != key) {
                        firstTranslatedFrameBinding = key;
                        logInfo("first_translation_frame attempt=" + key.optLong("attempt")
                                + " gen=" + key.optLong("session")
                                + " rev=" + clock.getSourceRevision() + " tid=" + ticket
                                + " monoMs=" + committedNs / 1_000_000L
                                + " expectedUs=" + expected + " clockErrorUs=" + clockErrorUs);
                    }
                }
            });
        });
    }

    void beginNativeCue(boolean hasText) {
        nativeCueStartedAtMs = hasText ? android.os.SystemClock.elapsedRealtime() : 0;
        clearView();
    }

    private boolean mayKeepSpeech() {
        if (shownSpeechUntil == Long.MIN_VALUE || activeEngine == null || activeBinding == null
                || activeEngine.getState() != TVEnginePlayer.State.PLAYING
                || activeEngine.getSessionGeneration() != activeBinding.optLong("session")) return false;
        tve.engine.android.TVERenderClockSnapshot clock = activeEngine.currentRenderClock();
        return clock.isPlaying() && clock.getSessionId() == activeBinding.optLong("epoch")
                && clock.getSourceRevision() == activeBinding.optLong("source_revision")
                && clock.getRenderTimeUs() < shownSpeechUntil;
    }

    void display(JSONObject output, TVEnginePlayer engine, JSONObject binding,
                 CaptionTranslation translation, boolean top, boolean reverse) {
        if (activeEngine != engine || activeBinding != binding) shownSpeechUntil = Long.MIN_VALUE;
        activeEngine = engine;
        activeBinding = binding;
        if (output == null) { clearView(); return; }
        if (output == SpeechCaptions.RECHECK_DISPLAY) {
            if (shownSpeechUntil != Long.MIN_VALUE && !mayKeepSpeech()) clearView();
            return;
        }
        if (!translation.accept(output)) return;
        if (output.has("translation_job") && engine != null) {
            block(0);
            if (translation.bilingual()) block(1);
        }
        JSONArray lines = output.optJSONArray("rows");
        if (lines == null || lines.length() == 0) {
            if (!mayKeepSpeech()) clearView();
            return;
        }
        long id = output.optLong("translation_id", output.optLong("translation_native_id"));
        if (id != 0 && shownTranslation != id) {
            // The main looper may be late even when the core accepted the reply.
            boolean missed = false;
            if (engine != null && output.has("translation_start_by")) {
                tve.engine.android.TVERenderClockSnapshot now = engine.currentRenderClock();
                long limitUs = output.optLong("translation_start_by");
                missed = !now.isPlaying() || now.getRenderTimeUs() > limitUs;
                if (missed) logWarn("missed_window id=" + id + " playing=" + now.isPlaying()
                        + " clock_ms=" + (now.getRenderTimeUs() / 1_000L) + " limit_ms=" + (limitUs / 1_000L));
            } else if (nativeCueStartedAtMs != 0) {
                // MediaPlayer does not supply an end time. Match the tvOS
                // admission limit without delaying the original caption.
                missed = android.os.SystemClock.elapsedRealtime() - nativeCueStartedAtMs > 800;
            }
            if (missed) {
                if (output.has("speech_start_us")) {
                    lines = new JSONArray();
                } else {
                    lines.remove(lines.length() - 1);
                    JSONObject original = output.optJSONObject("translation_original");
                    if (lines.length() == 0 && original != null) lines.put(original);
                }
                if (lines.length() == 0) {
                    if (!mayKeepSpeech()) clearView();
                    return;
                }
                id = 0;
            }
        }
        long speechStart = output.optLong("speech_start_us", Long.MIN_VALUE);
        if (speechStart != Long.MIN_VALUE && engine != null && lines.length() > 0) {
            tve.engine.android.TVERenderClockSnapshot clock = engine.currentRenderClock();
            long now = clock.getRenderTimeUs();
            long startBy = output.optLong("speech_start_by_us", speechStart + 800_000L);
            long end = output.optLong("speech_visible_until_us", Long.MAX_VALUE);
            if (clock.isPlaying() && now >= speechStart && now < end
                    && (shownSpeechStart == speechStart || now <= startBy)) {
                shownSpeechStart = speechStart;
            } else {
                // The clock polls again at onset. Waiting is not a dropped cue.
                if (now >= speechStart && lastDroppedSpeechOnset != speechStart) {
                    lastDroppedSpeechOnset = speechStart;
                    String reason = !clock.isPlaying() ? "not_playing"
                            : now >= end ? "expired_end" : "late_start_by";
                    JSONObject cue = output.optJSONObject("visible");
                    logWarn("speech_drop stage=renderer reason=" + reason
                            + " epoch=" + clock.getSessionId() + " rev=" + clock.getSourceRevision()
                            + " cue_id=" + (cue != null ? cue.optLong("id") : -1)
                            + " cue_revision=" + (cue != null ? cue.optLong("revision") : -1)
                            + " clock_us=" + now + " start_us=" + speechStart + " start_by_us=" + startBy
                            + " end_us=" + output.optLong("speech_end_us", -1)
                            + " deadline_us=" + (end == Long.MAX_VALUE ? -1L : end));
                }
                if (!mayKeepSpeech()) clearView();
                return;
            }
        } else {
            shownSpeechStart = Long.MIN_VALUE;
        }
        shownTranslation = id;
        shownSpeechUntil = output.optLong("speech_natural_until_us", Long.MIN_VALUE);
        long expected = engine != null
                ? output.optLong("caption_presentation_us", Long.MIN_VALUE) : Long.MIN_VALUE;
        boolean newPresentation = presentationPtsUs != expected || presentationTranslation != id;
        if (newPresentation) {
            cancelPresentationDraw();
            presentationPtsUs = expected;
            presentationTranslation = id;
            presentationSequence++;
            setDisplayedCaptionErrorUs(null);
        }
        boolean reserve = output.optInt("reserved_rows") == 2;
        String next = lines.toString();
        if (reservesTranslation != reserve || !drawn.equals(next)) {
            boolean wasEmpty = drawn.isEmpty();
            drawn = next;
            reservesTranslation = reserve;
            rows = lines;
            render(top, reverse);
            if (presentationVisible && (wasEmpty || id != lastLoggedTranslationId)) {
                lastLoggedTranslationId = id;
                long clockMs = engine != null ? engine.currentRenderClock().getRenderTimeUs() / 1_000L : -1L;
                logInfo("show rows=" + visibleCaptionRows + " tid=" + id
                        + " onset_ms=" + (speechStart == Long.MIN_VALUE ? -1L : speechStart / 1_000L)
                        + " clock_ms=" + clockMs);
            }
        }
        if (newPresentation && presentationVisible && presentationPtsUs != Long.MIN_VALUE && overlay.isAttachedToWindow()) {
            // Register before drawing so the callback belongs to the frame with this subtitle.
            presentationObserver = overlay.getViewTreeObserver();
            presentationObserver.addOnPreDrawListener(presentationDraw);
            overlay.invalidate();
        }
    }

    void clearView() {
        visibleCaptionRows = 0;
        presentationVisible = false;
        shownTranslation = 0;
        shownSpeechStart = Long.MIN_VALUE;
        shownSpeechUntil = Long.MIN_VALUE;
        presentationPtsUs = Long.MIN_VALUE;
        presentationTranslation = 0;
        presentationSequence++;
        cancelPresentationDraw();
        setDisplayedCaptionErrorUs(null);
        if (rows == null && overlay.getParent() == null) return;
        drawn = "";
        reservesTranslation = false;
        rows = null;
        if (overlay.getParent() == stage) stage.removeView(overlay);
        for (int i = 0; i < overlay.getChildCount(); i++) {
            ((TextView) overlay.getChildAt(i)).setText(null);
        }
    }

    private void place(boolean top) {
        if (overlay.getParent() != stage) return;
        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(-2, -2,
                Gravity.CENTER_HORIZONTAL | (top ? Gravity.TOP : Gravity.BOTTOM));
        lp.topMargin = lp.bottomMargin = Math.round(stage.getHeight() * (lifted ? .21f : .065f));
        overlay.setLayoutParams(lp);
    }

    private TextView block(int i) {
        if (blocks[i] == null) {
            blocks[i] = style.createLine(stage.getContext());
            blocks[i].setHorizontallyScrolling(true);
        }
        return blocks[i];
    }

    private void render(boolean top, boolean reverse) {
        if (rows == null || rows.length() == 0 || rows.length() > blocks.length) { clearView(); return; }
        int width = (int) (stage.getWidth() * .86f);
        visibleCaptionRows = 0;
        presentationVisible = false;
        int used = 0;
        // Reserve the translated block only on the side that would move
        // the original. Never paint a plate behind an empty placeholder.
        boolean reserveSpace = reservesTranslation && (top == reverse);
        int count = reserveSpace ? 2 : rows.length();
        for (int slot = 0; slot < count; ++slot) {
            int i = reverse ? count - 1 - slot : slot;
            boolean reserve = reserveSpace && i == 1;
            JSONObject row = width > 0 ? rows.optJSONObject(i) : null;
            TextView view = block(used);
            style.apply(view, stage.getHeight());
            String lines = row == null ? null : wrap(row, view, width);
            if (lines == null && !reserve) continue;
            if (lines == null) {
                view.setVisibility(View.INVISIBLE);
                view.setText(" \n \n ");
            } else {
                visibleCaptionRows++;
                if (i == rows.length() - 1) presentationVisible = true;
                view.setVisibility(View.VISIBLE);
                if (!android.text.TextUtils.equals(view.getText(), lines)) view.setText(lines);
            }
            if (view.getParent() == null) style.addLine(overlay, view);
            int unused = reserve && lines != null ? 3 - lines.split("\n").length : 0;
            LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) view.getLayoutParams();
            int margin = unused * view.getLineHeight();
            int gap = style.lineGap(view, used);
            int above = gap + (reverse ? margin : 0), below = reverse ? 0 : margin;
            if (lp.topMargin != above || lp.bottomMargin != below) {
                lp.topMargin = above;
                lp.bottomMargin = below;
                view.setLayoutParams(lp);
            }
            used++;
        }
        while (overlay.getChildCount() > used) {
            int last = overlay.getChildCount() - 1;
            overlay.removeViewAt(last);
            blocks[last].setText(null);
        }
        // Hidden spacing blocks never count as a presented caption. Keep the
        // current rows available for the next stage layout or text-size change.
        if (!presentationVisible) {
            cancelPresentationDraw();
            presentationSequence++;
            setDisplayedCaptionErrorUs(null);
        }
        if (width > 0 && visibleCaptionRows < rows.length()) {
            logWarn("layout_hidden count=" + (rows.length() - visibleCaptionRows)
                    + " width=" + width + " tid=" + shownTranslation);
        }
        if (visibleCaptionRows == 0) {
            if (overlay.getParent() == stage) stage.removeView(overlay);
            return;
        }
        if (overlay.getParent() == null) stage.addView(overlay);
        place(top);
    }

    private static int greedyBest(String text, JSONArray cuts, TextView view, int width, int start, String suffix) {
        int low = 0;
        while (low < cuts.length() && cuts.optInt(low) <= start) low++;
        int high = cuts.length() + 1;
        int best = -1;
        while (low < high) {
            int mid = (low + high) >>> 1;
            int end = mid == cuts.length() ? text.length() : cuts.optInt(mid);
            if (end <= start || end > text.length()) return -1;
            String value = text.substring(start, end).trim();
            if (view.getPaint().measureText(value + suffix) <= width) {
                if (!value.isEmpty()) best = end;
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        return best;
    }

    // Keep normal wrapping on the core's preferred breaks. Only consult the
    // character iterator for a token wider than the display or a clipped tail.
    private static int clusterEnd(String text, TextView view, int width, int start, String suffix) {
        java.text.BreakIterator glyphs = java.text.BreakIterator.getCharacterInstance(java.util.Locale.ROOT);
        glyphs.setText(text);
        int[] cuts = new int[text.length() - start];
        int count = 0;
        for (int end = glyphs.following(start); end != java.text.BreakIterator.DONE; end = glyphs.next()) {
            if (end < text.length()) {
                // Older Android versions can split emoji sequences around joiners.
                int after = text.codePointAt(end);
                if (after == 0x200d || text.codePointBefore(end) == 0x200d
                        || (after >= 0x1f3fb && after <= 0x1f3ff)) continue;
            }
            cuts[count++] = end;
        }
        int low = 0, high = count, best = -1;
        while (low < high) {
            int mid = (low + high) >>> 1;
            String value = text.substring(start, cuts[mid]).trim();
            if (view.getPaint().measureText(value + suffix) <= width) {
                if (!value.isEmpty()) best = cuts[mid];
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        return best;
    }

    private static boolean fitsGreedy(String text, JSONArray cuts, TextView view, int width, int start, int maxLines) {
        int pos = start;
        for (int line = 0; line < maxLines && pos < text.length(); ++line) {
            int best = greedyBest(text, cuts, view, width, pos, "");
            if (best <= pos) return false;
            pos = best;
        }
        return pos == text.length();
    }

    private static String wrap(JSONObject row, TextView view, int width) {
        String text = row.optString("body");
        JSONArray cuts = row.optJSONArray("utf16");
        if (cuts == null || width <= 0 || text.isEmpty()) return null;
        JSONArray sentences = row.optJSONArray("sentences_utf16");
        StringBuilder lines = new StringBuilder();
        int start = 0;
        for (int line = 0; line < 3 && start < text.length(); ++line) {
            int best = greedyBest(text, cuts, view, width, start, "");
            if (best <= start) best = clusterEnd(text, view, width, start, "");
            if (best <= start) break;
            if (line == 2 && best < text.length()) {
                int clipped = greedyBest(text, cuts, view, width, start, "\u2026");
                if (clipped <= start) clipped = clusterEnd(text, view, width, start, "\u2026");
                lines.append('\n');
                if (clipped > start) lines.append(text.substring(start, clipped).trim()).append('\u2026');
                else lines.append(text.substring(start, best).trim());
                break;
            }
            // Keep complete sentences together on their own line when possible instead
            // of filling the rest of the line with the start of the next sentence.
            if (best < text.length() && sentences != null) {
                int remainingLines = 2 - line;
                if (remainingLines > 0) {
                    for (int i = sentences.length() - 1; i >= 0; --i) {
                        int candidate = sentences.optInt(i, -1);
                        if (candidate == best) break;
                        if (candidate <= start || candidate > best) continue;
                        if (!text.substring(start, candidate).trim().isEmpty()
                                && fitsGreedy(text, cuts, view, width, candidate, remainingLines)) {
                            best = candidate;
                            break;
                        }
                    }
                }
            }
            if (line != 0) lines.append('\n');
            lines.append(text.substring(start, best).trim());
            start = best;
        }
        return lines.length() == 0 ? null : lines.toString();
    }
}
