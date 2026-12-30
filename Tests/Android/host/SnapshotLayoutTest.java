package local.beck.iptv;

import java.util.ArrayList;
import java.util.List;

// Host-only. Feed measured-size equivalents into the placement logic, without Android or a player.
public final class SnapshotLayoutTest {
    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static void checkLayout(int width, int height) {
        SnapshotLayout layout = new SnapshotLayout(width, height);
        layout.add("Channel", .41f, .054f, .18f, .08f);
        layout.add("Sign in", .29f, .675f, .09f, .042f);
        layout.add("Sign in", .291f, .676f, .09f, .042f);
        layout.add("TV", .64f, .263f, .09f, .04f);
        layout.add("Web", .28f, .26f, .13f, .04f);
        layout.add("Help", .62f, .68f, .13f, .05f);
        layout.add("Additional information", .23f, .659f, .20f, .04f);
        layout.add("Sign in", .64f, .95f, .09f, .04f);
        List<SnapshotLayout.Label> labels = layout.readingOrder();
        check(labels.size() == 7, "Only overlapping duplicates should be removed");
        List<SnapshotLayout.Rect> placed = new ArrayList<>();
        int gap = layout.px(10);
        for (SnapshotLayout.Label label : labels) {
            int font = layout.fontSize(label);
            check(font >= layout.px(32) && font <= layout.px(44), "font limit");
            SnapshotLayout.Lane lane = layout.lane(label);
            int measuredWidth = Math.max(layout.minWidth(label, lane),
                    Math.min(lane.maxWidth(), layout.px(28) + font * label.text().length()));
            int measuredHeight = Math.max(layout.minHeight(label),
                    layout.px(label.text().startsWith("Additional") ? 98 : 62));
            SnapshotLayout.Rect box = layout.place(label, lane, measuredWidth, measuredHeight);
            check(box != null && box.height() == measuredHeight && box.width() == measuredWidth, "measurement changed");
            check(box.left() >= layout.px(48) && box.right() <= width - layout.px(48)
                    && box.top() >= layout.px(32) && box.bottom() <= height - layout.px(32), "outside safe area");
            if (label.text().equals("Channel")) check(Math.abs(box.cx() - width / 2) <= 1, "title offset");
            if (label.text().equals("Web")) check(box.right() < width / 2, "left column");
            if (label.text().equals("TV")) check(box.left() > width / 2, "right column");
            for (SnapshotLayout.Rect previous : placed) {
                check(box.right() + gap <= previous.left() || previous.right() + gap <= box.left()
                        || box.bottom() + gap <= previous.top() || previous.bottom() + gap <= box.top(), "overlap");
            }
            placed.add(box);
        }

        SnapshotLayout cover = new SnapshotLayout(width, height);
        cover.add("OK", .24f, .15f, .52f, .045f);
        cover.add("Medium", .41f, .32f, .18f, .04f);
        cover.add("A", .12f, .28f, .04f, .70f);
        cover.add("Long title", .05f, .82f, .90f, .04f);
        for (SnapshotLayout.Label label : cover.readingOrder()) {
            SnapshotLayout.Lane lane = cover.lane(label);
            int minWidth = cover.minWidth(label, lane);
            int minHeight = cover.minHeight(label);
            if (label.text().equals("OK")) {
                SnapshotLayout.Rect box = cover.place(label, lane, minWidth, minHeight);
                check(box != null && box.width() == label.source().width() + cover.px(56)
                        && box.height() == label.source().height() + cover.px(10), "original lettering exposed");
                check(box.left() < label.source().left() && box.right() > label.source().right(), "side coverage");
            } else if (label.text().equals("Medium")) {
                check(minWidth == label.source().width() + Math.round(label.source().width() * .12f), "proportional cover");
            } else if (label.text().equals("A")) {
                check(minWidth == label.source().width() + cover.px(28), "short label cover");
                check(minHeight == cover.px(76) + cover.px(10), "tall OCR region stretched label");
            } else {
                check(minWidth == lane.maxWidth() && minWidth == Math.round(width * .75f), "long title limit");
            }
        }

        SnapshotLayout edge = new SnapshotLayout(width, height);
        edge.add("Left", .82f, .5f, .06f, .04f);
        edge.add("Right", .89f, .5f, .10f, .04f);
        SnapshotLayout.Rect prior = null;
        for (SnapshotLayout.Label label : edge.readingOrder()) {
            SnapshotLayout.Lane lane = edge.lane(label);
            SnapshotLayout.Rect box = edge.place(label, lane, lane.maxWidth(), edge.px(104));
            check(box != null && box.right() <= width - edge.px(48), "narrow edge lane");
            check(prior == null || prior.right() + gap <= box.left() || prior.bottom() + gap <= box.top()
                    || box.bottom() + gap <= prior.top(), "narrow edge collision");
            prior = box;
        }

        SnapshotLayout crowded = new SnapshotLayout(width, height);
        for (int i = 0; i < 10; i++) crowded.add("long " + i, .4f, .94f, .2f, .05f);
        int previousTop = height;
        for (SnapshotLayout.Label label : crowded.readingOrder()) {
            SnapshotLayout.Lane lane = crowded.lane(label);
            SnapshotLayout.Rect box = crowded.place(label, lane, lane.maxWidth(), crowded.px(110));
            if (box == null) continue;
            check(box.top() >= crowded.px(32) && box.bottom() + gap <= previousTop, "bottom-edge overlap");
            previousTop = box.top();
        }
        check(previousTop < height / 4, "no upward fallback");
        System.out.println("PASS " + width + "x" + height + " source coverage, height cap, columns, duplicates and edge collisions");
    }

    public static void main(String[] args) {
        check(SnapshotLayout.translatedText("Source", null).isEmpty(), "null result");
        check(SnapshotLayout.translatedText("Source", " \t ").isEmpty(), "empty result");
        check(SnapshotLayout.translatedText("Sign  in", "  sign\nin ").isEmpty(), "source echo");
        check(SnapshotLayout.translatedText("Source", " Part\n\u3000two ").equals("Part two"), "line breaks");
        checkLayout(1280, 720);
        checkLayout(1920, 1080);
        checkLayout(3840, 2160);
        checkLayout(1440, 1080);
    }
}
