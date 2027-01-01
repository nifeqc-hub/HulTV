package local.beck.iptv;

import android.animation.ValueAnimator;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Region;
import android.graphics.Typeface;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.text.SpannableString;
import android.text.TextUtils;
import android.text.style.ForegroundColorSpan;
import android.text.style.RelativeSizeSpan;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewPropertyAnimator;
import android.view.animation.DecelerateInterpolator;
import android.view.animation.PathInterpolator;
import android.widget.AbsListView;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ListAdapter;
import android.widget.ListView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.function.IntConsumer;
import java.util.function.IntFunction;
import java.util.function.IntSupplier;
import org.json.JSONObject;

/**
 * Owns menu panel layout, structured settings/catalogue list rendering, focus restoration,
 * hierarchy transitions, badge notifications, and programme preview positioning for {@link LiveActivity}.
 */
final class LivePanelController {
    private static final long SETTINGS_HIERARCHY_DURATION_MS = 300;

    private record CatalogueRow(String detail, boolean directory, LiveActivity.CatalogueMark mark, Runnable rightAction) {}

    private final LiveActivity host;
    private final Runnable clearNotice = () -> badge("");
    private final HashMap<Integer, String> rowSubtitles = new HashMap<>();
    private final HashSet<Integer> sectionHeaderRows = new HashSet<>();
    private final Map<Integer, CatalogueRow> catalogueRows = new HashMap<>();

    private boolean badgeVisible;
    private boolean settingsHierarchyAnimating;
    private boolean listLeftBack;
    private Runnable pendingListFocus;
    private ProgrammePreview programmePreview;
    private FrameLayout listContainer;
    private View headerFadeScrim;

    LivePanelController(LiveActivity host) {
        this.host = host;
    }

    void installMenuViews(FrameLayout root) {
        int edge = TvScreenInsets.edge(root);
        host.badge = host.title(18);
        FrameLayout.LayoutParams corner = new FrameLayout.LayoutParams(-2, -2, Gravity.END | Gravity.BOTTOM);
        corner.setMargins(edge, edge, edge, edge);
        host.badge.setBackground(MenuMaterial.panel(host.badge, 14));
        root.addView(host.badge, corner);

        host.panel = new LinearLayout(host) {
            @Override public boolean gatherTransparentRegion(Region region) {
                boolean result = super.gatherTransparentRegion(region);
                if (region != null && (getTranslationX() != 0f || getTranslationY() != 0f)) {
                    int[] loc = new int[2];
                    getLocationInWindow(loc);
                    int l = Math.round(loc[0] - getTranslationX());
                    int t = Math.round(loc[1] - getTranslationY());
                    region.op(l, t, l + getWidth(), t + getHeight(), Region.Op.DIFFERENCE);
                }
                return result;
            }
        };
        host.panel.setOrientation(LinearLayout.VERTICAL);
        restorePanelPadding();

        host.heading = host.title(20);
        host.heading.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        host.heading.setIncludeFontPadding(false);
        host.heading.setPaddingRelative(host.dp(10), host.dp(6), host.dp(10), host.dp(14));
        host.heading.setSingleLine(true);
        host.heading.setMaxLines(1);
        host.heading.setEllipsize(TextUtils.TruncateAt.END);
        host.panel.addView(host.heading);

        host.settingsHeader = new LinearLayout(host);
        host.settingsHeader.setOrientation(LinearLayout.HORIZONTAL);
        host.settingsHeader.setGravity(Gravity.CENTER_VERTICAL);
        host.settingsHeader.setPaddingRelative(host.dp(8), host.dp(6), host.dp(8), host.dp(16));
        ImageView settingsBrandIcon = new ImageView(host);
        settingsBrandIcon.setImageResource(R.drawable.ic_settings_tv);
        settingsBrandIcon.setScaleType(ImageView.ScaleType.FIT_CENTER);
        settingsBrandIcon.setColorFilter(MenuMaterial.primaryInk(host));
        LinearLayout.LayoutParams brandIconLp = new LinearLayout.LayoutParams(host.dp(24), host.dp(24));
        brandIconLp.setMarginEnd(host.dp(11));
        host.settingsHeader.addView(settingsBrandIcon, brandIconLp);

        LinearLayout settingsBrandText = new LinearLayout(host);
        settingsBrandText.setOrientation(LinearLayout.VERTICAL);
        host.settingsHeaderTitle = host.title(21);
        host.settingsHeaderTitle.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        host.settingsHeaderTitle.setTextColor(MenuMaterial.primaryInk(host));
        host.settingsHeaderTitle.setIncludeFontPadding(false);
        host.settingsHeaderTitle.setPadding(0, 0, 0, 0);
        settingsBrandText.addView(host.settingsHeaderTitle, new LinearLayout.LayoutParams(-2, -2));

        TextView settingsSubtitle = new TextView(host);
        settingsSubtitle.setText(host.getApplicationInfo().loadLabel(host.getPackageManager()));
        settingsSubtitle.setTextSize(12.5f);
        settingsSubtitle.setTextColor(MenuMaterial.secondaryInk(host));
        settingsSubtitle.setIncludeFontPadding(false);
        LinearLayout.LayoutParams subtitleLp = new LinearLayout.LayoutParams(-2, -2);
        subtitleLp.topMargin = host.dp(2);
        settingsBrandText.addView(settingsSubtitle, subtitleLp);

        host.settingsHeader.addView(settingsBrandText, new LinearLayout.LayoutParams(-2, -2));
        host.settingsHeader.setVisibility(View.GONE);
        host.panel.addView(host.settingsHeader);

        host.list = new ListView(host) {
            @Override public void setVisibility(int visibility) {
                super.setVisibility(visibility);
                if (listContainer != null) listContainer.setVisibility(visibility);
            }
        };
        host.list.setDivider(null);
        host.list.setCacheColorHint(Color.TRANSPARENT);
        host.list.setVerticalScrollBarEnabled(false);
        host.list.setVerticalFadingEdgeEnabled(true);
        host.list.setFadingEdgeLength(host.dp(32));
        host.list.setClipToPadding(false);

        host.list.setOnItemClickListener((parent, view, index, id) -> {
            if (!host.list.getAdapter().isEnabled(index)) return;
            if (host.settingsRoot) host.settingsSection = index;
            try { host.actions.get(index).run(); }
            catch (IllegalStateException e) { message(host.getString(R.string.content_updated_select_again)); }
        });
        listContainer = new FrameLayout(host);
        listContainer.addView(host.list, new FrameLayout.LayoutParams(-1, -1));
        headerFadeScrim = new View(host);
        headerFadeScrim.setFocusable(false);
        headerFadeScrim.setClickable(false);
        headerFadeScrim.setVisibility(View.GONE);
        listContainer.addView(headerFadeScrim, new FrameLayout.LayoutParams(-1, host.dp(28), Gravity.TOP));
        host.panel.addView(listContainer, new LinearLayout.LayoutParams(-1, 0, 1));
        refreshHeaderChrome();

        FrameLayout.LayoutParams panelLayout = new FrameLayout.LayoutParams(host.dp(220), -1, Gravity.START);
        panelLayout.setMargins(edge, edge, edge, edge);
        root.addView(host.panel, panelLayout);
        host.panel.setBackground(MenuMaterial.panel(host.panel, 18));
        host.panel.setClipToOutline(true);

        host.settingsRail = new SettingsRail(host);
        FrameLayout.LayoutParams railLayout = new FrameLayout.LayoutParams(
                host.dp(SettingsRail.WIDTH), -1, Gravity.START | Gravity.TOP);
        railLayout.setMargins(edge, edge, edge, edge);
        root.addView(host.settingsRail, railLayout);

        host.list.setSelector(MenuMaterial.selection(host.list, host.list.hasFocus()));
        host.list.setOnFocusChangeListener((v, focused) -> host.list.setSelector(MenuMaterial.selection(host.list, focused)));
        host.list.setDrawSelectorOnTop(false);
        host.list.setDivider(new ColorDrawable(Color.TRANSPARENT));
        host.list.setDividerHeight(host.dp(4));
    }

