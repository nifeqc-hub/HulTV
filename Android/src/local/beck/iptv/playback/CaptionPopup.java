package local.beck.iptv;

import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.Locale;

// A single focus island above the invoking control. Language choices replace the two rows.
final class CaptionPopup extends LinearLayout {
    private final LiveActivity ui;
    private final SourceCaptions captions;
    private final Runnable setup;
    private final ArrayList<View> rows = new ArrayList<>();
    private boolean languages;
    boolean translating;
    private TextView statusLine;
    private android.widget.FrameLayout toggleRail;
    private View toggleKnob;
    private boolean toggleActive;
    private TimingRow subtitleTiming;
    private TimingRow audioTiming;
    private final Runnable sampleTiming = new Runnable() {
        @Override public void run() {
            if (audioTiming == null || !isShown() || !ui.isForeground()) return;
            audioTiming.update(captions.audioPresentationErrorUs());
            updateSubtitleTiming();
            postDelayed(this, 1_000);
        }
    };

    private void updateSubtitleTiming() {
        if (subtitleTiming == null || !isShown() || !ui.isForeground()) return;
        subtitleTiming.update(captions.displayedCaptionErrorUs());
    }

    // A new cue invalidates the old reading before the frame commit callback.
    // Retain it across short gaps only in the UI, and never collapse the row.
    private final class TimingRow implements Runnable {
        private final TextView value = label(ui.getString(R.string.caption_timing_no_sample), false);
        private boolean hasReading;

        TimingRow(LinearLayout parent, int title) {
            LinearLayout line = new LinearLayout(ui);
            TextView name = label(ui.getString(title), true);
            name.setLines(1);
            name.setPaddingRelative(0, 0, ui.dp(8), 0);
            value.setLines(1);
            value.setGravity(Gravity.END);
            value.setFontFeatureSettings("tnum");
            line.addView(name, new LayoutParams(-2, -2));
            line.addView(value, new LayoutParams(0, -2, 1));
            parent.addView(line, new LayoutParams(-1, -2));
        }

        void update(Long sample) {
            if (sample == null) {
                if (hasReading) postDelayed(this, 3_000);
                hasReading = false;
                return;
            }
            if (!hasReading) removeCallbacks(this);
            hasReading = true;
            String text = formatTiming(sample);
            if (!TextUtils.equals(value.getText(), text)) value.setText(text);
        }

        @Override public void run() {
            value.setText(R.string.caption_timing_no_sample);
        }
    }

    private String formatTiming(long us) {
        long ms = Math.round(Math.abs(us) / 1_000.0);
        String sign = ms == 0 ? "" : us < 0 ? "−" : "+";
        return sign + (ms < 1_000 ? String.format(Locale.ROOT, "%03d ms", ms)
                : String.format(InterfaceLanguage.primaryLocale(ui.getResources()), "%.3f s", ms / 1_000.0));
    }

    CaptionPopup(LiveActivity ui, SourceCaptions captions, Runnable setup) {
        super(ui);
        this.ui = ui;
        this.captions = captions;
        this.setup = setup;
        setOrientation(VERTICAL);
        int pad = ui.dp(12);
        setPadding(pad,pad,pad,pad);
        setBackground(MenuMaterial.panel(this, 18));
        close();
    }

    void open(boolean translation) {
        if (!(translation ? captions.translationFeatureEnabled() : captions.subtitlesFeatureEnabled())) return;
        translating = translation;
        animate().cancel();
        setVisibility(VISIBLE);
        if (android.animation.ValueAnimator.areAnimatorsEnabled()) {
            setAlpha(0f);
            setTranslationY(ui.dp(10));
            animate().alpha(1f).translationY(0f).setDuration(170)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
        } else {
            setAlpha(1f);
            setTranslationY(0f);
        }
        controls(0);
    }

    void close() {
        clearTiming();
        animate().cancel();
        setAlpha(1f);
        setTranslationY(0f);
        setVisibility(GONE);
        removeAllViews();
        rows.clear();
        languages = false;
    }

