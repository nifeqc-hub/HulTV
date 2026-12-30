package local.beck.iptv;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.Configuration;
import android.content.res.Resources;
import java.util.List;
import java.util.Locale;
import java.util.Arrays;

// Only this activity's resources change. Never restart the playback activity
// or replace the process locale to switch a menu label.
final class InterfaceLanguage {
    private static final List<String> TAGS = Arrays.asList("", "zh-Hans", "zh-Hant", "en", "es", "ko", "de", "fr", "it", "ja");
    private static final List<String> REGIONS = Arrays.asList("", "CN", "HK", "MO", "TW", "JP", "KR", "US",
            "GB", "CA", "DE", "FR", "ES", "IT", "AU", "NZ");
    private final Context base;
    private final SharedPreferences preferences;
    private final String[] names;
    private int selected, region;
    private InterfaceSize size;
    private int lastWidthPx, lastHeightPx, lastDensityDpi;
    private float lastFontScale;
    private volatile Resources resources;

    InterfaceLanguage(Context base) {
        this.base = base;
        preferences = base.getSharedPreferences("appearance", 0);
        size = InterfaceSize.read(preferences);
        names = base.getResources().getStringArray(R.array.language_names);
        selected = Math.max(0, TAGS.indexOf(preferences.getString("language", "")));
        region = Math.max(0, REGIONS.indexOf(preferences.getString("region", "")));
        apply();
    }

    @SuppressWarnings("deprecation")
    static Locale primaryLocale(Resources res) {
        Configuration cfg = res.getConfiguration();
        if (android.os.Build.VERSION.SDK_INT >= 24) {
            return cfg.getLocales().get(0);
        }
        return cfg.locale != null ? cfg.locale : Locale.getDefault();
    }

    private void apply() {
        // Always start from the unmodified window metrics, including on language changes.
        android.util.DisplayMetrics dm = base.getResources().getDisplayMetrics();
        float sysFontScale = base.getResources().getConfiguration().fontScale;
        lastWidthPx = dm.widthPixels;
        lastHeightPx = dm.heightPixels;
        lastDensityDpi = dm.densityDpi;
        lastFontScale = sysFontScale;
        Configuration override = new Configuration();
        override.densityDpi = size.densityDpi(dm, sysFontScale);
        override.fontScale = size.cappedFontScale(sysFontScale);
        if (selected != 0 || region != 0) {
            Locale device = primaryLocale(base.getResources());
            Locale.Builder locale = new Locale.Builder();
            if (selected == 0) locale.setLocale(device);
            else locale.setLanguageTag(TAGS.get(selected));
            locale.setRegion(region == 0 ? device.getCountry() : REGIONS.get(region));
            override.setLocale(locale.build());
        }
        resources = base.createConfigurationContext(override).getResources();
    }

    boolean refreshDisplayMetrics() {
        android.util.DisplayMetrics dm = base.getResources().getDisplayMetrics();
        float sysFontScale = base.getResources().getConfiguration().fontScale;
        if (dm.widthPixels == lastWidthPx
                && dm.heightPixels == lastHeightPx
                && dm.densityDpi == lastDensityDpi
                && Math.abs(sysFontScale - lastFontScale) < 0.001f) {
            return false;
        }
        apply();
        return true;
    }

    int sizeLabel() { return size.label; }

    void advanceSize() {
        size = size.advance(preferences);
        apply();
    }

    Resources resources() { return resources; }

    private String title(boolean country, int index) {
        if (index == 0) return resources.getString(R.string.system_language);
        if (!country) return names[index - 1];
        Locale display = primaryLocale(resources);
        return new Locale.Builder().setRegion(REGIONS.get(index)).build().getDisplayCountry(display);
    }

