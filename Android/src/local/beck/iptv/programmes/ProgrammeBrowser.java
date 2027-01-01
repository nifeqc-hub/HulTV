package local.beck.iptv;

import java.util.ArrayList;
import org.json.*;
import static local.beck.iptv.Core.fields;

final class ProgrammeBrowser {
    private final LiveActivity ui;
    private final Core core;
    private final ProgrammeMenu editorial;
    private final MenuDialogs dialogs;
    private final boolean compact;
    private boolean quick;
    private final Runnable back;
    private long reference = Guides.now();
    private int window;
    private String scope, text, category, group;
    private boolean featured, followed;
    private JSONObject page;

    ProgrammeBrowser(LiveActivity ui, Core core, ProgrammeMenu editorial, String search, Runnable back) {
        this.ui = ui;
        this.core = core;
        this.editorial = editorial;
        this.back = back;
        dialogs = new MenuDialogs(ui);
        compact = search != null;
        quick = !compact;
        text = compact ? search : "";
        scope = "all";
    }

    private JSONObject filter() {
        return filter(false);
    }

    private JSONObject filter(boolean backward) {
        return fields("language", ui.interfaceLocale().toLanguageTag(), "scope", scope, "text", text, "compact", compact, "category", category,
                "curated", !compact, "group", group, "featured", featured, "followed", followed,
                "personalPicks", !compact, "progressiveSchedule", quick, "previousScheduleWindow", backward,
                "fixtureTerms", compact ? "" : ui.sportsTerms());
    }

    private long token() { return page.optLong("token"); }

    private JSONObject windowRequest() {
        return windowRequest(window, false);
    }

    private JSONObject windowRequest(int index, boolean backward) {
        return fields("kind", "programmeWindow", "reference", reference,
                "index", index, "filter", filter(backward), "current", ui.activeChannel());
    }

    private volatile long generation;
    private Runnable queued;
    private boolean closed;

    private void read(JSONObject request, JSONObject anchor, java.util.function.Consumer<JSONObject> publish) {
        long ticket = ++generation;
        if (queued != null) clock.removeCallbacks(queued);
        queued = () -> ui.programmeJob(() -> {
            if (ticket != generation) return;
            try {
                JSONObject reply = core.send(request).getJSONObject("guide_page");
                if (anchor != null && ticket == generation) {
                    try {
                        reply = core.request("kind", "locateAiring", "token", reply.getLong("token"),
                                "anchor", anchor).getJSONObject("guide_page");
                    } catch (IllegalStateException ignored) { /* Edited row left this filter. */ }
                }
                JSONObject result = reply;
                clock.post(() -> {
                    if (ticket != generation || closed || ui.isDestroyed() || ui.isFinishing()) {
                        if (closed && !core.isClosed()) closeToken(result.optLong("token"));
                        return;
                    }
                    queued = null;
                    page = result;
                    window = result.optInt("schedule_window", window);
                    java.util.function.Consumer<JSONObject> action = afterTimelineRead;
                    afterTimelineRead = null;
                    publish.accept(result);
                    if (action != null) action.accept(result);
                });
            } catch (IllegalStateException | JSONException e) {
                clock.post(() -> {
                    if (ticket != generation || ui.isDestroyed()) return;
                    queued = null;
                    afterTimelineRead = null;
                    if (page == null) ui.finishWaitingPage(R.string.programme_search);
                    ui.message(ui.getString(R.string.reopen_this_page));
                });
            }
        });
        clock.postDelayed(queued, page == null ? 0 : 45);
    }

    void open() {
        if (page == null) {
            ui.waitingPage(R.string.wait_loading_content, 0, back);
            ui.panelRight(listWidth());
        }
        read(windowRequest(), null, result -> results(0));
    }

    private final android.os.Handler clock = new android.os.Handler(android.os.Looper.getMainLooper());
    private boolean visible;
    private ProgrammeDrawer drawer;
    private int timelineIndex;
    private int candidateEpoch;
    private java.util.function.Consumer<JSONObject> afterTimelineRead;

    private int listWidth() { return ui.viewportPanel(.33f, 248, 368); }

