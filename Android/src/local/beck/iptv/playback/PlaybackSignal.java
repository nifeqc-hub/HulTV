package local.beck.iptv;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.BitmapFactory;
import android.graphics.Typeface;
import android.view.Gravity;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.TextView;

final class PlaybackSignal extends FrameLayout {
    private final LiveActivity ui;
    private final ImageView bars;
    private final RetroSignalArtwork artwork;
    private final TextView idleLabel;
    private boolean requestedArt;

    PlaybackSignal(LiveActivity ui, RetroSignalArtwork artwork) {
        super(ui);
        this.ui = ui;
        this.artwork = artwork;
        setVisibility(GONE);
        setFocusable(false);
        setClickable(false);
        setBackground(buildAmbientBackdrop(ui));

        bars = new ImageView(ui);
        bars.setScaleType(ImageView.ScaleType.CENTER_CROP);
        bars.setColorFilter(Color.argb(RetroSignalArtwork.SHADE_ALPHA, 0, 0, 0), android.graphics.PorterDuff.Mode.SRC_ATOP);
        bars.setVisibility(GONE);
        bars.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        addView(bars, new LayoutParams(-1, -1));

        idleLabel = new TextView(ui);
        idleLabel.setGravity(Gravity.CENTER);
        idleLabel.setTextColor(0xFFF5F5F7);
        idleLabel.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        idleLabel.setSingleLine(true);
        idleLabel.setMaxLines(1);
        idleLabel.setEllipsize(android.text.TextUtils.TruncateAt.END);
        refreshSize();
        addView(idleLabel, new LayoutParams(-1, -2, Gravity.CENTER));
    }

    void refreshSize() {
        float px = android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP,
                26, ui.getResources().getDisplayMetrics());
        idleLabel.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, px);
        idleLabel.setShadowLayer(ui.dp(6), 0, ui.dp(2), 0xB3000000);
        idleLabel.setPadding(ui.dp(24), 0, ui.dp(24), 0);
    }

    private void ensureArtwork() {
        Bitmap existing = artwork.bitmap();
        if (existing != null) {
            if (bars.getDrawable() == null) bars.setImageBitmap(existing);
            bars.setVisibility(VISIBLE);
            return;
        }
        if (requestedArt) return;
        requestedArt = true;
        Core.ASYNC.execute(() -> {
            try {
                Bitmap loaded = artwork.load(ui);
                post(() -> {
                    bars.setImageBitmap(loaded);
                    bars.setVisibility(VISIBLE);
                });
            } catch (java.io.IOException ignored) {}
        });
    }

    private static android.graphics.drawable.Drawable buildAmbientBackdrop(Context context) {
        boolean light = MenuMaterial.isLight(context);
        android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable(
                android.graphics.drawable.GradientDrawable.Orientation.TL_BR,
                light
                        ? new int[]{0xffd4dbe5, 0xffc6cfdc, 0xffb8c2d1}
                        : new int[]{0xff1f2633, 0xff141922, 0xff0b0e14});
        return bg;
    }

    void refreshTheme() {
        setBackground(buildAmbientBackdrop(ui));
    }

    void fadeInStatus() {
        if (getVisibility() != VISIBLE || idleLabel.getVisibility() != VISIBLE
                || (android.os.Build.VERSION.SDK_INT >= 26 && !android.animation.ValueAnimator.areAnimatorsEnabled())) return;
        idleLabel.setAlpha(0f);
        idleLabel.animate().alpha(1f).setDuration(160).start();
    }

    private boolean showing;

    void update(int notice, boolean visible) {
        if (!visible) {
            boolean wasShowing = showing;
            showing = false;
            idleLabel.animate().cancel();
            idleLabel.setAlpha(1f);
            animate().cancel();
            if (wasShowing && getVisibility() == VISIBLE
                    && (android.os.Build.VERSION.SDK_INT < 26 || android.animation.ValueAnimator.areAnimatorsEnabled())) {
                animate().alpha(0f).setDuration(220)
                        .setInterpolator(new android.view.animation.DecelerateInterpolator())
                        .withEndAction(() -> {
                            if (!showing) {
                                setVisibility(GONE);
                                setAlpha(1f);
                            }
                        }).start();
            } else {
                setAlpha(1f);
                setVisibility(GONE);
            }
            return;
        }
        showing = true;
        animate().cancel();
        setAlpha(1f);
        ensureArtwork();
        boolean idle = notice == R.string.playback_select_channel || notice == R.string.add_playlist_source;
        if (idle) idleLabel.setText(notice);
        idleLabel.setVisibility(idle ? VISIBLE : GONE);
        setVisibility(VISIBLE);
    }
}

final class RetroSignalArtwork {
    static final int SHADE_ALPHA = 36;
    final boolean lowRam;
    private volatile Bitmap bitmap;

    static boolean isLowMemoryDevice(Context context) {
        if (android.os.Build.SUPPORTED_64_BIT_ABIS.length == 0) return true;
        if (Runtime.getRuntime().maxMemory() <= 256L * 1024L * 1024L) return true;
        if (context == null) return false;
        android.app.ActivityManager manager = (android.app.ActivityManager) context.getSystemService(Context.ACTIVITY_SERVICE);
        return manager != null && manager.isLowRamDevice();
    }

    RetroSignalArtwork(Context context) {
        lowRam = isLowMemoryDevice(context);
    }

    Bitmap bitmap() { return bitmap; }

    synchronized Bitmap load(Context context) throws java.io.IOException {
        if (bitmap == null) {
            try (var input = context.getAssets().open("RetroSignal.png")) {
                BitmapFactory.Options options = new BitmapFactory.Options();
                options.inSampleSize = lowRam ? 2 : 1;
                if (lowRam) options.inPreferredConfig = Bitmap.Config.RGB_565;
                Bitmap loaded = BitmapFactory.decodeStream(input, null, options);
                if (loaded == null) throw new java.io.IOException("RetroSignal.png");
                loaded.setHasMipMap(!lowRam);
                bitmap = loaded;
            }
        }
        return bitmap;
    }
}
