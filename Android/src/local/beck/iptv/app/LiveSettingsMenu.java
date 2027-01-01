package local.beck.iptv;

import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.os.Build;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Settings hierarchy, general/advanced preferences, captions/speech model setup,
 * minimal mode, appearance theming, and About/diagnostics screen for {@link LiveActivity}.
 */
final class LiveSettingsMenu {
    private static final String[][] OPEN_SOURCE_LICENSES = {
            {"ONNX Runtime", "MIT License"},
            {"whisper.cpp & ggml", "MIT License"},
            {"llama.cpp & ggml (b12521)", "MIT License"},
            {"DeepFilterNet 3 & GTCRN", "MIT License"},
            {"Silero VAD", "MIT License"},
            {"YAMNet v1", "Apache License 2.0"},
            {"PaddleOCR / RapidOCR", "Apache License 2.0"},
            {"CTranslate2", "MIT License"},
            {"SentencePiece & ruy", "Apache License 2.0"},
            {"cpuinfo", "BSD 2-Clause License"},
            {"OpenCC", "Apache License 2.0"},
            {"JNA", "Apache License 2.0"},
            {"rusqlite", "MIT License"},
            {"UniFFI", "Mozilla Public License 2.0"},
            {"Rust crates (serde, quick-xml, chrono, flate2, url, sha2, aho-corasick, etc.)", "MIT / Apache-2.0"},
    };

    enum NavigationStyle {
        AUTO("auto", R.string.nav_auto, R.string.nav_auto_hint, R.drawable.nav_auto),
        CHANNELS("1", R.string.nav_channels, R.string.nav_channels_hint, R.drawable.nav_channels),
        SIMPLE("2", R.string.nav_simple, R.string.nav_simple_hint, R.drawable.nav_simple),
        FULL("3", R.string.nav_full, R.string.nav_full_hint, R.drawable.nav_full);

        final String key;
        final int title, hint, preview;

        NavigationStyle(String key, int title, int hint, int preview) {
            this.key = key;
            this.title = title;
            this.hint = hint;
            this.preview = preview;
        }
    }

    private final LiveActivity host;
    private DownloadSession speechDownloadCancel;
    private TranslationSettings speechMirrorEditor;
    private SpeechModelStore.Tier speechDownloading;
    private int speechDownloadPercent;
    private boolean speechDownloadFailed;

    LiveSettingsMenu(LiveActivity host) {
        this.host = host;
    }

    void onStop() {
        if (speechMirrorEditor != null) {
            speechMirrorEditor.closeSpeechMirror();
            speechMirrorEditor = null;
        }
        if (host.inlineTranslationPanel != null) captionHub(1);
        cancelSpeechDownload();
    }

    void cancelSpeechDownload() {
        if (speechDownloadCancel != null) {
            speechDownloadCancel.cancel();
            speechDownloadCancel = null;
            speechDownloading = null;
        }
    }

    NavigationStyle navigationStyle() {
        String key = host.channelMenuColumns();
        for (NavigationStyle style : NavigationStyle.values()) if (style.key.equals(key)) return style;
        return NavigationStyle.AUTO;
    }

    private void navigationSettings(int focus) {
        host.page(host.getString(R.string.channel_navigation), () -> advancedSettings(0));
        int navRow = host.actions.size();
        host.add(toggleLabel(R.string.channel_navigation, host.channelNavigationEnabled),
                host.getString(R.string.settings_channel_nav_desc), () -> {
                    host.applySnapshot(host.core.request("kind", "channelNavigation", "enabled", !host.channelNavigationEnabled));
                    if (!host.channelNavigationEnabled && host.menu != null) {
                        host.menu.releaseDirectory();
                        if (host.lowMemoryDevice) {
                            host.panel.removeView(host.menu);
                            host.menu = null;
                        }
                    }
                    host.updateWatchTimer();
                    navigationSettings(navRow);
                });
        if (host.channelNavigationEnabled) {
            int colRow = host.actions.size();
            NavigationStyle style = navigationStyle();
            host.add(host.getString(R.string.nav_style) + "  ·  " + host.getString(style.title), host.getString(style.hint),
                    () -> navigationStyles(colRow));
            int sourceTabRow = host.actions.size();
            host.add(host.getString(R.string.settings_source_tab, host.getString(host.showSourceTab() ? R.string.enabled : R.string.disabled)),
                    host.getString(R.string.settings_source_tab_desc), () -> {
                        host.showSourceTab(!host.showSourceTab());
                        updateSettingsRow(sourceTabRow,
                                host.getString(R.string.settings_source_tab, host.getString(host.showSourceTab() ? R.string.enabled : R.string.disabled)));
                    });
            navigationToggle("nav_frequent", R.string.nav_show_frequent, R.string.nav_frequent_hint);
            navigationToggle("nav_favorites", R.string.nav_show_favorites, R.string.nav_favorite_hint);
        }
        host.show(focus);
    }

    private void navigationToggle(String key, int title, int hint) {
        boolean single = "1".equals(host.channelMenuColumns());
        SharedPreferences prefs = host.getSharedPreferences("appearance", 0);
        int row = host.actions.size();
        boolean enabled = !single && prefs.getBoolean(key, false);
        host.add(toggleLabel(title, enabled), host.getString(single ? R.string.nav_single_hint : hint),
                single ? null : () -> {
                    prefs.edit().putBoolean(key, !prefs.getBoolean(key, false)).apply();
                    host.updateWatchTimer();
                    updateSettingsRow(row, toggleLabel(title, prefs.getBoolean(key, false)));
                });
    }

    void navigationStyles(int origin) {
        host.page(host.getString(R.string.nav_style), () -> navigationSettings(origin));
        NavigationStyle selected = navigationStyle();
        for (NavigationStyle style : NavigationStyle.values()) {
            host.rowPreviews.put(host.actions.size(), style.preview);
            host.add(host.getString(style.title) + (style == selected ? "  ·  ✓" : ""), host.getString(style.hint), () -> {
                host.getSharedPreferences("appearance", 0).edit().putString("channel_menu_columns", style.key).apply();
                host.updateWatchTimer();
                navigationSettings(origin);
            });
        }
        host.show(selected.ordinal());
    }

    String minimalModeLabel(String mode) {
        return host.getString(switch (mode) {
            case "none" -> R.string.minimal_none;
            case "single" -> R.string.minimal_single;
            default -> R.string.minimal_standard;
        });
    }

    void minimalSettings(int origin) {
        host.page(host.getString(R.string.minimal_title), () -> generalSettings(origin));
        host.addSectionHeader(host.getString(BuildFlags.LOCAL_AI ? R.string.minimal_off_features : R.string.minimal_off_slim));
        host.addSectionHeader(host.getString(R.string.minimal_automatic));
        int focus = host.actions.size();
        for (String mode : new String[]{"off", "single", "none"}) {
            boolean selected = mode.equals(host.minimalMode());
            if (selected) focus = host.actions.size();
            int hint = switch (mode) {
                case "none" -> R.string.minimal_none_hint;
                case "single" -> R.string.minimal_single_hint;
                default -> R.string.minimal_restore;
            };
            host.add(minimalModeLabel(mode) + (selected ? "  ·  ✓" : ""), host.getString(hint), () -> {
                if (!mode.equals(host.minimalMode())) applyMinimalMode(mode);
                generalSettings(origin);
            });
        }
        host.show(focus);
    }

