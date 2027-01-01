package local.beck.iptv;

import android.app.AlertDialog;
import android.widget.EditText;
import android.view.KeyEvent;
import org.json.*;
import java.util.*;

final class PersonalMenu {
    private final LiveActivity ui;
    private final Core core;
    private JSONObject directory = new JSONObject();
    private Runnable returnFromGroups = () -> {};
    private SelectionIndex selectionIndex;

    PersonalMenu(LiveActivity ui, Core core) {
        this.ui = ui;
        this.core = core;
    }

    void update(JSONObject data) { directory = data; }
    void catalogueChanged() { selectionIndex = null; }

    JSONArray selectedIds() {
        JSONArray favorites = directory.optJSONArray("favorites");
        return favorites == null ? new JSONArray() : favorites;
    }

    private record Folder(String region, String name) {
        String label() {
            if (region.isEmpty()) return name;
            if (name.isEmpty() || region.equals(name)) return region;
            return region + " · " + name;
        }
    }

    private record Category(String name, Map<Folder, List<String>> folders, int size) {}

    private record SelectionIndex(List<ChannelDirectory.Row> source, Locale locale, List<Category> categories) {
        static SelectionIndex build(List<ChannelDirectory.Row> rows, Locale locale) {
            Map<String, Map<Folder, List<String>>> groups = new HashMap<>();
            for (ChannelDirectory.Row channel : rows) {
                Folder folder = new Folder(channel.folderRegion, channel.folder);
                groups.computeIfAbsent(channel.category, ignored -> new HashMap<>())
                        .computeIfAbsent(folder, ignored -> new ArrayList<>()).add(channel.id);
            }
            List<Category> categories = new ArrayList<>(groups.size());
            for (var entry : groups.entrySet()) {
                int count = 0;
                for (List<String> folder : entry.getValue().values()) count += folder.size();
                categories.add(new Category(entry.getKey(), entry.getValue(), count));
            }
            categories.sort(Comparator.comparing(Category::name, categoryOrder(locale)));
            return new SelectionIndex(rows, locale, categories);
        }
    }

    void selectedChannels(int focus) {
        selectedChannelsForPack(null, focus);
    }

