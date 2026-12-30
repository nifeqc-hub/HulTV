package local.beck.iptv;

import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.AbsListView;
import android.widget.AdapterView;
import android.widget.BaseAdapter;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;

/**
 * 2-column stage for programme selection (mirrors tvOS ProgrammeSelectionView):
 * Left column: matched programme categories (OK toggles whole category, Right enters items).
 * Right column: matched programmes in the selected category (OK toggles single item, Left returns).
 */
final class ProgrammeSelectionStage extends LinearLayout {
    static final class Item {
        final String id;
        final String name;

        Item(String id, String name) {
            this.id = id;
            this.name = name;
        }
    }

    static final class Category {
        final String name;
        final List<Item> items;
        final List<String> allIds;

        Category(String name, List<Item> items) {
            this.name = name;
            this.items = items;
            this.allIds = new ArrayList<>(items.size());
            for (Item item : items) this.allIds.add(item.id);
        }
    }

    static final class PackTab {
        final String id;
        final String name;
        final int count;
        final int hiddenCount;

        PackTab(String id, String name, int count, int hiddenCount) {
            this.id = id;
            this.name = name;
            this.count = count;
            this.hiddenCount = hiddenCount;
        }
    }

    interface Callbacks {
        Set<String> visibleIds();
        void toggleBatch(List<String> ids, boolean visible);
        void selectPack(String packId);
        void exitStage();
    }

    private final LiveActivity ui;
    private final List<Category> categories;
    private final Callbacks callbacks;
    private final TextView countPill;
    private final LinearLayout catBox;
    private final LinearLayout itemBox;
    private final TextView catTitle;
    private final TextView itemTitle;
    private final ListView catList;
    private final ListView itemList;
    private final StageAdapter catAdapter;
    private final StageAdapter itemAdapter;

    private Set<String> visibleSet;
    private int activeColumn = 0; // 0 = categories, 1 = items
    private int selectedCategoryIdx = 0;