    private void applyMinimalMode(String next) {
        SharedPreferences prefs = host.getSharedPreferences("appearance", 0);
        String current = host.minimalMode();
        SourceCaptions captions = host.playback != null ? host.playback.captions() : null;
        if ("off".equals(current) && !"off".equals(next)) {
            prefs.edit()
                    .putBoolean("minimal.prev.channelNav", host.channelNavigationEnabled)
                    .putBoolean("minimal.prev.programmeRules", host.programmeRulesEnabled)
                    .putString("minimal.prev.columns", host.channelMenuColumns())
                    .putBoolean("minimal.prev.showSourceTab", host.showSourceTab())
                    .putBoolean("minimal.prev.hudChannel", host.showHudChannelCard())
                    .putBoolean("minimal.prev.hudGuide", host.showHudGuideCard())
                    .putBoolean("minimal.prev.subtitles", captions == null || captions.subtitlesFeatureEnabled())
                    .putBoolean("minimal.prev.translation", captions == null || captions.translationFeatureEnabled())
                    .putBoolean("minimal.prev.manualEngine", manualEngineSelection())
                    .putBoolean("minimal.prev.manualSource", manualSourceSelection())
                    .putBoolean("minimal.prev.manualAudioChannel", manualAudioChannelSelection())
                    .putBoolean("minimal.prev.startupSound", host.startupSound())
                    .apply();
        }
        prefs.edit().putString("minimal_mode", next).apply();
        if ("off".equals(next)) {
            boolean prevNav = prefs.getBoolean("minimal.prev.channelNav", true);
            boolean prevProg = prefs.getBoolean("minimal.prev.programmeRules", true);
            host.applySnapshot(host.core.request("kind", "channelNavigation", "enabled", prevNav));
            host.programmeRulesSettings("enabled", prevProg);
            prefs.edit()
                    .putString("channel_menu_columns", prefs.getString("minimal.prev.columns", "auto"))
                    .putBoolean("show_source_tab", prefs.getBoolean("minimal.prev.showSourceTab", true))
                    .putBoolean("show_hud_channel_card", prefs.getBoolean("minimal.prev.hudChannel", true))
                    .putBoolean("show_hud_guide_card", prefs.getBoolean("minimal.prev.hudGuide", true))
                    .putBoolean("manual_engine_selection", prefs.getBoolean("minimal.prev.manualEngine", false))
                    .putBoolean("manual_source_selection", prefs.getBoolean("minimal.prev.manualSource", false))
                    .putBoolean("manual_audio_channel_selection", prefs.getBoolean("minimal.prev.manualAudioChannel", false))
                    .putBoolean("startupSound", prefs.getBoolean("minimal.prev.startupSound", true))
                    .apply();
            if (captions != null) {
                captions.setFeatureEnabled(prefs.getBoolean("minimal.prev.subtitles", true), false);
                captions.setFeatureEnabled(prefs.getBoolean("minimal.prev.translation", true), true);
            }
        } else {
            boolean wantSingle = "single".equals(next);
            host.applySnapshot(host.core.request("kind", "channelNavigation", "enabled", wantSingle));
            if (!wantSingle && host.menu != null) {
                host.menu.releaseDirectory();
                if (host.lowMemoryDevice) {
                    host.panel.removeView(host.menu);
                    host.menu = null;
                }
            }
            host.programmeRulesSettings("enabled", false);
            SharedPreferences.Editor ed = prefs.edit()
                    .putBoolean("show_source_tab", false)
                    .putBoolean("show_hud_channel_card", false)
                    .putBoolean("show_hud_guide_card", false)
                    .putBoolean("manual_engine_selection", false)
                    .putBoolean("manual_source_selection", false)
                    .putBoolean("manual_audio_channel_selection", false)
                    .putBoolean("startupSound", false);
            if (wantSingle) ed.putString("channel_menu_columns", "1");
            ed.apply();
            if (captions != null) {
                captions.setFeatureEnabled(false, false);
                captions.setFeatureEnabled(false, true);
            }
        }
        host.updateWatchTimer();
    }

    void settings(int focus) {
        host.settingsPresentation = true;
        host.settingsSection = -1;
        host.closeBrowser();
        host.page(host.getString(R.string.settings), host::leaveSettings);
        host.heading.setVisibility(View.GONE);
        host.settingsHeaderTitle.setText(host.getString(R.string.settings));
        host.settingsHeader.setVisibility(View.VISIBLE);
        host.add(host.getString(R.string.general_settings), () -> generalSettings(0));
        host.add(host.getString(R.string.playback_features), () -> advancedSettings(0));
        host.add(host.getString(R.string.settings_captions), () -> captionHub(0));
        host.add(host.getString(R.string.channels), () -> channelSettings(0));
        host.add(host.getString(R.string.settings_programme_section), () -> programmeSettings(0));
        host.add(host.getString(R.string.about), this::about);
        host.settingsRoot = true;
        host.show(Math.min(focus, host.actions.size() - 1));
    }

    void channelSettings(int focus) {
        host.settingsPresentation = true;
        host.settingsSection = SettingsRail.Section.CHANNELS.ordinal();
        host.page(host.getString(R.string.channels), () -> host.settings(SettingsRail.Section.CHANNELS));
        String sourceSummary = host.sources.length() == 0
                ? host.getString(R.string.settings_not_added)
                : host.getString(R.string.settings_source_count, host.sources.length());
        JSONArray packs = host.channelPacks();
        String ruleSummary = (packs == null || packs.length() == 0)
                ? host.getString(R.string.built_in_rules)
                : host.getString(R.string.settings_pack_count, packs.length());
        host.add(host.getString(R.string.channel_sources) + "  ·  " + sourceSummary,
                host.getString(R.string.settings_desc_sources), () -> host.sourcesController.sourcesMenu(0));
        host.add(host.getString(R.string.channel_rules) + "  ·  " + ruleSummary,
                host.getString(R.string.settings_desc_channel_rules), () -> {
                    RuleMenu rules = host.ensureChannelRules();
                    if (rules != null) rules.open(0);
                });
        host.add(host.getString(R.string.channel_selection),
                host.getString(R.string.settings_desc_my_channels), () -> host.myChannels(0));
        host.show(focus);
    }

    void programmeSettings(int focus) {
        host.settingsPresentation = true;
        host.settingsSection = SettingsRail.Section.PROGRAMMES.ordinal();
        host.page(host.getString(R.string.settings_programme_section), () -> host.settings(SettingsRail.Section.PROGRAMMES));
        host.add(host.getString(R.string.programme_sources),
                host.getString(R.string.settings_desc_guides), host.guideMenu::open);
        host.add(host.getString(R.string.programme_rules) + "  ·  " + host.getString(host.programmeRulesEnabled ? R.string.enabled : R.string.disabled),
                host.getString(R.string.settings_desc_programme_rules), () -> {
                    RuleMenu rules = host.ensureProgrammeRules();
                    if (rules != null) rules.open(0);
                });
        host.add(host.getString(R.string.programme_selection),
                host.getString(R.string.settings_desc_my_programmes), () -> myProgrammes(0));
        host.show(focus);
    }

    private void myProgrammes(int focus) {
        new LibraryMenu(host, host.core, () -> programmeSettings(2)).selection(focus);
    }

