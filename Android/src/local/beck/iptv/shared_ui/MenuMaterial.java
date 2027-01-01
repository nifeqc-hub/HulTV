package local.beck.iptv;

import android.content.Context;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.graphics.drawable.GradientDrawable;
import android.view.View;

/**
 * 100% opaque Apple TV-inspired pre-rendered frosted studio surfaces.
 * Single-pass hardware GradientDrawable (zero video alpha-blending, zero real-time blur,
 * zero custom shader overdraw) so live video stays 60fps when menus open.
 */
final class MenuMaterial {
    static final String PREF_APPEARANCE_MODE = "appearance_mode";
    static final String MODE_DARK = "dark";
    static final String MODE_LIGHT = "light";
    static final String MODE_SYSTEM = "system";

    private static final int STAGE_DARK = 0xff192c36;
    private static final int STAGE_LIGHT = 0xffd6e0e8;
    private static final int SCRIM_DARK = 0x52000000;
    private static final int SCRIM_LIGHT = 0x38000000;

    // 100% opaque Apple TV Settings palette (deep slate-teal -> misty slate -> warm taupe).
    private static final int PANEL_DARK_TL = 0xff1f3b48;
    private static final int PANEL_DARK_MID = 0xff38474e;
    private static final int PANEL_DARK_BR = 0xff544e49;

    // 100% opaque Apple TV Light palette (glacial silver-blue -> pearl mist -> warm alabaster).
    private static final int PANEL_LIGHT_TL = 0xffd9e4ec;
    private static final int PANEL_LIGHT_MID = 0xffe6ebef;
    private static final int PANEL_LIGHT_BR = 0xffeeeae6;

    private static final int CIRCLE_DARK_FILL = 0xff2b404b;
    private static final int CIRCLE_LIGHT_FILL = 0xffe4ebf0;

    private static final int BORDER_DARK = 0x24ffffff;
    private static final int BORDER_LIGHT = 0x1a1c222a;
    // Crisp luminous white focus pill (dark) & Apple Blue focus pill (light).
    private static final int FOCUS_DARK = 0xffffffff;
    private static final int FOCUS_LIGHT = 0xff0071e3;

    private static final int INK_FOCUSED_DARK = 0xff1c1e22;
    private static final int INK_FOCUSED_DARK_SECONDARY = 0xb81c1e22;
    private static final int INK_FOCUSED_LIGHT = 0xffffffff;
    private static final int INK_FOCUSED_LIGHT_SECONDARY = 0xdbf5f8fc;
    private static final int INK_DARK_PRIMARY = 0xfff4f7fa;
    private static final int INK_DARK_SECONDARY = 0xffc6d0d6;
    private static final int INK_LIGHT_PRIMARY = 0xff1c1f24;
    private static final int INK_LIGHT_SECONDARY = 0xff57606a;

    private static volatile String cachedMode;

    private MenuMaterial() {}

    static String mode(Context context) {
        String current = cachedMode;
        if (current != null) return current;
        if (context == null) return MODE_DARK;
        String saved = context.getSharedPreferences("appearance", 0).getString(PREF_APPEARANCE_MODE, MODE_DARK);
        String resolved = (MODE_LIGHT.equals(saved) || MODE_SYSTEM.equals(saved)) ? saved : MODE_DARK;
        cachedMode = resolved;
        return resolved;
    }

    static void setMode(Context context, String mode) {
        String resolved = (MODE_LIGHT.equals(mode) || MODE_SYSTEM.equals(mode)) ? mode : MODE_DARK;
        cachedMode = resolved;
        if (context == null) return;
        context.getSharedPreferences("appearance", 0).edit().putString(PREF_APPEARANCE_MODE, resolved).apply();
    }

    static String nextMode(Context context) {
        String current = mode(context);
        if (MODE_DARK.equals(current)) return MODE_LIGHT;
        if (MODE_LIGHT.equals(current)) return MODE_SYSTEM;
        return MODE_DARK;
    }

    static String modeLabel(Context context) {
        String current = mode(context);
        if (MODE_LIGHT.equals(current)) return context.getString(R.string.theme_light);
        if (MODE_SYSTEM.equals(current)) return context.getString(R.string.theme_system);
        return context.getString(R.string.theme_dark);
    }

    static boolean isLight(Context context) {
        if (context == null) return false;
        String current = mode(context);
        if (MODE_DARK.equals(current)) return false;
        if (MODE_LIGHT.equals(current)) return true;
        int night = context.getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK;
        return night == Configuration.UI_MODE_NIGHT_NO;
    }

    static boolean isLight(View view) {
        return view != null && isLight(view.getContext());
    }

    static int primaryInk(Context context) {
        return isLight(context) ? INK_LIGHT_PRIMARY : INK_DARK_PRIMARY;
    }

