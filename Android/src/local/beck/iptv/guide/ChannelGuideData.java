package local.beck.iptv;

import java.util.ArrayList;
import java.util.Calendar;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import org.json.JSONArray;
import org.json.JSONObject;

/** A single Rust channelGuide snapshot for both the status strip and the schedule. */
final class ChannelGuideData {
    final JSONObject guide;
    final JSONArray rows;
    final int current, next;
    final long wake;
    final String kind;
    final long today;
    final long tomorrow;
    final long yesterday;
    final long midnight;
    // Keep original row indices so the Rust current/next IDs also work in a single day.
    final Map<Long, List<Integer>> days = new TreeMap<>();

    static long startOfDaySeconds(long epochSeconds) {
        Calendar cal = Calendar.getInstance();
        cal.setTimeInMillis(epochSeconds * 1000L);
        cal.set(Calendar.HOUR_OF_DAY, 0);
        cal.set(Calendar.MINUTE, 0);
        cal.set(Calendar.SECOND, 0);
        cal.set(Calendar.MILLISECOND, 0);
        return cal.getTimeInMillis() / 1000L;
    }

    private static long shiftDays(long dayStartSeconds, int delta) {
        Calendar cal = Calendar.getInstance();
        cal.setTimeInMillis(dayStartSeconds * 1000L);
        cal.add(Calendar.DAY_OF_YEAR, delta);
        return cal.getTimeInMillis() / 1000L;
    }

    ChannelGuideData(JSONObject guide, long now) {
        this.guide = guide;
        today = startOfDaySeconds(now);
        tomorrow = shiftDays(today, 1);
        yesterday = shiftDays(today, -1);
        midnight = tomorrow;
        days.put(today, new ArrayList<>());
        JSONArray items = guide == null ? null : guide.optJSONArray("rows");
        rows = items == null ? new JSONArray() : items;
        kind = guide == null ? "" : guide.optString("kind", "");
        long currentId = guide == null ? -1 : guide.optLong("current", -1);
        long nextId = guide == null ? -1 : guide.optLong("next", -1);
        long deadline = guide == null ? 0 : guide.optLong("wake_at", 0);
        int active = -1, future = -1;
        // Rows arrive in chronological order. A nullable current ID can mean overlapping shows.
        for (int i = 0; i < rows.length(); i++) {
            JSONObject row = rows.optJSONObject(i);
            if (row == null) continue;
            long id = row.optLong("id", -2);
            long start = row.optLong("start"), stop = row.optLong("stop");
            long day = startOfDaySeconds(start);
            days.computeIfAbsent(day, key -> new ArrayList<>()).add(i);
            if (start <= now && (stop > now || (row.isNull("stop") && row.optBoolean("live")))) {
                if (active < 0 || id == currentId) active = i;
            } else if (start > now && (future < 0 || id == nextId)) {
                future = i;
            }
            if (start > now && (deadline == 0 || start < deadline)) deadline = start;
            if (stop > now && (deadline == 0 || stop < deadline)) deadline = stop;
        }
        if (active >= 0 && rows.optJSONObject(active).optLong("start") < today) {
            days.get(today).add(0, active);
        }
        current = active;
        next = future;
        wake = deadline;
    }

    boolean hasSummary() { return current >= 0 || next >= 0; }

    int emptyMessage() {
        switch (kind) {
            case "automatic": case "manual": return R.string.no_programmes_in_this_period;
            case "ambiguous": return R.string.multiple_matches_choose_a_station;
            case "suspended": return R.string.guide_source_disabled;
            case "review": return R.string.source_changed_confirm_again;
            case "missing": return R.string.linked_station_unavailable;
            case "unbound": return R.string.no_matching_guide_stations;
            default: return R.string.can_t_load_guide;
        }
    }
}