    boolean back() {
        if (!languages) return false;
        controls(translating && captions.systemPlayerLacksSpeechTranslation() ? 2 : 1);
        return true;
    }

    boolean returnFromSetup() {
        if (!isShown()) return false;
        controls(canConfigure() ? -1 : 0);
        return true;
    }

    private boolean canConfigure() {
        return translating && !captions.missingSource && !captions.speechFailed()
                && (captions.needsSetup || captions.translation.unavailable);
    }

    private GradientDrawable fill(int color, int radius) {
        GradientDrawable shape = new GradientDrawable();
        shape.setColor(color);
        shape.setCornerRadius(ui.dp(radius));
        return shape;
    }

    private TextView label(String value, boolean strong) {
        TextView text = new TextView(ui);
        text.setText(value);
        text.setTextSize(strong ? 15 : 14);
        text.setTextColor(strong ? MenuMaterial.primaryInk(ui) : MenuMaterial.secondaryInk(ui));
        if (strong) text.setTypeface(Typeface.DEFAULT_BOLD);
        text.setSingleLine(true);
        text.setMaxLines(1);
        text.setEllipsize(TextUtils.TruncateAt.END);
        return text;
    }

    private void header(int title) {
        clearTiming();
        removeAllViews();
        rows.clear();
        TextView heading = label(ui.getString(title),true);
        heading.setTextSize(17);
        heading.setPadding(ui.dp(10),ui.dp(3),ui.dp(10),ui.dp(10));
        addView(heading);
    }

    private LinearLayout scrollBody() {
        ScrollView scroll = new ScrollView(ui);
        scroll.setFocusable(false);
        LinearLayout body = new LinearLayout(ui);
        body.setOrientation(VERTICAL);
        scroll.addView(body, new ScrollView.LayoutParams(-1, -2));
        addView(scroll, new LayoutParams(-1, -2));
        return body;
    }

    private void clearTiming() {
        statusLine = null;
        toggleRail = null;
        toggleKnob = null;
        removeCallbacks(sampleTiming);
        captions.onPresentationChanged = null;
        if (subtitleTiming != null) removeCallbacks(subtitleTiming);
        if (audioTiming != null) removeCallbacks(audioTiming);
        subtitleTiming = audioTiming = null;
    }

    private void addTiming(LinearLayout body) {
        LinearLayout timingRows = new LinearLayout(ui);
        timingRows.setOrientation(VERTICAL);
        timingRows.setPadding(ui.dp(10), ui.dp(4), ui.dp(10), ui.dp(4));
        timingRows.addView(label(ui.getString(R.string.caption_timing_reference), false));
        subtitleTiming = new TimingRow(timingRows, R.string.subtitles);
        audioTiming = new TimingRow(timingRows, R.string.caption_timing_audio);
        body.addView(timingRows, new LayoutParams(-1, -2));
        captions.onPresentationChanged = this::updateSubtitleTiming;
        post(sampleTiming);
    }

    private void row(LinearLayout parent, String title, String value, Boolean toggle, Runnable action) {
        LinearLayout item = new LinearLayout(ui);
        item.setId(View.generateViewId());
        item.setOrientation(HORIZONTAL);
        item.setGravity(Gravity.CENTER_VERTICAL);
        item.setMinimumHeight(ui.dp(44));
        item.setPadding(ui.dp(10),ui.dp(4),ui.dp(10),ui.dp(4));
        item.setFocusable(true);
        item.setFocusableInTouchMode(true);
        item.setOnClickListener(v -> action.run());
        TextView name = label(title,true);
        LayoutParams nameParams = new LayoutParams(0, -2, 1);
        nameParams.setMarginEnd(ui.dp(8));
        item.addView(name, nameParams);
        TextView detail = label(value,false);
        detail.setMaxWidth(ui.dp(165));
        if (toggle != null) {
            android.widget.FrameLayout rail = new android.widget.FrameLayout(ui);
            toggleRail = rail;
            toggleActive = toggle;
            rail.setBackground(fill(toggle ? 0xff30b85a : 0xff85858a,12));
            View knob = toggleKnob = new View(ui);
            knob.setBackground(fill(0xffffffff,10));
            android.widget.FrameLayout.LayoutParams lp = new android.widget.FrameLayout.LayoutParams(
                    ui.dp(18),ui.dp(18),Gravity.CENTER_VERTICAL | (toggle ? Gravity.END : Gravity.START));
            lp.setMargins(ui.dp(2),0,ui.dp(2),0);
            rail.addView(knob,lp);
            item.addView(rail,new LayoutParams(ui.dp(37),ui.dp(22)));
            item.setContentDescription(title + " " + ui.getString(toggle ? R.string.enabled : R.string.disabled));
        } else item.addView(detail);
        item.setOnFocusChangeListener((v,focus) -> {
            v.setBackground(focus ? MenuMaterial.highlight(v, 10) : null);
            name.setTextColor(focus ? MenuMaterial.focusedInk(ui) : MenuMaterial.primaryInk(ui));
            detail.setTextColor(focus ? MenuMaterial.focusedSecondaryInk(ui) : MenuMaterial.secondaryInk(ui));
        });
        rows.add(item);
        parent.addView(item,new LayoutParams(-1,-2));
    }

