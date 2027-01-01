package local.beck.iptv;

import android.os.SystemClock;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;

/**
 * Handles remote-control key normalization, short/long press centre dispatch,
 * snapshot translation shortcut, and double-back-to-exit for {@link LiveActivity}.
 */
final class LiveInputController {
    private final LiveActivity host;
    private final SnapshotShortcut snapshotShortcut = new SnapshotShortcut();

    private boolean centreDown;
    private boolean longPress;
    private String pressedChannel;
    private long lastExitBackMs;

    LiveInputController(LiveActivity host) {
        this.host = host;
    }

    void resetExitBack() {
        lastExitBackMs = 0;
    }

    void onPause() {
        lastExitBackMs = 0;
    }

    void onStop() {
        centreDown = false;
    }

    void onTouchEvent(MotionEvent event) {
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN && host.playbackMenus.playbackStatusVisible()) {
            host.playbackMenus.armPlaybackStatusTimeout();
        }
    }

    static int normalizeRemoteKey(int key) {
        if (key == KeyEvent.KEYCODE_ESCAPE) return KeyEvent.KEYCODE_BACK;
        if (key == KeyEvent.KEYCODE_NUMPAD_ENTER) return KeyEvent.KEYCODE_ENTER;
        return key;
    }

    // Decide short vs. long press before opening a panel, so key-up cannot select its first row.
    boolean dispatchKeyEvent(KeyEvent event) {
        if (event.getAction() == KeyEvent.ACTION_DOWN) {
            host.markInputActivity();
            if (host.playbackMenus.playbackStatusVisible()) host.playbackMenus.armPlaybackStatusTimeout();
        }
        int key = normalizeRemoteKey(event.getKeyCode());
        boolean liveShortcut = host.foreground && !host.busy && !host.onboarding.isWelcomeCardVisible()
                && host.selectedId != null && host.playback != null && host.panel.getVisibility() != View.VISIBLE
                && !host.playbackMenus.playbackStatusVisible() && host.playback.captions().translationFeatureEnabled();
        SnapshotShortcut.Action action = snapshotShortcut.handle(key, event.getAction(), event.getRepeatCount(),
                liveShortcut ? host.playback.captions().snapshotKey() : 0);
        if (action == SnapshotShortcut.Action.CONSUME) return true;
        if (action == SnapshotShortcut.Action.TOGGLE) {
            lastExitBackMs = 0;
            host.overlays.channelEntry.dismiss();
            SourceCaptions captions = host.playback.captions();
            if (captions.hasSnapshotBubbles()) captions.dismissSnapshotBubbles();
            else captions.translateCurrentScreen();
            return true;
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && key != KeyEvent.KEYCODE_BACK) {
            lastExitBackMs = 0;
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && host.playback != null
                && host.playback.isWaitingForSpeechModel()
                && !host.panel.isShown() && !host.playbackMenus.playbackStatusVisible()) {
            if (key == KeyEvent.KEYCODE_BACK || key == KeyEvent.KEYCODE_DPAD_CENTER || key == KeyEvent.KEYCODE_ENTER) {
                host.playback.skipSpeechModelWait();
                return true;
            }
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && key == KeyEvent.KEYCODE_BACK
                && host.playback != null && host.playback.captions().hasSnapshotBubbles()) {
            host.playback.captions().dismissSnapshotBubbles();
            return true;
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && (key == KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE || key == KeyEvent.KEYCODE_MENU
                || key == KeyEvent.KEYCODE_BACK || key == KeyEvent.KEYCODE_ENTER
                || (key >= KeyEvent.KEYCODE_DPAD_UP && key <= KeyEvent.KEYCODE_DPAD_CENTER))) {
            host.overlays.channelEntry.dismiss();
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && (key == KeyEvent.KEYCODE_BACK
                || key == KeyEvent.KEYCODE_ENTER || (key >= KeyEvent.KEYCODE_DPAD_UP && key <= KeyEvent.KEYCODE_DPAD_CENTER))) {
            host.panelController.handlePendingFocusOnKey(key);
            host.dismissStartup();
        }
        if (host.onboarding.isLiveHintVisible() && event.getAction() == KeyEvent.ACTION_DOWN) {
            host.onboarding.hideOnboardingHint();
        }
        if (host.onboarding.isWelcomeCardVisible()) {
            if (key == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_DOWN) {
                if (event.getRepeatCount() != 0) return true;
                handleExitBack();
                return true;
            }
            return false;
        }
        if (host.catalog == null && host.foreground && (key == KeyEvent.KEYCODE_DPAD_CENTER || key == KeyEvent.KEYCODE_ENTER
                || key == KeyEvent.KEYCODE_DPAD_LEFT || key == KeyEvent.KEYCODE_DPAD_RIGHT
                || key == KeyEvent.KEYCODE_DPAD_UP || key == KeyEvent.KEYCODE_DPAD_DOWN)) {
            if ((key == KeyEvent.KEYCODE_DPAD_LEFT && !host.channelNavigationEnabled)
                    || (key == KeyEvent.KEYCODE_DPAD_RIGHT && !host.programmeRulesEnabled)) return true;
            if (event.getAction() == KeyEvent.ACTION_DOWN) {
                host.recordEarlyNavigationKey(key);
            }
            return true;
        }
        if (host.directoryOpen && host.menu != null && event.getAction() == KeyEvent.ACTION_DOWN && host.menu.move(key)) {
            return true;
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && host.panelController.handleListDirectionKey(key)) {
            return true;
        }
        if (!host.busy && host.catalog != null && (key == KeyEvent.KEYCODE_DPAD_CENTER || key == KeyEvent.KEYCODE_ENTER)) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                pressedChannel = (host.directoryOpen && host.menu != null) ? host.menu.focusedChannel() : null;
                // A focused HUD button owns both events even when the directory panel is hidden.
                centreDown = pressedChannel != null || (host.panel.getVisibility() != View.VISIBLE
                        && (host.statusHud == null || !host.statusHud.isOpen()));
                longPress = false;
            }
            if (centreDown) {
                // A queued key-up can beat ListView's delayed long-click callback.
                boolean held = event.isLongPress()
                        || event.getEventTime() - event.getDownTime() >= ViewConfiguration.getLongPressTimeout();
                boolean released = event.getAction() == KeyEvent.ACTION_UP;
                if (!longPress && !event.isCanceled() && (held || released)) {
                    longPress = held;
                    if (pressedChannel != null) {
                        if (host.directoryOpen && host.menu != null && pressedChannel.equals(host.menu.focusedChannel())) {
                            host.menu.activate(held);
                        }
                    } else if (host.panel.getVisibility() != View.VISIBLE) {
                        if (held) host.openLibrarySearch();
                        else host.status(0);
                    }
                }
                if (released) {
                    centreDown = false;
                    pressedChannel = null;
                }
                return true;
            }
        }
        return false;
    }

    boolean onKeyDown(int rawKey, KeyEvent event) {
        int key = normalizeRemoteKey(rawKey);
        if (host.busy) return true;
        if (host.onboarding.isWelcomeCardVisible()) return false;
        if (host.catalog == null) return false;
        try {
            if (key == KeyEvent.KEYCODE_BACK) {
                if (event.getRepeatCount() != 0) return true;
                if (host.playbackMenus.dismissTranslationDialogIfShowing()) {
                    return true;
                }
                if (host.statusHud != null && host.statusHud.isOpen()) {
                    if (!host.statusHud.collapsePicker() && !host.statusHud.collapseCaption() && !host.statusHud.collapseGuide()) {
                        host.live();
                    }
                    return true;
                }
                if (host.panelForm instanceof SourceCardPanel cards && cards.consumeBack()) return true;
                if (host.panel.getVisibility() != View.VISIBLE) {
                    handleExitBack();
                } else if (host.back != null) {
                    host.navigatingBack = true;
                    try { host.back.run(); } finally { host.navigatingBack = false; }
                } else host.live();
                return true;
            }
            if (host.statusHud != null && host.statusHud.isOpen()) return false;
            if (host.panel.getVisibility() != View.VISIBLE && key == KeyEvent.KEYCODE_DPAD_LEFT) {
                if (host.channelNavigationEnabled) host.channels();
            } else if (host.panel.getVisibility() != View.VISIBLE
                    && (key == KeyEvent.KEYCODE_DPAD_RIGHT || key == KeyEvent.KEYCODE_GUIDE)) {
                host.programmes();
            } else if (host.panel.getVisibility() != View.VISIBLE
                    && (key == KeyEvent.KEYCODE_DPAD_DOWN || key == KeyEvent.KEYCODE_CHANNEL_DOWN || key == KeyEvent.KEYCODE_PAGE_DOWN)) {
                host.overlays.adjacent(1);
            } else if (host.panel.getVisibility() != View.VISIBLE
                    && (key == KeyEvent.KEYCODE_DPAD_UP || key == KeyEvent.KEYCODE_CHANNEL_UP || key == KeyEvent.KEYCODE_PAGE_UP)) {
                host.overlays.adjacent(-1);
            } else if (host.panel.getVisibility() != View.VISIBLE && key == KeyEvent.KEYCODE_INFO) {
                host.status(0);
            } else {
                return false;
            }
        } catch (IllegalStateException e) {
            host.message(host.getString(R.string.content_updated_select_again));
        }
        return true;
    }

    private void handleExitBack() {
        long now = SystemClock.elapsedRealtime();
        if (lastExitBackMs != 0 && now - lastExitBackMs <= 2_000) {
            lastExitBackMs = 0;
            host.finish();
        } else {
            lastExitBackMs = now;
            host.panelController.showTransientBadge(host.getString(R.string.press_back_again_to_exit), 2_000);
        }
    }
}