    private void stepTimeline(int delta) {
        if (!visible) return;
        JSONArray items = page.optJSONArray("programmes");
        int next = timelineIndex + delta;
        if (next >= 0 && next < items.length()) {
            afterTimelineRead = null;
            timelineIndex = next;
            drawer.select(next, true);
            return;
        }
        if (queued != null) return;
        int offset = page.optInt("offset") + delta * page.optInt("size");
        if (offset < 0 || offset >= page.optInt("total")) {
            int target = window + delta;
            if (target >= 0 && target < page.optInt("window_count")) {
                int previousWindow = window;
                read(windowRequest(target, delta < 0), null, result -> {
                    if (window == previousWindow) results(timelineIndex);
                    else arriveOnTimelineWindow(result, delta < 0);
                });
            }
            return;
        }
        read(fields("kind", "programmePage", "token", token(), "offset", offset), null,
                result -> results(delta < 0 ? result.optJSONArray("programmes").length() - 1 : 0));
    }

    private void arriveOnTimelineWindow(JSONObject result, boolean backward) {
        int lastOffset = (result.optInt("total") - 1) / result.optInt("size") * result.optInt("size");
        if (backward && lastOffset > 0) {
            read(fields("kind", "programmePage", "token", token(), "offset", lastOffset), null,
                    last -> results(last.optJSONArray("programmes").length() - 1));
        } else {
            results(backward ? result.optJSONArray("programmes").length() - 1 : 0);
        }
    }

    private void showTimeline(int focus, JSONArray items) {
        boolean mount = drawer == null || drawer.getParent() == null;
        if (mount) {
            drawer = new ProgrammeDrawer(ui, new ProgrammeDrawer.Actions() {
                @Override public void move(int delta) { stepTimeline(delta); }
                @Override public void openCandidates() { withCurrentTimelineItem(ProgrammeBrowser.this::openTimelineCandidates); }
                @Override public void openLibrary() {
                    withCurrentTimelineItem(() -> {
                        JSONObject item = currentTimelineItem();
                        JSONArray choices = item.optJSONArray("channels");
                        JSONObject choice = choices == null ? null : choices.optJSONObject(0);
                        JSONObject anchor = choice == null ? null : airingAnchor(item, choice);
                        quick = false;
                        window = 0;
                        read(windowRequest(), anchor, result -> results(restoredIndex(result)));
                    });
                }
                @Override public void activate() {
                    withCurrentTimelineItem(() -> {
                        try { ProgrammeBrowser.this.activate(currentTimelineItem(), timelineIndex); }
                        catch (IllegalStateException e) { ui.message(ui.getString(R.string.content_updated_select_again)); }
                    });
                }
                @Override public void closeCandidates() { closeTimelineCandidates(); }
            });
            ui.mountProgrammeDrawer(drawer, () -> {
                if (drawer.showingCandidates()) closeTimelineCandidates();
                else back.run();
            });
        }
        timelineIndex = Math.max(0, Math.min(focus, items.length() - 1));
        drawer.show(page, timelineIndex);
        visible = true;
        if (mount) drawer.focusTimeline();
    }

    private JSONObject currentTimelineItem() {
        return page.optJSONArray("programmes").optJSONObject(timelineIndex);
    }

    // A page request can replace the core token while the existing cards are still on
    // screen. Wait for the published page, and only act on the same airing.
    private void withCurrentTimelineItem(Runnable action) {
        if (queued == null) {
            action.run();
            return;
        }
        String airing = currentTimelineItem().optString("id");
        long oldToken = token();
        afterTimelineRead = result -> {
            JSONObject item = currentTimelineItem();
            JSONObject from = result.optJSONObject("restored_from");
            if (quick && visible && item != null && from != null && oldToken == from.optLong("token")
                    && airing.equals(from.optString("id")) && item.optString("id").equals(result.optString("restored"))) {
                action.run();
            } else {
                ui.message(ui.getString(R.string.content_updated_select_again));
            }
        };
    }

