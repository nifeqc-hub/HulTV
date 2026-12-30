package local.beck.iptv;

import android.content.SharedPreferences;
import android.text.Layout;
import android.util.DisplayMetrics;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;
import org.robolectric.annotation.GraphicsMode;
import static org.junit.Assert.*;

/** Native Android text layout on the host, without starting a media session or loading JNI. */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = 31, qualifiers = "zh-rCN-w1280dp-h720dp-land-television-hdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
public class InterfaceSizeTest {
    private static <T> T field(Object owner, String key) throws Exception {
        Field f = owner.getClass().getDeclaredField(key);
        f.setAccessible(true);
        @SuppressWarnings("unchecked") T value = (T) f.get(owner);
        return value;
    }

    private static void set(Object owner, String key, Object value) throws Exception {
        Field f = owner.getClass().getDeclaredField(key);
        f.setAccessible(true);
        f.set(owner, value);
    }

    private static void call(Object owner, String key, Object value) throws Exception {
        Method m = owner.getClass().getDeclaredMethod(key, value.getClass());
        m.setAccessible(true);
        m.invoke(owner, value);
    }

    private static void layout(View v, int width, int height) {
        v.measure(View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY),
                  View.MeasureSpec.makeMeasureSpec(height, View.MeasureSpec.EXACTLY));
        v.layout(0, 0, width, height);
    }

    private final List<String> failures = new ArrayList<>();
    private String profile;
    private int measured;

    private void check(boolean condition, String message) {
        if (!condition) {
            failures.add(profile + " " + message);
            System.out.println("ISSUE " + profile + " " + message);
        }
    }

    private void checkText(View v, String page) {
        if (v.getVisibility() != View.VISIBLE) return;
        if (v instanceof TextView t && t.getText().length() > 0) {
            Layout lines = t.getLayout();
            String msg = page + " [" + t.getText() + "] " + t.getWidth() + "x" + t.getHeight();
            check(lines != null && lines.getLineCount() > 0, "missing " + msg);
            if (lines == null) return;
            measured++;
            check(lines.getLineEnd(lines.getLineCount()-1) == t.getText().length(), "incomplete " + msg);
            int height = t.getHeight() - t.getCompoundPaddingTop() - t.getCompoundPaddingBottom();
            int width = t.getWidth() - t.getCompoundPaddingLeft() - t.getCompoundPaddingRight();
            check(lines.getHeight() <= height + 1, "height " + lines.getHeight() + "/" + height + " " + msg);
            for (int i = 0; i < lines.getLineCount(); i++) {
                check(lines.getEllipsisCount(i) == 0, "ellipsis " + msg);
                check(lines.getLineMax(i) <= width + 1, "overflow " + lines.getLineMax(i) + "/" + width + " " + msg);
            }
        }
        if (v instanceof ViewGroup g) {
            for (int i = 0; i < g.getChildCount(); ++i) checkText(g.getChildAt(i), page);
        }
    }

    private void settings(LiveActivity ui, FrameLayout root, int w, int h, String page) throws Exception {
        layout(root, w, h);
        View panel = field(ui, "panel");
        View rail = field(ui, "settingsRail");
        ListView list = field(ui, "list");
        check((rail.getVisibility() == View.GONE || rail.getRight() < panel.getLeft()) && panel.getRight() <= w, "panel overlap");
        int edge = Math.round(Math.min(w, h) * .10f);
        if (rail.getVisibility() == View.VISIBLE) {
            check(rail.getLeft() == edge && rail.getTop() == edge && h - rail.getBottom() == edge,
                    "settings rail edges");
            check(panel.getTop() == edge && h - panel.getBottom() == edge, "settings panel edges");
        }
        checkText(field(ui, "settingsHeader"), page);
        if (!list.isHardwareAccelerated()) {
            check(list.getLayerType() == View.LAYER_TYPE_NONE, "software list uses a cached layer");
        }
        check(panel.getTop() >= 0 && panel.getBottom() <= h && list.getHeight() > 0, "panel bounds");
        checkText(field(ui,"heading"), page);
        // Measure offscreen rows too, independently of scrolling and the ListView cache.
        for (int i = 0; i < list.getCount(); ++i) {
            View row = list.getAdapter().getView(i, null, list);
            row.measure(View.MeasureSpec.makeMeasureSpec(list.getWidth(), View.MeasureSpec.EXACTLY),
                        View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
            row.layout(0, 0, list.getWidth(), row.getMeasuredHeight());
            check(row.getHeight() <= list.getHeight(), "unscrollable row");
            checkText(row, page);
        }
    }

    private void hud(LiveActivity ui, int w, int h) throws Exception {
        SourceCaptions captions = new SourceCaptions(null, new FrameLayout(ui));
        PlaybackStatusHud hud = new PlaybackStatusHud(ui, null, captions, new PlaybackStatusHud.Actions() {
            public void onChannelInfo() {}
            public void onSettings() {}
            public void onSources() {}
            public void onEngine() {}
            public void onTranslationSetup() {}
            public void onDismiss() {}
            public void onInteraction() {}
        });
        hud.setVisibility(View.VISIBLE);
        for (String button : List.of("sourcesBtn","engineBtn","captionsBtn","translationBtn"))
            ((View)field(hud,button)).setVisibility(View.VISIBLE);
        Method relink = hud.getClass().getDeclaredMethod("relinkBottomFocus");
        relink.setAccessible(true);
        relink.invoke(hud);
        TextView title = field(hud, "channelTitle");
        title.setText("Now 新闻台");
        long now = 1770019200L;
        JSONArray rows = new JSONArray();
        for (int i = 0; i < 2; i++) {
            rows.put(new JSONObject().put("id", i).put("start", now + i * 1800)
                    .put("stop", now + (i+1)*1800).put("title", i == 0 ? "Now新聞報道" : "Now新聞報道[直播]"));
        }
        ChannelGuideData guide = new ChannelGuideData(new JSONObject().put("rows", rows), now);
        call(hud, "displaySummary", guide);
        layout(hud, w, h);
        View channel = field(hud, "channelCard"), card = field(hud, "guideCard");
        View settings = field(hud, "settingsBtn");
        View controls = field(hud, "controlCluster");
        View firstButton = field(hud, "sourcesBtn");
        int edge = Math.round(Math.min(w, h) * .10f);
        assertEquals(edge, channel.getLeft() + channel.getPaddingLeft());
        assertEquals(edge, channel.getTop() + channel.getPaddingTop());
        assertEquals(edge, w - settings.getRight() + settings.getPaddingRight());
        assertEquals(edge, settings.getTop() + settings.getPaddingTop());
        assertEquals(edge, w - card.getRight() + card.getPaddingRight());
        assertEquals(edge, h - card.getBottom() + card.getPaddingBottom());
        assertEquals(edge, controls.getLeft() + firstButton.getPaddingLeft());
        assertEquals(edge, h - controls.getBottom() + firstButton.getPaddingBottom());
        View summaryBody = ((ViewGroup)card).getChildAt(0);
        assertEquals(summaryBody.getWidth(), summaryBody.getPivotX(), 0f);
        assertEquals(summaryBody.getHeight(), summaryBody.getPivotY(), 0f);
        View firstCircle = ((ViewGroup)firstButton).getChildAt(0);
        assertEquals(0f, firstCircle.getPivotX(), 0f);
        assertEquals(firstCircle.getHeight(), firstCircle.getPivotY(), 0f);
        check(channel.getRight() < settings.getLeft() && settings.getRight() <= w, "top overlap");
        check(card.getLeft() > controls.getRight() && card.getBottom() < h, "bottom overlap");
        int rowWidth = 4 * ui.dp(64) + 3 * ui.dp(16) - 2 * firstButton.getPaddingLeft();
        int reserved = w - 2 * edge - rowWidth - ui.dp(16) + 2 * card.getPaddingRight();
        assertEquals(Math.min(ui.dp(400), reserved), card.getWidth());
        assertEquals(11f * ui.getResources().getDisplayMetrics().density, ((TextView)field(hud, "liveTime")).getTextSize(), .1f);
        checkText(hud, "HUD");
        ChannelGuidePopup schedule = field(hud, "schedule");
        schedule.open();
        schedule.render(guide);
        layout(hud, w, h);
        check(schedule.getTop() >= settings.getBottom() && schedule.getBottom() < card.getTop()
                && schedule.getHeight() > 0 && schedule.getLeft() == card.getLeft() + card.getPaddingLeft()
                && schedule.getRight() == w - edge, "guide overlap");
        checkText(schedule,"schedule");
        schedule.close();
        int fullRowGuide = card.getWidth();
        firstButton.setVisibility(View.GONE);
        relink.invoke(hud);
        layout(hud, w, h);
        check(card.getWidth() >= fullRowGuide, "hidden controls must release space");
        if (fullRowGuide < ui.dp(400)) assertTrue(card.getWidth() > fullRowGuide);
        assertEquals(edge, w - card.getRight() + card.getPaddingRight());
        title.setText("International Sports Network HD");
        TextView next = field(hud, "nextTitle");
        next.setText("International Sports Report");
        layout(hud, w, h);
        checkText(hud, "long HUD");
        System.out.println(profile + " viewport=" + w + "x" + h + " density="
                + ui.getResources().getDisplayMetrics().density + " guide=" + card.getWidth()
                + " timePx=" + ((TextView)field(hud,"liveTime")).getTextSize());
    }

    private void directory(LiveActivity ui, FrameLayout root, int w, int h, SharedPreferences prefs) throws Exception {
        JSONObject data = new JSONObject("{channels:[['a','Now 新闻台'],['b','International Sports Network HD'],['c','News'],['d','国际体育赛事高清直播频道']],"
                + "raw_channels:[['raw:1','Raw']],directory:[{mode:'TV',name:'Asia',providers:[{name:'News',indices:[0,1,3]}]},"
                + "{mode:'STREAM',name:'US',providers:[{name:'News',indices:[2]}]},"
                + "{mode:'RAW',name:'Stream',providers:[{name:'Raw',indices:[0]}]}]}");
        ChannelDirectory base = new ChannelDirectory(data);
        ChannelDirectory personal = base.withPersonal(ui, new JSONArray().put("b").put("missing"),
                new JSONArray().put("a").put("raw:1"));
        var mine = personal.modes.get(ChannelDirectory.Mode.TV).get(0);
        assertTrue(mine.personal);
        assertEquals(2, mine.providers.size());
        assertEquals(1, mine.providers.get(0).size());
        assertEquals(1, mine.providers.get(1).size());
        assertEquals("b", mine.providers.get(0).row(0).id);
        assertEquals("a", mine.providers.get(1).row(0).id);
        assertSame(base.path("a"), personal.path("a"));
        assertSame(mine.providers.get(1), personal.adjacent(base.path("a"), false));
        assertNull(base.adjacent(base.path("a"), false));
        set(ui,"catalog",base);
        set(ui,"hasClassifiedChannels",true);
        set(ui, "selectedId", "a");
        for (int count = 1; count <= 3; ++count) {
            prefs.edit().putString("channel_menu_columns", Integer.toString(count)).apply();
            ui.directory(false, "a", true);
            layout(root, w, h);
            layout(root, w, h);
            View panel = field(ui, "panel");
            check(panel.getWidth() <= w/2, "directory cap");
            ChannelMenu menu = field(ui,"menu");
            LinearLayout columns = field(menu, "columns");
            int last = 0, visible = 0;
            for (int i = 0; i < columns.getChildCount(); i++) {
                View col = columns.getChildAt(i);
                if (col.getVisibility() == View.GONE) continue;
                ++visible;
                check(col.getLeft() >= last && col.getRight() <= columns.getWidth(), "column alignment");
                last = col.getRight();
            }
            check(visible == count, "column count");
            checkText(menu, "directory " + count);
            FrameLayout tabs = field(menu, "tabs");
            int activeTabs = 0;
            for (int i = 0; i < tabs.getChildCount(); ++i) {
                TextView tab = (TextView) tabs.getChildAt(i);
                if (tab.isActivated()) {
                    activeTabs++;
                    check(tab.getLineCount() == 1, "active tab must fit on one line");
                    check(tabs.getWidth() - tab.getX() - tab.getWidth() >= ui.dp(1), "active tab right inset");
                    check(tab.getPaddingRight() >= ui.dp(6), "active label right padding");
                }
                check(tab.getWidth() > 0 && tab.getX() >= 0 && tab.getX() + tab.getWidth() <= tabs.getWidth() + 1,
                        "tab bounds");
                for (int j = 0; j < i; ++j) {
                    View other = tabs.getChildAt(j);
                    check(other.getX() + other.getWidth() <= tab.getX() || tab.getX() + tab.getWidth() <= other.getX(),
                            "tab overlap");
                }
            }
            check(activeTabs == 1, "one current directory tab");
        }
    }

    private void matrix(int w, int h, int dpi, String locale) throws Exception {
        LiveActivity ui = Robolectric.buildActivity(LiveActivity.class).get();
        SharedPreferences prefs = ui.getSharedPreferences("appearance",0);
        prefs.edit().clear().putString("language",locale).apply();
        InterfaceLanguage language = new InterfaceLanguage(ui.getBaseContext());
        set(ui, "language", language);
        DisplayMetrics dm = ui.getBaseContext().getResources().getDisplayMetrics();
        assertTrue(ui.interfaceLocale().toLanguageTag(), ui.interfaceLocale().toLanguageTag().startsWith(locale));
        assertEquals(w, dm.widthPixels);
        assertEquals(h, dm.heightPixels);
        assertEquals(dpi, dm.densityDpi);
        FrameLayout root = new FrameLayout(ui);
        FrameLayout stage = new FrameLayout(ui);
        root.addView(stage, new FrameLayout.LayoutParams(-1,-1));
        set(ui, "rootContainer", root);
        set(ui, "guideMenu", new GuideMenu(ui, null, null));
        ui.panelController.installMenuViews(root);
        ui.overlays.installPlaybackOverlays(root);
        ui.setContentView(root);
        ui.generalSettings(0);
        int index = 0;
        for (InterfaceSize size : InterfaceSize.values()) {
            profile = locale + " " + dpi + " " + size;
            assertEquals(size, InterfaceSize.read(prefs));
            assertEquals(size.label, new InterfaceLanguage(ui.getBaseContext()).sizeLabel());
            assertEquals((w / 1920) * new int[]{320,288,320,368,416,464}[index++],
                    ui.getResources().getDisplayMetrics().densityDpi);
            settings(ui, root, w, h, "general");
            assertSame(stage, root.getChildAt(0));
            assertEquals(w, stage.getWidth());
            assertEquals(h, stage.getHeight());
            TextView caption = new TextView(ui);
            new CaptionStyle(ui).apply(caption, h);
            assertEquals(h * .044f, caption.getTextSize(), .1f);
            List<String> labels = field(ui, "labels");
            int row = labels.indexOf(ui.getString(R.string.interface_size) + "  ·  " + ui.getString(size.label));
            assertTrue(row >= 0);
            if (size != InterfaceSize.AUTO) check(ui.focusedRow() == row, "lost size row");
            ui.channelSettings(0);
            settings(ui, root, w, h, "channels");
            ListView details = field(ui, "list");
            LinearLayout first = (LinearLayout) details.getAdapter().getView(0, null, details);
            TextView subtitle = (TextView) ((LinearLayout) first.getChildAt(0)).getChildAt(1);
            assertEquals(12.5f * ui.getResources().getDisplayMetrics().density, subtitle.getTextSize(), .1f);
            if (size == InterfaceSize.AUTO) {
                int panel = ((View)field(ui, "panel")).getWidth();
                System.out.println(profile + " panel=" + panel + " descriptionPx=" + subtitle.getTextSize());
                assertEquals(Math.round(w * .54f), panel);
            }
            ui.programmeSettings(0);
            settings(ui, root, w, h, "programmes");
            ui.settings(1);
            settings(ui, root, w, h, "settings");
            ListView main = field(ui, "list");
            assertTrue(main.performItemClick(main.getSelectedView(), 1, 1));
            settings(ui, root, w, h, "playback");
            assertEquals(ui.getString(R.string.channel_navigation), main.getItemAtPosition(0));
            assertTrue(main.performItemClick(null, 0, 0));
            settings(ui, root, w, h, "channel navigation");
            int nav = -1;
            for (int i = 0; i < main.getCount(); ++i) {
                if (main.getItemAtPosition(i).toString().startsWith(ui.getString(R.string.nav_style))) nav = i;
            }
            check(nav >= 0, "channel menu style missing");
            assertTrue(main.performItemClick(null, nav, nav));
            settings(ui, root, w, h, "channel styles");
            assertEquals(4, main.getCount());
            assertTrue(main.performItemClick(null, 1, 1));
            assertEquals("1", ui.channelMenuColumns());
            assertFalse(main.getAdapter().isEnabled(3));
            assertFalse(main.getAdapter().isEnabled(4));
            assertTrue(main.performItemClick(null, nav, nav));
            assertTrue(main.performItemClick(null, 3, 3));
            assertEquals("3", ui.channelMenuColumns());
            assertTrue(main.getAdapter().isEnabled(3));
            assertTrue(main.getAdapter().isEnabled(4));
            ui.settings(SettingsRail.Section.CAPTIONS.ordinal());
            settings(ui, root, w, h, "caption entry");
            assertEquals(SettingsRail.Section.values().length, main.getCount());
            hud(ui, w, h);
            directory(ui, root, w, h, prefs);
            ui.generalSettings(row);
            layout(root,w,h);
            ListView list = field(ui, "list");
            assertTrue(list.performItemClick(list.getSelectedView(), row, row));
        }
        assertEquals(InterfaceSize.AUTO, InterfaceSize.read(prefs));
        assertEquals(dpi, dm.densityDpi);
        prefs.edit().putString("minimal_mode", "single").apply();
        ui.generalSettings(0);
        List<String> simple = field(ui,"labels");
        assertTrue(simple.contains(ui.getString(R.string.interface_size) + "  ·  " + ui.getString(R.string.interface_size_auto)));
    }

    @Test public void dimensions() throws Exception {
        for (String locale : List.of("zh-Hans", "en", "de", "fr", "zh-Hant", "es", "it", "ja", "ko")) {
            RuntimeEnvironment.setQualifiers("w1280dp-h720dp-land-television-hdpi");
            matrix(1920,1080,240,locale);
            RuntimeEnvironment.setQualifiers("w960dp-h540dp-land-television-xhdpi");
            matrix(1920,1080,320,locale);
            RuntimeEnvironment.setQualifiers("w960dp-h540dp-land-television-xxxhdpi");
            matrix(3840,2160,640,locale);
        }
        System.out.println("Texts measured " + measured + ", issues " + failures.size());
        assertTrue(failures.stream().limit(5).toList().toString(), failures.isEmpty());
    }
}
