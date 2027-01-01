package local.beck.iptv;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.regex.Pattern;
import org.json.JSONArray;
import org.json.JSONObject;

final class ProgrammePreview extends FrameLayout {
    private static final Pattern DIGEST = Pattern.compile("[0-9a-f]{64}");
    private final LiveActivity ui;
    private final LinearLayout content;
    private final ImageView artwork;
    private final TextView category, name, description;
    private int copyWidth, copyHeight;
    private boolean copyChanged = true, hasSummary, hasCategory;
    private String artworkKey = "";
    private volatile int revision;
    private Runnable pendingArtwork;

    ProgrammePreview(LiveActivity ui) {
        super(ui);
        this.ui = ui;
        GradientDrawable backdrop = new GradientDrawable(GradientDrawable.Orientation.TL_BR,
                new int[]{0xff344166, 0xff203a41, 0xff151e27});
        backdrop.setCornerRadius(ui.dp(20));
        setBackground(backdrop);
        setClipToOutline(true);
        artwork = new ImageView(ui);
        artwork.setScaleType(ImageView.ScaleType.CENTER_CROP);
        addView(artwork, new LayoutParams(-1, -1));
        View shade = new View(ui);
        shade.setBackground(new GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,
                new int[]{0x00000000, 0xe6000000}));
        addView(shade, new LayoutParams(-1, -1));
        content = new LinearLayout(ui);
        content.setOrientation(LinearLayout.VERTICAL);
        addView(content, new LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.RIGHT));
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        category = line(1, 0xffa9d7de);
        name = line(2, 0xffffffff);
        name.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        description = line(2, 0xffeef2f6);
        setVisibility(GONE);
    }

    private TextView line(int lines, int color) {
        TextView text = new TextView(ui);
        text.setGravity(Gravity.RIGHT);
        text.setTextAlignment(TEXT_ALIGNMENT_GRAVITY);
        text.setMaxLines(lines);
        text.setEllipsize(TextUtils.TruncateAt.END);
        text.setIncludeFontPadding(false);
        text.setTextColor(color);
        text.setFontFeatureSettings("tnum");
        if (android.os.Build.VERSION.SDK_INT >= 23) {
            text.setBreakStrategy(android.text.Layout.BREAK_STRATEGY_HIGH_QUALITY);
            text.setHyphenationFrequency(android.text.Layout.HYPHENATION_FREQUENCY_NONE);
        }
        if (android.os.Build.VERSION.SDK_INT >= 33) text.setLineBreakStyle(android.graphics.text.LineBreakConfig.LINE_BREAK_STYLE_STRICT);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
        content.addView(text, lp);
        return text;
    }

    void bind(JSONObject item) {
        JSONObject poster = item.optJSONObject("poster");
        String baseGenre = poster == null ? "" : poster.optString("category");
        JSONObject recognition = item.optJSONObject("recognition");
        JSONObject target = recognition == null ? null : recognition.optJSONObject("target");
        String langCode = target == null ? "" : target.optString("language");
        String langLabel = langCode.isEmpty() ? "" : java.util.Locale.forLanguageTag(langCode).getDisplayLanguage(ui.interfaceLocale());
        String genre = langLabel.isEmpty() ? baseGenre : (baseGenre.isEmpty() ? langLabel : baseGenre + " · " + langLabel);
        String subtitle = item.optString("subtitle");
        String sourceSummary = item.optString("description");
        String title = poster == null
                ? (subtitle.isEmpty() ? item.optString("title") : subtitle) : poster.optString("title");
        String summary = poster == null
                ? (sourceSummary.isEmpty() ? item.optString("editorial_description") : sourceSummary)
                : poster.optString("summary");
        copyChanged |= !genre.contentEquals(category.getText()) || !title.contentEquals(name.getText())
                || !summary.contentEquals(description.getText());
        category.setText(genre);
        name.setText(title);
        description.setText(summary);
        hasCategory = !genre.isEmpty();
        hasSummary = !summary.isEmpty();
        setVisibility(VISIBLE);
        loadArtwork(item.optJSONArray("artwork"));
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int width = MeasureSpec.getSize(widthSpec);
        int height = Math.round(width * .56f);
        if (MeasureSpec.getMode(heightSpec) != MeasureSpec.UNSPECIFIED)
            height = Math.min(height, MeasureSpec.getSize(heightSpec));
        int exactWidth = MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY);
        int exactHeight = MeasureSpec.makeMeasureSpec(height, MeasureSpec.EXACTLY);
        if (!copyChanged && copyWidth == width && copyHeight == height) {
            super.onMeasure(exactWidth, exactHeight);
            return;
        }
        copyChanged = false;
        copyWidth = width;
        copyHeight = height;
        float scale = width / (500f * getResources().getDisplayMetrics().density);
        category.setTextSize(16 * scale);
        name.setTextSize(28 * scale);
        description.setTextSize(19 * scale);
        boolean japanese = "ja".equals(ui.interfaceLocale().getLanguage());
        description.setLineSpacing(0, japanese ? 1.5f : 1.45f);
        description.setLetterSpacing(japanese ? .01f : 0);
        name.setLineSpacing(0, 1.22f);
        LayoutParams lp = (LayoutParams)content.getLayoutParams();
        lp.width = Math.round(width * .8f);
        lp.rightMargin = Math.round(width * .048f);
        lp.bottomMargin = Math.round(width * .044f);
        category.setVisibility(hasCategory ? VISIBLE : GONE);
        name.setSingleLine(true);
        name.setMaxLines(1);
        name.setEllipsize(TextUtils.TruncateAt.END);
        description.setVisibility(hasSummary ? VISIBLE : GONE);
        description.setMaxLines(2);
        LinearLayout.LayoutParams gap = (LinearLayout.LayoutParams)description.getLayoutParams();
        gap.topMargin = Math.round(width * .02f);
        super.onMeasure(exactWidth, exactHeight);
        if (hasSummary && name.getLineCount() > 1) {
            gap.topMargin = Math.round(width * .012f);
            description.setLayoutParams(gap);
            super.onMeasure(exactWidth, exactHeight);
        }
        if (content.getMeasuredHeight() > height * .47f && hasSummary) {
            description.setMaxLines(1);
            super.onMeasure(exactWidth, exactHeight);
            if (content.getMeasuredHeight() > height * .47f) {
                description.setVisibility(GONE);
                super.onMeasure(exactWidth, exactHeight);
            }
        }
        if (content.getMeasuredHeight() > height * .47f && hasCategory) {
            category.setVisibility(GONE);
            super.onMeasure(exactWidth, exactHeight);
        }
        if (content.getMeasuredHeight() > height * .47f) {
            name.setMaxLines(1);
            super.onMeasure(exactWidth, exactHeight);
        }
    }
    private void loadArtwork(JSONArray references) {
        ArrayList<String> names = new ArrayList<>();
        for (int i = 0; references != null && i < references.length(); i++) {
            JSONObject image = references.optJSONObject(i);
            if (image == null) continue;
            for (String field : new String[]{"full", "preview"}) {
                String digest = image.optString(field);
                if (DIGEST.matcher(digest).matches() && !names.contains(digest)) names.add(digest);
            }
        }
        String key = android.text.TextUtils.join("/", names);
        if (key.equals(artworkKey)) return;
        clearArtwork();
        artworkKey = key;
        if (names.isEmpty()) return;
        int ticket = revision;
        pendingArtwork = () -> {
            pendingArtwork = null;
            int targetWidth = Math.max(getWidth(), ui.dp(200));
            Core.ASYNC.execute(() -> {
                Bitmap image = null;
                for (String name : names) {
                    if (ticket != revision) return;
                    image = decode(name, targetWidth);
                    if (image != null) break;
                }
                Bitmap result = image;
                post(() -> {
                    if (ticket == revision && isShown()) {
                        recycleCurrentArtwork();
                        artwork.setImageBitmap(result);
                    } else if (result != null && !result.isRecycled()) {
                        result.recycle();
                    }
                });
            });
        };
        postDelayed(pendingArtwork, 100);
    }

    private Bitmap decode(String name, int width) {
        String asset = "ProgrammeArt/" + name + ".jpg";
        boolean lowMem = RetroSignalArtwork.isLowMemoryDevice(ui);
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inJustDecodeBounds = true;
        try (InputStream stream = ui.getAssets().open(asset)) {
            BitmapFactory.decodeStream(stream, null, options);
            if (options.outWidth <= 0 || options.outHeight <= 0) return null;
        } catch (IOException unavailable) {
            return null;
        }
        int maxEdge = lowMem ? 512 : 1024;
        int edge = Math.min(maxEdge, Math.max(320, width));
        int largest = Math.max(options.outWidth, options.outHeight);
        options.inSampleSize = 1;
        while (largest / options.inSampleSize > edge * 2) options.inSampleSize *= 2;
        options.inJustDecodeBounds = false;
        if (lowMem) options.inPreferredConfig = Bitmap.Config.RGB_565;
        try (InputStream stream = ui.getAssets().open(asset)) {
            return BitmapFactory.decodeStream(stream, null, options);
        } catch (IOException unavailable) {
            return null;
        }
    }

    private void recycleCurrentArtwork() {
        android.graphics.drawable.Drawable current = artwork.getDrawable();
        artwork.setImageDrawable(null);
        if (current instanceof android.graphics.drawable.BitmapDrawable bd) {
            Bitmap bmp = bd.getBitmap();
            if (bmp != null && !bmp.isRecycled()) bmp.recycle();
        }
    }

    void clearArtwork() {
        revision++;
        if (pendingArtwork != null) removeCallbacks(pendingArtwork);
        pendingArtwork = null;
        artworkKey = "";
        recycleCurrentArtwork();
    }

    @Override protected void onDetachedFromWindow() {
        clearArtwork();
        super.onDetachedFromWindow();
    }

}
