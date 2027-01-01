package local.beck.iptv;

import android.app.*;
import android.content.Intent;
import android.graphics.Color;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.*;
import android.widget.*;
import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.*;
import org.json.*;
import static local.beck.iptv.Core.fields;

public final class LiveActivity extends Activity {
    static final int ROW_SP = 15, DIRECTORY_ROW_SP = 15, COLUMN_INSET = 8;

    enum CatalogueMark {
        NONE("\u25a1", R.string.catalogue_unselected),
        PARTIAL("\u229f", R.string.catalogue_partial),
        ALL("\u2713", R.string.catalogue_all_selected);
        final String icon;
        final int label;
        CatalogueMark(String icon, int label) { this.icon = icon; this.label = label; }
    }

    interface GuideImport {
        String run(java.util.function.BooleanSupplier allowed) throws Exception;
    }

    final ExecutorService worker = Executors.newSingleThreadExecutor();
    // Do not enqueue remote-control queries behind a slow network connection.
    private final ExecutorService programmeWorker = Executors.newSingleThreadExecutor();

    void programmeJob(Runnable job) {
        if (!programmeWorker.isShutdown()) programmeWorker.execute(job);
    }

    final LiveOnboardingOverlay onboarding = new LiveOnboardingOverlay(this);
    final LivePlaybackMenus playbackMenus = new LivePlaybackMenus(this);
    final LiveSettingsMenu settingsMenu = new LiveSettingsMenu(this);
    final LiveSourcesController sourcesController = new LiveSourcesController(this);
    final LivePanelController panelController = new LivePanelController(this);
    final LivePlaybackOverlayController overlays = new LivePlaybackOverlayController(this);
    final LiveRefreshCoordinator refresh = new LiveRefreshCoordinator(this);
    final LiveInputController input = new LiveInputController(this);

    final Handler clock = new Handler(Looper.getMainLooper());
    Core core;
    Playback playback;
    LiveSources subscriptions;
    BackupMenu backups;
    Guides guides;
    GuideMenu guideMenu;
    ProgrammeMenu editorial;
    private RuleMenu programmeRules, channelRules;
    SourceVault vault;
    boolean optimize;
    ProgrammeBrowser browser;
    PlaybackStatusHud statusHud;
    private LibraryMenu library;
    PersonalMenu personalMenu;

    volatile long foregroundSession;
    volatile boolean browsingSettings;
    private volatile long quietAfter;
    volatile boolean foreground;
    volatile boolean playbackBusy;
    boolean updating, directoryOpen;
    boolean busy;
    boolean resumed;
    boolean waiting;
    boolean liveSelection;
    boolean settingsPresentation, navigatingBack, settingsFromPlayback, settingsRoot;
    int settingsSection = -1;
    boolean channelNavigationEnabled = true;
    boolean lowMemoryDevice;
    private boolean hasClassifiedChannels;
    private JSONObject builtinChannelRules = new JSONObject();
    volatile boolean programmeRulesEnabled = true;
    private long programmeRulesRevision;
    private boolean restoreMenu;
    private JSONArray rulePacks;

    FrameLayout rootContainer, videoStage, zapCover;
    PlaybackSignal playbackSignal;
    PlaybackHudView playbackHud;
    TextView badge, heading;
    LinearLayout panel;
    LinearLayout settingsHeader;
    TextView settingsHeaderTitle;
    ListView list;
    SettingsRail settingsRail;
    View panelForm, inlineTranslationPanel;
    final ArrayList<String> labels = new ArrayList<>();
    final ArrayList<Runnable> actions = new ArrayList<>();
    final java.util.HashMap<Integer, Integer> rowPreviews = new java.util.HashMap<>();
    java.util.List<String> visibleLabels;
    Runnable back;
    ChannelMenu menu;

    ChannelDirectory catalog;
    List<ChannelDirectory.Row> raw = Collections.emptyList();
    List<ChannelDirectory.Row> rows = Collections.emptyList();
    String canonical;
    String selectedId;
    Long catalogVersion;
    JSONArray sources = new JSONArray();
    boolean sourceMenu;
    private java.text.SimpleDateFormat guideClock;
    InterfaceLanguage language;

    private static boolean startedOnce;
    ColdStartView startup;
    private JSONObject deferredSnapshot;
    private ChannelDirectory deferredDirectory;
    private String resumeId;
    private String resumeName;
    private String earlyResumeId;
    private String earlyResumeName;
    private boolean directoryStarted;
    private final Runnable startDirectory = this::startDirectoryPreparation;
    private int pendingKey;
    volatile long pageGeneration;

    private final android.content.BroadcastReceiver wallClock = new android.content.BroadcastReceiver() {
        @Override public void onReceive(android.content.Context context, android.content.Intent intent) {
            if (intent != null && android.content.Intent.ACTION_SCREEN_OFF.equals(intent.getAction())) {
                if (playback != null) playback.setResumed(false);
                updateKeepScreenOn();
                return;
            }
            if (resumed && statusHud != null) statusHud.clockChanged();
        }
    };
    private android.net.ConnectivityManager.NetworkCallback networkCallback;
    private boolean networkWasLost;
    private int networkRecoveryGeneration;
    private String tvEngineLabel;

    boolean quiet() { return android.os.SystemClock.elapsedRealtime() >= quietAfter; }
    void markInputActivity() { quietAfter = android.os.SystemClock.elapsedRealtime() + 1500; }

    boolean builtinChannelRuleEnabled(String id) {
        return builtinChannelRules.optBoolean(id.isEmpty() ? "ordinary" : "supplemental", true);
    }

    boolean programmeRulesEnabled() { return programmeRulesEnabled; }

    String guideTime(long seconds) {
        return guideClock.format(new java.util.Date(seconds * 1000));
    }

    int dp(int size) { return Math.round(size * getResources().getDisplayMetrics().density); }
    int rowHeight() { return dp(46); }
    int directoryRowHeight() { return dp(30); }
    int focusedRow() { return list.getSelectedItemPosition(); }
    int itemCount() { return actions.size(); }

    int viewportWidth() {
        return rootContainer != null && rootContainer.getWidth() > 0
                ? rootContainer.getWidth() : getResources().getDisplayMetrics().widthPixels;
    }

    // Keep the same TV viewing density across logical displays and cap the
    // width cleanly inside the active viewport even at high interface scales.
    int viewportPanel(float share, int minDp, int maxDp) {
        int available = Math.max(1, viewportWidth() - dp(70));
        int target = Math.round(viewportWidth() * share);
        int floor = Math.min(dp(minDp), available);
        int ceil = Math.min(dp(maxDp), available);
        return Math.max(floor, Math.min(ceil, target));
    }

    TextView title(int size) {
        TextView text = new TextView(this);
        text.setTextColor(MenuMaterial.primaryInk(this));
        text.setTextSize(size);
        text.setPadding(dp(16), dp(12), dp(16), dp(12));
        return text;
    }