    private void openTimelineCandidates() {
        JSONObject item = currentTimelineItem();
        JSONArray channels = item.optJSONArray("channels");
        if (channels == null || channels.length() == 0) return;
        hideResults();
        showTimelineCandidates(item, channels, 0, 0);
    }

    private void closeTimelineCandidates() {
        candidateEpoch++;
        drawer.closeCandidates();
        visible = true;
    }

    private void readTimelineCandidates(JSONObject item, int offset, int focus) {
        int ticket = ++candidateEpoch;
        ui.readProgramme(fields("kind", "programmeChoices", "token", token(),
                "programme", item.optString("id"), "offset", offset), reply -> {
            if (ticket == candidateEpoch && drawer.showingCandidates()) {
                showTimelineCandidates(item, reply.optJSONArray("choices"), offset, focus);
            }
        });
    }

    private void showTimelineCandidates(JSONObject item, JSONArray channels, int offset, int focus) {
        int size = item.optJSONArray("channels").length();
        int first = offset > 0 ? 1 : 0;
        ArrayList<ProgrammeDrawer.Candidate> rows = new ArrayList<>();
        if (first != 0) rows.add(new ProgrammeDrawer.Candidate(ui.getString(R.string.previous), "", ""));
        for (int i = 0; i < channels.length(); i++) {
            JSONObject choice = channels.optJSONObject(i);
            String source = choice.optBoolean("distinguish_source") ? choice.optString("source_name") : "";
            String status = choice.optBoolean("live") && ui.isPlayingChannel(choice.optString("id")) ? ui.getString(R.string.programme_watching)
                    : choice.optBoolean("live") ? ui.getString(R.string.live_now) : ui.guideTime(choice.optLong("start"));
            rows.add(new ProgrammeDrawer.Candidate(choice.optString("name"), source, status));
        }
        if (offset + size < item.optInt("choice_total")) rows.add(new ProgrammeDrawer.Candidate(ui.getString(R.string.next), "", ""));
        drawer.showCandidates(rows, first + Math.min(focus, channels.length() - 1), index -> {
            try {
                int row = index - first;
                if (row < 0) readTimelineCandidates(item, offset - size, size - 1);
                else if (row == channels.length()) readTimelineCandidates(item, offset + size, 0);
                else {
                    JSONObject choice = channels.optJSONObject(row);
                    if (choice.optBoolean("live")) {
                        if (ui.isPlayingChannel(choice.optString("id"))) ui.live();
                        else ui.playChoice(token(), item.optString("id"), choice);
                    } else ui.message(ui.getString(R.string.not_live_refresh_the_list));
                }
            } catch (IllegalStateException e) { ui.message(ui.getString(R.string.content_updated_select_again)); }
        });
    }

    void hideResults() {
        generation++;
        afterTimelineRead = null;
        if (queued != null) clock.removeCallbacks(queued);
        queued = null;
        visible = false;
    }

    private void closeToken(long token) {
        ui.programmeJob(() -> {
            try { core.request("kind", "closeProgrammes", "token", token); }
            catch (IllegalStateException ignored) { /* The activity has disposed its core. */ }
        });
    }

    void close() {
        closed = true;
        candidateEpoch++;
        hideResults();
        if (page != null) closeToken(token());
        page = null;
    }

    private void apply() {
        read(fields("kind", "filterProgrammes", "token", token(), "filter", filter()), null, result -> results(0));
    }

    private void turn(int offset) {
        read(fields("kind", "programmePage", "token", token(), "offset", offset), null, result -> results(0));
    }

    private String scopeTitle() {
        return scope.equals("live") ? ui.getString(R.string.live_now) : scope.equals("upcoming") ? ui.getString(R.string.upcoming) : ui.getString(R.string.all_times);
    }