    private void selectedChannelsForPack(String requestedPackId, int focus) {
        JSONObject packReply = requestedPackId == null
                ? core.request("kind", "packChannelSelection")
                : core.request("kind", "packChannelSelection", "pack_id", requestedPackId);
        String activePackId = packReply.optString("active_pack", "");
        JSONArray packsJson = packReply.optJSONArray("packs");
        List<SlidingSelectionStage.PackTab> packTabs = new ArrayList<>();
        if (packsJson != null) {
            for (int i = 0; i < packsJson.length(); i++) {
                JSONObject p = packsJson.optJSONObject(i);
                if (p != null) {
                    packTabs.add(new SlidingSelectionStage.PackTab(
                            p.optString("id"), p.optString("name"), p.optInt("hidden_count")));
                }
            }
        }
        JSONArray catsJson = packReply.optJSONArray("categories");
        if (catsJson != null && catsJson.length() > 0) {
            List<SlidingSelectionStage.CategoryItem> stageCategories = new ArrayList<>(catsJson.length());
            Map<String, String> keyNames = new HashMap<>();
            Set<String> visibleKeys = new HashSet<>();
            for (int i = 0; i < catsJson.length(); i++) {
                JSONObject cat = catsJson.optJSONObject(i);
                if (cat == null) continue;
                JSONArray foldersJson = cat.optJSONArray("folders");
                List<SlidingSelectionStage.FolderItem> stageFolders = new ArrayList<>();
                List<String> allCategoryKeys = new ArrayList<>();
                if (foldersJson != null) {
                    for (int j = 0; j < foldersJson.length(); j++) {
                        JSONObject f = foldersJson.optJSONObject(j);
                        if (f == null) continue;
                        JSONArray chs = f.optJSONArray("channels");
                        List<String> folderKeys = new ArrayList<>();
                        if (chs != null) {
                            for (int k = 0; k < chs.length(); k++) {
                                JSONObject ch = chs.optJSONObject(k);
                                if (ch == null) continue;
                                String key = ch.optString("key");
                                keyNames.put(key, ch.optString("name"));
                                folderKeys.add(key);
                                allCategoryKeys.add(key);
                                if (ch.optBoolean("visible", true)) visibleKeys.add(key);
                            }
                        }
                        stageFolders.add(new SlidingSelectionStage.FolderItem(f.optString("name"), folderKeys));
                    }
                }
                stageCategories.add(new SlidingSelectionStage.CategoryItem(
                        cat.optString("name"), stageFolders, allCategoryKeys));
            }
            Runnable exitToSettings = () -> ui.channelSettings(2);
            SlidingSelectionStage stage = new SlidingSelectionStage(ui, stageCategories, packTabs, activePackId,
                    new SlidingSelectionStage.Callbacks() {
                        @Override public Set<String> selectedIds() { return new HashSet<>(visibleKeys); }
                        @Override public String channelName(String key) { return keyNames.get(key); }
                        @Override public void toggleBatch(List<String> keys, boolean visible) {
                            if (keys.isEmpty()) return;
                            JSONObject snap = core.request("kind", "setPackChannelVisibility",
                                    "pack_id", activePackId, "keys", new JSONArray(keys), "visible", visible);
                            if (snap.has("channels")) ui.applySnapshot(snap);
                            if (visible) visibleKeys.addAll(keys); else visibleKeys.removeAll(keys);
                        }
                        @Override public void toggleSingle(String key, boolean visible) {
                            toggleBatch(Collections.singletonList(key), visible);
                        }
                        @Override public void openSelectedDirectory() { selectedDirectory(0, 0, 0); }
                        @Override public void exitStage() { exitToSettings.run(); }
                        @Override public void selectPack(String nextPackId) {
                            if (!nextPackId.equals(activePackId)) selectedChannelsForPack(nextPackId, 0);
                        }
                    });
            ui.mountStagePanel(stage, () -> {
                if (!stage.handleBack()) exitToSettings.run();
            }, stage::requestInitialFocus);
            return;
        }
        List<ChannelDirectory.Row> rows = ui.selectableChannels();
        Locale locale = ui.interfaceLocale();
        if (selectionIndex == null || selectionIndex.source() != rows || !selectionIndex.locale().equals(locale)) {
            selectionIndex = null;
            ui.waitingPage(R.string.wait_loading_content, 0, () -> ui.channelSettings(2));
            ui.prepareChannelSelection(() -> SelectionIndex.build(rows, locale), index -> {
                if (ui.selectableChannels() == rows && ui.interfaceLocale().equals(locale)) selectionIndex = index;
                selectedChannels(focus);
            });
            return;
        }
        List<SlidingSelectionStage.CategoryItem> stageCategories = new ArrayList<>(selectionIndex.categories().size());
        for (Category category : selectionIndex.categories()) {
            List<SlidingSelectionStage.FolderItem> stageFolders = new ArrayList<>();
            List<String> allCategoryIds = new ArrayList<>();
            for (Folder folder : orderedFolders(category.folders())) {
                List<String> ids = category.folders().get(folder);
                stageFolders.add(new SlidingSelectionStage.FolderItem(categoryTitle(folder.label()), ids));
                allCategoryIds.addAll(ids);
            }
            stageCategories.add(new SlidingSelectionStage.CategoryItem(
                    categoryTitle(category.name()), stageFolders, allCategoryIds));
        }
        Runnable exitToSettings = () -> ui.channelSettings(2);
        SlidingSelectionStage stage = new SlidingSelectionStage(ui, stageCategories, packTabs, activePackId,
                new SlidingSelectionStage.Callbacks() {
                    @Override public Set<String> selectedIds() { return selectedSet(); }
                    @Override public String channelName(String id) { return ui.channelName(id); }
                    @Override public void toggleBatch(List<String> ids, boolean enabled) {
                        if (!ids.isEmpty()) edit("kind", "favoriteBatch", "ids", new JSONArray(ids), "enabled", enabled);
                    }
                    @Override public void toggleSingle(String id, boolean enabled) {
                        edit("kind", "favorite", "id", id, "enabled", enabled);
                    }
                    @Override public void openSelectedDirectory() { selectedDirectory(0, 0, 0); }
                    @Override public void exitStage() { exitToSettings.run(); }
                    @Override public void selectPack(String nextPackId) {
                        if (!nextPackId.equals(activePackId)) selectedChannelsForPack(nextPackId, 0);
                    }
                });
        ui.mountStagePanel(stage, () -> {
            if (!stage.handleBack()) exitToSettings.run();
        }, stage::requestInitialFocus);
    }

