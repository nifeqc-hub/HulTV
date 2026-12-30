package local.beck.iptv;

import org.json.*;
import static local.beck.iptv.Core.fields;

final class LibraryMenu {
    private final LiveActivity ui;
    private final Core core;
    private final MenuDialogs dialogs;
    private final Runnable parent;
    private JSONArray categories;
    private boolean editingSelection;
    private String text = "";
    private int offset;

    LibraryMenu(LiveActivity ui, Core core) {
        this(ui, core, null);
    }

    LibraryMenu(LiveActivity ui, Core core, Runnable parent) {
        this.ui = ui;
        this.core = core;
        this.parent = parent;
        dialogs = new MenuDialogs(ui);
    }

    void selection(int focus) {
        selectionForPack(null);
    }

    private void selectionForPack(String requestedPackId) {
        JSONObject reply = requestedPackId == null
                ? core.request("kind", "packProgrammeSelection")
                : core.request("kind", "packProgrammeSelection", "pack_id", requestedPackId);
        String activePackId = reply.optString("active_pack", requestedPackId == null ? "" : requestedPackId);
        JSONArray packsJson = reply.optJSONArray("packs");
        java.util.List<ProgrammeSelectionStage.PackTab> packTabs = new java.util.ArrayList<>();
        if (packsJson != null) {
            for (int i = 0; i < packsJson.length(); i++) {
                JSONObject p = packsJson.optJSONObject(i);
                if (p == null) continue;
                packTabs.add(new ProgrammeSelectionStage.PackTab(
                        p.optString("id"), p.optString("name"), p.optInt("count"), p.optInt("hidden_count")));
            }
        }
        JSONArray catsJson = reply.optJSONArray("categories");
        java.util.List<ProgrammeSelectionStage.Category> stageCategories = new java.util.ArrayList<>();
        java.util.Set<String> visibleIds = new java.util.HashSet<>();
        if (catsJson != null) {
            for (int i = 0; i < catsJson.length(); i++) {
                JSONObject c = catsJson.optJSONObject(i);
                if (c == null) continue;
                JSONArray itemsJson = c.optJSONArray("items");
                if (itemsJson == null || itemsJson.length() == 0) continue;
                java.util.List<ProgrammeSelectionStage.Item> items = new java.util.ArrayList<>(itemsJson.length());
                for (int j = 0; j < itemsJson.length(); j++) {
                    JSONObject item = itemsJson.optJSONObject(j);
                    if (item == null) continue;
                    String rid = item.optString("id");
                    String rname = item.optString("name");
                    if (item.optBoolean("visible", true)) visibleIds.add(rid);
                    items.add(new ProgrammeSelectionStage.Item(rid, rname));
                }
                if (!items.isEmpty()) {
                    String catName = c.optString("name");
                    stageCategories.add(new ProgrammeSelectionStage.Category(
                            catName.isEmpty() ? ui.getString(R.string.uncategorized) : catName, items));
                }
            }
        }
        ProgrammeSelectionStage stage = new ProgrammeSelectionStage(
                ui, stageCategories, packTabs, activePackId,
                new ProgrammeSelectionStage.Callbacks() {
                    @Override public java.util.Set<String> visibleIds() {
                        return new java.util.HashSet<>(visibleIds);
                    }
                    @Override public void toggleBatch(java.util.List<String> ids, boolean visible) {
                        if (ids.isEmpty()) return;
                        core.request("kind", "setPackProgrammeVisibility",
                                "pack_id", activePackId, "rule_ids", new JSONArray(ids), "visible", visible);
                        if (visible) visibleIds.addAll(ids); else visibleIds.removeAll(ids);
                    }
                    @Override public void selectPack(String nextPackId) {
                        if (!nextPackId.equals(activePackId)) selectionForPack(nextPackId);
                    }
                    @Override public void exitStage() {
                        if (parent != null) parent.run();
                    }
                });
        ui.mountStagePanel(stage, () -> {
            if (!stage.handleBack() && parent != null) parent.run();
        }, stage::requestInitialFocus);
    }

    private String categoryTitle(String name) {
        return name.isEmpty() ? ui.getString(R.string.uncategorized) : name;
    }

    private void openDirectory(String category, int start, int origin) {
        editingSelection = false;
        ui.page(ui.getString(R.string.library_directory_hint,
                category == null ? ui.getString(R.string.selected_programmes) : categoryTitle(category)), () -> selection(origin));
        ui.enableListLeftBack();
        ui.show(0);
        loadDirectory(category, start, origin, 0);
    }