    void about() {
        host.page(host.getString(R.string.about), () -> host.settings(SettingsRail.Section.ABOUT));
        host.list.setVisibility(View.GONE);
        ScrollView scroll = new ScrollView(host);
        scroll.setFocusable(true);
        LinearLayout notices = new LinearLayout(host);
        notices.setOrientation(LinearLayout.VERTICAL);
        notices.setPadding(host.dp(16), 0, host.dp(16), host.dp(12));
        TextView version = licenseText(host.appVersionLabel(), 17);
        version.setPadding(0, 0, 0, host.dp(4));
        notices.addView(version);
        TextView feedback = licenseText("Bug Feedback: sybhzwh@gmail.com", 13.5f);
        feedback.setTextColor(MenuMaterial.secondaryInk(host));
        feedback.setPadding(0, 0, 0, host.dp(10));
        notices.addView(feedback);

        boolean hasCrash = AppLogStore.hasRecentCrash(host);
        LinearLayout exportRow = new LinearLayout(host);
        exportRow.setOrientation(LinearLayout.VERTICAL);
        exportRow.setPadding(host.dp(14), host.dp(12), host.dp(14), host.dp(12));
        exportRow.setFocusable(true);
        exportRow.setFocusableInTouchMode(true);
        exportRow.setBackground(MenuMaterial.cardRow(exportRow, 12));
        TextView exportTitle = new TextView(host);
        exportTitle.setText(hasCrash ? R.string.diag_export_with_crash : R.string.diag_export_title);
        exportTitle.setTextSize(16);
        exportTitle.setTypeface(Typeface.DEFAULT_BOLD);
        exportTitle.setTextColor(MenuMaterial.primaryInk(host));
        exportRow.addView(exportTitle);
        TextView exportSub = new TextView(host);
        exportSub.setText(R.string.diag_export_sub);
        exportSub.setTextSize(12.5f);
        exportSub.setTextColor(MenuMaterial.secondaryInk(host));
        LinearLayout.LayoutParams exportSubLp = new LinearLayout.LayoutParams(-1, -2);
        exportSubLp.topMargin = host.dp(3);
        exportRow.addView(exportSub, exportSubLp);
        exportRow.setOnFocusChangeListener((v, focused) -> {
            exportRow.setBackground(focused ? MenuMaterial.highlight(exportRow, 12) : MenuMaterial.cardRow(exportRow, 12));
            exportTitle.setTextColor(focused ? MenuMaterial.focusedInk(host) : MenuMaterial.primaryInk(host));
            exportSub.setTextColor(focused ? MenuMaterial.focusedSecondaryInk(host) : MenuMaterial.secondaryInk(host));
        });
        exportRow.setOnClickListener(v -> DiagnosticLogDialog.show(host, host.appVersionLabel()));
        LinearLayout.LayoutParams exportLp = new LinearLayout.LayoutParams(-1, -2);
        exportLp.bottomMargin = host.dp(10);
        notices.addView(exportRow, exportLp);

        LinearLayout updateRow = aboutActionCard(R.string.update_check_title, R.string.update_check_sub,
                () -> DeltaUpdater.showDialog(host));
        notices.addView(updateRow, aboutCardLayoutParams());

        LinearLayout privacyRow = aboutActionCard(R.string.about_privacy_title, R.string.about_privacy_sub,
                () -> showAboutTextPage(R.string.about_privacy_title, host.getString(R.string.about_privacy_body), this::about));
        notices.addView(privacyRow, aboutCardLayoutParams());

        LinearLayout disclaimerRow = aboutActionCard(R.string.about_disclaimer_title, R.string.about_disclaimer_sub,
                () -> showAboutTextPage(R.string.about_disclaimer_title, host.getString(R.string.about_disclaimer_body), this::about));
        notices.addView(disclaimerRow, aboutCardLayoutParams());

        LinearLayout noticesRow = aboutActionCard(R.string.about_notices_title, R.string.about_notices_sub,
                this::showOpenSourceNotices);
        notices.addView(noticesRow, aboutCardLayoutParams());

        scroll.addView(notices);
        host.mountSettingsSummary(scroll);
        exportRow.requestFocus();
    }

    private LinearLayout.LayoutParams aboutCardLayoutParams() {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
        lp.bottomMargin = host.dp(10);
        return lp;
    }

    private LinearLayout aboutActionCard(int titleRes, int subRes, Runnable onClick) {
        LinearLayout row = new LinearLayout(host);
        row.setOrientation(LinearLayout.VERTICAL);
        row.setPadding(host.dp(14), host.dp(12), host.dp(14), host.dp(12));
        row.setFocusable(true);
        row.setFocusableInTouchMode(true);
        row.setBackground(MenuMaterial.cardRow(row, 12));
        TextView title = new TextView(host);
        title.setText(titleRes);
        title.setTextSize(16);
        title.setSingleLine(true);
        title.setMaxLines(1);
        title.setEllipsize(android.text.TextUtils.TruncateAt.END);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setTextColor(MenuMaterial.primaryInk(host));
        row.addView(title);
        TextView sub = new TextView(host);
        sub.setText(subRes);
        sub.setTextSize(12.5f);
        sub.setSingleLine(true);
        sub.setMaxLines(1);
        sub.setEllipsize(android.text.TextUtils.TruncateAt.END);
        sub.setTextColor(MenuMaterial.secondaryInk(host));
        LinearLayout.LayoutParams subLp = new LinearLayout.LayoutParams(-1, -2);
        subLp.topMargin = host.dp(3);
        row.addView(sub, subLp);
        row.setOnFocusChangeListener((v, focused) -> {
            row.setBackground(focused ? MenuMaterial.highlight(row, 12) : MenuMaterial.cardRow(row, 12));
            title.setTextColor(focused ? MenuMaterial.focusedInk(host) : MenuMaterial.primaryInk(host));
            sub.setTextColor(focused ? MenuMaterial.focusedSecondaryInk(host) : MenuMaterial.secondaryInk(host));
        });
        row.setOnClickListener(v -> onClick.run());
        return row;
    }

    private void showAboutTextPage(int titleRes, String body, Runnable onBack) {
        host.page(host.getString(titleRes), onBack);
        host.list.setVisibility(View.GONE);
        ScrollView scroll = new ScrollView(host);
        scroll.setFocusable(true);
        LinearLayout box = new LinearLayout(host);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(host.dp(16), host.dp(4), host.dp(16), host.dp(16));
        TextView content = licenseText(body, 14);
        content.setLineSpacing(host.dp(4), 1.15f);
        box.addView(content, new LinearLayout.LayoutParams(-1, -2));
        scroll.addView(box);
        host.mountSettingsSummary(scroll);
        scroll.requestFocus();
    }

    private void showOpenSourceNotices() {
        host.page(host.getString(R.string.about_notices_title), this::about);
        host.list.setVisibility(View.GONE);
        ScrollView scroll = new ScrollView(host);
        scroll.setFocusable(true);
        LinearLayout notices = new LinearLayout(host);
        notices.setOrientation(LinearLayout.VERTICAL);
        notices.setPadding(host.dp(16), host.dp(4), host.dp(16), host.dp(16));
        LinearLayout fullRow = aboutActionCard(R.string.about_full_notices_title, R.string.about_full_notices_sub,
                this::showFullThirdPartyNotices);
        notices.addView(fullRow, aboutCardLayoutParams());
        addLicenseRows(notices);
        scroll.addView(notices);
        host.mountSettingsSummary(scroll);
        fullRow.requestFocus();
    }

    private void showFullThirdPartyNotices() {
        StringBuilder sb = new StringBuilder();
        try (java.io.BufferedReader br = new java.io.BufferedReader(new java.io.InputStreamReader(
                host.getAssets().open("THIRD-PARTY-NOTICES.txt"), java.nio.charset.StandardCharsets.UTF_8))) {
            String line;
            int count = 0;
            while ((line = br.readLine()) != null && count < 1200) {
                sb.append(line).append('\n');
                count++;
            }
        } catch (Exception ignored) {
            sb.append("THIRD-PARTY-NOTICES.txt");
        }
        showAboutTextPage(R.string.about_full_notices_title, sb.toString(), this::showOpenSourceNotices);
    }

    private void addLicenseRows(LinearLayout notices) {
        for (String[] entry : OPEN_SOURCE_LICENSES) {
            TextView row = licenseText(entry[0] + " - " + entry[1], LiveActivity.ROW_SP);
            row.setGravity(Gravity.CENTER_VERTICAL);
            row.setPadding(host.dp(8), host.dp(6), host.dp(8), host.dp(6));
            notices.addView(row, new LinearLayout.LayoutParams(-1, -2));
        }
    }

    private TextView licenseText(String value, float size) {
        TextView text = new TextView(host);
        text.setText(value);
        text.setTextSize(size);
        text.setTextColor(MenuMaterial.rowPrimaryColor(text));
        return text;
    }

    private void advanceInterfaceSize(int focus) {
        host.language.advanceSize();
        host.rebuildScaledViews();
        generalSettings(focus);
    }

