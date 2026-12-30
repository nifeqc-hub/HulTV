package local.beck.iptv;

import android.content.SharedPreferences;
import android.util.DisplayMetrics;

/** Size the TV controls from the app's render surface, independent of the HDMI mode. */
enum InterfaceSize {
    AUTO("auto", R.string.interface_size_auto, 1f),
    COMPACT("compact", R.string.interface_size_compact, .9f),
    STANDARD("standard", R.string.interface_size_standard, 1f),
    LARGE("large", R.string.interface_size_large, 1.15f),
    EXTRA_LARGE("extra_large", R.string.interface_size_extra_large, 1.3f),
    HUGE("huge", R.string.interface_size_huge, 1.45f);

    private static final String KEY = "interface_size";
    private final String value;
    final int label;
    private final float factor;

    InterfaceSize(String value, int label, float factor) {
        this.value = value;
        this.label = label;
        this.factor = factor;
    }

    static InterfaceSize read(SharedPreferences prefs) {
        String saved = prefs.getString(KEY, AUTO.value);
        for (InterfaceSize size : values()) if (size.value.equals(saved)) return size;
        return AUTO;
    }

    InterfaceSize advance(SharedPreferences prefs) {
        InterfaceSize[] sizes = values();
        InterfaceSize next = sizes[(ordinal() + 1) % sizes.length];
        prefs.edit().putString(KEY, next.value).apply();
        return next;
    }

    float resolvedFactor(float systemFontScale) {
        if (this == AUTO) {
            if (systemFontScale >= 1.25f) return 1.2f;
            if (systemFontScale >= 1.1f) return 1.1f;
            return 1f;
        }
        return factor;
    }

    float cappedFontScale(float systemFontScale) {
        float sys = systemFontScale > 0f ? systemFontScale : 1f;
        if (this == AUTO && sys >= 1.1f) {
            // AUTO already converts system large-font preference into uniform UI scale.
            return 1f;
        }
        float effective = resolvedFactor(sys);
        return Math.min(sys, Math.max(1f, 1.55f / effective));
    }

    int densityDpi(DisplayMetrics display) {
        return densityDpi(display, 1f);
    }

    int densityDpi(DisplayMetrics display, float systemFontScale) {
        if (display.widthPixels <= 0 || display.heightPixels <= 0) return display.densityDpi;
        // A 1080p TV can report either 240 or 320 dpi. Map both to a 960 x 540
        // design area and apply the resolved interface scale uniformly.
        float fit = Math.min(display.widthPixels / 960f, display.heightPixels / 540f);
        return Math.max(1, Math.round(DisplayMetrics.DENSITY_DEFAULT * fit * resolvedFactor(systemFontScale)));
    }
}
