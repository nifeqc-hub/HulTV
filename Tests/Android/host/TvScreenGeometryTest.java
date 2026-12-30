package local.beck.iptv;

/** JVM-only layout checks. Run with TvScreenGeometry.java, without an Android runtime. */
public final class TvScreenGeometryTest {
    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static void physicalSizes() {
        int cases = 0;
        for (int diagonal : new int[] {45, 55, 65, 75, 85, 100}) {
            double heightCm = diagonal * 2.54 * 9 / Math.hypot(16, 9);
            double previousEdge = 0;
            double[] previousDiameters = new double[3];
            for (int height : new int[] {1080, 2160}) {
                int width = height * 16 / 9;
                double cmPerPixel = heightCm / height;
                double edge = TvScreenGeometry.edge(width, height, 0) * cmPerPixel;
                check(Math.abs(edge - heightCm * .10) < 1e-9, "physical edge");
                if (height == 2160) check(Math.abs(edge - previousEdge) < 1e-9, "resolution edge");
                previousEdge = edge;
                int i = 0;
                for (float size : new float[] {.9f, 1f, 1.45f}) {
                    float d = Math.round(160 * (height / 540f) * size) / 160f;
                    int diameter = TvScreenGeometry.buttonsWidth(1, Math.round(64 * d),
                            Math.round(4 * d), Math.round(16 * d));
                    double diameterCm = diameter * cmPerPixel;
                    // The slot and both transparent padding edges can each round by half a pixel.
                    double expected = heightCm * 56 * size / 540;
                    check(Math.abs(diameterCm - expected) <= 1.5 * cmPerPixel, "physical button");
                    if (height == 2160) {
                        check(Math.abs(previousDiameters[i] - diameterCm) <= 1.5 * heightCm / 1080,
                                "resolution button");
                    }
                    previousDiameters[i++] = diameterCm;
                }
                System.out.printf(java.util.Locale.ROOT,
                        "%din %dx%d edge %.2f cm, visible button compact/standard/huge %.2f/%.2f/%.2f cm%n",
                        diagonal, width, height, edge, previousDiameters[0], previousDiameters[1], previousDiameters[2]);
                ++cases;
            }
        }
        check(cases == 12, "physical size matrix");
    }

    public static void main(String[] args) {
        physicalSizes();
        check(TvScreenGeometry.unconsumed(0, 140, 32) == 140, "asymmetric safe area");
        check(TvScreenGeometry.unconsumed(172, 140, 32) == 0, "already inset");
        check(TvScreenGeometry.edge(1920, 1080, 140) == 140, "large safe area");
        check(TvScreenGeometry.edge(1920, 1080, 80) == 108, "ordinary safe area");
        int cases = 0;
        for (int h : new int[] {720, 1080, 2160}) {
            int w = h * 16 / 9;
            int edge = TvScreenGeometry.edge(w, h, 0);
            check(edge == h / 10, "uniform edge");
            int inner = w - 2 * edge;
            for (float size : new float[] {.9f, 1f, 1.1f, 1.15f, 1.2f, 1.3f, 1.45f}) {
                float d = Math.round(160 * (h / 540f) * size) / 160f;
                int slot = Math.round(64 * d), gap = Math.round(16 * d);
                int pad = Math.round(4 * d), extra = 2 * Math.round(6 * d);
                int preferred = Math.round(400 * d) - extra;
                int previous = preferred;
                for (int count = 0; count <= 4; ++count) {
                    int controls = TvScreenGeometry.buttonsWidth(count, slot, pad, gap);
                    int guide = TvScreenGeometry.cardWidth(inner, preferred, controls, gap);
                    check(guide > 0 && guide <= previous, "summary bounds");
                    check(count != 0 || guide == preferred, "hidden controls");
                    check(count != 4 || size != 1.45f || guide < previous, "fourth button");
                    check(controls + (count == 0 ? 0 : gap) + guide <= inner, "button clearance");
                    check(controls + (slot - 2 * pad) * .04f + guide * 1.025f < inner,
                            "clearance during focus transfer");
                    if (count == 4 && h >= 1080) {
                        // Compare both programme columns against the previous four-button layout.
                        int oldWidth = Math.min(preferred,
                                w - 2 * Math.round(32 * d) - Math.round(320 * d) - extra);
                        int padding = 2 * Math.round(16 * d) + 2 * Math.round(12 * d) + Math.round(d);
                        int column = (guide - padding) / 2;
                        check(column >= (oldWidth - padding) / 2, "programme title width regression");
                        if (size == 1.45f) {
                            System.out.printf("%dp four controls, huge title column %d -> %d px%n",
                                    h, (oldWidth - padding) / 2, column);
                        }
                    }
                    previous = guide;
                    ++cases;
                }
            }
        }
        System.out.println("TV screen geometry passed: " + cases + " layouts");
    }
}