    private String resolvedTag() {
        if (selected != 0) return TAGS.get(selected);
        Locale locale = primaryLocale(base.getResources());
        String code = locale.getLanguage();
        if (code.equals("zh")) {
            String script;
            if (android.os.Build.VERSION.SDK_INT >= 24) {
                script = android.icu.util.ULocale.addLikelySubtags(android.icu.util.ULocale.forLocale(locale)).getScript();
            } else {
                String explicit = locale.getScript();
                String country = locale.getCountry();
                script = !explicit.isEmpty() ? explicit
                        : ("TW".equalsIgnoreCase(country) || "HK".equalsIgnoreCase(country) || "MO".equalsIgnoreCase(country)) ? "Hant" : "Hans";
            }
            return script.equals("Hant") ? "zh-Hant" : "zh-Hans";
        }
        return TAGS.contains(code) && !code.isEmpty() ? code : "en";
    }

    org.json.JSONObject snapshot(Core core, Long known) {
        return display(core, "channelDisplay", known);
    }

    org.json.JSONObject startup(Core core) {
        return display(core, "startup", null);
    }

    Core openCore(String path) {
        return new Core(path, channelLanguage(), preferences.getBoolean("showAdult", false), true);
    }

    private String channelLanguage() {
        return preferences.getBoolean("defaultNames", false) ? null : resolvedTag();
    }

    private org.json.JSONObject display(Core core, String kind, Long known) {
        String tag = channelLanguage();
        return core.request("kind", kind, "known_catalog", known,
                "language", tag == null ? org.json.JSONObject.NULL : tag,
                "show_adult", preferences.getBoolean("showAdult", false));
    }

    private int label(boolean content, boolean enabled) {
        if (content) return enabled ? R.string.show_adult : R.string.hide_adult;
        return enabled ? R.string.default_language : R.string.system_language;
    }

    private void displayOption(LiveActivity ui, int origin, boolean content, boolean open) {
        String key = content ? "showAdult" : "defaultNames";
        String title = ui.getString(content ? R.string.content_visibility : R.string.channel_language);
        boolean current = preferences.getBoolean(key, false);
        if (!open) {
            ui.add(title + "  ·  " + ui.getString(label(content, current)),
                    () -> displayOption(ui, origin, content, true));
            return;
        }
        ui.page(title, () -> ui.generalSettings(origin));
        for (boolean value : new boolean[]{false, true}) {
            ui.add(ui.getString(label(content, value)) + (current == value ? "  ✓" : ""), () -> {
                if (value == current) return;
                preferences.edit().putBoolean(key, value).apply();
                try { ui.updateChannelDisplay(); }
                catch (IllegalStateException failure) {
                    preferences.edit().putBoolean(key, current).apply();
                    throw failure;
                }
                displayOption(ui, origin, content, true);
            });
        }
        ui.show(current ? 1 : 0);
    }

    void addSettings(LiveActivity ui, int position) {
        ui.add(resources.getString(R.string.app_language) + "  ·  " + title(false, selected),
                () -> open(ui, position, false));
        ui.add(resources.getString(R.string.app_region) + "  ·  " + title(true, region),
                () -> open(ui, position + 1, true));
        displayOption(ui, position + 2, false, false);
        displayOption(ui, position + 3, true, false);
    }

    private void open(LiveActivity ui, int origin, boolean country) {
        ui.page(ui.getString(country ? R.string.app_region : R.string.app_language), () -> ui.generalSettings(origin));
        int current = country ? region : selected;
        List<String> options = country ? REGIONS : TAGS;
        for (int i = 0; i < options.size(); i++) {
            int index = i;
            ui.add(title(country, i) + (i == current ? "  ✓" : ""), () -> {
                if (index == current) return;
                if (country) region = index;
                else selected = index;
                apply();
                if (!country) {
                    try { ui.updateChannelDisplay(); }
                    catch (IllegalStateException failure) {
                        selected = current;
                        apply();
                        throw failure;
                    }
                }
                preferences.edit().putString(country ? "region" : "language", options.get(index)).apply();
                if (!country) ui.interfaceLanguageChanged();
                ui.updateClock();
                open(ui, origin, country);
            });
        }
        ui.show(current);
    }
}
