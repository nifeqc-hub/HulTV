package local.beck.iptv;

import static local.beck.iptv.Core.fields;
import org.json.*;

final class ChannelSchedule {
    private final LiveActivity ui;
    private final Core core;
    private final String channel;
    private final Runnable back;
    private Runnable returnFromBinding = this::open;
    private final MenuDialogs dialogs;
    private Integer feed;
    private String source, query = "";

    ChannelSchedule(LiveActivity ui, Core core, String channel, Runnable back) {
        this.ui = ui;
        source = ui.getString(R.string.all_sources);
        this.core = core;
        this.channel = channel;
        this.back = back;
        dialogs = new MenuDialogs(ui);
    }

    private String binding(String kind) {
        switch (kind) {
            case "automatic": return ui.getString(R.string.automatic_link);
            case "manual": return ui.getString(R.string.manual_link);
            case "ambiguous": return ui.getString(R.string.multiple_matches_choose_a_station);
            case "suspended": return ui.getString(R.string.guide_source_disabled);
            case "review": return ui.getString(R.string.source_changed_confirm_again);
            case "missing": return ui.getString(R.string.linked_station_unavailable);
            default: return ui.getString(R.string.not_linked);
        }
    }

    private JSONObject schedule(JSONObject preview) {
        return core.request("kind", "channelGuide", "id", channel, "now", Guides.now(),
                "feed", preview.optInt("feed"), "station", preview.optString("id")).optJSONObject("channel_guide");
    }

    void open() {
        ui.page(ui.channelName(channel) + "  ·  " + ui.getString(R.string.programme_guide), back);
        ui.show(0);
        load(null);
    }

    private void load(JSONArray previous) {
        ui.readProgramme(fields("kind", "channelGuide", "id", channel, "now", Guides.now()), reply -> {
            int focus = previous == null ? 0 : ui.focusedRow();
            JSONObject anchor = previous == null ? null : previous.optJSONObject(focus - 2);
            render(reply.optJSONObject("channel_guide"), focus, anchor);
        });
    }

    private void render(JSONObject data, int focus, JSONObject anchor) {
        JSONObject station = data.optJSONObject("station");
        String state = binding(data.optString("kind"));
        if (station != null) state += "  ·  " + station.optString("name") + "  ·  " + station.optString("source");
        ui.clearListRows();
        ui.add(ui.getString(R.string.link_guide) + "\n" + state, () -> candidates(0, 0));
        JSONArray rows = data.optJSONArray("rows");
        ui.add(ui.getString(R.string.refresh_guide), () -> load(rows));
        rows(data);
        if (anchor != null) {
            for (int i = 0; i < rows.length(); i++) {
                JSONObject row = rows.optJSONObject(i);
                if (row.optLong("start") == anchor.optLong("start") && row.optString("title").equals(anchor.optString("title"))) {
                    focus = i + 2;
                    break;
                }
            }
        }
        ui.show(focus);
    }

    private void rows(JSONObject data) {
        JSONArray rows = data.optJSONArray("rows");
        if (rows.length() == 0) ui.add(ui.getString(R.string.no_programmes_in_this_period), () -> candidates(0, 0));
        for (int i = 0; i < rows.length(); i++) {
            JSONObject row = rows.optJSONObject(i);
            String title = row.optString("title");
            String prefix = row.optBoolean("live") ? ui.getString(R.string.live_now) + "  ·  " :
                    row.optLong("id") == data.optLong("next", -1) ? ui.getString(R.string.up_next) + "  ·  " : "";
            String range = ui.guideTime(row.optLong("start")) + " – " +
                    (row.isNull("stop") ? ui.getString(R.string.end_time_unknown) : ui.guideTime(row.optLong("stop")));
            String desc = row.optString("description"), subtitle = row.optString("subtitle");
            ui.add(prefix + title + "\n" + range, () -> MenuDialogs.builder(ui).setTitle(title)
                    .setMessage(range + "\n" + (subtitle.isEmpty() ? "" : subtitle + "\n")
                            + (desc.isEmpty() ? ui.getString(R.string.no_description) : desc)).setPositiveButton(ui.getString(R.string.back), null).show());
        }
        if (data.optBoolean("truncated")) ui.add(ui.getString(R.string.first_2_000_only_back_to_top), () -> ui.show(0));
    }

