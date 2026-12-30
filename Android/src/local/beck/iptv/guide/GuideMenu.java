package local.beck.iptv;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONObject;
import static local.beck.iptv.Core.fields;

final class GuideMenu {
    private final LiveActivity ui;
    private final Guides guides;
    private final Core core;
    private final MenuDialogs dialogs;

    GuideMenu(LiveActivity ui, Core core, Guides guides) {
        this.ui = ui;
        this.core = core;
        this.guides = guides;
        dialogs = new MenuDialogs(ui);
    }

    void open() { open(false, null); }

    private void open(boolean attached, String focusId) {
        JSONObject report = guides.sourceList();
        JSONArray feeds = report.optJSONArray("feeds");
        JSONArray subscriptions = ui.guideSubscriptions();
        Map<String, List<Integer>> groups = new LinkedHashMap<>();
        Map<String, JSONArray> links = new LinkedHashMap<>();
        Set<String> shared = new HashSet<>();
        for (int index = 0; index < subscriptions.length(); index++) {
            JSONObject source = subscriptions.optJSONObject(index);
            String subscriptionID = source.optString("instance");
            groups.put(subscriptionID, new ArrayList<>());
            links.put(subscriptionID, ui.subscriptionGuideAddresses(source));
        }
        List<Integer> independent = new ArrayList<>();
        for (int index = 0; index < feeds.length(); index++) {
            JSONObject feed = feeds.optJSONObject(index);
            int id = feed.optInt("id");
            String subscriptionID = guides.storedSubscriptionID(id);
            String address = guides.address(id);
            if (subscriptionID == null && !address.isEmpty()) {
                for (int sourceIndex = 0; sourceIndex < subscriptions.length(); sourceIndex++) {
                    JSONObject source = subscriptions.optJSONObject(sourceIndex);
                    String candidate = source.optString("instance");
                    if (source.optString("namespace").equals(feed.optString("namespace"))
                            && contains(links.get(candidate), address)) {
                        subscriptionID = candidate;
                        break;
                    }
                }
            }
            if (!address.isEmpty()) shared.add(address);
            if (subscriptionID != null && groups.containsKey(subscriptionID)) {
                groups.get(subscriptionID).add(index);
            } else {
                independent.add(index);
            }
        }

        List<Integer> enabledFeeds = new ArrayList<>();
        for (int i = 0; i < feeds.length(); i++) {
            JSONObject feed = feeds.optJSONObject(i);
            if (feed.optBoolean("enabled")) enabledFeeds.add(feed.optInt("id"));
        }
        List<SourceCardPanel.PillAction> headerActions = new ArrayList<>();
        if (!enabledFeeds.isEmpty()) {
            headerActions.add(new SourceCardPanel.PillAction(
                    ui.getString(R.string.refresh_all), false,
                    () -> ui.refreshGuideBatch(enabledFeeds, () -> open(attached, focusId))));
        }

        int attachedCount = 0;
        for (List<Integer> g : groups.values()) attachedCount += Math.max(1, g.size());
        List<SourceCardPanel.PillAction> tabs = new ArrayList<>();
        tabs.add(new SourceCardPanel.PillAction(ui.getString(R.string.guide_tab_independent, independent.size()), !attached,
                () -> open(false, "tab:0")));
        tabs.add(new SourceCardPanel.PillAction(ui.getString(R.string.guide_tab_attached, attachedCount), attached,
                () -> open(true, "tab:1")));

        List<SourceCardPanel.CardItem> items = new ArrayList<>();
        if (attached) {
            for (int i = 0; i < subscriptions.length(); i++) {
                JSONObject source = subscriptions.optJSONObject(i);
                String subscriptionID = source.optString("instance");
                List<Integer> group = groups.get(subscriptionID);
                JSONArray addresses = links.get(subscriptionID);
                boolean usesShared = false;
                for (int j = 0; j < addresses.length(); j++) usesShared |= shared.contains(addresses.optString(j));
                if (group.isEmpty()) {
                    String status;
                    if (LiveSources.pending(source)) status = ui.getString(R.string.details_needed);
                    else if (usesShared) status = ui.getString(R.string.guide_shared);
                    else if (addresses.length() == 0 && "m3u".equals(source.optString("kind"))
                            && ui.subscriptionGuideHintsKnown(source)) {
                        status = ui.getString(R.string.guide_not_in_subscription);
                    } else status = ui.getString(R.string.guide_unavailable);
                    String cardId = "sub:" + source.optInt("slot");
                    List<SourceCardPanel.CardAction> cardActions = new ArrayList<>();
                    if ("m3u".equals(source.optString("kind")) && !LiveSources.pending(source)
                            && source.optBoolean("enabled", true)) {
                        cardActions.add(new SourceCardPanel.CardAction(ui.getString(R.string.refresh),
                                SourceCardPanel.CardAction.TONE_REFRESH,
                                () -> ui.recheckSubscriptionGuide(source, () -> open(true, cardId))));
                    }
                    items.add(new SourceCardPanel.CardItem(
                            cardId, source.optString("name"), status, false,
                            () -> {
                                if ("m3u".equals(source.optString("kind")) && !LiveSources.pending(source)
                                        && source.optBoolean("enabled", true)) {
                                    ui.recheckSubscriptionGuide(source, () -> open(true, cardId));
                                }
                            }, cardActions));
                } else {
                    for (int position : group) {
                        items.add(buildFeedCard(report, feeds, position, subscriptionID, true));
                    }
                }
            }
        } else {
            for (int position : independent) {
                items.add(buildFeedCard(report, feeds, position, "", false));
            }
        }

        JSONObject coverage = report.optJSONObject("coverage_snapshot");
        String resolvedFocus = focusId != null ? focusId
                : (!items.isEmpty() ? items.get(0).id : (attached ? "tab:1" : "add"));
        SourceCardPanel cardPanel = new SourceCardPanel(
                ui,
                ui.getString(R.string.programme_sources),
                coverage == null ? null : coverageLabel(coverage),
                coverage != null && coverage.optInt("live") > 0,
                headerActions,
                tabs,
                attached ? null : ui.getString(R.string.add_guide),
                attached ? null : () -> editor(report, "", null, () -> open(false, null)),
                items,
                attached ? ui.getString(R.string.no_guide_subscriptions) : null,
                resolvedFocus
        );
        ui.mountCardPanel(cardPanel, () -> ui.programmeSettings(0));
    }