    static int secondaryInk(Context context) {
        return isLight(context) ? INK_LIGHT_SECONDARY : INK_DARK_SECONDARY;
    }

    static int focusedFill(Context context) {
        return isLight(context) ? FOCUS_LIGHT : FOCUS_DARK;
    }

    static int focusedInk(Context context) {
        return isLight(context) ? INK_FOCUSED_LIGHT : INK_FOCUSED_DARK;
    }

    static int focusedSecondaryInk(Context context) {
        return isLight(context) ? INK_FOCUSED_LIGHT_SECONDARY : INK_FOCUSED_DARK_SECONDARY;
    }

    static int focusedInk() {
        return INK_FOCUSED_DARK;
    }

    static int stageBackground(Context context) {
        return isLight(context) ? STAGE_LIGHT : STAGE_DARK;
    }

    static int menuScrim(Context context) {
        return isLight(context) ? SCRIM_LIGHT : SCRIM_DARK;
    }

    static int rowTextColor(View view, boolean focused) {
        boolean light = isLight(view);
        if (focused) return light ? INK_FOCUSED_LIGHT : INK_FOCUSED_DARK;
        return light ? INK_LIGHT_PRIMARY : INK_DARK_PRIMARY;
    }

    static GradientDrawable panel(View view, int radiusDp) {
        boolean light = isLight(view);
        int[] colors = light
                ? new int[]{PANEL_LIGHT_TL, PANEL_LIGHT_MID, PANEL_LIGHT_BR}
                : new int[]{PANEL_DARK_TL, PANEL_DARK_MID, PANEL_DARK_BR};
        GradientDrawable shape = new GradientDrawable(GradientDrawable.Orientation.TL_BR, colors);
        shape.setCornerRadius(radiusDp * view.getResources().getDisplayMetrics().density);
        shape.setStroke(1, light ? BORDER_LIGHT : BORDER_DARK);
        return shape;
    }

    static GradientDrawable cardRow(View view, int radiusDp) {
        boolean light = isLight(view);
        // Frosted mist pill over the opaque ambient panel naturally inherits the cool-to-warm tone.
        GradientDrawable shape = rounded(view, radiusDp,
                light ? 0xc8ffffff : 0x2effffff,
                light ? 0xa8ffffff : 0x20ffffff);
        shape.setStroke(1, light ? 0x161c222a : 0x28ffffff);
        return shape;
    }

    static GradientDrawable rowSurface(View view, int radiusDp) {
        boolean light = isLight(view);
        GradientDrawable shape = rounded(view, radiusDp,
                light ? 0x68ffffff : 0x16ffffff,
                light ? 0x52ffffff : 0x12ffffff);
        shape.setStroke(1, light ? 0x181c222a : 0x22ffffff);
        return shape;
    }

