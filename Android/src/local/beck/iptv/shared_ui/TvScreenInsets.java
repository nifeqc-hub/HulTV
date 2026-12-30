package local.beck.iptv;

import android.os.Build;
import android.util.DisplayMetrics;
import android.view.View;
import android.view.WindowInsets;

/** Shared outer edge for full-window overlays. Internal spacing still uses the UI density. */
final class TvScreenInsets {
    private TvScreenInsets() {}

    static int edge(View root) {
        DisplayMetrics display = root.getResources().getDisplayMetrics();
        return edge(root, root.getWidth() > 0 ? root.getWidth() : display.widthPixels,
                root.getHeight() > 0 ? root.getHeight() : display.heightPixels);
    }

    static int edge(View root, int width, int height) {
        return TvScreenGeometry.edge(width, height, safeInset(root, width, height));
    }

    @SuppressWarnings("deprecation")
    private static int safeInset(View root, int width, int height) {
        if (Build.VERSION.SDK_INT < 23) return 0;
        WindowInsets insets = root.getRootWindowInsets();
        if (insets == null) return 0;
        // Stable edges exclude temporary changes such as the onscreen keyboard.
        int left = insets.getStableInsetLeft(), top = insets.getStableInsetTop();
        int right = insets.getStableInsetRight(), bottom = insets.getStableInsetBottom();
        if (Build.VERSION.SDK_INT >= 28 && insets.getDisplayCutout() != null) {
            android.view.DisplayCutout cutout = insets.getDisplayCutout();
            left = Math.max(left, cutout.getSafeInsetLeft());
            top = Math.max(top, cutout.getSafeInsetTop());
            right = Math.max(right, cutout.getSafeInsetRight());
            bottom = Math.max(bottom, cutout.getSafeInsetBottom());
        }
        // A window that already fits the system bars must not reserve them again.
        View decor = root.getRootView();
        int horizontal = TvScreenGeometry.unconsumed(decor.getMeasuredWidth() - width, left, right);
        int vertical = TvScreenGeometry.unconsumed(decor.getMeasuredHeight() - height, top, bottom);
        return Math.max(horizontal, vertical);
    }
}