    private SourceCardPanel.CardItem buildFeedCard(JSONObject report, JSONArray feeds, int position,
                                                   String subscriptionID, boolean attached) {
        JSONObject feed = feeds.optJSONObject(position);
        int id = feed.optInt("id");
        boolean enabled = feed.optBoolean("enabled");
        int airings = feed.optInt("airings");
        boolean local = Guides.LOCAL.equals(guides.access(id).optString("credential_ref"));
        String name = feed.optString("name");
        String cardId = "feed:" + id;
        Runnable back = () -> open(attached, cardId);
        List<SourceCardPanel.CardAction> cardActions = new ArrayList<>();
        if (!local) {
            cardActions.add(new SourceCardPanel.CardAction(ui.getString(R.string.refresh),
                    SourceCardPanel.CardAction.TONE_REFRESH,
                    () -> ui.importGuide(allowed ->
                            guides.refresh(id, false, allowed)
                                    ? ui.getString(R.string.refreshed) : ui.getString(R.string.up_to_date), back)));
        }
        cardActions.add(new SourceCardPanel.CardAction(ui.getString(R.string.action_edit),
                SourceCardPanel.CardAction.TONE_EDIT,
                () -> editor(report, subscriptionID, feed, back)));
        if (subscriptionID.isEmpty()) {
            cardActions.add(new SourceCardPanel.CardAction(ui.getString(R.string.delete),
                    SourceCardPanel.CardAction.TONE_DELETE,
                    () -> confirmDelete(report, id, name, () -> open(attached, null))));
        }
        return new SourceCardPanel.CardItem(
                cardId,
                name,
                suffix(feed),
                enabled && airings > 0,
                () -> detail(report, position, subscriptionID, back, 0),
                cardActions
        );
    }

    private static boolean sameVersions(JSONObject report, JSONObject coverage) {
        return coverage != null && report.optLong("version") == coverage.optLong("version")
                && report.optLong("catalog") == coverage.optLong("catalog");
    }

    private String coverageLabel(JSONObject coverage) {
        return ui.getString(R.string.guide_coverage_count, coverage.optInt("live"), coverage.optInt("total"));
    }

    private void confirmDelete(JSONObject report, int id, String name, Runnable back) {
        ui.readProgramme(fields("kind", "guideReport", "now", Guides.now()), reply -> {
            JSONObject coverage = reply.optJSONObject("guide_report");
            if (!sameVersions(report, coverage)) {
                ui.message(ui.getString(R.string.content_updated_select_again));
                return;
            }
            int affected = coverage.optJSONObject("affected").optInt(String.valueOf(id));
            dialogs.confirm(ui.getString(R.string.delete_guide) + " · " + name + " · "
                            + ui.quantity(R.plurals.channel_count_unit, affected), ui.getString(R.string.delete),
                    () -> change(coverage, id, back, fields("operation", "delete")));
        });
    }

    private static boolean contains(JSONArray values, String address) {
        for (int i = 0; i < values.length(); i++) if (address.equals(values.optString(i))) return true;
        return false;
    }

