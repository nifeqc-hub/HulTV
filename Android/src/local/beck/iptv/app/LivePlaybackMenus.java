package local.beck.iptv;

import android.app.AlertDialog;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * In-playback status submenus: channel info, programme favorite keywords,
 * source/line picker, playback engine picker, and live translation dialog.
 */
final class LivePlaybackMenus {
    private final LiveActivity host;
    boolean playbackStatusSubpage;
    boolean playbackTranslationDialog;
    private AlertDialog translationSettings;
    private final Runnable closeIdlePlaybackStatus = this::closeIdlePlaybackStatus;

    LivePlaybackMenus(LiveActivity host) {
        this.host = host;
    }

    boolean playbackStatusVisible() {
        return playbackStatusSubpage || (host.statusHud != null && host.statusHud.isOpen());
    }

    void armPlaybackStatusTimeout() {
        host.clock.removeCallbacks(closeIdlePlaybackStatus);
        if (!host.resumed || playbackTranslationDialog || !playbackStatusVisible()) return;
        boolean submenu = playbackStatusSubpage
                || (host.statusHud != null && host.statusHud.hasOpenSubmenu());
        host.clock.postDelayed(closeIdlePlaybackStatus, submenu ? 20_000 : 10_000);
    }

    void cancelPlaybackStatusTimeout() {
        host.clock.removeCallbacks(closeIdlePlaybackStatus);
    }

    private void closeIdlePlaybackStatus() {
        if (!host.resumed || playbackTranslationDialog || !playbackStatusVisible()) return;
        host.live();
    }

    void playbackStatusPage(String name, Runnable parent) {
        host.page(name, parent);
        playbackStatusSubpage = true;
        armPlaybackStatusTimeout();
    }

    boolean dismissTranslationDialogIfShowing() {
        if (translationSettings != null && translationSettings.isShowing()) {
            translationSettings.dismiss();
            return true;
        }
        return false;
    }

    void dismissTranslationDialog() {
        if (translationSettings != null) translationSettings.dismiss();
    }

    void channelInfoMenu(int focus) {
        playbackStatusPage(host.playbackChannelName(), () -> host.status(3));
        host.panelGravity(Gravity.START);
        host.panelWidth(host.dp(340));
        if (host.canonical != null) {
            host.personalMenu.controls(host.canonical);
            String currentTitle = currentAiringTitle(host.canonical);
            if (currentTitle != null) {
                boolean progSaved = host.core.request("kind", "programmeFavoriteStatus", "title", currentTitle)
                        .optBoolean("saved", false);
                int progIdx = host.actions.size();
                host.add(host.getString(progSaved ? R.string.prog_saved : R.string.prog_save_current) + "  ·  " + currentTitle, () -> {
                    JSONArray candidates = host.core.request("kind", "programmeFavoriteCandidates", "title", currentTitle)
                            .optJSONArray("candidates");
                    if (candidates != null && candidates.length() > 1) {
                        programmeFavoriteKeywordsMenu(currentTitle, progIdx, 0);
                    } else {
                        JSONObject reply = host.core.request("kind", "favoriteProgramme", "title", currentTitle, "enabled", !progSaved);
                        host.applyProgrammeRulesSettings(reply.optJSONObject("programme_rules_settings"));
                        host.message(host.getString(reply.optBoolean("saved", !progSaved) ? R.string.prog_saved_toast : R.string.prog_unsaved_toast));
                        channelInfoMenu(progIdx);
                    }
                });
            }
            int guideIdx = host.actions.size();
            host.add(host.getString(R.string.link_guide), () -> new ChannelSchedule(host, host.core, host.canonical, () -> channelInfoMenu(guideIdx)).openBinding());
            int showIdx = host.actions.size();
            host.add(host.getString(R.string.correct_current_show), () -> host.editorial.current(host.canonical, host.playback.playingSource(), () -> channelInfoMenu(showIdx)));
        }
        host.show(Math.min(focus, Math.max(0, host.actions.size() - 1)));
    }