    void generalSettings(int focus) {
        host.settingsPresentation = true;
        host.settingsSection = SettingsRail.Section.GENERAL.ordinal();
        host.closeBrowser();
        host.page(host.getString(R.string.general_settings), () -> host.settings(SettingsRail.Section.GENERAL));

        host.addSectionHeader(host.getString(R.string.section_usage_mode));
        int minimalRow = host.actions.size();
        host.add(host.getString(R.string.minimal_title) + "  ·  " + minimalModeLabel(host.minimalMode()),
                host.getString(R.string.minimal_summary), () -> minimalSettings(minimalRow));

        host.addSectionHeader(host.getString(R.string.section_language_appearance));
        host.language.addSettings(host, host.actions.size());
        int themeRow = host.actions.size();
        host.add(host.getString(R.string.settings_appearance_mode, MenuMaterial.modeLabel(host)), () -> {
            MenuMaterial.setMode(host, MenuMaterial.nextMode(host));
            applyAppearanceTheme();
            generalSettings(themeRow);
        });
        int sizeRow = host.actions.size();
        host.add(host.getString(R.string.interface_size) + "  ·  " + host.getString(host.language.sizeLabel()),
                () -> advanceInterfaceSize(sizeRow));

        if ("off".equals(host.minimalMode())) {
            host.addSectionHeader(host.getString(R.string.section_interface_display));
            int hudChannelRow = host.actions.size();
            host.add(host.getString(R.string.settings_hud_channel, host.getString(host.showHudChannelCard() ? R.string.enabled : R.string.disabled)),
                    host.getString(R.string.settings_hud_channel_desc), () -> {
                        host.showHudChannelCard(!host.showHudChannelCard());
                        updateSettingsRow(hudChannelRow,
                                host.getString(R.string.settings_hud_channel, host.getString(host.showHudChannelCard() ? R.string.enabled : R.string.disabled)));
                    });
            int hudGuideRow = host.actions.size();
            host.add(host.getString(R.string.settings_hud_guide, host.getString(host.showHudGuideCard() ? R.string.enabled : R.string.disabled)),
                    host.getString(R.string.settings_hud_guide_desc), () -> {
                        host.showHudGuideCard(!host.showHudGuideCard());
                        updateSettingsRow(hudGuideRow,
                                host.getString(R.string.settings_hud_guide, host.getString(host.showHudGuideCard() ? R.string.enabled : R.string.disabled)));
                    });
            int soundRow = host.actions.size();
            host.add(toggleLabel(R.string.startup_sound, host.startupSound()),
                    host.getString(R.string.settings_startup_sound_desc), () -> {
                        boolean enabled = !host.startupSound();
                        host.getSharedPreferences("appearance", 0).edit().putBoolean("startupSound", enabled).apply();
                        updateSettingsRow(soundRow, toggleLabel(R.string.startup_sound, enabled));
                    });
        }

        host.addSectionHeader(host.getString(R.string.section_data));
        int backupRow = host.actions.size();
        host.add(host.getString(R.string.backup_and_restore), () -> host.backups.open(0, backupRow));
        host.show(focus);
    }

    void applyAppearanceTheme() {
        if (host.rootContainer != null) host.rootContainer.setBackgroundColor(MenuMaterial.stageBackground(host));
        if (host.playbackSignal != null) host.playbackSignal.refreshTheme();
        if (host.badge != null) {
            host.badge.setBackground(MenuMaterial.panel(host.badge, 14));
            host.badge.setTextColor(MenuMaterial.primaryInk(host));
        }
        if (host.panel != null) host.panel.setBackground(MenuMaterial.panel(host.panel, 18));
        if (host.heading != null) host.heading.setTextColor(MenuMaterial.primaryInk(host));
        if (host.settingsHeaderTitle != null) host.settingsHeaderTitle.setTextColor(MenuMaterial.primaryInk(host));
        if (host.settingsHeader != null && host.settingsHeader.getChildCount() >= 2) {
            if (host.settingsHeader.getChildAt(0) instanceof ImageView icon) {
                icon.setColorFilter(MenuMaterial.primaryInk(host));
            }
            if (host.settingsHeader.getChildAt(1) instanceof ViewGroup col && col.getChildCount() >= 2
                    && col.getChildAt(1) instanceof TextView sub) {
                sub.setTextColor(MenuMaterial.secondaryInk(host));
            }
        }
        if (host.settingsRail != null) host.settingsRail.refreshTheme();
        host.panelController.refreshHeaderChrome();
        if (host.list != null) host.list.setSelector(MenuMaterial.selection(host.list, host.list.hasFocus()));
        host.discardStatusHud();
    }

    private void networkSettings(int focus, int origin) {
        host.page("User-Agent", () -> advancedSettings(origin));
        String agent = host.getSharedPreferences("appearance", 0).getString("agent", "");
        host.add("User-Agent  ·  " + LiveSources.resolveUserAgent(null, agent), () ->
                new MenuDialogs(host).input("User-Agent", agent, value -> {
                    if (!value.matches("[ -~]{1,256}")) throw new IllegalStateException();
                    host.getSharedPreferences("appearance", 0).edit().putString("agent", value).apply();
                    LiveSources.setGlobalUserAgent(value);
                    networkSettings(0, origin);
                }));
        if (!agent.isEmpty()) host.add(host.getString(R.string.clear_agent), () -> {
            host.getSharedPreferences("appearance", 0).edit().remove("agent").apply();
            LiveSources.setGlobalUserAgent("");
            networkSettings(0, origin);
        });
        host.show(focus);
    }

    private String toggleLabel(int title, boolean enabled) {
        return host.getString(title) + "  ·  " + host.getString(enabled ? R.string.enabled : R.string.disabled);
    }

    private void updateSettingsRow(int position, String label) {
        host.labels.set(position, label);
        host.visibleLabels.set(position, label);
        if (host.list.getAdapter() instanceof BaseAdapter adapter) adapter.notifyDataSetChanged();
    }

    boolean manualEngineSelection() {
        return host.getSharedPreferences("appearance", 0).getBoolean("manual_engine_selection", false);
    }

    private String defaultPlayerLabel(String engine) {
        int label = "system".equals(engine) ? R.string.default_player_system : R.string.default_player_tvengine;
        return host.getString(R.string.default_player) + "  ·  " + host.getString(label);
    }

    boolean softwareDecodeOnly() {
        return host.getSharedPreferences("appearance", 0).getBoolean("software_decode_only", false);
    }

    private String decodeModeLabel(boolean swOnly) {
        return host.getString(R.string.settings_decoder_row,
                host.getString(swOnly ? R.string.settings_decoder_sw : R.string.settings_decoder_auto));
    }

    boolean manualSourceSelection() {
        return host.getSharedPreferences("appearance", 0).getBoolean("manual_source_selection", false);
    }

    boolean manualAudioChannelSelection() {
        return host.getSharedPreferences("appearance", 0).getBoolean("manual_audio_channel_selection", false);
    }

