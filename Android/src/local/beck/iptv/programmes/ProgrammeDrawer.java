package local.beck.iptv;

import android.animation.ValueAnimator;
import android.graphics.Typeface;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;
import android.widget.ArrayAdapter;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.function.IntConsumer;
import org.json.JSONArray;
import org.json.JSONObject;

/** A bounded timeline rail and a native candidate list share one playback overlay. */
final class ProgrammeDrawer extends LinearLayout {
    interface Actions {
        void move(int delta);
        void openCandidates();
        void openLibrary();
        void activate();
        void closeCandidates();
    }

    private final LiveActivity ui;
    private final FrameLayout side;
    private final FrameLayout timeline;
    private final ProgrammePreview preview;
    private final LinearLayout candidates;
    private final TextView candidateTitle;
    private final ListView routes;
    private final Map<Integer, Card> cards = new HashMap<>();
    private JSONArray airings;
    private JSONObject page;
    private int selected;

    ProgrammeDrawer(LiveActivity ui, Actions actions) {
        super(ui);
        this.ui = ui;
        setOrientation(HORIZONTAL);
        setBaselineAligned(false);
        setLayoutDirection(LAYOUT_DIRECTION_LTR);
        side = new FrameLayout(ui);
        LayoutParams sideSize = new LayoutParams(0, -1, 1);
        sideSize.rightMargin = ui.dp(16);
        addView(side, sideSize);
        preview = new ProgrammePreview(ui);
        side.addView(preview, new FrameLayout.LayoutParams(-1, -2, Gravity.CENTER_VERTICAL));
        candidates = new LinearLayout(ui);
        candidates.setOrientation(VERTICAL);
        candidates.setBackground(MenuMaterial.panel(candidates, 20));
        candidates.setClipToOutline(true);
        candidateTitle = text(17, 2, true);
        candidateTitle.setTextColor(MenuMaterial.primaryInk(ui));
        candidates.addView(candidateTitle);
        routes = new ListView(ui);
        routes.setDivider(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        routes.setCacheColorHint(android.graphics.Color.TRANSPARENT);
        routes.setVerticalScrollBarEnabled(false);
        routes.setVerticalFadingEdgeEnabled(true);
        routes.setFadingEdgeLength(ui.dp(18));
        routes.setSelector(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        routes.setDrawSelectorOnTop(false);
        routes.setOnFocusChangeListener((v, focused) -> routes.setSelector(focused
                ? MenuMaterial.selection(routes, true)
                : new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT)));
        candidates.addView(routes, new LayoutParams(-1, 0, 1));
        side.addView(candidates, new FrameLayout.LayoutParams(-1, -1));
        candidates.setVisibility(GONE);
        routes.setOnKeyListener((view, key, event) -> {
            if (key != KeyEvent.KEYCODE_DPAD_RIGHT) return false;
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) actions.closeCandidates();
            return true;
        });
        timeline = new FrameLayout(ui);
        timeline.setFocusable(true);
        if (android.os.Build.VERSION.SDK_INT >= 26) timeline.setDefaultFocusHighlightEnabled(false);
        timeline.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_YES);
        timeline.setOnClickListener(view -> actions.activate());
        timeline.setOnFocusChangeListener((view, focused) -> drawCards(false));
        timeline.addOnLayoutChangeListener((view, l, t, r, b, oldL, oldT, oldR, oldB) -> {
            if (b - t != oldB - oldT) drawCards(false);
        });
        timeline.setOnKeyListener((view, key, event) -> {
            if (key == KeyEvent.KEYCODE_DPAD_UP || key == KeyEvent.KEYCODE_DPAD_DOWN) {
                if (event.getAction() == KeyEvent.ACTION_DOWN) actions.move(key == KeyEvent.KEYCODE_DPAD_UP ? -1 : 1);
                return true;
            }
            if (key != KeyEvent.KEYCODE_DPAD_LEFT && key != KeyEvent.KEYCODE_DPAD_RIGHT) return false;
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                if (key == KeyEvent.KEYCODE_DPAD_LEFT) actions.openCandidates();
            }
            return true;
        });
        addView(timeline, new LayoutParams(0, -1, 1.25f));
        side.addOnLayoutChangeListener((view, l, t, r, b, oldL, oldT, oldR, oldB) -> {
            if (r - l != oldR - oldL) sideContent(showingCandidates() ? candidates : preview);
        });
    }

    void show(JSONObject nextPage, int index) {
        if (page != nextPage) {
            timeline.removeAllViews();
            cards.clear();
        }
        page = nextPage;
        airings = page.optJSONArray("programmes");
        select(index, false);
    }

    void select(int index, boolean animated) {
        selected = index;
        JSONObject item = airings.optJSONObject(index);
        timeline.setContentDescription(item.optString("title") + " · " +
                (item.optBoolean("live") ? ui.getString(R.string.live_now) : ui.getString(R.string.upcoming)));
        preview.bind(item);
        drawCards(animated);
    }

    void focusTimeline() { timeline.requestFocus(); }

    boolean showingCandidates() { return candidates.getVisibility() == VISIBLE; }

    static final class Candidate {
        final String name, source, status;

        Candidate(String name, String source, String status) {
            this.name = name;
            this.source = source;
            this.status = status;
        }
    }

    void showCandidates(List<Candidate> choices, int focus, IntConsumer activate) {
        boolean opening = !showingCandidates();
        if (opening) {
            preview.clearArtwork();
            preview.setVisibility(GONE);
        }
        sideContent(candidates);
        candidateTitle.setText(R.string.channels);
        routes.setAdapter(new ArrayAdapter<Candidate>(ui, android.R.layout.simple_list_item_1, choices) {
            @Override public View getView(int position, View reusable, ViewGroup parent) {
                CandidateRow row = reusable == null ? new CandidateRow() : (CandidateRow)reusable;
                row.bind(getItem(position));
                return row;
            }
        });
        routes.setOnItemClickListener((parent, row, index, id) -> activate.accept(index));
        candidates.setVisibility(VISIBLE);
        timeline.setFocusable(false);
        if (opening) animateEntry(candidates, ui.dp(14));
        routes.requestFocus();
        routes.setSelection(focus);
    }

    void closeCandidates() {
        candidates.animate().cancel();
        candidates.setVisibility(GONE);
        timeline.setFocusable(true);
        preview.bind(airings.optJSONObject(selected));
        sideContent(preview);
        animateEntry(preview, -ui.dp(10));
        focusTimeline();
    }

    private void sideContent(View card) {
        if (timeline.getHeight() <= 0 || side.getWidth() <= 0) return;
        int sideWidth = side.getWidth();
        int height = Math.min(timeline.getHeight(), Math.round(sideWidth * .56f));
        int top = Math.max(0, Math.min(slotY() + ui.dp(40) - height / 2, timeline.getHeight() - height));
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams)card.getLayoutParams();
        if (lp.gravity == Gravity.TOP && lp.topMargin == top && lp.height == height) return;
        lp.gravity = Gravity.TOP;
        lp.topMargin = top;
        lp.height = height;
        card.setLayoutParams(lp);
        if (card == candidates) {
            int inset = Math.round(sideWidth * .06f);
            candidates.setPadding(inset, Math.round(sideWidth * .032f), inset, Math.round(sideWidth * .024f));
            candidateTitle.setTextSize(candidateTextSize(22));
            candidateTitle.setPadding(0, 0, 0, Math.round(sideWidth * .016f));
            routes.setDividerHeight(Math.round(sideWidth * .012f));
        }
    }

    private void animateEntry(View view, int translation) {
        view.animate().cancel();
        if (!ValueAnimator.areAnimatorsEnabled()) {
            view.setAlpha(1f);
            view.setTranslationX(0);
            return;
        }
        view.setAlpha(.35f);
        view.setTranslationX(translation);
        view.animate().alpha(1f).translationX(0).setDuration(180)
                .setInterpolator(new DecelerateInterpolator()).start();
    }

    private int slotY() {
        return Math.min(ui.dp(144), Math.round(timeline.getHeight() * .27f));
    }

    private void drawCards(boolean animate) {
        if (airings == null || timeline.getHeight() <= 0) return;
        int first = Math.max(0, selected - 2), last = Math.min(airings.length() - 1, selected + 4);
        cards.entrySet().removeIf(entry -> {
            if (entry.getKey() >= first && entry.getKey() <= last) return false;
            timeline.removeView(entry.getValue());
            return true;
        });
        float fontGrowth = Math.max(1f, Math.min(1.45f, getResources().getConfiguration().fontScale));
        int cardHeight = ui.dp(Math.round(74 * fontGrowth));
        int cardGap = ui.dp(8);
        int stepDown = cardHeight + cardGap;
        int stepUp = Math.round(cardHeight * .94f) + cardGap;
        for (int i = first; i <= last; i++) {
            Card card = cards.get(i);
            boolean fresh = card == null;
            if (fresh) {
                card = new Card(airings.optJSONObject(i));
                cards.put(i, card);
                timeline.addView(card, new FrameLayout.LayoutParams(-1, cardHeight));
            } else if (card.getLayoutParams().height != cardHeight) {
                card.getLayoutParams().height = cardHeight;
                card.requestLayout();
            }
            int delta = i - selected;
            int distance = Math.abs(delta);
            card.highlight(delta == 0, timeline.hasFocus());
            card.setTranslationZ(8 - distance);
            card.setPivotX(0);
            float y = slotY() + (delta < 0 ? delta * stepUp : delta * stepDown);
            float scale = 1f - distance * .04f;
            float x = Math.min(ui.dp(distance * 7), timeline.getWidth() * (1f - scale));
            float opacity = delta < 0 ? (distance == 2 ? .38f : .72f) : Math.max(.76f, 1f - distance * .06f);
            card.animate().cancel();
            if (animate && !fresh && ValueAnimator.areAnimatorsEnabled()) {
                card.animate().translationX(x).translationY(y).scaleX(scale).scaleY(scale)
                        .alpha(opacity).setDuration(200).setInterpolator(new DecelerateInterpolator()).start();
            } else {
                card.setTranslationX(x);
                card.setTranslationY(y);
                card.setScaleX(scale);
                card.setScaleY(scale);
                card.setAlpha(opacity);
            }
        }
        sideContent(showingCandidates() ? candidates : preview);
    }

    private TextView text(int size, int lines, boolean strong) {
        TextView label = new TextView(ui);
        label.setTextSize(size);
        label.setIncludeFontPadding(false);
        label.setMaxLines(lines);
        label.setEllipsize(TextUtils.TruncateAt.END);
        label.setTypeface(Typeface.create(strong ? "sans-serif-medium" : "sans-serif", Typeface.NORMAL));
        return label;
    }

    private float candidateTextSize(int base) {
        return base * side.getWidth() / (500f * getResources().getDisplayMetrics().density);
    }

    private final class CandidateRow extends LinearLayout {
        private final TextView name, source, status;

        CandidateRow() {
            super(ProgrammeDrawer.this.ui);
            setOrientation(HORIZONTAL);
            setGravity(Gravity.CENTER_VERTICAL);
            LinearLayout leading = new LinearLayout(ui);
            leading.setOrientation(VERTICAL);
            name = text(14, 1, true);
            source = text(11, 1, false);
            status = text(11, 1, false);
            name.setTextColor(MenuMaterial.rowPrimaryColor(ProgrammeDrawer.this));
            source.setTextColor(MenuMaterial.rowSecondaryColor(ProgrammeDrawer.this));
            status.setTextColor(MenuMaterial.rowSecondaryColor(ProgrammeDrawer.this));
            name.setDuplicateParentStateEnabled(true);
            source.setDuplicateParentStateEnabled(true);
            status.setDuplicateParentStateEnabled(true);
            status.setGravity(Gravity.END);
            status.setFontFeatureSettings("tnum");
            leading.addView(name, new LayoutParams(-1, -2));
            leading.addView(source, new LayoutParams(-1, -2));
            addView(leading, new LayoutParams(0, -2, 1));
            addView(status, new LayoutParams(-2, -2));
        }

        void bind(Candidate item) {
            int width = side.getWidth();
            int pad = Math.round(width * .024f);
            setPaddingRelative(pad, 0, pad, 0);
            setMinimumHeight(Math.round(width * .128f));
            name.setTextSize(candidateTextSize(20));
            source.setTextSize(candidateTextSize(15));
            status.setTextSize(candidateTextSize(15));
            LayoutParams lp = (LayoutParams)status.getLayoutParams();
            lp.width = Math.round(width * .25f);
            lp.setMarginStart(pad);
            status.setLayoutParams(lp);
            name.setText(item.name);
            source.setText(item.source);
            source.setVisibility(item.source.isEmpty() ? GONE : VISIBLE);
            status.setText(item.status);
            setContentDescription(item.name + (item.source.isEmpty() ? "" : ", " + item.source)
                    + (item.status.isEmpty() ? "" : ", " + item.status));
        }
    }

    private final class Card extends LinearLayout {
        private final TextView time, status, title, detail, station, count;
        private final boolean live;
        private int style = -1;

        Card(JSONObject item) {
            super(ProgrammeDrawer.this.ui);
            setOrientation(HORIZONTAL);
            setGravity(Gravity.CENTER_VERTICAL);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
            setPadding(ui.dp(12), ui.dp(8), ui.dp(14), ui.dp(8));
            live = item.optBoolean("live");
            long startMs = item.optLong("start") * 1000L;
            LinearLayout clock = new LinearLayout(ui);
            clock.setOrientation(VERTICAL);
            clock.setGravity(Gravity.CENTER_HORIZONTAL);
            time = text(17, 1, true);
            time.setFontFeatureSettings("tnum");
            time.setText(new java.text.SimpleDateFormat("HH:mm", java.util.Locale.getDefault())
                    .format(new java.util.Date(startMs)));
            clock.addView(time);
            status = text(11, 1, true);
            status.setText(live ? ui.getString(R.string.live_now)
                    : new java.text.SimpleDateFormat("MM/dd", java.util.Locale.getDefault())
                            .format(new java.util.Date(startMs)));
            clock.addView(status);
            LayoutParams timing = new LayoutParams(ui.dp(64), -2);
            timing.setMarginEnd(ui.dp(10));
            addView(clock, timing);
            LinearLayout body = new LinearLayout(ui);
            body.setOrientation(VERTICAL);
            title = text(16, 1, true);
            title.setText(item.optString("title"));
            body.addView(title);
            JSONObject recognition = item.optJSONObject("recognition");
            JSONObject target = recognition == null ? null : recognition.optJSONObject("target");
            String category = target == null ? "" : target.optString("category");
            String langCode = target == null ? "" : target.optString("language");
            String langLabel = langCode.isEmpty() ? "" : java.util.Locale.forLanguageTag(langCode).getDisplayLanguage(ui.interfaceLocale());
            String meta = langLabel.isEmpty() ? category : (category.isEmpty() ? langLabel : category + " · " + langLabel);
            detail = text(12, 1, false);
            detail.setText(meta);
            if (meta.isEmpty()) detail.setVisibility(GONE);
            body.addView(detail);
            station = text(13, 1, false);
            JSONObject first = item.optJSONObject("default_choice");
            String label = first == null ? "" : first.optString("name");
            int channelCount = item.optInt("channel_count");
            if (item.optString("id").equals(page.optString("current", ""))) {
                label = label.isEmpty() ? ui.getString(R.string.current) : label + " · " + ui.getString(R.string.current);
            }
            station.setText(label);
            if (label.isEmpty()) station.setVisibility(GONE);
            LinearLayout stations = new LinearLayout(ui);
            stations.setGravity(Gravity.CENTER_VERTICAL);
            stations.addView(station, new LayoutParams(0, -2, 1));
            count = text(11, 1, true);
            if (channelCount > 1) count.setText(ui.quantity(R.plurals.channel_count_unit, channelCount) + " ‹");
            else count.setVisibility(GONE);
            LayoutParams countSize = new LayoutParams(-2, -2);
            countSize.setMarginStart(ui.dp(6));
            stations.addView(count, countSize);
            body.addView(stations);
            addView(body, new LayoutParams(0, -2, 1));
        }

        void highlight(boolean current, boolean focused) {
            boolean active = current && focused;
            int next = active ? 2 : current ? 1 : 0;
            if (style == next) return;
            style = next;
            setBackground(active ? MenuMaterial.highlight(this, 14)
                    : current ? MenuMaterial.selection(this, false) : MenuMaterial.panel(this, 14));
            boolean light = MenuMaterial.isLight(this);
            int primary = active ? MenuMaterial.focusedInk(ui) : MenuMaterial.primaryInk(ui);
            int secondary = active ? MenuMaterial.focusedSecondaryInk(ui) : MenuMaterial.secondaryInk(ui);
            time.setTextColor(primary);
            title.setTextColor(primary);
            detail.setTextColor(secondary);
            station.setTextColor(secondary);
            count.setTextColor(secondary);
            status.setTextColor(live
                    ? (active ? (light ? 0xffd9fbe5 : 0xff196440) : (light ? 0xff248a3d : 0xff8fe1ad))
                    : secondary);
        }
    }
}