    void message(String text) {
        badge(text);
        host.clock.postDelayed(clearNotice, 5000);
    }

    void showTransientBadge(String text, long durationMs) {
        badge(text);
        host.clock.postDelayed(clearNotice, durationMs);
    }

    void clearNotice() {
        clearNotice.run();
    }

    void cancelNoticeCallbacks() {
        host.clock.removeCallbacks(clearNotice);
    }

    void badge(String text) {
        host.clock.removeCallbacks(clearNotice);
        boolean show = text != null && !text.isEmpty();
        host.badge.animate().cancel();
        if (show) {
            updateEdge(host.badge, TvScreenInsets.edge(host.rootContainer));
            boolean wasVisible = badgeVisible;
            badgeVisible = true;
            host.badge.setText(text);
            host.badge.setVisibility(View.VISIBLE);
            if (!wasVisible && ValueAnimator.areAnimatorsEnabled()) {
                host.badge.setAlpha(0f);
                host.badge.setTranslationY(host.dp(6));
                host.badge.animate().alpha(1f).translationY(0f).setDuration(160)
                        .setInterpolator(new DecelerateInterpolator())
                        .withEndAction(() -> {
                            if (host.rootContainer != null) host.rootContainer.requestTransparentRegion(host.badge);
                        }).start();
            } else {
                host.badge.setAlpha(1f);
                host.badge.setTranslationY(0f);
                if (host.rootContainer != null) host.rootContainer.requestTransparentRegion(host.badge);
            }
        } else {
            boolean wasVisible = badgeVisible;
            badgeVisible = false;
            if (wasVisible && host.badge.getVisibility() == View.VISIBLE
                    && ValueAnimator.areAnimatorsEnabled()) {
                host.badge.animate().alpha(0f).translationY(host.dp(6)).setDuration(160)
                        .setInterpolator(new DecelerateInterpolator())
                        .withEndAction(() -> {
                            if (!badgeVisible) {
                                host.badge.setVisibility(View.GONE);
                                host.badge.setAlpha(1f);
                                host.badge.setTranslationY(0f);
                            }
                        }).start();
            } else {
                host.badge.setAlpha(1f);
                host.badge.setTranslationY(0f);
                host.badge.setVisibility(View.GONE);
            }
        }
    }

