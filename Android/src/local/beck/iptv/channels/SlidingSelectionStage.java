package local.beck.iptv;

import android.graphics.Color;
import android.graphics.RenderEffect;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.text.TextUtils;
import android.transition.AutoTransition;
import android.transition.TransitionManager;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.AbsListView;
import android.widget.AdapterView;
import android.widget.BaseAdapter;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;

/**
 * 2-column sliding stage with blurred fading 3rd-column peek for channel selection.
 * Window 1 (L1/L2 active): 34% L1 | 52% L2 | 14% L3 peek (blurred + right fade)
 * Window 2 (L3 active):    14% L1 peek (blurred + left fade) | 34% L2 | 52% L3
 */
final class SlidingSelectionStage extends LinearLayout {
    static final class FolderItem {
        final String label;
        final List<String> channelIds;

        FolderItem(String label, List<String> channelIds) {
            this.label = label;
            this.channelIds = channelIds;
        }
    }

    static final class CategoryItem {
        final String label;
        final List<FolderItem> folders;
        final List<String> allChannelIds;

        CategoryItem(String label, List<FolderItem> folders, List<String> allChannelIds) {
            this.label = label;
            this.folders = folders;
            this.allChannelIds = allChannelIds;
        }
    }

    static final class PackTab {
        final String id;
        final String name;
        final int hiddenCount;

        PackTab(String id, String name, int hiddenCount) {
            this.id = id;
            this.name = name;
            this.hiddenCount = hiddenCount;
        }
    }

    interface Callbacks {
        Set<String> selectedIds();
        String channelName(String id);
        void toggleBatch(List<String> ids, boolean enabled);
        void toggleSingle(String id, boolean enabled);
        void openSelectedDirectory();
        void exitStage();
        default void selectPack(String packId) {}
    }

    private int emeraldColor() { return MenuMaterial.isLight(this) ? 0xFF248A3D : 0xFF30D158; }
    private int emeraldTint() { return MenuMaterial.isLight(this) ? 0x1D248A3D : 0x2630D158; }
    private int amberColor() { return MenuMaterial.isLight(this) ? 0xFFC96A00 : 0xFFFF9F0A; }
    private int amberTint() { return MenuMaterial.isLight(this) ? 0x1DC96A00 : 0x26FF9F0A; }
    private int neutralColor() { return MenuMaterial.isLight(this) ? 0xFF6E6E73 : 0xFF98989D; }

    private final LiveActivity ui;
    private final List<CategoryItem> categories;
    private final Callbacks callbacks;

    private final TextView breadcrumbView;
    private final TextView selectedPillView;
    private final LinearLayout stageRow;

    private final ColumnSlot col1;
    private final ColumnSlot col2;
    private final ColumnSlot col3;

    private int activeColumn = 0; // 0 = L1, 1 = L2, 2 = L3
    private int selectedCategoryIdx = 0; // index into categories (0-based; L1 row 0 is "Selected Channels")
    private int selectedFolderIdx = 0;
    private Set<String> selectedSet;

    SlidingSelectionStage(LiveActivity ui, List<CategoryItem> categories, Callbacks callbacks) {
        this(ui, categories, null, "", callbacks);
    }