    private String suffix(JSONObject feed) {
        return !feed.optBoolean("enabled") ? ui.getString(R.string.disabled)
                : ui.quantity(R.plurals.airings, feed.optInt("airings"));
    }

    private void editor(JSONObject report, String subscriptionID, JSONObject feed, Runnable back) {
        int id = feed == null ? report.optInt("next") : feed.optInt("id");
        String title = feed == null ? ui.getString(R.string.add_guide) : ui.getString(R.string.replace_subscription);
        String presetName = feed == null ? "XMLTV " + id : feed.optString("name");
        String presetScope = feed == null ? "" : feed.optString("namespace");
        String presetUrl = feed == null ? "" : guides.address(id);
        LanSubscriptionDialog.showXmltv(ui, title, presetName, presetScope, presetUrl, (name, scope, url) ->
            ui.importGuide(allowed -> {
                guides.save(report, id, name, scope, url, false, subscriptionID, allowed);
                return ui.getString(R.string.subscription_saved);
            }, back));
    }

    private void detail(JSONObject report, int pos, String subscriptionID, Runnable back, int focus) {
        JSONArray list = report.optJSONArray("feeds");
        JSONObject feed = list.optJSONObject(pos);
        int id = feed.optInt("id");
        boolean enabled = feed.optBoolean("enabled");
        boolean auto = feed.optBoolean("automatic");
        boolean local = Guides.LOCAL.equals(guides.access(id).optString("credential_ref"));
        String name = feed.optString("name");
        ui.page(name, back);
        if (!local) {
            ui.add(ui.getString(R.string.refresh_now), () -> ui.importGuide(allowed ->
                    guides.refresh(id, false, allowed) ? ui.getString(R.string.refreshed) : ui.getString(R.string.up_to_date), back));
            ui.add(auto ? ui.getString(R.string.disable_auto_update) : ui.getString(R.string.enable_auto_update), () -> {
                core.request("kind", "automaticGuide", "id", id, "enabled", !auto);
                detail(guides.sourceList(), pos, subscriptionID, back, 1);
            });
        }
        ui.add(enabled ? ui.getString(R.string.disable) : ui.getString(R.string.enable), () -> change(report, id, back, fields("operation", "enable", "enabled", !enabled)));
        ui.add(ui.getString(R.string.rename), () -> dialogs.input(ui.getString(R.string.guide_name), name, value ->
                change(report, id, back, fields("operation", "rename", "name", value))));
        int minutes = feed.optInt("offset_minutes");
        ui.add(ui.getString(R.string.guide_time_correction) + "  ·  " + offsetLabel(minutes),
                () -> clockEditor(report, feed, minutes, 0, () -> detail(report, pos, subscriptionID, back, local ? 2 : 4), back));
        ui.add(ui.getString(R.string.replace_subscription), () -> editor(report, subscriptionID, feed, back));
        if (pos > 0) ui.add(ui.getString(R.string.move_up), () -> change(report, id, back, fields("operation", "move", "up", true)));
        if (pos + 1 < list.length()) ui.add(ui.getString(R.string.move_down), () -> change(report, id, back, fields("operation", "move", "up", false)));
        if (subscriptionID.isEmpty()) ui.add(ui.getString(R.string.delete_guide), () -> confirmDelete(report, id, name, back));
        ui.show(focus);
    }

    private static String offsetLabel(int minutes) {
        return String.format(java.util.Locale.ROOT, "%s%02d:%02d", minutes < 0 ? "−" : "+",
                Math.abs(minutes) / 60, Math.abs(minutes) % 60);
    }

    private void clockEditor(JSONObject report, JSONObject feed, int minutes, int focus, Runnable cancel, Runnable back) {
        ui.page(ui.getString(R.string.guide_time_correction) + "  ·  " + offsetLabel(minutes), cancel);
        int[] steps = {-60, -15, 15, 60};
        for (int i = 0; i < steps.length; i++) {
            int row = i;
            int next = minutes + steps[i];
            ui.add(offsetLabel(steps[i]), () -> {
                if (Math.abs(next) <= 1440) clockEditor(report, feed, next, row, cancel, back);
            });
        }
        ui.add(ui.getString(R.string.reset), () -> clockEditor(report, feed, 0, 4, cancel, back));
        ui.add(ui.getString(R.string.save), () -> ui.guideJob(() -> {
            guides.manage(report, feed.optInt("id"), fields("operation", "timeOffset", "minutes", minutes));
            ui.invalidatePlaybackGuide();
            return ui.getString(R.string.subscription_saved);
        }, back));
        ui.show(focus);
    }

    private void change(JSONObject report, int id, Runnable back, JSONObject edit) {
        guides.manage(report, id, edit);
        ui.invalidatePlaybackGuide();
        back.run();
    }
}
