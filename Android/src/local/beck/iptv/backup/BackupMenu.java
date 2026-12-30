package local.beck.iptv;

import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.text.DateFormat;
import java.text.NumberFormat;
import java.util.Date;
import org.json.JSONObject;

final class BackupMenu {
    private final LiveActivity ui;
    private final BackupStore store;
    private long token;

    BackupMenu(LiveActivity ui, Core core, SourceVault vault) {
        this.ui = ui;
        store = new BackupStore(ui.getNoBackupFilesDir(), core, vault);
    }

    private int backOrigin = 5;

    void open(int focus) {
        open(focus, backOrigin);
    }

    void open(int focus, int origin) {
        backOrigin = origin;
        boolean saved = store.exists();
        ui.page(ui.getString(R.string.backup_and_restore), () -> ui.generalSettings(backOrigin));
        ui.add(ui.getString(R.string.create_backup) + "\n" + ui.getString(R.string.backup_contents), () -> {
            if (store.exists()) new MenuDialogs(ui).confirm(ui.getString(R.string.replace_the_backup_on_this_device), ui.getString(R.string.replace_backup), this::create);
            else create();
        });
        if (saved) ui.add(ui.getString(R.string.preview_restore), this::inspect);
        ui.show(focus);
        ui.message((saved ? "" : ui.getString(R.string.no_backup_yet) + "  ·  ") + ui.getString(R.string.excludes_urls_passwords_and_guides));
    }

    private void create() {
        ui.job(() -> { store.create(ui.compact()); return true; }, ok -> {
            open(1);
            ui.message(ui.getString(R.string.backup_saved));
        }, this::failed);
    }

    private void inspect() {
        ui.job(store::preview, data -> {
            token = data.optLong("token");
            if (!ui.isForeground()) { cancel(); return; }
            String date = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT, ui.interfaceLocale())
                    .format(new Date(data.optLong("created") * 1000));
            boolean playing = ui.activeChannel() != null;
            Runnable leave = () -> { cancel(); open(1); };
            ui.page(ui.getString(R.string.restore_preview) + "  ·  " + date, leave);
            ui.mountSettingsSummary(summary(data));
            ui.add(ui.getString(R.string.cancel), leave);
            ui.add(ui.getString(playing ? R.string.stop_playback : R.string.confirm_restore), () -> {
                if (playing) {
                    cancel();
                    ui.stop();
                    inspect();
                } else restore(data.optBoolean("compact", true));
            });
            ui.show(0);
        }, this::failed);
    }

    private ScrollView summary(JSONObject data) {
        ScrollView scroll = new ScrollView(ui);
        LinearLayout table = new LinearLayout(ui);
        table.setOrientation(LinearLayout.VERTICAL);
        int gap = Math.round(8 * ui.getResources().getDisplayMetrics().density);
        table.setPaddingRelative(2 * gap, gap, 2 * gap, gap);
        scroll.setFocusable(false);
        int[] labels = { R.string.subscriptions, R.string.details_needed, R.string.to_remove,
                R.string.channel_rules, R.string.programme_rule_packs, R.string.my_groups, R.string.favourites };
        String[] fields = { "sources", "pending", "removed", "channels", "programmes", "groups", "favorites" };
        NumberFormat numbers = NumberFormat.getIntegerInstance(InterfaceLanguage.primaryLocale(ui.getResources()));
        for (int i = 0; i < labels.length; i++) {
            LinearLayout row = new LinearLayout(ui);
            row.setPadding(0, 0, 0, gap / 2);
            TextView label = new TextView(ui);
            label.setText(labels[i]);
            label.setTextSize(LiveActivity.ROW_SP);
            label.setPaddingRelative(0, 0, gap, 0);
            row.addView(label, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
            TextView count = new TextView(ui);
            count.setText(numbers.format(data.optInt(fields[i])));
            count.setFontFeatureSettings("tnum");
            count.setTextSize(LiveActivity.ROW_SP);
            row.addView(count);
            table.addView(row);
        }
        TextView warning = new TextView(ui);
        warning.setPadding(0, gap, 0, 0);
        warning.setText(R.string.restore_warning);
        table.addView(warning);
        scroll.addView(table);
        return scroll;
    }

    void suspend() {
        long pending = token;
        token = 0;
        cancel();
        if (pending != 0) ui.programmeJob(() -> {
            try { store.cancel(pending); }
            catch (IllegalStateException ignored) { /* Core already disposed. */ }
        });
    }

    void cancel() {
        if (token != 0) {
            store.cancel(token);
            token = 0;
        }
    }

    private void restore(boolean compact) {
        long confirmed = token;
        if (confirmed == 0) { inspect(); return; }
        if (!ui.canRestore()) {
            cancel();
            open(1);
            ui.message(ui.getString(R.string.stop_playback_and_wait_for_updates));
            return;
        }
        token = 0;
        ui.job(() -> {
            try { return store.restore(confirmed); }
            finally { store.cancel(confirmed); }
        }, result -> {
            ui.compact(compact);
            ui.applySnapshot(result);
            open(1);
            ui.message(ui.getString(R.string.restored));
        }, this::failed);
    }

    private void failed(Exception error) {
        open(store.exists() ? 1 : 0);
        String notice;
        switch (String.valueOf(error.getMessage())) {
            case "credentialUnavailable": notice = ui.getString(R.string.can_t_access_local_credentials); break;
            case "backupLimit": notice = ui.getString(R.string.backup_exceeds_16_mb); break;
            case "backupConflict": notice = ui.getString(R.string.subscription_conflicts_with_a_local_list); break;
            case "backupVersion": notice = ui.getString(R.string.unsupported_backup_version); break;
            case "invalidBackup": notice = ui.getString(R.string.backup_is_damaged); break;
            case "staleBackup": notice = ui.getString(R.string.data_changed_preview_again); break;
            case "backupBusy": notice = ui.getString(R.string.stop_playback_and_wait_for_updates); break;
            default: notice = ui.getString(R.string.can_t_read_or_save_the_backup);
        }
        ui.message(notice);
    }
}