    private static Comparator<String> categoryOrder(Locale locale) {
        return Comparator.<String, Boolean>comparing(String::isEmpty)
                .thenComparing(java.text.Collator.getInstance(locale))
                .thenComparing(Comparator.naturalOrder());
    }

    private String categoryTitle(String label) {
        return label.isEmpty() ? ui.getString(R.string.uncategorized) : label;
    }

    private List<Folder> orderedFolders(Map<Folder, List<String>> folders) {
        List<Folder> order = new ArrayList<>(folders.keySet());
        order.sort(Comparator.comparing(Folder::label, categoryOrder(ui.interfaceLocale()))
                .thenComparing(Folder::region).thenComparing(Folder::name));
        return order;
    }

    private List<String> allIds(Map<Folder, List<String>> folders) {
        List<String> ids = new ArrayList<>();
        for (Folder folder : orderedFolders(folders)) ids.addAll(folders.get(folder));
        return ids;
    }

    private Set<String> selectedSet() {
        Set<String> ids = new HashSet<>();
        JSONArray selected = selectedIds();
        for (int i = 0; i < selected.length(); i++) ids.add(selected.optString(i));
        return ids;
    }

    private LiveActivity.CatalogueMark mark(List<String> ids, Set<String> selected) {
        int count = 0;
        for (String id : ids) if (selected.contains(id)) count++;
        return mark(count, ids.size());
    }

    private LiveActivity.CatalogueMark mark(int count, int total) {
        if (count == 0) return LiveActivity.CatalogueMark.NONE;
        return count == total ? LiveActivity.CatalogueMark.ALL : LiveActivity.CatalogueMark.PARTIAL;
    }

    private void addBulkRow(List<String> ids, Set<String> selected, Runnable refresh) {
        if (ids.isEmpty()) return;
        LiveActivity.CatalogueMark status = mark(ids, selected);
        boolean all = status == LiveActivity.CatalogueMark.ALL;
        ui.addCatalogueChoice(ui.getString(all ? R.string.catalogue_deselect_all : R.string.catalogue_all), status, () -> {
            edit("kind", "favoriteBatch", "ids", new JSONArray(ids), "enabled", !all);
            refresh.run();
        });
    }

    private void categoryDirectory(String category, Map<Folder, List<String>> folders, int focus, int origin) {
        ui.page(categoryTitle(category), () -> selectedChannels(origin));
        ui.enableListLeftBack();
        Set<String> selected = selectedSet();
        addBulkRow(allIds(folders), selected, () -> categoryDirectory(category, folders, 0, origin));
        for (Folder folder : orderedFolders(folders)) {
            List<String> ids = folders.get(folder);
            int row = ui.itemCount();
            LiveActivity.CatalogueMark status = mark(ids, selected);
            boolean all = status == LiveActivity.CatalogueMark.ALL;
            ui.addCatalogueDirectory(categoryTitle(folder.label()), String.valueOf(ids.size()), status,
                    () -> {
                        if (!ids.isEmpty()) {
                            edit("kind", "favoriteBatch", "ids", new JSONArray(ids), "enabled", !all);
                            categoryDirectory(category, folders, row, origin);
                        }
                    },
                    () -> folderDirectory(category, folders, folder, 0, 0, row, origin));
        }
        ui.show(focus);
    }

