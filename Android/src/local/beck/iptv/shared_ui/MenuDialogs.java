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
                dialog.setOnShowListener(ignored -> {
                    android.view.Window window = dialog.getWindow();
                    if (window == null) return;
                    View decor = window.getDecorView();
                    window.setBackgroundDrawable(MenuMaterial.panel(decor, 18));
                    window.setDimAmount(0.24f);
                    window.setElevation(0);
                    window.setLayout(Math.min(ui.viewportWidth() - ui.dp(48), ui.viewportPanel(.54f, 380, 560)), -2);
                    for (int which : new int[]{AlertDialog.BUTTON_NEGATIVE, AlertDialog.BUTTON_NEUTRAL,
                            AlertDialog.BUTTON_POSITIVE}) {
                        Button button = dialog.getButton(which);
                        if (button != null) styleButton(ui, button, false);
                    }
                });
                return dialog;
            }
        };
    }

    static void styleButton(LiveActivity ui, Button button, boolean row) {
        button.setAllCaps(false);
        button.setTextSize(row ? LiveActivity.ROW_SP : 14);
        button.setGravity(Gravity.CENTER_VERTICAL | (row ? Gravity.START : Gravity.CENTER_HORIZONTAL));
        button.setPaddingRelative(ui.dp(12), ui.dp(7), ui.dp(12), ui.dp(7));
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
            rows.addView(row, new LinearLayout.LayoutParams(-1, -2));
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
        android.widget.FrameLayout box = new android.widget.FrameLayout(ui);
        box.setPaddingRelative(ui.dp(20), ui.dp(8), ui.dp(20), 0);
        box.addView(field);
        AlertDialog dialog = MenuDialogs.builder(ui).setTitle(title).setView(box)
                .setNegativeButton(ui.getString(R.string.cancel), null).setPositiveButton(ui.getString(R.string.ok), null).show();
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
