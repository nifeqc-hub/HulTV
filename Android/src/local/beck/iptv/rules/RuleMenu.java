package local.beck.iptv;

import org.json.*;
import java.util.function.BooleanSupplier;
import static local.beck.iptv.Core.fields;

final class RuleMenu {
    private final LiveActivity ui;
    private final Core core;
    private final SourceVault vault;
    private final MenuDialogs dialogs;
    private final boolean programme;
    private final Runnable parent;
    private volatile DownloadSession programmeRefreshes = new DownloadSession();

    RuleMenu(LiveActivity ui, Core core, SourceVault vault, boolean programme, Runnable parent) {
        this.ui = ui;
        this.core = core;
        this.vault = vault;
        this.programme = programme;
        this.parent = parent;
        dialogs = new MenuDialogs(ui);
    }

    private JSONObject feedList() {
        return core.request("kind","ruleFeed","operation","list","now",Guides.now());
    }

    private JSONArray feeds() { return feedList().optJSONArray("rule_feeds"); }

    private int nextInterval(int hours) {
        JSONArray intervals = feedList().optJSONArray("rule_intervals");
        for (int i = 0; i < intervals.length(); i++)
            if (intervals.optInt(i) == hours) return intervals.optInt((i + 1) % intervals.length());
        return hours;
    }

    private JSONObject feed(JSONArray feeds, String id) {
        for (int i = 0; i < feeds.length(); i++) {
            JSONObject item = feeds.optJSONObject(i);
            if (item.optBoolean("programme") == programme && item.optString("id").equals(id)) return item;
        }
        return null;
    }

    private String interval(int hours) {
        if (hours == 0) return ui.getString(R.string.manual_only);
        if (android.os.Build.VERSION.SDK_INT >= 24) {
            android.icu.text.MeasureFormat fmt = android.icu.text.MeasureFormat.getInstance(
                    ui.interfaceLocale(), android.icu.text.MeasureFormat.FormatWidth.SHORT);
            if (hours == 168) return fmt.format(new android.icu.util.Measure(7, android.icu.util.MeasureUnit.DAY));
            return fmt.format(new android.icu.util.Measure(hours, android.icu.util.MeasureUnit.HOUR));
        }
        return hours == 168 ? "7d" : hours + "h";
    }

    private void apply(JSONObject result) {
        if (result.has("channels")) ui.applySnapshot(result);
    }