    void advancedSettings(int focus) {
        host.settingsSection = SettingsRail.Section.ADVANCED.ordinal();
        host.page(host.getString(R.string.playback_features), () -> host.settings(SettingsRail.Section.ADVANCED));

        host.add(host.getString(R.string.channel_navigation), host.getString(R.string.nav_settings_hint),
                () -> navigationSettings(0));

        host.addSectionHeader(host.getString(R.string.section_playback_routes));
        SharedPreferences appearance = host.getSharedPreferences("appearance", 0);
        int defaultPlayerRow = host.actions.size();
        host.add(defaultPlayerLabel(appearance.getString("default_playback_engine", null)),
                host.getString(R.string.default_player_hint), () -> {
                    // Legacy "auto" and unset preferences both start with TVEngine.
                    String next = "system".equals(appearance.getString("default_playback_engine", null)) ? "tvEngine" : "system";
                    host.core.request("kind", "defaultPlaybackEngine", "engine", next);
                    appearance.edit().putString("default_playback_engine", next).commit();
                    updateSettingsRow(defaultPlayerRow, defaultPlayerLabel(next));
                });
        int engineModeRow = host.actions.size();
        host.add(host.getString(R.string.engine_switch) + "  ·  " + host.getString(manualEngineSelection() ? R.string.mode_manual : R.string.mode_auto),
                host.getString(R.string.engine_switch_hint), () -> {
                    boolean next = !manualEngineSelection();
                    host.getSharedPreferences("appearance", 0).edit().putBoolean("manual_engine_selection", next).commit();
                    if (!next && host.selectedId != null) {
                        host.core.request("kind", "clearPlaybackPreference", "id", host.selectedId, "player", true);
                    }
                    updateSettingsRow(engineModeRow, host.getString(R.string.engine_switch) + "  ·  " + host.getString(next ? R.string.mode_manual : R.string.mode_auto));
                });
        int decodeModeRow = host.actions.size();
        host.add(decodeModeLabel(softwareDecodeOnly()),
                host.getString(R.string.settings_decoder_desc), () -> {
                    boolean next = !softwareDecodeOnly();
                    host.getSharedPreferences("appearance", 0).edit().putBoolean("software_decode_only", next).commit();
                    tve.engine.android.TVEnginePlayer.setSoftwareDecodeOnly(next);
                    updateSettingsRow(decodeModeRow, decodeModeLabel(next));
                });
        int sourceModeRow = host.actions.size();
        host.add(host.getString(R.string.source_switch) + "  ·  " + host.getString(manualSourceSelection() ? R.string.mode_manual : R.string.mode_auto),
                host.getString(R.string.source_switch_hint), () -> {
                    boolean next = !manualSourceSelection();
                    host.getSharedPreferences("appearance", 0).edit().putBoolean("manual_source_selection", next).commit();
                    if (!next && host.selectedId != null) {
                        host.core.request("kind", "clearPlaybackPreference", "id", host.selectedId, "player", false);
                    }
                    updateSettingsRow(sourceModeRow, host.getString(R.string.source_switch) + "  ·  " + host.getString(next ? R.string.mode_manual : R.string.mode_auto));
                });
        int audioChannelModeRow = host.actions.size();
        host.add(host.getString(R.string.audio_channel_switch) + "  ·  " + host.getString(manualAudioChannelSelection() ? R.string.mode_manual : R.string.mode_auto),
                host.getString(R.string.audio_channel_switch_hint), () -> {
                    boolean next = !manualAudioChannelSelection();
                    host.getSharedPreferences("appearance", 0).edit().putBoolean("manual_audio_channel_selection", next).commit();
                    if (!next && host.playback != null) {
                        host.playback.setAudioChannelMode(0);
                    }
                    updateSettingsRow(audioChannelModeRow, host.getString(R.string.audio_channel_switch) + "  ·  " + host.getString(next ? R.string.mode_manual : R.string.mode_auto));
                });
        int optimizeRow = host.actions.size();
        host.add(toggleLabel(R.string.optimize_lines, host.optimize),
                host.getString(R.string.settings_auto_route_desc), () -> {
                    host.core.request("kind", "optimize", "enabled", !host.optimize);
                    host.optimize = !host.optimize;
                    host.getSharedPreferences("appearance", 0).edit().putBoolean("optimize", host.optimize).commit();
                    updateSettingsRow(optimizeRow, toggleLabel(R.string.optimize_lines, host.optimize));
                });
        int networkRow = host.actions.size();
        host.add("User-Agent", host.getString(R.string.agent_hint),
                () -> networkSettings(0, networkRow));

        host.show(focus);
    }

    void captionHub(int focus) {
        host.settingsSection = SettingsRail.Section.CAPTIONS.ordinal();
        host.page(host.getString(R.string.settings_captions), () -> host.settings(SettingsRail.Section.CAPTIONS));
        SourceCaptions captions = host.playback.captions();
        host.add(toggleLabel(R.string.subtitles, captions.subtitlesFeatureEnabled()), host.getString(R.string.subtitle_summary),
                () -> captionSettings(0));
        host.add(toggleLabel(R.string.caption_translate, captions.translationFeatureEnabled()), host.getString(R.string.translation_summary),
                this::translationPreferences);
        if (BuildFlags.LOCAL_AI) {
            int diagnosticsRow = host.actions.size();
            host.add(host.getString(R.string.caption_diag_title), host.getString(R.string.diagnostic_summary), () -> captionDiagnostics(diagnosticsRow));
        }
        host.show(focus);
    }

    private void translationPreferences() {
        Runnable returnToSettings = () -> captionHub(1);
        host.page(host.getString(R.string.caption_translate), returnToSettings);
        host.list.setVisibility(View.GONE);
        TranslationSettings translation = new TranslationSettings(host, host.playback.captions(), true);
        host.back = () -> { if (!translation.back()) returnToSettings.run(); };
        host.inlineTranslationPanel = translation.view();
        host.panelForm = host.inlineTranslationPanel;
        host.panel.addView(host.panelForm, new LinearLayout.LayoutParams(-1, 0, 1));
        host.panelForm.requestFocus(View.FOCUS_FORWARD);
    }

    private void captionDiagnostics(int returnFocus) {
        host.page(host.getString(R.string.caption_diag_title), () -> captionHub(returnFocus));
        host.list.setVisibility(View.GONE);
        CaptionDiagnostics diagnostics = new CaptionDiagnostics(host, host.core, host.playback.captions());
        host.panelForm = diagnostics;
        host.panel.addView(diagnostics, new LinearLayout.LayoutParams(-1, 0, 1));
        diagnostics.requestFocus(View.FOCUS_FORWARD);
    }

    private void captionSettings(int focus) {
        host.page(host.getString(R.string.subtitles), () -> captionHub(0));
        SourceCaptions captions = host.playback.captions();
        boolean enabled = captions.subtitlesFeatureEnabled();
        host.add(host.getString(R.string.subtitles_feature) + "  ·  " + host.getString(enabled ? R.string.enabled : R.string.disabled), () -> {
            captions.setFeatureEnabled(!enabled, false);
            captionSettings(0);
        });
        if (enabled) {
            int[] modes = {R.string.caption_auto, R.string.caption_track_source, R.string.caption_speech, R.string.caption_screen_ocr};
            int maxMode = BuildFlags.LOCAL_AI ? modes.length - 1 : 2;
            int m = Math.max(0, Math.min(captions.mode(), maxMode));
            host.add(host.getString(R.string.caption_source) + "  ·  " + host.getString(modes[m]), () -> captionSourceSettings(0));
            host.add(host.getString(R.string.caption_style_settings), () -> captionStyleSettings(0));
            RemoteAsrClient.Config remoteAsr = RemoteAsrClient.Config.load(host);
            if (BuildFlags.LOCAL_AI) {
                GgufAsrClient.Pack activeGguf = GgufAsrClient.active(host);
                OnnxAsrModelStore.Pack activeOnnx = OnnxAsrModelStore.selected(host);
                String activeSpeechLabel = remoteAsr.isReady()
                        ? remoteAsr.provider.label(host)
                        : activeGguf != null
                        ? activeGguf.displayName
                        : activeOnnx != null
                        ? activeOnnx.displayName
                        : speechModelShortLabel(SpeechModelStore.active(host));
                host.add(host.getString(R.string.speech_model) + "  ·  " + activeSpeechLabel,
                        () -> speechModelSettings(0, 3));
            } else {
                host.add(host.getString(R.string.speech_remote_api) + "  ·  " + remoteAsr.statusSummary(host),
                        () -> speechModelSettings(0, 3));
            }
        }
        host.show(focus);
    }

