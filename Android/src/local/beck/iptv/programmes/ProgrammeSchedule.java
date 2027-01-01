package local.beck.iptv;

import android.app.AlertDialog;
import android.text.InputType;
import android.widget.EditText;
import java.util.*;
import java.util.function.Consumer;
import org.json.*;
import static local.beck.iptv.Core.fields;

// One draft per editor. Only an explicit save or reset writes a library edit.
final class ProgrammeSchedule {
    private static final String[] MODES = {"daily", "weekdays", "weekly", "seasonal", "irregular"};
    private final String[] labels;
    private final String[] dayNames;
    private final LiveActivity ui;
    private final String name;
    private final Consumer<JSONObject> commit;
    private final Runnable back;
    private final Set<Integer> days = new TreeSet<>();
    private final Set<String> channels = new LinkedHashSet<>();
    private String zone, mode;
    private Integer minute, duration;
    private final boolean saved;

    ProgrammeSchedule(LiveActivity ui, String name, JSONObject value, Consumer<JSONObject> commit, Runnable back) {
        this.ui = ui;
        dayNames = java.text.DateFormatSymbols.getInstance(ui.interfaceLocale()).getShortWeekdays();
        labels = new String[]{ui.getString(R.string.every_day), ui.getString(R.string.weekdays), ui.getString(R.string.weekly), ui.getString(R.string.seasonal), ui.getString(R.string.irregular)};
        this.name = name;
        this.commit = commit;
        this.back = back;
        saved = value != null;
        if (!saved) value = new JSONObject();
        zone = value.optString("zone", TimeZone.getDefault().getID());
        mode = value.optString("frequency", "irregular");
        if (!value.isNull("minute")) minute = value.optInt("minute");
        if (!value.isNull("duration")) duration = value.optInt("duration");
        JSONArray weekdays = value.optJSONArray("weekdays"), ids = value.optJSONArray("channels");
        if (weekdays != null) for (int i = 0; i < weekdays.length(); i++) days.add(weekdays.optInt(i));
        if (ids != null) for (int i = 0; i < ids.length(); i++) channels.add(ids.optString(i));
    }

    private String time() {
        return minute == null ? "" : String.format(Locale.ROOT, "%02d:%02d", minute / 60, minute % 60);
    }

    private String weekdays() {
        if (days.isEmpty()) return ui.getString(R.string.any);
        if (days.size() == 7) return ui.getString(R.string.every_day);
        if (days.equals(new TreeSet<>(Arrays.asList(2, 3, 4, 5, 6)))) return ui.getString(R.string.monday_to_friday);
        ArrayList<String> labels = new ArrayList<>();
        for (int day : days) labels.add(dayNames[day]);
        return android.text.TextUtils.join(" ", labels);
    }

    void open(int focus) {
        ui.page(ui.getString(R.string.schedule) + "  ·  " + name, back);
        ui.add(ui.getString(R.string.frequency) + "  ·  " + labels[Arrays.asList(MODES).indexOf(mode)], this::frequency);
        ui.add(ui.getString(R.string.days) + "  ·  " + weekdays(), () -> days(0));
        ui.add(ui.getString(R.string.time_zone) + "  ·  " + zone, () -> zones(""));
        ui.add(ui.getString(R.string.start_time) + "  ·  " + (minute == null ? ui.getString(R.string.any) : time()), () -> number(true));
        ui.add(ui.getString(R.string.duration) + "  ·  " + (duration == null ? ui.getString(R.string.any) : duration + " " + ui.getString(R.string.min)), () -> number(false));
        ui.add(channels.isEmpty() ? ui.getString(R.string.all_channels) : ui.getString(R.string.selected) + " " + ui.quantity(R.plurals.channel_count_unit, channels.size()), () -> stations("", 0, 0));
        ui.add(ui.getString(R.string.save_schedule) + "\n" + ui.getString(R.string.schedule_tolerance), () -> {
            JSONObject value = fields("zone", zone, "frequency", mode, "weekdays", new JSONArray(days),
                    "minute", minute, "duration", duration, "channels", new JSONArray(channels));
            try { commit.accept(value); }
            catch (IllegalStateException error) {
                ui.message("invalidSchedule".equals(error.getMessage()) ? ui.getString(R.string.check_time_zone_duration_and_channel_count) : ui.getString(R.string.not_saved_reopen_the_show));
            }
        });
        if (saved) ui.add(ui.getString(R.string.reset_schedule), () -> new MenuDialogs(ui).confirm(ui.getString(R.string.reset_schedule) + " · " + name,
                ui.getString(R.string.restore_defaults), () -> commit.accept(null)));
        ui.show(focus);
    }

