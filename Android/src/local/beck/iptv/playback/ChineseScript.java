package local.beck.iptv;

import android.content.res.AssetManager;
import java.nio.charset.StandardCharsets;

final class ChineseScript {
    private ChineseScript() {}

    static java.util.function.UnaryOperator<String> convert(AssetManager assets, String language)
            throws java.io.IOException {
        if (!language.startsWith("zh-")) return text -> text;
        boolean simplified = "zh-Hans".equals(language);
        if (android.os.Build.VERSION.SDK_INT >= 29) {
            String id = simplified ? "Traditional-Simplified" : "Simplified-Traditional";
            try { return android.icu.text.Transliterator.getInstance(id)::transliterate; }
            catch (IllegalArgumentException unavailable) { /* Use the offline character table. */ }
        }
        // On older Android TVs only the first mapping is available for ambiguous characters.
        String file = simplified ? "TSCharacters.txt" : "STCharacters.txt";
        android.util.SparseIntArray table = new android.util.SparseIntArray(4500);
        try (java.io.BufferedReader input = new java.io.BufferedReader(
                new java.io.InputStreamReader(assets.open(file), StandardCharsets.UTF_8))) {
            String row;
            while ((row = input.readLine()) != null) {
                int split = row.indexOf('\t');
                if (split > 0 && split + 1 < row.length())
                    table.put(row.codePointAt(0), row.codePointAt(split + 1));
            }
        }
        return text -> {
            StringBuilder out = new StringBuilder();
            for (int i = 0; i < text.length();) {
                int c = text.codePointAt(i);
                out.appendCodePoint(table.get(c, c));
                i += Character.charCount(c);
            }
            return out.toString();
        };
    }
}
