package local.beck.iptv;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.List;

final class CaptionPreferences {
    private final SharedPreferences prefs;
    private final Context context;

    private String channel = "";
    private String pinnedTrack;
    boolean pendingRestoreEnabled;
    boolean pendingRestoreTranslate;

    CaptionPreferences(Context context, SharedPreferences prefs) {
        this.context = context;
        this.prefs = prefs;
    }

    String channel() { return channel; }
    boolean subtitlesFeatureEnabled() { return prefs.getBoolean("captions.feature.subtitles", false); }
    boolean translationFeatureEnabled() { return prefs.getBoolean("captions.feature.translation", false); }

    int mode() {
        if (!channel.isEmpty() && prefs.contains("captions.mode." + channel)) {
            return prefs.getInt("captions.mode." + channel, 0);
        }
        return prefs.getInt("captions.mode", 0);
    }

    int ocrRegion() { return prefs.getInt("captions.ocr.region", 0); }
    boolean ocrCompanion() { return prefs.getBoolean("captions.ocr.companion", false); }
    int order() { return prefs.getInt("captions.order", 0); }
    int delay() { return prefs.getInt("captions.delay", -1); }
    boolean top() { return prefs.getBoolean("subtitleTop", false); }

    void flipTop() {
        prefs.edit().putBoolean("subtitleTop", !top()).apply();
    }

    CaptionTranslation.Layout layout() {
        return order() != 0
                ? CaptionTranslation.Layout.bilingual : CaptionTranslation.Layout.translatedOnly;
    }

    String source() { return prefs.getString("captions.source." + channel, "auto"); }

    String target() {
        String perChannel = channel.isEmpty() ? null : prefs.getString("captions.target." + channel, null);
        return perChannel != null ? perChannel : prefs.getString("captions.target", "auto");
    }

    String effectiveTarget() {
        return "auto".equals(target()) ? context.getString(R.string.caption_ui_code) : target();
    }

    void switchChannel(String id) {
        channel = id;
        pinnedTrack = null;
        boolean savedTranslation = prefs.getBoolean("captions.translate." + id, false);
        String subtitlesKey = "captions.subtitles." + id;
        String legacyKey = "captions.enabled." + id;
        boolean savedSubtitles = prefs.getBoolean(subtitlesKey,
                !savedTranslation && prefs.getBoolean(legacyKey, false));
        if (!id.isEmpty() && !prefs.contains(subtitlesKey) && prefs.contains(legacyKey)) {
            prefs.edit().putBoolean(subtitlesKey, savedSubtitles).apply();
        }
        pendingRestoreTranslate = !id.isEmpty() && translationFeatureEnabled() && savedTranslation;
        pendingRestoreEnabled = !id.isEmpty() && subtitlesFeatureEnabled() && savedSubtitles;
    }

    void setLanguage(String tag, boolean translating) {
        SharedPreferences.Editor editor = prefs.edit();
        if (translating) {
            editor.putString("captions.target", "auto".equals(tag) ? null : tag);
            if (!channel.isEmpty()) editor.putString("captions.target." + channel, "auto".equals(tag) ? null : tag);
        } else if (!channel.isEmpty()) {
            editor.putString("captions.source." + channel, "auto".equals(tag) ? null : tag);
        }
        editor.apply();
        if (!translating) pinnedTrack = null;
    }

    void setMode(int value, SourceCaptions.Track track) {
        if (!channel.isEmpty()) {
            prefs.edit().putInt("captions.mode." + channel, value).apply();
        } else {
            prefs.edit().putInt("captions.mode", value).apply();
        }
        pinnedTrack = track == null ? null : track.identifier();
    }

    void setOcrRegion(int value) {
        prefs.edit().putInt("captions.ocr.region", value).apply();
    }

    void setOcrCompanion(boolean value) {
        prefs.edit().putBoolean("captions.ocr.companion", value).apply();
    }

    void setOrder(int value) {
        prefs.edit().putInt("captions.order", value).apply();
    }

    void setFeatureEnabled(boolean value, boolean translating) {
        prefs.edit().putBoolean(translating ? "captions.feature.translation" : "captions.feature.subtitles", value).apply();
    }

    void clearChannelFeature(boolean translating) {
        if (!channel.isEmpty()) {
            prefs.edit().putBoolean((translating ? "captions.translate." : "captions.subtitles.") + channel, false).apply();
        }
    }

    void saveChannelTranslationEnabled() {
        if (!channel.isEmpty()) {
            prefs.edit().putBoolean("captions.translate." + channel, true).apply();
        }
    }

    void saveChannelSubtitlesEnabled() {
        if (!channel.isEmpty()) {
            prefs.edit().putBoolean("captions.subtitles." + channel, true).apply();
        }
    }

    int pin(List<SourceCaptions.Track> tracks) {
        for (int i = 0; i < tracks.size(); ++i)
            if (tracks.get(i).identifier().equals(pinnedTrack)) return i;
        return -1;
    }

    TranslationService.Backend preferredBackend(TranslationVault store) {
        String saved = store.prefs.getString("lastChoice", "offline");
        for (TranslationService.Backend option : TranslationService.Backend.values())
            if (option.id().equals(saved)) return option;
        return TranslationService.Backend.OFFLINE;
    }
}