    SlidingSelectionStage(LiveActivity ui, List<CategoryItem> categories, List<PackTab> packTabs,
                          String activePackId, Callbacks callbacks) {
        super(ui);
        this.ui = ui;
        this.categories = categories;
        this.callbacks = callbacks;
        this.selectedSet = callbacks.selectedIds();

        setOrientation(VERTICAL);
        setPadding(ui.dp(6), ui.dp(2), ui.dp(6), ui.dp(4));

        // Top header bar: breadcrumb + selected count pill + concise key hint
        LinearLayout header = new LinearLayout(ui);
        header.setOrientation(HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setPadding(ui.dp(8), ui.dp(2), ui.dp(8), ui.dp(8));

        boolean light = MenuMaterial.isLight(this);
        breadcrumbView = new TextView(ui);
        breadcrumbView.setTextColor(MenuMaterial.primaryInk(ui));
        breadcrumbView.setTextSize(17f);
        breadcrumbView.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        breadcrumbView.setSingleLine(true);
        breadcrumbView.setEllipsize(TextUtils.TruncateAt.MIDDLE);
        header.addView(breadcrumbView, new LayoutParams(0, -2, 1f));

        selectedPillView = new TextView(ui);
        selectedPillView.setTextColor(emeraldColor());
        selectedPillView.setTextSize(13f);
        selectedPillView.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        selectedPillView.setPadding(ui.dp(10), ui.dp(4), ui.dp(10), ui.dp(4));
        GradientDrawable pillBg = new GradientDrawable();
        pillBg.setColor(emeraldTint());
        pillBg.setCornerRadius(ui.dp(12));
        selectedPillView.setBackground(pillBg);
        LayoutParams pillLp = new LayoutParams(-2, -2);
        pillLp.setMarginStart(ui.dp(10));
        header.addView(selectedPillView, pillLp);

        TextView hintView = new TextView(ui);
        hintView.setText(ui.getString(R.string.channel_stage_hint));
        hintView.setTextColor(MenuMaterial.secondaryInk(ui));
        hintView.setTextSize(12.5f);
        LayoutParams hintLp = new LayoutParams(-2, -2);
        hintLp.setMarginStart(ui.dp(12));
        header.addView(hintView, hintLp);

        addView(header, new LayoutParams(-1, -2));

        if (packTabs != null && !packTabs.isEmpty()) {
            android.widget.HorizontalScrollView tabScroll = new android.widget.HorizontalScrollView(ui);
            tabScroll.setHorizontalScrollBarEnabled(false);
            tabScroll.setFocusable(false);
            LinearLayout tabRow = new LinearLayout(ui);
            tabRow.setOrientation(HORIZONTAL);
            tabRow.setPadding(ui.dp(8), 0, ui.dp(8), ui.dp(8));
            for (PackTab tab : packTabs) {
                boolean active = tab.id.equals(activePackId);
                android.widget.Button pill = new android.widget.Button(ui);
                pill.setAllCaps(false);
                pill.setText(tab.hiddenCount > 0 ? ui.getString(R.string.channel_stage_hidden_pill, tab.name, tab.hiddenCount) : tab.name);
                pill.setTextSize(13f);
                pill.setPadding(ui.dp(14), ui.dp(6), ui.dp(14), ui.dp(6));
                pill.setMinimumHeight(0);
                pill.setMinHeight(0);
                pill.setMinimumWidth(0);
                pill.setMinWidth(0);
                pill.setFocusable(true);
                Runnable stylePill = () -> {
                    GradientDrawable bg = new GradientDrawable();
                    bg.setCornerRadius(ui.dp(14));
                    if (pill.hasFocus()) {
                        bg.setColor(MenuMaterial.focusedFill(ui));
                        pill.setTextColor(MenuMaterial.focusedInk(ui));
                    } else if (active) {
                        bg.setColor(emeraldTint());
                        pill.setTextColor(emeraldColor());
                    } else {
                        bg.setColor(light ? 0xFFD9DFE8 : 0xFF2C2C2E);
                        pill.setTextColor(light ? MenuMaterial.primaryInk(ui) : 0xFFD1D1D6);
                    }
                    pill.setBackground(bg);
                };
                pill.setOnFocusChangeListener((v, f) -> stylePill.run());
                pill.setOnClickListener(v -> callbacks.selectPack(tab.id));
                stylePill.run();
                LayoutParams tlp = new LayoutParams(-2, -2);
                tlp.setMarginEnd(ui.dp(8));
                tabRow.addView(pill, tlp);
            }
            tabScroll.addView(tabRow);
            addView(tabScroll, new LayoutParams(-1, -2));
        }

        // 3-column sliding stage
        stageRow = new LinearLayout(ui);
        stageRow.setOrientation(HORIZONTAL);
        stageRow.setClipChildren(true);
        addView(stageRow, new LayoutParams(-1, 0, 1f));

        col1 = new ColumnSlot(0);
        col2 = new ColumnSlot(1);
        col3 = new ColumnSlot(2);

        stageRow.addView(col1.root, columnParams(0.34f, 0, ui.dp(6)));
        stageRow.addView(col2.root, columnParams(0.52f, ui.dp(6), ui.dp(6)));
        stageRow.addView(col3.root, columnParams(0.14f, ui.dp(6), 0));

        wireColumn1();
        wireColumn2();
        wireColumn3();

        refreshAll();
        applyStageWeights(false);
    }

    void requestInitialFocus() {
        activeColumn = 0;
        applyStageWeights(false);
        col1.list.requestFocus();
        if (col1.list.getCount() > 1) {
            col1.list.setSelection(1);
            selectedCategoryIdx = 0;
        } else if (col1.list.getCount() > 0) {
            col1.list.setSelection(0);
        }
        refreshDependentColumns();
    }

    boolean handleBack() {
        if (activeColumn == 2) {
            focusColumn(1, true);
            return true;
        }
        if (activeColumn == 1) {
            focusColumn(0, true);
            return true;
        }
        return false;
    }

    private LayoutParams columnParams(float weight, int startMargin, int endMargin) {
        LayoutParams lp = new LayoutParams(0, -1, weight);
        lp.setMarginStart(startMargin);
        lp.setMarginEnd(endMargin);
        return lp;
    }

    private void wireColumn1() {
        col1.list.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                if (pos > 0 && pos - 1 < categories.size() && selectedCategoryIdx != pos - 1) {
                    selectedCategoryIdx = pos - 1;
                    selectedFolderIdx = 0;
                    refreshDependentColumns();
                } else {
                    updateHeader();
                }
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) {}
        });

        col1.list.setOnItemClickListener((parent, view, pos, id) -> {
            if (pos == 0) {
                callbacks.openSelectedDirectory();
                return;
            }
            int catIdx = pos - 1;
            if (catIdx < 0 || catIdx >= categories.size()) return;
            selectedCategoryIdx = catIdx;
            CategoryItem cat = categories.get(catIdx);
            boolean allSelected = countSelected(cat.allChannelIds) == cat.allChannelIds.size() && !cat.allChannelIds.isEmpty();
            callbacks.toggleBatch(cat.allChannelIds, !allSelected);
            selectedSet = callbacks.selectedIds();
            refreshAll();
        });

        col1.list.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN) return false;
            if (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
                if (event.getRepeatCount() != 0) return true;
                int pos = col1.list.getSelectedItemPosition();
                if (pos == 0) {
                    callbacks.openSelectedDirectory();
                    return true;
                }
                if (pos > 0 && pos - 1 < categories.size()) {
                    selectedCategoryIdx = pos - 1;
                    refreshDependentColumns();
                    if (col2.adapter.getCount() > 0) focusColumn(1, true);
                }
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT) {
                // At L1 there is nothing to the left; ignore Left key (Back key still exits).
                return true;
            }
            return false;
        });
    }

    private void wireColumn2() {
        col2.list.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                CategoryItem cat = currentCategory();
                if (cat != null && pos >= 0 && pos < cat.folders.size() && selectedFolderIdx != pos) {
                    selectedFolderIdx = pos;
                    refreshColumn3();
                    updateHeader();
                }
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) {}
        });

        col2.list.setOnItemClickListener((parent, view, pos, id) -> {
            CategoryItem cat = currentCategory();
            if (cat == null || pos < 0 || pos >= cat.folders.size()) return;
            selectedFolderIdx = pos;
            FolderItem folder = cat.folders.get(pos);
            boolean allSelected = countSelected(folder.channelIds) == folder.channelIds.size() && !folder.channelIds.isEmpty();
            callbacks.toggleBatch(folder.channelIds, !allSelected);
            selectedSet = callbacks.selectedIds();
            refreshAll();
        });

        col2.list.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN) return false;
            if (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
                if (event.getRepeatCount() != 0) return true;
                int pos = col2.list.getSelectedItemPosition();
                CategoryItem cat = currentCategory();
                if (cat != null && pos >= 0 && pos < cat.folders.size()) {
                    selectedFolderIdx = pos;
                    refreshColumn3();
                    if (col3.adapter.getCount() > 0) focusColumn(2, true);
                }
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT) {
                if (event.getRepeatCount() != 0) return true;
                focusColumn(0, true);
                return true;
            }
            return false;
        });
    }

    private void wireColumn3() {
        col3.list.setOnItemClickListener((parent, view, pos, id) -> {
            FolderItem folder = currentFolder();
            if (folder == null || pos < 0 || pos >= folder.channelIds.size()) return;
            String channelId = folder.channelIds.get(pos);
            boolean saved = selectedSet.contains(channelId);
            callbacks.toggleSingle(channelId, !saved);
            selectedSet = callbacks.selectedIds();
            refreshAll();
        });

        col3.list.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN) return false;
            if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT) {
                if (event.getRepeatCount() != 0) return true;
                focusColumn(1, true);
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
                return true;
            }
            return false;
        });
    }

    private void focusColumn(int target, boolean animate) {
        activeColumn = target;
        applyStageWeights(animate);
        ColumnSlot slot = target == 0 ? col1 : target == 1 ? col2 : col3;
        slot.list.setFocusable(true);
        slot.list.setFocusableInTouchMode(true);
        slot.list.requestFocus();
        if (target == 1 && selectedFolderIdx < col2.list.getCount()) {
            col2.list.setSelection(selectedFolderIdx);
        } else if (target == 0 && selectedCategoryIdx + 1 < col1.list.getCount()) {
            col1.list.setSelection(selectedCategoryIdx + 1);
        }
        updateHeader();
    }

    private void applyStageWeights(boolean animate) {
        if (animate && android.animation.ValueAnimator.areAnimatorsEnabled()) {
            AutoTransition transition = new AutoTransition();
            transition.setDuration(220);
            transition.setInterpolator(new android.view.animation.DecelerateInterpolator());
            TransitionManager.beginDelayedTransition(stageRow, transition);
        }
        if (activeColumn == 0) {
            setSlotState(col1, 0.68f, VISIBLE, 0, ui.dp(6));
            setSlotState(col2, 0.32f, VISIBLE, ui.dp(6), 0);
            setSlotState(col3, 0f, GONE, 0, 0);
            col1.setPeekState(false, false);
            col2.setPeekState(true, false);
            col3.setPeekState(true, false);
        } else if (activeColumn == 1) {
            setSlotState(col1, 0.18f, VISIBLE, 0, ui.dp(6));
            setSlotState(col2, 0.64f, VISIBLE, ui.dp(6), ui.dp(6));
            setSlotState(col3, 0.18f, VISIBLE, ui.dp(6), 0);
            col1.setPeekState(true, true);
            col2.setPeekState(false, false);
            col3.setPeekState(true, false);
        } else {
            setSlotState(col1, 0f, GONE, 0, 0);
            setSlotState(col2, 0.26f, VISIBLE, 0, ui.dp(6));
            setSlotState(col3, 0.74f, VISIBLE, ui.dp(6), 0);
            col1.setPeekState(true, true);
            col2.setPeekState(true, true);
            col3.setPeekState(false, false);
        }

        col1.setActiveHighlight(activeColumn == 0);
        col2.setActiveHighlight(activeColumn == 1);
        col3.setActiveHighlight(activeColumn == 2);
    }

    private void setSlotState(ColumnSlot slot, float weight, int visibility, int startMargin, int endMargin) {
        slot.root.setVisibility(visibility);
        LayoutParams lp = (LayoutParams) slot.root.getLayoutParams();
        lp.weight = weight;
        lp.setMarginStart(startMargin);
        lp.setMarginEnd(endMargin);
        slot.root.setLayoutParams(lp);
    }

    private CategoryItem currentCategory() {
        if (categories.isEmpty()) return null;
        if (selectedCategoryIdx < 0 || selectedCategoryIdx >= categories.size()) selectedCategoryIdx = 0;
        return categories.get(selectedCategoryIdx);
    }

    private FolderItem currentFolder() {
        CategoryItem cat = currentCategory();
        if (cat == null || cat.folders.isEmpty()) return null;
        if (selectedFolderIdx < 0 || selectedFolderIdx >= cat.folders.size()) selectedFolderIdx = 0;
        return cat.folders.get(selectedFolderIdx);
    }

    private int countSelected(List<String> ids) {
        int count = 0;
        for (String id : ids) if (selectedSet.contains(id)) count++;
        return count;
    }

    private LiveActivity.CatalogueMark markOf(int selected, int total) {
        if (selected <= 0 || total <= 0) return LiveActivity.CatalogueMark.NONE;
        return selected >= total ? LiveActivity.CatalogueMark.ALL : LiveActivity.CatalogueMark.PARTIAL;
    }

    private void refreshAll() {
        List<StageRow> rows1 = new ArrayList<>(categories.size() + 1);
        rows1.add(new StageRow(
                ui.getString(R.string.selected_channels),
                String.valueOf(selectedSet.size()),
                selectedSet.isEmpty() ? LiveActivity.CatalogueMark.NONE : LiveActivity.CatalogueMark.ALL,
                true, true));
        for (CategoryItem cat : categories) {
            int chosen = countSelected(cat.allChannelIds);
            int total = cat.allChannelIds.size();
            rows1.add(new StageRow(cat.label, chosen + "/" + total, markOf(chosen, total), true, false));
        }
        col1.adapter.setRows(rows1);
        refreshDependentColumns();
    }

    private void refreshDependentColumns() {
        CategoryItem cat = currentCategory();
        List<StageRow> rows2 = new ArrayList<>();
        if (cat != null) {
            for (FolderItem folder : cat.folders) {
                int chosen = countSelected(folder.channelIds);
                int total = folder.channelIds.size();
                rows2.add(new StageRow(folder.label, chosen + "/" + total, markOf(chosen, total), true, false));
            }
        }
        col2.adapter.setRows(rows2);
        refreshColumn3();
        updateHeader();
    }

    private void refreshColumn3() {
        FolderItem folder = currentFolder();
        List<StageRow> rows3 = new ArrayList<>();
        if (folder != null) {
            for (String id : folder.channelIds) {
                String name = callbacks.channelName(id);
                if (name == null) continue;
                boolean saved = selectedSet.contains(id);
                rows3.add(new StageRow(name, "", saved ? LiveActivity.CatalogueMark.ALL : LiveActivity.CatalogueMark.NONE, false, false));
            }
        }
        col3.adapter.setRows(rows3);
    }

    private void updateHeader() {
        StringBuilder crumb = new StringBuilder(ui.getString(R.string.channel_selection));
        CategoryItem cat = currentCategory();
        if (cat != null && activeColumn >= 1) {
            crumb.append("  ›  ").append(cat.label);
        }
        FolderItem folder = currentFolder();
        if (folder != null && activeColumn >= 2) {
            crumb.append("  ›  ").append(folder.label);
        }
        breadcrumbView.setText(crumb.toString());
        selectedPillView.setText(ui.getString(R.string.selected_channels) + " " + selectedSet.size());
    }

    private record StageRow(String title, String countText, LiveActivity.CatalogueMark mark, boolean hasChildren, boolean isSummary) {}

    private final class ColumnSlot {
        final FrameLayout root;
        final LinearLayout container;
        final TextView titleView;
        final ListView list;
        final View fadeOverlay;
        final StageListAdapter adapter;

        ColumnSlot(int index) {
            root = new FrameLayout(ui);

            container = new LinearLayout(ui);
            container.setOrientation(VERTICAL);
            container.setPadding(ui.dp(6), ui.dp(8), ui.dp(6), ui.dp(6));
            container.setBackground(columnBg(false));

            titleView = new TextView(ui);
            titleView.setText(index == 0 ? ui.getString(R.string.channel_col_category) : index == 1 ? ui.getString(R.string.groups) : ui.getString(R.string.channels));
            titleView.setTextColor(MenuMaterial.secondaryInk(ui));
            titleView.setTextSize(12.5f);
            titleView.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
            titleView.setSingleLine(true);
            titleView.setPadding(ui.dp(10), ui.dp(2), ui.dp(10), ui.dp(8));
            container.addView(titleView, new LayoutParams(-1, -2));

            list = new ListView(ui);
            list.setDivider(null);
            list.setCacheColorHint(Color.TRANSPARENT);
            list.setVerticalScrollBarEnabled(false);
            list.setVerticalFadingEdgeEnabled(true);
            list.setFadingEdgeLength(ui.dp(16));
            list.setSelector(new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT));
            list.setDrawSelectorOnTop(false);
            list.setOnFocusChangeListener((v, focused) -> list.setSelector(focused
                    ? MenuMaterial.selection(list, true)
                    : new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT)));
            adapter = new StageListAdapter();
            list.setAdapter(adapter);
            container.addView(list, new LayoutParams(-1, 0, 1f));

            root.addView(container, new FrameLayout.LayoutParams(-1, -1));

            fadeOverlay = new View(ui);
            fadeOverlay.setClickable(false);
            fadeOverlay.setFocusable(false);
            fadeOverlay.setVisibility(GONE);
            root.addView(fadeOverlay, new FrameLayout.LayoutParams(-1, -1));
        }

        private GradientDrawable columnBg(boolean active) {
            boolean light = MenuMaterial.isLight(SlidingSelectionStage.this);
            GradientDrawable bg = new GradientDrawable();
            bg.setCornerRadius(ui.dp(14));
            if (light) {
                bg.setColor(active ? 0xFFF3F5F9 : 0xFFDDE2EA);
            } else {
                bg.setColor(active ? 0xFF252528 : 0xFF1F1F22);
            }
            return bg;
        }

        void setActiveHighlight(boolean active) {
            container.setBackground(columnBg(active));
            titleView.setTextColor(active ? MenuMaterial.primaryInk(ui) : MenuMaterial.secondaryInk(ui));
        }

        void setPeekState(boolean peeking, boolean fadeLeft) {
            list.setFocusable(!peeking);
            list.setFocusableInTouchMode(!peeking);
            container.setAlpha(peeking ? 0.55f : 1f);
            if (Build.VERSION.SDK_INT >= 31) {
                container.setRenderEffect(peeking
                        ? RenderEffect.createBlurEffect(ui.dp(3), ui.dp(3), Shader.TileMode.CLAMP)
                        : null);
            }
            if (peeking) {
                boolean light = MenuMaterial.isLight(SlidingSelectionStage.this);
                int[] fadeColors = light
                        ? new int[]{0xFAE4E8EE, 0xB8E4E8EE, 0x00E4E8EE}
                        : new int[]{0xF418181A, 0x9918181A, 0x0018181A};
                GradientDrawable fade = new GradientDrawable(
                        fadeLeft ? GradientDrawable.Orientation.LEFT_RIGHT : GradientDrawable.Orientation.RIGHT_LEFT,
                        fadeColors);
                fade.setCornerRadius(ui.dp(14));
                fadeOverlay.setBackground(fade);
                fadeOverlay.setVisibility(VISIBLE);
            } else {
                fadeOverlay.setVisibility(GONE);
            }
        }
    }

    private final class StageListAdapter extends BaseAdapter {
        private List<StageRow> rows = new ArrayList<>();

        void setRows(List<StageRow> next) {
            this.rows = next;
            notifyDataSetChanged();
        }

        @Override public int getCount() { return rows.size(); }
        @Override public StageRow getItem(int position) { return rows.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override
        public View getView(int position, View convertView, ViewGroup parent) {
            RowHolder holder;
            if (convertView != null && convertView.getTag() instanceof RowHolder h) {
                holder = h;
            } else {
                LinearLayout row = new LinearLayout(ui);
                row.setOrientation(HORIZONTAL);
                row.setGravity(Gravity.CENTER_VERTICAL);
                row.setLayoutParams(new AbsListView.LayoutParams(-1, -2));
                row.setMinimumHeight(ui.dp(44));
                row.setPadding(ui.dp(6), ui.dp(8), ui.dp(10), ui.dp(8));

                View bar = new View(ui);
                LayoutParams barLp = new LayoutParams(ui.dp(3), ui.dp(22));
                barLp.setMarginEnd(ui.dp(8));
                row.addView(bar, barLp);

                TextView icon = new TextView(ui);
                icon.setTextSize(14f);
                icon.setTypeface(Typeface.DEFAULT_BOLD);
                icon.setGravity(Gravity.CENTER);
                LayoutParams iconLp = new LayoutParams(ui.dp(20), -2);
                iconLp.setMarginEnd(ui.dp(6));
                row.addView(icon, iconLp);

                TextView title = new TextView(ui);
                title.setTextSize(14.5f);
                title.setTextColor(MenuMaterial.rowPrimaryColor(SlidingSelectionStage.this));
                title.setDuplicateParentStateEnabled(true);
                title.setSingleLine(true);
                title.setEllipsize(TextUtils.TruncateAt.END);
                row.addView(title, new LayoutParams(0, -2, 1f));

                TextView count = new TextView(ui);
                count.setTextSize(12.5f);
                count.setSingleLine(true);
                LayoutParams countLp = new LayoutParams(-2, -2);
                countLp.setMarginStart(ui.dp(8));
                row.addView(count, countLp);

                GradientDrawable barBg = new GradientDrawable();
                barBg.setCornerRadius(ui.dp(2));
                GradientDrawable rowBg = new GradientDrawable();
                rowBg.setCornerRadius(ui.dp(10));
                holder = new RowHolder(row, bar, icon, title, count, barBg, rowBg);
                row.setTag(holder);
                convertView = row;
            }

            StageRow item = rows.get(position);
            boolean light = MenuMaterial.isLight(SlidingSelectionStage.this);
            int emerald = emeraldColor();
            int amber = amberColor();
            int neutral = neutralColor();
            int accent;
            String glyph;
            if (item.mark == LiveActivity.CatalogueMark.ALL) {
                accent = emerald;
                glyph = item.isSummary ? "★" : "✓";
                holder.barBg.setColor(emerald);
                holder.rowBg.setColor(emeraldTint());
                holder.bar.setBackground(holder.barBg);
                holder.root.setBackground(holder.rowBg);
            } else if (item.mark == LiveActivity.CatalogueMark.PARTIAL) {
                accent = amber;
                glyph = "−";
                holder.barBg.setColor(amber);
                holder.rowBg.setColor(amberTint());
                holder.bar.setBackground(holder.barBg);
                holder.root.setBackground(holder.rowBg);
            } else {
                accent = neutral;
                glyph = item.isSummary ? "☆" : "○";
                holder.bar.setBackground(null);
                holder.root.setBackground(null);
            }

            holder.icon.setText(glyph);
            holder.icon.setTextColor(accent);
            holder.title.setText(item.title);
            holder.title.setTextColor(item.mark == LiveActivity.CatalogueMark.NONE
                    ? MenuMaterial.rowSecondaryColor(SlidingSelectionStage.this)
                    : MenuMaterial.rowPrimaryColor(SlidingSelectionStage.this));

            if (item.countText.isEmpty() && !item.hasChildren) {
                holder.count.setVisibility(GONE);
            } else {
                holder.count.setVisibility(VISIBLE);
                holder.count.setText(item.hasChildren ? item.countText + " ›" : item.countText);
                holder.count.setTextColor(item.mark == LiveActivity.CatalogueMark.NONE ? neutral : accent);
            }

            return convertView;
        }
    }

    private record RowHolder(LinearLayout root, View bar, TextView icon, TextView title, TextView count,
                             GradientDrawable barBg, GradientDrawable rowBg) {}
}
