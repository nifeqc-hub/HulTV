package local.beck.iptv;

import android.graphics.*;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.*;
import android.widget.*;
import java.util.ArrayList;
import java.util.Date;
import org.json.*;

/**
 * Floating playback status HUD for Android TV:
 * - Top-left: Channel info card
 * - Top-right: Settings
 * - Bottom-right: Live / Next programme summary card (opens channel schedule)
 * - Bottom-left: Playback source, engine, subtitle and translation controls
 *   with a non-wrapping floating label pill above the focused button.
 */
final class PlaybackStatusHud extends FrameLayout {
    static final int SCHEDULE = 5;
    static final int SETTINGS = 6;
    static final int SOURCES = 7;
    private static final int CHANNEL_CARD_WIDTH = 360;
    private static final int CONTROL_HEIGHT = 64;
    private static final int CONTROL_SPACING = 16;

    interface Actions {
        void onSettings();
        void onChannelInfo();
        void onSources();
        void onEngine();
        void onTranslationSetup();
        void onSelectAudioChannel(int mode);
        int audioChannelMode();
        void onDismiss();
        void onInteraction();
    }

    private final LiveActivity ui;
    private final Core core;
    private final Actions actions;
    private final float d;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable guideBoundary = this::clockChanged;

    private final FrameLayout settingsBtn;
    private final FrameLayout channelCard;
    private final TextView channelTitle;

    private final FrameLayout guideCard;
    private final LinearLayout guideColumns;
    private final TextView liveTime, liveTitle, nextTime, nextTitle;
    private final TextView guideFallback;
    private final ChannelGuidePopup schedule;
    private String channelId;
    private ChannelGuideData summary;
    private int requestedGuideSource;
    private final Runnable guideSyncRetry = this::guideChanged;

    private final FrameLayout sourcesBtn;
    private final FrameLayout engineBtn, captionsBtn, translationBtn, audioChannelBtn;
    private final LinearLayout controlCluster;
    private final LinearLayout btnRow;
    private final FrameLayout tipRow;
    private final TextView translationTip;
    private final SourceCaptions captions;
    private final CaptionPopup captionPopup;
    private final LinearLayout pickerPopup;
    private final TextView pickerTitle;
    private final LinearLayout pickerList;
    private View pickerAnchor;
    private final TextView sourcesTip;
    private final TextView engineTip, captionsTip, audioChannelTip;

    private long loadToken;
    private Runnable pendingFocus;
    private View channelArrivalControl;
    private boolean open;
    private String currentSourceLabel = "";