    void open(int focus) {
        JSONObject flags = programme ? ui.programmeRulesSettings() : null;
        boolean featureEnabled = !programme || flags.optBoolean("enabled");
        String title = ui.getString(programme ? R.string.programme_rules : R.string.channel_rules);
        java.util.ArrayList<SourceCardPanel.PillAction> headerActions = new java.util.ArrayList<>();
        if (programme) {
            int status = switch (flags.optString("state")) {
                case "missing" -> R.string.no_programme_rules;
                case "error" -> R.string.programme_rules_error;
                default -> featureEnabled ? R.string.enabled : R.string.disabled;
            };
            headerActions.add(new SourceCardPanel.PillAction(
                    "feature",
                    ui.getString(R.string.programme_rules_feature) + ": " + ui.getString(status),
                    featureEnabled,
                    () -> {
                        ui.programmeRulesSettings("enabled", !featureEnabled);
                        open(0);
                    }
            ));
        }
        if (featureEnabled) {
            if (!programme) {
                headerActions.add(new SourceCardPanel.PillAction(
                        "exportNames",
                        ui.getString(R.string.rules_export_channel_names),
                        false,
                        () -> LanSubscriptionDialog.showChannelNamesExport(ui, core)
                ));
            }
            headerActions.add(new SourceCardPanel.PillAction(
                    "import",
                    ui.getString(R.string.rules_add_pack),
                    false,
                    () -> LanSubscriptionDialog.showRuleImport(
                            ui,
                            ui.getString(programme ? R.string.import_programme_rules : R.string.rule_file_url),
                            address -> ui.guideJob(() -> preview(LiveSources.rules(address)),
                                    data -> confirm(data, address, 0), () -> open(0)),
                            text -> confirm(preview(text), null, 0)
                    )
            ));
        }

        java.util.ArrayList<SourceCardPanel.CardItem> items = new java.util.ArrayList<>();
        final int[] enabledCount = {0};
        final SourceCardPanel[] panelRef = new SourceCardPanel[1];
        Runnable syncBadge = () -> {
            if (panelRef[0] == null) return;
            String text = !featureEnabled ? ui.getString(R.string.disabled)
                    : enabledCount[0] > 0 ? ui.getString(R.string.rules_enabled_count, enabledCount[0]) : ui.getString(R.string.rules_all_disabled);
            panelRef[0].updateBadge(text, featureEnabled && enabledCount[0] > 0);
        };
        if (featureEnabled) {
            JSONArray packs = programme ? core.request("kind", "programmePacks").optJSONArray("programme_packs")
                    : ui.channelPacks();
            JSONArray feeds = feeds();
            for (int i = 0; i < packs.length(); i++) {
                JSONObject item = packs.optJSONObject(i);
                JSONObject sub = feed(feeds, item.optString("id"));
                int index = i;
                int pos = items.size();
                final boolean[] enabled = {item.optBoolean("enabled")};
                if (enabled[0]) enabledCount[0]++;
                String id = item.optString("id");
                String cardId = "pack:" + id;
                String subSuffix = sub == null ? "" : " · " + interval(sub.optInt("hours"));
                String statusText = ui.getString(enabled[0] ? R.string.enabled : R.string.disabled) + subSuffix;
                java.util.ArrayList<SourceCardPanel.CardAction> actions = new java.util.ArrayList<>();
                actions.add(new SourceCardPanel.CardAction(ui.getString(R.string.action_manage), SourceCardPanel.CardAction.TONE_EDIT,
                        () -> pack(item, index, pos, packs.length(), sub)));
                items.add(new SourceCardPanel.CardItem(
                        cardId,
                        item.optString("name"),
                        statusText,
                        enabled[0],
                        () -> {
                            boolean next = !enabled[0];
                            apply(core.request("kind", programme ? "enableProgrammePack" : "setRulesEnabled", "id", id, "enabled", next));
                            enabled[0] = next;
                            enabledCount[0] += next ? 1 : -1;
                            if (panelRef[0] != null) {
                                panelRef[0].updateCard(cardId,
                                        ui.getString(next ? R.string.enabled : R.string.disabled) + subSuffix, next);
                            }
                            syncBadge.run();
                        },
                        actions
                ));
            }
            if (programme) {
                final boolean[] ordinary = {flags.optBoolean("ordinary_enabled")};
                if (ordinary[0]) enabledCount[0]++;
                String cardId = "builtin:ordinary";
                items.add(new SourceCardPanel.CardItem(
                        cardId,
                        ui.getString(R.string.ordinary_programme_rules),
                        ui.getString(ordinary[0] ? R.string.enabled : R.string.disabled),
                        ordinary[0],
                        () -> {
                            boolean next = !ordinary[0];
                            ui.programmeRulesSettings("ordinary_enabled", next);
                            ordinary[0] = next;
                            enabledCount[0] += next ? 1 : -1;
                            if (panelRef[0] != null) {
                                panelRef[0].updateCard(cardId,
                                        ui.getString(next ? R.string.enabled : R.string.disabled), next);
                            }
                            syncBadge.run();
                        },
                        null
                ));
            } else {
                JSONObject usage = core.request("kind", "ruleUsage", "programme", false, "wall", 0)
                        .optJSONObject("rule_usage");
                String builtInTitle = ui.getString(R.string.built_in_rules);
                for (String id : new String[]{"", "builtin.channels.2"}) {
                    JSONObject report = usage == null ? null : usage.optJSONObject(id);
                    JSONObject safeReport = report == null ? new JSONObject() : report;
                    int count = safeReport.optInt("channels");
                    JSONArray groups = safeReport.optJSONArray("groups");
                    final boolean[] enabled = {ui.builtinChannelRuleEnabled(id)};
                    if (enabled[0]) enabledCount[0]++;
                    int pos = items.size();
                    String cardId = "builtin:" + id;
                    String name = id.isEmpty() ? ui.getString(R.string.ordinary_programme_rules) : builtInTitle + " 2";
                    String countSuffix = " · " + ui.quantity(R.plurals.channel_count_unit, count);
                    String statusText = ui.getString(enabled[0] ? R.string.enabled : R.string.disabled) + countSuffix;
                    java.util.ArrayList<SourceCardPanel.CardAction> actions = new java.util.ArrayList<>();
                    actions.add(new SourceCardPanel.CardAction(ui.getString(R.string.action_view), SourceCardPanel.CardAction.TONE_EDIT,
                            () -> builtInGroups(id, name, groups, pos, 0)));
                    items.add(new SourceCardPanel.CardItem(
                            cardId,
                            name,
                            statusText,
                            enabled[0],
                            () -> {
                                boolean next = !enabled[0];
                                apply(core.request("kind", "setRulesEnabled", "id", id, "enabled", next));
                                enabled[0] = next;
                                enabledCount[0] += next ? 1 : -1;
                                if (panelRef[0] != null) {
                                    panelRef[0].updateCard(cardId,
                                            ui.getString(next ? R.string.enabled : R.string.disabled) + countSuffix, next);
                                }
                                syncBadge.run();
                            },
                            actions
                    ));
                }
            }
        }

        String badgeText = !featureEnabled ? ui.getString(R.string.disabled)
                : enabledCount[0] > 0 ? ui.getString(R.string.rules_enabled_count, enabledCount[0]) : ui.getString(R.string.rules_all_disabled);
        String focusId = (focus >= 0 && focus < items.size())
                ? items.get(focus).id
                : (headerActions.isEmpty() ? null : headerActions.get(0).id);
        SourceCardPanel cardPanel = new SourceCardPanel(
                ui,
                title,
                badgeText,
                featureEnabled && enabledCount[0] > 0,
                headerActions,
                null,
                null,
                null,
                items,
                ui.getString(featureEnabled ? R.string.rules_empty_enabled : R.string.rules_empty_disabled),
                focusId
        );
        panelRef[0] = cardPanel;
        ui.mountCardPanel(cardPanel, parent);
    }

