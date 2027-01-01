package local.beck.iptv;

import android.app.AlertDialog;
import android.graphics.Bitmap;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.NetworkInterface;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.Collections;
import java.util.Enumeration;
import java.util.List;
import java.util.Locale;
import java.util.function.Consumer;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Ephemeral LAN HTTP + QR input relay so any Android TV text entry dialog can be
 * filled directly from a phone browser without typing on the TV remote.
 */
final class PhoneInputRelay {
    private static final int MAX_BODY_BYTES = 64 * 1024;
    private static final int SOCKET_TIMEOUT_MS = 10_000;

    static final class Field {
        final String label;
        final EditText input;
        final boolean secret;

        Field(String label, EditText input, boolean secret) {
            this.label = label == null ? "" : label;
            this.input = input;
            this.secret = secret;
        }
    }

    static final class Session implements AutoCloseable {
        final String url;
        private final ServerSocket server;
        private volatile boolean closed;

        private Session(String url, ServerSocket server) {
            this.url = url;
            this.server = server;
        }

        View createQrColumn(LiveActivity ui) {
            LinearLayout col = new LinearLayout(ui);
            col.setOrientation(LinearLayout.VERTICAL);
            col.setGravity(Gravity.CENTER_HORIZONTAL);
            col.setFocusable(false);

            FrameLayout qrCard = new FrameLayout(ui);
            GradientDrawable cardBg = new GradientDrawable();
            cardBg.setColor(0xFFFFFFFF);
            cardBg.setCornerRadius(ui.dp(12));
            qrCard.setBackground(cardBg);
            int pad = ui.dp(8);
            qrCard.setPadding(pad, pad, pad, pad);

            int qrPx = ui.dp(128);
            ImageView qrView = new ImageView(ui);
            Bitmap bmp = SourceTransferDialog.QrCode.render(url, qrPx);
            if (bmp != null) qrView.setImageBitmap(bmp);
            qrCard.addView(qrView, new FrameLayout.LayoutParams(qrPx, qrPx));
            col.addView(qrCard, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

            TextView caption = new TextView(ui);
            caption.setText(R.string.phone_input_scan);
            caption.setTextSize(12f);
            caption.setTextColor(MenuMaterial.secondaryInk(ui));
            caption.setGravity(Gravity.CENTER_HORIZONTAL);
            caption.setMaxLines(2);
            caption.setEllipsize(TextUtils.TruncateAt.END);
            LinearLayout.LayoutParams capLp = new LinearLayout.LayoutParams(
                    ui.dp(144), ViewGroup.LayoutParams.WRAP_CONTENT);
            capLp.topMargin = ui.dp(8);
            col.addView(caption, capLp);
            return col;
        }

        void bindDismiss(AlertDialog dialog) {
            dialog.setOnDismissListener(d -> close());
        }

        @Override public void close() {
            if (closed) return;
            closed = true;
            try { server.close(); } catch (IOException ignored) {}
        }
    }

    private PhoneInputRelay() {}

    static Session start(LiveActivity ui, String title, List<Field> fields, Consumer<List<String>> onValues) {
        String ip = detectLanIpv4();
        if (ip == null || fields == null || fields.isEmpty()) return null;
        String template = loadTemplate(ui);
        if (template == null) return null;

        byte[] rawToken = new byte[16];
        new SecureRandom().nextBytes(rawToken);
        StringBuilder tok = new StringBuilder(32);
        for (byte b : rawToken) tok.append(String.format(Locale.ROOT, "%02x", b & 0xff));
        final String token = tok.toString();

        final String html;
        try {
            JSONObject cfg = new JSONObject();
            cfg.put("title", title == null ? "" : title);
            cfg.put("submit", ui.getString(R.string.phone_input_send));
            cfg.put("sent", ui.getString(R.string.phone_input_sent));
            cfg.put("failed", ui.getString(R.string.phone_input_failed));
            cfg.put("note", ui.getString(R.string.phone_input_note));
            cfg.put("token", token);
            JSONArray arr = new JSONArray();
            for (Field f : fields) {
                JSONObject item = new JSONObject();
                String hint = f.input != null && f.input.getHint() != null ? f.input.getHint().toString() : f.label;
                String val = (!f.secret && f.input != null) ? f.input.getText().toString() : "";
                item.put("label", f.label.isEmpty() ? hint : f.label);
                item.put("placeholder", hint);
                item.put("value", val);
                item.put("secret", f.secret);
                arr.put(item);
            }
            cfg.put("fields", arr);
            String safeJson = cfg.toString()
                    .replace("<", "\\u003c")
                    .replace(">", "\\u003e")
                    .replace("&", "\\u0026");
            html = template.replace("__CONFIG_JSON__", safeJson);
        } catch (Exception e) {
            return null;
        }

        final ServerSocket server;
        try {
            server = new ServerSocket(0);
        } catch (IOException e) {
            return null;
        }
        String url = "http://" + ip + ":" + server.getLocalPort() + "/" + token;
        Session session = new Session(url, server);

        Thread thread = new Thread(() -> serveLoop(ui, session, server, token, html, onValues), "iptv-phone-input");
        thread.setDaemon(true);
        thread.start();
        return session;
    }

