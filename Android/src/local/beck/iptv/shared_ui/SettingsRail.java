package local.beck.iptv;

import android.graphics.drawable.Drawable;
import android.view.Gravity;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;

/** The detail list owns focus while this full-height rail mirrors tvOS's collapsed sidebar. */
final class SettingsRail extends LinearLayout {
    static final int WIDTH = 48;
    private static final int HEADER_OFFSET = 1;
    enum Section {
        GENERAL(R.drawable.ic_settings_general),
        ADVANCED(R.drawable.ic_settings_advanced),
        CAPTIONS(R.drawable.ic_settings_captions),
        CHANNELS(R.drawable.ic_settings_sources),
        PROGRAMMES(R.drawable.ic_settings_guides),
        ABOUT(R.drawable.ic_settings_about);

        final int icon;
        Section(int icon) { this.icon = icon; }
    }

    private static final Section[] SECTIONS = Section.values();
    private final int preferredInset;
    private final int iconStackHeight;
    private int active = -1;

    SettingsRail(LiveActivity ui) {
        super(ui);
        setOrientation(VERTICAL);
        setGravity(Gravity.CENTER_HORIZONTAL | Gravity.TOP);
        preferredInset = ui.dp(14);
        setBackground(MenuMaterial.panel(this, 18));
        setClipToOutline(true);
        setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        ImageView brand = new ImageView(ui);
        brand.setImageResource(R.drawable.ic_settings_tv);
        brand.setScaleType(ImageView.ScaleType.FIT_CENTER);
        brand.setPadding(ui.dp(5), ui.dp(5), ui.dp(5), ui.dp(5));
        brand.setColorFilter(MenuMaterial.primaryInk(ui));
        LayoutParams brandLp = new LayoutParams(ui.dp(32), ui.dp(32));
        brandLp.bottomMargin = ui.dp(10);
        addView(brand, brandLp);
        int stackHeight = brandLp.height + brandLp.bottomMargin;
        for (int i = 0; i < SECTIONS.length; i++) {
            Section section = SECTIONS[i];
            ImageView item = new ImageView(ui);
            item.setImageResource(section.icon);
            item.setScaleType(ImageView.ScaleType.FIT_CENTER);
            item.setPadding(ui.dp(7), ui.dp(7), ui.dp(7), ui.dp(7));
            item.setColorFilter(MenuMaterial.rowSecondaryColor(this).getDefaultColor());
            LayoutParams lp = new LayoutParams(ui.dp(34), ui.dp(34));
            if (i > 0) lp.topMargin = ui.dp(6);
            addView(item, lp);
            stackHeight += lp.height + lp.topMargin;
        }
        iconStackHeight = stackHeight;
        setVisibility(GONE);
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        // Sacrifice only inner whitespace when the largest icons approach the rail height.
        int remaining = MeasureSpec.getSize(heightSpec) - iconStackHeight;
        int inset = Math.min(preferredInset, Math.max(0, remaining / 2));
        if (getPaddingTop() != inset) setPadding(0, inset, 0, inset);
        super.onMeasure(widthSpec, heightSpec);
    }

    static Drawable rowIcon(LiveActivity ui, int section) {
        if (section < 0 || section >= SECTIONS.length) return null;
        Drawable icon = ui.getDrawable(SECTIONS[section].icon).mutate();
        icon.setTintList(MenuMaterial.rowPrimaryColor(ui.getWindow().getDecorView()));
        icon.setBounds(0, 0, ui.dp(17), ui.dp(17));
        return icon;
    }

    void refreshTheme() {
        setBackground(MenuMaterial.panel(this, 18));
        if (getChildCount() > 0 && getChildAt(0) instanceof ImageView brand) {
            brand.setColorFilter(MenuMaterial.primaryInk(getContext()));
        }
        for (int i = 0; i < SECTIONS.length; i++) {
            View child = getChildAt(i + HEADER_OFFSET);
            if (!(child instanceof ImageView item)) continue;
            if (i == active) {
                item.setBackground(MenuMaterial.railActive(item));
                item.setColorFilter(MenuMaterial.rowTextColor(this, false));
            } else {
                item.setBackground(null);
                item.setColorFilter(MenuMaterial.rowSecondaryColor(this).getDefaultColor());
            }
        }
    }

    void show(int section) {
        if (active == section) return;
        if (active >= 0) {
            ImageView previous = (ImageView)getChildAt(active + HEADER_OFFSET);
            previous.setBackground(null);
            previous.setColorFilter(MenuMaterial.rowSecondaryColor(this).getDefaultColor());
        }
        active = section;
        if (active >= 0) {
            ImageView current = (ImageView)getChildAt(active + HEADER_OFFSET);
            current.setBackground(MenuMaterial.railActive(current));
            current.setColorFilter(MenuMaterial.rowTextColor(this, false));
        }
        setVisibility(active >= 0 ? VISIBLE : GONE);
    }
}