    static android.graphics.drawable.StateListDrawable listRowSurface(View view, int radiusDp) {
        android.graphics.drawable.StateListDrawable bg = new android.graphics.drawable.StateListDrawable();
        android.graphics.drawable.ColorDrawable clear = new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT);
        bg.addState(new int[]{android.R.attr.state_selected}, clear);
        bg.addState(new int[]{android.R.attr.state_focused}, clear);
        bg.addState(new int[]{android.R.attr.state_pressed}, clear);
        bg.addState(new int[0], rowSurface(view, radiusDp));
        return bg;
    }

    static GradientDrawable actionSurface(View view, boolean primary) {
        boolean light = isLight(view);
        GradientDrawable shape;
        if (primary) {
            shape = rounded(view, 12,
                    light ? 0x240071e3 : 0x32ffffff,
                    light ? 0x1a0071e3 : 0x26ffffff);
            shape.setStroke(1, light ? 0x420071e3 : 0x46ffffff);
        } else {
            shape = rounded(view, 12,
                    light ? 0x8cffffff : 0x1effffff,
                    light ? 0x72ffffff : 0x16ffffff);
            shape.setStroke(1, light ? 0x201c222a : 0x2effffff);
        }
        return shape;
    }

    static GradientDrawable inputField(View view, boolean focused) {
        boolean light = isLight(view);
        float density = view.getResources().getDisplayMetrics().density;
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(12 * density);
        if (focused) {
            shape.setColor(light ? 0xffffffff : 0x26000000);
            shape.setStroke(Math.max(2, Math.round(2 * density)), light ? FOCUS_LIGHT : 0xd9ffffff);
        } else {
            shape.setColor(light ? 0x99ffffff : 0x18000000);
            shape.setStroke(1, light ? 0x241c222a : 0x34ffffff);
        }
        return shape;
    }

    static int dividerColor(View view) {
        return isLight(view) ? 0x181c222a : 0x24ffffff;
    }

    static GradientDrawable railActive(View view) {
        boolean light = isLight(view);
        return rounded(view, 12,
                light ? 0x280071e3 : 0x34ffffff,
                light ? 0x1e0071e3 : 0x24ffffff);
    }

    static GradientDrawable selection(View view, boolean focused) {
        return selection(view, focused, 14);
    }

    static GradientDrawable selection(View view, boolean focused, int radiusDp) {
        boolean light = isLight(view);
        if (focused) {
            int focus = light ? FOCUS_LIGHT : FOCUS_DARK;
            return rounded(view, radiusDp, focus, focus);
        }
        GradientDrawable shape = rounded(view, radiusDp,
                light ? 0xb8ffffff : 0x2cffffff,
                light ? 0x98ffffff : 0x1effffff);
        shape.setStroke(1, light ? 0x161c222a : 0x26ffffff);
        return shape;
    }

    private static final int[][] ROW_STATES = new int[][]{
            new int[]{android.R.attr.state_selected},
            new int[]{android.R.attr.state_focused},
            new int[]{android.R.attr.state_pressed},
            new int[]{}
    };
    private static final ColorStateList ROW_PRIMARY_DARK = new ColorStateList(
            ROW_STATES, new int[]{INK_FOCUSED_DARK, INK_FOCUSED_DARK, INK_FOCUSED_DARK, INK_DARK_PRIMARY});
    private static final ColorStateList ROW_PRIMARY_LIGHT = new ColorStateList(
            ROW_STATES, new int[]{INK_FOCUSED_LIGHT, INK_FOCUSED_LIGHT, INK_FOCUSED_LIGHT, INK_LIGHT_PRIMARY});
    private static final ColorStateList ROW_SECONDARY_DARK = new ColorStateList(
            ROW_STATES, new int[]{INK_FOCUSED_DARK_SECONDARY, INK_FOCUSED_DARK_SECONDARY, INK_FOCUSED_DARK_SECONDARY, INK_DARK_SECONDARY});
    private static final ColorStateList ROW_SECONDARY_LIGHT = new ColorStateList(
            ROW_STATES, new int[]{INK_FOCUSED_LIGHT_SECONDARY, INK_FOCUSED_LIGHT_SECONDARY, INK_FOCUSED_LIGHT_SECONDARY, INK_LIGHT_SECONDARY});
    private static final ColorStateList ACCENT_CHECKED = new ColorStateList(
            ROW_STATES, new int[]{0xff135063, 0xff135063, 0xff135063, 0xff5ce0ba});
    private static final ColorStateList ACCENT_PARTIAL = new ColorStateList(
            ROW_STATES, new int[]{0xff135063, 0xff135063, 0xff135063, 0xffffbd5c});
    private static final ColorStateList ACCENT_NONE = new ColorStateList(
            ROW_STATES, new int[]{0xff135063, 0xff135063, 0xff135063, 0xff76bdf7});

    static ColorStateList rowPrimaryColor() {
        return ROW_PRIMARY_DARK;
    }

    static ColorStateList rowPrimaryColor(View view) {
        return isLight(view) ? ROW_PRIMARY_LIGHT : ROW_PRIMARY_DARK;
    }

    static ColorStateList rowSecondaryColor() {
        return ROW_SECONDARY_DARK;
    }

    static ColorStateList rowSecondaryColor(View view) {
        return isLight(view) ? ROW_SECONDARY_LIGHT : ROW_SECONDARY_DARK;
    }

    static ColorStateList catalogueAccent(boolean checked, boolean partial) {
        return checked ? ACCENT_CHECKED : partial ? ACCENT_PARTIAL : ACCENT_NONE;
    }

    static GradientDrawable highlight(View view, int radiusDp) {
        int focus = isLight(view) ? FOCUS_LIGHT : FOCUS_DARK;
        return rounded(view, radiusDp, focus, focus);
    }

    static GradientDrawable circle(boolean focused) {
        return circle(null, focused);
    }

    static GradientDrawable circle(View view, boolean focused) {
        boolean light = isLight(view);
        GradientDrawable shape = new GradientDrawable();
        shape.setShape(GradientDrawable.OVAL);
        shape.setColor(focused ? (light ? FOCUS_LIGHT : FOCUS_DARK) : (light ? CIRCLE_LIGHT_FILL : CIRCLE_DARK_FILL));
        if (view != null && !focused) {
            shape.setStroke(1, light ? BORDER_LIGHT : BORDER_DARK);
        }
        return shape;
    }

    private static GradientDrawable rounded(View view, int radiusDp, int start, int end) {
        GradientDrawable shape;
        if (start == end) {
            shape = new GradientDrawable();
            shape.setColor(start);
        } else {
            shape = new GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM, new int[]{start, end});
        }
        shape.setCornerRadius(radiusDp * view.getResources().getDisplayMetrics().density);
        return shape;
    }
}
