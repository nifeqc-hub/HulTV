package local.beck.iptv;

import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;

/** Pixel geometry for one captured frame. All positions are physical, including in RTL locales. */
final class SnapshotLayout {
    record Rect(int left, int top, int right, int bottom) {
        int width() { return right - left; }
        int height() { return bottom - top; }
        int cx() { return (left + right) / 2; }
        int cy() { return (top + bottom) / 2; }
        boolean sameRegion(Rect other) {
            int w = Math.max(0, Math.min(right, other.right) - Math.max(left, other.left));
            int h = Math.max(0, Math.min(bottom, other.bottom) - Math.max(top, other.top));
            return w * h >= 0.6f * Math.min(width() * height(), other.width() * other.height());
        }
    }

    record Label(String text, Rect source) {}
    record Lane(int left, int right, int maxWidth) {}

    private final int width, height;
    private final float scale;
    private final Rect safe;
    private final int gap;
    private final List<Label> labels = new ArrayList<>();
    private final List<Rect> placed = new ArrayList<>();

    SnapshotLayout(int width, int height) {
        this.width = width;
        this.height = height;
        scale = Math.min(width / 1920f, height / 1080f);
        safe = new Rect(px(48), px(32), width - px(48), height - px(32));
        gap = px(10);
    }

    int px(int units) { return Math.round(units * scale); }

    int fontSize(Label label) {
        return Math.max(px(32), Math.min(px(44), Math.round(label.source.height() * 0.78f)));
    }

    // Cover the original lettering, while limiting the influence of tall OCR regions.
    int minWidth(Label label, Lane lane) {
        int width = label.source.width();
        int extra = Math.max(px(28), Math.min(px(56), Math.round(width * 0.12f)));
        return Math.min(lane.maxWidth, width + extra);
    }

    int minHeight(Label label) {
        return Math.min(label.source.height(), px(76)) + px(10);
    }

    private static String compact(String text) {
        return text == null ? "" : text.replaceAll("[\\s\\p{Z}]+", " ").trim();
    }

    static String translatedText(String original, String result) {
        String text = compact(result);
        return text.equalsIgnoreCase(compact(original)) ? "" : text;
    }

    void add(String text, float x, float y, float w, float h) {
        Rect source = new Rect(Math.round(x * width), Math.round(y * height),
                Math.round((x + w) * width), Math.round((y + h) * height));
        if (text.isEmpty() || source.width() <= 0 || source.height() <= 0) return;
        for (Label prior : labels) {
            if (prior.text.equalsIgnoreCase(text) && source.sameRegion(prior.source)) return;
        }
        labels.add(new Label(text, source));
    }

    List<Label> readingOrder() {
        labels.sort(Comparator.comparingInt((Label item) -> item.source.cy()).thenComparingInt(item -> item.source.cx()));
        return labels;
    }

    // Divide the gap between neighbouring OCR boxes on a row before measuring translated text.
    Lane lane(Label label) {
        Rect source = label.source;
        int left = safe.left, right = safe.right;
        for (Label other : labels) {
            Rect next = other.source;
            if (Math.abs(source.cy() - next.cy()) > 0.6f * Math.max(source.height(), next.height())) continue;
            if (next.right <= source.left) left = Math.max(left, (next.right + source.left + gap + 1) / 2);
            if (next.left >= source.right) right = Math.min(right, (source.right + next.left - gap) / 2);
        }
        int minimum = Math.min(px(160), safe.width());
        if (right - left < minimum) {
            left = Math.max(safe.left, Math.min(safe.right - minimum, source.cx() - minimum / 2));
            right = left + minimum;
        }
        return new Lane(left, right, Math.min(right - left, Math.round(width * 0.75f)));
    }

    // First try the original column, then the free edges of all previously measured labels.
    Rect place(Label label, Lane lane, int w, int h) {
        if (w <= 0 || h <= 0 || w > lane.maxWidth || h > safe.height()) return null;
        int x = Math.max(lane.left, Math.min(lane.right - w, label.source.cx() - w / 2));
        int y = Math.max(safe.top, Math.min(safe.bottom - h, label.source.cy() - h / 2));
        List<Integer> xs = new ArrayList<>(), ys = new ArrayList<>();
        xs.add(x);
        ys.add(y);
        for (Rect prior : placed) {
            xs.add(prior.left - gap - w);
            xs.add(prior.right + gap);
            ys.add(prior.top - gap - h);
            ys.add(prior.bottom + gap);
        }
        xs.sort(Comparator.comparingInt(left -> Math.abs(left - x)));
        ys.sort(Comparator.comparingInt(top -> Math.abs(top - y)));
        for (int left : xs) {
            if (left < lane.left || left + w > lane.right) continue;
            for (int top : ys) {
                if (top < safe.top || top + h > safe.bottom) continue;
                Rect candidate = new Rect(left, top, left + w, top + h);
                if (available(candidate)) {
                    placed.add(candidate);
                    return candidate;
                }
            }
        }
        return null;
    }

    private boolean available(Rect box) {
        for (Rect prior : placed) {
            if (box.left < prior.right + gap && box.right + gap > prior.left
                    && box.top < prior.bottom + gap && box.bottom + gap > prior.top) return false;
        }
        return true;
    }
}