    private void programmeFavoriteKeywordsMenu(String title, int returnFocus, int focus) {
        playbackStatusPage(host.getString(R.string.prog_choose_keyword), () -> channelInfoMenu(returnFocus));
        host.panelGravity(Gravity.START);
        host.panelWidth(host.dp(380));
        JSONArray candidates = host.core.request("kind", "programmeFavoriteCandidates", "title", title)
                .optJSONArray("candidates");
        if (candidates != null) {
            for (int i = 0; i < candidates.length(); i++) {
                JSONObject item = candidates.optJSONObject(i);
                if (item == null) continue;
                String keyword = item.optString("keyword");
                boolean saved = item.optBoolean("saved", false);
                int row = host.actions.size();
                host.add(keyword + "  ·  " + host.getString(saved ? R.string.prog_keyword_saved : R.string.prog_keyword_tap_save), () -> {
                    JSONObject reply = host.core.request("kind", "favoriteProgramme", "title", keyword, "enabled", !saved);
                    host.applyProgrammeRulesSettings(reply.optJSONObject("programme_rules_settings"));
                    host.message(host.getString(reply.optBoolean("saved", !saved) ? R.string.prog_keyword_saved_toast : R.string.prog_keyword_unsaved_toast, keyword));
                    programmeFavoriteKeywordsMenu(title, returnFocus, row);
                });
            }
        }
        host.show(Math.min(focus, Math.max(0, host.actions.size() - 1)));
    }

    private String currentAiringTitle(String channelId) {
        try {
            JSONObject guide = host.core.request("kind", "channelGuide", "id", channelId, "compact", true, "now", Guides.now());
            long currentId = guide.optLong("current", -1);
            if (currentId < 0) return null;
            JSONArray guideRows = guide.optJSONArray("rows");
            if (guideRows == null) return null;
            for (int i = 0; i < guideRows.length(); i++) {
                JSONObject row = guideRows.optJSONObject(i);
                if (row != null && row.optLong("id", -2) == currentId) {
                    String title = row.optString("title", "").trim();
                    return title.isEmpty() ? null : title;
                }
            }
        } catch (Exception ignored) {}
        return null;
    }

    void openTranslationSettings() {
        if (translationSettings != null || host.statusHud == null || !host.statusHud.isOpen()) return;
        PlaybackStatusHud opener = host.statusHud;
        long page = host.pageGeneration;
        TranslationSettings translation = new TranslationSettings(host, host.playback.captions(), false);
        translationSettings = translation.dialog();
        opener.setVisibility(View.INVISIBLE);
        playbackTranslationDialog = true;
        translationSettings.setOnKeyListener((dialog, key, event) -> {
            if (event.getAction() == KeyEvent.ACTION_DOWN) armPlaybackStatusTimeout();
            return key == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP && translation.back();
        });
        armPlaybackStatusTimeout();
        host.updatePlaybackOverlays();
        translationSettings.setOnDismissListener(d -> {
            if (translationSettings == d) translationSettings = null;
            playbackTranslationDialog = false;
            if (page == host.pageGeneration && host.foreground && host.statusHud == opener) {
                opener.setVisibility(View.VISIBLE);
                opener.restoreTranslationFocus();
            }
            armPlaybackStatusTimeout();
            host.updatePlaybackOverlays();
        });
    }

    void players(int back) {
        String engine = host.playback.currentEngine();
        int focus = "TVEngine".equals(engine) ? 1 : "MediaPlayer".equals(engine) ? 2 : 0;
        String autoLabel = host.getString(R.string.caption_auto);
        String tveLabel = (focus == 1 ? "✓ " : "") + "TVEngine";
        String sysLabel = (focus == 2 ? "✓ " : "") + "MediaPlayer";
        Runnable automatic = () -> { host.playback.useAutomaticEngine(host.selectedId); host.live(); };
        if (host.statusHud != null && host.statusHud.isOpen()) {
            List<String> labels = Arrays.asList(autoLabel, tveLabel, sysLabel);
            List<Runnable> callbacks = Arrays.asList(
                    automatic,
                    () -> { host.playback.switchEngine(host.selectedId, true); host.live(); },
                    () -> { host.playback.switchEngine(host.selectedId, false); host.live(); }
            );
            host.statusHud.openEnginePicker(host.getString(R.string.player), labels, callbacks, focus);
            return;
        }
        playbackStatusPage(host.getString(R.string.player), () -> host.status(back));
        host.add(autoLabel, automatic);
        host.add(tveLabel, () -> { host.playback.switchEngine(host.selectedId, true); host.live(); });
        host.add(sysLabel, () -> { host.playback.switchEngine(host.selectedId, false); host.live(); });
        host.show(focus);
    }