    ProgrammeSelectionStage(LiveActivity ui, List<Category> categories, List<PackTab> packTabs,
                            String activePackId, Callbacks callbacks) {
        super(ui);
        this.ui = ui;
        this.categories = categories;
        this.callbacks = callbacks;
        this.visibleSet = callbacks.visibleIds();

        setOrientation(VERTICAL);
        setPadding(ui.dp(6), ui.dp(2), ui.dp(6), ui.dp(4));

        // Header
        LinearLayout header = new LinearLayout(ui);
        header.setOrientation(HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setPadding(ui.dp(8), ui.dp(2), ui.dp(8), ui.dp(8));

        LinearLayout titleCol = new LinearLayout(ui);
        titleCol.setOrientation(VERTICAL);
        TextView titleView = new TextView(ui);
        titleView.setText(ui.getString(R.string.programme_selection));
        titleView.setTextColor(MenuMaterial.primaryInk(ui));
        titleView.setTextSize(17.5f);
        titleView.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        titleCol.addView(titleView);

        TextView subtitleView = new TextView(ui);
        subtitleView.setText(ui.getString(R.string.programme_stage_subtitle));
        subtitleView.setTextColor(MenuMaterial.secondaryInk(ui));
        subtitleView.setTextSize(12f);
        titleCol.addView(subtitleView);
        header.addView(titleCol, new LayoutParams(0, -2, 1f));

        countPill = new TextView(ui);
        countPill.setTextColor(emeraldColor());
        countPill.setTextSize(12.5f);
        countPill.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        countPill.setPadding(ui.dp(10), ui.dp(4), ui.dp(10), ui.dp(4));
        GradientDrawable pillBg = new GradientDrawable();
        pillBg.setColor(emeraldTint());
        pillBg.setCornerRadius(ui.dp(12));
        countPill.setBackground(pillBg);
        LayoutParams pillLp = new LayoutParams(-2, -2);
        pillLp.setMarginStart(ui.dp(10));
        header.addView(countPill, pillLp);

        addView(header, new LayoutParams(-1, -2));

        // Optional pack tabs when multiple enabled packs exist
        if (packTabs != null && packTabs.size() > 1) {
            android.widget.HorizontalScrollView tabScroll = new android.widget.HorizontalScrollView(ui);
            tabScroll.setHorizontalScrollBarEnabled(false);
            tabScroll.setFocusable(false);
            LinearLayout tabRow = new LinearLayout(ui);
            tabRow.setOrientation(HORIZONTAL);
            tabRow.setPadding(ui.dp(8), 0, ui.dp(8), ui.dp(8));
            for (PackTab tab : packTabs) {
                boolean active = tab.id.equals(activePackId);
                String label = tab.name + (tab.count > 0 ? " (" + Math.max(0, tab.count - tab.hiddenCount) + "/" + tab.count + ")" : "");
                TextView pill = buildPill(label, active, () -> callbacks.selectPack(tab.id));
                LayoutParams tlp = new LayoutParams(-2, -2);
                tlp.setMarginEnd(ui.dp(8));
                tabRow.addView(pill, tlp);
            }
            tabScroll.addView(tabRow);
            addView(tabScroll, new LayoutParams(-1, -2));
        }

        // Empty state or 2-column stage
        if (categories.isEmpty()) {
            TextView empty = new TextView(ui);
            empty.setText(ui.getString(R.string.programme_stage_empty));
            empty.setTextColor(MenuMaterial.secondaryInk(ui));
            empty.setTextSize(14.5f);
            empty.setGravity(Gravity.CENTER);
            empty.setPadding(ui.dp(24), ui.dp(40), ui.dp(24), ui.dp(40));
            addView(empty, new LayoutParams(-1, 0, 1f));
            catBox = null;
            itemBox = null;
            catTitle = null;
            itemTitle = null;
            catList = null;
            itemList = null;
            catAdapter = null;
            itemAdapter = null;
            updateCountPill();
            return;
        }

        LinearLayout row = new LinearLayout(ui);
        row.setOrientation(HORIZONTAL);
        row.setBaselineAligned(false);
        addView(row, new LayoutParams(-1, 0, 1f));

        // Left column: Categories
        catBox = new LinearLayout(ui);
        catBox.setOrientation(VERTICAL);
        catBox.setPadding(ui.dp(6), ui.dp(8), ui.dp(6), ui.dp(6));
        catTitle = columnHeader(ui.getString(R.string.programme_col_categories));
        catBox.addView(catTitle, new LayoutParams(-1, -2));
        catList = createList(true);
        catAdapter = new StageAdapter();
        catList.setAdapter(catAdapter);
        catBox.addView(catList, new LayoutParams(-1, 0, 1f));
        LayoutParams leftLp = new LayoutParams(0, -1, 0.44f);
        leftLp.setMarginEnd(ui.dp(8));
        row.addView(catBox, leftLp);

        // Right column: Items in selected category
        itemBox = new LinearLayout(ui);
        itemBox.setOrientation(VERTICAL);
        itemBox.setPadding(ui.dp(6), ui.dp(8), ui.dp(6), ui.dp(6));
        itemTitle = columnHeader(ui.getString(R.string.programme_col_items));
        itemBox.addView(itemTitle, new LayoutParams(-1, -2));
        itemList = createList(false);
        itemAdapter = new StageAdapter();
        itemList.setAdapter(itemAdapter);
        itemBox.addView(itemList, new LayoutParams(-1, 0, 1f));
        row.addView(itemBox, new LayoutParams(0, -1, 0.56f));

        wireLists();
        refreshAll();
        applyColumnStyle();
    }

    void requestInitialFocus() {
        if (catList != null) {
            activeColumn = 0;
            applyColumnStyle();
            catList.requestFocus();
            if (catList.getCount() > 0) catList.setSelection(0);
        } else {
            requestFocus();
        }
    }

    boolean handleBack() {
        if (activeColumn == 1 && catList != null) {
            focusColumn(0);
            return true;
        }
        return false;
    }

    private TextView buildPill(String label, boolean active, Runnable onClick) {
        boolean light = MenuMaterial.isLight(this);
        TextView btn = new TextView(ui);
        btn.setText(label);
        btn.setTextSize(13f);
        btn.setTypeface(Typeface.create("sans-serif-medium", active ? Typeface.BOLD : Typeface.NORMAL));
        btn.setPadding(ui.dp(12), ui.dp(6), ui.dp(12), ui.dp(6));
        btn.setFocusable(true);
        btn.setClickable(true);
        Runnable style = () -> {
            GradientDrawable bg = new GradientDrawable();
            bg.setCornerRadius(ui.dp(14));
            if (btn.hasFocus()) {
                bg.setColor(MenuMaterial.focusedFill(ui));
                btn.setTextColor(MenuMaterial.focusedInk(ui));
            } else if (active) {
                bg.setColor(emeraldTint());
                btn.setTextColor(emeraldColor());
            } else {
                bg.setColor(light ? 0xFFD9DFE8 : 0xFF2C2C2E);
                btn.setTextColor(light ? MenuMaterial.primaryInk(ui) : 0xFFD1D1D6);
            }
            btn.setBackground(bg);
        };
        btn.setOnFocusChangeListener((v, f) -> style.run());
        btn.setOnClickListener(v -> onClick.run());
        style.run();
        return btn;
    }

    private TextView columnHeader(String text) {
        TextView tv = new TextView(ui);
        tv.setText(text);
        tv.setTextColor(MenuMaterial.secondaryInk(ui));
        tv.setTextSize(12.5f);
        tv.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        tv.setSingleLine(true);
        tv.setPadding(ui.dp(10), ui.dp(2), ui.dp(10), ui.dp(8));
        return tv;
    }

    private ListView createList(boolean showInactiveSelection) {
        ListView lv = new ListView(ui);
        lv.setDivider(null);
        lv.setCacheColorHint(Color.TRANSPARENT);
        lv.setVerticalScrollBarEnabled(false);
        lv.setVerticalFadingEdgeEnabled(true);
        lv.setFadingEdgeLength(ui.dp(16));
        lv.setSelector(showInactiveSelection
                ? MenuMaterial.selection(lv, false)
                : new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT));
        lv.setDrawSelectorOnTop(false);
        lv.setOnFocusChangeListener((v, focused) -> lv.setSelector(focused
                ? MenuMaterial.selection(lv, true)
                : (showInactiveSelection
                        ? MenuMaterial.selection(lv, false)
                        : new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT))));
        return lv;
    }

    private void wireLists() {
        catList.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int pos, long id) {
                if (pos >= 0 && pos < categories.size() && selectedCategoryIdx != pos) {
                    selectedCategoryIdx = pos;
                    refreshItems();
                }
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) {}
        });

        catList.setOnItemClickListener((parent, view, pos, id) -> {
            if (pos < 0 || pos >= categories.size()) return;
            selectedCategoryIdx = pos;
            Category cat = categories.get(pos);
            boolean allVisible = countVisible(cat.allIds) == cat.allIds.size() && !cat.allIds.isEmpty();
            callbacks.toggleBatch(cat.allIds, !allVisible);
            visibleSet = callbacks.visibleIds();
            refreshAll();
        });

        catList.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN) return false;
            if (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
                int pos = catList.getSelectedItemPosition();
                if (pos >= 0 && pos < categories.size()) {
                    selectedCategoryIdx = pos;
                    refreshItems();
                    if (itemAdapter.getCount() > 0) focusColumn(1);
                }
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT) {
                return true;
            }
            return false;
        });

        itemList.setOnItemClickListener((parent, view, pos, id) -> {
            Category cat = currentCategory();
            if (cat == null || pos < 0 || pos >= cat.items.size()) return;
            Item item = cat.items.get(pos);
            boolean currentlyVisible = visibleSet.contains(item.id);
            callbacks.toggleBatch(java.util.Collections.singletonList(item.id), !currentlyVisible);
            visibleSet = callbacks.visibleIds();
            refreshAll();
        });

        itemList.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN) return false;
            if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT) {
                focusColumn(0);
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
                return true;
            }
            return false;
        });
    }

    private void focusColumn(int target) {
        activeColumn = target;
        applyColumnStyle();
        ListView list = target == 0 ? catList : itemList;
        list.requestFocus();
        if (target == 0 && selectedCategoryIdx < catList.getCount()) {
            catList.setSelection(selectedCategoryIdx);
        }
    }

    private void applyColumnStyle() {
        if (catBox == null || itemBox == null) return;
        LayoutParams leftLp = (LayoutParams) catBox.getLayoutParams();
        LayoutParams rightLp = (LayoutParams) itemBox.getLayoutParams();
        leftLp.weight = activeColumn == 0 ? 0.44f : 0.30f;
        rightLp.weight = activeColumn == 0 ? 0.56f : 0.70f;
        catBox.setLayoutParams(leftLp);
        itemBox.setLayoutParams(rightLp);
        catBox.setBackground(columnBg(activeColumn == 0));
        itemBox.setBackground(columnBg(activeColumn == 1));
        catTitle.setTextColor(activeColumn == 0 ? MenuMaterial.primaryInk(ui) : MenuMaterial.secondaryInk(ui));
        itemTitle.setTextColor(activeColumn == 1 ? MenuMaterial.primaryInk(ui) : MenuMaterial.secondaryInk(ui));
    }

    private GradientDrawable columnBg(boolean active) {
        boolean light = MenuMaterial.isLight(this);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(ui.dp(14));
        if (light) {
            bg.setColor(active ? 0xFFF3F5F9 : 0xFFDDE2EA);
        } else {
            bg.setColor(active ? 0xFF252528 : 0xFF1F1F22);
        }
        return bg;
    }

    private Category currentCategory() {
        if (categories.isEmpty()) return null;
        if (selectedCategoryIdx < 0 || selectedCategoryIdx >= categories.size()) selectedCategoryIdx = 0;
        return categories.get(selectedCategoryIdx);
    }

    private int countVisible(List<String> ids) {
        int n = 0;
        for (String id : ids) if (visibleSet.contains(id)) n++;
        return n;
    }

    private LiveActivity.CatalogueMark markOf(int visible, int total) {
        if (visible <= 0 || total <= 0) return LiveActivity.CatalogueMark.NONE;
        return visible >= total ? LiveActivity.CatalogueMark.ALL : LiveActivity.CatalogueMark.PARTIAL;
    }

    private void refreshAll() {
        List<Row> catRows = new ArrayList<>(categories.size());
        for (Category cat : categories) {
            int vis = countVisible(cat.allIds);
            int total = cat.allIds.size();
            catRows.add(new Row(cat.name, vis + "/" + total, markOf(vis, total), true));
        }
        catAdapter.setRows(catRows);
        refreshItems();
        updateCountPill();
    }

    private void refreshItems() {
        Category cat = currentCategory();
        List<Row> rows = new ArrayList<>();
        if (cat != null) {
            itemTitle.setText(ui.getString(R.string.programme_col_named, cat.name));
            for (Item item : cat.items) {
                boolean vis = visibleSet.contains(item.id);
                rows.add(new Row(item.name, "", vis ? LiveActivity.CatalogueMark.ALL : LiveActivity.CatalogueMark.NONE, false));
            }
        }
        itemAdapter.setRows(rows);
    }

    private void updateCountPill() {
        int total = 0;
        int vis = 0;
        for (Category cat : categories) {
            total += cat.allIds.size();
            vis += countVisible(cat.allIds);
        }
        countPill.setText(ui.getString(R.string.programme_included_count, vis, total));
    }

    private int emeraldColor() { return MenuMaterial.isLight(this) ? 0xFF248A3D : 0xFF30D158; }
    private int emeraldTint() { return MenuMaterial.isLight(this) ? 0x1D248A3D : 0x2630D158; }
    private int amberColor() { return MenuMaterial.isLight(this) ? 0xFFC96A00 : 0xFFFF9F0A; }
    private int amberTint() { return MenuMaterial.isLight(this) ? 0x1DC96A00 : 0x26FF9F0A; }
    private int neutralColor() { return MenuMaterial.isLight(this) ? 0xFF6E6E73 : 0xFF98989D; }

    private record Row(String title, String countText, LiveActivity.CatalogueMark mark, boolean hasChildren) {}

    private final class StageAdapter extends BaseAdapter {
        private List<Row> rows = new ArrayList<>();

        void setRows(List<Row> next) {
            this.rows = next;
            notifyDataSetChanged();
        }

        @Override public int getCount() { return rows.size(); }
        @Override public Row getItem(int position) { return rows.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override
        public View getView(int position, View convertView, ViewGroup parent) {
            Holder holder;
            if (convertView != null && convertView.getTag() instanceof Holder h) {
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
                title.setTextColor(MenuMaterial.rowPrimaryColor(ProgrammeSelectionStage.this));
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
                holder = new Holder(row, bar, icon, title, count, barBg, rowBg);
                row.setTag(holder);
                convertView = row;
            }

            Row item = rows.get(position);
            int accent;
            String glyph;
            if (item.mark == LiveActivity.CatalogueMark.ALL) {
                accent = emeraldColor();
                glyph = "✓";
                holder.barBg.setColor(accent);
                holder.rowBg.setColor(emeraldTint());
                holder.bar.setBackground(holder.barBg);
                holder.root.setBackground(holder.rowBg);
            } else if (item.mark == LiveActivity.CatalogueMark.PARTIAL) {
                accent = amberColor();
                glyph = "−";
                holder.barBg.setColor(accent);
                holder.rowBg.setColor(amberTint());
                holder.bar.setBackground(holder.barBg);
                holder.root.setBackground(holder.rowBg);
            } else {
                accent = neutralColor();
                glyph = "○";
                holder.bar.setBackground(null);
                holder.root.setBackground(null);
            }

            holder.icon.setText(glyph);
            holder.icon.setTextColor(accent);
            holder.title.setText(item.title);
            holder.title.setTextColor(item.mark == LiveActivity.CatalogueMark.NONE
                    ? MenuMaterial.rowSecondaryColor(ProgrammeSelectionStage.this)
                    : MenuMaterial.rowPrimaryColor(ProgrammeSelectionStage.this));

            if (item.countText.isEmpty() && !item.hasChildren) {
                holder.count.setVisibility(GONE);
            } else {
                holder.count.setVisibility(VISIBLE);
                holder.count.setText(item.hasChildren ? item.countText + " ›" : item.countText);
                holder.count.setTextColor(item.mark == LiveActivity.CatalogueMark.NONE ? neutralColor() : accent);
            }
            return convertView;
        }
    }

    private record Holder(LinearLayout root, View bar, TextView icon, TextView title, TextView count,
                          GradientDrawable barBg, GradientDrawable rowBg) {}
}
