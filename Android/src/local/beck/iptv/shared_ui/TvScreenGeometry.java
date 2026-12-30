package local.beck.iptv;

/** Screen coordinates are in physical window pixels, never scaled control units. */
final class TvScreenGeometry {
    private TvScreenGeometry() {}

    static int edge(int width, int height, int safeInset) {
        return Math.max(Math.round(Math.min(width, height) * .10f), safeInset);
    }

    static int unconsumed(int excluded, int start, int end) {
        return excluded >= start + end ? 0 : Math.max(start, end);
    }

    static int buttonsWidth(int count, int slot, int padding, int spacing) {
        return count == 0 ? 0 : count * slot + (count - 1) * spacing - 2 * padding;
    }

    static int cardWidth(int contentWidth, int preferred, int occupied, int gap) {
        int available = contentWidth - occupied - (occupied > 0 ? gap : 0);
        return Math.min(preferred, Math.max(0, available));
    }
}