    private void frequency() {
        ui.page(ui.getString(R.string.frequency), () -> open(0));
        for (int i = 0; i < MODES.length; i++) {
            String next = MODES[i];
            ui.add(labels[i], () -> {
                mode = next;
                if (mode.equals("daily") || mode.equals("weekdays")) {
                    days.clear();
                    for (int day = 1; day <= 7; day++)
                        if (mode.equals("daily") || (day >= 2 && day <= 6)) days.add(day);
                }
                open(0);
            });
        }
        ui.show(Arrays.asList(MODES).indexOf(mode));
    }

    private void days(int focus) {
        ui.page(ui.getString(R.string.days) + "  ·  " + ui.getString(R.string.select_multiple), () -> open(1));
        ui.add(ui.getString(R.string.any), () -> { days.clear(); mode = "irregular"; open(1); });
        for (int i = 1; i <= 7; i++) {
            int day = i;
            ui.add(dayNames[i] + (days.contains(i) ? "  ·  " + ui.getString(R.string.selected) : ""), () -> {
                if (!days.add(day)) days.remove(day);
                mode = "weekly";
                days(day);
            });
        }
        ui.show(focus);
    }

    private void zones(String query) {
        ui.page(ui.getString(R.string.choose_time_zone), () -> open(2));
        ui.add(ui.getString(R.string.find_time_zone), () -> new MenuDialogs(ui).input(ui.getString(R.string.city_or_time_zone), query, this::zones));
        ui.add(ui.getString(R.string.use_device_time_zone), () -> { zone = TimeZone.getDefault().getID(); open(2); });
        if (!query.isEmpty()) ui.add(ui.getString(R.string.clear_search), () -> zones(""));
        Set<String> options = new LinkedHashSet<>(Arrays.asList("Asia/Shanghai", "UTC"));
        options.addAll(new TreeSet<>(Arrays.asList(TimeZone.getAvailableIDs())));
        int row = query.isEmpty() ? 2 : 3;
        int selected = 0;
        for (String option : options) {
            if (!option.toLowerCase(Locale.ROOT).contains(query.toLowerCase(Locale.ROOT))) continue;
            boolean active = option.equals(zone);
            if (active) selected = row;
            ui.add(option + (active ? "  ·  " + ui.getString(R.string.current) : ""), () -> { zone = option; open(2); });
            row++;
        }
        ui.show(selected);
    }

