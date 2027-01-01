package local.beck.iptv;

import android.animation.ValueAnimator;
import android.graphics.RenderEffect;
import android.graphics.Shader;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.view.*;
import android.view.animation.AccelerateDecelerateInterpolator;
import android.widget.*;
import java.util.*;
import java.util.function.IntConsumer;
import static local.beck.iptv.ChannelDirectory.*;

final class ChannelMenu extends LinearLayout {
    private static final Mode[] MODE_ORDER = {Mode.RAW, Mode.STREAM, Mode.TV};
    private final LiveActivity ui;
    private final FrameLayout tabs;
    private final LinearLayout columns;
    private final View leftEdge;
    private final List<Mode> modes = new ArrayList<>();
    private final Column regions, providers, channels;

    private static final class Column extends ListView {
        int playingIndex = -1;
        Column(LiveActivity ui) { super(ui); }

        void markPlaying(int index) {
            if (playingIndex == index) return;
            playingIndex = index;
            invalidateViews();
        }
    }

    private final Map<Mode, TextView> labelsByMode = new EnumMap<>(Mode.class);
    private final Map<Mode, String> remembered = new EnumMap<>(Mode.class);
    private final Map<Provider, String> browsedChannels = new HashMap<>();
    private ChannelDirectory directory;
    private Provider path;
    private String playing;
    private boolean expanded, originalEntry;
    private Runnable close;
    private boolean turning;
    private ListView pendingFocus;
    private int focusRequest;
    private Runnable pendingBrowse;
    private ValueAnimator browseAnimator;
    private TextView moveBanner;
    private record MovingItem(boolean isChannel, String key, String label, String sourceRegion, Provider originPath) {}
    private MovingItem moving;
    private List<Row> flatChannels = java.util.Collections.emptyList();
    private List<Provider> flatProviders = java.util.Collections.emptyList();

    private boolean isSingleColumn() { return "1".equals(ui.channelMenuColumns()); }
    private boolean isTwoColumnMode() { return "2".equals(ui.channelMenuColumns()); }
    private boolean isThreeColumnMode() { return "3".equals(ui.channelMenuColumns()); }

    private Row channelAt(int index) {
        if (isSingleColumn()) return index >= 0 && index < flatChannels.size() ? flatChannels.get(index) : null;
        return path != null && index >= 0 && index < path.size() ? path.row(index) : null;
    }

    private List<Provider> activeProviders(Region region) {
        if (isTwoColumnMode() && directory != null && region != null) {
            List<Provider> all = new ArrayList<>();
            List<Region> regs = directory.modes.get(region.mode);
            if (regs != null) {
                for (Region r : regs) all.addAll(r.providers);
            }
            flatProviders = all;
            return all;
        }
        flatProviders = java.util.Collections.emptyList();
        return region == null ? java.util.Collections.emptyList() : region.providers;
    }