    private void folderDirectory(String category, Map<Folder, List<String>> folders, Folder folder,
                                 int offset, int focus, int row, int origin) {
        List<String> ids = folders.get(folder);
        ui.page(categoryTitle(folder.label()), () -> categoryDirectory(category, folders, row, origin));
        ui.enableListLeftBack();
        Set<String> selected = selectedSet();
        addBulkRow(ids, selected, () -> folderDirectory(category, folders, folder, offset, 0, row, origin));
        showChoices(ids, selected, offset, focus, (page, target) -> folderDirectory(category, folders, folder, page, target, row, origin));
    }

    private void selectedDirectory(int offset, int focus, int origin) {
        List<String> ids = new ArrayList<>();
        JSONArray favourites = selectedIds();
        for (int i = 0; i < favourites.length(); i++) {
            String id = favourites.optString(i);
            if (ui.channelName(id) != null) ids.add(id);
        }
        int start = ids.isEmpty() ? 0 : Math.min(offset, ((ids.size() - 1) / 50) * 50);
        ui.page(ui.getString(R.string.selected_channels), () -> selectedChannels(origin));
        ui.add(ui.getString(R.string.edit_groups), () -> groups(null, 0, start, origin));
        showChoices(ids, new HashSet<>(ids), start, focus, (page, target) -> selectedDirectory(page, target, origin));
    }

    private void showChoices(List<String> ids, Set<String> selected, int start, int focus,
                             java.util.function.BiConsumer<Integer, Integer> reload) {
        if (start > 0) ui.add(ui.getString(R.string.previous), () -> reload.accept(start - 50, 0));
        for (int i = start; i < Math.min(ids.size(), start + 50); i++) {
            String id = ids.get(i);
            String label = ui.channelName(id);
            if (label == null) continue;
            boolean saved = selected.contains(id);
            int row = ui.itemCount();
            ui.addCatalogueChoice(label, saved, () -> {
                edit("kind", "favorite", "id", id, "enabled", !saved);
                reload.accept(start, row);
            });
        }
        if (start + 50 < ids.size()) ui.add(ui.getString(R.string.next), () -> reload.accept(start + 50, 0));
        ui.show(focus);
        if (ids.isEmpty()) ui.message(ui.getString(R.string.no_matching_channels));
    }

    private void edit(Object... args) {
        update(core.request(args).optJSONObject("personal"));
    }

    static boolean contains(JSONArray ids, String id) {
        for (int i = 0; ids != null && i < ids.length(); i++) if (id.equals(ids.optString(i))) return true;
        return false;
    }

    void controls(String id) {
        boolean saved = contains(directory.optJSONArray("favorites"), id);
        ui.add(saved ? ui.getString(R.string.remove_from_favourites) : ui.getString(R.string.add_to_favourites), () -> {
            int row = ui.focusedRow();
            edit("kind", "favorite", "id", id, "enabled", !saved);
            ui.channelInfoMenu(row);
        });
        ui.add(ui.getString(R.string.edit_groups), () -> groups(id, 0, ui.focusedRow()));
    }

    void groups(String id, int focus) {
        groups(id, focus, 0);
    }

    private void groups(String id, int focus, int offset, int origin) {
        returnFromGroups = () -> selectedDirectory(offset, 0, origin);
        groups(id, focus, 0);
    }

