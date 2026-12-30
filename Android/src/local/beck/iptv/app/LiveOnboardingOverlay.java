package local.beck.iptv;

import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * First-run welcome card and live remote-control hint pill for {@link LiveActivity}.
 */
final class LiveOnboardingOverlay {
    private final LiveActivity host;
    private View welcomeCard;
    private TextView liveHintPill;
    private final Runnable hideLiveHint = this::hideOnboardingHint;

    LiveOnboardingOverlay(LiveActivity host) {
        this.host = host;
    }

    boolean isWelcomeCardVisible() {
        return welcomeCard != null;
    }

    boolean isLiveHintVisible() {
        return liveHintPill != null;
    }

    void dismissWelcomeCard() {
        if (welcomeCard == null) return;
        if (host.rootContainer != null) host.rootContainer.removeView(welcomeCard);
        welcomeCard = null;
    }

    void showWelcomeCard() {
        if (host.rootContainer == null || welcomeCard != null) return;
        if (host.playbackHud != null) host.playbackHud.dismiss();
        LinearLayout card = new LinearLayout(host);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setGravity(Gravity.CENTER_HORIZONTAL);
        card.setPadding(host.dp(28), host.dp(24), host.dp(28), host.dp(22));
        card.setBackground(MenuMaterial.panel(card, 20));

        TextView headingView = new TextView(host);
        headingView.setText(R.string.welcome_heading);
        headingView.setTextColor(MenuMaterial.primaryInk(host));
        headingView.setTextSize(24f);
        headingView.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        card.addView(headingView, new LinearLayout.LayoutParams(-2, -2));

        TextView subtitleView = new TextView(host);
        subtitleView.setText(R.string.welcome_subtitle);
        subtitleView.setTextColor(MenuMaterial.secondaryInk(host));
        subtitleView.setTextSize(15f);
        LinearLayout.LayoutParams subLp = new LinearLayout.LayoutParams(-2, -2);
        subLp.topMargin = host.dp(6);
        subLp.bottomMargin = host.dp(20);
        card.addView(subtitleView, subLp);

        Button scanBtn = buildWelcomeAction(
                host.getString(R.string.welcome_scan_import),
                host.getString(R.string.source_recommended),
                true,
                () -> {
                    dismissWelcomeCard();
                    host.sourcesController.addSourceChoice(host.sourcesController.nextSourceSlot());
                });
        card.addView(scanBtn, new LinearLayout.LayoutParams(-1, -2));

        Button addBtn = buildWelcomeAction(
                host.getString(R.string.welcome_add_source),
                null,
                false,
                () -> {
                    dismissWelcomeCard();
                    host.sourcesController.sourcesMenu(0);
                });
        LinearLayout.LayoutParams addLp = new LinearLayout.LayoutParams(-1, -2);
        addLp.topMargin = host.dp(10);
        card.addView(addBtn, addLp);

        TextView hintView = new TextView(host);
        hintView.setText(R.string.welcome_remote_hint);
        hintView.setTextColor(MenuMaterial.primaryInk(host));
        hintView.setTextSize(14.5f);
        hintView.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        hintView.setGravity(Gravity.CENTER);
        hintView.setPadding(host.dp(16), host.dp(8), host.dp(16), host.dp(8));
        GradientDrawable hintBg = new GradientDrawable();
        hintBg.setCornerRadius(host.dp(14));
        hintBg.setColor(MenuMaterial.isLight(host) ? 0x14141821 : 0x1EFFFFFF);
        hintBg.setStroke(host.dp(1), MenuMaterial.isLight(host) ? 0x20141821 : 0x28FFFFFF);
        hintView.setBackground(hintBg);
        LinearLayout.LayoutParams hintLp = new LinearLayout.LayoutParams(-1, -2);
        hintLp.topMargin = host.dp(20);
        card.addView(hintView, hintLp);

        FrameLayout.LayoutParams cardLp = new FrameLayout.LayoutParams(
                host.viewportPanel(0.54f, 440, 560), -2, Gravity.CENTER);
        card.setAlpha(0f);
        host.rootContainer.addView(card, cardLp);
        welcomeCard = card;
        card.animate().alpha(1f).setDuration(220).start();
        scanBtn.post(scanBtn::requestFocus);
    }

    private Button buildWelcomeAction(String label, String badgeText, boolean primary, Runnable action) {
        Button btn = new Button(host);
        btn.setAllCaps(false);
        btn.setText(badgeText == null ? label : label + "   ·   " + badgeText);
        btn.setTextSize(16f);
        btn.setTypeface(Typeface.create("sans-serif-medium", primary ? Typeface.BOLD : Typeface.NORMAL));
        btn.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        btn.setPaddingRelative(host.dp(18), host.dp(14), host.dp(18), host.dp(14));
        btn.setFocusable(true);
        btn.setOnClickListener(v -> action.run());
        Runnable restyle = () -> {
            boolean focused = btn.hasFocus();
            boolean light = MenuMaterial.isLight(host);
            GradientDrawable bg = new GradientDrawable();
            bg.setCornerRadius(host.dp(14));
            if (focused) {
                bg.setColor(MenuMaterial.focusedFill(host));
                btn.setTextColor(MenuMaterial.focusedInk(host));
            } else {
                bg.setColor(primary ? (light ? 0x24169C6B : 0x2828C88C) : (light ? 0x14141821 : 0x1AFFFFFF));
                bg.setStroke(host.dp(1), primary ? 0x6628C88C : (light ? 0x20141821 : 0x26FFFFFF));
                btn.setTextColor(MenuMaterial.primaryInk(host));
            }
            btn.setBackground(bg);
        };
        btn.setOnFocusChangeListener((v, focused) -> restyle.run());
        restyle.run();
        return btn;
    }

    void maybeShowLiveOnboardingHint() {
        if (host.rootContainer == null || liveHintPill != null) return;
        SharedPreferences prefs = host.getSharedPreferences("appearance", 0);
        if (prefs.getBoolean("onboarding.liveHintShown", false)) return;
        prefs.edit().putBoolean("onboarding.liveHintShown", true).apply();

        TextView pill = new TextView(host);
        pill.setText(R.string.live_remote_hint);
        pill.setTextColor(0xFFF3F6FA);
        pill.setTextSize(15f);
        pill.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        pill.setPadding(host.dp(18), host.dp(9), host.dp(18), host.dp(9));
        pill.setFocusable(false);
        pill.setClickable(false);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(host.dp(20));
        bg.setColor(0xB80E121A);
        bg.setStroke(host.dp(1), 0x29FFFFFF);
        pill.setBackground(bg);

        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(-2, -2, Gravity.CENTER_HORIZONTAL | Gravity.BOTTOM);
        int edge = TvScreenInsets.edge(host.rootContainer);
        lp.setMargins(edge, edge, edge, edge);
        pill.setAlpha(0f);
        host.rootContainer.addView(pill, lp);
        liveHintPill = pill;
        pill.animate().alpha(1f).setDuration(240).start();
        host.clock.removeCallbacks(hideLiveHint);
        host.clock.postDelayed(hideLiveHint, 5000);
    }

    void hideOnboardingHint() {
        host.clock.removeCallbacks(hideLiveHint);
        if (liveHintPill == null) return;
        TextView pill = liveHintPill;
        liveHintPill = null;
        pill.animate().alpha(0f).setDuration(200).withEndAction(() -> {
            if (host.rootContainer != null) host.rootContainer.removeView(pill);
        }).start();
    }
}
