package local.beck.iptv;

import android.animation.ValueAnimator;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.os.Build;
import android.os.SystemClock;
import android.view.PixelCopy;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import java.util.List;
import java.util.regex.Pattern;
import org.json.JSONArray;

/**
 * Owns playback signal/HUD state synchronization, zap transition frame capture,
 * rapid channel stepping, channel entry banner, and playback status HUD for {@link LiveActivity}.
 */
final class LivePlaybackOverlayController {
    private static final long SIGNAL_DELAY_MS = 320L;
    private static final Pattern CHANNEL_NUMBER_PREFIX = Pattern.compile(
            "(?i)^ch\\s*[0-9]+(?:\\s*[\u00b7\u2022:\uff1a\u2013\u2014-]\\s*|\\s*$)");

    private final LiveActivity host;

    ChannelEntryOverlay channelEntry;
    private android.widget.LinearLayout speechModelSkipOverlay;
    private android.widget.TextView speechModelSkipButton;
    private android.widget.TextView speechModelNoticeBanner;
    private final Runnable hideSpeechModelNotice = () -> {
        if (speechModelNoticeBanner != null) speechModelNoticeBanner.setVisibility(View.GONE);
    };
    private int mediaNotice;
    private boolean signalReady;
    private final Runnable openSignal = () -> { signalReady = true; updateSignal(); };
    private boolean hudHasRenderedOnce;
    private String hudLastChannelId;
    private boolean catalogFailed;

    private ImageView zapImage;
    private View zapDim;
    private Bitmap zapBitmap;
    private boolean zapTransitionActive;
    private long zapCaptureSeq;

    private String pendingZapId;
    private long lastZapAtMs;
    private final Runnable commitZap = this::commitPendingZap;

    private void commitPendingZap() {
        String target = pendingZapId;
        pendingZapId = null;
        if (target != null && host.foreground && !host.isFinishing() && !host.isDestroyed()) {
            select(target);
        }
    }

    LivePlaybackOverlayController(LiveActivity host) {
        this.host = host;
    }

    static String channelBadgeTitle(String name) {
        String trimmed = name.trim();
        String title = CHANNEL_NUMBER_PREFIX.matcher(trimmed).replaceFirst("");
        return title.isEmpty() ? trimmed : title;
    }

    void installZapCover(FrameLayout root) {
        host.zapCover = new FrameLayout(host);
        host.zapCover.setBackgroundColor(Color.BLACK);
        host.zapCover.setVisibility(View.GONE);
        zapImage = new ImageView(host);
        zapImage.setScaleType(ImageView.ScaleType.FIT_CENTER);
        host.zapCover.addView(zapImage, new FrameLayout.LayoutParams(-1, -1));
        zapDim = new View(host);
        zapDim.setBackgroundColor(0x33000000);
        host.zapCover.addView(zapDim, new FrameLayout.LayoutParams(-1, -1));
        root.addView(host.zapCover, new FrameLayout.LayoutParams(-1, -1));
    }

    void installPlaybackOverlays(FrameLayout root) {
        channelEntry = new ChannelEntryOverlay(host);
        root.addView(channelEntry, new FrameLayout.LayoutParams(-1, -1));
        host.playbackHud = new PlaybackHudView(host);
        root.addView(host.playbackHud, new FrameLayout.LayoutParams(-1, -1));
        installSpeechModelSkipOverlay(root);
    }

    private void installSpeechModelSkipOverlay(FrameLayout root) {
        float d = host.getResources().getDisplayMetrics().density;
        android.widget.LinearLayout box = new android.widget.LinearLayout(host);
        box.setOrientation(android.widget.LinearLayout.VERTICAL);
        box.setVisibility(View.GONE);
        android.widget.TextView hint = new android.widget.TextView(host);
        hint.setText(R.string.playback_skip_model_wait_hint);
        hint.setTextColor(0xd2ffffff);
        hint.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 14f);
        hint.setShadowLayer(4f * d, 0, 1f * d, 0xaa000000);
        box.addView(hint);