    PlaybackStatusHud(LiveActivity ui, Core core, SourceCaptions captions, Actions actions) {
        super(ui);
        this.ui = ui;
        this.core = core;
        this.captions = captions;
        this.actions = actions;
        this.d = ui.getResources().getDisplayMetrics().density;
        setVisibility(View.GONE);
        setFocusable(false);
        setClipChildren(false);
        setClipToPadding(false);

        settingsBtn = new FrameLayout(ui);
        settingsBtn.setPadding(dp(6), dp(4), dp(6), dp(4));
        settingsBtn.setClipChildren(false);
        settingsBtn.setClipToPadding(false);
        settingsBtn.setFocusable(true);
        settingsBtn.setFocusableInTouchMode(true);
        if (android.os.Build.VERSION.SDK_INT >= 26) settingsBtn.setDefaultFocusHighlightEnabled(false);
        settingsBtn.setId(View.generateViewId());
        LinearLayout settingsBody = new LinearLayout(ui);
        settingsBody.setGravity(Gravity.CENTER_VERTICAL);
        settingsBody.setPadding(dp(16), 0, dp(18), 0);
        settingsBody.setMinimumWidth(dp(100));
        settingsBody.setMinimumHeight(dp(CONTROL_HEIGHT - 8));
        TextView settingsLabel = text(19, true, MenuMaterial.primaryInk(ui));
        settingsLabel.setText(R.string.settings);
        settingsLabel.setSingleLine(true);
        settingsLabel.setEllipsize(TextUtils.TruncateAt.END);
        settingsLabel.setMaxWidth(dp(280));
        android.graphics.drawable.Drawable settingsIcon = SettingsRail.rowIcon(ui, SettingsRail.Section.GENERAL.ordinal());
        settingsIcon.setBounds(0, 0, dp(22), dp(22));
        settingsLabel.setCompoundDrawablesRelative(settingsIcon, null, null, null);
        settingsLabel.setCompoundDrawablePadding(dp(9));
        settingsBody.addView(settingsLabel);
        settingsBtn.addView(settingsBody, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT));
        settingsBtn.setOnFocusChangeListener((v, focused) -> {
            if (focused) channelArrivalControl = null;
            styleCard(v, focused, 20);
        });
        settingsBtn.setOnClickListener(v -> actions.onSettings());
        styleCard(settingsBtn, false, 20);
        LayoutParams settingsParams = new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.TOP | Gravity.END);
        addView(settingsBtn, settingsParams);

        // Top-left channel info.
        channelCard = new FrameLayout(ui);
        channelCard.setPadding(dp(6), dp(4), dp(6), dp(4));
        channelCard.setClipChildren(false);
        channelCard.setClipToPadding(false);
        channelCard.setFocusable(true);
        channelCard.setFocusableInTouchMode(true);
        if (android.os.Build.VERSION.SDK_INT >= 26) channelCard.setDefaultFocusHighlightEnabled(false);

        LinearLayout channelBody = new LinearLayout(ui);
        channelBody.setOrientation(LinearLayout.HORIZONTAL);
        channelBody.setGravity(Gravity.CENTER_VERTICAL);
        channelBody.setMinimumHeight(dp(CONTROL_HEIGHT - 8));
        channelBody.setPadding(dp(14), dp(4), dp(14), dp(4));

        channelTitle = text(20, true, MenuMaterial.primaryInk(ui));
        // Some TV firmware has no emoji font. Use the same vector as the settings rail.
        android.graphics.drawable.Drawable tvIcon = ui.getDrawable(R.drawable.ic_settings_tv).mutate();
        tvIcon.setBounds(0, 0, dp(22), dp(22));
        channelTitle.setCompoundDrawablesRelative(tvIcon, null, null, null);
        channelTitle.setCompoundDrawablePadding(dp(10));
        channelTitle.setSingleLine(true);
        channelTitle.setMaxLines(1);
        channelTitle.setEllipsize(TextUtils.TruncateAt.END);
        channelBody.addView(channelTitle, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));

        TextView chevron = text(14, true, MenuMaterial.secondaryInk(ui));
        chevron.setText("▾");
        chevron.setPadding(dp(10), 0, 0, 0);
        channelBody.addView(chevron);
        channelCard.addView(channelBody, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        styleCard(channelCard, false, 16);

        channelCard.setOnFocusChangeListener((v, hasFocus) -> {
            if (hasFocus) relinkBottomFocus();
            styleCard(channelCard, hasFocus, 16);
        });
        channelCard.setOnClickListener(v -> actions.onChannelInfo());
        LayoutParams chLp = new LayoutParams(dp(CHANNEL_CARD_WIDTH), LayoutParams.WRAP_CONTENT, Gravity.TOP | Gravity.START);
        addView(channelCard, chLp);

        // Bottom-right programme summary.
        guideCard = new FrameLayout(ui);
        guideCard.setPadding(dp(6), dp(4), dp(6), dp(4));
        guideCard.setClipChildren(false);
        guideCard.setClipToPadding(false);
        guideCard.setFocusable(true);
        guideCard.setFocusableInTouchMode(true);
        if (android.os.Build.VERSION.SDK_INT >= 26) guideCard.setDefaultFocusHighlightEnabled(false);

        // Keep the same footprint while listings load or change at a programme boundary.
        // The expanded guide is anchored above this card.
        FrameLayout guideBody = new FrameLayout(ui);
        guideBody.setMinimumHeight(dp(CONTROL_HEIGHT - 8));
        guideBody.setPadding(dp(16), dp(8), dp(16), dp(8));

        guideColumns = new LinearLayout(ui);
        guideColumns.setOrientation(LinearLayout.HORIZONTAL);
        guideColumns.setGravity(Gravity.TOP);
        guideColumns.setBaselineAligned(false);

        LinearLayout colLive = new LinearLayout(ui);
        colLive.setOrientation(LinearLayout.VERTICAL);
        LinearLayout liveHead = new LinearLayout(ui);
        liveHead.setOrientation(LinearLayout.HORIZONTAL);
        TextView liveLbl = text(11, true, MenuMaterial.primaryInk(ui));
        liveLbl.setSingleLine(true);
        liveLbl.setMaxLines(1);
        liveLbl.setEllipsize(TextUtils.TruncateAt.END);
        liveLbl.setText(R.string.live_now);
        liveTime = text(11, false, MenuMaterial.secondaryInk(ui));
        liveTime.setSingleLine();
        liveTime.setPaddingRelative(dp(6), 0, 0, 0);
        liveHead.addView(liveLbl, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));
        liveHead.addView(liveTime);
        liveTitle = text(14, true, MenuMaterial.primaryInk(ui));
        liveTitle.setSingleLine(true);
        liveTitle.setMaxLines(1);
        liveTitle.setEllipsize(TextUtils.TruncateAt.END);
        colLive.addView(liveHead, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        colLive.addView(liveTitle, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));

        View divider = new View(ui);
        divider.setBackgroundColor(MenuMaterial.isLight(this) ? 0x261B2434 : 0x28FFFFFF);
        LinearLayout.LayoutParams divLp = new LinearLayout.LayoutParams(dp(1), dp(34));
        divLp.gravity = Gravity.CENTER_VERTICAL;
        divLp.setMargins(dp(12), 0, dp(12), 0);

        LinearLayout colNext = new LinearLayout(ui);
        colNext.setOrientation(LinearLayout.VERTICAL);
        LinearLayout nextHead = new LinearLayout(ui);
        nextHead.setOrientation(LinearLayout.HORIZONTAL);
        TextView nextLbl = text(11, false, MenuMaterial.secondaryInk(ui));
        nextLbl.setSingleLine(true);
        nextLbl.setMaxLines(1);
        nextLbl.setEllipsize(TextUtils.TruncateAt.END);
        nextLbl.setText(R.string.next_up);
        nextTime = text(11, false, MenuMaterial.secondaryInk(ui));
        nextTime.setSingleLine();
        nextTime.setPaddingRelative(dp(6), 0, 0, 0);
        nextHead.addView(nextLbl, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));
        nextHead.addView(nextTime);
        nextTitle = text(14, false, MenuMaterial.primaryInk(ui));
        nextTitle.setSingleLine(true);
        nextTitle.setMaxLines(1);
        nextTitle.setEllipsize(TextUtils.TruncateAt.END);
        colNext.addView(nextHead, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        colNext.addView(nextTitle, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));

        guideColumns.addView(colLive, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));
        guideColumns.addView(divider, divLp);
        guideColumns.addView(colNext, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));

        guideFallback = text(15, true, MenuMaterial.primaryInk(ui));
        guideFallback.setText(R.string.channel_guide);
        guideFallback.setSingleLine(true);
        guideFallback.setMaxLines(1);
        guideFallback.setEllipsize(TextUtils.TruncateAt.END);

        guideBody.addView(guideColumns, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT, Gravity.CENTER_VERTICAL));
        guideBody.addView(guideFallback, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT, Gravity.CENTER_VERTICAL));
        guideCard.addView(guideBody, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        guideColumns.setVisibility(INVISIBLE);
        guideFallback.setVisibility(View.VISIBLE);
        styleCard(guideCard, false, 16);

        guideCard.setOnFocusChangeListener((v, hasFocus) -> {
            if (hasFocus) channelArrivalControl = null;
            styleCard(guideCard, hasFocus, 16);
        });
        guideCard.setOnClickListener(v -> { if (!collapseGuide()) expandGuide(); });
        LayoutParams gLp = new LayoutParams(dp(400), LayoutParams.WRAP_CONTENT, Gravity.BOTTOM | Gravity.END);
        addView(guideCard, gLp);

        // Bottom-left controls and labels.
        controlCluster = new LinearLayout(ui);
        controlCluster.setOrientation(LinearLayout.VERTICAL);
        controlCluster.setGravity(Gravity.START);
        controlCluster.setClipChildren(false);
        controlCluster.setClipToPadding(false);

        tipRow = new FrameLayout(ui);
        tipRow.setClipChildren(false);
        tipRow.setClipToPadding(false);
        sourcesTip = buildTooltip();
        engineTip = buildTooltip();
        translationTip = buildTooltip();
        translationTip.setText(R.string.caption_translate);
        tipRow.addView(translationTip, new LayoutParams(-2, -2, Gravity.START));
        captionsTip = buildTooltip();
        captionsTip.setText(ui.getString(R.string.subtitles));
        tipRow.addView(captionsTip, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.START));
        audioChannelTip = buildTooltip();
        tipRow.addView(audioChannelTip, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.START));
        tipRow.addView(sourcesTip, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.START));
        tipRow.addView(engineTip, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.START));
        LinearLayout.LayoutParams tipLp = new LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        tipLp.setMarginStart(dp(4));
        tipLp.bottomMargin = dp(10);
        controlCluster.addView(tipRow, tipLp);

        btnRow = new LinearLayout(ui);
        btnRow.setOrientation(LinearLayout.HORIZONTAL);
        btnRow.setGravity(Gravity.CENTER_VERTICAL);
        btnRow.setClipChildren(false);
        btnRow.setClipToPadding(false);
        sourcesBtn = buildCircleButton(0);
        sourcesBtn.setContentDescription(ui.getString(R.string.playback_source));
        engineBtn = buildCircleButton(1);
        engineBtn.setContentDescription(ui.getString(R.string.player));

        sourcesBtn.setOnFocusChangeListener((v, hasFocus) -> {
            if (hasFocus) channelArrivalControl = v;
            styleCircle(sourcesBtn, hasFocus);
            setTipVisible(sourcesTip, hasFocus);
        });
        sourcesBtn.setOnClickListener(v -> actions.onSources());

        engineBtn.setOnFocusChangeListener((v, hasFocus) -> {
            if (hasFocus) channelArrivalControl = v;
            styleCircle(engineBtn, hasFocus);
            setTipVisible(engineTip, hasFocus);
        });
        engineBtn.setOnClickListener(v -> actions.onEngine());

        captionsBtn = buildCircleButton(2);
        captionsBtn.setContentDescription(ui.getString(R.string.subtitles));
        captionsBtn.setOnFocusChangeListener((v, focus) -> {
            if (focus) channelArrivalControl = v;
            styleCircle(captionsBtn, focus);
            setTipVisible(captionsTip, focus);
        });
        translationBtn = buildCircleButton(3);
        translationBtn.setContentDescription(ui.getString(R.string.caption_translate));
        translationBtn.setOnFocusChangeListener((v, focus) -> {
            if (focus) channelArrivalControl = v;
            styleCircle(translationBtn, focus);
            setTipVisible(translationTip, focus);
        });
        translationBtn.setOnClickListener(v -> openCaption(true));
        captionsBtn.setOnClickListener(v -> openCaption(false));
        audioChannelBtn = buildCircleButton(4);
        audioChannelBtn.setContentDescription(ui.getString(R.string.audio_channel));
        audioChannelBtn.setOnFocusChangeListener((v, focus) -> {
            if (focus) channelArrivalControl = v;
            styleCircle(audioChannelBtn, focus);
            setTipVisible(audioChannelTip, focus);
        });
        audioChannelBtn.setOnClickListener(v -> {
            openAudioChannelPicker();
            actions.onInteraction();
        });
        int slot = dp(CONTROL_HEIGHT);
        for (FrameLayout button : new FrameLayout[] { sourcesBtn, engineBtn, captionsBtn, translationBtn, audioChannelBtn }) {
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(slot, slot);
            btnRow.addView(button, lp);
        }
        // The controls determine their own width, even when the tooltip is shorter.
        controlCluster.addView(btnRow, new LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, slot));
        LayoutParams controlsParams = new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.BOTTOM | Gravity.START);
        addView(controlCluster, controlsParams);

        schedule = new ChannelGuidePopup(ui, guideCard::requestFocus);
        guideCard.setOnKeyListener((v, key, event) -> {
            if (!expanded() || key < KeyEvent.KEYCODE_DPAD_UP || key > KeyEvent.KEYCODE_DPAD_RIGHT) return false;
            if (key == KeyEvent.KEYCODE_DPAD_UP && event.getAction() == KeyEvent.ACTION_DOWN
                    && event.getRepeatCount() == 0) schedule.focusLastProgramme();
            return true;
        });
        LayoutParams popup = new LayoutParams(gLp.width, 0, Gravity.BOTTOM | Gravity.END);
        addView(schedule, popup);

        captionPopup = new CaptionPopup(ui, captions, actions::onTranslationSetup);
        addView(captionPopup, new LayoutParams(dp(322), -2, Gravity.BOTTOM | Gravity.START));

        pickerPopup = new LinearLayout(ui);
        pickerPopup.setOrientation(LinearLayout.VERTICAL);
        pickerPopup.setPadding(dp(14), dp(12), dp(14), dp(12));
        pickerPopup.setBackground(MenuMaterial.panel(pickerPopup, 20));
        pickerPopup.setVisibility(GONE);
        pickerTitle = text(15, true, MenuMaterial.primaryInk(ui));
        pickerTitle.setSingleLine(true);
        pickerTitle.setMaxLines(1);
        pickerTitle.setEllipsize(TextUtils.TruncateAt.END);
        pickerTitle.setPadding(dp(8), dp(2), dp(8), dp(8));
        pickerPopup.addView(pickerTitle, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        android.widget.ScrollView pickerScroll = new android.widget.ScrollView(ui);
        pickerScroll.setFocusable(false);
        pickerScroll.setVerticalScrollBarEnabled(false);
        pickerList = new LinearLayout(ui);
        pickerList.setOrientation(LinearLayout.VERTICAL);
        pickerScroll.addView(pickerList, new FrameLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        pickerPopup.addView(pickerScroll, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        addView(pickerPopup, new LayoutParams(dp(340), LayoutParams.WRAP_CONTENT, Gravity.BOTTOM | Gravity.START));
        captions.stateChanged = this::refreshCaptions;
        translationBtn.setId(View.generateViewId());
        channelCard.setId(View.generateViewId());
        guideCard.setId(View.generateViewId());
        sourcesBtn.setId(View.generateViewId());
        engineBtn.setId(View.generateViewId());
        captionsBtn.setId(View.generateViewId());
        audioChannelBtn.setId(View.generateViewId());
        channelCard.setNextFocusRightId(settingsBtn.getId());
        guideCard.setNextFocusUpId(settingsBtn.getId());
    }

    void show(String channelName, String sourceName, String engineName, String canonicalId, int initialTarget) {
        pauseGuideUpdates();
        schedule.close();
        captionPopup.close();
        closePicker();
        refreshCaptions();
        channelId = canonicalId;
        summary = null;
        currentSourceLabel = sourceName == null ? "" : sourceName;
        channelTitle.setText(channelName);

        String srcTipText = ui.getString(R.string.playback_source)
                + (currentSourceLabel.isEmpty() ? "" : "  ·  " + currentSourceLabel);
        sourcesTip.setText(srcTipText);
        engineTip.setText(ui.getString(R.string.player) + (engineName == null ? "" : "  ·  " + engineName));
        sourcesTip.animate().cancel();
        sourcesTip.setVisibility(View.INVISIBLE);
        engineTip.animate().cancel();
        engineTip.setVisibility(View.INVISIBLE);
        captionsTip.animate().cancel();
        captionsTip.setVisibility(View.INVISIBLE);
        translationTip.animate().cancel();
        translationTip.setVisibility(INVISIBLE);
        audioChannelTip.animate().cancel();
        audioChannelTip.setVisibility(INVISIBLE);
        updateAudioChannelUi(actions.audioChannelMode());

        boolean showChannelCard = canonicalId != null && ui.showHudChannelCard();
        boolean showGuideCard = canonicalId != null && ui.showHudGuideCard();
        channelCard.setVisibility(showChannelCard ? View.VISIBLE : View.GONE);
        guideCard.setVisibility(showGuideCard ? View.VISIBLE : View.GONE);
        if (initialTarget != 3) channelArrivalControl = null;
        boolean manualSources = ui.getSharedPreferences("appearance", 0).getBoolean("manual_source_selection", false);
        boolean manualEngine = ui.getSharedPreferences("appearance", 0).getBoolean("manual_engine_selection", false);
        boolean manualAudioChannel = ui.getSharedPreferences("appearance", 0).getBoolean("manual_audio_channel_selection", false);
        sourcesBtn.setVisibility(canonicalId != null && manualSources ? View.VISIBLE : View.GONE);
        engineBtn.setVisibility(manualEngine ? View.VISIBLE : View.GONE);
        audioChannelBtn.setVisibility(manualAudioChannel ? View.VISIBLE : View.GONE);
        relinkBottomFocus();

        boolean wasOpen = open;
        open = true;
        animate().cancel();
        setVisibility(View.VISIBLE);
        if (!wasOpen && android.animation.ValueAnimator.areAnimatorsEnabled()) {
            setAlpha(0f);
            animate().alpha(1f).setDuration(160)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
        } else {
            setAlpha(1f);
        }
        guideColumns.setVisibility(INVISIBLE);
        guideFallback.setVisibility(VISIBLE);
        guideFallback.setText(R.string.channel_guide);
        if (initialTarget == SCHEDULE && channelId != null) {
            expandGuide();
            return;
        }
        if (channelId != null && showGuideCard) {
            long now = Guides.now();
            JSONObject cached = ui.cachedPlaybackGuide(channelId, now);
            if (cached == null) {
                loadGuide();
            } else {
                summary = new ChannelGuideData(cached, now);
                displaySummary(summary);
                if (summary.hasSummary()) armBoundary();
                else loadGuide();
            }
        }

        if (pendingFocus != null) {
            main.removeCallbacks(pendingFocus);
            pendingFocus = null;
        }
        final View focusTarget;
        if (initialTarget == SETTINGS) focusTarget = settingsBtn;
        else if (initialTarget == 4 && captionsBtn.getVisibility() == VISIBLE) focusTarget = captionsBtn;
        else if (initialTarget == 1 && engineBtn.getVisibility() == VISIBLE) focusTarget = engineBtn;
        else if (initialTarget == 3 && channelCard.getVisibility() == VISIBLE) focusTarget = channelCard;
        else if (initialTarget == SOURCES && sourcesBtn.getVisibility() == VISIBLE) focusTarget = sourcesBtn;
        else focusTarget = defaultFocusTarget();
        pendingFocus = () -> {
            pendingFocus = null;
            if (isOpen() && !hasOpenSubmenu()) focusTarget.requestFocus();
        };
        main.post(pendingFocus);
    }

    private View defaultFocusTarget() {
        return guideCard.getVisibility() == VISIBLE ? guideCard : firstPlaybackControl();
    }

    private View firstPlaybackControl() {
        if (sourcesBtn.getVisibility() == VISIBLE) return sourcesBtn;
        if (engineBtn.getVisibility() == VISIBLE) return engineBtn;
        if (captionsBtn.getVisibility() == VISIBLE) return captionsBtn;
        if (translationBtn.getVisibility() == VISIBLE) return translationBtn;
        if (audioChannelBtn.getVisibility() == VISIBLE) return audioChannelBtn;
        return settingsBtn;
    }

    private void openCaption(boolean translating) {
        if (!(translating ? captions.translationFeatureEnabled() : captions.subtitlesFeatureEnabled())) return;
        closePicker();
        captionPopup.open(translating);
        actions.onInteraction();
    }

    void openSourcesPicker(String title, java.util.List<String> labels, java.util.List<Runnable> callbacks, int focusIndex) {
        openPicker(title, labels, callbacks, focusIndex, sourcesBtn);
    }

    void openEnginePicker(String title, java.util.List<String> labels, java.util.List<Runnable> callbacks, int focusIndex) {
        openPicker(title, labels, callbacks, focusIndex, engineBtn);
    }

    private void openPicker(String title, java.util.List<String> labels, java.util.List<Runnable> callbacks,
                            int focusIndex, View anchor) {
        if (labels.isEmpty()) return;
        captionPopup.close();
        schedule.close();
        pickerAnchor = anchor;
        pickerTitle.setText(title);
        pickerList.removeAllViews();
        View[] rows = new View[labels.size()];
        for (int i = 0; i < labels.size(); i++) {
            final Runnable action = callbacks.get(i);
            String raw = labels.get(i);
            boolean selected = raw.startsWith("✓ ");
            String titleText = selected ? raw.substring(2) : raw;
            LinearLayout row = new LinearLayout(ui);
            row.setId(View.generateViewId());
            row.setOrientation(LinearLayout.HORIZONTAL);
            row.setGravity(Gravity.CENTER_VERTICAL);
            row.setPadding(dp(12), dp(10), dp(12), dp(10));
            row.setFocusable(true);
            row.setFocusableInTouchMode(true);
            int defaultInk = MenuMaterial.rowTextColor(row, false);
            TextView labelView = text(15, selected, defaultInk);
            labelView.setText(titleText);
            labelView.setSingleLine(true);
            labelView.setMaxLines(1);
            labelView.setEllipsize(TextUtils.TruncateAt.END);
            TextView checkView = text(15, true, defaultInk);
            checkView.setText("✓");
            checkView.setVisibility(selected ? View.VISIBLE : View.INVISIBLE);
            row.addView(labelView, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));
            LinearLayout.LayoutParams clp = new LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
            clp.setMarginStart(dp(10));
            row.addView(checkView, clp);
            row.setOnFocusChangeListener((v, f) -> {
                row.setBackground(f ? MenuMaterial.highlight(row, 12) : null);
                int color = MenuMaterial.rowTextColor(row, f);
                labelView.setTextColor(color);
                checkView.setTextColor(color);
                if (f) actions.onInteraction();
            });
            row.setOnClickListener(v -> {
                closePicker();
                action.run();
            });
            LinearLayout.LayoutParams rlp = new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT);
            rlp.topMargin = i == 0 ? 0 : dp(4);
            pickerList.addView(row, rlp);
            rows[i] = row;
        }
        for (int i = 0; i < rows.length; i++) {
            rows[i].setNextFocusUpId(rows[Math.max(0, i - 1)].getId());
            rows[i].setNextFocusDownId(rows[Math.min(rows.length - 1, i + 1)].getId());
        }
        pickerPopup.animate().cancel();
        pickerPopup.setVisibility(VISIBLE);
        if (android.animation.ValueAnimator.areAnimatorsEnabled()) {
            pickerPopup.setAlpha(0f);
            pickerPopup.setTranslationY(dp(10));
            pickerPopup.animate().alpha(1f).translationY(0f).setDuration(160)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator())
                    .withEndAction(() -> requestTransparentRegion(pickerPopup)).start();
        } else {
            pickerPopup.setAlpha(1f);
            pickerPopup.setTranslationY(0f);
            requestTransparentRegion(pickerPopup);
        }
        int idx = Math.max(0, Math.min(focusIndex, rows.length - 1));
        if (rows.length > 0) {
            final View target = rows[idx];
            main.post(() -> {
                if (pickerPopup.getVisibility() == VISIBLE && target.getParent() == pickerList) {
                    target.requestFocus();
                }
            });
        }
        actions.onInteraction();
    }

    private void closePicker() {
        pickerPopup.animate().cancel();
        pickerPopup.setAlpha(1f);
        pickerPopup.setTranslationY(0f);
        pickerPopup.setVisibility(GONE);
        pickerList.removeAllViews();
        pickerAnchor = null;
    }

    boolean collapsePicker() {
        if (pickerPopup.getVisibility() != VISIBLE) return false;
        View anchor = pickerAnchor;
        closePicker();
        if (anchor != null) anchor.requestFocus();
        actions.onInteraction();
        return true;
    }

    private void openAudioChannelPicker() {
        int current = actions.audioChannelMode();
        int[] labelIds = new int[] {
            R.string.mode_auto,
            R.string.audio_channel_stereo,
            R.string.audio_channel_left,
            R.string.audio_channel_right,
        };
        java.util.ArrayList<String> labels = new java.util.ArrayList<>(4);
        java.util.ArrayList<Runnable> callbacks = new java.util.ArrayList<>(4);
        for (int i = 0; i < labelIds.length; i++) {
            final int mode = i;
            String name = ui.getString(labelIds[i]);
            labels.add(mode == current ? "✓  " + name : name);
            callbacks.add(() -> {
                actions.onSelectAudioChannel(mode);
                updateAudioChannelUi(mode);
                closePicker();
                actions.onDismiss();
            });
        }
        openPicker(ui.getString(R.string.audio_channel), labels, callbacks, Math.max(0, Math.min(3, current)), audioChannelBtn);
    }

    private void updateAudioChannelUi(int mode) {
        int labelRes = mode == 1 ? R.string.audio_channel_stereo
                : (mode == 2 ? R.string.audio_channel_left
                : (mode == 3 ? R.string.audio_channel_right : R.string.mode_auto));
        audioChannelTip.setText(ui.getString(R.string.audio_channel) + " · " + ui.getString(labelRes));
        audioChannelBtn.getChildAt(0).invalidate();
    }

    private void relinkBottomFocus() {
        java.util.ArrayList<View> visible = new java.util.ArrayList<>(5);
        if (sourcesBtn.getVisibility() == VISIBLE) visible.add(sourcesBtn);
        if (engineBtn.getVisibility() == VISIBLE) visible.add(engineBtn);
        if (captionsBtn.getVisibility() == VISIBLE) visible.add(captionsBtn);
        if (translationBtn.getVisibility() == VISIBLE) visible.add(translationBtn);
        if (audioChannelBtn.getVisibility() == VISIBLE) visible.add(audioChannelBtn);
        boolean hasChannelCard = channelCard.getVisibility() == VISIBLE;
        boolean hasGuideCard = guideCard.getVisibility() == VISIBLE;
        settingsBtn.setNextFocusLeftId(hasChannelCard ? channelCard.getId() : settingsBtn.getId());
        settingsBtn.setNextFocusDownId(defaultFocusTarget().getId());
        View channelDown = visible.contains(channelArrivalControl) ? channelArrivalControl
                : (visible.isEmpty() ? (hasGuideCard ? guideCard : settingsBtn) : visible.get(visible.size() - 1));
        channelCard.setNextFocusDownId(channelDown.getId());
        guideCard.setNextFocusLeftId(visible.isEmpty() ? guideCard.getId() : visible.get(visible.size() - 1).getId());
        for (int i = 0; i < visible.size(); i++) {
            View control = visible.get(i);
            control.setNextFocusUpId(hasChannelCard ? channelCard.getId() : settingsBtn.getId());
            control.setNextFocusDownId(control.getId());
            control.setNextFocusLeftId(i > 0 ? visible.get(i - 1).getId() : control.getId());
            control.setNextFocusRightId(i + 1 < visible.size() ? visible.get(i + 1).getId()
                    : (hasGuideCard ? guideCard.getId() : control.getId()));
            LinearLayout.LayoutParams params = (LinearLayout.LayoutParams) control.getLayoutParams();
            int marginStart = i == 0 ? 0 : dp(CONTROL_SPACING);
            if (params.getMarginStart() != marginStart) {
                params.setMarginStart(marginStart);
                control.setLayoutParams(params);
            }
        }
    }

    private void refreshCaptions() {
        boolean subtitles = captions.subtitlesFeatureEnabled();
        boolean translation = captions.translationFeatureEnabled();
        boolean removedFocus = (!subtitles && captionsBtn.hasFocus()) || (!translation && translationBtn.hasFocus());
        captionsBtn.setVisibility(subtitles ? VISIBLE : GONE);
        translationBtn.setVisibility(translation ? VISIBLE : GONE);
        relinkBottomFocus();
        if (captionPopup.getVisibility() == VISIBLE && !(captionPopup.translating ? translation : subtitles)) {
            captionPopup.close();
            removedFocus = true;
        } else if (captionPopup.getVisibility() == VISIBLE) {
            captionPopup.refreshState();
        }
        captionsBtn.getChildAt(0).invalidate();
        translationBtn.getChildAt(0).invalidate();
        if (removedFocus && isOpen()) defaultFocusTarget().requestFocus();
    }

    void restoreTranslationFocus() {
        refreshCaptions();
        if (isOpen() && !captionPopup.returnFromSetup()) {
            (captions.translationFeatureEnabled() ? translationBtn : defaultFocusTarget()).requestFocus();
        }
    }

    boolean collapseCaption() {
        if (captionPopup.getVisibility() != VISIBLE) return false;
        if (!captionPopup.back()) {
            captionPopup.close();
            (captionPopup.translating ? translationBtn : captionsBtn).requestFocus();
        }
        actions.onInteraction();
        return true;
    }

    void hide() {
        boolean wasOpen = open;
        open = false;
        pauseGuideUpdates();
        if (pendingFocus != null) {
            main.removeCallbacks(pendingFocus);
            pendingFocus = null;
        }
        captionPopup.close();
        closePicker();
        channelId = null;
        summary = null;
        schedule.close();
        setChromeHiddenForGuide(false);
        animate().cancel();
        if (wasOpen && getVisibility() == View.VISIBLE && android.animation.ValueAnimator.areAnimatorsEnabled()) {
            animate().alpha(0f).setDuration(160)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator())
                    .withEndAction(() -> {
                        if (!open) {
                            setVisibility(View.GONE);
                            setAlpha(1f);
                        }
                    }).start();
        } else {
            setAlpha(1f);
            setVisibility(View.GONE);
        }
    }

    boolean isOpen() {
        return open;
    }

    boolean hasOpenSubmenu() {
        return isOpen() && activePopup() != null;
    }

    private View activePopup() {
        if (captionPopup != null && captionPopup.getVisibility() == VISIBLE) return captionPopup;
        if (pickerPopup != null && pickerPopup.getVisibility() == VISIBLE) return pickerPopup;
        return schedule != null && expanded() ? schedule : null;
    }

    @Override public void addFocusables(ArrayList<View> views, int direction, int focusableMode) {
        if (getVisibility() != VISIBLE) return;
        View popup = activePopup();
        if (popup == null) super.addFocusables(views, direction, focusableMode);
        else {
            popup.addFocusables(views, direction, focusableMode);
            if (popup == schedule) guideCard.addFocusables(views, direction, focusableMode);
        }
    }

    private static void margins(LayoutParams params, int horizontal, int top, int bottom) {
        if (params.leftMargin != horizontal || params.rightMargin != horizontal
                || params.topMargin != top || params.bottomMargin != bottom) {
            params.setMargins(horizontal, top, horizontal, bottom);
        }
    }

    // Anchor the visible body, not the transparent focus target that surrounds it.
    private static LayoutParams anchor(View tile, int edge, int padX, int padY) {
        LayoutParams params = (LayoutParams) tile.getLayoutParams();
        margins(params, edge - padX, edge - padY, edge - padY);
        return params;
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int width = MeasureSpec.getSize(widthSpec), height = MeasureSpec.getSize(heightSpec);
        int edge = TvScreenInsets.edge(this, width, height);
        int contentWidth = width - edge * 2;
        int cardX = channelCard.getPaddingLeft(), cardY = channelCard.getPaddingTop();
        int buttonPad = sourcesBtn.getPaddingLeft();
        LayoutParams strip = anchor(guideCard, edge, cardX, cardY);
        LayoutParams upper = anchor(channelCard, edge, cardX, cardY);
        anchor(settingsBtn, edge, cardX, cardY);
        anchor(controlCluster, edge, buttonPad, buttonPad);
        measureChildWithMargins(settingsBtn, widthSpec, 0, heightSpec, 0);
        int gap = dp(CONTROL_SPACING);
        upper.width = 2 * cardX + TvScreenGeometry.cardWidth(contentWidth, dp(CHANNEL_CARD_WIDTH) - 2 * cardX,
                settingsBtn.getMeasuredWidth() - 2 * cardX, gap);
        int count = 0;
        for (int i = 0; i < btnRow.getChildCount(); i++) {
            if (btnRow.getChildAt(i).getVisibility() == VISIBLE) count++;
        }
        int buttons = TvScreenGeometry.buttonsWidth(count, dp(CONTROL_HEIGHT), buttonPad, gap);
        int guideWidth = TvScreenGeometry.cardWidth(contentWidth, dp(400) - 2 * cardX, buttons, gap);
        strip.width = guideWidth + 2 * cardX;
        // A long tooltip must not take space away from a short row of buttons.
        tipRow.getLayoutParams().width = TvScreenGeometry.cardWidth(contentWidth, dp(260),
                guideCard.getVisibility() == VISIBLE ? guideWidth : 0, gap);

        // A two-line title or a larger system font can make either card taller than a control.
        // Reserve its measured bounds before sizing the scrollable popup.
        View active = activePopup();
        if (active != null) {
            LayoutParams popup = (LayoutParams) active.getLayoutParams();
            int popupGap = dp(12);
            int channelHeight = 0;
            if (channelCard.getVisibility() == VISIBLE) {
                measureChildWithMargins(channelCard, widthSpec, 0, heightSpec, 0);
                channelHeight = channelCard.getMeasuredHeight();
            }
            int top = edge + Math.max(channelHeight, settingsBtn.getMeasuredHeight()) - 2 * cardY + popupGap;
            if (active == schedule) {
                if (chromeHiddenForGuide) {
                    popup.gravity = Gravity.CENTER;
                    popup.width = Math.min(Math.max(guideWidth, Math.round(contentWidth * 0.72f)), Math.min(contentWidth, dp(700)));
                    popup.height = Math.max(0, Math.round((height - edge * 2) * 0.86f));
                    popup.setMargins(edge, edge, edge, edge);
                } else {
                    popup.gravity = Gravity.BOTTOM | Gravity.END;
                    measureChildWithMargins(guideCard, widthSpec, 0, heightSpec, 0);
                    popup.width = guideWidth;
                    margins(popup, edge, top, edge + guideCard.getMeasuredHeight() - 2 * cardY + popupGap);
                    popup.height = Math.max(0, Math.min(Math.round(height * .65f), height - popup.topMargin - popup.bottomMargin));
                }
            } else {
                int desired = active == captionPopup ? 322 : pickerAnchor == engineBtn ? 220 : 340;
                popup.width = Math.min(dp(desired), Math.max(0, contentWidth));
                int bottomHeight = dp(CONTROL_HEIGHT) - 2 * buttonPad;
                if (guideCard.getVisibility() == VISIBLE && popup.width + guideWidth + popupGap > contentWidth) {
                    measureChildWithMargins(guideCard, widthSpec, 0, heightSpec, 0);
                    bottomHeight = Math.max(bottomHeight, guideCard.getMeasuredHeight() - 2 * cardY);
                }
                margins(popup, edge, top, edge + bottomHeight + popupGap);
            }
        }
        super.onMeasure(widthSpec, heightSpec);
    }

    @Override protected void onLayout(boolean changed, int left, int top, int right, int bottom) {
        super.onLayout(changed, left, top, right, bottom);
        boolean rtl = getLayoutDirection() == LAYOUT_DIRECTION_RTL;
        pivot(channelCard, rtl, false);
        pivot(settingsBtn, !rtl, false);
        pivot(guideCard, !rtl, true);
        for (int i = 0; i < btnRow.getChildCount(); i++) {
            pivot((FrameLayout) btnRow.getChildAt(i), rtl, true);
        }
    }

    private static void pivot(FrameLayout tile, boolean right, boolean bottom) {
        if (tile.getVisibility() != VISIBLE) return;
        View body = tile.getChildAt(0);
        int x = right ? body.getWidth() : 0, y = bottom ? body.getHeight() : 0;
        if (body.getPivotX() != x) body.setPivotX(x);
        if (body.getPivotY() != y) body.setPivotY(y);
    }

    private boolean chromeHiddenForGuide;
    private int savedChannelVis = VISIBLE;
    private int savedGuideVis = VISIBLE;

    private void setChromeHiddenForGuide(boolean hidden) {
        if (hidden == chromeHiddenForGuide) return;
        chromeHiddenForGuide = hidden;
        if (hidden) {
            savedChannelVis = channelCard.getVisibility();
            savedGuideVis = guideCard.getVisibility();
            channelCard.setVisibility(GONE);
            settingsBtn.setVisibility(GONE);
            controlCluster.setVisibility(GONE);
            guideCard.setVisibility(GONE);
        } else {
            channelCard.setVisibility(savedChannelVis);
            settingsBtn.setVisibility(VISIBLE);
            controlCluster.setVisibility(VISIBLE);
            guideCard.setVisibility(savedGuideVis);
            relinkBottomFocus();
        }
        requestLayout();
    }

    private boolean guideUsesFullscreenOverlay() {
        InterfaceSize size = InterfaceSize.read(ui.getSharedPreferences("appearance", 0));
        return size == InterfaceSize.EXTRA_LARGE || size == InterfaceSize.HUGE;
    }

    private boolean expanded() { return schedule.getVisibility() == VISIBLE; }

    private void expandGuide() {
        if (channelId == null) return;
        setChromeHiddenForGuide(guideUsesFullscreenOverlay());
        schedule.open();
        actions.onInteraction();
        if (summary != null && !summary.hasSummary()) guideFallback.setText(R.string.channel_guide);
        loadGuide();
    }

    boolean collapseGuide() {
        if (!expanded()) return false;
        schedule.close();
        setChromeHiddenForGuide(false);
        guideCard.requestFocus();
        actions.onInteraction();
        // The full snapshot already contains the summary. Invalidate late replies and
        // keep the same deadline instead of querying again on Back.
        loadToken++;
        if (summary == null || (summary.wake > 0 && summary.wake <= Guides.now())) loadGuide();
        else {
            displaySummary(summary);
            armBoundary();
        }
        return true;
    }

    void guideChanged() {
        if (isOpen() && channelId != null && channelId.equals(ui.activeChannel())) loadGuide();
    }

    void guideSyncDeferred() {
        requestedGuideSource = 0;
        guideChanged();
    }

    void retryGuideSyncAfter(long delay) {
        main.removeCallbacks(guideSyncRetry);
        main.postDelayed(guideSyncRetry, delay);
    }

    void pauseGuideUpdates() {
        main.removeCallbacks(guideBoundary);
        main.removeCallbacks(guideSyncRetry);
        requestedGuideSource = 0;
        loadToken++;
    }

    void resumeGuideUpdates() {
        if (!expanded() || !schedule.hasSnapshot()) guideChanged();
    }

    void clockChanged() {
        if (!expanded()) guideChanged();
    }

    private void loadGuide() {
        final String id = channelId;
        if (id == null || !ui.isLiveScreenResumed() || !isOpen()) return;
        final long token = ++loadToken;
        final boolean full = expanded();
        main.removeCallbacks(guideBoundary);
        ui.programmeJob(() -> {
            ChannelGuideData result;
            try {
                long now = Guides.now();
                JSONObject guide = full
                        ? core.request("kind", "channelGuide", "id", id, "now", now).optJSONObject("channel_guide")
                        : ui.channelEntryGuide(id, now);
                result = new ChannelGuideData(guide, now);
            } catch (IllegalStateException failure) {
                result = new ChannelGuideData(null, Guides.now());
            }
            ChannelGuideData data = result;
            main.post(() -> {
                if (token != loadToken || !isOpen() || !id.equals(ui.activeChannel())) return;
                if (data.guide != null || summary == null || !summary.hasSummary()
                        || (summary.wake > 0 && summary.wake <= Guides.now())) {
                    summary = data;
                    displaySummary(data);
                }
                if (full) schedule.render(data);
                armBoundary();
                boolean recoverable = "unbound".equals(data.kind) || "automatic".equals(data.kind)
                        || "manual".equals(data.kind) || ("missing".equals(data.kind)
                                && data.guide != null && data.guide.has("refresh_feed"));
                boolean needsGuide = !data.hasSummary() && recoverable;
                int source = ui.playbackGuideSource();
                if (source > 0 && source != requestedGuideSource
                        && (needsGuide || (full && !ui.programmeRulesEnabled()))
                        && ui.syncPlaybackGuide(id, data, source)) {
                    main.removeCallbacks(guideSyncRetry);
                    requestedGuideSource = source;
                }
            });
        });
    }

    private void armBoundary() {
        main.removeCallbacks(guideBoundary);
        if (!ui.isLiveScreenResumed() || expanded() || summary == null) return;
        long wake = summary.wake;
        if (wake > Guides.now()) {
            main.postDelayed(guideBoundary, Math.max(0L, wake * 1000L - System.currentTimeMillis()));
        }
    }

    private void displaySummary(ChannelGuideData data) {
        if (!data.hasSummary()) {
            guideColumns.setVisibility(INVISIBLE);
            guideFallback.setText(expanded() ? R.string.channel_guide : data.emptyMessage());
            guideFallback.setVisibility(VISIBLE);
            return;
        }
        java.text.DateFormat time = android.text.format.DateFormat.getTimeFormat(ui);
        showAiring(data.rows.optJSONObject(data.current), liveTitle, liveTime, time);
        showAiring(data.rows.optJSONObject(data.next), nextTitle, nextTime, time);
        guideFallback.setVisibility(INVISIBLE);
        guideColumns.setVisibility(VISIBLE);
        styleCard(guideCard, guideCard.hasFocus(), 16);
    }

    private void showAiring(JSONObject row, TextView title, TextView time, java.text.DateFormat format) {
        String text = row == null ? "" : row.optString("title", "").replaceAll("\\s+", " ").trim();
        title.setText(text.isEmpty() ? "—" : text);
        time.setText(row == null ? "" : format.format(new Date(row.optLong("start") * 1000L)));
    }

    private FrameLayout buildCircleButton(int kind) {
        FrameLayout box = new FrameLayout(ui);
        box.setPadding(dp(4), dp(4), dp(4), dp(4));
        box.setClipChildren(false);
        box.setClipToPadding(false);
        box.setFocusable(true);
        box.setFocusableInTouchMode(true);
        if (android.os.Build.VERSION.SDK_INT >= 26) box.setDefaultFocusHighlightEnabled(false);
        FrameLayout circle = new FrameLayout(ui);
        View icon = new View(ui) {
            final Paint ink = new Paint(Paint.ANTI_ALIAS_FLAG);
            final Path triangle = new Path();
            @Override protected void onDraw(Canvas canvas) {
                canvas.translate(getWidth()/2f, getHeight()/2f);
                canvas.scale(d, d);
                ink.setColor(box.hasFocus() ? MenuMaterial.focusedInk(ui) : MenuMaterial.primaryInk(ui));
                ink.setStrokeWidth(1.8f);
                ink.setStrokeCap(Paint.Cap.ROUND);
                ink.setStyle(Paint.Style.STROKE);
                if (kind == 0) {
                    for (int radius = 7; radius <= 12; radius += 5) {
                        canvas.drawArc(-radius,-radius,radius,radius,140,80,false,ink);
                        canvas.drawArc(-radius,-radius,radius,radius,-40,80,false,ink);
                    }
                    canvas.drawLine(0,0,0,11,ink);
                    ink.setStyle(Paint.Style.FILL);
                    canvas.drawCircle(0,0,2.5f,ink);
                } else if (kind == 1) {
                    canvas.drawRoundRect(-12,-9,12,9,3,3,ink);
                    ink.setStyle(Paint.Style.FILL);
                    triangle.reset();
                    triangle.moveTo(-3,-5); triangle.lineTo(5,0); triangle.lineTo(-3,5); triangle.close();
                    canvas.drawPath(triangle,ink);
                } else if (kind == 2) {
                    canvas.drawRoundRect(-12,-9,12,9,3,3,ink);
                    canvas.drawLine(-8,-1,0,-1,ink); canvas.drawLine(4,-1,8,-1,ink);
                    canvas.drawLine(-8,4,-5,4,ink); canvas.drawLine(-1,4,8,4,ink);
                } else if (kind == 3) {
                    ink.setStyle(Paint.Style.FILL);
                    ink.setTypeface(Typeface.DEFAULT_BOLD);
                    ink.setTextSize(15);
                    canvas.drawText("\u6587",-13,3,ink);
                    canvas.drawText("A",2,9,ink);
                } else {
                    // Speaker + dual sound waves icon for stereo / dual-mono audio channel routing.
                    triangle.reset();
                    triangle.moveTo(-11,-3.5f); triangle.lineTo(-6,-3.5f);
                    triangle.lineTo(-1,-8.5f); triangle.lineTo(-1,8.5f);
                    triangle.lineTo(-6,3.5f); triangle.lineTo(-11,3.5f); triangle.close();
                    ink.setStyle(Paint.Style.FILL);
                    canvas.drawPath(triangle,ink);
                    ink.setStyle(Paint.Style.STROKE);
                    canvas.drawArc(-3,-6,5,6,-45,90,false,ink);
                    canvas.drawArc(-2,-10,10,10,-45,90,false,ink);
                }
                if ((kind == 2 && captions.standaloneActive())
                        || (kind == 3 && captions.translation.active())
                        || (kind == 4 && actions.audioChannelMode() != 0)) {
                    ink.setStyle(Paint.Style.FILL);
                    ink.setColor(0xff148aff);
                    canvas.drawCircle(0,19,2.8f,ink);
                }
            }
        };
        circle.addView(icon, new LayoutParams(-1, -1));
        box.addView(circle, new LayoutParams(-1, -1));
        styleCircle(box, false);
        return box;
    }

    private TextView buildTooltip() {
        TextView tip = text(13, true, MenuMaterial.primaryInk(ui));
        tip.setSingleLine(true);
        tip.setEllipsize(TextUtils.TruncateAt.END);
        tip.setMaxWidth(dp(260));
        tip.setPadding(dp(12), dp(6), dp(12), dp(6));
        tip.setBackground(MenuMaterial.panel(tip, 12));
        tip.setVisibility(View.INVISIBLE);
        return tip;
    }

    private void setTipVisible(TextView tip, boolean show) {
        tip.animate().cancel();
        if (!android.animation.ValueAnimator.areAnimatorsEnabled()) {
            tip.setAlpha(1f);
            tip.setTranslationY(0f);
            tip.setVisibility(show ? View.VISIBLE : View.INVISIBLE);
            return;
        }
        if (show) {
            tip.setVisibility(View.VISIBLE);
            tip.setAlpha(0f);
            tip.setTranslationY(dp(5));
            tip.animate().alpha(1f).translationY(0f).setDuration(120)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator())
                    .withEndAction(() -> requestTransparentRegion(tip)).start();
        } else if (tip.getVisibility() == View.VISIBLE) {
            tip.animate().alpha(0f).translationY(dp(5)).setDuration(120)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator())
                    .withEndAction(() -> {
                        tip.setVisibility(View.INVISIBLE);
                        tip.setAlpha(1f);
                        tip.setTranslationY(0f);
                    }).start();
        }
    }

    private void styleCard(View view, boolean focused, int radiusDp) {
        View card = (view instanceof ViewGroup && ((ViewGroup) view).getChildCount() == 1)
                ? ((ViewGroup) view).getChildAt(0)
                : view;
        card.setBackground(focused
                ? MenuMaterial.highlight(card, radiusDp)
                : MenuMaterial.panel(card, radiusDp));
        card.animate().scaleX(focused ? 1.025f : 1f).scaleY(focused ? 1.025f : 1f).setDuration(120).start();
        if (card instanceof ViewGroup) {
            int primary = focused ? MenuMaterial.focusedInk(ui) : MenuMaterial.primaryInk(ui);
            int secondary = focused ? MenuMaterial.focusedSecondaryInk(ui) : MenuMaterial.secondaryInk(ui);
            tintText((ViewGroup) card, primary, secondary);
        }
    }

    private void styleCircle(FrameLayout view, boolean focused) {
        FrameLayout circle = (FrameLayout) view.getChildAt(0);
        circle.setBackground(MenuMaterial.circle(circle, focused));
        circle.animate().scaleX(focused ? 1.04f : 1f).scaleY(focused ? 1.04f : 1f).setDuration(120).start();
        circle.getChildAt(0).invalidate();
    }

    private void tintText(ViewGroup group, int primary, int secondary) {
        for (int i = 0; i < group.getChildCount(); i++) {
            View child = group.getChildAt(i);
            if (child instanceof TextView) {
                TextView tv = (TextView) child;
                boolean bold = tv.getTypeface() != null && tv.getTypeface().isBold();
                int tint = bold ? primary : secondary;
                tv.setTextColor(tint);
                if (android.os.Build.VERSION.SDK_INT >= 23) {
                    tv.setCompoundDrawableTintList(android.content.res.ColorStateList.valueOf(tint));
                } else {
                    android.graphics.drawable.Drawable icon = tv.getCompoundDrawablesRelative()[0];
                    if (icon != null) icon.setTint(tint);
                }
            } else if (child instanceof ViewGroup) {
                tintText((ViewGroup) child, primary, secondary);
            }
        }
    }

    private TextView text(int sp, boolean bold, int color) {
        TextView tv = new TextView(ui);
        tv.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        tv.setTextColor(color);
        if (bold) tv.setTypeface(Typeface.DEFAULT_BOLD);
        return tv;
    }

    private int dp(int v) { return Math.round(v * d); }
}