    String sourceName(int slot) {
        JSONObject item = host.sourcesController.source(slot);
        return item == null ? host.getString(R.string.source) + " " + slot : item.optString("name");
    }

    void playbackSources(int position) {
        JSONObject reply = host.core.request("kind", "channelSources", "id", host.selectedId);
        JSONArray slots = reply.optJSONArray("channel_sources");
        JSONObject details = reply.optJSONObject("channel_source_details");
        JSONArray items = details != null ? details.optJSONArray("items") : null;
        int pinnedSlot = details != null && !details.isNull("pinned_slot") ? details.optInt("pinned_slot", -1) : -1;
        boolean showAuto = slots != null && slots.length() > 0 && !host.selectedId.startsWith("raw:");
        boolean autoMode = pinnedSlot < 0;
        String modeTag = showAuto ? ("  ·  " + host.getString(autoMode ? R.string.mode_auto : R.string.source_pinned)) : "";
        String headingText = host.getString(R.string.playback_source) + " · " + host.channelName(host.selectedId) + modeTag;
        ArrayList<String> pickerLabels = new ArrayList<>();
        ArrayList<Runnable> pickerCallbacks = new ArrayList<>();
        if (showAuto) {
            String autoSuffix = autoMode && host.playback.playingSource() > 0
                    ? "  ·  " + sourceName(host.playback.playingSource())
                    : "";
            pickerLabels.add(host.getString(R.string.source_auto_best) + autoSuffix);
            pickerCallbacks.add(() -> {
                host.playback.switchSource(host.selectedId, null);
                host.live();
            });
            if (autoMode && position < 0) position = 0;
        }
        int count = items != null ? items.length() : (slots != null ? slots.length() : 0);
        for (int i = 0; i < count; i++) {
            JSONObject item = items != null ? items.optJSONObject(i) : null;
            int slot = item != null ? item.optInt("slot") : slots.optInt(i);
            boolean active = host.playback.playingSource() == slot;
            boolean pinned = pinnedSlot == slot;
            if ((pinned || (active && !autoMode)) && position < 0) position = i + (showAuto ? 1 : 0);
            StringBuilder label = new StringBuilder(sourceName(slot));
            if (pinned) label.append("  ·  ").append(host.getString(R.string.source_pinned));
            else if (active) label.append("  ·  ").append(host.getString(R.string.current));
            if (item != null) {
                String st = item.optString("status", "unknown");
                String speed = item.isNull("startup_ms") ? null
                        : String.format(Locale.US, "%.1fs", item.optInt("startup_ms") / 1000.0);
                if ("failed".equals(st)) label.append("  ·  ").append(host.getString(R.string.source_unavailable));
                else if (item.optBoolean("recommended")) label.append("  ·  ").append(host.getString(R.string.source_recommended)).append(speed != null ? " " + speed : "");
                else if ("stable".equals(st)) label.append("  ·  ").append(host.getString(R.string.source_stable)).append(speed != null ? " " + speed : "");
                else if (speed != null) label.append("  ·  ").append(speed);
            }
            pickerLabels.add(label.toString());
            pickerCallbacks.add(() -> {
                host.playback.switchSource(host.selectedId, slot);
                host.live();
            });
        }
        if (host.statusHud != null && host.statusHud.isOpen() && !pickerLabels.isEmpty()) {
            host.statusHud.openSourcesPicker(headingText, pickerLabels, pickerCallbacks, Math.max(0, position));
            return;
        }
        playbackStatusPage(headingText, () -> host.status(PlaybackStatusHud.SOURCES));
        host.sourceMenu = true;
        for (int i = 0; i < pickerLabels.size(); i++) {
            host.add(pickerLabels.get(i), pickerCallbacks.get(i));
        }
        host.show(Math.max(0, position));
    }
}