    private void groups(String id, int focus, int returnRow) {
        boolean manage = id == null;
        ui.page(ui.getString(R.string.edit_groups), () -> {
            if (manage) returnFromGroups.run(); else ui.channelInfoMenu(returnRow);
        });
        if (manage) ui.add(ui.getString(R.string.favourites), () -> entries(null, directory.optJSONArray("favorites"), 0));
        JSONArray groups = directory.optJSONArray("groups");
        for (int i = 0; i < groups.length(); i++) {
            JSONObject item = groups.optJSONObject(i);
            String name = item.optString("name");
            JSONArray members = item.optJSONArray("channels");
            int position = manage ? i + 1 : i;
            boolean member = !manage && contains(members, id);
            ui.add(name + (manage ? "  ·  " + members.length() : member ? "  ·  " + ui.getString(R.string.added) : ""), () -> {
                if (manage) entries(name, members, position);
                else {
                    edit("kind", "setMember", "name", name, "id", id, "enabled", !member);
                    groups(id, position, returnRow);
                }
            });
        }
        ui.add(ui.getString(R.string.new_group), () -> rename(null,
                () -> groups(id, groups.length() + (manage ? 1 : 0), returnRow)));
        ui.show(focus);
    }

    private void entries(String name, JSONArray members, int position) {
        entries(name, members, position, 0);
    }

    private void entries(String name, JSONArray members, int position, int focus) {
        ui.page(name == null ? ui.getString(R.string.favourites) : name, () -> groups(null, position));
        for (int i = 0; i < members.length(); i++) {
            String id = members.optString(i);
            String label = ui.channelName(id);
            int row = ui.itemCount();
            if (label != null) ui.add(label, name == null ? () -> manageFavourite(id, label, row) : () -> ui.select(id));
        }
        if (name != null) {
            ui.add(ui.getString(R.string.rename), () -> rename(name, () -> groups(null, position)));
            ui.add(ui.getString(R.string.delete_group), () -> new MenuDialogs(ui).confirm(
                    ui.getString(R.string.delete_group) + " · " + name,
                    ui.getString(R.string.channels_and_favourites_will_be_kept),
                    ui.getString(R.string.delete), () -> {
                        try {
                            edit("kind", "removeGroup", "name", name);
                            groups(null, position);
                        } catch (IllegalStateException e) { ui.message(ui.getString(R.string.couldn_t_delete)); }
                    }));
        } else if (members.length() == 0) ui.add(ui.getString(R.string.choose_channel), ui::channels);
        ui.show(focus);
    }

    private void manageFavourite(String id, String name, int row) {
        Runnable returnToFavourites = () -> entries(null, selectedIds(), 0, row);
        ui.page(name, returnToFavourites);
        ui.add(ui.getString(R.string.personal_watch), () -> ui.select(id));
        JSONArray ids = selectedIds();
        if (!id.equals(ids.optString(0))) ui.add(ui.getString(R.string.move_up), () -> {
            edit("kind", "moveFavorite", "id", id, "up", true);
            entries(null, selectedIds(), 0, Math.max(0, row - 1));
        });
        if (!id.equals(ids.optString(ids.length() - 1))) ui.add(ui.getString(R.string.move_down), () -> {
            edit("kind", "moveFavorite", "id", id, "up", false);
            entries(null, selectedIds(), 0, row + 1);
        });
        ui.show(0);
    }

    private void rename(String old, Runnable completed) {
        EditText field = new EditText(ui);
        field.setSingleLine();
        String hint = ui.getString(R.string.group_name);
        field.setHint(hint);
        field.setText(old);
        field.setSelectAllOnFocus(true);
        field.selectAll();
        MenuDialogs.styleInput(ui, field);
        String title = old == null ? ui.getString(R.string.new_group) : ui.getString(R.string.rename);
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
                .setView(content).setNegativeButton(ui.getString(R.string.cancel), null).setPositiveButton(ui.getString(R.string.save), null).show();
        holder[0] = dialog;
        PhoneInputRelay.widenForQr(ui, dialog, relay);
        if (relay != null) relay.bindDismiss(dialog);
        MenuDialogs.connectButtons(dialog, field);
        field.requestFocus();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String name = field.getText().toString().trim();
            try {
                if (old == null) edit("kind", "createGroup", "name", name);
                else edit("kind", "renameGroup", "from", old, "to", name);
                dialog.dismiss();
                completed.run();
            } catch (IllegalStateException e) { field.setError(ui.getString(R.string.enter_a_unique_name)); }
        });
    }
}