    void page(String name, Runnable parent) {
        if (host.settingsRoot && host.settingsPresentation && host.settingsSection >= 0) {
            animateSettingsHierarchy(true);
        } else if (!host.settingsPresentation) {
            clearSettingsHierarchyMotion();
        }
        host.playbackMenus.playbackStatusSubpage = false;
        host.playbackMenus.armPlaybackStatusTimeout();
        host.onboarding.dismissWelcomeCard();
        host.onboarding.hideOnboardingHint();
        host.dismissStartup();
        host.pageGeneration++;
        host.hideBrowserResults();
        host.sourcesController.cancelUpload();
        host.refresh.pauseGuides();
        host.sourceMenu = false;
        clearNotice.run();
        host.directoryOpen = false;
        if (host.statusHud != null) host.statusHud.hide();
        if (host.menu != null) host.menu.setVisibility(View.GONE);
        host.waiting = false;
        host.settingsRoot = false;
        clearPanelForm();
        host.settingsRail.show(host.settingsPresentation ? host.settingsSection : -1);
        hideProgrammePreview();
        host.list.setOnItemSelectedListener(null);
        host.heading.setVisibility(View.VISIBLE);
        host.settingsHeader.setVisibility(View.GONE);
        host.list.setVisibility(View.VISIBLE);
        refreshHeaderChrome();
        panelGravity(Gravity.START);
        if (host.settingsPresentation) {
            panelWidth(host.settingsSection >= 0
                    ? host.viewportPanel(.54f, 440, 560)
                    : host.viewportPanel(.22f, 216, 232));
        } else {
            panelWidth(host.dp(236));
        }
        host.heading.setText(name);
        host.labels.clear();
        host.actions.clear();
        catalogueRows.clear();
        rowSubtitles.clear();
        host.rowPreviews.clear();
        sectionHeaderRows.clear();
        host.back = parent;
        host.browsingSettings = true;
        host.refresh.schedulePreparation();
        boolean wasVisible = host.panel.isShown();
        host.panel.setVisibility(View.VISIBLE);
        if (!settingsHierarchyAnimating) {
            host.panel.animate().cancel();
            if (!wasVisible && ValueAnimator.areAnimatorsEnabled()) {
                host.panel.setAlpha(0f);
                host.panel.setTranslationX(host.dp(-28));
                menuAnimator(host.panel).alpha(1f).translationX(0f).setDuration(260)
                        .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f))
                        .withEndAction(() -> {
                            if (host.rootContainer != null) host.rootContainer.requestTransparentRegion(host.panel);
                        }).start();
            } else {
                host.panel.setAlpha(1f);
                host.panel.setTranslationX(0f);
                if (host.rootContainer != null) host.rootContainer.requestTransparentRegion(host.panel);
            }
        }
        animateSettingsContent(host.list, wasVisible);
        host.updatePlaybackOverlays();
    }

    private static ViewPropertyAnimator menuAnimator(View view) {
        // Software drawing can rescale a cached layer from the UI density back
        // to the display density. Animate the actual views on that path.
        ViewPropertyAnimator animator = view.animate();
        return view.isHardwareAccelerated() ? animator.withLayer() : animator;
    }

    private void animateSettingsContent(View view, boolean wasVisible) {
        view.animate().cancel();
        if (host.settingsPresentation && !settingsHierarchyAnimating
                && ValueAnimator.areAnimatorsEnabled()) {
            view.setAlpha(0f);
            view.setTranslationX(host.dp(host.navigatingBack ? -24 : 24));
            menuAnimator(view).alpha(1f).translationX(0).setDuration(260)
                    .setInterpolator(new PathInterpolator(0.22f, 1f, 0.36f, 1f)).start();
        } else {
            view.setAlpha(1f);
            view.setTranslationX(0);
        }
    }

    void animateSettingsHierarchy(boolean entering) {
        clearSettingsHierarchyMotion();
        if (!ValueAnimator.areAnimatorsEnabled() || !host.panel.isShown()) return;
        settingsHierarchyAnimating = true;
        boolean rightToLeft = host.panel.getLayoutDirection() == View.LAYOUT_DIRECTION_RTL;
        float dir = rightToLeft ? -1f : 1f;
        float slide = host.dp(48) * dir;
        PathInterpolator easing = new PathInterpolator(0.22f, 1f, 0.36f, 1f);
        host.panel.setAlpha(0f);
        host.panel.setTranslationX(entering ? slide : -slide);
        host.panel.setScaleX(0.985f);
        host.panel.setScaleY(0.985f);
        if (entering) {
            host.settingsRail.animate().cancel();
            host.settingsRail.setAlpha(0f);
            host.settingsRail.setTranslationX(host.dp(-16) * dir);
            menuAnimator(host.settingsRail).alpha(1f).translationX(0f)
                    .setDuration(SETTINGS_HIERARCHY_DURATION_MS).setInterpolator(easing).start();
        }
        menuAnimator(host.panel).alpha(1f).translationX(0f).scaleX(1f).scaleY(1f)
                .setDuration(SETTINGS_HIERARCHY_DURATION_MS).setInterpolator(easing)
                .withEndAction(() -> {
                    settingsHierarchyAnimating = false;
                    if (host.rootContainer != null) host.rootContainer.requestTransparentRegion(host.panel);
                }).start();
    }

    void clearSettingsHierarchyMotion() {
        if (!settingsHierarchyAnimating) return;
        settingsHierarchyAnimating = false;
        host.panel.animate().cancel();
        host.panel.setAlpha(1f);
        host.panel.setTranslationX(0f);
        host.panel.setScaleX(1f);
        host.panel.setScaleY(1f);
        if (host.rootContainer != null) host.rootContainer.requestTransparentRegion(host.panel);
        host.settingsRail.animate().cancel();
        host.settingsRail.setAlpha(1f);
        host.settingsRail.setTranslationX(0f);
    }

    void enableListLeftBack() {
        listLeftBack = true;
    }

    boolean handleListDirectionKey(int key) {
        if (host.directoryOpen || !host.list.isShown() || !host.list.hasFocus()) return false;
        if (key == KeyEvent.KEYCODE_DPAD_RIGHT) {
            CatalogueRow row = catalogueRows.get(host.list.getSelectedItemPosition());
            if (row != null && row.rightAction != null) {
                row.rightAction.run();
                return true;
            }
        } else if (key == KeyEvent.KEYCODE_DPAD_LEFT && listLeftBack && host.back != null) {
            host.back.run();
            return true;
        }
        return false;
    }

    void addCatalogueDirectory(String label, String count, LiveActivity.CatalogueMark mark,
                               Runnable selectAction, Runnable rightAction) {
        catalogueRows.put(host.itemCount(), new CatalogueRow(count, true, mark, rightAction));
        add(label, selectAction);
    }

    void addCatalogueChoice(String label, LiveActivity.CatalogueMark mark, Runnable action) {
        catalogueRows.put(host.itemCount(), new CatalogueRow("", false, mark, null));
        add(label, action);
    }

    void add(String label, Runnable run) {
        host.labels.add(label);
        host.actions.add(run);
    }

    void add(String label, String subtitle, Runnable run) {
        if (subtitle != null && !subtitle.isEmpty()) rowSubtitles.put(host.labels.size(), subtitle);
        host.labels.add(label);
        host.actions.add(run);
    }

    void addSectionHeader(String title) {
        sectionHeaderRows.add(host.labels.size());
        host.labels.add(title);
        host.actions.add(null);
    }

    void clearListRows() {
        host.labels.clear();
        host.actions.clear();
        catalogueRows.clear();
        rowSubtitles.clear();
        host.rowPreviews.clear();
        sectionHeaderRows.clear();
        listLeftBack = false;
    }

    void waitingPage(int title, int total, Runnable back) {
        page(host.getString(title), back);
        host.waiting = true;
        host.list.setVisibility(View.GONE);
        if (total > 0) waitingProgress(0, total);
    }

    void finishWaitingPage(int title) {
        if (!host.waiting) return;
        host.waiting = false;
        host.heading.setText(title);
    }

    void waitingProgress(int value, int total) {
        if (host.waiting && total > 0) host.heading.setText(host.getString(R.string.wait_batch_progress, value, total));
    }

    void show(int position) {
        show(position, false);
    }

    void show(int position, boolean firstRowOnly) {
        int selected = Math.max(0, Math.min(position, Math.max(0, host.labels.size() - 1)));
        if (!firstRowOnly && sectionHeaderRows.contains(selected)) {
            for (int i = selected + 1; i < host.labels.size(); i++) {
                if (!sectionHeaderRows.contains(i)) { selected = i; break; }
            }
        }
        host.visibleLabels = new ArrayList<>(host.labels);
        populate(host.list, host.visibleLabels, selected, () -> -1, false, firstRowOnly);
        restoreListFocus(selected);
    }

    void restoreListFocus(int position) {
        long page = host.pageGeneration;
        ListAdapter adapter = host.list.getAdapter();
        pendingListFocus = () -> {
            if (page != host.pageGeneration || adapter != host.list.getAdapter() || !host.list.isShown()
                    || position < 0 || position >= host.list.getCount()) return;
            if (host.list.getSelectedItemPosition() != position)
                host.list.setSelectionFromTop(position, host.rowHeight() * Math.min(position, 2));
            host.list.requestFocus();
        };
        host.list.post(this::applyListFocus);
    }

    private void applyListFocus() {
        if (!host.hasWindowFocus() || pendingListFocus == null) return;
        if (host.list.isShown() && host.list.isLayoutRequested()) {
            host.list.postOnAnimation(this::applyListFocus);
            return;
        }
        Runnable restore = pendingListFocus;
        pendingListFocus = null;
        restore.run();
    }

    void onWindowFocusGained() {
        if (pendingListFocus != null) host.list.post(this::applyListFocus);
    }

    void handlePendingFocusOnKey(int key) {
        if (key == KeyEvent.KEYCODE_BACK || host.list.hasFocus()) {
            pendingListFocus = null;
        } else if (pendingListFocus != null && host.list.isShown()) {
            Runnable restore = pendingListFocus;
            pendingListFocus = null;
            restore.run();
        }
    }

    void populate(ListView list, List<String> labels, int position, IntSupplier playing,
                  boolean category, boolean firstRowOnly) {
        if (list != host.list) {
            list.setSelector(MenuMaterial.selection(list, list.hasFocus(), 10));
            list.setOnFocusChangeListener((v, focused) -> list.setSelector(MenuMaterial.selection(list, focused, 10)));
        }
        final boolean isMainList = list == host.list;
        final boolean isStructuredSettings = isMainList && host.settingsPresentation;
        final ColorStateList primaryColors = MenuMaterial.rowPrimaryColor(list);
        final ColorStateList secondaryColors = MenuMaterial.rowSecondaryColor(list);
        final HashMap<Integer, Integer> previews = isStructuredSettings && !host.rowPreviews.isEmpty()
                ? new HashMap<>(host.rowPreviews) : null;
        final HashMap<Integer, String> subtitlesSnapshot = isStructuredSettings
                ? new HashMap<>(rowSubtitles) : null;
        final HashSet<Integer> headersSnapshot = isStructuredSettings
                ? new HashSet<>(sectionHeaderRows) : null;
        final HashSet<Integer> disabled = new HashSet<>();
        if (isStructuredSettings) {
            for (int i = 0; i < host.actions.size(); i++) {
                if (host.actions.get(i) == null) disabled.add(i);
            }
        }
        list.setAdapter(new ArrayAdapter<String>(host, android.R.layout.simple_list_item_1, labels) {
            @Override public int getViewTypeCount() { return isStructuredSettings ? 2 : 1; }
            @Override public int getItemViewType(int position) {
                return (isStructuredSettings && headersSnapshot != null && headersSnapshot.contains(position)) ? 1 : 0;
            }
            @Override public boolean areAllItemsEnabled() {
                return disabled.isEmpty() && !firstRowOnly && (headersSnapshot == null || headersSnapshot.isEmpty());
            }
            @Override public boolean isEnabled(int position) {
                if (disabled.contains(position)) return false;
                return !firstRowOnly || position == 0;
            }

            @Override public View getView(int i, View reusable, ViewGroup parent) {
                if (isStructuredSettings) {
                    if (headersSnapshot != null && headersSnapshot.contains(i)) {
                        TextView header = reusable instanceof TextView ? (TextView) reusable : new TextView(host);
                        header.setText(getItem(i));
                        header.setTextSize(13f);
                        header.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
                        header.setTextColor(MenuMaterial.secondaryInk(host));
                        header.setIncludeFontPadding(false);
                        header.setSingleLine(true);
                        header.setMaxLines(1);
                        header.setEllipsize(TextUtils.TruncateAt.END);
                        header.setPaddingRelative(host.dp(14), host.dp(i == 0 ? 4 : 14), host.dp(14), host.dp(4));
                        header.setLayoutParams(new AbsListView.LayoutParams(-1, -2));
                        header.setFocusable(false);
                        header.setClickable(false);
                        return header;
                    }
                    LinearLayout rowView;
                    TextView primaryView;
                    TextView subtitleView;
                    TextView detailView;
                    if (reusable instanceof LinearLayout && ((LinearLayout) reusable).getChildCount() == 2
                            && ((LinearLayout) reusable).getChildAt(0) instanceof LinearLayout) {
                        rowView = (LinearLayout) reusable;
                        LinearLayout leftBox = (LinearLayout) rowView.getChildAt(0);
                        primaryView = (TextView) leftBox.getChildAt(0);
                        subtitleView = (TextView) leftBox.getChildAt(1);
                        detailView = (TextView) rowView.getChildAt(1);
                    } else {
                        rowView = new LinearLayout(host);
                        rowView.setOrientation(LinearLayout.HORIZONTAL);
                        rowView.setGravity(Gravity.CENTER_VERTICAL);
                        rowView.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
                        rowView.setLayoutParams(new AbsListView.LayoutParams(-1, -2));
                        rowView.setPaddingRelative(host.dp(14), host.dp(10), host.dp(14), host.dp(10));
                        rowView.setMinimumHeight(host.dp(44));

                        LinearLayout leftBox = new LinearLayout(host);
                        leftBox.setOrientation(LinearLayout.VERTICAL);
                        leftBox.setDuplicateParentStateEnabled(true);

                        primaryView = new TextView(host);
                        primaryView.setTextColor(primaryColors);
                        primaryView.setTextSize(15.5f);
                        primaryView.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
                        primaryView.setIncludeFontPadding(false);
                        primaryView.setSingleLine(true);
                        primaryView.setMaxLines(1);
                        primaryView.setEllipsize(TextUtils.TruncateAt.END);
                        primaryView.setDuplicateParentStateEnabled(true);
                        leftBox.addView(primaryView, new LinearLayout.LayoutParams(-1, -2));

                        subtitleView = new TextView(host);
                        subtitleView.setTextColor(secondaryColors);
                        subtitleView.setTextSize(12.5f);
                        subtitleView.setIncludeFontPadding(false);
                        subtitleView.setSingleLine(true);
                        subtitleView.setMaxLines(1);
                        subtitleView.setEllipsize(TextUtils.TruncateAt.END);
                        subtitleView.setDuplicateParentStateEnabled(true);
                        LinearLayout.LayoutParams subLp = new LinearLayout.LayoutParams(-1, -2);
                        subLp.topMargin = host.dp(3);
                        leftBox.addView(subtitleView, subLp);

                        LinearLayout.LayoutParams leftLp = new LinearLayout.LayoutParams(0, -2, 1f);
                        rowView.addView(leftBox, leftLp);

                        detailView = new TextView(host);
                        detailView.setTextColor(secondaryColors);
                        detailView.setTextSize(14f);
                        detailView.setIncludeFontPadding(false);
                        detailView.setSingleLine(true);
                        detailView.setMaxLines(1);
                        detailView.setMaxWidth(host.dp(200));
                        detailView.setEllipsize(TextUtils.TruncateAt.END);
                        detailView.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
                        detailView.setDuplicateParentStateEnabled(true);
                        LinearLayout.LayoutParams rightLp = new LinearLayout.LayoutParams(-2, -2);
                        rightLp.setMarginStart(host.dp(12));
                        rowView.addView(detailView, rightLp);
                    }
                    rowView.setEnabled(isEnabled(i));
                    rowView.setAlpha(isEnabled(i) ? 1f : 0.45f);
                    rowView.setBackground(null);
                    String value = getItem(i);
                    String leftText = value;
                    String rightText = "";
                    CatalogueRow catalogueRow = catalogueRows.get(i);
                    detailView.setTextColor(secondaryColors);
                    rowView.setContentDescription(null);
                    int dotSplit = value.indexOf("  \u00b7  ");
                    if (catalogueRow != null) {
                        LiveActivity.CatalogueMark mark = catalogueRow.mark;
                        if (mark == LiveActivity.CatalogueMark.ALL || mark == LiveActivity.CatalogueMark.PARTIAL) {
                            GradientDrawable tint = new GradientDrawable();
                            tint.setColor(mark == LiveActivity.CatalogueMark.ALL ? 0x2628C88C : 0x26F5A623);
                            tint.setCornerRadius(host.dp(12));
                            rowView.setBackground(tint);
                        }
                        int stateColor = mark == LiveActivity.CatalogueMark.ALL ? (MenuMaterial.isLight(host) ? 0xFF248A3D : 0xFF30D158)
                                : mark == LiveActivity.CatalogueMark.PARTIAL ? (MenuMaterial.isLight(host) ? 0xFFC96A00 : 0xFFFF9F0A)
                                : MenuMaterial.secondaryInk(host);
                        if (catalogueRow.directory) {
                            String prefix = catalogueRow.detail.isEmpty() ? "" : catalogueRow.detail + "  ";
                            rightText = prefix + (mark == null ? "" : mark.icon + "  ") + "\u203a";
                            detailView.setTextColor(mark == null ? secondaryColors : ColorStateList.valueOf(stateColor));
                        } else {
                            rightText = mark == LiveActivity.CatalogueMark.NONE ? "\u25cb" : mark.icon;
                            detailView.setTextColor(mark == LiveActivity.CatalogueMark.NONE ? secondaryColors : ColorStateList.valueOf(stateColor));
                        }
                        if (mark != null) rowView.setContentDescription(value + ", " + host.getString(
                                catalogueRow.directory ? mark.label : mark == LiveActivity.CatalogueMark.ALL
                                        ? R.string.catalogue_selected : mark.label));
                    } else if (dotSplit > 0) {
                        leftText = value.substring(0, dotSplit);
                        rightText = value.substring(dotSplit + 5).replace("  \u00b7  ", " \u00b7 ");
                    } else {
                        int nlSplit = value.indexOf('\n');
                        if (nlSplit > 0) {
                            leftText = value.substring(0, nlSplit);
                            rightText = value.substring(nlSplit + 1).replace('\n', ' ');
                        }
                    }
                    if (host.settingsRoot) {
                        primaryView.setCompoundDrawablesRelative(SettingsRail.rowIcon(host, i), null, null, null);
                        primaryView.setCompoundDrawablePadding(host.dp(10));
                        rightText = rightText.isEmpty() ? "\u203a" : rightText + "  \u203a";
                    } else {
                        primaryView.setCompoundDrawablesRelative(null, null, null, null);
                    }
                    primaryView.setText(leftText);
                    String subtitle = subtitlesSnapshot != null ? subtitlesSnapshot.get(i) : null;
                    if (subtitle != null && !subtitle.isEmpty()) {
                        subtitleView.setText(subtitle);
                        subtitleView.setVisibility(View.VISIBLE);
                    } else {
                        subtitleView.setText("");
                        subtitleView.setVisibility(View.GONE);
                    }
                    detailView.setText(rightText);
                    Integer preview = previews == null ? null : previews.get(i);
                    Drawable icon = preview == null ? null : host.getDrawable(preview).mutate();
                    if (icon != null) {
                        icon.setBounds(0, 0, host.dp(68), host.dp(32));
                        icon.setTintList(primaryColors);
                        detailView.setCompoundDrawablePadding(host.dp(8));
                    }
                    detailView.setCompoundDrawablesRelative(icon, null, null, null);
                    detailView.setVisibility(rightText.isEmpty() && icon == null ? View.GONE : View.VISIBLE);
                    return rowView;
                }
                TextView row = reusable instanceof TextView ? (TextView) reusable : null;
                if (row == null) {
                    int rowHeight = isMainList ? host.rowHeight() : host.directoryRowHeight();
                    row = isMainList
                            ? (TextView) host.getLayoutInflater().inflate(android.R.layout.simple_list_item_1, parent, false)
                            : new TextView(host);
                    row.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
                    row.setTextColor(primaryColors);
                    row.setTextSize(isMainList ? LiveActivity.ROW_SP : LiveActivity.DIRECTORY_ROW_SP);
                    row.setIncludeFontPadding(false);
                    row.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
                    row.setLetterSpacing(.005f);
                    row.setMinimumHeight(rowHeight);
                    row.setMinHeight(rowHeight);
                    row.setSingleLine(false);
                    row.setHorizontallyScrolling(false);
                    row.setLayoutParams(new AbsListView.LayoutParams(-1, -2));
                    int inset = host.dp(isMainList ? 12 : LiveActivity.COLUMN_INSET);
                    int vertical = host.dp(isMainList ? 7 : 3);
                    row.setPaddingRelative(inset, vertical, inset, vertical);
                    row.setEllipsize(TextUtils.TruncateAt.END);
                    if (!isMainList) row.setCompoundDrawablePadding(host.dp(5));
                }
                // Only bind changing data. Set the final text once, including on reuse.
                row.setEnabled(isEnabled(i));
                row.setAlpha(isEnabled(i) ? 1f : 0.5f);
                String value = getItem(i);
                int onAir = playing.getAsInt();
                if (!isMainList) {
                    Drawable marker = row.getCompoundDrawablesRelative()[0];
                    if (i == onAir && marker == null) {
                        marker = host.getDrawable(R.drawable.directory_playing_arrow).mutate();
                        marker.setTintList(primaryColors);
                        row.setCompoundDrawablesRelativeWithIntrinsicBounds(marker, null, null, null);
                    } else if (i != onAir && marker != null) {
                        row.setCompoundDrawablesRelative(null, null, null, null);
                    }
                    row.setContentDescription(i == onAir ? value + " \u00b7 " + host.getString(R.string.current) : null);
                }
                int split = value.indexOf('\n');
                int lines = (isMainList && split >= 0) ? 2 : 1;
                if (row.getMaxLines() != lines) row.setMaxLines(lines);
                if (!isMainList) {
                    row.setText(split < 0 ? value : value.replace('\n', ' '));
                } else if (split < 0) {
                    row.setText(value);
                } else {
                    SpannableString styled = new SpannableString(value);
                    styled.setSpan(new RelativeSizeSpan(.86f), split + 1, value.length(), 0);
                    styled.setSpan(new ForegroundColorSpan(0xffd5e6ed), split + 1, value.length(), 0);
                    row.setText(styled);
                }
                return row;
            }
        });
        int selected = Math.max(0, Math.min(position, labels.size() - 1));
        // Keep the filters and paging controls above the first result visible.
        if (list == host.list) list.setSelectionFromTop(selected, host.rowHeight() * Math.min(selected, 2));
        else list.setSelection(selected);
    }

    private void restorePanelPadding() {
        host.panel.setPadding(host.dp(16), host.dp(14), host.dp(16), host.dp(14));
    }

    void clearPanelForm() {
        if (host.panelForm == null) return;
        if (host.panelForm instanceof ProgrammeDrawer) {
            host.panel.setBackground(MenuMaterial.panel(host.panel, 18));
            restorePanelPadding();
        }
        host.panel.removeView(host.panelForm);
        host.panelForm = null;
        host.inlineTranslationPanel = null;
    }

    int listSlotIndex() {
        return listContainer != null ? host.panel.indexOfChild(listContainer) : host.panel.indexOfChild(host.list);
    }

    void refreshHeaderChrome() {
        if (host.heading == null || headerFadeScrim == null) return;
        host.heading.setBackground(null);
        host.heading.setPaddingRelative(host.dp(10), host.dp(6), host.dp(10), host.dp(14));
        headerFadeScrim.setVisibility(View.GONE);
        host.list.setFadingEdgeLength(host.dp(24));
        host.list.setPadding(0, 0, 0, 0);
    }

    void mountSettingsSummary(View details) {
        host.panelForm = details;
        host.panel.addView(details, listSlotIndex(), new LinearLayout.LayoutParams(-1, 0, 2));
    }

    void mountCardPanel(SourceCardPanel cardPanel, Runnable parent) {
        boolean wasVisible = host.panel.isShown();
        page("", parent);
        host.heading.setVisibility(View.GONE);
        host.list.setVisibility(View.GONE);
        if (!host.settingsPresentation) panelWidth(host.viewportPanel(.54f, 440, 560));
        host.panelForm = cardPanel;
        host.panel.addView(cardPanel, new LinearLayout.LayoutParams(-1, 0, 1));
        animateSettingsContent(cardPanel, wasVisible);
        cardPanel.requestInitialFocus();
    }

    void mountStagePanel(View stage, Runnable parent, Runnable initialFocus) {
        boolean wasVisible = host.panel.isShown();
        page("", parent);
        host.heading.setVisibility(View.GONE);
        host.list.setVisibility(View.GONE);
        if (!host.settingsPresentation) panelWidth(host.viewportPanel(.88f, 640, 1120));
        host.panelForm = stage;
        host.panel.addView(stage, new LinearLayout.LayoutParams(-1, 0, 1));
        animateSettingsContent(stage, wasVisible);
        if (initialFocus != null) stage.post(initialFocus);
    }

    void mountProgrammeDrawer(ProgrammeDrawer drawer, Runnable back) {
        page(host.getString(R.string.programme_guide), back);
        host.heading.setVisibility(View.GONE);
        host.list.setVisibility(View.GONE);
        host.panel.setBackground(null);
        // The drawer paints its own cards, so the transparent panel has no inner gutter.
        host.panel.setPadding(0, 0, 0, 0);
        panelRight(host.viewportPanel(.59f, 360, 710));
        host.panelForm = drawer;
        host.panel.addView(drawer, new LinearLayout.LayoutParams(-1, 0, 1));
    }

    private ProgrammePreview ensureProgrammePreview() {
        if (programmePreview == null && host.rootContainer != null) {
            programmePreview = new ProgrammePreview(host);
            int railIndex = host.rootContainer.indexOfChild(host.settingsRail);
            host.rootContainer.addView(programmePreview, railIndex >= 0 ? railIndex + 1 : host.rootContainer.getChildCount(),
                    new FrameLayout.LayoutParams(-2, -2, Gravity.END | Gravity.CENTER_VERTICAL));
        }
        return programmePreview;
    }

    void hideProgrammePreview() {
        if (programmePreview != null) {
            programmePreview.setVisibility(View.GONE);
            programmePreview.clearArtwork();
        }
    }

    void trimProgrammePreview() {
        if (programmePreview != null && !programmePreview.isShown()) {
            programmePreview.clearArtwork();
        }
    }

    void removeProgrammePreview() {
        if (programmePreview != null) {
            host.rootContainer.removeView(programmePreview);
            programmePreview = null;
        }
    }

    void panelGravity(int gravity) {
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) host.panel.getLayoutParams();
        boolean hasRail = host.settingsRail.getVisibility() == View.VISIBLE && gravity == Gravity.START;
        int edge = TvScreenInsets.edge(host.rootContainer);
        if (hasRail) updateEdge(host.settingsRail, edge);
        int start = edge + (hasRail ? host.dp(SettingsRail.WIDTH) + host.dp(12) : 0);
        if (lp.gravity != gravity || lp.getMarginStart() != start || lp.getMarginEnd() != edge
                || lp.topMargin != edge || lp.bottomMargin != edge) {
            lp.gravity = gravity;
            lp.setMarginStart(start);
            lp.setMarginEnd(edge);
            lp.topMargin = lp.bottomMargin = edge;
            host.panel.setLayoutParams(lp);
        }
    }

    private static void updateEdge(View child, int edge) {
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) child.getLayoutParams();
        if (lp.topMargin == edge) return;
        lp.setMargins(edge, edge, edge, edge);
        child.setLayoutParams(lp);
    }

    void panelRight(int widthPx) {
        panelGravity(Gravity.END);
        panelWidth(widthPx);
    }

    void panelWidth(int pixels) {
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) host.panel.getLayoutParams();
        int max = Math.max(1, host.viewportWidth() - lp.getMarginStart() - lp.getMarginEnd());
        int width = Math.min(pixels, max);
        if (lp.width == width) return;
        lp.width = width;
        host.panel.requestLayout();
    }

    void showProgrammePreview(IntFunction<JSONObject> itemAtRow) {
        ProgrammePreview preview = ensureProgrammePreview();
        if (preview == null) return;
        FrameLayout.LayoutParams panel = (FrameLayout.LayoutParams) host.panel.getLayoutParams();
        int edge = panel.getMarginEnd();
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) preview.getLayoutParams();
        lp.setMarginEnd(edge + host.dp(14) + panel.width);
        lp.topMargin = lp.bottomMargin = edge;
        int remaining = host.viewportWidth() - lp.getMarginEnd() - edge;
        if (remaining < host.dp(176)) return;
        lp.width = Math.min(remaining, host.viewportPanel(.29f, 176, 342));
        preview.setLayoutParams(lp);
        IntConsumer update = position -> {
            JSONObject item = itemAtRow.apply(position);
            if (item == null) hideProgrammePreview();
            else preview.bind(item);
        };
        host.list.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override public void onItemSelected(AdapterView<?> parent, View row, int position, long id) {
                update.accept(position);
            }
            @Override public void onNothingSelected(AdapterView<?> parent) { update.accept(-1); }
        });
        update.accept(host.focusedRow());
    }
}
