package local.beck.iptv;

import android.graphics.Typeface;
import android.icu.text.RelativeDateTimeFormatter;
import android.icu.text.RelativeDateTimeFormatter.AbsoluteUnit;
import android.icu.text.RelativeDateTimeFormatter.Direction;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.*;
import android.widget.*;
import java.text.DateFormat;
import java.text.SimpleDateFormat;
import java.util.Collections;
import java.util.Date;
import java.util.List;
import org.json.JSONObject;

/** Anchored in the playback HUD. No separate screen or dialog for programme details. */
final class ChannelGuidePopup extends LinearLayout {
    private final LiveActivity ui;
    private final Runnable focusSummary;
    private final TextView message;
    private final ListView list;
    private final Rows adapter = new Rows();
    private final DateFormat clock;
    private final SimpleDateFormat date;
    private final Object relative; // RelativeDateTimeFormatter on API 24+
    private final HorizontalScrollView dateStrip;
    private final LinearLayout dates;
    private Long selectedDay;
    private List<Integer> visibleRows = Collections.emptyList();
    private ChannelGuideData data;
    private int expanded = -1;
    private static final int WHITE = 0xfff5f5f7, MUTED = 0xffbdc6d1, INK = 0xff10141b;

    ChannelGuidePopup(LiveActivity ui, Runnable focusSummary) {
        super(ui);
        this.ui = ui;
        this.focusSummary = focusSummary;
        clock = android.text.format.DateFormat.getTimeFormat(ui);
        date = new SimpleDateFormat(android.text.format.DateFormat.getBestDateTimePattern(
                ui.interfaceLocale(), "Md"), ui.interfaceLocale());
        relative = android.os.Build.VERSION.SDK_INT >= 24
                ? RelativeDateTimeFormatter.getInstance(ui.interfaceLocale()) : null;
        setOrientation(VERTICAL);
        setPadding(dp(12), dp(10), dp(12), dp(10));
        setBackground(MenuMaterial.panel(this, 18));
        setVisibility(GONE);

        // Share spare space on short schedules and scroll to focused dates on longer ones.
        dateStrip = new HorizontalScrollView(ui);
        dateStrip.setHorizontalScrollBarEnabled(false);
        dateStrip.setFocusable(false);
        dateStrip.setFillViewport(true);
        dateStrip.setVisibility(GONE);
        dates = new LinearLayout(ui);
        dates.setGravity(Gravity.CENTER_VERTICAL);
        dates.setBackground(rounded(MenuMaterial.isLight(this) ? 0xFFD9DFE8 : 0x16ffffff, 12));
        dates.setPadding(dp(3), dp(3), dp(3), dp(3));
        dateStrip.addView(dates, new FrameLayout.LayoutParams(-2, -2));
        LayoutParams dateParams = new LayoutParams(-1, -2);
        dateParams.setMargins(0, 0, 0, dp(6));
        addView(dateStrip, dateParams);

        message = text(14, false, MUTED);
        message.setSingleLine(false);
        message.setMaxLines(3);
        message.setGravity(Gravity.CENTER);
        message.setPadding(dp(12), 0, dp(12), 0);
        addView(message, new LayoutParams(-1, 0, 1));

        list = new ListView(ui);
        list.setDivider(null);
        list.setSelector(new ColorDrawable(0));
        list.setVerticalScrollBarEnabled(false);
        list.setAdapter(adapter);
        list.setOnItemClickListener((parent, view, pos, id) -> {
            expanded = expanded == pos ? -1 : pos;
            adapter.notifyDataSetChanged();
            list.setSelectionFromTop(pos, Math.max(0, Math.min(view.getTop(), list.getHeight() / 3)));
        });
        addView(list, new LayoutParams(-1, 0, 1));
    }

    void open() {
        list.setVisibility(GONE);
        message.setText(R.string.working);
        message.setVisibility(VISIBLE);
        animate().cancel();
        setVisibility(VISIBLE);
        if (android.animation.ValueAnimator.areAnimatorsEnabled()) {
            setAlpha(0f);
            setTranslationY(dp(10));
            animate().alpha(1f).translationY(0f).setDuration(170)
                    .setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
        } else {
            setAlpha(1f);
            setTranslationY(0f);
        }
        setFocusable(true);
        requestFocus();
    }