        android.widget.TextView button = new android.widget.TextView(host);
        button.setText(R.string.playback_skip_model_wait);
        button.setTextColor(Color.WHITE);
        button.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 16f);
        button.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.BOLD));
        button.setPadding(Math.round(18 * d), Math.round(10 * d), Math.round(18 * d), Math.round(10 * d));
        button.setFocusable(true);
        button.setFocusableInTouchMode(false);
        button.setClickable(true);
        android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable();
        bg.setCornerRadius(10 * d);
        bg.setColor(0xcc1e293b);
        bg.setStroke(Math.round(1.5f * d), 0xe6ffffff);
        button.setBackground(bg);
        button.setOnClickListener(v -> {
            if (host.playback != null) host.playback.skipSpeechModelWait();
        });
        android.widget.LinearLayout.LayoutParams btnLp = new android.widget.LinearLayout.LayoutParams(
                android.widget.LinearLayout.LayoutParams.WRAP_CONTENT,
                android.widget.LinearLayout.LayoutParams.WRAP_CONTENT);
        btnLp.topMargin = Math.round(8 * d);
        box.addView(button, btnLp);

        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                android.view.Gravity.BOTTOM | android.view.Gravity.END);
        int edge = Math.round(36 * d);
        lp.setMargins(edge, edge, edge, edge);
        root.addView(box, lp);
        speechModelSkipOverlay = box;
        speechModelSkipButton = button;

        android.widget.TextView notice = new android.widget.TextView(host);
        notice.setTextColor(Color.WHITE);
        notice.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 15f);
        notice.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.BOLD));
        notice.setPadding(Math.round(20 * d), Math.round(10 * d), Math.round(20 * d), Math.round(10 * d));
        notice.setFocusable(false);
        notice.setClickable(false);
        notice.setVisibility(View.GONE);
        android.graphics.drawable.GradientDrawable noticeBg = new android.graphics.drawable.GradientDrawable();
        noticeBg.setCornerRadius(999 * d);
        noticeBg.setColor(0xa6101620);
        noticeBg.setStroke(Math.max(1, Math.round(d)), 0x33ffffff);
        notice.setBackground(noticeBg);
        notice.setShadowLayer(2f * d, 0, 1f * d, 0x99000000);
        FrameLayout.LayoutParams noticeLp = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                android.view.Gravity.TOP | android.view.Gravity.CENTER_HORIZONTAL);
        noticeLp.topMargin = Math.round(28 * d);
        root.addView(notice, noticeLp);
        speechModelNoticeBanner = notice;
    }

    private static boolean isSevereNotice(int resId) {
        return resId == R.string.caption_readiness_speech_missing
                || resId == R.string.caption_readiness_ocr_missing
                || resId == R.string.caption_readiness_remote_asr_unconfigured
                || resId == R.string.caption_readiness_remote_asr_unreachable
                || resId == R.string.caption_readiness_translation_missing
                || resId == R.string.caption_readiness_translation_unconfigured
                || resId == R.string.caption_readiness_translation_unreachable
                || resId == R.string.caption_error_remote_asr_auth
                || resId == R.string.caption_error_remote_asr_quota
                || resId == R.string.caption_error_remote_asr_endpoint
                || resId == R.string.caption_error_remote_asr_disconnected
                || resId == R.string.caption_error_translation_auth
                || resId == R.string.caption_error_translation_quota
                || resId == R.string.caption_error_translation_disconnected;
    }

    void showSpeechModelNotice(int resId) {
        if (speechModelNoticeBanner == null || resId == 0) return;
        host.clock.removeCallbacks(hideSpeechModelNotice);
        speechModelNoticeBanner.animate().cancel();
        speechModelNoticeBanner.setText(resId);
        speechModelNoticeBanner.setAlpha(0f);
        speechModelNoticeBanner.setVisibility(View.VISIBLE);
        speechModelNoticeBanner.animate().alpha(1f).setDuration(200).start();
        long durationMs = isSevereNotice(resId) ? 10_000L : 3_500L;
        host.clock.postDelayed(hideSpeechModelNotice, durationMs);
    }

    private void updateSpeechModelSkipOverlay(boolean show) {
        if (speechModelSkipOverlay == null) return;
        int next = show ? View.VISIBLE : View.GONE;
        if (speechModelSkipOverlay.getVisibility() != next) {
            speechModelSkipOverlay.setVisibility(next);
            if (show && speechModelSkipButton != null) {
                speechModelSkipButton.requestFocus();
            }
        }
    }

    void removeOverlaysForRebuild(FrameLayout root) {
        channelEntry.clear();
        root.removeView(channelEntry);
        root.removeView(host.playbackHud);
        if (speechModelSkipOverlay != null) {
            root.removeView(speechModelSkipOverlay);
            speechModelSkipOverlay = null;
            speechModelSkipButton = null;
        }
        if (speechModelNoticeBanner != null) {
            host.clock.removeCallbacks(hideSpeechModelNotice);
            root.removeView(speechModelNoticeBanner);
            speechModelNoticeBanner = null;
        }
    }

    boolean isNoticeClear() {
        return mediaNotice == 0;
    }

    void markCatalogFailed() {
        catalogFailed = true;
        updateSignal();
    }

    void onChannelSelected() {
        hudLastChannelId = null;
        signalReady = false;
        host.clock.removeCallbacks(openSignal);
        if (mediaNotice != 0 || zapTransitionActive) host.clock.postDelayed(openSignal, SIGNAL_DELAY_MS);
    }

    private static final long BRIEF_INTERRUPTION_SIGNAL_DELAY_MS = 2_500;

    private static boolean isBriefInterruptionNotice(int notice) {
        return notice == R.string.playback_wait_data
                || notice == R.string.playback_reconnecting
                || notice == R.string.playback_action_reconnect
                || notice == R.string.playback_action_retry;
    }

    void mediaMessage(int notice) {
        if (host.playback != null && host.playback.playingSource() != 0) host.startDirectoryPreparation();
        if (host.startup != null && host.playback != null && host.playback.playingSource() != 0
                && notice != R.string.playback_failed_signal)
            host.startup.reveal(host::dismissStartup);
        if (host.playback != null && host.playback.playingSource() != 0 && notice != R.string.playback_failed_signal) {
            host.onboarding.maybeShowLiveOnboardingHint();
        }
        boolean wasBusy = host.playbackBusy;
        host.playbackBusy = host.playback != null && host.playback.transitioning();
        if (!wasBusy && host.playbackBusy) {
            host.refresh.pauseGuides();
            // An interrupted batch can finish before the first frame arrives.
            if (host.foreground && host.updating) {
                host.refresh.rescheduleDueAfterResume();
            }
        }
        if (wasBusy && !host.playbackBusy) {
            host.refresh.scheduleGuides(Core.Wake.RESUME);
            if (host.statusHud != null) host.statusHud.guideChanged();
        }
        boolean wasShowingNotice = mediaNotice != 0;
        mediaNotice = notice;
        boolean hasPicture = host.playback != null && host.playback.playingSource() != 0 && host.selectedId != null;
        if (notice == 0) {
            host.clock.removeCallbacks(openSignal);
            signalReady = false;
        } else if (notice == R.string.playback_preparing_speech_model) {
            host.clock.removeCallbacks(openSignal);
            signalReady = true;
            if (host.startup != null) host.dismissStartup();
        } else if (!wasShowingNotice) {
            host.clock.removeCallbacks(openSignal);
            long delay = (hasPicture && isBriefInterruptionNotice(notice))
                    ? BRIEF_INTERRUPTION_SIGNAL_DELAY_MS : SIGNAL_DELAY_MS;
            host.clock.postDelayed(openSignal, delay);
        }
        if (!host.foreground) {
            updateSignal();
            return;
        }
        updatePlaybackOverlays();
        if (host.sourceMenu && host.selectedId != null) {
            try { host.playbackMenus.playbackSources(host.list.getSelectedItemPosition()); }
            catch (IllegalStateException e) { host.channels(); }
        }
        host.panelController.clearNotice();
    }

    void updateSignal() {
        if (host.playbackSignal == null) return;
        boolean hasPicture = host.playback != null && host.playback.playingSource() != 0 && host.selectedId != null;
        int notice = mediaNotice;
        if (notice == 0 && !hasPicture) {
            notice = host.catalog == null ? R.string.wait_loading_content
                    : host.selectedId != null ? R.string.playback_connect_source
                    : host.rows.isEmpty() ? R.string.add_playlist_source
                    : R.string.playback_select_channel;
        }
        if (hasPicture && mediaNotice == 0) {
            clearZapCover(true);
        } else if (signalReady || notice == R.string.playback_failed_signal || host.selectedId == null || host.startup != null) {
            clearZapCover(false);
        }
        boolean holdZapFrame = zapTransitionActive && !signalReady
                && notice != R.string.playback_failed_signal && host.selectedId != null;
        boolean visible = host.startup == null && !holdZapFrame && (!hasPicture || (signalReady && notice != 0));
        boolean briefBlur = host.startup == null && hasPicture && !visible && isBriefInterruptionNotice(notice)
                && !host.panel.isShown() && !host.playbackMenus.playbackStatusVisible();
        if (host.videoStage != null && android.os.Build.VERSION.SDK_INT >= 31) {
            host.videoStage.setRenderEffect(briefBlur
                    ? android.graphics.RenderEffect.createBlurEffect(24f, 24f, android.graphics.Shader.TileMode.CLAMP)
                    : null);
        }
        if (channelEntry != null && host.playback != null && host.selectedId != null) {
            boolean ready = host.startup == null && hasPicture && !host.playback.transitioning() && mediaNotice == 0;
            boolean waitingInLive = visible && !ready && (!host.panel.isShown() || host.directoryOpen) && !host.playbackMenus.playbackStatusVisible();
            channelEntry.update(ready, waitingInLive, host.playback.captions().programmeDelayMs());
        }
        host.playbackSignal.update(notice, visible);
        syncAndroidHud(hasPicture, notice);
    }

    void updateHudProgram(PlaybackHudView.ProgramInfo info) {
        if (host.playbackHud != null) host.playbackHud.updateProgram(info);
    }

    private void syncAndroidHud(boolean hasPicture, int notice) {
        if (host.playbackHud == null) return;
        boolean emptyLibrary = host.selectedId == null && (host.sources == null || host.sources.length() == 0);
        boolean directoryMenuOpen = host.directoryOpen && host.panel.isShown();
        boolean blockingPanelOpen = host.panel.isShown() && !host.directoryOpen;
        host.playbackHud.setAlignRight(directoryMenuOpen);
        if (host.startup != null || blockingPanelOpen || host.playbackMenus.playbackStatusVisible()
                || host.onboarding.isWelcomeCardVisible() || emptyLibrary) {
            host.playbackHud.dismiss();
            updateSpeechModelSkipOverlay(false);
            return;
        }
        updateSpeechModelSkipOverlay(!directoryMenuOpen && notice == R.string.playback_preparing_speech_model);
        String engine = host.playback == null ? "TVEngine" : host.playback.engineDescription();
        PlaybackHudView.LaunchMode mode = hudHasRenderedOnce
                ? PlaybackHudView.LaunchMode.CHANNEL_SWITCH : PlaybackHudView.LaunchMode.COLD_START;
        if (catalogFailed) {
            host.playbackHud.prepareCatalogue(engine);
            host.playbackHud.onFailed(host.getString(R.string.can_t_load_channel_list), "");
            return;
        }
        if (host.selectedId == null && host.catalog == null) {
            host.playbackHud.prepareCatalogue(engine);
            return;
        }
        if (host.selectedId != null && !host.selectedId.equals(hudLastChannelId)) {
            hudLastChannelId = host.selectedId;
            host.playbackHud.beginChannel(mode, engine);
        }
        if (notice == R.string.playback_select_channel || notice == R.string.add_playlist_source) {
            host.playbackHud.dismiss();
            return;
        }
        if (notice == R.string.playback_fail_ended) {
            host.playbackHud.onNeutral(host.getString(notice));
            return;
        }
        if (notice == R.string.playback_failed_signal) {
            PlaybackFailure failure = host.playback == null ? null : host.playback.failure();
            String reason = host.getString(failure == null ? R.string.playback_fail_unknown : failure.reason);
            if (failure == null || failure.singleLine()) {
                host.playbackHud.onNeutral(reason);
            } else if (failure.showCounts()) {
                host.playbackHud.onFailed(reason, host.getString(R.string.playback_attempt_counts,
                        failure.lineCount, failure.engineCount));
            } else {
                host.playbackHud.onFailed(host.getString(R.string.playback_failure_title), reason);
            }
            return;
        }
        if (notice == R.string.playback_preparing_speech_model && host.playback != null) {
            String modelName = SpeechModelWarmup.loadingDisplayName();
            host.playbackHud.enterSpeechModelWait(modelName, engine);
            return;
        }
        if (notice == R.string.playback_caption_sync && host.playback != null) {
            host.playbackHud.enterTranslationMode(host.playback.captions(), engine, host.playback.captionDelayFollowsChannelLoad());
            return;
        }
        if (notice != 0) {
            if (notice == R.string.playback_preparing_av) {
                host.playbackHud.updateStage(PlaybackHudView.Stage.DECODING, mode, engine);
            } else if (notice == R.string.playback_wait_data) {
                host.playbackHud.updateStage(PlaybackHudView.Stage.BUFFERING, mode, engine);
            } else if (notice == R.string.playback_change_source || notice == R.string.playback_refresh_sources
                    || notice == R.string.playback_reconnecting || notice == R.string.playback_change_engine
                    || notice == R.string.playback_action_retry || notice == R.string.playback_action_reconnect) {
                host.playbackHud.updateRetry(host.getString(notice), mode, engine);
            } else {
                host.playbackHud.updateStage(PlaybackHudView.Stage.CONNECTING, mode, engine);
            }
            return;
        }
        if (hasPicture && !host.playback.transitioning()) {
            hudHasRenderedOnce = true;
            host.playbackHud.onFirstFrameRendered();
        }
    }

    void updatePlaybackOverlays() {
        updateSignal();
        if (host.playback != null) {
            host.playback.captions().lifted(host.panel.isShown() || (host.statusHud != null && host.statusHud.isOpen()));
        }
    }

    String playbackChannelName() {
        for (String id : new String[] { host.canonical, host.selectedId }) {
            String candidate = id == null ? null : host.channelName(id);
            if (candidate == null) continue;
            String name = CHANNEL_NUMBER_PREFIX.matcher(candidate.trim()).replaceFirst("");
            if (!name.isEmpty()) return name;
        }
        return host.getString(R.string.playback_status);
    }

    void status(int focus) {
        host.settingsPresentation = false;
        host.settingsFromPlayback = false;
        host.input.resetExitBack();
        if (host.core == null || host.rootContainer == null) return;
        host.panelController.clearPanelForm();
        host.settingsRail.show(-1);
        host.panelController.hideProgrammePreview();
        host.playbackMenus.playbackStatusSubpage = false;
        host.pageGeneration++;
        host.closeBrowser();
        host.sourceMenu = false;
        host.directoryOpen = false;
        host.panelController.clearNotice();
        host.panel.animate().cancel();
        host.panel.setAlpha(1f);
        host.panel.setTranslationX(0f);
        host.panel.setVisibility(View.GONE);
        host.browsingSettings = true;
        if (host.statusHud == null) {
            host.statusHud = new PlaybackStatusHud(host, host.core, host.playback.captions(), new PlaybackStatusHud.Actions() {
                @Override public void onSettings() {
                    host.settingsFromPlayback = true;
                    host.settings(0);
                }
                @Override public void onChannelInfo() { host.playbackMenus.channelInfoMenu(0); }
                @Override public void onSources() { host.playbackMenus.playbackSources(-1); }
                @Override public void onTranslationSetup() { host.playbackMenus.openTranslationSettings(); }
                @Override public void onEngine() { host.playbackMenus.players(1); }
                @Override public void onSelectAudioChannel(int mode) { host.playback.setAudioChannelMode(mode); }
                @Override public int audioChannelMode() { return host.playback.audioChannelMode(); }
                @Override public void onDismiss() { host.live(); }
                @Override public void onInteraction() { host.playbackMenus.armPlaybackStatusTimeout(); }
            });
            host.rootContainer.addView(host.statusHud, new FrameLayout.LayoutParams(-1, -1));
        }
        String srcName = host.playback.playingSource() > 0 ? host.playbackMenus.sourceName(host.playback.playingSource()) : null;
        host.statusHud.show(playbackChannelName(), srcName, host.playback.currentEngine(), host.canonical, focus);
        host.playbackMenus.armPlaybackStatusTimeout();
        updatePlaybackOverlays();
    }

    void discardStatusHud() {
        if (host.statusHud != null) {
            host.statusHud.hide();
            host.rootContainer.removeView(host.statusHud);
            host.statusHud = null;
            host.playback.captions().stateChanged = () -> {};
            host.playbackMenus.armPlaybackStatusTimeout();
        }
    }

    private SurfaceView findActiveSurfaceView(ViewGroup group) {
        if (group == null) return null;
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View child = group.getChildAt(i);
            if (child instanceof SurfaceView sv && sv.getVisibility() == View.VISIBLE) return sv;
            if (child instanceof ViewGroup vg) {
                SurfaceView found = findActiveSurfaceView(vg);
                if (found != null) return found;
            }
        }
        return null;
    }

    void setInPlaceTranslationHold(boolean active) {
        if (!active) {
            clearZapCover(true);
            if (host.playbackHud != null) host.playbackHud.dismissTranslationHold();
            return;
        }
        if (host.playback != null && host.playbackHud != null) {
            host.playbackHud.enterTranslationMode(host.playback.captions(), "TVEngine", false);
        }
        SurfaceView sv = findActiveSurfaceView(host.videoStage);
        if (Build.VERSION.SDK_INT < 24 || sv == null || sv.getHolder().getSurface() == null
                || !sv.getHolder().getSurface().isValid()
                || sv.getWidth() <= 0 || sv.getHeight() <= 0) {
            return;
        }
        final long seq = ++zapCaptureSeq;
        zapTransitionActive = true;
        final Bitmap small = Bitmap.createBitmap(240, 135, Bitmap.Config.ARGB_8888);
        try {
            PixelCopy.request(sv, small, copyResult -> {
                if (seq != zapCaptureSeq || host.isFinishing() || host.isDestroyed()) {
                    small.recycle();
                    return;
                }
                if (copyResult == PixelCopy.SUCCESS && host.zapCover != null && zapImage != null) {
                    boxBlur(small, 6);
                    Bitmap old = zapBitmap;
                    zapBitmap = small;
                    zapImage.setImageBitmap(small);
                    if (old != null && old != small && !old.isRecycled()) old.recycle();
                    host.zapCover.animate().cancel();
                    host.zapCover.setAlpha(0f);
                    host.zapCover.setVisibility(View.VISIBLE);
                    host.zapCover.animate().alpha(1f).setDuration(120)
                            .setInterpolator(new DecelerateInterpolator()).start();
                    if (zapDim != null) {
                        zapDim.animate().cancel();
                        zapDim.setAlpha(1f);
                    }
                } else {
                    small.recycle();
                    zapTransitionActive = false;
                }
            }, host.clock);
        } catch (IllegalArgumentException | IllegalStateException ignored) {
            small.recycle();
            zapTransitionActive = false;
        }
    }

    /** Fast 2-pass separable box blur on a small downscaled bitmap (~2ms for 240x135, zero ongoing GPU cost). */
    private static void boxBlur(Bitmap bmp, int radius) {
        int w = bmp.getWidth(), h = bmp.getHeight();
        int[] src = new int[w * h];
        int[] tmp = new int[w * h];
        bmp.getPixels(src, 0, w, 0, 0, w, h);
        int div = radius * 2 + 1;
        for (int pass = 0; pass < 2; pass++) {
            for (int y = 0; y < h; y++) {
                int row = y * w;
                int rSum = 0, gSum = 0, bSum = 0;
                for (int i = -radius; i <= radius; i++) {
                    int p = src[row + Math.max(0, Math.min(w - 1, i))];
                    rSum += (p >> 16) & 0xff;
                    gSum += (p >> 8) & 0xff;
                    bSum += p & 0xff;
                }
                for (int x = 0; x < w; x++) {
                    tmp[row + x] = 0xff000000 | ((rSum / div) << 16) | ((gSum / div) << 8) | (bSum / div);
                    int add = src[row + Math.min(w - 1, x + radius + 1)];
                    int rem = src[row + Math.max(0, x - radius)];
                    rSum += ((add >> 16) & 0xff) - ((rem >> 16) & 0xff);
                    gSum += ((add >> 8) & 0xff) - ((rem >> 8) & 0xff);
                    bSum += (add & 0xff) - (rem & 0xff);
                }
            }
            for (int x = 0; x < w; x++) {
                int rSum = 0, gSum = 0, bSum = 0;
                for (int i = -radius; i <= radius; i++) {
                    int p = tmp[Math.max(0, Math.min(h - 1, i)) * w + x];
                    rSum += (p >> 16) & 0xff;
                    gSum += (p >> 8) & 0xff;
                    bSum += p & 0xff;
                }
                for (int y = 0; y < h; y++) {
                    src[y * w + x] = 0xff000000 | ((rSum / div) << 16) | ((gSum / div) << 8) | (bSum / div);
                    int add = tmp[Math.min(h - 1, y + radius + 1) * w + x];
                    int rem = tmp[Math.max(0, y - radius) * w + x];
                    rSum += ((add >> 16) & 0xff) - ((rem >> 16) & 0xff);
                    gSum += ((add >> 8) & 0xff) - ((rem >> 8) & 0xff);
                    bSum += (add & 0xff) - (rem & 0xff);
                }
            }
        }
        bmp.setPixels(src, 0, w, 0, 0, w, h);
    }

    void clearZapCover(boolean animate) {
        zapTransitionActive = false;
        zapCaptureSeq++;
        if (host.zapCover == null) return;
        host.zapCover.animate().cancel();
        if (host.zapCover.getVisibility() != View.VISIBLE) return;
        if (animate && ValueAnimator.areAnimatorsEnabled()) {
            host.zapCover.animate().alpha(0f).setDuration(120)
                    .setInterpolator(new DecelerateInterpolator())
                    .withEndAction(() -> {
                        if (!zapTransitionActive) {
                            host.zapCover.setVisibility(View.GONE);
                            host.zapCover.setAlpha(1f);
                        }
                    }).start();
        } else {
            host.zapCover.setVisibility(View.GONE);
            host.zapCover.setAlpha(1f);
        }
    }

    void releaseZapBitmap() {
        if (zapBitmap != null) {
            zapBitmap.recycle();
            zapBitmap = null;
        }
    }

    // Programme tokens belong to the open guide page. A retry only needs the channel ID.
    void select(String id) {
        cancelPendingZap();
        host.liveSelection = true;
        boolean switchingLive = host.playback != null && host.playback.playingSource() != 0
                && host.selectedId != null && !id.equals(host.selectedId) && !host.panel.isShown();
        SurfaceView sv = switchingLive ? findActiveSurfaceView(host.videoStage) : null;
        if (switchingLive && Build.VERSION.SDK_INT >= 24
                && sv != null && sv.getHolder().getSurface() != null
                && sv.getHolder().getSurface().isValid()
                && sv.getWidth() > 0 && sv.getHeight() > 0) {
            final long seq = ++zapCaptureSeq;
            zapTransitionActive = true;
            if (zapBitmap == null || zapBitmap.isRecycled() || zapBitmap.getWidth() != 480) {
                if (zapBitmap != null && !zapBitmap.isRecycled()) zapBitmap.recycle();
                zapBitmap = Bitmap.createBitmap(480, 270, Bitmap.Config.RGB_565);
            }
            // Show new channel banner immediately (< 16ms) for instant remote feedback.
            String targetName = host.channelName(id);
            if (targetName != null) channelEntry.open(targetName, id, true);
            final boolean[] committed = { false };
            Runnable commit = () -> {
                if (committed[0] || seq != zapCaptureSeq || host.isFinishing() || host.isDestroyed()) return;
                committed[0] = true;
                host.playback.select(id);
                host.didSelect(id);
            };
            host.clock.postDelayed(commit, 25);
            try {
                PixelCopy.request(sv, zapBitmap, copyResult -> {
                    if (seq != zapCaptureSeq || host.isFinishing() || host.isDestroyed()) return;
                    if (copyResult == PixelCopy.SUCCESS && host.zapCover != null && zapImage != null) {
                        zapImage.setImageBitmap(zapBitmap);
                        host.zapCover.animate().cancel();
                        host.zapCover.setAlpha(1f);
                        host.zapCover.setVisibility(View.VISIBLE);
                        if (zapDim != null) {
                            zapDim.animate().cancel();
                            zapDim.setAlpha(0f);
                            zapDim.animate().alpha(1f).setDuration(120).start();
                        }
                    } else {
                        zapTransitionActive = false;
                    }
                    host.clock.removeCallbacks(commit);
                    commit.run();
                }, host.clock);
                return;
            } catch (IllegalArgumentException | IllegalStateException ignored) {
                host.clock.removeCallbacks(commit);
                zapTransitionActive = false;
            }
        }
        clearZapCover(false);
        host.playback.select(id);
        host.didSelect(id);
    }

    void cancelPendingZap() {
        host.clock.removeCallbacks(commitZap);
        pendingZapId = null;
    }

    private void scheduleZap(String targetId) {
        long now = SystemClock.elapsedRealtime();
        boolean rapidRepeat = pendingZapId != null || (now - lastZapAtMs) < 350;
        lastZapAtMs = now;
        host.clock.removeCallbacks(commitZap);
        if (!rapidRepeat) {
            pendingZapId = null;
            if (host.foreground && !host.isFinishing() && !host.isDestroyed()) select(targetId);
            return;
        }
        pendingZapId = targetId;
        String name = host.channelName(targetId);
        if (name != null) channelEntry.open(name, targetId, true);
        host.clock.postDelayed(commitZap, 160);
    }

    void adjacent(int delta) {
        String activeId = pendingZapId != null ? pendingZapId : host.selectedId;
        boolean original = activeId != null && activeId.startsWith("raw:");
        JSONArray selected = host.personalMenu == null ? new JSONArray() : host.personalMenu.selectedIds();
        if (!original && selected.length() > 0 && (activeId == null || PersonalMenu.contains(selected, activeId))) {
            int current = delta > 0 ? -1 : selected.length();
            for (int i = 0; i < selected.length(); i++) {
                if (selected.optString(i).equals(activeId)) { current = i; break; }
            }
            int next = current + delta;
            if (next >= 0 && next < selected.length()) scheduleZap(selected.optString(next));
            return;
        }
        List<ChannelDirectory.Row> order = original ? host.raw : host.rows;
        if (order.isEmpty()) return;
        ChannelDirectory.Location location = activeId == null ? null : host.catalog.locations.get(activeId);
        int current = location != null ? location.inList : delta > 0 ? -1 : order.size();
        int next = current + delta;
        if (next >= 0 && next < order.size()) scheduleZap(order.get(next).id);
    }
}