    private void loadDirectory(String category, int start, int origin, int focus) {
        JSONObject request = fields("kind", "programmeSelection", "offset", start, "followed_only", category == null);
        if (category != null) {
            try { request.put("category", category); }
            catch (JSONException error) { throw new IllegalStateException(error); }
        }
        ui.readProgramme(request, reply -> {
            editingSelection = false;
            JSONObject data = reply.optJSONObject("programme_library");
            if (start > 0 && data.optJSONArray("rows").length() == 0) {
                loadDirectory(category, Math.max(0, start - 50), origin, focus);
                return;
            }
            ui.clearListRows();
            showDirectory(data, category, start, origin, focus);
        }, () -> {
            editingSelection = false;
            if (ui.itemCount() == 0) {
                ui.add(ui.getString(R.string.refresh), () -> openDirectory(category, start, origin));
                ui.show(0);
            }
        });
    }

    private void showDirectory(JSONObject data, String category, int start, int origin, int focus) {
        JSONArray rows = data.optJSONArray("rows");
        if (rows.length() == 0) {
            ui.add(ui.getString(R.string.back), () -> selection(origin));
            ui.show(0);
            ui.message(ui.getString(category == null ? R.string.no_followed_programmes : R.string.programme_preferences_empty));
            return;
        }
        if (start > 0) ui.add(ui.getString(R.string.previous), () -> openDirectory(category, start - 50, origin));
        for (int i = 0; i < rows.length(); i++) {
            JSONObject row = rows.optJSONObject(i);
            JSONObject target = row.optJSONObject("target");
            JSONObject preference = row.optJSONObject("preference");
            boolean selected = preference != null && preference.optBoolean("followed");
            int position = ui.itemCount();
            ui.addCatalogueChoice(target.optString("name"), selected, () -> {
                if (editingSelection) return;
                editingSelection = true;
                try {
                    edit(data, fields("operation", "follow", "id", target.optString("id"), "enabled", !selected));
                    } catch (IllegalStateException error) {
                    if (!"staleProgramme".equals(error.getMessage())) {
                        editingSelection = false;
                        throw error;
                    }
                }
                loadDirectory(category, start, origin, position);
            });
        }
        if (start + rows.length() < data.optInt("total")) {
            ui.add(ui.getString(R.string.next), () -> openDirectory(category, start + 50, origin));
        }
        ui.show(focus);
    }

    void search(Runnable back, int focus) {
        ui.page(ui.getString(R.string.search_channels_or_shows), back);
        ui.add(ui.getString(R.string.search_channels), () -> dialogs.input(ui.getString(R.string.channel_or_category), "", query -> channels(query, 0, back)));
        ui.add(ui.getString(R.string.search_programmes), () -> dialogs.input(ui.getString(R.string.title_or_channel), "", query ->
                ui.browse(query, () -> search(back, 1))));
        ui.show(focus);
    }

    private void channels(String query, int start, Runnable back) {
        JSONObject page = core.request("kind", "channelPage", "text", query, "offset", start).optJSONObject("channel_page");
        JSONArray ids = page.optJSONArray("ids");
        int size = page.optInt("size"), total = page.optInt("total");
        ui.page(query + "  ·  " + ui.quantity(R.plurals.channel_count_unit, total), () -> search(back, 0));
        ui.add(ui.getString(R.string.search_again), () -> dialogs.input(ui.getString(R.string.channel_or_category), query, value -> channels(value, 0, back)));
        if (start > 0) ui.add(ui.getString(R.string.previous), () -> channels(query, start - size, back));
        int focus = ui.itemCount();
        for (int i = 0; i < ids.length(); i++) {
            String id = ids.optString(i);
            String name = ui.channelName(id);
            if (name != null) ui.add(name, () -> ui.select(id));
        }
        if (start + size < total) ui.add(ui.getString(R.string.next), () -> channels(query, start + size, back));
        ui.show(focus);
        if (ids.length() == 0) ui.message(ui.getString(R.string.no_matching_channels));
    }

    private JSONObject library() {
        return core.request("kind", "programmeLibrary", "text", text, "offset", offset)
                .optJSONObject("programme_library");
    }

    private void edit(JSONObject library, JSONObject edit) {
        core.request("kind", "editLibrary", "version", library.optLong("version"), "edit", edit);
    }