    private void results(int focus) {
        JSONArray items = page.optJSONArray("programmes");
        if (quick) {
            if (items.length() == 0) {
                ui.showProgrammeNotice(page.optBoolean("truncated") ? R.string.partial_airings
                        : R.string.no_scheduled_followed_programmes, back);
            }
            else {
                showTimeline(focus, items);
                if (page.optBoolean("truncated")) ui.message(ui.getString(R.string.partial_airings));
            }
            return;
        }
        int offset = page.optInt("offset"), size = page.optInt("size"), count = page.optInt("total");
        String heading = compact ? ui.getString(R.string.programme_search) + "  ·  " + text : scopeTitle();
        ui.page(heading + "  ·  " + ui.quantity(R.plurals.results, count), back);
        int width = listWidth();
        ui.panelRight(width);
        if (!compact) {
            String active = (text.isEmpty() ? "" : "  ·  " + text) + (category == null ? "" : "  ·  " + category)
                    + (group == null ? "" : "  ·  " + group) + (featured ? "  ·  " + ui.getString(R.string.featured) : "") + (followed ? "  ·  " + ui.getString(R.string.following) : "");
            ui.add(ui.getString(R.string.filter_and_search) + active + "\n" + ui.guideTime(page.optLong("from")) + " – " +
                    ui.guideTime(page.optLong("until")), this::filters);
        } else {
            ui.add(ui.getString(R.string.search_again) + "  ·  " + ui.getString(R.string.coming_6_hours),
                    () -> dialogs.input(ui.getString(R.string.programme_or_channel), text, query -> {
                        if (closed || query.trim().isEmpty()) return;
                        text = query.trim();
                        reference = Guides.now();
                        open();
                    }));
        }
        if (offset > 0) ui.add(ui.getString(R.string.previous), () -> turn(offset - size));
        int first = ui.itemCount();
        for (int i = 0; i < items.length(); i++) {
            JSONObject item = items.optJSONObject(i);
            String title = item.optString("title");
            JSONObject rule = item.optJSONObject("recognition");
            String details = item.optLong("start") > reference ? ui.guideTime(item.optLong("start")) : "";
            if (rule != null) {
                JSONObject target = rule.optJSONObject("target");
                String name = target.optString("name");
                if (!details.isEmpty()) details += "  ·  ";
                details += (title.equals(name) ? "" : name + "  ·  ") + target.optString("category");
            }
            if (!details.isEmpty()) title += "\n" + details;
            int pos = i;
            ui.add(title, () -> activate(item, pos));
        }
        if (offset + size < count) ui.add(ui.getString(R.string.next), () -> turn(offset + size));
        if (count == 0) ui.add(ui.getString(R.string.manage_guides), ui::guideManagement);
        ui.show(count == 0 || focus < 0 ? 0 : first + focus);
        visible = true;
        if (!compact) ui.showProgrammePreview(row -> items.optJSONObject(row - first));
        if (page.optBoolean("truncated")) ui.message(ui.getString(R.string.partial_airings));
        else if (count == 0) ui.message(ui.getString(R.string.no_matches_in_this_period));
    }

    private void activate(JSONObject item, int pos) {
        if (quick && item.optBoolean("can_play_default")) {
            JSONObject preferred = item.optJSONObject("default_choice");
            if (preferred != null) {
                if (ui.isPlayingChannel(preferred.optString("id"))) ui.live();
                else ui.playChoice(token(), item.optString("id"), preferred);
                return;
            }
        }
        if (quick) openTimelineCandidates();
        else choices(item, pos, 0);
    }

    private void choices(JSONObject item, int pos, int focus) {
        choices(item, pos, focus, 0);
    }

    private void choices(JSONObject item, int pos, int focus, int offset) {
        if (offset == 0) {
            showChoices(item, pos, focus, offset, item.optJSONArray("channels"));
        } else {
            ui.readProgramme(fields("kind", "programmeChoices", "token", token(),
                    "programme", item.optString("id"), "offset", offset),
                    reply -> showChoices(item, pos, focus, offset, reply.optJSONArray("choices")));
        }
    }