    ChannelMenu(LiveActivity ui) {
        super(ui);
        this.ui = ui;
        setOrientation(VERTICAL);
        tabs = new FrameLayout(ui) {
            @Override protected void onMeasure(int widthSpec, int heightSpec) {
                int width = MeasureSpec.getSize(widthSpec);
                // Allocate slots before the first text measurement, including after a column change.
                if (path != null && width != getWidth()) positionTabs(path.region.mode, width, false);
                super.onMeasure(widthSpec, heightSpec);
            }
        };
        tabs.setMinimumHeight(ui.dp(42));
        columns = new LinearLayout(ui);
        // Skip the unconstrained baseline pass over the weighted ListViews.
        columns.setBaselineAligned(false);
        columns.setCameraDistance(ui.dp(2200));
        FrameLayout page = new FrameLayout(ui);
        page.addView(columns, new FrameLayout.LayoutParams(-1, -1));
        leftEdge = new View(ui);
        leftEdge.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        leftEdge.setBackground(new GradientDrawable(GradientDrawable.Orientation.LEFT_RIGHT,
                MenuMaterial.isLight(this) ? new int[]{0x241b2434, 0x001b2434} : new int[]{0x29ffffff, 0x00ffffff}));
        FrameLayout.LayoutParams edge = new FrameLayout.LayoutParams(ui.dp(5), -1, Gravity.LEFT);
        edge.setMargins(0, ui.dp(24), 0, ui.dp(20));
        page.addView(leftEdge, edge);
        LayoutParams tabBar = new LayoutParams(-1, -2);
        tabBar.bottomMargin = ui.dp(7);
        addView(tabs, tabBar);

        moveBanner = new TextView(ui);
        moveBanner.setTextColor(MenuMaterial.primaryInk(ui));
        moveBanner.setTextSize(13f);
        moveBanner.setSingleLine(true);
        moveBanner.setEllipsize(android.text.TextUtils.TruncateAt.END);
        moveBanner.setPadding(ui.dp(12), ui.dp(7), ui.dp(12), ui.dp(7));
        GradientDrawable bannerBg = new GradientDrawable();
        bannerBg.setCornerRadius(ui.dp(10));
        bannerBg.setColor(0x2EF5A623);
        bannerBg.setStroke(ui.dp(1), 0x8CF5A623);
        moveBanner.setBackground(bannerBg);
        moveBanner.setVisibility(GONE);
        LayoutParams bannerLp = new LayoutParams(-1, -2);
        bannerLp.bottomMargin = ui.dp(8);
        addView(moveBanner, bannerLp);

        addView(page, new LayoutParams(-1, 0, 1));
        regions = column();
        providers = column();
        channels = column();
        regions.setOnItemClickListener((p, v, i, id) -> {
            settleBrowse();
            focusColumn(providers, currentProviderIndex());
        });
        providers.setOnItemClickListener((p, v, i, id) -> {
            settleBrowse();
            if (moving != null && !moving.isChannel && path != null && path.region != null) {
                dropProviderAt(i);
                return;
            }
            focusColumn(channels, channelRow(path, null));
        });
        providers.setOnItemLongClickListener((p, v, i, id) -> {
            if (moving != null || isTwoColumnMode() || path == null || path.region == null || path.region.mode == Mode.RAW) return false;
            List<Provider> items = path.region.providers;
            if (i < 0 || i >= items.size()) return false;
            Provider picked = items.get(i);
            if (path.region.personal) return false;
            String label = picked.name.isEmpty() ? ui.getString(R.string.uncategorised) : picked.name;
            startMoving(new MovingItem(false, picked.name, label, path.region.name, picked));
            return true;
        });
        channels.setOnItemClickListener((p, v, i, id) -> {
            if (moving != null && moving.isChannel && path != null) {
                dropChannelAt(i);
                return;
            }
            Row chosen = channelAt(i);
            if (chosen == null) return;
            try {
                if (originalEntry) {
                    ui.select(chosen.id);
                    return;
                }
                ui.selectFromDirectory(chosen.id);
                playing = chosen.id;
                channels.markPlaying(i);
                if (!isSingleColumn()) {
                    regions.markPlaying(currentRegionIndex());
                    providers.markPlaying(currentProviderIndex());
                }
            }
            catch (IllegalStateException e) { ui.message(ui.getString(R.string.content_updated_select_again)); }
        });
        channels.setOnItemLongClickListener((p, v, i, id) -> {
            if (moving != null) return true;
            if (!isSingleColumn() && path != null && !path.region.personal && path.region.mode != Mode.RAW && i >= 0 && i < path.size()) {
                Row row = path.row(i);
                startMoving(new MovingItem(true, row.id, row.name, path.region.name, path));
                return true;
            }
            openSchedule(i);
            return true;
        });
    }

    private void startMoving(MovingItem item) {
        moving = item;
        moveBanner.setText(ui.getString(R.string.channel_move_banner, item.label));
        moveBanner.setVisibility(VISIBLE);
        if (path != null) {
            if (item.isChannel) {
                provider(path, item.key);
                focusColumn(channels, channelRow(path, item.key));
            } else {
                region(path.region, path, null);
                focusColumn(providers, currentProviderIndex());
            }
        }
        applyMoveSelector(item.isChannel ? channels : providers, true);
    }

    private void clearMoveUi() {
        moving = null;
        moveBanner.setVisibility(GONE);
        applyMoveSelector(channels, false);
        applyMoveSelector(providers, false);
    }

    private void applyMoveSelector(ListView target, boolean active) {
        if (!active) {
            target.setSelector(MenuMaterial.selection(target, target.hasFocus(), 10));
            return;
        }
        GradientDrawable gapLine = new GradientDrawable();
        gapLine.setColor(0xFFF5A623);
        gapLine.setCornerRadius(ui.dp(2));
        GradientDrawable body = new GradientDrawable();
        body.setColor(0x28F5A623);
        body.setCornerRadius(ui.dp(10));
        android.graphics.drawable.LayerDrawable selector = new android.graphics.drawable.LayerDrawable(
                new android.graphics.drawable.Drawable[]{body, gapLine});
        selector.setLayerInset(1, ui.dp(8), 0, ui.dp(8), ui.dp(27));
        target.setSelector(selector);
    }

    void clearMoveIfActive() {
        if (moving != null) clearMoveUi();
    }

    private void cancelMoving() {
        if (moving == null) return;
        MovingItem prev = moving;
        clearMoveUi();
        if (prev.originPath != null) {
            region(prev.originPath.region, prev.originPath, prev.isChannel ? prev.key : null);
            focusColumn(prev.isChannel ? channels : providers,
                    prev.isChannel ? channelRow(prev.originPath, prev.key) : currentProviderIndex());
        }
    }

    private void dropChannelAt(int dropIndex) {
        MovingItem carried = moving;
        if (carried == null || !carried.isChannel || path == null || path.region.personal) return;
        List<String> order = new ArrayList<>();
        int oldIndex = -1;
        for (int idx = 0; idx < path.size(); idx++) {
            String cid = path.row(idx).id;
            if (cid.equals(carried.key)) oldIndex = idx;
            else order.add(cid);
        }
        int adjusted = (oldIndex >= 0 && oldIndex < dropIndex) ? dropIndex - 1 : dropIndex;
        int insertAt = Math.max(0, Math.min(adjusted, order.size()));
        order.add(insertAt, carried.key);
        clearMoveUi();
        String modeStr = path.region.mode == Mode.STREAM ? "STREAM" : "TV";
        ui.moveNavChannel(modeStr, carried.key, path.region.name, path.name, order);
    }

