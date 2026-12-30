package local.beck.iptv;

import android.animation.ValueAnimator;
import android.graphics.Typeface;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.TextView;
import org.json.JSONArray;
import org.json.JSONObject;

/** Frameless channel name and the programme lookup for the playback HUD. */
final class ChannelEntryOverlay extends FrameLayout {
    private final LiveActivity ui;
    private final Handler clock = new Handler(Looper.getMainLooper());
    private final TextView channel;
    private final Runnable expire = this::fade;
    private final Runnable fetch = this::fetchProgramme;
    private String guideChannel;
    private volatile long generation;
    private boolean dismissed, playing, guideAvailable;
    private long delayMs;

    ChannelEntryOverlay(LiveActivity ui) {
        super(ui);
        this.ui = ui;
        setVisibility(GONE);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        channel = new TextView(ui);
        channel.setTextSize(27);
        channel.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
        channel.setTextColor(0xffffffff);
        channel.setIncludeFontPadding(false);
        channel.setEllipsize(TextUtils.TruncateAt.END);
        channel.setMaxWidth(Math.min(ui.dp(420), Math.round(ui.viewportWidth() * 0.48f)));
        channel.setMaxLines(1);
        channel.setGravity(Gravity.END);
        channel.setShadowLayer(ui.dp(5), 0, ui.dp(1), 0xe0000000);
        LayoutParams top = new LayoutParams(-2, -2, Gravity.END | Gravity.TOP);
        addView(channel, top);
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int edge = TvScreenInsets.edge(this, MeasureSpec.getSize(widthSpec), MeasureSpec.getSize(heightSpec));
        LayoutParams top = (LayoutParams) channel.getLayoutParams();
        top.setMargins(edge, edge, edge, edge);
        super.onMeasure(widthSpec, heightSpec);
    }

    void open(String name, String id, boolean canReadGuide) {
        clear();
        guideChannel = id;
        if (name == null || name.isEmpty()) return;
        guideAvailable = canReadGuide;
        channel.setText(LiveActivity.channelBadgeTitle(name));
        setAlpha(1f);
        setVisibility(VISIBLE);
        requestProgramme();
    }

    void guideReady(String id, String name) {
        if (dismissed || guideChannel == null || guideAvailable && guideChannel.equals(id)) return;
        guideChannel = id;
        guideAvailable = true;
        if (getVisibility() != VISIBLE && !playing && name != null && !name.isEmpty()) {
            channel.setText(LiveActivity.channelBadgeTitle(name));
            setAlpha(1f);
            setVisibility(VISIBLE);
        }
        requestProgramme();
    }

    void update(boolean hasPicture, boolean showWaiting, long playbackDelayMs) {
        if (guideChannel == null) return;
        delayMs = playbackDelayMs;
        if (playing == hasPicture) return;
        if (!hasPicture && !showWaiting) return;
        playing = hasPicture;
        clock.removeCallbacks(expire);
        if (hasPicture) {
            if (!dismissed && isShown()) {
                clock.postDelayed(expire, 3000);
                requestProgramme();
            }
        } else {
            dismissed = false;
            animate().cancel();
            setAlpha(1f);
            setVisibility(VISIBLE);
            requestProgramme();
        }
    }

    void dismiss() {
        if (dismissed) return;
        dismissed = true;
        fade();
    }

    void clear() {
        dismissed = false;
        playing = false;
        guideAvailable = false;
        guideChannel = null;
        delayMs = 0;
        cancelPending();
        animate().cancel();
        setVisibility(GONE);
    }

    private void fade() {
        cancelPending();
        if (getVisibility() != VISIBLE) return;
        animate().cancel();
        if (ValueAnimator.areAnimatorsEnabled()) {
            animate().alpha(0f).setDuration(180).withEndAction(() -> setVisibility(GONE)).start();
        } else setVisibility(GONE);
    }

    private void cancelPending() {
        generation++;
        clock.removeCallbacks(expire);
        clock.removeCallbacks(fetch);
    }

    private void requestProgramme() {
        generation++;
        clock.removeCallbacks(fetch);
        if (guideAvailable && guideChannel != null) clock.postDelayed(fetch, 70);
    }

    private void fetchProgramme() {
        long ticket = generation;
        String id = guideChannel;
        long delay = playing ? delayMs : 0;
        long now = (System.currentTimeMillis() - delay) / 1000;
        ui.programmeJob(() -> {
            if (ticket != generation) return;
            JSONObject schedule = ui.channelEntryGuide(id, now);
            clock.post(() -> {
                if (ticket != generation || !isShown()) return;
                JSONArray rows = schedule == null ? null : schedule.optJSONArray("rows");
                long current = schedule == null ? -1 : schedule.optLong("current", -1);
                JSONObject airing = null;
                for (int i = 0; rows != null && i < rows.length(); i++) {
                    JSONObject row = rows.optJSONObject(i);
                    if (row != null && row.optLong("id", -2) == current) {
                        airing = row;
                        break;
                    }
                }
                String title = airing == null ? "" : airing.optString("title");
                ui.updateHudProgram(title.trim().isEmpty() ? null : new PlaybackHudView.ProgramInfo(title));
                long next = schedule == null ? 0 : schedule.optLong("wake_at");
                if (next > now) {
                    clock.postDelayed(fetch, Math.max(0L, next * 1000 + delay - System.currentTimeMillis()));
                }
            });
        });
    }

}