    private void number(boolean start) {
        EditText field = new EditText(ui);
        field.setSingleLine();
        field.setInputType(start ? InputType.TYPE_CLASS_DATETIME | InputType.TYPE_DATETIME_VARIATION_TIME
                : InputType.TYPE_CLASS_NUMBER);
        String hint = start ? ui.getString(R.string.hh_mm_or_hhmm) : "1–1440 " + ui.getString(R.string.min);
        field.setHint(hint);
        field.setText(start ? time() : duration == null ? "" : duration.toString());
        field.setSelectAllOnFocus(true);
        MenuDialogs.styleInput(ui, field);
        String title = start ? ui.getString(R.string.start_time) + "  ·  " + zone : ui.getString(R.string.duration_min);
        android.widget.FrameLayout box = new android.widget.FrameLayout(ui);
        box.setPaddingRelative(ui.dp(4), ui.dp(8), ui.dp(4), 0);
        box.addView(field);
        final AlertDialog[] holder = new AlertDialog[1];
        PhoneInputRelay.Session relay = PhoneInputRelay.start(ui, title,
                java.util.Collections.singletonList(new PhoneInputRelay.Field(hint, field, false)),
                values -> {
                    if (values.isEmpty()) return;
                    field.setText(values.get(0));
                    AlertDialog active = holder[0];
                    if (active != null && active.isShowing()) {
                        active.getButton(AlertDialog.BUTTON_POSITIVE).performClick();
                    }
                });
        android.view.View content = relay != null ? PhoneInputRelay.compose(ui, box, relay) : box;
        if (relay == null) box.setPaddingRelative(ui.dp(20), ui.dp(8), ui.dp(20), 0);
        AlertDialog dialog = MenuDialogs.builder(ui).setTitle(title)
                .setView(content).setNegativeButton(ui.getString(R.string.cancel), null).setNeutralButton(ui.getString(R.string.any), (d, w) -> {
                    if (start) minute = null; else duration = null;
                    open(start ? 3 : 4);
                }).setPositiveButton(ui.getString(R.string.ok), null).show();
        holder[0] = dialog;
        PhoneInputRelay.widenForQr(ui, dialog, relay);
        if (relay != null) relay.bindDismiss(dialog);
        MenuDialogs.connectButtons(dialog, field);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String value = field.getText().toString().trim();
            if (start) {
                if (value.matches("[0-9]{4}")) value = value.substring(0, 2) + ":" + value.substring(2);
                if (!value.isEmpty() && !value.matches("([01]?[0-9]|2[0-3]):[0-5][0-9]")) {
                    field.setError(ui.getString(R.string.enter_00_00_23_59)); field.requestFocus(); return;
                }
                String[] parts = value.split(":");
                minute = value.isEmpty() ? null : Integer.parseInt(parts[0]) * 60 + Integer.parseInt(parts[1]);
            } else {
                if (!value.isEmpty() && (!value.matches("[0-9]{1,4}") || Integer.parseInt(value) < 1 ||
                        Integer.parseInt(value) > 1440)) {
                    field.setError(ui.getString(R.string.enter_1_1440_min)); field.requestFocus(); return;
                }
                duration = value.isEmpty() ? null : Integer.valueOf(value);
            }
            dialog.dismiss();
            open(start ? 3 : 4);
        });
    }

    private void stations(String query, int offset, int focus) {
        ui.page(ui.getString(R.string.schedule_channels) + "  ·  " + ui.getString(R.string.selected) + " " + channels.size(), () -> open(5));
        ui.add(ui.getString(R.string.all_channels), () -> { channels.clear(); open(5); });
        ui.add(ui.getString(R.string.find_channel), () -> new MenuDialogs(ui).input(ui.getString(R.string.channel_name), query, text -> stations(text, 0, 0)));
        if (!query.isEmpty()) ui.add(ui.getString(R.string.clear_search), () -> stations("", 0, 1));
        JSONObject page = ui.scheduleChannels(query, offset);
        int size = page.optInt("size"), total = page.optInt("total");
        if (offset > 0) ui.add(ui.getString(R.string.previous), () -> stations(query, offset - size, 0));
        JSONArray ids = page.optJSONArray("ids");
        for (int i = 0; i < ids.length(); i++) {
            String id = ids.optString(i), label = ui.channelName(id);
            int pos = ui.itemCount();
            ui.add(label + (channels.contains(id) ? "  ·  " + ui.getString(R.string.selected) : ""), () -> {
                if (!channels.remove(id)) {
                    if (channels.size() >= 256) { ui.message(ui.getString(R.string.select_up_to_256_channels)); return; }
                    channels.add(id);
                }
                stations(query, offset, pos);
            });
        }
        if (offset + size < total) ui.add(ui.getString(R.string.next), () -> stations(query, offset + size, 0));
        ui.show(focus);
        if (total == 0) ui.message(ui.getString(R.string.no_matching_channels));
    }
}