    private void captionSourceSettings(int focus) {
        host.page(host.getString(R.string.caption_source), () -> captionSettings(1));
        SourceCaptions captions = host.playback.captions();
        int[] modes = {R.string.caption_auto, R.string.caption_track_source, R.string.caption_speech, R.string.caption_screen_ocr};
        int modeCount = BuildFlags.LOCAL_AI ? 4 : 3;
        int m = Math.max(0, Math.min(captions.mode(), modeCount - 1));
        host.add(host.getString(R.string.caption_source) + "  ·  " + host.getString(modes[m]), () -> {
            captions.setMode((captions.mode() + 1) % modeCount, null);
            captionSourceSettings(0);
        });
        if (captions.mode() == 1) {
            List<SourceCaptions.Track> tracks = captions.tracks();
            if (!tracks.isEmpty()) {
                int pin = captions.pin(tracks);
                host.add(host.getString(R.string.caption_track) + "  ·  " + (pin < 0 ? host.getString(R.string.caption_auto)
                        : tracks.get(pin).label(host.interfaceLocale())), () -> {
                    captions.setMode(1, pin + 1 < tracks.size() ? tracks.get(pin + 1) : null);
                    captionSourceSettings(1);
                });
            }
        } else if (captions.mode() == 3) {
            int[] regions = {R.string.caption_ocr_bottom, R.string.caption_ocr_top, R.string.caption_ocr_full};
            int r = Math.max(0, Math.min(captions.ocrRegion(), regions.length - 1));
            host.add(host.getString(R.string.caption_ocr_region) + "  ·  " + host.getString(regions[r]), () -> {
                captions.setOcrRegion((captions.ocrRegion() + 1) % 3);
                captionSourceSettings(1);
            });
            long bytes = OcrModelStore.installedBytes(host);
            String modelStatus = captions.ocrModelDownloadPercent >= 0
                    ? captions.ocrModelDownloadPercent + "%"
                    : (bytes > 0 ? String.format(Locale.ROOT, "%.1f MB", bytes / 1_048_576.0)
                    : host.getString(R.string.disabled));
            host.add(host.getString(R.string.caption_ocr_model) + "  ·  " + modelStatus, () -> {
                if (OcrModelStore.installedBytes(host) > 0) {
                    OcrModelStore.removeAll(host);
                    captionSourceSettings(2);
                } else {
                    captions.enable();
                    captionSourceSettings(2);
                }
            });
        } else {
            boolean comp = captions.ocrCompanion();
            host.add(host.getString(R.string.headline_ocr) + "  ·  " + host.getString(comp ? R.string.enabled : R.string.disabled), () -> {
                captions.setOcrCompanion(!comp);
                captionSourceSettings(captions.mode() == 1 ? 2 : 1);
            });
        }
        host.show(focus);
    }

    private void captionStyleSettings(int focus) {
        host.page(host.getString(R.string.caption_style_settings), () -> captionSettings(2));
        SourceCaptions captions = host.playback.captions();
        CaptionStyle style = captions.style;
        int[] orders = {R.string.caption_only, R.string.caption_original_first, R.string.caption_translated_first};
        int position = host.actions.size();
        host.add(host.getString(R.string.caption_position) + "  ·  " + host.getString(captions.top() ? R.string.caption_top : R.string.caption_bottom), () -> {
            captions.flipPosition();
            captionStyleSettings(position);
        });
        host.add(host.getString(R.string.caption_layout) + "  ·  " + host.getString(orders[captions.order()]), () -> {
            captions.setOrder((captions.order() + 1) % 3);
            captionStyleSettings(position + 1);
        });
        int offset = host.actions.size();
        for (int i = 0; i < style.count(); ++i) {
            int index = i;
            host.add(style.label(host, i), () -> {
                style.next(index);
                captionStyleSettings(offset + index);
            });
        }
        host.add(host.getString(R.string.reset), () -> {
            style.reset();
            captionStyleSettings(offset + style.count());
        });
        host.show(focus);
        captions.refreshStyle();
        LinearLayout captionPreview = new LinearLayout(host);
        captionPreview.setOrientation(LinearLayout.VERTICAL);
        captionPreview.setGravity(Gravity.CENTER);
        captionPreview.setMinimumHeight(host.dp(76));
        captionPreview.setPadding(host.dp(12), host.dp(6), host.dp(12), host.dp(6));
        captionPreview.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        String[] samples = host.getResources().getStringArray(R.array.caption_preview);
        for (int i = 0; i < (captions.order() == 0 ? 1 : 2); i++) {
            String sample = samples[captions.order() == 1 ? 1 - i : i];
            TextView line = style.createLine(host);
            style.apply(line, host.rootContainer.getHeight());
            line.setText(sample);
            style.addLine(captionPreview, line);
        }
        host.panelForm = captionPreview;
        host.panel.addView(captionPreview, host.panelController.listSlotIndex(), new LinearLayout.LayoutParams(-1, -2));
    }

    private String speechModelShortLabel(SpeechModelStore.Tier tier) {
        switch (tier) {
            case TINY: return "Tiny · 32 MB";
            case SMALL: return "Small · 190 MB";
            case TURBO: return "Large-v3-Turbo · 574 MB";
            default: return "Base · 60 MB";
        }
    }

    private String speechModelHint(SpeechModelStore.Tier tier) {
        int hint = switch (tier) {
            case TINY -> R.string.speech_help_3;
            case BASE -> R.string.speech_help_0;
            case SMALL -> R.string.speech_help_1;
            case TURBO -> R.string.speech_help_2;
        };
        return host.getString(hint) + "\n" + host.getString(R.string.speech_help_4) + " ≥ " + tier.minRamGB + " GB";
    }

    private String speechModelLabel(SpeechModelStore.Tier tier, SpeechModelStore.Tier active) {
        String status;
        boolean whisperSelected = !RemoteAsrClient.Config.load(host).isReady()
                && OnnxAsrModelStore.selected(host) == null
                && GgufAsrClient.active(host) == null;
        if (speechDownloading == tier) {
            status = speechDownloadPercent == 100
                    ? host.getString(R.string.speech_model_verifying)
                    : speechDownloadPercent + "%";
        } else if (whisperSelected && active == tier && tier.installed(host)) {
            status = host.getString(R.string.speech_model_active);
        } else if (tier == SpeechModelStore.Tier.BASE && tier.installed(host)) {
            status = host.getString(R.string.speech_model_switch_clean);
        } else {
            status = host.getString(R.string.speech_model_install);
        }
        return speechModelShortLabel(tier) + "  ·  " + status;
    }

    private final List<Integer> visibleWhisperRows = new ArrayList<>();
    private final List<SpeechModelStore.Tier> visibleWhisperTiers = new ArrayList<>();

    private String speechModelNote() {
        return host.getString(speechDownloadFailed ? R.string.speech_model_failed : R.string.speech_priority_note);
    }

    // Keep the same adapter, scroll position and remote focus throughout installation.
    private void refreshSpeechModelRows() {
        SpeechModelStore.Tier active = SpeechModelStore.active(host);
        for (int i = 0; i < visibleWhisperRows.size() && i < visibleWhisperTiers.size(); i++) {
            int row = visibleWhisperRows.get(i);
            SpeechModelStore.Tier tier = visibleWhisperTiers.get(i);
            if (row < host.labels.size()) {
                String label = speechModelLabel(tier, active);
                host.labels.set(row, label);
                host.visibleLabels.set(row, label);
            }
        }
        int note = host.labels.size() - 1;
        if (note >= 0 && note < host.labels.size()) {
            String text = speechModelNote();
            host.labels.set(note, text);
            host.visibleLabels.set(note, text);
        }
        if (host.list.getAdapter() instanceof BaseAdapter adapter) adapter.notifyDataSetChanged();
    }

