package local.beck.iptv;

import android.app.AlertDialog;
import android.view.KeyEvent;
import android.view.View;
import android.view.Gravity;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import java.util.function.IntConsumer;
import android.widget.EditText;
import java.util.function.Consumer;

final class MenuDialogs {
    private final LiveActivity ui;

    MenuDialogs(LiveActivity ui) { this.ui = ui; }

    // Keep platform text input, validation, and button callbacks inside the TV menu surface.
    static AlertDialog.Builder builder(LiveActivity ui) {
        int theme = MenuMaterial.isLight(ui) ? android.R.style.Theme_Material_Light_Dialog_Alert
                : android.R.style.Theme_Material_Dialog_Alert;
        return new AlertDialog.Builder(ui, theme) {
            @Override public AlertDialog create() {
                AlertDialog dialog = super.create();
                dialog.setOnShowListener(ignored -> applyChrome(ui, dialog));
                return dialog;
            }
        };
    }

    static void applyChrome(LiveActivity ui, AlertDialog dialog) {
        android.view.Window window = dialog.getWindow();
        if (window == null) return;
        View decor = window.getDecorView();
        window.setBackgroundDrawable(MenuMaterial.panel(decor, 22));
        window.setDimAmount(0.50f);
        window.setElevation(0);
        window.setLayout(Math.min(ui.viewportWidth() - ui.dp(48), ui.viewportPanel(.54f, 400, 580)), -2);

        int titleId = ui.getResources().getIdentifier("alertTitle", "id", "android");
        View titleView = titleId != 0 ? dialog.findViewById(titleId) : null;
        if (titleView instanceof android.widget.TextView tv) {
            tv.setTextColor(MenuMaterial.primaryInk(ui));
            tv.setTextSize(20f);
            tv.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.BOLD));
            tv.setIncludeFontPadding(false);
        }
        int titleTemplateId = ui.getResources().getIdentifier("title_template", "id", "android");
        View titleTemplate = titleTemplateId != 0 ? dialog.findViewById(titleTemplateId) : null;
        if (titleTemplate != null) {
            titleTemplate.setPaddingRelative(ui.dp(22), ui.dp(20), ui.dp(22), ui.dp(10));
        }

        View msgView = dialog.findViewById(android.R.id.message);
        if (msgView instanceof android.widget.TextView msg) {
            msg.setTextColor(MenuMaterial.secondaryInk(ui));
            msg.setTextSize(14.5f);
            msg.setLineSpacing(0f, 1.25f);
            msg.setPaddingRelative(ui.dp(22), ui.dp(6), ui.dp(22), ui.dp(14));
        }

        int buttonPanelId = ui.getResources().getIdentifier("buttonPanel", "id", "android");
        View buttonPanel = buttonPanelId != 0 ? dialog.findViewById(buttonPanelId) : null;
        if (buttonPanel != null) {
            buttonPanel.setPaddingRelative(ui.dp(16), ui.dp(12), ui.dp(16), ui.dp(14));
        }

        for (int which : new int[]{AlertDialog.BUTTON_NEGATIVE, AlertDialog.BUTTON_NEUTRAL,
                AlertDialog.BUTTON_POSITIVE}) {
            Button button = dialog.getButton(which);
            if (button != null) styleActionButton(ui, button, which == AlertDialog.BUTTON_POSITIVE);
        }
    }

    static void styleButton(LiveActivity ui, Button button, boolean row) {
        if (!row) {
            styleActionButton(ui, button, false);
            return;
        }
        button.setAllCaps(false);
        button.setTextSize(LiveActivity.ROW_SP);
        button.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        button.setPaddingRelative(ui.dp(14), ui.dp(8), ui.dp(14), ui.dp(8));
        button.setMinimumHeight(ui.rowHeight());
        button.setMinHeight(ui.rowHeight());
        button.setStateListAnimator(null);
        button.setElevation(0);
        button.setBackgroundTintList(null);
        android.graphics.drawable.StateListDrawable bg = new android.graphics.drawable.StateListDrawable();
        bg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.selection(button, true));
        bg.addState(new int[]{android.R.attr.state_pressed}, MenuMaterial.selection(button, true));
        bg.addState(new int[0], new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        button.setBackground(bg);
        button.setTextColor(MenuMaterial.rowPrimaryColor(button));
    }

    static void styleActionButton(LiveActivity ui, Button button, boolean primary) {
        button.setAllCaps(false);
        button.setTextSize(14.5f);
        button.setGravity(Gravity.CENTER);
        button.setPaddingRelative(ui.dp(18), ui.dp(8), ui.dp(18), ui.dp(8));
        button.setMinimumHeight(ui.rowHeight());
        button.setMinHeight(ui.rowHeight());
        button.setMinimumWidth(ui.dp(88));
        button.setMinWidth(ui.dp(88));
        button.setStateListAnimator(null);
        button.setElevation(0);
        button.setBackgroundTintList(null);
        android.graphics.drawable.StateListDrawable bg = new android.graphics.drawable.StateListDrawable();
        bg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.selection(button, true));
        bg.addState(new int[]{android.R.attr.state_pressed}, MenuMaterial.selection(button, true));
        bg.addState(new int[0], MenuMaterial.actionSurface(button, primary));
        button.setBackground(bg);
        button.setTextColor(MenuMaterial.rowPrimaryColor(button));
        android.view.ViewGroup.LayoutParams lp = button.getLayoutParams();
        if (lp instanceof android.view.ViewGroup.MarginLayoutParams mlp) {
            mlp.setMarginStart(ui.dp(6));
            mlp.setMarginEnd(ui.dp(6));
            button.setLayoutParams(mlp);
        }
    }

    static void styleInput(LiveActivity ui, EditText field) {
        field.setBackgroundTintList(null);
        field.setPaddingRelative(ui.dp(14), ui.dp(10), ui.dp(14), ui.dp(10));
        field.setMinimumHeight(ui.rowHeight());
        field.setTextColor(MenuMaterial.primaryInk(ui));
        field.setHintTextColor(MenuMaterial.secondaryInk(ui));
        android.graphics.drawable.StateListDrawable bg = new android.graphics.drawable.StateListDrawable();
        bg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.inputField(field, true));
        bg.addState(new int[0], MenuMaterial.inputField(field, false));
        field.setBackground(bg);
    }

    static void styleCompoundRow(LiveActivity ui, android.widget.CompoundButton view) {
        view.setAllCaps(false);
        view.setTextSize(15f);
        view.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        view.setPaddingRelative(ui.dp(12), ui.dp(8), ui.dp(14), ui.dp(8));
        view.setMinimumHeight(ui.rowHeight());
        view.setMinHeight(ui.rowHeight());
        view.setStateListAnimator(null);
        view.setElevation(0);
        if (android.os.Build.VERSION.SDK_INT >= 26) view.setDefaultFocusHighlightEnabled(false);
        android.graphics.drawable.StateListDrawable bg = new android.graphics.drawable.StateListDrawable();
        bg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.selection(view, true));
        bg.addState(new int[]{android.R.attr.state_pressed}, MenuMaterial.selection(view, true));
        bg.addState(new int[0], MenuMaterial.rowSurface(view, 12));
        view.setBackground(bg);
        android.content.res.ColorStateList ink = MenuMaterial.rowPrimaryColor(view);
        view.setTextColor(ink);
        view.setButtonTintList(ink);
    }

    static AlertDialog options(LiveActivity ui, int title, String[] labels, int current, IntConsumer pick) {
        ScrollView scroll = new ScrollView(ui);
        LinearLayout rows = new LinearLayout(ui);
        rows.setOrientation(LinearLayout.VERTICAL);
        rows.setPadding(ui.dp(12), ui.dp(6), ui.dp(12), ui.dp(12));
        scroll.addView(rows);
        AlertDialog dialog = builder(ui).setTitle(title).setView(scroll)
                .setNegativeButton(android.R.string.cancel, null).create();
        for (int i = 0; i < labels.length; i++) {
            final int index = i;
            Button row = new Button(ui);
            styleButton(ui, row, true);
            row.setText(labels[i] + (i == current ? "    ✓" : ""));
            row.setOnClickListener(v -> {
                dialog.dismiss();
                pick.accept(index);
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
            lp.bottomMargin = ui.dp(6);
            rows.addView(row, lp);
        }
        scroll.setFocusable(false);
        scroll.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            public void onViewDetachedFromWindow(View v) {}
            public void onViewAttachedToWindow(View v) {
                v.post(() -> {
                    View chosen = rows.getChildAt(Math.max(0, current));
                    if (chosen != null && dialog.isShowing()) chosen.requestFocus();
                });
            }
        });
        return dialog;
    }

    void input(String title, String initial, Consumer<String> save) {
        EditText field = new EditText(ui);
        field.setSingleLine();
        field.setHint(title);
        field.setText(initial);
        field.setSelectAllOnFocus(true);
        styleInput(ui, field);
        android.widget.FrameLayout box = new android.widget.FrameLayout(ui);
        box.setPaddingRelative(ui.dp(4), ui.dp(8), ui.dp(4), 0);
        box.addView(field);
        final AlertDialog[] holder = new AlertDialog[1];
        PhoneInputRelay.Session relay = PhoneInputRelay.start(ui, title,
                java.util.Collections.singletonList(new PhoneInputRelay.Field(title, field, false)),
                values -> {
                    if (values.isEmpty()) return;
                    field.setText(values.get(0));
                    AlertDialog active = holder[0];
                    if (active != null && active.isShowing()) {
                        active.getButton(AlertDialog.BUTTON_POSITIVE).performClick();
                    }
                });
        View content = relay != null ? PhoneInputRelay.compose(ui, box, relay) : box;
        if (relay == null) box.setPaddingRelative(ui.dp(20), ui.dp(8), ui.dp(20), 0);
        AlertDialog dialog = MenuDialogs.builder(ui).setTitle(title).setView(content)
                .setNegativeButton(ui.getString(R.string.cancel), null).setPositiveButton(ui.getString(R.string.ok), null).show();
        holder[0] = dialog;
        PhoneInputRelay.widenForQr(ui, dialog, relay);
        if (relay != null) relay.bindDismiss(dialog);
        connectButtons(dialog, field);
        field.requestFocus();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String value = field.getText().toString().trim();
            if (value.isEmpty()) { field.setError(ui.getString(R.string.required_field)); return; }
            try { save.accept(value); dialog.dismiss(); }
            catch (IllegalStateException e) { field.setError(ui.getString(R.string.check_your_input_or_reopen_this_page)); }
        });
    }

    static void connectButtons(AlertDialog dialog, EditText field) {
        dialog.setOnKeyListener((target, key, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN) return false;
            if (key == KeyEvent.KEYCODE_DPAD_DOWN && field.hasFocus())
                return dialog.getButton(AlertDialog.BUTTON_POSITIVE).requestFocus();
            return key == KeyEvent.KEYCODE_DPAD_UP && !field.hasFocus() && field.requestFocus();
        });
    }

    void confirm(String title, String action, Runnable run) {
        confirm(title, null, action, run);
    }

    void confirm(String title, String message, String action, Runnable run) {
        AlertDialog.Builder builder = MenuDialogs.builder(ui).setTitle(title)
                .setNegativeButton(ui.getString(R.string.cancel), null)
                .setPositiveButton(action, (target, which) -> {
                    try { run.run(); }
                    catch (IllegalStateException e) { ui.message(ui.getString(R.string.content_updated_select_again)); }
                });
        if (message != null) builder.setMessage(message);
        AlertDialog dialog = builder.show();
        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).requestFocus();
    }
}