    void close() {
        animate().cancel();
        setAlpha(1f);
        setTranslationY(0f);
        setVisibility(GONE);
        setFocusable(false);
        expanded = -1;
        data = null;
        selectedDay = null;
        visibleRows = Collections.emptyList();
        dateStrip.setVisibility(GONE);
        dates.removeAllViews();
        adapter.notifyDataSetChanged();
    }

    private String dayLabel(long day) {
        if (android.os.Build.VERSION.SDK_INT >= 24 && relative instanceof RelativeDateTimeFormatter fmt) {
            if (day == data.today) return fmt.format(Direction.THIS, AbsoluteUnit.DAY);
            if (day == data.tomorrow) return fmt.format(Direction.NEXT, AbsoluteUnit.DAY);
            if (day == data.yesterday) return fmt.format(Direction.LAST, AbsoluteUnit.DAY);
        } else {
            long nowMs = System.currentTimeMillis();
            if (day == data.today) return android.text.format.DateUtils.getRelativeTimeSpanString(nowMs, nowMs, android.text.format.DateUtils.DAY_IN_MILLIS).toString();
            if (day == data.tomorrow) return android.text.format.DateUtils.getRelativeTimeSpanString(nowMs + android.text.format.DateUtils.DAY_IN_MILLIS, nowMs, android.text.format.DateUtils.DAY_IN_MILLIS).toString();
            if (day == data.yesterday) return android.text.format.DateUtils.getRelativeTimeSpanString(nowMs - android.text.format.DateUtils.DAY_IN_MILLIS, nowMs, android.text.format.DateUtils.DAY_IN_MILLIS).toString();
        }
        return date.format(new Date(day * 1000L));
    }

    private void paintTab(TextView tab) {
        boolean selected = tab.getTag().equals(selectedDay);
        tab.setSelected(selected);
        tab.setTextColor(tab.hasFocus() ? MenuMaterial.focusedInk(ui)
                : selected ? MenuMaterial.primaryInk(ui) : MenuMaterial.secondaryInk(ui));
        tab.setBackground(tab.hasFocus() ? MenuMaterial.highlight(tab, 10)
                : selected ? rounded(MenuMaterial.isLight(this) ? 0x220071e3 : 0x24ffffff, 10) : null);
    }

    private void updateTabs() {
        boolean focused = dates.hasFocus();
        dates.removeAllViews();
        dateStrip.setVisibility(data.rows.length() == 0 ? GONE : VISIBLE);
        if (data.rows.length() == 0) return;
        for (Long day : data.days.keySet()) {
            TextView tab = text(13, true, WHITE);
            tab.setTag(day);
            tab.setText(dayLabel(day));
            tab.setGravity(Gravity.CENTER);
            tab.setMinHeight(dp(32));
            tab.setPadding(dp(8), 0, dp(8), 0);
            tab.setFocusable(true);
            tab.setOnFocusChangeListener((v, focus) -> {
                if (focus) selectDay(day);
                paintTab(tab);
            });
            tab.setOnClickListener(v -> {
                selectDay(day);
                enterDay();
            });
            paintTab(tab);
            dates.addView(tab, new LayoutParams(-2, -2, 1));
        }
        if (focused) focusDay(0);
    }

    private void focusDay(int step) {
        View current = dates.findViewWithTag(selectedDay);
        if (current == null) return;
        int index = dates.indexOfChild(current) + step;
        if (index >= 0 && index < dates.getChildCount()) dates.getChildAt(index).requestFocus();
    }

    private void selectDay(Long day) {
        if (day.equals(selectedDay)) return;
        selectedDay = day;
        for (int i = 0; i < dates.getChildCount(); i++) paintTab((TextView) dates.getChildAt(i));
        showDay(null, false);
    }

    private int preferredRow() {
        int row = visibleRows.indexOf(data.current);
        if (row < 0) row = visibleRows.indexOf(data.next);
        return row >= 0 ? row : selectedDay < data.today ? visibleRows.size() - 1 : 0;
    }

    private void focusRow(int row) {
        list.requestFocus();
        list.setSelectionFromTop(row, row > 0 ? dp(40) : 0);
    }