    private void focus(int index) {
        View target = rows.get(Math.min(rows.size()-1, index));
        target.requestFocus();
        target.post(() -> {
            if (target.hasFocus()) target.requestRectangleOnScreen(
                    new android.graphics.Rect(0,0,target.getWidth(),target.getHeight()),true);
        });
    }

    private int languageTitle() { return translating ? R.string.caption_target : R.string.caption_original; }
    private String selection() { return translating ? captions.target() : captions.source(); }
    private String name(String tag) {
        if ("auto".equals(tag)) return ui.getString(translating ? R.string.caption_follow : R.string.caption_auto);
        if ("zh-Hans".equals(tag)) return ui.getString(R.string.lang_zh_hans);
        if ("zh-Hant".equals(tag)) return ui.getString(R.string.lang_zh_hant);
        if (tag.contains("+")) return tag;
        return Locale.forLanguageTag(tag).getDisplayName(ui.interfaceLocale());
    }

    private void controls(int index) {
        languages = false;
        header(translating ? R.string.caption_translate : R.string.subtitles);
        LinearLayout body = scrollBody();
        boolean active = translating ? captions.translation.active() : captions.standaloneActive();
        row(body,ui.getString(translating ? R.string.caption_enable : R.string.caption_show),"",active,() -> {
            if (toggleActive) {
                captions.stopChannelFeature(translating);
            } else if (translating && captions.startTranslation()) {
                ui.live();
                return;
            } else if (translating && captions.systemPlayerLacksSpeechTranslation()) {
                if (BuildFlags.LOCAL_AI && RetroSignalArtwork.isLowMemoryDevice(ui)) {
                    captions.rememberTranslationForEngineSwitch();
                    ui.switchToTVEngineForTranslation();
                    return;
                }
                if (isShown()) controls(1);
                return;
            } else if (!translating) {
                captions.enableSubtitles();
            }
            if (isShown()) controls(0);
        });
        boolean showEngineHint = translating && captions.systemPlayerLacksSpeechTranslation();
        if (showEngineHint) {
            addNote(body, ui.getString(R.string.caption_tvengine_prompt));
            row(body, ui.getString(R.string.caption_tvengine_action), "›", null, () -> {
                captions.rememberTranslationForEngineSwitch();
                ui.switchToTVEngineForTranslation();
            });
        }
        String tag = selection();
        String detail = name(tag);
        String resolved = translating ? captions.effectiveTarget() : captions.detected();
        if ("auto".equals(tag) && !resolved.isEmpty() && !"auto".equals(resolved) && !"und".equals(resolved))
            detail += " · " + name(resolved);
        row(body,ui.getString(languageTitle()),detail+"  ›",null,this::languages);
        if (translating && BuildFlags.LOCAL_AI) {
            row(body, ui.getString(R.string.caption_translate_screen), "", null, () -> {
                captions.translateCurrentScreen();
                ui.live();
            });
        }
        if (translating && active) addTiming(body);
        // Reserve one status slot. Progress and service availability are asynchronous
        // and must not rebuild this focus island or move the menu above the controls.
        statusLine = label("", false);
        statusLine.setSingleLine(true);
        statusLine.setMaxLines(1);
        statusLine.setEllipsize(TextUtils.TruncateAt.END);
        statusLine.setMinimumHeight(ui.dp(44));
        statusLine.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        statusLine.setPaddingRelative(ui.dp(10), ui.dp(4), ui.dp(10), ui.dp(4));
        statusLine.setOnFocusChangeListener((v, focused) -> {
            v.setBackground(focused ? MenuMaterial.highlight(v, 10) : null);
            ((TextView) v).setTextColor(focused ? MenuMaterial.focusedInk(ui) : MenuMaterial.secondaryInk(ui));
        });
        statusLine.setOnClickListener(v -> setup.run());
        body.addView(statusLine, new LayoutParams(-1, -2));
        refreshState();
        if (index < 0 && statusLine.isFocusable()) statusLine.requestFocus();
        else focus(Math.max(0, index));
    }