    private void dropProviderAt(int dropIndex) {
        MovingItem carried = moving;
        if (carried == null || carried.isChannel || path == null || path.region == null || path.region.personal) return;
        List<Provider> items = path.region.providers;
        List<String> order = new ArrayList<>();
        int oldIndex = -1;
        for (int idx = 0; idx < items.size(); idx++) {
            Provider p = items.get(idx);
            if (p.name.equals(carried.key)) oldIndex = idx;
            else order.add(p.name);
        }
        int adjusted = (oldIndex >= 0 && oldIndex < dropIndex) ? dropIndex - 1 : dropIndex;
        int insertAt = Math.max(0, Math.min(adjusted, order.size()));
        order.add(insertAt, carried.key);
        clearMoveUi();
        String modeStr = path.region.mode == Mode.STREAM ? "STREAM" : "TV";
        ui.moveNavProvider(modeStr, carried.sourceRegion, carried.key, path.region.name, order);
    }

    private void openSchedule(int index) {
        Row row = channelAt(index);
        if (row == null) return;
        String key = row.id;
        ui.schedule(row.canonicalId,
                () -> ui.directory(originalEntry, key, expanded));
    }

    private GradientDrawable pill(int color) {
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(ui.dp(24));
        shape.setColor(color);
        return shape;
    }

    private Column column() {
        LinearLayout box = new LinearLayout(ui);
        box.setOrientation(VERTICAL);
        LayoutParams params = new LayoutParams(0, -1);
        params.setMarginEnd(ui.dp(7));
        columns.addView(box, params);
        TextView title = ui.title(13);
        title.setIncludeFontPadding(false);
        title.setMaxLines(1);
        title.setEllipsize(android.text.TextUtils.TruncateAt.END);
        title.setTextColor(MenuMaterial.secondaryInk(ui));
        title.setPaddingRelative(ui.dp(LiveActivity.COLUMN_INSET), ui.dp(3), ui.dp(LiveActivity.COLUMN_INSET), ui.dp(6));
        box.addView(title, -1, -2);
        Column list = new Column(ui);
        list.setDivider(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        list.setDividerHeight(ui.dp(2));
        list.setVerticalScrollBarEnabled(false);
        list.setCacheColorHint(android.graphics.Color.TRANSPARENT);
        list.setVerticalFadingEdgeEnabled(true);
        list.setFadingEdgeLength(ui.dp(24));
        list.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_YES);
        box.addView(list, new LayoutParams(-1, 0, 1));
        return list;
    }