    private void enterDay() {
        if (list.isShown()) focusRow(preferredRow());
        else focusSummary.run();
    }

    void focusLastProgramme() {
        if (list.isShown()) focusRow(visibleRows.size() - 1);
        else if (dates.isShown()) focusDay(0);
        else requestFocus();
    }

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        int key = event.getKeyCode();
        if (key < KeyEvent.KEYCODE_DPAD_UP || key > KeyEvent.KEYCODE_DPAD_RIGHT) {
            return super.dispatchKeyEvent(event);
        }
        // This popup owns each direction press. Sending it to ListView too
        // can advance focus again after the selection has already changed.
        if (event.getAction() != KeyEvent.ACTION_DOWN || event.getRepeatCount() != 0) return true;
        if (key == KeyEvent.KEYCODE_DPAD_LEFT || key == KeyEvent.KEYCODE_DPAD_RIGHT) {
            if (dates.isShown()) focusDay(key == KeyEvent.KEYCODE_DPAD_RIGHT ? 1 : -1);
        } else if (list.hasFocus()) {
            int current = list.getSelectedItemPosition();
            if (current < 0) {
                if (list.getCount() > 0) list.setSelection(0);
                return true;
            }
            int next = current + (key == KeyEvent.KEYCODE_DPAD_DOWN ? 1 : -1);
            if (next >= 0 && next < list.getCount()) list.setSelection(next);
            else if (next < 0 && dates.isShown()) focusDay(0);
            else if (next == list.getCount()) focusSummary.run();
        } else if (key == KeyEvent.KEYCODE_DPAD_DOWN) {
            enterDay();
        } else if (!dates.hasFocus() && dates.isShown()) {
            focusDay(0);
        }
        return true;
    }

    boolean hasSnapshot() { return data != null; }

    void render(ChannelGuideData snapshot) {
        boolean initial = data == null;
        boolean datesChanged = initial || data.today != snapshot.today
                || !data.days.keySet().equals(snapshot.days.keySet())
                || (data.rows.length() == 0) != (snapshot.rows.length() == 0);
        int old = list.getSelectedItemPosition();
        JSONObject anchor = null;
        if (list.hasFocus() && old >= 0 && old < visibleRows.size()) {
            anchor = adapter.getItem(old);
        }
        // Follow midnight only for the current day. Keep an explicitly chosen date across refreshes.
        if (initial || selectedDay == null || selectedDay == data.today || !snapshot.days.containsKey(selectedDay))
            selectedDay = snapshot.today;
        boolean ownedFocus = hasFocus();
        data = snapshot;
        clock.setTimeZone(java.util.TimeZone.getDefault());
        if (datesChanged) updateTabs();
        showDay(anchor, old >= 0 && old == expanded);
        if (initial || isFocused() || (ownedFocus && !hasFocus())) {
            if (dates.isShown()) focusDay(0);
            else requestFocus();
        }
    }

    private void showDay(JSONObject anchor, boolean keepExpanded) {
        visibleRows = data.days.get(selectedDay);
        expanded = -1;
        int selected = preferredRow();
        if (anchor != null) {
            for (int i = 0; i < visibleRows.size(); i++) {
                JSONObject row = adapter.getItem(i);
                if (anchor.optLong("start") == row.optLong("start") && anchor.optString("title").equals(row.optString("title"))) {
                    selected = i;
                    if (keepExpanded) expanded = i;
                    break;
                }
            }
        }
        boolean empty = visibleRows.isEmpty();
        message.setVisibility(empty ? VISIBLE : GONE);
        if (empty) message.setText(R.string.no_programmes_in_this_period);
        list.setVisibility(empty ? GONE : VISIBLE);
        adapter.notifyDataSetChanged();
        if (!empty) list.setSelectionFromTop(selected, selected > 0 ? dp(40) : 0);
    }

    private final class Rows extends BaseAdapter {
        @Override public int getCount() { return visibleRows.size(); }
        @Override public JSONObject getItem(int i) { return data.rows.optJSONObject(visibleRows.get(i)); }
        @Override public long getItemId(int i) { return getItem(i).optLong("id"); }
        @Override public View getView(int pos, View reuse, ViewGroup parent) {
            Row view = reuse instanceof Row ? (Row) reuse : new Row();
            view.bind(getItem(pos), pos);
            return view;
        }
    }

    private final class Row extends LinearLayout {
        private final TextView time, name, detail, badge;
        private boolean live;
        Row() {
            super(ChannelGuidePopup.this.ui);
            setOrientation(VERTICAL);
            setPadding(dp(10), dp(4), dp(10), dp(4));
            setMinimumHeight(dp(40));
            setGravity(Gravity.CENTER_VERTICAL);
            LinearLayout line = new LinearLayout(ui);
            line.setGravity(Gravity.CENTER_VERTICAL);
            time = text(12, false, MUTED);
            time.setMinWidth(dp(64));
            time.setPaddingRelative(0, 0, dp(6), 0);
            line.addView(time, new LayoutParams(-2, -2));
            name = text(14, true, WHITE);
            line.addView(name, new LayoutParams(0, -2, 1));
            badge = text(11, true, WHITE);
            badge.setPadding(dp(6), 0, 0, 0);
            line.addView(badge);
            addView(line, new LayoutParams(-1, -2));
            detail = text(12, false, MUTED);
            detail.setSingleLine(false);
            detail.setMaxLines(5);
            detail.setPadding(0, dp(6), 0, dp(2));
            addView(detail);
        }

        void bind(JSONObject item, int index) {
            int original = visibleRows.get(index);
            live = original == data.current;
            Date start = new Date(item.optLong("start") * 1000L);
            time.setText(clock.format(start));
            String titleText = item.optString("title", "").replaceAll("\\s+", " ").trim();
            name.setSingleLine(index != expanded);
            name.setMaxLines(index == expanded ? 2 : 1);
            name.setText(titleText.isEmpty() ? "—" : titleText);
            badge.setVisibility(live || original == data.next ? VISIBLE : GONE);
            badge.setText(live ? R.string.live_now : R.string.next_up);
            detail.setVisibility(index == expanded ? VISIBLE : GONE);
            if (index == expanded) {
                String desc = item.optString("description", "").trim();
                String subtitle = item.optString("subtitle", "").replaceAll("\\s+", " ").trim();
                String end = item.isNull("stop") ? ui.getString(R.string.end_time_unknown)
                        : clock.format(new Date(item.optLong("stop") * 1000L));
                detail.setText(clock.format(start) + " – " + end + (subtitle.isEmpty() ? "" : "  ·  " + subtitle)
                        + "\n" + (desc.isEmpty() ? ui.getString(R.string.no_description) : desc));
            }
            paintRow();
        }

        @Override public void setSelected(boolean value) {
            super.setSelected(value);
            if (name != null) paintRow();
        }

        private void paintRow() {
            boolean selected = isSelected();
            boolean light = MenuMaterial.isLight(this);
            setBackground(selected ? MenuMaterial.highlight(this, 11) : live ? rounded(light ? 0x1d248a3d : 0x2436d8b4, 11) : null);
            name.setTextColor(selected ? MenuMaterial.focusedInk(ui) : MenuMaterial.primaryInk(ui));
            time.setTextColor(selected ? MenuMaterial.focusedSecondaryInk(ui) : MenuMaterial.secondaryInk(ui));
            detail.setTextColor(selected ? MenuMaterial.focusedSecondaryInk(ui) : MenuMaterial.secondaryInk(ui));
            badge.setTextColor(selected
                    ? (live ? (light ? 0xffd9fbe5 : 0xff006c59) : MenuMaterial.focusedInk(ui))
                    : (live ? (light ? 0xff248a3d : 0xff79eacb) : MenuMaterial.secondaryInk(ui)));
        }
    }

    private TextView text(int sp, boolean bold, int color) {
        TextView text = new TextView(ui);
        text.setSingleLine(true);
        text.setEllipsize(TextUtils.TruncateAt.END);
        text.setTextSize(sp);
        text.setTextColor(color);
        if (bold) text.setTypeface(Typeface.DEFAULT_BOLD);
        return text;
    }

    private GradientDrawable rounded(int color, int radius) {
        GradientDrawable result = new GradientDrawable();
        result.setColor(color);
        result.setCornerRadius(dp(radius));
        return result;
    }

    private int dp(int units) { return ui.dp(units); }
}