    private void builtIn(JSONObject report, String id, String title, int position) {
        int count = report.optInt("channels");
        JSONArray groups = report.optJSONArray("groups");
        boolean enabled = ui.builtinChannelRuleEnabled(id);
        String label = title + (id.isEmpty() ? "" : "\n" + ui.getString(R.string.specialty_channels));
        ui.addCatalogueDirectory(label, ui.quantity(R.plurals.channel_count_unit, count),
                enabled ? LiveActivity.CatalogueMark.ALL : LiveActivity.CatalogueMark.NONE,
                () -> {
                    apply(core.request("kind", "setRulesEnabled", "id", id, "enabled", !enabled));
                    open(position);
                },
                () -> builtInGroups(id, title, groups, position, 0));
    }

    private void builtInGroups(String id, String title, JSONArray groups, int position, int focus) {
        Runnable back = () -> open(position);
        ui.page(title, back);
        ui.enableListLeftBack();
        boolean enabled = ui.builtinChannelRuleEnabled(id);
        ui.add(ui.getString(enabled ? R.string.disable : R.string.enable), () -> {
            apply(core.request("kind", "setRulesEnabled", "id", id, "enabled", !enabled));
            open(position);
        });
        JSONArray visibleGroups = groups == null ? new JSONArray() : groups;
        if (visibleGroups.length() == 0) ui.message(ui.getString(R.string.no_matching_channels));
        for (int i = 0; i < visibleGroups.length(); i++) {
            int row = i + 1;
            JSONObject group = visibleGroups.optJSONObject(i);
            String name = group.optString("name");
            Runnable parent = () -> builtInGroups(id, title, groups, position, row);
            Runnable openMembers = () -> {
                JSONArray members = core.request("kind", "ruleMembers", "programme", false, "wall", 0,
                        "id", id, "group", name).optJSONArray("rule_members");
                ui.page(name, parent);
                ui.enableListLeftBack();
                if (members.length() == 0) ui.add(ui.getString(R.string.no_matching_channels), parent);
                for (int j = 0; j < members.length(); j++)
                    ui.add(members.optJSONObject(j).optString("channel"), parent);
                ui.show(0);
            };
            ui.addCatalogueDirectory(name, ui.quantity(R.plurals.channel_count_unit, group.optInt("channels")),
                    null, openMembers, openMembers);
        }
        ui.show(focus);
    }