    private void showChoices(JSONObject item, int pos, int focus, int offset, JSONArray channels) {
        int size = item.optJSONArray("channels").length();
        ui.page(item.optString("title"), () -> results(pos));
        int width = listWidth();
        ui.panelRight(width);
        if (offset > 0) ui.add(ui.getString(R.string.previous), () -> choices(item, pos, 0, offset - size));
        if (offset + size < item.optInt("choice_total"))
            ui.add(ui.getString(R.string.next), () -> choices(item, pos, 0, offset + size));
        for (int i = 0; i < channels.length(); i++) {
            JSONObject c = channels.optJSONObject(i);
            String name = c.optString("name") + "  ·  " + c.optString("source_name");
            boolean live = c.optBoolean("live");
            if (!live) name += "\n" + ui.guideTime(c.optLong("start")) + "  ·  " + ui.getString(R.string.not_live);
            ui.add(name, () -> {
                if (live)
                    ui.playChoice(token(), item.optString("id"), c);
                else ui.message(ui.getString(R.string.not_live_refresh_the_list));
            });
        }
        for (int i = 0; i < channels.length(); i++) {
            JSONObject c = channels.optJSONObject(i);
            int button = ui.itemCount();
            ui.add(ui.getString(R.string.correct) + "  ·  " + c.optString("name") + "  ·  " + c.optString("source_name"),
                    () -> editorial.airing(token(), item.optString("id"), c,
                            () -> choices(item, pos, button, offset), saved -> restore(item, c, saved)));
        }
        if (!item.isNull("recognition")) {
            for (int i = 0; i < channels.length(); i++) {
                JSONObject choice = channels.optJSONObject(i);
                String label = choice.optString("name") + "  ·  " + choice.optString("source_name");
                ui.add(ui.getString(R.string.airing_frequency) + "  ·  " + label, () -> {
                    JSONObject request = fields("kind", "programmePattern", "token", token(),
                            "programme", item.optString("id"), "channel", choice.optString("id"),
                            "source", choice.optInt("source_slot"), "now", reference);
                    ui.readPattern(request, result -> MenuDialogs.builder(ui).setTitle(label)
                            .setMessage(pattern(result)).setPositiveButton(ui.getString(R.string.back), null).show());
                });
            }
        }
        String details = (item.optString("subtitle") + "\n" + item.optString("description")
                + "\n" + item.optString("editorial_description")).trim();
        if (!details.isEmpty()) ui.add(ui.getString(R.string.programme_details), () -> MenuDialogs.builder(ui).setTitle(item.optString("title"))
                .setMessage(details).setPositiveButton(ui.getString(R.string.back), null).show());
        ui.show(focus);
        if (!compact) ui.showProgrammePreview(row -> item);
    }

    private String pattern(JSONObject data) {
        String prefix = data.optBoolean("partial") ? ui.getString(R.string.partial_data) + "  ·  " : "";
        if (data.isNull("interval")) return prefix + ui.getString(R.string.not_enough_airings_on_this_channel);
        String state;
        switch (data.optString("kind")) {
            case "stable": state = ui.getString(R.string.regular_schedule); break;
            case "stale": state = ui.getString(R.string.past_pattern_expired); break;
            case "frequent": state = ui.getString(R.string.frequent_airings); break;
            default: return prefix + ui.getString(R.string.no_clear_pattern);
        }
        java.text.NumberFormat hours = java.text.NumberFormat.getNumberInstance(ui.interfaceLocale());
        hours.setMaximumFractionDigits(1);
        return prefix + state + "\n" + ui.getString(R.string.airing_interval,
                data.optInt("count"), hours.format(data.optDouble("interval") / 3600));
    }

    private JSONObject airingAnchor(JSONObject item, JSONObject choice) {
        return fields("title", item.optString("title"), "channel", choice.optString("id"),
                "source", choice.optInt("source_slot"), "start", choice.optLong("start"), "stop", choice.opt("stop"));
    }

    private int restoredIndex(JSONObject result) {
        JSONArray items = result.optJSONArray("programmes");
        for (int i = 0; i < items.length(); i++) {
            if (items.optJSONObject(i).optString("id").equals(result.optString("restored"))) return i;
        }
        return -1;
    }

    private void restore(JSONObject item, JSONObject choice, boolean saved) {
        read(windowRequest(), airingAnchor(item, choice), result -> {
            int index = restoredIndex(result);
            results(index);
            ui.message(ui.getString(!saved ? R.string.can_t_save_select_the_airing_again :
                    index >= 0 ? R.string.correction_saved : R.string.saved_airing_no_longer_in_results));
        });
    }

