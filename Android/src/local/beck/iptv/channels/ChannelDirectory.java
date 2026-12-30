package local.beck.iptv;

import java.util.*;
import org.json.*;

// Index only the visible projection from Core. Labels are never playback identifiers.
final class ChannelDirectory {
    enum Mode {
        TV(R.string.tv_channels), STREAM(R.string.other_streams), RAW(R.string.original_sources);
        final int title;
        Mode(int title) { this.title = title; }
    }

    static final class Region {
        final Mode mode;
        final String name;
        final int slot;
        boolean personal;
        final List<Provider> providers = new ArrayList<>();
        Region(Mode mode, String name, int slot) {
            this.mode = mode;
            this.name = name;
            this.slot = slot;
        }
    }

    static final class Provider {
        final Region region;
        final String name;
        int emptyHint;
        private final List<Row> channels;
        private final int[] order;
        private Provider previous, next;

        Provider(Region region, String name, List<Row> channels, JSONArray indices) {
            this.region = region;
            this.name = name;
            this.channels = channels;
            order = new int[indices.length()];
            for (int i = 0; i < order.length; i++) order[i] = indices.optInt(i);
        }

        int size() { return order.length; }
        Row row(int position) { return channels.get(order[position]); }
        Provider adjacent(boolean forward) { return forward ? next : previous; }
    }

    static final class Row {
        final String id, canonicalId, category, folder, folderRegion;
        final boolean adult;
        String name;

        Row(Object value, Map<String, String> labels) {
            if (value instanceof JSONArray compact) {
                id = compact.optString(0);
                name = compact.optString(1);
                adult = compact.optBoolean(2, true);
                canonicalId = compact.isNull(3) ? id : compact.optString(3);
                category = label(labels, compact.isNull(4) ? "" : compact.optString(4));
                folder = label(labels, compact.isNull(5) ? "" : compact.optString(5));
                folderRegion = label(labels, compact.isNull(6) ? "" : compact.optString(6));
            } else {
                JSONObject full = (JSONObject) value;
                id = full.optString("id");
                name = full.optString("name");
                adult = full.optBoolean("adult", true);
                canonicalId = full.isNull("canonical_id") ? id : full.optString("canonical_id");
                category = label(labels, full.optString("category"));
                folder = label(labels, full.optString("folder"));
                folderRegion = label(labels, full.optString("folder_region"));
            }
        }

        private static String label(Map<String, String> labels, String value) {
            return labels.computeIfAbsent(value, key -> key);
        }
    }

    final Map<Mode, List<Region>> modes = new LinkedHashMap<>();
    static final class Location {
        final Provider provider;
        final int inList, inProvider;
        final Row row;

        Location(Provider provider, int index, int inProvider, Row row) {
            this.provider = provider;
            inList = index;
            this.inProvider = inProvider;
            this.row = row;
        }
    }

    final Map<String, Location> locations;
    final List<Row> merged, raw;

    Provider path(String id) {
        Location location = locations.get(id);
        return location == null ? null : location.provider;
    }

    int position(Provider provider, String id) {
        if (provider.region.personal) {
            for (int i = 0; i < provider.size(); i++) if (provider.row(i).id.equals(id)) return i;
            return -1;
        }
        Location location = locations.get(id);
        return location != null && location.provider == provider ? location.inProvider : -1;
    }

    private Provider firstOrdinary, lastPersonal;

    Provider adjacent(Provider current, boolean forward) {
        if (current == firstOrdinary && !forward) return lastPersonal;
        return current.adjacent(forward);
    }

    private ChannelDirectory(ChannelDirectory base) {
        merged = base.merged;
        raw = base.raw;
        locations = base.locations;
        modes.putAll(base.modes);
    }