    private void fill(Column list, int title, List<String> labels, int index, int playingIndex, IntConsumer move) {
        LinearLayout box = (LinearLayout)list.getParent();
        ((TextView)box.getChildAt(0)).setText(ui.getString(title));
        list.setOnItemSelectedListener(null);
        list.playingIndex = playingIndex;
        ui.populate(list, labels, index, () -> list.playingIndex, list != channels);
        list.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override public void onNothingSelected(AdapterView<?> p) {}
            @Override public void onItemSelected(AdapterView<?> p, View v, int i, long id) {
                // Selection may be delivered after a rapid Right has moved focus to the next column.
                if (i == list.getSelectedItemPosition() && (list != channels || list.hasFocus())) move.accept(i);
            }
        });
    }

    void open(ChannelDirectory data, String selected, boolean raw, boolean original, String resume,
              boolean expand, Runnable exit) {
        boolean light = MenuMaterial.isLight(this);
        leftEdge.setBackground(new GradientDrawable(GradientDrawable.Orientation.LEFT_RIGHT,
                light ? new int[]{0x241b2434, 0x001b2434} : new int[]{0x29ffffff, 0x00ffffff}));
        moveBanner.setTextColor(MenuMaterial.primaryInk(ui));
        for (int c = 0; c < columns.getChildCount(); c++) {
            if (columns.getChildAt(c) instanceof LinearLayout box && box.getChildCount() > 0
                    && box.getChildAt(0) instanceof TextView colTitle) {
                colTitle.setTextColor(MenuMaterial.secondaryInk(ui));
            }
        }
        clearMoveUi();
        settleBrowse();
        focusRequest++;
        pendingFocus = null;
        browsedChannels.clear();
        directory = data;
        originalEntry = original;
        playing = selected;
        close = exit;
        expanded = expand && ui.compact();
        cancelTurn();
        modes.clear();
        tabs.removeAllViews();
        labelsByMode.clear();
        boolean hasNonRaw = false;
        for (Mode mode : MODE_ORDER) {
            if (mode != Mode.RAW && data.modes.containsKey(mode)) {
                hasNonRaw = true;
                break;
            }
        }
        boolean allowRaw = raw || ui.showSourceTab() || !hasNonRaw
                || (selected != null && selected.startsWith("raw:"));
        for (Mode mode : MODE_ORDER) {
            if (!data.modes.containsKey(mode) || (raw && mode != Mode.RAW) || (!allowRaw && mode == Mode.RAW)) continue;
            TextView tab = new TextView(ui);
            tab.setGravity(Gravity.CENTER);
            tab.setIncludeFontPadding(false);
            tab.setText(ui.getString(mode == Mode.TV ? R.string.directory_regular_tv : mode.title));
            tab.setTextColor(MenuMaterial.primaryInk(ui));
            android.graphics.drawable.StateListDrawable backgrounds = new android.graphics.drawable.StateListDrawable();
            backgrounds.addState(new int[]{android.R.attr.state_activated}, pill(light ? 0xffd2dce9 : 0x33ffffff));
            backgrounds.addState(new int[]{}, pill(android.graphics.Color.TRANSPARENT));
            tab.setBackground(backgrounds);
            tab.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 15);
            tab.setPaddingRelative(ui.dp(4), ui.dp(4), ui.dp(4), ui.dp(4));
            tab.setSingleLine(true);
            tab.setMaxLines(1);
            tab.setEllipsize(android.text.TextUtils.TruncateAt.END);
            labelsByMode.put(mode, tab);
            modes.add(mode);
            tabs.addView(tab, new FrameLayout.LayoutParams(0, -1, Gravity.LEFT));
        }
        boolean empty = modes.isEmpty();
        columns.setVisibility(empty ? GONE : VISIBLE);
        setFocusableInTouchMode(empty);
        setFocusable(empty);
        if (android.os.Build.VERSION.SDK_INT >= 26) setDefaultFocusHighlightEnabled(false);
        setContentDescription(empty ? ui.getString(R.string.channels) : null);
        if (empty) {
            path = null;
            expanded = false;
            layoutColumns();
            requestFocus();
            return;
        }
        Provider initial = data.path(resume);
        if (initial == null) initial = data.path(selected);
        Mode mode = initial != null && labelsByMode.containsKey(initial.region.mode)
                ? initial.region.mode : labelsByMode.containsKey(Mode.TV) ? Mode.TV : labelsByMode.keySet().iterator().next();
        choose(mode, resume, -1);
        layoutTabs(mode, false);
    }

    void releaseDirectory() {
        clearMoveUi();
        pendingBrowse = null;
        settleBrowse();
        cancelTurn();
        focusRequest++;
        pendingFocus = null;
        directory = null;
        path = null;
        close = null;
        remembered.clear();
        browsedChannels.clear();
        labelsByMode.clear();
        modes.clear();
        tabs.removeAllViews();
        regions.setAdapter(null);
        providers.setAdapter(null);
        channels.setAdapter(null);
        flatChannels = java.util.Collections.emptyList();
        flatProviders = java.util.Collections.emptyList();
    }

    private void stylePreview(TextView tab, int distance) {
        tab.setAlpha(1f - distance * 0.24f);
        if (Build.VERSION.SDK_INT >= 31) {
            float radius = ui.dp(1) * distance;
            tab.setRenderEffect(distance == 0 ? null : RenderEffect.createBlurEffect(radius, radius, Shader.TileMode.CLAMP));
        }
    }

    private void layoutTabs(Mode mode, boolean animated) {
        int count = modes.size();
        int current = modes.indexOf(mode);
        if (current < 0) return;
        for (int distance = 0; distance < count; distance++) {
            Mode key = modes.get((current + distance) % count);
            TextView tab = labelsByMode.get(key);
            tab.setActivated(distance == 0);
            tab.setTypeface(android.graphics.Typeface.create(
                    distance == 0 ? "sans-serif-medium" : "sans-serif", android.graphics.Typeface.NORMAL));
            tab.setContentDescription(tab.getText() + (distance == 0 ? " · " + ui.getString(R.string.current) : ""));
            stylePreview(tab, distance);
        }
        positionTabs(mode, tabs.getWidth(), animated);
    }

    private void positionTabs(Mode mode, int available, boolean animated) {
        int count = modes.size();
        int current = modes.indexOf(mode);
        if (current < 0 || available <= 0) return;
        TextView active = labelsByMode.get(mode);
        int gap = ui.dp(4);
        int inset = ui.dp(6);
        float normalSize = android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP,
                15, getResources().getDisplayMetrics());
        android.text.TextPaint paint = new android.text.TextPaint(active.getPaint());
        paint.setTextSize(normalSize);
        float textWidth = paint.measureText(active.getText().toString());
        int ideal = (int)Math.ceil(textWidth) + 2 * inset + gap + ui.dp(1);
        int minimumPreview = Math.min(ui.dp(46), available / count);
        int activeSlot = count == 1
                ? Math.min(available, ideal + ui.dp(20))
                : Math.min(available - (count - 1) * minimumPreview, Math.max(available / count, ideal));
        int remaining = available - activeSlot;
        for (int distance = 0; distance < count; distance++) {
            TextView tab = labelsByMode.get(modes.get((current + distance) % count));
            int left = distance == 0 ? remaining : remaining * (count - 1 - distance) / (count - 1);
            int right = distance == 0 ? available : remaining * (count - distance) / (count - 1);
            int tabWidth = Math.max(0, right - left - gap);
            int padding = distance == 0 ? inset : ui.dp(4);
            tab.setPaddingRelative(padding, ui.dp(4), padding, ui.dp(4));
            tab.setMaxLines(distance == 0 ? 1 : 2);
            float fit = Math.max(1, tabWidth - 2 * padding - 1) / Math.max(1f, textWidth);
            tab.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX,
                    distance == 0 ? normalSize * Math.min(1f, fit) : normalSize);
            android.view.ViewGroup.LayoutParams size = tab.getLayoutParams();
            if (size.width != tabWidth) {
                size.width = tabWidth;
                tab.setLayoutParams(size);
            }
            tab.animate().cancel();
            float offset = left + gap / 2;
            if (animated) tab.animate().translationX(offset).setDuration(180)
                    .setInterpolator(new AccelerateDecelerateInterpolator()).start();
            else tab.setTranslationX(offset);
        }
    }

    private void cancelTurn() {
        columns.animate().cancel();
        columns.setRotationY(0);
        columns.setAlpha(1);
        turning = false;
    }

    private void turnTo(Mode mode, int row) {
        if (turning || mode == path.region.mode) return;
        settleBrowse();
        Runnable changePage = () -> {
            expanded = ui.compact();
            choose(mode, null, row);
        };
        if (!ValueAnimator.areAnimatorsEnabled()) {
            changePage.run();
            layoutTabs(mode, false);
            return;
        }
        turning = true;
        columns.animate().rotationY(89).alpha(0).setDuration(180)
                .setInterpolator(new AccelerateDecelerateInterpolator()).withEndAction(() -> {
                    if (!isShown()) { cancelTurn(); return; }
                    changePage.run();
                    layoutTabs(mode, true);
                    columns.setRotationY(-89);
                    columns.animate().rotationY(0).alpha(1).setDuration(180)
                            .setInterpolator(new AccelerateDecelerateInterpolator())
                            .withEndAction(() -> turning = false).start();
                }).start();
    }

    private void nextMode(ListView column) {
        if (modes.size() < 2) return;
        int current = modes.indexOf(path.region.mode);
        turnTo(modes.get((current + 1) % modes.size()), Math.max(0, column.getSelectedItemPosition()));
    }

    private void choose(Mode mode, String resume, int firstColumnRow) {
        List<Region> items = directory.modes.get(mode);
        Provider target = null;
        for (String id : new String[]{resume, playing, remembered.get(mode)}) {
            target = directory.path(id);
            if (target != null && target.region.mode == mode) break;
            target = null;
        }
        Region region;
        if (firstColumnRow < 0) {
            if (target == null && items.get(0).personal) {
                target = items.get(0).providers.stream().filter(p -> p.size() > 0).findFirst()
                        .orElse(items.get(1).providers.get(0));
            }
            region = target == null ? items.get(0) : target.region;
        } else {
            region = items.get(Math.min(firstColumnRow, items.size() - 1));
            if (target != null && target.region != region) target = null;
        }
        List<String> labels = new ArrayList<>();
        for (Region r : items) labels.add(mode == Mode.RAW ? r.slot + " · " + r.name :
                r.name.isEmpty() ? ui.getString(R.string.no_region) : r.name);
        Provider onAir = directory.path(playing);
        int playingRegion = onAir == null ? -1 : items.indexOf(onAir.region);
        fill(regions, mode == Mode.RAW ? R.string.source : R.string.app_region, labels,
                items.indexOf(region), playingRegion, i -> {
            if (!regions.hasFocus()) return;
            Region next = items.get(i);
            if (next == path.region && pendingBrowse == null) return;
            settleBrowse();
            int previous = items.indexOf(path.region);
            if (previous >= 0 && previous != i) {
                String provider = path.name;
                browse(1, i > previous, () -> region(next, next.providers.stream()
                        .filter(p -> p.name.equals(provider)).findFirst().orElse(null), null));
            }
        });
        region(region, target, resume);
        boolean multipleRegions = hasMultipleRegions();
        if (!multipleRegions || isSingleColumn() || isTwoColumnMode() || isThreeColumnMode()) expanded = false;
        layoutColumns();
        if (firstColumnRow < 0 || isSingleColumn()) {
            selectCentered(regions, currentRegionIndex());
            selectCentered(providers, currentProviderIndex());
            focusColumn(channels, channelRow(path, resume));
        } else if (isThreeColumnMode() || (!isTwoColumnMode() && multipleRegions)) {
            focusColumn(regions, currentRegionIndex());
        } else {
            focusColumn(providers, currentProviderIndex());
        }
    }

    private int currentRegionIndex() {
        if (path == null || directory == null) return 0;
        List<Region> items = directory.modes.get(path.region.mode);
        return items == null ? 0 : Math.max(0, items.indexOf(path.region));
    }

    private int currentProviderIndex() {
        if (path == null) return 0;
        List<Provider> items = isTwoColumnMode() && !flatProviders.isEmpty() ? flatProviders : path.region.providers;
        return Math.max(0, items.indexOf(path));
    }

    private void selectCentered(ListView list, int index) {
        if (list.getCount() <= 0) return;
        int clamped = Math.max(0, Math.min(index, list.getCount() - 1));
        int height = list.getHeight();
        if (height > 0) {
            list.setSelectionFromTop(clamped, Math.max(0, (height - ui.directoryRowHeight()) / 2));
        } else {
            list.setSelection(clamped);
        }
    }

    private void focusColumn(ListView target, int index) {
        if (target.getCount() == 0) return;
        int row = Math.max(0, Math.min(index, target.getCount() - 1));
        int request = ++focusRequest;
        pendingFocus = target;
        View child = target.getChildAt(row - target.getFirstVisiblePosition());
        if (child == null) {
            selectCentered(target, row);
        } else if (target.getSelectedItemPosition() != row) {
            target.setSelectionFromTop(row, child.getTop() - target.getListPaddingTop());
        }
        if (child != null && target.getSelectedItemPosition() == row && target.requestFocus()) {
            pendingFocus = null;
        } else {
            focusWhenLaidOut(target, row, request, 6);
        }
        if (moving != null && ((moving.isChannel && target == channels) || (!moving.isChannel && target == providers))) {
            target.post(() -> {
                if (moving != null) applyMoveSelector(target, true);
            });
        }
    }

    private boolean hasRow(ListView list, int row) {
        return row >= list.getFirstVisiblePosition() && row <= list.getLastVisiblePosition();
    }

    private void focusWhenLaidOut(ListView target, int row, int request, int remaining) {
        // A newly shown list cannot take focus on the intended row until its layout has run.
        target.postOnAnimation(() -> {
            if (request != focusRequest) return;
            if (!isShown() || !target.isShown()) {
                pendingFocus = null;
                return;
            }
            if (remaining == 0) {
                target.requestFocus();
                target.setSelection(row);
                pendingFocus = null;
                return;
            }
            if (!target.isLayoutRequested() && target.getSelectedItemPosition() == row
                    && hasRow(target, row) && target.requestFocus()) {
                pendingFocus = null;
                return;
            }
            focusWhenLaidOut(target, row, request, remaining - 1);
        });
    }

    private void region(Region region, Provider target, String resume) {
        List<Provider> items = activeProviders(region);
        List<String> labels = new ArrayList<>();
        for (Provider p : items) labels.add(p.name.isEmpty() ? ui.getString(R.string.uncategorised) : p.name);
        if (moving != null && !moving.isChannel && !region.personal && region.mode != Mode.RAW && !isTwoColumnMode()) {
            labels.add(ui.getString(R.string.channel_move_to_end));
        }
        int index = Math.max(0, items.indexOf(target));
        fill(providers, region.mode == Mode.RAW ? R.string.groups : R.string.provider, labels,
                index, items.indexOf(directory.path(playing)), i -> {
            if (i >= items.size()) return;
            // Adapter replacement can select a row while focus stays in another column.
            if (!providers.hasFocus() || (items.get(i) == path && pendingBrowse == null)) return;
            settleBrowse();
            int previous = items.indexOf(path);
            if (previous >= 0 && previous != i) browse(2, i > previous, () -> provider(items.get(i), null));
        });
        provider(items.get(index), resume);
    }

    private void provider(Provider next, String resume) {
        path = next;
        Mode mode = next.region.mode;
        if (isSingleColumn()) {
            List<Row> merged = new ArrayList<>();
            java.util.HashSet<String> seen = new java.util.HashSet<>();
            List<Region> regs = directory.modes.get(mode);
            if (regs != null) {
                for (Region r : regs) {
                    for (Provider p : r.providers) {
                        for (int k = 0; k < p.size(); k++) {
                            Row row = p.row(k);
                            if (seen.add(row.id)) merged.add(row);
                        }
                    }
                }
            }
            flatChannels = merged;
            int index = 0;
            int playingIdx = -1;
            String preferred = resume != null ? resume : (playing != null ? playing : remembered.get(mode));
            for (int k = 0; k < merged.size(); k++) {
                String cid = merged.get(k).id;
                if (cid.equals(preferred)) index = k;
                if (cid.equals(playing)) playingIdx = k;
            }
            List<String> labels = new AbstractList<String>() {
                @Override public int size() { return merged.size(); }
                @Override public String get(int i) { return merged.get(i).name; }
            };
            fill(channels, R.string.channels, labels, index, playingIdx, i -> {
                if (i < 0 || i >= merged.size()) return;
                String id = merged.get(i).id;
                remembered.put(mode, id);
            });
            return;
        }
        flatChannels = java.util.Collections.emptyList();
        int index = channelRow(next, resume);
        final boolean appendDropEnd = moving != null && moving.isChannel && !next.region.personal && mode != Mode.RAW;
        List<String> labels = new AbstractList<String>() {
            @Override public int size() { return next.size() + (appendDropEnd ? 1 : 0); }
            @Override public String get(int i) { return i < next.size() ? next.row(i).name : ui.getString(R.string.channel_move_to_end); }
        };
        fill(channels, next.size() == 0 && next.region.personal ? next.emptyHint : R.string.channels, labels, index, directory.position(next, playing),
                i -> {
                    if (i >= next.size()) return;
                    String id = next.row(i).id;
                    browsedChannels.put(next, id);
                    remembered.put(mode, id);
                });
    }

    private int channelRow(Provider next, String resume) {
        Mode mode = next.region.mode;
        String preferred = directory.position(next, resume) >= 0 ? resume :
                browsedChannels.get(next);
        if (preferred == null) preferred = directory.position(next, playing) >= 0 ? playing : remembered.get(mode);
        return Math.max(0, directory.position(next, preferred));
    }

    private boolean hasMultipleRegions() {
        if (path == null || directory == null) return false;
        List<Region> items = directory.modes.get(path.region.mode);
        return items != null && items.size() > 1;
    }

    private void layoutColumns() {
        boolean single = isSingleColumn();
        boolean twoOnly = isTwoColumnMode();
        boolean threeOnly = isThreeColumnMode();
        boolean multipleRegions = hasMultipleRegions();
        boolean full = !single && !twoOnly && (threeOnly || (multipleRegions && (expanded || !ui.compact())));
        columns.getChildAt(0).setVisibility(full ? VISIBLE : GONE);
        columns.getChildAt(1).setVisibility(single ? GONE : VISIBLE);
        boolean canMoveLeft = path != null && ((!single && !twoOnly && multipleRegions && !full) || modes.size() > 1);
        columns.setPadding(canMoveLeft ? ui.dp(8) : 0, 0, 0, 0);
        leftEdge.setVisibility(canMoveLeft ? VISIBLE : GONE);
        // Budget text separately from row insets, column gaps and the current-channel mark.
        float em = android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP,
                LiveActivity.DIRECTORY_ROW_SP, ui.getResources().getDisplayMetrics());
        int total = 0;
        float[] units = {5.6f, 5.75f, single ? 13 : (full ? 9 : 10)};
        int startCol = single ? 2 : (full ? 0 : 1);
        for (int i = startCol; i < units.length; i++) {
            LayoutParams params = (LayoutParams)columns.getChildAt(i).getLayoutParams();
            int width = (int)Math.ceil(units[i] * em) + ui.dp(2 * LiveActivity.COLUMN_INSET)
                    + (i == 2 ? (int)Math.ceil(1.45f * em) : 0);
            params.weight = width;
            total += width + params.getMarginEnd();
        }
        columns.requestLayout();
        int screen = ui.viewportWidth();
        View panel = (View)getParent();
        int content = total + panel.getPaddingLeft() + panel.getPaddingRight()
                + columns.getPaddingLeft() + columns.getPaddingRight();
        int tabsMin = modes.size() * ((int)Math.ceil(5.5f * em) + ui.dp(12))
                + panel.getPaddingLeft() + panel.getPaddingRight();
        ui.panelWidth(Math.min(Math.max(content, tabsMin), Math.min(screen / 2, ui.dp(full ? 500 : 478))));
    }

    private void settleBrowse() {
        Runnable change = pendingBrowse;
        pendingBrowse = null;
        if (browseAnimator != null) {
            browseAnimator.cancel();
            browseAnimator = null;
            setBrowseAppearance(1, 0, 1);
        }
        if (change != null) change.run();
    }

    private void setBrowseAppearance(int firstAffectedColumn, float offset, float opacity) {
        for (int index = firstAffectedColumn; index < columns.getChildCount(); index++) {
            View column = columns.getChildAt(index);
            column.setTranslationY(offset);
            column.setAlpha(opacity);
        }
    }

    private void browse(int firstAffectedColumn, boolean forward, Runnable change) {
        if (turning || !ValueAnimator.areAnimatorsEnabled()) {
            change.run();
            return;
        }
        int offset = ui.dp(forward ? 20 : -20);
        pendingBrowse = change;
        ValueAnimator transition = ValueAnimator.ofFloat(0, 1);
        transition.setDuration(220);
        transition.setInterpolator(new android.view.animation.LinearInterpolator());
        transition.addUpdateListener(frame -> {
            float progress = (float)frame.getAnimatedValue();
            if (progress < 0.5f) {
                float amount = progress * 2;
                setBrowseAppearance(firstAffectedColumn, -offset * amount, 1 - amount);
            } else {
                if (pendingBrowse == change) {
                    pendingBrowse = null;
                    change.run();
                }
                float amount = 2 * (1 - progress);
                setBrowseAppearance(firstAffectedColumn, offset * amount, 1 - amount);
            }
        });
        browseAnimator = transition;
        transition.start();
    }

    void back() {
        settleBrowse();
        if (moving != null) {
            cancelMoving();
            return;
        }
        focusRequest++;
        pendingFocus = null;
        if (turning) {
            cancelTurn();
            layoutTabs(path.region.mode, false);
        }
        if (!expanded) { close.run(); return; }
        expanded = false;
        layoutColumns();
        focusColumn(providers, currentProviderIndex());
    }

    String focusedChannel() {
        int index = channels.getSelectedItemPosition();
        if (pendingFocus != null || path == null || !channels.hasFocus()) return null;
        Row row = channelAt(index);
        return row == null ? null : row.id;
    }

    void activate(boolean held) {
        if (turning || pendingFocus != null || path == null) return;
        settleBrowse();
        if (providers.hasFocus()) {
            int pIndex = providers.getSelectedItemPosition();
            if (pIndex < 0 || pIndex >= providers.getCount()) return;
            if (held && !isTwoColumnMode() && path.region.mode != Mode.RAW && pIndex < path.region.providers.size()) {
                Provider picked = path.region.providers.get(pIndex);
                if (!path.region.personal) {
                    String label = picked.name.isEmpty() ? ui.getString(R.string.uncategorised) : picked.name;
                    startMoving(new MovingItem(false, picked.name, label, path.region.name, picked));
                }
            } else {
                providers.performItemClick(providers.getSelectedView(), pIndex, providers.getItemIdAtPosition(pIndex));
            }
            return;
        }
        int index = channels.getSelectedItemPosition();
        if (path == null || index < 0 || index >= channels.getCount()) return;
        if (held) {
            if (isSingleColumn()) {
                openSchedule(index);
                return;
            }
            if (index >= path.size()) return;
            if (!path.region.personal && path.region.mode != Mode.RAW) {
                Row row = path.row(index);
                startMoving(new MovingItem(true, row.id, row.name, path.region.name, path));
            } else {
                openSchedule(index);
            }
        } else {
            channels.performItemClick(channels.getSelectedView(), index, channels.getItemIdAtPosition(index));
        }
    }

    private boolean continueAcrossDirectory(boolean forward) {
        if (isSingleColumn()) return false;
        int row = channels.getSelectedItemPosition();
        if (row < 0 || row != (forward ? path.size() - 1 : 0)) return false;
        Provider destination = directory.adjacent(path, forward);
        if (destination == null) return true;
        int target = forward ? 0 : destination.size() - 1;
        if (target < 0) return true;
        String resume = destination.row(target).id;
        int firstColumn = path.region == destination.region ? 2 : 1;
        browse(firstColumn, forward, () -> {
            region(destination.region, destination, resume);
            selectCentered(regions, currentRegionIndex());
            selectCentered(providers, currentProviderIndex());
            focusColumn(channels, target);
        });
        return true;
    }

    boolean move(int key) {
        if (path == null) return key == KeyEvent.KEYCODE_DPAD_UP || key == KeyEvent.KEYCODE_DPAD_DOWN
                || key == KeyEvent.KEYCODE_DPAD_LEFT || key == KeyEvent.KEYCODE_DPAD_RIGHT;
        if (turning) return true;
        if (pendingFocus != null && pendingFocus.hasFocus()) {
            focusRequest++;
            pendingFocus = null;
        }
        if (key == KeyEvent.KEYCODE_DPAD_LEFT || key == KeyEvent.KEYCODE_DPAD_RIGHT) settleBrowse();
        ListView current = pendingFocus != null ? pendingFocus
                : regions.hasFocus() ? regions : providers.hasFocus() ? providers : channels;
        if (moving == null && current == channels && channels.hasFocus() && pendingFocus == null
                && (key == KeyEvent.KEYCODE_DPAD_DOWN || key == KeyEvent.KEYCODE_DPAD_UP)) {
            if (pendingBrowse != null || continueAcrossDirectory(key == KeyEvent.KEYCODE_DPAD_DOWN)) return true;
        }
        // A second key can arrive before a newly expanded ListView has laid out its children.
        if ((!current.hasFocus() || current.getChildCount() == 0)
                && (key == KeyEvent.KEYCODE_DPAD_DOWN || key == KeyEvent.KEYCODE_DPAD_UP)) {
            int next = Math.max(0, current.getSelectedItemPosition()) + (key == KeyEvent.KEYCODE_DPAD_DOWN ? 1 : -1);
            if (next >= 0 && next < current.getCount()) {
                focusColumn(current, next);
            }
            return true;
        }
        if (key == KeyEvent.KEYCODE_DPAD_UP && current.getSelectedItemPosition() == 0) return true;
        if (key == KeyEvent.KEYCODE_DPAD_LEFT) {
            if (current == channels) {
                String channel = focusedChannel();
                if (channel != null && !isSingleColumn()) browsedChannels.put(path, channel);
                if (isSingleColumn()) {
                    if (moving == null) nextMode(current);
                } else {
                    focusColumn(providers, currentProviderIndex());
                }
            } else if (current == providers) {
                if (!isTwoColumnMode() && (isThreeColumnMode() || hasMultipleRegions())) {
                    if (!isThreeColumnMode() && ui.compact() && !expanded) {
                        expanded = true;
                        layoutColumns();
                    }
                    focusColumn(regions, currentRegionIndex());
                } else if (moving == null) {
                    nextMode(current);
                }
            } else if (moving == null) nextMode(current);
            return true;
        }
        if (key == KeyEvent.KEYCODE_DPAD_RIGHT) {
            if (current == regions) focusColumn(providers, currentProviderIndex());
            else if (current == providers) {
                if (moving != null && !moving.isChannel) return true;
                focusColumn(channels, channelRow(path, null));
            }
            return true;
        }
        return false;
    }
}
