package local.beck.iptv;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.text.Layout;
import android.text.TextPaint;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.accessibility.CaptioningManager;
import android.widget.LinearLayout;
import android.widget.TextView;

// Percentages are relative to the current glyph size, including the OS caption scale.
final class CaptionStyle {
    private static final int[] TITLES = { R.string.caption_size, R.string.caption_font, R.string.caption_spacing,
            R.string.caption_lines, R.string.caption_ink, R.string.caption_background_enabled,
            R.string.caption_background, R.string.caption_alpha };
    static final int BACKGROUND_ENABLED = 5, BACKGROUND_COLOR = 6, TRANSPARENCY = 7;
    private static final String[] KEYS = {"size","font","spacing","lines","ink","backgroundEnabled","background","transparency"};
    private static final int[][] STEPS = {{100,110,125,150,75,90},{0,1,2,3},{0,3,6,10},{8,15,25,35,0},{0,4,1,2,3},{0,1},{0,1},{25,50,75,90,0}};
    private static final int[] FONTS = { R.string.caption_sans, R.string.caption_serif, R.string.caption_bold, R.string.caption_mono };
    private static final int[] COLORS = { R.string.caption_white, R.string.caption_yellow, R.string.caption_blue, R.string.caption_green, R.string.caption_black };
    private static final int[] INK = {0xffffffff, 0xffffe88a, 0xffa1e0ff, 0xffadffc2, 0xff000000};
    private static final Typeface[] FACES = {Typeface.create("sans-serif-medium",Typeface.NORMAL),
            Typeface.SERIF, Typeface.DEFAULT_BOLD, Typeface.MONOSPACE};
    private final SharedPreferences prefs;

    CaptionStyle(Context context) { prefs = context.getSharedPreferences("captionStyle",0); }

    private int index(int field) {
        int defaultValue = STEPS[field][0];
        if (field == BACKGROUND_ENABLED) {
            int legacyTransparency = prefs.getInt(KEYS[TRANSPARENCY], 100);
            for (int transparency : STEPS[TRANSPARENCY]) {
                if (legacyTransparency == transparency) defaultValue = 1;
            }
        }
        int current = prefs.getInt(KEYS[field], defaultValue);
        for (int i=0;i<STEPS[field].length;i++) if (current == STEPS[field][i]) return i;
        return 0;
    }

    int value(int field) { return STEPS[field][index(field)]; }

    void next(int field) {
        int[] steps = STEPS[field];
        prefs.edit().putInt(KEYS[field], steps[(index(field)+1)%steps.length]).commit();
    }

    void reset() { prefs.edit().clear().commit(); }

    boolean showsBackground() { return value(BACKGROUND_ENABLED) == 1; }

    int count() { return showsBackground() ? TITLES.length : BACKGROUND_ENABLED + 1; }

    String valueText(Context context, int field) {
        int current = value(field);
        return field == 1 ? context.getString(FONTS[current])
                : field == 4 ? context.getString(COLORS[current])
                : field == BACKGROUND_ENABLED ? context.getString(current == 0 ? R.string.disabled : R.string.enabled)
                : field == BACKGROUND_COLOR ? context.getString(current == 0 ? R.string.caption_black : R.string.caption_white)
                : current + "%";
    }

    String label(Context context, int field) {
        return context.getString(TITLES[field]) + "  ·  " + valueText(context, field);
    }

    TextView createLine(Context context) { return new OutlinedLine(context); }

    void apply(TextView view, int height) {
        CaptioningManager manager = (CaptioningManager) view.getContext().getSystemService(Context.CAPTIONING_SERVICE);
        float scale = manager == null ? 1 : Math.max(1, manager.getFontScale());
        float size = height * .044f * scale * value(0) / 100f;
        view.setTextSize(TypedValue.COMPLEX_UNIT_PX, size);
        view.setTypeface(FACES[value(1)]);
        view.setGravity(Gravity.CENTER);
        view.setLetterSpacing(value(2) / 100f);
        view.setLineSpacing(size * value(3) / 100f, 1f);
        view.setTextColor(INK[value(4)]);
        int alpha = showsBackground() ? Math.round(255f * (100 - value(TRANSPARENCY)) / 100f) : 0;
        view.setBackgroundColor((alpha << 24) | (value(BACKGROUND_COLOR) == 1 ? 0x00ffffff : 0));
        view.setPadding(Math.round(size * .28f), 0, Math.round(size * .28f), 0);
    }

    int lineGap(TextView view, int index) {
        return index == 0 ? 0 : Math.round(view.getTextSize() * value(3) / 100f);
    }

    void addLine(LinearLayout parent, TextView view) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2,-2);
        lp.topMargin = lineGap(view, parent.getChildCount());
        parent.addView(view, lp);
    }

    private static final class OutlinedLine extends TextView {
        OutlinedLine(Context context) { super(context); }

        @Override protected void onDraw(Canvas canvas) {
            Layout layout = getLayout();
            if (layout != null && length() > 0) {
                // Draw the same shaped layout for both passes, including bidi runs
                // and the existing letter and line spacing.
                TextPaint paint = layout.getPaint();
                int color = paint.getColor();
                Paint.Style style = paint.getStyle();
                Paint.Join join = paint.getStrokeJoin();
                float width = paint.getStrokeWidth();
                int saved = canvas.save();
                int verticalSpace = getHeight() - getExtendedPaddingTop() - getExtendedPaddingBottom();
                canvas.translate(getCompoundPaddingLeft(),
                        getExtendedPaddingTop() + Math.max(0, verticalSpace - layout.getHeight()) / 2);
                try {
                    paint.setStyle(Paint.Style.STROKE);
                    paint.setStrokeJoin(Paint.Join.ROUND);
                    paint.setStrokeWidth(getTextSize() * .025f);
                    paint.setColor(getCurrentTextColor() == Color.BLACK ? Color.WHITE : Color.BLACK);
                    layout.draw(canvas);
                } finally {
                    canvas.restoreToCount(saved);
                    paint.setColor(color);
                    paint.setStyle(style);
                    paint.setStrokeJoin(join);
                    paint.setStrokeWidth(width);
                }
            }
            super.onDraw(canvas);
        }
    }
}
