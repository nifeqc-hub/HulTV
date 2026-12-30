package local.beck.iptv;

import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.List;

/** tvOS-matched card list with top pills, optional category tabs, and inline focus actions. */
final class SourceCardPanel extends LinearLayout {
    private final TextView badge;

    private void setBadge(String text, boolean healthy) {
        badge.setVisibility(text == null || text.isEmpty() ? GONE : VISIBLE);
        if (badge.getVisibility() == GONE) return;
        boolean light = MenuMaterial.isLight(this);
        badge.setText("●  " + text);
        badge.setTextColor(healthy ? (light ? 0xff248a3d : 0xff30d158) : MenuMaterial.secondaryInk(ui));
        GradientDrawable background = new GradientDrawable();
        background.setCornerRadius(ui.dp(16));
        background.setColor(healthy ? (light ? 0x1d248a3d : 0x2630d158) : (light ? 0xffd9dfe8 : 0xff2c2c2e));
        badge.setBackground(background);
    }
    static final class PillAction {
        final String id;
        final String label;
        final Runnable onClick;
        final boolean selected;

        PillAction(String label, boolean selected, Runnable onClick) {
            this(null, label, selected, onClick);
        }

        PillAction(String id, String label, boolean selected, Runnable onClick) {
            this.id = id;
            this.label = label;
            this.selected = selected;
            this.onClick = onClick;
        }
    }

    static final class CardAction {
        static final int TONE_REFRESH = 0;
        static final int TONE_EDIT = 1;
        static final int TONE_DELETE = 2;

        final String label;
        final int tone;
        final Runnable onClick;

        CardAction(String label, int tone, Runnable onClick) {
            this.label = label;
            this.tone = tone;
            this.onClick = onClick;
        }
    }

    static final class CardItem {
        final String id;
        final String title;
        final String status;
        final boolean healthy;
        final Runnable onClick;
        final List<CardAction> actions;

        CardItem(String id, String title, String status, boolean healthy,
                 Runnable onClick, List<CardAction> actions) {
            this.id = id;
            this.title = title;
            this.status = status;
            this.healthy = healthy;
            this.onClick = onClick;
            this.actions = actions;
        }
    }

    private final LiveActivity ui;
    private final LinearLayout rowsBox;
    private final ScrollView scroller;
    private final List<RowHolder> holders = new ArrayList<>();
    private RowHolder expandedRow;
    private View initialFocusTarget;

    private static final class RowHolder {
        final String id;
        final LinearLayout cardView;
        final TextView titleView;
        final TextView statusView;
        final LinearLayout actionsBox;
        final List<View> actionButtons = new ArrayList<>();
        boolean healthy;

        RowHolder(String id, LinearLayout cardView, TextView titleView, TextView statusView,
                  boolean healthy, LinearLayout actionsBox) {
            this.id = id;
            this.cardView = cardView;
            this.titleView = titleView;
            this.statusView = statusView;
            this.healthy = healthy;
            this.actionsBox = actionsBox;
        }
    }

    void updateBadge(String text, boolean healthy) {
        setBadge(text, healthy);
    }

    void updateCard(String id, String statusText, boolean healthy) {
        for (RowHolder holder : holders) {
            if (id.equals(holder.id)) {
                holder.healthy = healthy;
                holder.statusView.setText(healthy ? "●  " + statusText : statusText);
                applyItemCardStyle(holder.cardView, holder.titleView, holder.statusView,
                        healthy, holder.cardView.hasFocus());
                return;
            }
        }
    }

