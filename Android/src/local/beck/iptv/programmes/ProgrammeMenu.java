package local.beck.iptv;

import org.json.*;
import java.util.function.Consumer;
import static local.beck.iptv.Core.fields;

final class ProgrammeMenu {
    private final LiveActivity ui;
    private final Core core;
    private final MenuDialogs dialogs;

    ProgrammeMenu(LiveActivity ui, Core core) {
        this.ui = ui;
        this.core = core;
        dialogs = new MenuDialogs(ui);
    }

    void current(String channel, int slot, Runnable back) {
        try {
            correction(core.request("kind", "nowProgrammeCorrection", "channel", channel, "source", slot,
                    "wall", Guides.now()), back, saved -> {
                    back.run();
                    ui.message(ui.getString(saved ? R.string.correction_saved : R.string.can_t_save_select_the_airing_again));
                });
        } catch (IllegalStateException e) { ui.message(ui.getString(R.string.no_current_show_to_correct)); }
    }

    void airing(long token, String programme, JSONObject choice, Runnable back, Consumer<Boolean> restored) {
        correction(core.request("kind", "openProgrammeCorrection", "token", token,
                "programme", programme, "channel", choice.optString("id"), "source", choice.optInt("source_slot")),
                back, restored);
    }

    private void correction(JSONObject reply, Runnable back, Consumer<Boolean> restored) {
        JSONObject menu = reply.optJSONObject("programme_correction");
        long token = menu.optLong("token");
        JSONObject current = menu.optJSONObject("current");
        String label = current == null ? menu.optString("title") : current.optJSONObject("target").optString("name");
        ui.page(label + "  ·  " + menu.optString("channel") + "  ·  " + menu.optString("source"), () -> {
            core.request("kind", "releaseContext", "correction", token);
            back.run();
        });
        if (menu.optBoolean("has_manual"))
            ui.add(ui.getString(R.string.restore_automatic_recognition), () -> apply(token, fields("operation", "automatic"), restored));
        if (current != null && current.optBoolean("featured"))
            ui.add(ui.getString(R.string.remove_from_featured), () -> dialogs.confirm(ui.getString(R.string.remove_from_featured_shows), ui.getString(R.string.remove),
                    () -> apply(token, fields("operation", "removeFeatured"), restored)));
        if (current != null && current.optBoolean("category_overridden"))
            ui.add(ui.getString(R.string.restore_default_category), () -> apply(token, fields("operation", "category"), restored));
        ui.add(ui.getString(R.string.find_correct_show), () -> dialogs.input(ui.getString(R.string.programme_title), "", text ->
                correction(core.request("kind", "searchProgrammeCorrection", "token", token, "text", text), back, restored)));
        ui.add(current == null ? ui.getString(R.string.add_as_featured_programme) : ui.getString(R.string.correct_category), () -> {
            JSONArray categories = menu.optJSONArray("categories");
            ui.page(ui.getString(R.string.programme_category), () -> correction(reply, back, restored));
            for (int i = 0; i < categories.length(); i++) {
                String name = categories.optString(i);
                ui.add(name, () -> category(token, current, name, restored));
            }
            ui.add(ui.getString(R.string.custom_category), () -> dialogs.input(ui.getString(R.string.category_name), "", name -> category(token, current, name, restored)));
            ui.show(0);
        });
        JSONArray options = menu.optJSONArray("options");
        for (int i = 0; i < options.length(); i++) {
            JSONObject target = options.optJSONObject(i);
            ui.add(target.optString("name") + "  ·  " + target.optString("category"),
                    () -> apply(token, fields("operation", "assign", "target", target.optString("id")), restored));
        }
        ui.show(0);
    }

    private void category(long token, JSONObject current, String name, Consumer<Boolean> restored) {
        apply(token, current == null ? fields("operation", "feature", "category", name)
                : fields("operation", "category", "value", name), restored);
    }

    private void apply(long token, JSONObject edit, Consumer<Boolean> restored) {
        try {
            core.request("kind", "applyProgrammeCorrection", "token", token, "wall", Guides.now(), "edit", edit);
        } catch (IllegalStateException e) {
            restored.accept(false);
            return;
        }
        restored.accept(true);
    }
}