    void preferences(int focus) {
        JSONObject data = library();
        JSONArray rows = data.optJSONArray("rows");
        ui.page(ui.getString(R.string.library_personal_groups_title), parent);
        ui.add(text.isEmpty() ? ui.getString(R.string.find_programme) : ui.getString(R.string.find) + "  ·  " + text, () ->
                dialogs.input(ui.getString(R.string.programme_title), text, query -> { text = query; offset = 0; preferences(0); }));
        ui.add(ui.getString(R.string.manage_programme_groups), ui.getString(R.string.library_manage_groups_desc), () -> groups(0));
        if (ui.programmeRulesSettings().optBoolean("enabled")) {
            int sports = ui.itemCount();
            ui.add(ui.getString(R.string.library_sports_keywords_title), ui.getString(R.string.library_sports_keywords_desc),
                    () -> ui.editSportsTerms(() -> preferences(sports)));
        }
        if (!text.isEmpty()) ui.add(ui.getString(R.string.clear_search), () -> { text = ""; offset = 0; preferences(0); });
        if (offset > 0) ui.add(ui.getString(R.string.previous), () -> { offset -= 50; preferences(0); });
        for (int i = 0; i < rows.length(); i++) {
            int index = i, pos = ui.itemCount();
            JSONObject row = rows.optJSONObject(i), target = row.optJSONObject("target");
            JSONObject pref = row.optJSONObject("preference");
            String mark = pref != null && pref.optBoolean("followed") ? "  ·  " + ui.getString(R.string.followed) : "";
            if (pref != null && !pref.isNull("schedule")) mark += "  ·  " + ui.getString(R.string.custom_schedule);
            ui.add(target.optString("name") + mark + "\n" + target.optString("category"),
                    () -> membership(index, pos, 0));
        }
        if (offset + rows.length() < data.optInt("total")) ui.add(ui.getString(R.string.next), () -> { offset += 50; preferences(0); });
        ui.show(focus);
        if (rows.length() == 0) {
            int empty = R.string.programme_preferences_empty;
            ui.message(ui.getString(text.isEmpty() ? empty : R.string.no_matching_programmes));
        }
    }

    private void membership(int index, int pos, int focus) {
        JSONObject data = library();
        JSONObject row = data.optJSONArray("rows").optJSONObject(index);
        JSONObject target = row.optJSONObject("target"), pref = row.optJSONObject("preference");
        String id = target.optString("id");
        boolean followed = pref != null && pref.optBoolean("followed");
        ui.page(target.optString("name"), () -> preferences(pos));
        ui.add(followed ? ui.getString(R.string.unfollow_programme) : ui.getString(R.string.follow_programme), () -> {
            edit(data, fields("operation", "follow", "id", id, "enabled", !followed));
            membership(index, pos, 0);
        });
        JSONObject schedule = pref == null ? null : pref.optJSONObject("schedule");
        Runnable resume = () -> membership(index, pos, 1);
        ui.add(schedule == null ? ui.getString(R.string.schedule) : ui.getString(R.string.schedule) + "  ·  " + ui.getString(R.string.custom), () ->
                new ProgrammeSchedule(ui, target.optString("name"), schedule, value -> {
                    edit(data, fields("operation", "schedule", "id", id, "value", value));
                    resume.run();
                    ui.message(value == null ? ui.getString(R.string.schedule_reset) : ui.getString(R.string.schedule_saved));
                }, resume).open(0));
        JSONArray groups = data.optJSONArray("groups");
        for (int i = 0; i < groups.length(); i++) {
            int button = ui.itemCount();
            String name = groups.optString(i);
            boolean member = pref != null && contains(pref.optJSONArray("groups"), name);
            ui.add(name + (member ? "  ·  " + ui.getString(R.string.added) : ""), () -> {
                edit(data, fields("operation", "assign", "id", id, "name", name, "enabled", !member));
                membership(index, pos, button);
            });
        }
        ui.add(ui.getString(R.string.new_programme_group), () -> dialogs.input(ui.getString(R.string.group_name), "", name -> {
            edit(data, fields("operation", "create", "name", name));
            membership(index, pos, 0);
        }));
        ui.show(focus);
    }

    private boolean contains(JSONArray values, String name) {
        for (int i = 0; i < values.length(); i++) if (name.equals(values.optString(i))) return true;
        return false;
    }

    private void groups(int focus) {
        JSONObject data = library();
        JSONArray groups = data.optJSONArray("groups");
        ui.page(ui.getString(R.string.programme_groups), () -> preferences(1));
        ui.add(ui.getString(R.string.new_programme_group), () -> dialogs.input(ui.getString(R.string.group_name), "", name -> {
            edit(data, fields("operation", "create", "name", name));
            groups(0);
        }));
        for (int i = 0; i < groups.length(); i++) {
            int pos = i + 1;
            String name = groups.optString(i);
            ui.add(name, () -> {
                ui.page(name, () -> groups(pos));
                ui.add(ui.getString(R.string.rename), () -> dialogs.input(ui.getString(R.string.group_name), name, value -> {
                    edit(data, fields("operation", "rename", "name", name, "value", value));
                    groups(pos);
                }));
                ui.add(ui.getString(R.string.delete_group), () -> dialogs.confirm(ui.getString(R.string.delete_group) + " · " + name, ui.getString(R.string.delete), () -> {
                    edit(data, fields("operation", "delete", "name", name));
                    groups(pos);
                }));
                ui.show(0);
            });
        }
        ui.show(focus);
    }
}