    private void shift(int delta) {
        window += delta;
        if (window > 0 && scope.equals("live")) scope = "all";
        open();
    }

    private void filters() { filters(0); }

    private void filters(int focus) {
        ui.page(ui.getString(R.string.filter_and_search), () -> results(-1));
        ui.panelRight(ui.dp(340));
        ui.add(text.isEmpty() ? ui.getString(R.string.search_programmes_or_channels) : ui.getString(R.string.search) + "  ·  " + text,
                () -> dialogs.input(ui.getString(R.string.programme_or_channel), text, query -> { text = query; apply(); }));
        if (!text.isEmpty()) ui.add(ui.getString(R.string.clear_search), () -> { text = ""; apply(); });
        int timeRow = text.isEmpty() ? 1 : 2;
        ui.add(ui.getString(R.string.time_range) + "  ·  " + scopeTitle(), () -> {
            ui.page(ui.getString(R.string.airing_status), () -> filters(timeRow));
            ui.panelRight(ui.dp(340));
            ui.add(ui.getString(R.string.all_times), () -> { scope = "all"; apply(); });
            ui.add(ui.getString(R.string.live_now), () -> { scope = "live"; if (window != 0) { window = 0; open(); } else apply(); });
            ui.add(ui.getString(R.string.upcoming), () -> { scope = "upcoming"; apply(); });
            ui.show("live".equals(scope) ? 1 : "upcoming".equals(scope) ? 2 : 0);
        });
        int categoryRow = timeRow + 1;
        ui.add(category == null ? ui.getString(R.string.all_categories) : ui.getString(R.string.category) + "  ·  " + category, () -> options(true, categoryRow));
        ui.add(featured ? ui.getString(R.string.clear_featured_filter) : ui.getString(R.string.featured_only), () -> { featured = !featured; apply(); });
        ui.add(followed ? ui.getString(R.string.clear_following_filter) : ui.getString(R.string.following_only), () -> { followed = !followed; apply(); });
        int groupRow = categoryRow + 3;
        ui.add(group == null ? ui.getString(R.string.programme_groups) : ui.getString(R.string.groups) + "  ·  " + group, () -> options(false, groupRow));
        if (window > 0) ui.add(ui.getString(R.string.previous_6_hours), () -> shift(-1));
        if (window + 1 < page.optInt("window_count")) ui.add(ui.getString(R.string.next_6_hours), () -> shift(1));
        ui.add(ui.getString(R.string.refresh), () -> { reference = Guides.now(); open(); });
        ui.add(ui.getString(R.string.reset), () -> {
            reference = Guides.now();
            window = 0;
            scope = "all";
            text = "";
            category = group = null;
            featured = followed = false;
            open();
        });
        ui.show(focus);
    }

    private void options(boolean categories, int returnFocus) {
        if (categories) {
            showOptions(true, returnFocus, page.optJSONArray("categories"));
        } else {
            ui.readProgramme(fields("kind", "programmeLibrary", "text", "", "offset", 0),
                    reply -> showOptions(false, returnFocus, reply.optJSONObject("programme_library").optJSONArray("groups")));
        }
    }

    private void showOptions(boolean categories, int returnFocus, JSONArray names) {
        ui.page(categories ? ui.getString(R.string.programme_category) : ui.getString(R.string.programme_groups), () -> filters(returnFocus));
        ui.panelRight(ui.dp(340));
        ui.add(categories ? ui.getString(R.string.all_categories) : ui.getString(R.string.all_groups), () -> {
            if (categories) category = null; else group = null;
            apply();
        });
        int selected = 0;
        String current = categories ? category : group;
        for (int i = 0; i < names.length(); i++) {
            String name = names.optString(i);
            if (name.equals(current)) selected = i + 1;
            ui.add(name, () -> {
                if (categories) category = name; else group = name;
                apply();
            });
        }
        ui.show(selected);
    }
}