    @Override public android.content.res.Resources getResources() {
        return language == null ? super.getResources() : language.resources();
    }

    java.util.Locale interfaceLocale() { return InterfaceLanguage.primaryLocale(getResources()); }

    void updateClock() { guideClock = createGuideClock(); }

    private java.text.SimpleDateFormat createGuideClock() {
        java.util.Locale locale = interfaceLocale();
        String skeleton = android.text.format.DateFormat.is24HourFormat(this) ? "MMddHm" : "MMddhm";
        return new java.text.SimpleDateFormat(
                android.text.format.DateFormat.getBestDateTimePattern(locale, skeleton), locale);
    }

    boolean startupSound() {
        return getSharedPreferences("appearance", 0).getBoolean("startupSound", BuildFlags.STARTUP_SOUND);
    }

    private static final String UPDATE_EXPORT_STATE = "update_export";
    private File pendingUpdateExport;

    void exportUpdateApk(File apk) {
        if (pendingUpdateExport == null && UpdateApkExport.chooseDestination(this, apk)) {
            pendingUpdateExport = apk;
        }
    }

    @Override protected void onActivityResult(int requestCode, int resultCode, Intent result) {
        super.onActivityResult(requestCode, resultCode, result);
        if (requestCode != UpdateApkExport.REQUEST_CODE) return;
        File apk = pendingUpdateExport;
        pendingUpdateExport = null;
        UpdateApkExport.finishSelection(this, apk, resultCode, result);
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        if (pendingUpdateExport != null) {
            state.putString(UPDATE_EXPORT_STATE, pendingUpdateExport.getName());
        }
    }

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null) pendingUpdateExport = UpdateApkProvider.cachedApk(this, state.getString(UPDATE_EXPORT_STATE));
        AppLogStore.install(this);
        tve.engine.android.TVEnginePlayer.setSoftwareDecodeOnly(settingsMenu.softwareDecodeOnly());
        lowMemoryDevice = RetroSignalArtwork.isLowMemoryDevice(this);
        applyImmersiveSystemBars();
        language = new InterfaceLanguage(getBaseContext());
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(MenuMaterial.stageBackground(this));
        FrameLayout video = new FrameLayout(this);
        video.setBackgroundColor(Color.BLACK);
        this.videoStage = video;
        root.addView(video);
        overlays.installZapCover(root);
        RetroSignalArtwork signalArtwork = new RetroSignalArtwork(this);
        playbackSignal = new PlaybackSignal(this, signalArtwork);
        root.addView(playbackSignal, new FrameLayout.LayoutParams(-1, -1));
        overlays.updateSignal();
        panelController.installMenuViews(root);
        setContentView(root);
        worker.execute(() -> openCatalog(video));
        panel.setVisibility(View.GONE);
        this.rootContainer = root;
        if (state == null && !startedOnce) {
            startup = new ColdStartView(this, signalArtwork, () -> {
                dismissStartup();
                playbackSignal.fadeInStatus();
            });
            root.addView(startup, new FrameLayout.LayoutParams(-1, -1));
            overlays.updateSignal();
        }
        overlays.installPlaybackOverlays(root);
        overlays.updateSignal();
        startedOnce = true;
    }

    void dismissStartup() {
        if (startup == null) return;
        startup.dismiss();
        startup = null;
        overlays.updateSignal();
        flushDeferredDirectory();
    }

    private void flushDeferredDirectory() {
        if (deferredSnapshot == null || deferredDirectory == null || isDestroyed() || isFinishing()) return;
        JSONObject snapshot = deferredSnapshot;
        ChannelDirectory directory = deferredDirectory;
        deferredSnapshot = null;
        deferredDirectory = null;
        installDirectory(snapshot, directory);
    }

    private void openCatalog(FrameLayout video) {
        Core opened = null;
        try {
            File dbFile = new File(getFilesDir(), "catalog.sqlite");
            File extDir = getExternalFilesDir(null);
            if (extDir != null) {
                File seed = new File(extDir, "seed-catalog.sqlite");
                if (seed.isFile() && seed.length() > 0) {
                    try (java.io.InputStream in = new java.io.FileInputStream(seed);
                         java.io.OutputStream out = new java.io.FileOutputStream(dbFile)) {
                        byte[] buf = new byte[65536];
                        int n;
                        while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
                    } catch (Exception ignored) {}
                    new File(getFilesDir(), "catalog.sqlite-wal").delete();
                    new File(getFilesDir(), "catalog.sqlite-shm").delete();
                    seed.delete();
                }
            }
            java.util.concurrent.Future<SourceVault> vaultFuture =
                    Core.ASYNC.submit(() -> new SourceVault(this));
            Core handle = language.openCore(dbFile.getAbsolutePath());
            opened = handle;
            android.content.SharedPreferences appearance = getSharedPreferences("appearance", 0);
            if (appearance.contains("channelNavigationEnabled")) {
                handle.request("kind", "channelNavigation", "legacy_enabled",
                        appearance.getBoolean("channelNavigationEnabled", true));
            }
            boolean enabled = getSharedPreferences("appearance", 0).getBoolean("optimize", true);
            handle.request("kind", "optimize", "enabled", enabled);
            String defaultPlayer = appearance.getString("default_playback_engine", null);
            if ("tvEngine".equals(defaultPlayer) || "system".equals(defaultPlayer)) {
                handle.request("kind", "defaultPlaybackEngine", "engine", defaultPlayer);
            }
            JSONObject startupState = language.startup(handle);
            JSONObject last = startupState.optJSONObject("resume_channel");
            SourceVault storage;
            try {
                storage = vaultFuture.get();
            } catch (java.util.concurrent.ExecutionException ce) {
                if (ce.getCause() instanceof IllegalStateException) throw (IllegalStateException) ce.getCause();
                throw new IllegalStateException(ce.getCause() != null ? ce.getCause() : ce);
            } catch (InterruptedException ie) {
                Thread.currentThread().interrupt();
                throw new IllegalStateException(ie);
            }
            clock.post(() -> {
                if (isFinishing() || isDestroyed()) {
                    handle.closeAsync();
                    return;
                }
                core = handle;
                channelNavigationEnabled = startupState.optBoolean("channel_navigation_enabled", true);
                applyProgrammeRulesSettings(startupState.optJSONObject("programme_rules_settings"));
                discardDisabledNavigationKey();
                vault = storage;
                optimize = enabled;
                playback = new Playback(core, vault, video, (notice, source) -> { overlays.mediaMessage(notice); updateWatchTimer(); }, () -> {
                    stop();
                    if (foreground && catalog != null) channels();
                }, refresh::recoverSources, () -> programmeJob(() -> {
                    try { handle.request("kind", "flushRecentRoutes"); }
                    catch (IllegalStateException unavailable) { /* Route history is optional. */ }
                }));
                playback.setOnSpeechModelNotice(overlays::showSpeechModelNotice);
                playback.captions().onInPlaceTranslationHoldChanged = overlays::setInPlaceTranslationHold;
                playback.setResumed(resumed);
                if (foregroundSession == 0 && pendingKey == 0 && last != null) {
                    resumeId = last.optString("id", null);
                    resumeName = last.optString("name", null);
                }
                restorePlayback();
                // First output, a navigation key or recovery can start this sooner.
                if (earlyResumeId != null || resumeId != null) clock.postDelayed(startDirectory, 400);
                else startDirectoryPreparation();
            });
        } catch (IllegalStateException error) {
            if (opened != null) opened.close();
            clock.post(this::startupFailed);
        }
    }

    private void restorePlayback() {
        if (!resumed || resumeId == null || selectedId != null || isFinishing()) return;
        selectedId = resumeId;
        updateKeepScreenOn();
        resumeId = null;
        String name = catalog == null ? resumeName : channelName(selectedId);
        resumeName = null;
        if (catalog == null) {
            earlyResumeId = selectedId;
            earlyResumeName = name;
            overlays.channelEntry.open(name, selectedId, false);
        }
        android.util.Log.i("TVEngine", "entry source=" + (foregroundSession == 0 ? "cold" : "foreground"));
        liveSelection = true;
        try { playback.select(selectedId); }
        catch (IllegalStateException unavailable) {
            selectedId = earlyResumeId = earlyResumeName = null;
            liveSelection = false;
            overlays.channelEntry.dismiss();
            if (catalog == null) startDirectoryPreparation();
            else if (rows.isEmpty()) openEmptyLibrary();
            else channels();
            return;
        }
        if (catalog != null) didSelect(selectedId);
    }

    void startDirectoryPreparation() {
        if (directoryStarted || core == null || isFinishing() || isDestroyed()) return;
        clock.removeCallbacks(startDirectory);
        directoryStarted = true;
        worker.execute(this::prepareDirectory);
    }

    private void prepareDirectory() {
        try {
            JSONObject snapshot = core.request("kind", "compactSnapshot");
            ChannelDirectory directory = new ChannelDirectory(snapshot);
            // Construct date formatter off the UI thread before the first guide can open.
            java.text.SimpleDateFormat formatter = createGuideClock();
            clock.post(() -> {
                if (isDestroyed() || isFinishing()) return;
                guideClock = formatter;
                if (startup != null) {
                    // Defer heavy menu/UI allocation until the 1.6s intro cover finishes so animation stays 60fps.
                    deferredSnapshot = snapshot;
                    deferredDirectory = directory;
                } else {
                    installDirectory(snapshot, directory);
                }
            });
        } catch (IllegalStateException error) {
            clock.post(this::startupFailed);
        }
    }

    private void startupFailed() {
        dismissStartup();
        if (isDestroyed() || isFinishing()) return;
        resumeId = null;
        overlays.markCatalogFailed();
    }

    private ChannelMenu ensureChannelMenu() {
        if (menu == null) {
            menu = new ChannelMenu(this);
            menu.setVisibility(View.GONE);
            int listIndex = panelController.listSlotIndex();
            panel.addView(menu, listIndex >= 0 ? listIndex : 0, new LinearLayout.LayoutParams(-1, 0, 1));
        }
        return menu;
    }

    RuleMenu ensureChannelRules() {
        if (channelRules == null && core != null && vault != null) {
            channelRules = new RuleMenu(this, core, vault, false, () -> channelSettings(1));
        }
        return channelRules;
    }

    RuleMenu ensureProgrammeRules() {
        if (programmeRules == null && core != null && vault != null) {
            programmeRules = new RuleMenu(this, core, vault, true, () -> programmeSettings(1));
        }
        return programmeRules;
    }

    private void installDirectory(JSONObject snapshot, ChannelDirectory directory) {
        subscriptions = new LiveSources(core, vault);
        backups = new BackupMenu(this, core, vault);
        guides = new Guides(core, getCacheDir(), vault);
        guideMenu = new GuideMenu(this, core, guides);
        editorial = new ProgrammeMenu(this, core);
        library = new LibraryMenu(this, core);
        personalMenu = new PersonalMenu(this, core);
        applySnapshot(snapshot, directory);
        earlyResumeId = earlyResumeName = null;
        discardDisabledNavigationKey();
        if (selectedId != null) {
            overlays.channelEntry.guideReady(activeChannel() == null ? selectedId : activeChannel(), channelName(selectedId));
        }
        if (!BuildFlags.GUIDE_BATCH.isEmpty()) {
            worker.execute(() -> GuideBatch.consume(this, core, guides, vault, BuildFlags.GUIDE_BATCH));
        }
        if (!foreground) { restoreMenu = true; return; }
        restoreMenu = false;
        if (pendingKey != 0 && foreground && !rows.isEmpty()) {
            if (pendingKey == KeyEvent.KEYCODE_DPAD_RIGHT) programmes();
            else if (pendingKey == KeyEvent.KEYCODE_DPAD_DOWN || pendingKey == KeyEvent.KEYCODE_DPAD_UP) {
                overlays.adjacent(pendingKey == KeyEvent.KEYCODE_DPAD_DOWN ? 1 : -1);
            } else channels();
            pendingKey = 0;
        } else if (selectedId != null) live();
        else if (resumeId == null) {
            if (rows.isEmpty()) openEmptyLibrary();
            else channels();
        }
        if (foreground) refresh.startRefresh();
    }

    JSONObject updateChannelDisplay() {
        JSONObject snapshot = language.snapshot(core, catalogVersion);
        applySnapshot(snapshot);
        return snapshot;
    }

    void recordEarlyNavigationKey(int key) {
        pendingKey = key;
        resumeId = null;
        startDirectoryPreparation();
    }

    private void discardDisabledNavigationKey() {
        if ((pendingKey == KeyEvent.KEYCODE_DPAD_LEFT && !channelNavigationEnabled)
                || (pendingKey == KeyEvent.KEYCODE_DPAD_RIGHT && !programmeRulesEnabled)) {
            pendingKey = 0;
        }
    }

    private JSONObject reload() {
        JSONObject snapshot = core.request("kind", "compactSnapshot");
        applySnapshot(snapshot);
        return snapshot;
    }

    void applySnapshot(JSONObject snapshot) {
        applySnapshot(snapshot, null);
    }

    void applySnapshot(JSONObject snapshot, ChannelDirectory prepared) {
        long version = snapshot.optLong("catalog_version");
        if (catalogVersion != null && version < catalogVersion) return;
        catalogVersion = version;
        if (snapshot.has("channel_navigation_enabled")) {
            channelNavigationEnabled = snapshot.optBoolean("channel_navigation_enabled");
        }
        if (snapshot.has("has_classified_channels")) hasClassifiedChannels = snapshot.optBoolean("has_classified_channels");
        if (snapshot.has("builtin_channel_rules")) builtinChannelRules = snapshot.optJSONObject("builtin_channel_rules");
        if (snapshot.has("programme_rules_settings")) {
            applyProgrammeRulesSettings(snapshot.optJSONObject("programme_rules_settings"));
        }
        JSONObject names = snapshot.optJSONObject("channel_names");
        if (names != null) {
            for (java.util.Iterator<String> keys = names.keys(); keys.hasNext();) {
                String id = keys.next();
                ChannelDirectory.Location location = catalog.locations.get(id);
                if (location == null) { reload(); return; }
                location.row.name = names.optString(id);
            }
            return;
        }
        if (!snapshot.isNull("default_user_agent")) {
            LiveSources.setDefaultUserAgent(snapshot.optString("default_user_agent", ""));
        }
        LiveSources.setGlobalUserAgent(getSharedPreferences("appearance", 0).getString("agent", ""));
        catalog = prepared != null ? prepared : new ChannelDirectory(snapshot);
        rows = catalog.merged;
        sources = snapshot.optJSONArray("sources");
        guides.setSources(subscriptions, sources);
        raw = catalog.raw;
        rulePacks = snapshot.optJSONArray("packs");
        personalMenu.catalogueChanged();
        personalMenu.update(snapshot.optJSONObject("personal"));
        if (selectedId != null) {
            JSONObject binding = core.request("kind", "playbackBinding",
                    "original", selectedId.startsWith("raw:")).optJSONObject("playback_binding");
            if (binding != null && binding.optBoolean("stop")) {
                stop();
                channels();
            } else if (binding != null && !binding.isNull("id") && locate(binding.optString("id"))) {
                selectedId = binding.optString("id");
            } else {
                // Keep the native stream, release the old directory and disable stale actions.
                canonical = null;
            }
        }
    }

    // ---- Panel, list, and badge delegation ----

    void message(String text) { panelController.message(text); }
    void page(String name, Runnable parent) { panelController.page(name, parent); }
    void enableListLeftBack() { panelController.enableListLeftBack(); }

    void addCatalogueDirectory(String label, String count, Runnable action) {
        panelController.addCatalogueDirectory(label, count, null, action, action);
    }

    void addCatalogueDirectory(String label, String count, CatalogueMark mark, Runnable action) {
        panelController.addCatalogueDirectory(label, count, mark, action, action);
    }

    void addCatalogueDirectory(String label, String count, CatalogueMark mark, Runnable selectAction, Runnable rightAction) {
        panelController.addCatalogueDirectory(label, count, mark, selectAction, rightAction);
    }

    void addCatalogueChoice(String label, boolean checked, Runnable action) {
        panelController.addCatalogueChoice(label, checked ? CatalogueMark.ALL : CatalogueMark.NONE, action);
    }

    void addCatalogueChoice(String label, CatalogueMark mark, Runnable action) {
        panelController.addCatalogueChoice(label, mark, action);
    }

    void add(String label, Runnable run) { panelController.add(label, run); }
    void add(String label, String subtitle, Runnable run) { panelController.add(label, subtitle, run); }
    void addSectionHeader(String title) { panelController.addSectionHeader(title); }
    void clearListRows() { panelController.clearListRows(); }
    void waitingPage(int title, int total, Runnable back) { panelController.waitingPage(title, total, back); }
    void finishWaitingPage(int title) { panelController.finishWaitingPage(title); }
    void waitingProgress(int value, int total) { panelController.waitingProgress(value, total); }
    void show(int position) { panelController.show(position); }
    void restoreListFocus(int position) { panelController.restoreListFocus(position); }

    void populate(ListView list, java.util.List<String> labels, int position,
                  java.util.function.IntSupplier playing, boolean category) {
        panelController.populate(list, labels, position, playing, category, false);
    }

    void mountSettingsSummary(View details) { panelController.mountSettingsSummary(details); }
    void mountCardPanel(SourceCardPanel cardPanel, Runnable parent) { panelController.mountCardPanel(cardPanel, parent); }
    void mountStagePanel(View stage, Runnable parent, Runnable initialFocus) {
        panelController.mountStagePanel(stage, parent, initialFocus);
    }
    void mountProgrammeDrawer(ProgrammeDrawer drawer, Runnable back) { panelController.mountProgrammeDrawer(drawer, back); }
    void panelGravity(int gravity) { panelController.panelGravity(gravity); }
    void panelRight(int widthPx) { panelController.panelRight(widthPx); }
    void panelWidth(int pixels) { panelController.panelWidth(pixels); }
    void showProgrammePreview(java.util.function.IntFunction<JSONObject> itemAtRow) {
        panelController.showProgrammePreview(itemAtRow);
    }

    // ---- Playback overlays, status HUD, and zapping delegation ----

    void updateHudProgram(PlaybackHudView.ProgramInfo info) { overlays.updateHudProgram(info); }
    void updatePlaybackOverlays() { overlays.updatePlaybackOverlays(); }
    void clearZapCover(boolean animate) { overlays.clearZapCover(animate); }
    static String channelBadgeTitle(String name) { return LivePlaybackOverlayController.channelBadgeTitle(name); }
    String playbackChannelName() { return overlays.playbackChannelName(); }
    void status(int focus) { overlays.status(focus); }
    void discardStatusHud() { overlays.discardStatusHud(); }
    void channelInfoMenu(int focus) { playbackMenus.channelInfoMenu(focus); }
    void setTranslationHeading(int title) { heading.setText(title); }

    void switchToTVEngineForTranslation() {
        playback.switchEngine(selectedId, true);
        live();
    }

    void live() {
        panelController.clearSettingsHierarchyMotion();
        onboarding.dismissWelcomeCard();
        if (menu != null) menu.clearMoveIfActive();
        playbackMenus.playbackStatusSubpage = false;
        playbackMenus.armPlaybackStatusTimeout();
        settingsPresentation = false;
        settingsFromPlayback = false;
        input.resetExitBack();
        panelController.clearPanelForm();
        settingsRail.show(-1);
        panelController.hideProgrammePreview();
        pageGeneration++;
        closeBrowser();
        sourceMenu = false;
        directoryOpen = false;
        panelController.clearNotice();
        browsingSettings = false;
        panel.animate().cancel();
        panel.setAlpha(1f);
        panel.setTranslationX(0f);
        panel.setVisibility(View.GONE);
        if (statusHud != null) statusHud.hide();
        updatePlaybackOverlays();
        refresh.scheduleGuides(Core.Wake.RESUME);
    }

    void select(String id) {
        overlays.select(id);
    }

    void selectFromDirectory(String id) {
        overlays.cancelPendingZap();
        liveSelection = true;
        clearZapCover(false);
        playback.select(id);
        didSelect(id, true);
    }

    void didSelect(String id) {
        didSelect(id, false);
    }

    private void didSelect(String id, boolean keepDirectory) {
        selectedId = id;
        updateKeepScreenOn();
        overlays.onChannelSelected();
        locate(id);
        if (keepDirectory) {
            updatePlaybackOverlays();
        } else {
            overlays.channelEntry.open(channelName(id), canonical == null ? id : canonical, true);
            live();
        }
        invalidatePlaybackGuide();
    }

    void stop() {
        overlays.cancelPendingZap();
        dismissStartup();
        overlays.channelEntry.clear();
        sourceMenu = false;
        boolean hadSelection = selectedId != null;
        liveSelection = false;
        selectedId = null;
        updateKeepScreenOn();
        canonical = null;
        if (hadSelection) playback.stop();
        overlays.mediaMessage(0);
    }

    // ---- Preferences and channel navigation ----

    boolean compact() { return getSharedPreferences("appearance", 0).getBoolean("compact", true); }
    void compact(boolean value) { getSharedPreferences("appearance", 0).edit().putBoolean("compact", value).apply(); }
    String channelMenuColumns() { return getSharedPreferences("appearance", 0).getString("channel_menu_columns", "auto"); }
    boolean showSourceTab() { return getSharedPreferences("appearance", 0).getBoolean("show_source_tab", true); }
    void showSourceTab(boolean value) { getSharedPreferences("appearance", 0).edit().putBoolean("show_source_tab", value).apply(); }
    boolean showHudChannelCard() { return getSharedPreferences("appearance", 0).getBoolean("show_hud_channel_card", true); }
    void showHudChannelCard(boolean value) { getSharedPreferences("appearance", 0).edit().putBoolean("show_hud_channel_card", value).apply(); }
    boolean showHudGuideCard() { return getSharedPreferences("appearance", 0).getBoolean("show_hud_guide_card", true); }
    void showHudGuideCard(boolean value) { getSharedPreferences("appearance", 0).edit().putBoolean("show_hud_guide_card", value).apply(); }
    String minimalMode() { return getSharedPreferences("appearance", 0).getString("minimal_mode", "off"); }

    JSONArray channelPacks() { return rulePacks; }

    String channelName(String id) {
        ChannelDirectory.Location item = catalog.locations.get(id);
        return item == null ? null : item.row.name;
    }

    void schedule(String id, Runnable parent) {
        try { new ChannelSchedule(this, core, id, parent).open(); }
        catch (IllegalStateException e) { message(getString(R.string.can_t_load_guide)); }
    }

    private String watchId;
    private final Runnable watchSample = new Runnable() {
        @Override public void run() {
            if (watchId == null || !watchId.equals(currentWatch())) {
                updateWatchTimer();
                return;
            }
            try { core.request("kind", "recordChannelWatch", "id", watchId); }
            catch (IllegalStateException unavailable) { /* Viewing stats are optional. */ }
            clock.postDelayed(this, 180_000);
        }
    };

    private String currentWatch() {
        return resumed && channelNavigationEnabled && playback != null && playback.watchingLive()
                && !"1".equals(channelMenuColumns()) && getSharedPreferences("appearance", 0).getBoolean("nav_frequent", false)
                ? activeChannel() : null;
    }

    void updateWatchTimer() {
        String next = currentWatch();
        if (java.util.Objects.equals(watchId, next)) return;
        clock.removeCallbacks(watchSample);
        watchId = next;
        if (next != null) clock.postDelayed(watchSample, 180_000);
    }

    void channels() { directory(false, null, false); }

    void moveNavChannel(String mode, String channelId, String targetRegion, String targetProvider, List<String> targetOrder) {
        try {
            JSONObject reply = core.request("kind", "moveNavChannel",
                    "mode", mode,
                    "channel_id", channelId,
                    "target_region", targetRegion,
                    "target_provider", targetProvider,
                    "target_order", new JSONArray(targetOrder));
            if (reply.has("channels")) applySnapshot(reply, new ChannelDirectory(reply));
            directory(false, channelId, false);
        } catch (IllegalStateException e) {
            message(getString(R.string.content_updated_select_again));
        }
    }

    void moveNavProvider(String mode, String sourceRegion, String provider, String targetRegion, List<String> targetOrder) {
        try {
            JSONObject reply = core.request("kind", "moveNavProvider",
                    "mode", mode,
                    "source_region", sourceRegion,
                    "provider", provider,
                    "target_region", targetRegion,
                    "target_order", new JSONArray(targetOrder));
            if (reply.has("channels")) applySnapshot(reply, new ChannelDirectory(reply));
            directory(false, null, true);
        } catch (IllegalStateException e) {
            message(getString(R.string.content_updated_select_again));
        }
    }

    void directory(boolean original, String resume, boolean expanded) {
        if (!original && !channelNavigationEnabled) {
            if (selectedId == null) openEmptyLibrary();
            return;
        }
        settingsPresentation = original;
        if (original) settingsSection = SettingsRail.Section.CHANNELS.ordinal();
        closeBrowser();
        Runnable exit = original ? () -> sourcesController.sourcesMenu(0, 0, "original") : this::live;
        page(getString(original ? R.string.original_sources : R.string.channels), exit);
        list.setVisibility(View.GONE);
        heading.setVisibility(View.GONE);
        ChannelMenu channelMenu = ensureChannelMenu();
        channelMenu.setVisibility(View.VISIBLE);
        browsingSettings = original;
        directoryOpen = true;
        back = channelMenu::back;
        boolean playingRaw = selectedId != null && selectedId.startsWith("raw:");
        boolean needOriginal = original || (playingRaw && !hasClassifiedChannels);
        ChannelDirectory visible = needOriginal && !catalog.modes.containsKey(ChannelDirectory.Mode.RAW)
                ? new ChannelDirectory(core.request("kind", "originalChannelDirectory").optJSONArray("directory"), rows, raw)
                : catalog;
        String playing = selectedId == null || visible.path(selectedId) != null ? selectedId
                : (original ? null : canonical);
        boolean sourceOnly = original
                || (visible.path(playing) == null && !hasClassifiedChannels
                && visible.modes.containsKey(ChannelDirectory.Mode.RAW));
        if (!sourceOnly && !"1".equals(channelMenuColumns())) {
            var prefs = getSharedPreferences("appearance", 0);
            JSONArray frequent = null;
            if (prefs.getBoolean("nav_frequent", false)) {
                try { frequent = core.request("kind", "frequentChannels").optJSONArray("frequent_channels"); }
                catch (IllegalStateException unavailable) { frequent = new JSONArray(); }
            }
            JSONArray favorites = prefs.getBoolean("nav_favorites", false) ? personalMenu.selectedIds() : null;
            if (frequent != null || favorites != null) visible = visible.withPersonal(this, frequent, favorites);
        }
        channelMenu.open(visible, playing, sourceOnly, original, resume == null ? playing : resume, expanded, exit);
        refresh.scheduleGuides(Core.Wake.RESUME);
    }

    private boolean locate(String id) {
        ChannelDirectory.Location item = catalog.locations.get(id);
        if (item == null) return false;
        canonical = item.row.canonicalId;
        return true;
    }

    JSONObject scheduleChannels(String query, int offset) {
        return core.request("kind", "channelPage", "text", query, "offset", offset, "schedule", true).optJSONObject("channel_page");
    }

    String quantity(int resource, int count) {
        return getResources().getQuantityString(resource, count, count);
    }

    String activeChannel() { return selectedId == null ? null : canonical; }

    boolean isPlayingChannel(String id) {
        return id.equals(activeChannel()) && playback != null && playback.playingSource() != 0
                && !playback.transitioning() && overlays.isNoticeClear();
    }

    void hideBrowserResults() {
        if (browser != null) browser.hideResults();
    }

    void closeBrowser() {
        if (browser != null) browser.close();
        browser = null;
    }

    void openLibrarySearch() {
        library.search(this::live, 0);
    }

    void programmes() {
        if (!programmeRulesEnabled) return;
        JSONObject settings = programmeRulesSettings();
        if (!settings.optBoolean("enabled")) return;
        String state = settings.optString("state");
        if ("missing".equals(state) || "error".equals(state)) {
            showProgrammeNotice("missing".equals(state) ? R.string.no_programme_rules : R.string.programme_rules_error,
                    this::live);
            return;
        }
        browse(null, selectedId != null ? this::live : this::channels);
    }

    void showProgrammeNotice(int message, Runnable back) {
        playbackMenus.playbackStatusPage(getString(message), back);
        panelRight(dp(300));
        show(0);
        list.setVisibility(View.GONE);
    }

    JSONObject programmeRulesSettings(Object... options) {
        JSONObject request = fields("kind", "programmeRulesSettings");
        for (int i = 0; i < options.length; i += 2) {
            try { request.put((String) options[i], options[i + 1]); }
            catch (JSONException e) { throw new IllegalArgumentException(e); }
        }
        JSONObject settings = core.send(request).optJSONObject("programme_rules_settings");
        applyProgrammeRulesSettings(settings);
        return settings;
    }

    void applyProgrammeRulesSettings(JSONObject settings) {
        if (settings == null) return;
        long revision = settings.optLong("revision");
        if (revision < programmeRulesRevision) return;
        programmeRulesRevision = revision;
        boolean enabled = settings.optBoolean("enabled");
        boolean wasEnabled = programmeRulesEnabled;
        programmeRulesEnabled = enabled;
        if (wasEnabled != enabled) {
            if (!enabled && programmeRules != null) {
                programmeRules.cancelProgrammeRefreshes();
                closeBrowser();
                if (guides != null) worker.execute(guides::discard);
            }
            invalidatePlaybackGuide();
            refresh.scheduleGuides(Core.Wake.RESUME);
        }
    }

    void browse(String search, Runnable back) {
        settingsPresentation = false;
        closeBrowser();
        browser = new ProgrammeBrowser(this, core, editorial, search, () -> {
            closeBrowser();
            back.run();
        });
        browser.open();
    }

    void guideManagement() {
        closeBrowser();
        settingsPresentation = true;
        settingsSection = SettingsRail.Section.PROGRAMMES.ordinal();
        guideMenu.open();
    }

    void playChoice(long token, String programme, JSONObject choice) {
        liveSelection = false;
        playback.programme(token, programme, choice);
        didSelect(choice.optString("id"));
    }

    private String tvEngineVersion() {
        if (tvEngineLabel != null) return tvEngineLabel;
        try (var reader = new java.io.InputStreamReader(getAssets().open("TVEngineArtifact.json"),
                java.nio.charset.StandardCharsets.UTF_8)) {
            StringBuilder contents = new StringBuilder();
            char[] chunk = new char[1024];
            for (int count; (count = reader.read(chunk)) != -1;) contents.append(chunk, 0, count);
            tvEngineLabel = new JSONObject(contents.toString()).getString("label");
        } catch (java.io.IOException | JSONException ignored) {
            tvEngineLabel = "";
        }
        return tvEngineLabel;
    }

    String appVersionLabel() {
        String engine = tvEngineVersion();
        try {
            android.content.pm.PackageInfo info = getPackageManager().getPackageInfo(getPackageName(), 0);
            long code = android.os.Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
            return "TVL " + info.versionName + " (" + code + ")" + (engine.isEmpty() ? "" : " \u00b7 TVE " + engine);
        } catch (Exception ignored) {
            return engine.isEmpty() ? "TVL" : "TVL \u00b7 TVE " + engine;
        }
    }

    void settings(int focus) { settingsMenu.settings(focus); }

    void leaveSettings() {
        if (settingsFromPlayback) status(PlaybackStatusHud.SETTINGS);
        else live();
    }

    private void openEmptyLibrary() {
        settingsFromPlayback = false;
        if (sources.length() == 0) onboarding.showWelcomeCard();
        else settings(0);
    }

    void settings(SettingsRail.Section section) {
        if (settingsPresentation && !settingsRoot) panelController.animateSettingsHierarchy(false);
        settings(section.ordinal());
    }

    void channelSettings(int focus) { settingsMenu.channelSettings(focus); }
    void programmeSettings(int focus) { settingsMenu.programmeSettings(focus); }
    void generalSettings(int focus) { settingsMenu.generalSettings(focus); }
    void displaySettings(int focus) { settingsMenu.generalSettings(focus); }
    void myChannels(int focus) { personalMenu.selectedChannels(focus); }
    List<ChannelDirectory.Row> selectableChannels() { return rows; }

    String selectionCategory(String id) {
        ChannelDirectory.Location channel = catalog.locations.get(id);
        return channel == null ? null : channel.row.category;
    }

    void manageProgrammes(Runnable parent) {
        new LibraryMenu(this, core, parent).preferences(0);
    }

    String sportsTerms() {
        return getSharedPreferences("appearance", 0).getString("sportsTerms", "");
    }

    void editSportsTerms(Runnable done) {
        new MenuDialogs(this).input(getString(R.string.team_or_event_names), sportsTerms(), value -> {
            getSharedPreferences("appearance", 0).edit().putString("sportsTerms", value.trim()).apply();
            done.run();
        });
    }

    void interfaceLanguageChanged() {
        if (playback == null) return;
        SourceCaptions captions = playback.captions();
        if ("auto".equals(captions.target()) && captions.translation.active()) captions.startTranslation();
        discardStatusHud();
    }

    void rebuildScaledViews() {
        // Views cache their original resources and measured pixels. Replace only
        // the controls, keeping the video surface, captions and playback alive.
        panelController.clearSettingsHierarchyMotion();
        discardStatusHud();
        if (menu != null) {
            menu.releaseDirectory();
            menu = null;
        }
        panelController.removeProgrammePreview();
        overlays.removeOverlaysForRebuild(rootContainer);
        rootContainer.removeView(panel);
        rootContainer.removeView(settingsRail);
        rootContainer.removeView(badge);
        panelController.installMenuViews(rootContainer);
        overlays.installPlaybackOverlays(rootContainer);
        if (playbackSignal != null) playbackSignal.refreshSize();
    }

    void upload(java.util.function.Consumer<String> accept, Runnable exit) {
        LanSubscriptionDialog.showFileUpload(this, core, getString(R.string.lan_import), accept, exit);
    }

    JSONArray guideSubscriptions() {
        JSONArray result = new JSONArray();
        for (int i = 0; i < sources.length(); i++) {
            JSONObject source = sources.optJSONObject(i);
            if (source != null && !source.isNull("kind")) result.put(source);
        }
        return result;
    }

    JSONArray subscriptionGuideAddresses(JSONObject source) { return subscriptions.guideAddresses(source); }
    boolean subscriptionGuideHintsKnown(JSONObject source) { return vault.hasGuideHints(source.optInt("slot")); }
    int playbackGuideSource() { return playback == null ? 0 : playback.playingSource(); }
    boolean canRestore() { return foreground && selectedId == null && !updating && !busy; }
    boolean isForeground() { return foreground; }
    boolean isLiveScreenResumed() { return resumed; }

    // ---- Background refresh, guide sync, and async job delegation ----

    DownloadSession interruptDownloads() { return refresh.interruptDownloads(); }
    void runForegroundDownload(DownloadSession session, Runnable job) { refresh.runForegroundDownload(session, job); }
    String describeDownloadError(Throwable error) { return refresh.describeDownloadError(error); }
    JSONObject cachedPlaybackGuide(String id, long now) { return refresh.cachedPlaybackGuide(id, now); }
    void invalidatePlaybackGuide() { refresh.invalidatePlaybackGuide(); }
    JSONObject channelEntryGuide(String id, long now) { return refresh.channelEntryGuide(id, now); }
    void readPattern(JSONObject request, java.util.function.Consumer<JSONObject> show) { refresh.readPattern(request, show); }
    void readProgramme(JSONObject request, java.util.function.Consumer<JSONObject> show) {
        refresh.readProgramme(request, show, null);
    }
    void readProgramme(JSONObject request, java.util.function.Consumer<JSONObject> show, Runnable failed) {
        refresh.readProgramme(request, show, failed);
    }
    <T> void prepareChannelSelection(java.util.function.Supplier<T> prepare, java.util.function.Consumer<T> ready) {
        refresh.prepareChannelSelection(prepare, ready);
    }
    void importGuide(GuideImport operation, Runnable back) { refresh.importGuide(operation, back); }
    void refreshGuideBatch(java.util.List<Integer> feeds, Runnable back) { refresh.refreshGuideBatch(feeds, back); }
    void recheckSubscriptionGuide(JSONObject source, Runnable back) { refresh.recheckSubscriptionGuide(source, back); }
    void guideCandidates(java.util.function.Consumer<JSONArray> success, Runnable back) {
        refresh.guideCandidates(success, back);
    }
    void guideJob(Callable<String> operation, Runnable back) { refresh.guideJob(operation, back); }
    <T> void guideJob(Callable<T> operation, java.util.function.Consumer<T> success, Runnable back) {
        refresh.guideJob(operation, success, back);
    }
    <T> void job(Callable<T> operation, java.util.function.Consumer<T> success,
                 java.util.function.Consumer<Exception> failed) {
        refresh.job(operation, success, failed, null);
    }
    <T> void job(Callable<T> operation, java.util.function.Consumer<T> success,
                 java.util.function.Consumer<Exception> failed, Runnable onCancel) {
        refresh.job(operation, success, failed, onCancel);
    }
    void syncSourceGuidesInBackground() { refresh.syncSourceGuidesInBackground(); }
    boolean syncPlaybackGuide(String channel, ChannelGuideData data, int slot) {
        return refresh.syncPlaybackGuide(channel, data, slot);
    }
    void runUpdate(int slot, int focus, int success, Callable<JSONObject> operation) {
        refresh.runUpdate(slot, focus, success, operation, null);
    }
    void runUpdate(int slot, int focus, int success, Callable<JSONObject> operation, Runnable back) {
        refresh.runUpdate(slot, focus, success, operation, back);
    }

    // ---- Activity lifecycle and input dispatch ----

    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused) {
            applyImmersiveSystemBars();
            panelController.onWindowFocusGained();
        }
    }

    @Override protected void onStart() {
        super.onStart();
        android.content.IntentFilter times = new android.content.IntentFilter(android.content.Intent.ACTION_TIME_CHANGED);
        times.addAction(android.content.Intent.ACTION_TIMEZONE_CHANGED);
        times.addAction(android.content.Intent.ACTION_SCREEN_OFF);
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            registerReceiver(wallClock, times, android.content.Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(wallClock, times);
        }
        registerNetworkRecovery();
        foreground = true;
        refresh.resetDownloads();
        refresh.reconcileIfNeeded();
        refresh.publishWhenIdle();
        if (restoreMenu && catalog != null) {
            restoreMenu = false;
            if (resumeId == null) {
                if (rows.isEmpty()) openEmptyLibrary();
                else channels();
            }
        }
        updatePlaybackOverlays();
        if (catalog != null) refresh.startRefresh();
    }

    @Override public boolean dispatchTouchEvent(MotionEvent event) {
        input.onTouchEvent(event);
        return super.dispatchTouchEvent(event);
    }

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        return input.dispatchKeyEvent(event) || super.dispatchKeyEvent(event);
    }

    @Override public boolean onKeyDown(int rawKey, KeyEvent event) {
        return input.onKeyDown(rawKey, event) || super.onKeyDown(rawKey, event);
    }

    @SuppressWarnings("deprecation")
    private void applyImmersiveSystemBars() {
        Window window = getWindow();
        if (window == null) return;
        View decor = window.getDecorView();
        if (decor == null) return;
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            try {
                window.setDecorFitsSystemWindows(false);
                WindowInsetsController controller = decor.getWindowInsetsController();
                if (controller != null) {
                    controller.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                    controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                }
            } catch (Throwable ignored) {}
        } else {
            decor.setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_FULLSCREEN);
        }
    }

    private void updateKeepScreenOn() {
        Window window = getWindow();
        if (window == null) return;
        if (resumed && selectedId != null) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        }
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        updateWatchTimer();
        applyImmersiveSystemBars();
        playbackMenus.armPlaybackStatusTimeout();
        if (startup != null) startup.start(startupSound());
        if (playback != null) playback.setResumed(true);
        restorePlayback();
        updateKeepScreenOn();
        invalidatePlaybackGuide();
        if (statusHud != null) statusHud.resumeGuideUpdates();
    }

    @Override protected void onPause() {
        if (playback != null) playback.captions().dismissSnapshotBubbles();
        input.onPause();
        panelController.clearSettingsHierarchyMotion();
        if (menu != null) menu.clearMoveIfActive();
        dismissStartup();
        playbackMenus.cancelPlaybackStatusTimeout();
        clearZapCover(false);
        overlays.releaseZapBitmap();
        if (statusHud != null) statusHud.pauseGuideUpdates();
        resumed = false;
        updateWatchTimer();
        updateKeepScreenOn();
        invalidatePlaybackGuide();
        if (playback != null) playback.setResumed(false);
        super.onPause();
    }

    private void registerNetworkRecovery() {
        if (android.os.Build.VERSION.SDK_INT < 24 || networkCallback != null) return;
        android.net.ConnectivityManager cm = (android.net.ConnectivityManager) getSystemService(CONNECTIVITY_SERVICE);
        if (cm == null) return;
        android.net.ConnectivityManager.NetworkCallback cb = new android.net.ConnectivityManager.NetworkCallback() {
            @Override public void onLost(android.net.Network network) {
                clock.post(() -> {
                    if (networkCallback != this) return;
                    AppLogStore.record("NET", "default-network-lost");
                    networkWasLost = true;
                    networkRecoveryGeneration++;
                });
            }
            @Override public void onAvailable(android.net.Network network) {
                clock.post(() -> {
                    if (networkCallback != this) return;
                    AppLogStore.record("NET", "default-network-available afterLoss=" + networkWasLost);
                    boolean shouldRetry = networkWasLost;
                    networkWasLost = false;
                    String channel = selectedId;
                    if (!shouldRetry || !liveSelection || channel == null) return;
                    int generation = networkRecoveryGeneration;
                    clock.postDelayed(() -> {
                        if (networkCallback != this || generation != networkRecoveryGeneration
                                || !resumed || !foreground || !liveSelection || !channel.equals(selectedId)
                                || playback == null || playback.playingSource() != 0 || playback.transitioning()) return;
                        AppLogStore.record("NET", "network_recovered channel="
                                + tve.engine.core.TVEPlaybackDiagnostics.fingerprint(channel));
                        playback.captions().prepareForReconnect();
                        try { playback.select(channel); }
                        catch (IllegalStateException ignored) {}
                    }, 600);
                });
            }
        };
        try {
            cm.registerDefaultNetworkCallback(cb);
            networkCallback = cb;
        } catch (RuntimeException ignored) {}
    }

    private void unregisterNetworkRecovery() {
        if (android.os.Build.VERSION.SDK_INT < 24 || networkCallback == null) return;
        android.net.ConnectivityManager cm = (android.net.ConnectivityManager) getSystemService(CONNECTIVITY_SERVICE);
        if (cm != null) {
            try { cm.unregisterNetworkCallback(networkCallback); } catch (RuntimeException ignored) {}
        }
        networkCallback = null;
        networkWasLost = false;
        networkRecoveryGeneration++;
    }

    @Override protected void onStop() {
        AppLogStore.flushAsync();
        settingsMenu.onStop();
        playbackMenus.dismissTranslationDialog();
        if (panelForm instanceof CaptionDiagnostics diagnostics) diagnostics.suspend();
        clearZapCover(false);
        LanSubscriptionDialog.dismissActive();
        SourceTransferDialog.dismissActive();
        if (playback != null) playback.captions().suspendForBackground();
        input.onStop();
        pageGeneration++;
        unregisterNetworkRecovery();
        unregisterReceiver(wallClock);
        foreground = false;
        overlays.updateSignal();
        if (programmeRules != null) programmeRules.cancelProgrammeRefreshes();
        restoreMenu |= selectedId != null || busy || browser != null;
        refresh.onStop();
        busy = updating = false;
        closeBrowser();
        if (panelForm instanceof ProgrammeDrawer) panelController.clearPanelForm();
        panelController.hideProgrammePreview();
        if (selectedId != null) {
            ChannelDirectory.Location channel = catalog == null ? null : catalog.locations.get(selectedId);
            boolean eligible = channel != null ? !channel.row.adult
                    : catalog == null && selectedId.equals(earlyResumeId);
            resumeId = liveSelection && eligible ? selectedId : null;
            resumeName = resumeId != null && catalog == null ? earlyResumeName : null;
            stop();
        }
        panelController.badge("");
        if (guides != null) worker.execute(guides::discard);
        foregroundSession++;
        pendingKey = 0;
        updatePlaybackOverlays();
        if (backups != null) backups.suspend();
        panelController.cancelNoticeCallbacks();
        super.onStop();
    }

    @Override public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        AppLogStore.flushAsync();
        refresh.dropPendingSnapshotOnTrim();
        if (level >= TRIM_MEMORY_UI_HIDDEN || (lowMemoryDevice && level >= TRIM_MEMORY_RUNNING_MODERATE)) {
            if (!directoryOpen && menu != null) {
                menu.releaseDirectory();
                if (lowMemoryDevice && !channelNavigationEnabled) {
                    panel.removeView(menu);
                    menu = null;
                }
            }
            panelController.trimProgrammePreview();
        }
        if (guides != null && !worker.isShutdown()) worker.execute(guides::discard);
        if (core != null) programmeJob(() -> {
            try { core.request("kind", "trimMemory"); }
            catch (IllegalStateException ignored) { /* Disposal won the race. */ }
        });
    }

    @Override public void onConfigurationChanged(android.content.res.Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (language != null && language.refreshDisplayMetrics() && rootContainer != null) {
            rebuildScaledViews();
            panel.setVisibility(View.GONE);
            settingsRail.setVisibility(View.GONE);
            updatePlaybackOverlays();
        }
        if (MenuMaterial.MODE_SYSTEM.equals(MenuMaterial.mode(this))) {
            settingsMenu.applyAppearanceTheme();
        }
    }

    @Override protected void onDestroy() {
        clock.removeCallbacksAndMessages(null);
        panelController.clearSettingsHierarchyMotion();
        DiagnosticLogDialog.dismissActive();
        clearZapCover(false);
        overlays.releaseZapBitmap();
        if (statusHud != null) statusHud.pauseGuideUpdates();
        settingsMenu.cancelSpeechDownload();
        LanSubscriptionDialog.dismissActive();
        SourceTransferDialog.dismissActive();
        refresh.cancelDownloads();
        if (core != null) core.closeAsync();
        programmeWorker.shutdownNow();
        worker.shutdown();
        super.onDestroy();
    }
}