    void refreshState() {
        if (languages || statusLine == null) return;
        boolean active = translating ? captions.translation.active() : captions.standaloneActive();
        if (toggleActive != active) {
            toggleActive = active;
            toggleRail.setBackground(fill(active ? 0xff30b85a : 0xff85858a, 12));
            android.widget.FrameLayout.LayoutParams lp =
                    (android.widget.FrameLayout.LayoutParams) toggleKnob.getLayoutParams();
            lp.gravity = Gravity.CENTER_VERTICAL | (active ? Gravity.END : Gravity.START);
            toggleKnob.setLayoutParams(lp);
            rows.get(0).setContentDescription(ui.getString(translating ? R.string.caption_enable : R.string.caption_show)
                    + " " + ui.getString(active ? R.string.enabled : R.string.disabled));
        }
        int progress = captions.speechModelDownloadPercent >= 0
                ? captions.speechModelDownloadPercent : captions.ocrModelDownloadPercent;
        String status = "";
        boolean action = false;
        if (progress >= 0) {
            status = progress == 100 ? ui.getString(R.string.speech_model_verifying)
                    : ui.getString(R.string.wait_downloading_model, progress);
        } else if (captions.speechModelDownloadFailed) status = ui.getString(R.string.speech_model_failed);
        else if (captions.speechFailed()) status = ui.getString(R.string.speech_failed);
        else if (captions.missingSource && !(translating && captions.systemPlayerLacksSpeechTranslation()))
            status = ui.getString(R.string.caption_unavailable);
        else if (canConfigure()) {
            status = ui.getString(captions.needsSetup ? R.string.tr_setup : R.string.translation_failed) + "  ›";
            action = true;
        }
        if (!action && statusLine.hasFocus()) focus(rows.size() - 1);
        if (!TextUtils.equals(statusLine.getText(), status)) statusLine.setText(status);
        statusLine.setClickable(action);
        statusLine.setFocusableInTouchMode(action);
        statusLine.setFocusable(action);
        statusLine.setVisibility(status.isEmpty() ? INVISIBLE : VISIBLE);
    }

    private void addNote(LinearLayout body, String status) {
        TextView note = label(status, false);
        note.setMaxLines(Integer.MAX_VALUE);
        note.setPadding(ui.dp(10), ui.dp(6), ui.dp(10), 0);
        note.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        body.addView(note);
    }

    private void languages() {
        languages = true;
        header(languageTitle());
        LinearLayout list = scrollBody();
        int index = 0;
        ArrayList<String> tags = new ArrayList<>(SpeechCaptions.LANGUAGES);
        tags.remove("auto");
        tags.add(0,"auto");
        for (String tag : tags) {
            boolean selected = tag.equals(selection());
            if (selected) index = rows.size();
            row(list,name(tag),selected ? "✓" : "",null,() -> {
                if (!selected) captions.setLanguage(tag,translating);
                controls(translating && captions.systemPlayerLacksSpeechTranslation() ? 2 : 1);
            });
        }
        focus(index);
    }
}
