package local.beck.iptv;

import java.nio.file.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import org.json.*;

// Shared by the probe APK and the host JNI test.
public final class CapacityProbe {
    private ChannelDirectory directory;
    private final List<Long> timings = new ArrayList<>();

    private static String read(Path file) throws Exception {
        return new String(Files.readAllBytes(file), StandardCharsets.UTF_8);
    }

    private void run(Core core, Path root, JSONObject step) throws Exception {
        JSONObject request = step.getJSONObject("request");
        String expected = step.optString("expected");
        boolean guide = request.has("file");
        if (guide) request.put("file", root.resolve(request.getString("file")).toString());
        if (request.has("playlist")) {
            request.put("text", read(root.resolve((String)request.remove("playlist"))));
        }
        long begin = System.nanoTime();
        JSONObject reply;
        try { reply = guide ? core.importGuide(request, () -> true) : core.send(request); }
        catch (IllegalStateException error) {
            if (expected.equals(error.getMessage())) return;
            throw error;
        }
        if (reply.has("channels")) {
            int lines = expected.equals("directory 1") ? 1 : 2;
            directory = new ChannelDirectory(reply);
            JSONArray channels = reply.getJSONArray("channels");
            if (channels.length() != 6000 || reply.getJSONArray("raw_channels").length() != 6000 * lines
                    || directory.locations.size() != (lines + 1) * 6000) throw new AssertionError("directory");
            for (int i = 0; i < channels.length(); i++)
                if (channels.getJSONObject(i).getInt("line_count") != lines) throw new AssertionError("lines");
        } else if (guide) {
            if (!expected.equals("revision " + reply.getJSONObject("guide_feed").getLong("revision")))
                throw new AssertionError("revision");
        } else if (reply.has("guide_page")) {
            JSONObject page = reply.getJSONObject("guide_page");
            JSONArray wanted = step.getJSONArray("expected");
            JSONArray rows = page.getJSONArray("programmes");
            if (page.getInt("offset") != request.optInt("offset") || page.getInt("total") != wanted.getInt(0) || page.getBoolean("truncated") != wanted.getBoolean(1)
                    || page.getLong("reference") != wanted.getLong(2) || rows.length() != 50)
                throw new AssertionError("page " + wanted + " got " + page.getInt("total"));
            for (int i = 0; i < rows.length(); i++) {
                JSONObject row = rows.getJSONObject(i);
                if (!row.getBoolean("live") || !row.getString("title").startsWith("节目 " + wanted.getLong(2) + " "))
                    throw new AssertionError("airing");
            }
            if (request.getString("kind").equals("advanceProgrammes")) timings.add(System.nanoTime() - begin);
        } else if (!expected.equals("close") && !expected.equals("trim")) throw new AssertionError("missing result");
    }

    public static void main(String[] args) throws Exception {
        System.out.println(measure(Paths.get(args[0]).toAbsolutePath(), Paths.get(System.getProperty("java.io.tmpdir"))));
    }

    static String measure(Path root, Path cache) throws Exception {
        JSONArray cases = new JSONArray(read(root.resolve("cases.json")));
        CapacityProbe probe = new CapacityProbe();
        Path dir = Files.createTempDirectory(cache, "iptv-capacity");
        long begin = System.nanoTime();
        try (Core core = new Core(dir.resolve("test.sqlite").toString())) {
            for (int i = 0; i < cases.length(); i++) {
                try { probe.run(core, root, cases.getJSONObject(i)); }
                catch (Exception | AssertionError e) { throw new AssertionError("step " + (i + 1), e); }
            }
            if (probe.timings.size() != 71) throw new AssertionError("incomplete");
            Collections.sort(probe.timings);
            return String.format(Locale.ROOT, "PASS %d steps, %d ms, tick p95 %d us", cases.length(),
                    (System.nanoTime()-begin)/1000000, probe.timings.get(67)/1000);
        } finally {
            try (DirectoryStream<Path> files = Files.newDirectoryStream(dir)) {
                for (Path file : files) Files.delete(file);
            }
            Files.delete(dir);
        }
    }
}