    private JSONObject preview(String text) {
        return core.request("kind", programme ? "previewProgrammePack" : "previewRules", "text", text)
                .optJSONObject(programme ? "programme_preview" : "preview");
    }

    private void confirm(JSONObject data, String address, int index) {
        String detail = ui.quantity(R.plurals.rules, data.optInt(programme ? "count" : "rules"));
        detail += programme ? " · " + data.optString("content_version") : "\n" + ui.getString(R.string.channels)
                + " " + data.optInt("before") + " → " + data.optInt("after") + " · " + ui.getString(R.string.matched_channels)
                + " " + data.optInt("mapped");
        long token = data.optLong("token");
        Runnable cancel = () -> {
            core.request("kind", "releaseContext", programme ? "programme" : "channel", token);
            open(index);
        };
        ui.page(data.optString("name"), cancel);
        ui.add(ui.getString(R.string.cancel), cancel);
        ui.add(ui.getString(data.optBoolean("replacing") ? R.string.replace : R.string.install) + " · " + detail,
                () -> install(token, null, 0, index));
        if (address != null) ui.add(ui.getString(R.string.rule_subscription), () -> {
            ui.page(ui.getString(R.string.rule_subscription), () -> confirm(data, address, index));
            JSONArray intervals = feedList().optJSONArray("rule_intervals");
            for (int i = 0; i < intervals.length(); i++) {
                int hours = intervals.optInt(i);
                ui.add(interval(hours), () -> install(token, address, hours, index));
            }
            ui.show(2);
        });
        ui.show(0);
    }

    private void install(long token, String address, int hours, int index) {
        ui.guideJob(() -> {
            JSONArray old = feeds();
            String ref = address == null ? null : vault.insert(fields("url", address));
            try {
                JSONObject result = ref == null ? core.request("kind", programme ? "installProgrammePack" : "installRules", "token", token)
                        : core.request("kind","ruleFeed","operation","subscribe","token",token,"now",Guides.now(),"credential",ref,"hours",hours);
                JSONArray current = feeds();
                for (int i = 0; i < old.length(); i++) {
                    JSONObject previous = old.optJSONObject(i);
                    if (previous.optBoolean("programme") != programme) continue;
                    JSONObject next = feed(current, previous.optString("id"));
                    String key = previous.optString("credential");
                    if (next == null || !key.equals(next.optString("credential"))) vault.remove(key);
                }
                return result;
            } catch (Exception failure) {
                if (ref != null && !feeds().toString().contains(ref)) vault.remove(ref);
                throw failure;
            }
        }, result -> { apply(result); open(0); }, () -> open(index));
    }