    private void speechModelSettings(int focus, int returnFocus) {
        host.page(host.getString(R.string.speech_model), () -> {
            cancelSpeechDownload();
            captionSettings(returnFocus);
        });
        host.addSectionHeader(host.getString(R.string.speech_section_remote));
        RemoteAsrClient.Config remoteAsr = RemoteAsrClient.Config.load(host);
        int remoteRow = host.actions.size();
        host.add(host.getString(R.string.speech_remote_api) + "  ·  " + remoteAsr.statusSummary(host),
                host.getString(R.string.speech_remote_api_subtitle), () -> {
            if (speechDownloading != null || speechDownloadCancel != null) return;
            RemoteAsrClient.showConfigDialog(host, () -> {
                host.playback.captions().turnOff();
                speechModelSettings(remoteRow, returnFocus);
            });
        });
        if (!BuildFlags.LOCAL_AI) {
            host.addSectionHeader(host.getString(R.string.speech_remote_api_note));
            host.show(Math.min(focus, host.actions.size() - 1));
            return;
        }

        List<OnnxAsrModelStore.Pack> visibleOnnx = new ArrayList<>();
        for (OnnxAsrModelStore.Pack pack : OnnxAsrModelStore.Pack.values()) {
            if (!GgufAsrClient.Visibility.isHidden(host, pack.id)) visibleOnnx.add(pack);
        }
        List<GgufAsrClient.Pack> visibleGguf = new ArrayList<>();
        for (GgufAsrClient.Pack pack : GgufAsrClient.catalog(host)) {
            if (!GgufAsrClient.Visibility.isHidden(host, pack.id)) visibleGguf.add(pack);
        }
        if (!visibleOnnx.isEmpty() || !visibleGguf.isEmpty()) {
            host.addSectionHeader(host.getString(R.string.speech_nextgen_models));
        }
        OnnxAsrModelStore.Pack selectedOnnx = OnnxAsrModelStore.selected(host);
        for (OnnxAsrModelStore.Pack pack : visibleOnnx) {
            boolean isActive = !remoteAsr.isReady() && GgufAsrClient.active(host) == null && selectedOnnx == pack && pack.installed(host);
            boolean isWarming = SpeechModelWarmup.isLoading(pack.id);
            boolean isFailed = isActive && SpeechModelWarmup.isFailed(pack.id);
            String status = isWarming ? host.getString(R.string.speech_pack_warming)
                    : isFailed ? host.getString(R.string.speech_pack_load_failed)
                    : isActive ? host.getString(R.string.speech_model_active)
                    : pack.installed(host) ? host.getString(R.string.speech_pack_installed)
                    : host.getString(R.string.speech_model_install);
            int packRow = host.actions.size();
            host.add(pack.displayName + "  \u00b7  " + status,
                    host.getString(R.string.speech_onnx_hint_eu, pack.minRamGB), () -> {
                if (speechDownloading != null || speechDownloadCancel != null) return;
                if (isActive) {
                    if (SpeechModelWarmup.isFailed(pack.id)) {
                        SpeechModelWarmup.warmup(host, new SpeechModelWarmup.Target(pack), false, done ->
                                host.runOnUiThread(() -> {
                                    if (!host.isDestroyed() && !host.isFinishing() && host.panel.isShown()) {
                                        speechModelSettings(packRow, returnFocus);
                                    }
                                }));
                        speechModelSettings(packRow, returnFocus);
                        return;
                    }
                    OnnxAsrModelStore.setSelected(host, null);
                    SpeechModelWarmup.evict(pack.id);
                    host.playback.captions().turnOff();
                    speechModelSettings(packRow, returnFocus);
                    return;
                }
                DownloadSession dl = new DownloadSession();
                speechDownloadCancel = dl;
                Core.ASYNC.execute(() -> {
                    boolean ok = false;
                    try {
                        OnnxAsrModelStore.install(host, pack, dl, p -> {});
                        ok = true;
                    } catch (Exception ignored) {}
                    boolean installed = ok;
                    host.runOnUiThread(() -> {
                        if (host.isDestroyed() || host.isFinishing()) return;
                        speechDownloadCancel = null;
                        if (installed) {
                            host.playback.captions().turnOff();
                            SpeechModelWarmup.warmup(host, new SpeechModelWarmup.Target(pack), false, done ->
                                    host.runOnUiThread(() -> {
                                        if (!host.isDestroyed() && !host.isFinishing() && host.panel.isShown()) {
                                            speechModelSettings(packRow, returnFocus);
                                        }
                                    }));
                        } else {
                            speechDownloadFailed = true;
                        }
                        speechModelSettings(packRow, returnFocus);
                    });
                });
            });
        }
        boolean ggufRuntime = GgufAsrClient.isRuntimeAvailable();
        TranslationService service = host.playback.captions().translation.service();
        boolean localNmt = service != null && service.backend == TranslationService.Backend.OFFLINE;
        GgufAsrClient.Pack selectedGguf = GgufAsrClient.selected(host);
        for (GgufAsrClient.Pack pack : visibleGguf) {
            int minimum = localNmt && "qwen3_asr_17b_q8_gguf".equals(pack.id) ? 8 : pack.minRamGB;
            boolean supported = OfflineTranslator.deviceRamGB(host) >= minimum;
            boolean isActive = !remoteAsr.isReady() && ggufRuntime && selectedGguf != null
                    && selectedGguf.id.equals(pack.id) && pack.installed(host);
            boolean recommended = supported && ((OfflineTranslator.deviceRamGB(host) >= 8 && "qwen3_asr_17b_q8_gguf".equals(pack.id))
                    || (OfflineTranslator.deviceRamGB(host) < 8 && "rumble_2_flash_gguf".equals(pack.id)));
            boolean isWarming = SpeechModelWarmup.isLoading(pack.id);
            boolean isFailed = isActive && SpeechModelWarmup.isFailed(pack.id);
            String status = !ggufRuntime ? host.getString(R.string.speech_gguf_runtime_pending)
                    : isWarming ? host.getString(R.string.speech_pack_warming)
                    : isFailed ? host.getString(R.string.speech_pack_load_failed)
                    : isActive ? host.getString(R.string.speech_model_active)
                    : pack.installed(host) ? host.getString(R.string.speech_pack_installed)
                    : recommended ? host.getString(R.string.speech_pack_recommended)
                    : host.getString(R.string.speech_model_install);
            int hintRes = pack.isCustom ? R.string.speech_gguf_hint_custom
                    : ("rumble_2_flash_gguf".equals(pack.id)
                    ? R.string.speech_gguf_hint_rumble : R.string.speech_gguf_hint_qwen_q4);
            int packRow = host.actions.size();
            host.add(pack.displayName + "  \u00b7  " + status,
                    host.getString(hintRes, minimum), () -> {
                if (speechDownloading != null || speechDownloadCancel != null || !ggufRuntime) return;
                if (isActive) {
                    if (SpeechModelWarmup.isFailed(pack.id)) {
                        SpeechModelWarmup.warmup(host, new SpeechModelWarmup.Target(pack), false, done ->
                                host.runOnUiThread(() -> {
                                    if (!host.isDestroyed() && !host.isFinishing() && host.panel.isShown()) {
                                        speechModelSettings(packRow, returnFocus);
                                    }
                                }));
                        speechModelSettings(packRow, returnFocus);
                        return;
                    }
                    GgufAsrClient.setSelected(host, null);
                    SpeechModelWarmup.evict(pack.id);
                    host.playback.captions().turnOff();
                    speechModelSettings(packRow, returnFocus);
                    return;
                }
                DownloadSession dl = new DownloadSession();
                speechDownloadCancel = dl;
                Core.ASYNC.execute(() -> {
                    boolean ok = false;
                    try {
                        GgufAsrClient.install(host, pack, dl, p -> {});
                        ok = true;
                    } catch (Exception ignored) {}
                    boolean installed = ok;
                    host.runOnUiThread(() -> {
                        if (host.isDestroyed() || host.isFinishing()) return;
                        speechDownloadCancel = null;
                        if (installed) {
                            host.playback.captions().turnOff();
                            SpeechModelWarmup.warmup(host, new SpeechModelWarmup.Target(pack), false, done ->
                                    host.runOnUiThread(() -> {
                                        if (!host.isDestroyed() && !host.isFinishing() && host.panel.isShown()) {
                                            speechModelSettings(packRow, returnFocus);
                                        }
                                    }));
                        } else {
                            speechDownloadFailed = true;
                        }
                        speechModelSettings(packRow, returnFocus);
                    });
                });
            });
        }

        visibleWhisperRows.clear();
        visibleWhisperTiers.clear();
        SpeechModelStore.Tier active = SpeechModelStore.active(host);
        for (SpeechModelStore.Tier tier : SpeechModelStore.Tier.values()) {
            String key = "whisper_" + tier.name().toLowerCase(Locale.ROOT);
            if (!GgufAsrClient.Visibility.isHidden(host, key)) {
                visibleWhisperTiers.add(tier);
            }
        }
        if (!visibleWhisperTiers.isEmpty()) {
            host.addSectionHeader(host.getString(R.string.speech_section_whisper));
            for (SpeechModelStore.Tier tier : visibleWhisperTiers) {
                visibleWhisperRows.add(host.actions.size());
                host.add(speechModelLabel(tier, active), speechModelHint(tier), () -> {
                    selectSpeechModel(tier);
                });
            }
        }
        host.addSectionHeader(host.getString(R.string.speech_section_semantic));
        SemanticModelClient.Pack selectedSemantic = SemanticModelClient.selected(host);
        for (SemanticModelClient.Pack pack : SemanticModelClient.Pack.values()) {
            boolean isActive = selectedSemantic == pack && pack.installed(host);
            String status = isActive ? host.getString(R.string.speech_model_active)
                    : pack.installed(host) ? host.getString(R.string.speech_pack_installed)
                    : host.getString(R.string.speech_model_install);
            int packRow = host.actions.size();
            host.add(pack.displayName + "  ·  " + status,
                    host.getString(R.string.speech_semantic_hint, pack.minRamGB), () -> {
                if (speechDownloading != null || speechDownloadCancel != null) return;
                if (isActive) {
                    SemanticModelClient.setSelected(host, null);
                    host.playback.captions().turnOff();
                    speechModelSettings(packRow, returnFocus);
                    return;
                }
                DownloadSession dl = new DownloadSession();
                speechDownloadCancel = dl;
                Core.ASYNC.execute(() -> {
                    boolean ok = false;
                    try {
                        SemanticModelClient.install(host, pack, dl, p -> {});
                        ok = true;
                    } catch (Exception ignored) {}
                    boolean installed = ok;
                    host.runOnUiThread(() -> {
                        if (host.isDestroyed() || host.isFinishing()) return;
                        speechDownloadCancel = null;
                        if (installed) host.playback.captions().turnOff();
                        else speechDownloadFailed = true;
                        speechModelSettings(packRow, returnFocus);
                    });
                });
            });
        }
        int manageRow = host.actions.size();
        host.add(host.getString(R.string.speech_manage_models),
                host.getString(R.string.speech_manage_models_subtitle), () -> {
            if (speechDownloading != null || speechDownloadCancel != null) return;
            manageSpeechModelsSettings(0, returnFocus);
        });
        JSONObject mirror = SpeechModelStore.mirror(host);
        int mirrorRow = host.actions.size();
        String mirrorTier = mirror == null ? "" : mirror.optString("model");
        host.add(host.getString(R.string.tr_speech_mirror) + (mirrorTier.isEmpty() ? "" : "  ·  " + mirrorTier), () -> {
            if (speechDownloading != null || speechDownloadCancel != null) return;
            speechMirrorEditor = new TranslationSettings(host, host.playback.captions(), true);
            speechMirrorEditor.configureSpeechMirror(host.list, () -> speechModelSettings(mirrorRow, returnFocus));
        });
        host.addSectionHeader(speechModelNote());
        host.show(Math.min(focus, host.actions.size() - 1));
    }