    ChannelDirectory withPersonal(android.content.Context context, JSONArray frequent, JSONArray favorites) {
        Mode mode = modes.containsKey(Mode.TV) ? Mode.TV : Mode.STREAM;
        if (!modes.containsKey(mode)) return this;
        ChannelDirectory copy = new ChannelDirectory(this);
        List<Region> regions = new ArrayList<>(modes.get(mode));
        Region mine = new Region(mode, context.getString(R.string.nav_mine), 0);
        mine.personal = true;
        if (frequent != null) copy.addPersonal(mine, context.getString(R.string.nav_frequent),
                R.string.nav_empty_frequent, frequent, 30);
        if (favorites != null) copy.addPersonal(mine, context.getString(R.string.nav_favorites),
                R.string.nav_empty_favorites, favorites, Integer.MAX_VALUE);
        if (mine.providers.isEmpty()) return this;
        copy.firstOrdinary = regions.get(0).providers.get(0);
        if (copy.lastPersonal != null) copy.lastPersonal.next = copy.firstOrdinary;
        regions.add(0, mine);
        copy.modes.put(mode, regions);
        return copy;
    }

    private void addPersonal(Region region, String title, int emptyHint, JSONArray ids, int limit) {
        JSONArray indices = new JSONArray();
        for (int i = 0; i < ids.length() && indices.length() < limit; i++) {
            Location item = locations.get(ids.optString(i));
            if (item != null && item.provider != null && item.provider.region.mode != Mode.RAW) {
                indices.put(item.inList);
            }
        }
        Provider group = new Provider(region, title, merged, indices);
        group.emptyHint = emptyHint;
        region.providers.add(group);
        if (group.size() == 0) return;
        group.previous = lastPersonal;
        if (lastPersonal != null) lastPersonal.next = group;
        lastPersonal = group;
    }

    ChannelDirectory(JSONObject snapshot) {
        this(snapshot.optJSONArray("directory"), readRows(snapshot.optJSONArray("channels")),
                readRows(snapshot.optJSONArray("raw_channels")));
    }

    ChannelDirectory(JSONArray sections, List<Row> merged, List<Row> raw) {
        this.merged = merged;
        this.raw = raw;
        int count = merged.size() + raw.size();
        locations = new HashMap<>(count + (count + 2) / 3);
        Map<Mode, Provider> lastProvider = new EnumMap<>(Mode.class);
        for (int i = 0; i < sections.length(); i++) {
            JSONObject section = sections.optJSONObject(i);
            Mode mode = Mode.valueOf(section.optString("mode"));
            Region region = new Region(mode, section.optString("name"), section.optInt("slot"));
            modes.computeIfAbsent(mode, m -> new ArrayList<>()).add(region);
            List<Row> list = mode == Mode.RAW ? raw : merged;
            JSONArray groups = section.optJSONArray("providers");
            for (int g = 0; g < groups.length(); g++) {
                JSONObject group = groups.optJSONObject(g);
                JSONArray indices = group.optJSONArray("indices");
                Provider provider = new Provider(region, group.optString("name"), list, indices);
                region.providers.add(provider);
                Provider previous = lastProvider.put(mode, provider);
                if (previous != null) {
                    previous.next = provider;
                    provider.previous = previous;
                }
                for (int k = 0; k < indices.length(); k++) {
                    int index = provider.order[k];
                    Row row = list.get(index);
                    locations.put(row.id, new Location(provider, index, k, row));
                }
            }
        }
        if (locations.size() < count) {
            indexRows(merged);
            indexRows(raw);
        }
    }

    private void indexRows(List<Row> rows) {
        for (int i = 0; i < rows.size(); i++) {
            Row row = rows.get(i);
            if (!locations.containsKey(row.id)) locations.put(row.id, new Location(null, i, -1, row));
        }
    }

    private static List<Row> readRows(JSONArray rows) {
        Map<String, String> labels = new HashMap<>();
        List<Row> result = new ArrayList<>(rows.length());
        for (int i = 0; i < rows.length(); i++) result.add(new Row(rows.opt(i), labels));
        return result;
    }
}