    static View compose(LiveActivity ui, View leftForm, Session session) {
        if (session == null) return leftForm;
        LinearLayout row = new LinearLayout(ui);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPaddingRelative(ui.dp(16), ui.dp(8), ui.dp(16), ui.dp(4));

        LinearLayout.LayoutParams leftLp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        leftLp.setMarginEnd(ui.dp(16));
        row.addView(leftForm, leftLp);

        View qrCol = session.createQrColumn(ui);
        row.addView(qrCol, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        return row;
    }

    static void widenForQr(LiveActivity ui, AlertDialog dialog, Session session) {
        if (session == null || dialog == null) return;
        android.view.Window window = dialog.getWindow();
        if (window == null) return;
        int width = Math.min(ui.viewportWidth() - ui.dp(40), ui.viewportPanel(.66f, 480, 660));
        window.setLayout(width, ViewGroup.LayoutParams.WRAP_CONTENT);
    }

    private static void serveLoop(LiveActivity ui, Session session, ServerSocket server,
                                  String token, String html, Consumer<List<String>> onValues) {
        byte[] htmlBytes = html.getBytes(StandardCharsets.UTF_8);
        String expectedPath = "/" + token;
        while (!session.closed) {
            Socket client = null;
            try {
                client = server.accept();
                client.setSoTimeout(SOCKET_TIMEOUT_MS);
                handleClient(ui, client, expectedPath, htmlBytes, onValues);
            } catch (IOException ignored) {
                if (session.closed) break;
            } finally {
                if (client != null) {
                    try { client.close(); } catch (IOException ignored) {}
                }
            }
        }
    }

    private static void handleClient(LiveActivity ui, Socket client, String expectedPath,
                                     byte[] htmlBytes, Consumer<List<String>> onValues) throws IOException {
        BufferedInputStream in = new BufferedInputStream(client.getInputStream());
        OutputStream out = client.getOutputStream();
        String requestLine = readLine(in);
        if (requestLine == null || requestLine.isEmpty()) return;
        String[] parts = requestLine.split(" ");
        if (parts.length < 2) return;
        String method = parts[0];
        String path = parts[1];
        int q = path.indexOf('?');
        if (q >= 0) path = path.substring(0, q);

        int contentLength = 0;
        String line;
        while ((line = readLine(in)) != null && !line.isEmpty()) {
            String lower = line.toLowerCase(Locale.ROOT);
            if (lower.startsWith("content-length:")) {
                try {
                    contentLength = Integer.parseInt(line.substring(15).trim());
                } catch (NumberFormatException ignored) {
                    contentLength = -1;
                }
            }
        }

        if (!expectedPath.equals(path)) {
            writeResponse(out, "404 Not Found", "text/plain; charset=utf-8", "Not found".getBytes(StandardCharsets.UTF_8));
            return;
        }
        if ("GET".equals(method)) {
            writeResponse(out, "200 OK", "text/html; charset=utf-8", htmlBytes);
            return;
        }
        if ("POST".equals(method)) {
            if (contentLength < 0 || contentLength > MAX_BODY_BYTES) {
                writeResponse(out, "413 Payload Too Large", "text/plain; charset=utf-8", "Too large".getBytes(StandardCharsets.UTF_8));
                return;
            }
            byte[] body = readExact(in, contentLength);
            try {
                JSONObject obj = new JSONObject(new String(body, StandardCharsets.UTF_8));
                JSONArray arr = obj.getJSONArray("values");
                java.util.ArrayList<String> values = new java.util.ArrayList<>(arr.length());
                for (int i = 0; i < arr.length(); i++) {
                    values.add(arr.optString(i, ""));
                }
                ui.runOnUiThread(() -> onValues.accept(values));
                writeResponse(out, "200 OK", "application/json; charset=utf-8", "{\"ok\":true}".getBytes(StandardCharsets.UTF_8));
            } catch (Exception bad) {
                writeResponse(out, "400 Bad Request", "text/plain; charset=utf-8", "Invalid payload".getBytes(StandardCharsets.UTF_8));
            }
            return;
        }
        writeResponse(out, "405 Method Not Allowed", "text/plain; charset=utf-8", "Method not allowed".getBytes(StandardCharsets.UTF_8));
    }

    private static String readLine(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream(128);
        int b;
        while ((b = in.read()) != -1) {
            if (b == '\n') break;
            if (b != '\r') buf.write(b);
            if (buf.size() > 8192) throw new IOException("Header line too long");
        }
        if (b == -1 && buf.size() == 0) return null;
        return buf.toString("UTF-8");
    }

    private static byte[] readExact(InputStream in, int length) throws IOException {
        byte[] out = new byte[length];
        int offset = 0;
        while (offset < length) {
            int n = in.read(out, offset, length - offset);
            if (n < 0) throw new IOException("Unexpected EOF");
            offset += n;
        }
        return out;
    }

    private static void writeResponse(OutputStream out, String status, String contentType, byte[] body) throws IOException {
        String headers = "HTTP/1.1 " + status + "\r\n"
                + "Content-Type: " + contentType + "\r\n"
                + "Content-Length: " + body.length + "\r\n"
                + "Cache-Control: no-store\r\n"
                + "Connection: close\r\n\r\n";
        out.write(headers.getBytes(StandardCharsets.US_ASCII));
        out.write(body);
        out.flush();
    }

    private static String loadTemplate(LiveActivity ui) {
        try (InputStream in = ui.getResources().openRawResource(R.raw.phone_input_page)) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
            return out.toString("UTF-8");
        } catch (Exception e) {
            return null;
        }
    }

    private static String detectLanIpv4() {
        String fallback = null;
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            if (ifaces == null) return null;
            for (NetworkInterface iface : Collections.list(ifaces)) {
                if (!iface.isUp() || iface.isLoopback() || iface.isVirtual()) continue;
                for (InetAddress addr : Collections.list(iface.getInetAddresses())) {
                    if (!(addr instanceof Inet4Address) || addr.isLoopbackAddress() || addr.isLinkLocalAddress()) continue;
                    String host = addr.getHostAddress();
                    if (addr.isSiteLocalAddress()) return host;
                    if (fallback == null) fallback = host;
                }
            }
        } catch (Exception ignored) {}
        return fallback;
    }
}