    SourceCardPanel(LiveActivity ui, String title, String badgeText, boolean badgeHealthy,
                    List<PillAction> headerActions, List<PillAction> tabs,
                    String addLabel, Runnable onAdd,
                    List<CardItem> items, String emptyText, String focusId) {
        super(ui);
        this.ui = ui;
        setOrientation(VERTICAL);
        setPadding(ui.dp(4), ui.dp(2), ui.dp(4), ui.dp(2));

        // Keep actions on their own row so they cannot squeeze the heading.
        LinearLayout header = new LinearLayout(ui);
        header.setOrientation(HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        TextView titleView = new TextView(ui);
        titleView.setText(title);
        titleView.setTextColor(MenuMaterial.primaryInk(ui));
        titleView.setTextSize(20);
        titleView.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        titleView.setSingleLine(true);
        titleView.setMaxLines(1);
        titleView.setEllipsize(TextUtils.TruncateAt.END);
        header.addView(titleView, new LayoutParams(0, -2, 1f));

        badge = new TextView(ui);
        badge.setSingleLine(true);
        badge.setMaxLines(1);
        badge.setEllipsize(TextUtils.TruncateAt.END);
        badge.setTextSize(13);
        badge.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        badge.setPadding(ui.dp(10), ui.dp(5), ui.dp(10), ui.dp(5));
        LayoutParams badgeLayout = new LayoutParams(-2, -2);
        badgeLayout.setMarginStart(ui.dp(8));
        header.addView(badge, badgeLayout);
        setBadge(badgeText, badgeHealthy);

        LayoutParams headerLayout = new LayoutParams(-1, -2);
        headerLayout.bottomMargin = ui.dp(10);
        addView(header, headerLayout);

        boolean hasActions = headerActions != null && !headerActions.isEmpty();
        boolean hasTabs = tabs != null && !tabs.isEmpty();
        if (hasTabs && hasActions) {
            // Put tabs on the left and compact action pill(s) on the right in one balanced row.
            LinearLayout bar = new LinearLayout(ui);
            bar.setOrientation(HORIZONTAL);
            bar.setGravity(Gravity.CENTER_VERTICAL);
            for (int i = 0; i < tabs.size(); i++) {
                PillAction tab = tabs.get(i);
                View pill = buildPill(tab, true);
                pill.setTag("tab:" + i);
                LayoutParams tlp = new LayoutParams(-2, -2);
                if (i > 0) tlp.setMarginStart(ui.dp(8));
                bar.addView(pill, tlp);
                if (focusId != null && focusId.equals("tab:" + i)) initialFocusTarget = pill;
            }
            bar.addView(new View(ui), new LayoutParams(0, 1, 1f));
            for (int i = 0; i < headerActions.size(); i++) {
                PillAction action = headerActions.get(i);
                View pill = buildPill(action, true);
                LayoutParams alp = new LayoutParams(-2, -2);
                alp.setMarginStart(ui.dp(8));
                bar.addView(pill, alp);
                if (action.id != null && action.id.equals(focusId)) initialFocusTarget = pill;
            }
            LayoutParams barLp = new LayoutParams(-1, -2);
            barLp.bottomMargin = ui.dp(10);
            addView(bar, barLp);
        } else if (hasActions) {
            LinearLayout toolbar = new LinearLayout(ui);
            toolbar.setOrientation(HORIZONTAL);
            toolbar.setGravity(Gravity.CENTER_VERTICAL);
            boolean equalStretch = headerActions.size() >= 3;
            for (PillAction action : headerActions) {
                View pill = buildPill(action, !equalStretch);
                LayoutParams pillLayout = equalStretch ? new LayoutParams(0, -2, 1f) : new LayoutParams(-2, -2);
                if (toolbar.getChildCount() > 0) pillLayout.setMarginStart(ui.dp(8));
                toolbar.addView(pill, pillLayout);
                if (action.id != null && action.id.equals(focusId)) initialFocusTarget = pill;
            }
            LayoutParams toolbarLayout = new LayoutParams(-1, -2);
            toolbarLayout.bottomMargin = ui.dp(10);
            addView(toolbar, toolbarLayout);
        } else if (hasTabs) {
            LinearLayout tabBar = new LinearLayout(ui);
            tabBar.setOrientation(HORIZONTAL);
            tabBar.setGravity(Gravity.CENTER_VERTICAL);
            for (int i = 0; i < tabs.size(); i++) {
                PillAction tab = tabs.get(i);
                View pill = buildPill(tab, true);
                pill.setTag("tab:" + i);
                LayoutParams tlp = new LayoutParams(-2, -2);
                if (i > 0) tlp.setMarginStart(ui.dp(8));
                tabBar.addView(pill, tlp);
                if (focusId != null && focusId.equals("tab:" + i)) initialFocusTarget = pill;
            }
            LayoutParams tblp = new LayoutParams(-1, -2);
            tblp.bottomMargin = ui.dp(10);
            addView(tabBar, tblp);
        }

        // 3. Scrollable card list
        scroller = new ScrollView(ui);
        scroller.setVerticalScrollBarEnabled(false);
        scroller.setClipToPadding(false);
        rowsBox = new LinearLayout(ui);
        rowsBox.setOrientation(VERTICAL);
        rowsBox.setPadding(0, ui.dp(2), 0, ui.dp(8));

        if (addLabel != null && onAdd != null) {
            View addCard = buildAddCard(addLabel, onAdd);
            addCard.setTag("add");
            LayoutParams alp = new LayoutParams(-1, ui.dp(44));
            alp.bottomMargin = ui.dp(8);
            rowsBox.addView(addCard, alp);
            if ("add".equals(focusId) || initialFocusTarget == null) {
                initialFocusTarget = addCard;
            }
        }

        if (items.isEmpty() && emptyText != null) {
            TextView empty = new TextView(ui);
            empty.setText(emptyText);
            empty.setTextColor(MenuMaterial.secondaryInk(ui));
            empty.setTextSize(13);
            empty.setPadding(ui.dp(12), ui.dp(14), ui.dp(12), ui.dp(14));
            rowsBox.addView(empty, new LayoutParams(-1, -2));
        } else {
            for (CardItem item : items) {
                RowHolder holder = buildItemRow(item);
                holders.add(holder);
                if (focusId != null && focusId.equals(item.id)) {
                    initialFocusTarget = holder.cardView;
                } else if (initialFocusTarget == null) {
                    initialFocusTarget = holder.cardView;
                }
            }
        }

        scroller.addView(rowsBox, new ScrollView.LayoutParams(-1, -2));
        addView(scroller, new LayoutParams(-1, 0, 1f));
    }

    void requestInitialFocus() {
        View target = initialFocusTarget;
        if (target == null) return;
        target.post(() -> {
            if (!isAttachedToWindow()) return;
            target.requestFocus();
            int top = target.getTop();
            if (target.getParent() instanceof View && target.getParent() != rowsBox) {
                top = ((View) target.getParent()).getTop();
            }
            scroller.smoothScrollTo(0, Math.max(0, top - ui.dp(80)));
        });
    }

    private View buildPill(PillAction action, boolean compact) {
        TextView btn = new TextView(ui);
        btn.setText(action.label);
        btn.setTextSize(14);
        btn.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        int hPad = ui.dp(compact ? 14 : 8);
        btn.setPadding(hPad, ui.dp(7), hPad, ui.dp(7));
        btn.setGravity(Gravity.CENTER);
        btn.setMinimumHeight(ui.dp(36));
        btn.setMaxLines(1);
        btn.setSingleLine(true);
        btn.setFocusable(true);
        btn.setClickable(true);
        btn.setGravity(Gravity.CENTER);
        applyPillStyle(btn, action.selected, false);
        btn.setOnFocusChangeListener((v, focused) -> {
            applyPillStyle(btn, action.selected, focused);
            if (focused) collapseActions();
        });
        btn.setOnClickListener(v -> {
            if (action.onClick != null) action.onClick.run();
        });
        return btn;
    }

    private void applyPillStyle(TextView btn, boolean selected, boolean focused) {
        boolean light = MenuMaterial.isLight(this);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(ui.dp(18));
        if (focused) {
            bg.setColor(MenuMaterial.focusedFill(ui));
            btn.setTextColor(MenuMaterial.focusedInk(ui));
        } else if (selected) {
            bg.setColor(light ? 0x220071e3 : 0x34f5f5f7);
            btn.setTextColor(light ? 0xff005bb5 : MenuMaterial.primaryInk(ui));
        } else {
            bg.setColor(light ? 0xffd9dfe8 : 0xff2c2c2e);
            btn.setTextColor(light ? MenuMaterial.primaryInk(ui) : 0xffd1d1d6);
        }
        btn.setBackground(bg);
    }

    private View buildAddCard(String label, Runnable onAdd) {
        LinearLayout card = new LinearLayout(ui);
        card.setOrientation(HORIZONTAL);
        card.setGravity(Gravity.CENTER_VERTICAL);
        card.setPadding(ui.dp(14), 0, ui.dp(14), 0);
        card.setFocusable(true);
        card.setClickable(true);

        TextView title = new TextView(ui);
        title.setText("+  " + label);
        title.setTextSize(LiveActivity.ROW_SP);
        title.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        title.setMaxLines(1);
        card.addView(title, new LayoutParams(0, -2, 1f));

        TextView chevron = new TextView(ui);
        chevron.setText("›");
        chevron.setTextSize(16);
        card.addView(chevron, new LayoutParams(-2, -2));

        applyAddCardStyle(card, title, chevron, false);
        card.setOnFocusChangeListener((v, focused) -> {
            applyAddCardStyle(card, title, chevron, focused);
            if (focused) collapseActions();
        });
        card.setOnClickListener(v -> onAdd.run());
        return card;
    }

    private void applyAddCardStyle(LinearLayout card, TextView title, TextView chevron, boolean focused) {
        boolean light = MenuMaterial.isLight(this);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(ui.dp(12));
        if (focused) {
            bg.setColor(MenuMaterial.focusedFill(ui));
            title.setTextColor(MenuMaterial.focusedInk(ui));
            chevron.setTextColor(MenuMaterial.focusedSecondaryInk(ui));
        } else {
            bg.setColor(light ? 0xfff3f5f9 : 0xff2c2c2e);
            title.setTextColor(MenuMaterial.primaryInk(ui));
            chevron.setTextColor(MenuMaterial.secondaryInk(ui));
        }
        card.setBackground(bg);
    }

    private RowHolder buildItemRow(CardItem item) {
        LinearLayout row = new LinearLayout(ui);
        row.setOrientation(HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);

        LinearLayout card = new LinearLayout(ui);
        card.setOrientation(HORIZONTAL);
        card.setGravity(Gravity.CENTER_VERTICAL);
        card.setPadding(ui.dp(14), 0, ui.dp(14), 0);
        card.setFocusable(true);
        card.setClickable(true);

        TextView title = new TextView(ui);
        title.setText(item.title);
        title.setTextSize(LiveActivity.ROW_SP);
        title.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        title.setMaxLines(1);
        title.setEllipsize(TextUtils.TruncateAt.END);
        card.addView(title, new LayoutParams(0, -2, 1f));

        TextView status = new TextView(ui);
        status.setText(item.healthy ? "●  " + item.status : item.status);
        status.setTextSize(13);
        status.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        status.setMaxLines(1);
        status.setMaxWidth(ui.dp(190));
        status.setEllipsize(TextUtils.TruncateAt.END);
        LayoutParams slp = new LayoutParams(-2, -2);
        slp.setMarginStart(ui.dp(10));
        card.addView(status, slp);

        applyItemCardStyle(card, title, status, item.healthy, false);
        row.addView(card, new LayoutParams(0, ui.dp(46), 1f));

        LinearLayout actionsBox = new LinearLayout(ui);
        actionsBox.setOrientation(HORIZONTAL);
        actionsBox.setGravity(Gravity.CENTER_VERTICAL);
        actionsBox.setVisibility(GONE);

        RowHolder holder = new RowHolder(item.id, card, title, status, item.healthy, actionsBox);
        card.setTag(item.id);
        if (item.actions != null && !item.actions.isEmpty()) {
            for (int i = 0; i < item.actions.size(); i++) {
                CardAction act = item.actions.get(i);
                TextView tile = buildActionTile(act, holder, i == 0);
                tile.setTag(item.id);
                LayoutParams tlp = new LayoutParams(ui.dp(56), ui.dp(46));
                tlp.setMarginStart(ui.dp(6));
                actionsBox.addView(tile, tlp);
                holder.actionButtons.add(tile);
            }
        }
        row.addView(actionsBox, new LayoutParams(-2, ui.dp(46)));

        card.setOnFocusChangeListener((v, focused) -> {
            applyItemCardStyle(card, title, status, holder.healthy, focused);
            if (focused) expandRow(holder);
        });
        card.setOnClickListener(v -> {
            if (item.onClick != null) item.onClick.run();
        });
        card.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() == KeyEvent.ACTION_DOWN && keyCode == KeyEvent.KEYCODE_DPAD_RIGHT
                    && !holder.actionButtons.isEmpty()) {
                expandRow(holder);
                holder.actionButtons.get(0).requestFocus();
                return true;
            }
            return false;
        });

        LayoutParams rlp = new LayoutParams(-1, ui.dp(46));
        rlp.bottomMargin = ui.dp(7);
        rowsBox.addView(row, rlp);
        return holder;
    }

    private TextView buildActionTile(CardAction act, RowHolder holder, boolean first) {
        TextView btn = new TextView(ui);
        btn.setText(act.label);
        btn.setTextSize(12);
        btn.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        btn.setGravity(Gravity.CENTER);
        btn.setFocusable(true);
        btn.setClickable(true);
        applyActionTileStyle(btn, act.tone, false);
        btn.setOnFocusChangeListener((v, focused) -> {
            applyActionTileStyle(btn, act.tone, focused);
            if (focused) expandRow(holder);
        });
        btn.setOnClickListener(v -> {
            if (act.onClick != null) act.onClick.run();
        });
        btn.setOnKeyListener((v, keyCode, event) -> {
            if (event.getAction() == KeyEvent.ACTION_DOWN && keyCode == KeyEvent.KEYCODE_DPAD_LEFT && first) {
                holder.cardView.requestFocus();
                return true;
            }
            return false;
        });
        return btn;
    }

    private void expandRow(RowHolder holder) {
        if (expandedRow == holder) return;
        if (expandedRow != null) {
            expandedRow.actionsBox.animate().cancel();
            expandedRow.actionsBox.setAlpha(1f);
            expandedRow.actionsBox.setTranslationX(0f);
            expandedRow.actionsBox.setVisibility(GONE);
        }
        expandedRow = holder;
        if (holder != null && !holder.actionButtons.isEmpty()) {
            holder.actionsBox.animate().cancel();
            holder.actionsBox.setVisibility(VISIBLE);
            if (android.animation.ValueAnimator.areAnimatorsEnabled()) {
                holder.actionsBox.setAlpha(0f);
                holder.actionsBox.setTranslationX(ui.dp(12));
                holder.actionsBox.animate().alpha(1f).translationX(0f).setDuration(160)
                        .setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
            } else {
                holder.actionsBox.setAlpha(1f);
                holder.actionsBox.setTranslationX(0f);
            }
        }
    }

    boolean consumeBack() {
        RowHolder row = expandedRow;
        if (row == null || !row.actionButtons.contains(findFocus())) return false;
        if (row.cardView.requestFocus()) collapseActions();
        return true;
    }

    private void collapseActions() {
        if (expandedRow != null) {
            expandedRow.actionsBox.setVisibility(GONE);
            expandedRow = null;
        }
    }

    private void applyItemCardStyle(LinearLayout card, TextView title, TextView status,
                                    boolean healthy, boolean focused) {
        boolean light = MenuMaterial.isLight(this);
        GradientDrawable bg;
        if (focused) {
            bg = new GradientDrawable();
            bg.setColor(MenuMaterial.focusedFill(ui));
            title.setTextColor(MenuMaterial.focusedInk(ui));
            status.setTextColor(healthy ? (light ? 0xffd9fbe5 : 0xff248a3d) : MenuMaterial.focusedSecondaryInk(ui));
        } else if (healthy) {
            bg = new GradientDrawable(GradientDrawable.Orientation.LEFT_RIGHT,
                    light ? new int[]{0xfff3f5f9, 0xffe4f2e9} : new int[]{0xff2c2c2e, 0xff223428});
            title.setTextColor(MenuMaterial.primaryInk(ui));
            status.setTextColor(light ? 0xff248a3d : 0xff30d158);
        } else {
            bg = new GradientDrawable();
            bg.setColor(light ? 0xfff3f5f9 : 0xff2c2c2e);
            title.setTextColor(light ? MenuMaterial.primaryInk(ui) : 0xffd1d1d6);
            status.setTextColor(MenuMaterial.secondaryInk(ui));
        }
        bg.setCornerRadius(ui.dp(12));
        card.setBackground(bg);
    }

    private void applyActionTileStyle(TextView btn, int tone, boolean focused) {
        boolean light = MenuMaterial.isLight(this);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(ui.dp(12));
        if (focused) {
            bg.setColor(light
                    ? (tone == CardAction.TONE_DELETE ? 0xffd70015
                            : tone == CardAction.TONE_EDIT ? 0xffc96a00 : 0xff0071e3)
                    : MenuMaterial.focusedFill(ui));
            btn.setTextColor(light
                    ? 0xfff5f8fc
                    : (tone == CardAction.TONE_DELETE ? 0xffc62828
                            : tone == CardAction.TONE_EDIT ? 0xffb36b00 : 0xff0071e3));
        } else if (light) {
            int fill = tone == CardAction.TONE_DELETE ? 0x1fd70015
                    : tone == CardAction.TONE_EDIT ? 0x1fc96a00 : 0x1f0071e3;
            int fg = tone == CardAction.TONE_DELETE ? 0xffc40014
                    : tone == CardAction.TONE_EDIT ? 0xffa65600 : 0xff005bb5;
            bg.setColor(fill);
            btn.setTextColor(fg);
        } else {
            int fill = tone == CardAction.TONE_DELETE ? 0x38ff453a
                    : tone == CardAction.TONE_EDIT ? 0x34ff9f0a : 0x380a84ff;
            int fg = tone == CardAction.TONE_DELETE ? 0xffff8a84
                    : tone == CardAction.TONE_EDIT ? 0xffffc566 : 0xff70b8ff;
            bg.setColor(fill);
            btn.setTextColor(fg);
        }
        btn.setBackground(bg);
    }
}