    private void manageSpeechModelsSettings(int focus, int returnFocus) {
        host.page(host.getString(R.string.speech_manage_models), () -> speechModelSettings(0, returnFocus));
        String visibleLabel = host.getString(R.string.speech_model_visible);
        String hiddenLabel = host.getString(R.string.speech_model_hidden);

        host.add(host.getString(R.string.speech_add_custom_gguf), () -> {
            GgufAsrClient.showAddCustomDialog(host, () -> manageSpeechModelsSettings(0, returnFocus));
        });

        host.addSectionHeader(host.getString(R.string.speech_nextgen_models));
        for (OnnxAsrModelStore.Pack pack : OnnxAsrModelStore.Pack.values()) {
            boolean hidden = GgufAsrClient.Visibility.isHidden(host, pack.id);
            int row = host.actions.size();
            host.add(pack.displayName + "  ·  " + (hidden ? hiddenLabel : visibleLabel), () -> {
                GgufAsrClient.Visibility.setHidden(host, pack.id, !hidden);
                manageSpeechModelsSettings(row, returnFocus);
            });
            if (pack.installed(host)) {
                int delRow = host.actions.size();
                host.add(host.getString(R.string.speech_delete_weights) + " (" + pack.displayName + ")", () -> {
                    OnnxAsrModelStore.remove(host, pack);
                    host.playback.captions().turnOff();
                    manageSpeechModelsSettings(Math.max(0, delRow - 1), returnFocus);
                });
            }
        }
        for (GgufAsrClient.Pack pack : GgufAsrClient.catalog(host)) {
            boolean hidden = GgufAsrClient.Visibility.isHidden(host, pack.id);
            int row = host.actions.size();
            host.add(pack.displayName + "  ·  " + (hidden ? hiddenLabel : visibleLabel), () -> {
                GgufAsrClient.Visibility.setHidden(host, pack.id, !hidden);
                manageSpeechModelsSettings(row, returnFocus);
            });
            if (pack.isCustom) {
                int delRow = host.actions.size();
                host.add(host.getString(R.string.speech_remove_custom) + " (" + pack.displayName + ")", () -> {
                    GgufAsrClient.removeCustom(host, pack);
                    host.playback.captions().turnOff();
                    manageSpeechModelsSettings(Math.max(0, delRow - 1), returnFocus);
                });
            } else if (pack.installed(host)) {
                int delRow = host.actions.size();
                host.add(host.getString(R.string.speech_delete_weights) + " (" + pack.displayName + ")", () -> {
                    GgufAsrClient.remove(host, pack);
                    host.playback.captions().turnOff();
                    manageSpeechModelsSettings(Math.max(0, delRow - 1), returnFocus);
                });
            }
        }

        host.addSectionHeader(host.getString(R.string.speech_section_whisper));
        for (SpeechModelStore.Tier tier : SpeechModelStore.Tier.values()) {
            String key = "whisper_" + tier.name().toLowerCase(Locale.ROOT);
            boolean hidden = GgufAsrClient.Visibility.isHidden(host, key);
            int row = host.actions.size();
            host.add(speechModelShortLabel(tier) + "  ·  " + (hidden ? hiddenLabel : visibleLabel), () -> {
                GgufAsrClient.Visibility.setHidden(host, key, !hidden);
                manageSpeechModelsSettings(row, returnFocus);
            });
        }
        host.show(Math.min(focus, Math.max(0, host.actions.size() - 1)));
    }

    private void activateWhisper() {
        host.getSharedPreferences("appearance", 0).edit()
                .putBoolean("speech.remote.enabled", false)
                .remove("speech.onnx.pack").remove("speech.gguf.pack").commit();
    }

    private void selectSpeechModel(SpeechModelStore.Tier tier) {
        if (speechDownloading == tier && speechDownloadCancel != null) {
            speechDownloadCancel.cancel();
            return;
        }
        if (speechDownloading != null || speechDownloadCancel != null) return;
        if (tier == SpeechModelStore.active(host) && tier.installed(host)) {
            activateWhisper();
            host.playback.captions().turnOff();
            speechModelSettings(0, 3);
            return;
        }
        speechDownloadFailed = false;
        DownloadSession download = new DownloadSession();
        speechDownloadCancel = download;
        speechDownloading = tier;
        speechDownloadPercent = 0;
        refreshSpeechModelRows();
        long currentPage = host.pageGeneration;
        Core.ASYNC.execute(() -> {
            boolean failed = false;
            try {
                SpeechModelStore.install(host, tier, download, percent -> host.runOnUiThread(() -> {
                    if (host.isDestroyed() || host.isFinishing()) return;
                    if (speechDownloadCancel == download && speechDownloading == tier) {
                        speechDownloadPercent = Math.max(speechDownloadPercent, percent);
                        if (currentPage == host.pageGeneration) {
                            int idx = visibleWhisperTiers.indexOf(tier);
                            if (idx >= 0 && idx < visibleWhisperRows.size()) {
                                updateSettingsRow(visibleWhisperRows.get(idx), speechModelLabel(tier, null));
                            }
                        }
                    }
                }));
                activateWhisper();
            } catch (Exception ignored) {
                failed = !download.isCancelled();
            }
            boolean reportFailed = failed;
            host.runOnUiThread(() -> {
                if (host.isDestroyed() || host.isFinishing()) return;
                if (speechDownloadCancel != download) return;
                speechDownloadCancel = null;
                speechDownloading = null;
                speechDownloadFailed = reportFailed;
                if (!reportFailed && !download.isCancelled()) host.playback.captions().turnOff();
                if (currentPage == host.pageGeneration) {
                    refreshSpeechModelRows();
                }
            });
        });
    }
}