    private void pack(JSONObject item, int index, int pos, int count, JSONObject sub) {
        String id = item.optString("id"), name = item.optString("name");
        boolean enabled = item.optBoolean("enabled");
        ui.page(name + " · " + ui.quantity(R.plurals.rules, item.optInt("count")), () -> open(pos));
        ui.enableListLeftBack();
        ui.add(ui.getString(enabled ? R.string.disable : R.string.enable), () -> {
            apply(core.request("kind", programme ? "enableProgrammePack" : "setRulesEnabled", "id", id, "enabled", !enabled));
            open(pos);
        });
        if (index > 0) ui.add(ui.getString(R.string.move_up), () -> move(id, true, pos - 1));
        if (index + 1 < count) ui.add(ui.getString(R.string.move_down), () -> move(id, false, pos + 1));
        if (sub != null) {
            int hours = sub.optInt("hours");
            String date = java.text.DateFormat.getDateTimeInstance(3,3,ui.interfaceLocale()).format(new java.util.Date(sub.optLong("checked") * 1000));
            ui.add(ui.getString(R.string.refresh_now) + "\n" + date, () -> ui.guideJob(() -> refresh(sub, null),
                    result -> { apply(result); open(pos); ui.message(ui.getString(result.optBoolean("unchanged") ? R.string.up_to_date : R.string.refreshed)); },
                    () -> open(pos)));
            ui.add(ui.getString(R.string.rule_subscription) + " · " + interval(hours),
                    () -> change(sub, nextInterval(hours), pos));
            ui.add(ui.getString(R.string.unsubscribe), () -> dialogs.confirm(name, ui.getString(R.string.unsubscribe), () -> change(sub,null,pos)));
        }
        ui.show(0);
    }

    private void change(JSONObject sub, Integer hours, int pos) {
        String key = sub.optString("credential");
        core.request("kind","ruleFeed","operation","change","credential",key,"hours",hours,"now",Guides.now());
        if (hours == null) vault.remove(key);
        open(pos);
    }

    private void move(String id, boolean up, int pos) {
        apply(core.request("kind", programme ? "moveProgrammePack" : "moveRules", "id", id, "up", up));
        open(pos);
    }

    private JSONObject refresh(JSONObject sub, BooleanSupplier allowed) throws Exception {
        if (!programme) return downloadRuleFeed(sub, allowed, allowed != null);
        DownloadSession session = programmeRefreshes;
        if (!ui.programmeRulesEnabled()) throw new InterruptedException();
        BooleanSupplier permitted = () -> ui.programmeRulesEnabled() && (allowed == null || allowed.getAsBoolean());
        return session.call(() -> downloadRuleFeed(sub, permitted, allowed != null));
    }

    void cancelProgrammeRefreshes() {
        programmeRefreshes.cancel();
        programmeRefreshes = new DownloadSession();
    }

    private JSONObject downloadRuleFeed(JSONObject sub, BooleanSupplier allowed, boolean automatic) throws Exception {
        if (allowed != null && !allowed.getAsBoolean()) throw new InterruptedException();
        String key = sub.getString("credential");
        JSONObject headers = new JSONObject();
        String body = LiveSources.fetch(vault.read(key).getString("url"), sub, headers);
        if (allowed != null && !allowed.getAsBoolean()) throw new InterruptedException();
        return core.request("kind","ruleFeed","operation","update","summary",automatic,"credential",key,"revision",sub.getLong("revision"),
                "now",Guides.now(),"text",body,"etag",headers.opt("etag"),"modified",headers.opt("modified"));
    }

    boolean refreshDue(BooleanSupplier allowed) {
        boolean changed = false;
        JSONArray items = feeds();
        for (int i = 0; i < items.length() && allowed.getAsBoolean(); i++) {
            JSONObject sub = items.optJSONObject(i);
            if (sub.optBoolean("programme") != programme || !sub.optBoolean("due")) continue;
            try { changed |= refresh(sub,allowed).optBoolean("catalog_changed"); }
            catch (Exception ignored) { /* Last good package stays installed. */ }
        }
        return changed;
    }
}