    void openBinding() {
        returnFromBinding = back;
        candidates(0, 0);
    }

    private void candidates(int offset, int focus) {
        String kind = core.request("kind", "guideBinding", "id", channel)
                .optJSONObject("guide_binding").optString("kind");
        JSONArray stations = core.request("kind", "guideStations", "feed", feed, "text", query,
                "offset", offset).optJSONArray("guide_stations");
        ui.page(ui.getString(R.string.link_guide) + "  ·  " + ui.channelName(channel), returnFromBinding);
        ui.add(ui.getString(R.string.source) + "  ·  " + source, () -> sources(offset));
        ui.add(query.isEmpty() ? ui.getString(R.string.find_guide_station) : ui.getString(R.string.find) + "  ·  " + query, () ->
                dialogs.input(ui.getString(R.string.station_name_or_id), query, text -> { query = text; candidates(0, 0); }));
        if (!query.isEmpty()) ui.add(ui.getString(R.string.clear_search), () -> { query = ""; candidates(0, 1); });
        if (!kind.equals("automatic") && !kind.equals("unbound"))
            ui.add(ui.getString(R.string.remove_manual_link), () -> {
                core.request("kind", "bindGuide", "id", channel);
                ui.invalidatePlaybackGuide();
                returnFromBinding.run();
            });
        if (offset > 0) ui.add(ui.getString(R.string.previous), () -> candidates(offset - 100, 0));
        if (stations.length() > 100) ui.add(ui.getString(R.string.next), () -> candidates(offset + 100, 0));
        for (int i = 0; i < Math.min(100, stations.length()); i++) {
            JSONObject station = stations.optJSONObject(i);
            int pos = ui.itemCount();
            ui.add(station.optString("name") + "  ·  " + station.optString("id") + "\n" + station.optString("source"),
                    () -> preview(station, () -> candidates(offset, pos)));
        }
        ui.show(focus);
        if (stations.length() == 0) ui.message(ui.getString(R.string.no_matching_guide_stations));
    }

    private void sources(int offset) {
        JSONArray feeds = core.request("kind", "guideFeeds").optJSONArray("guide_feeds");
        ui.page(ui.getString(R.string.guide_sources), () -> candidates(offset, 0));
        ui.add(ui.getString(R.string.all_sources), () -> { feed = null; source = ui.getString(R.string.all_sources); candidates(0, 0); });
        int focus = 0;
        for (int i = 0; i < feeds.length(); i++) {
            JSONObject item = feeds.optJSONObject(i);
            if (!item.optBoolean("enabled")) continue;
            if (feed != null && feed == item.optInt("id")) focus = ui.itemCount();
            ui.add(item.optString("name"), () -> {
                feed = item.optInt("id");
                source = item.optString("name");
                candidates(0, 0);
            });
        }
        ui.show(focus);
    }

    private void preview(JSONObject station, Runnable cancel) {
        JSONObject data = schedule(station);
        ui.page(ui.getString(R.string.preview) + "  ·  " + station.optString("name"), cancel);
        ui.add(ui.getString(R.string.confirm_link) + "  ·  " + station.optString("source"), () -> {
            core.request("kind", "bindGuide", "expected", data.optLong("version"), "id", channel,
                    "feed", station.optInt("feed"), "station", station.optString("id"));
            ui.invalidatePlaybackGuide();
            returnFromBinding.run();
        });
        ui.add(ui.getString(R.string.back_to_matches), cancel);
        rows(data);
        ui.show(0);
    }
}
