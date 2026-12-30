package local.beck.iptv;

import android.app.Activity;
import android.app.Dialog;
import android.graphics.*;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.GradientDrawable;
import android.os.Handler;
import android.os.Looper;
import android.util.TypedValue;
import android.view.*;
import android.widget.*;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.Enumeration;
import org.json.JSONObject;

/**
 * Android TV LAN phone-entry modal for adding M3U / Xtream subscriptions via QR code.
 * Keeps tvOS unchanged while eliminating remote-control URL typing on Android TV.
 */
final class LanSubscriptionDialog {
    interface OnSubmit {
        void accept(String kind, String name, String scope, JSONObject credentials);
    }

    interface OnUrlSubmit {
        void accept(String name, String scope, String url);
    }

    interface OnFileSubmit {
        void accept(String name, String text);
    }

    private static Dialog activeDialog;

    static void dismissActive() {
        Dialog dlg = activeDialog;
        activeDialog = null;
        if (dlg != null && dlg.isShowing()) {
            try { dlg.dismiss(); } catch (Exception ignored) {}
        }
    }

    private final Activity activity;
    private final int slot;
    private final String mode; // "subscription", "xmltv", "rule"
    private final String titleText;
    private final String presetName;
    private final String presetScope;
    private final String presetUrl;
    private final String presetKind;
    private final String presetUser;
    private final String presetUa;
    private final OnSubmit onSubmit;
    private final OnUrlSubmit onUrlSubmit;
    private final OnFileSubmit onFileSubmit;
    private final Handler main = new Handler(Looper.getMainLooper());
    private Dialog dialog;
    private ServerSocket server;
    private volatile boolean running;

    LanSubscriptionDialog(Activity activity, int slot, OnSubmit onSubmit) {
        this(activity, slot, "subscription", activity.getString(R.string.add_subscription), "", "", "", "m3u", "", "", onSubmit, null, null);
    }

    LanSubscriptionDialog(Activity activity, int slot, OnSubmit onSubmit, OnFileSubmit onFileSubmit) {
        this(activity, slot, "subscription", activity.getString(R.string.add_subscription), "", "", "", "m3u", "", "", onSubmit, null, onFileSubmit);
    }

    LanSubscriptionDialog(Activity activity, int slot, String title, String presetName, String presetScope,
                          String presetUrl, String presetKind, String presetUser, String presetUa, OnSubmit onSubmit) {
        this(activity, slot, "subscription", title, presetName, presetScope, presetUrl, presetKind, presetUser, presetUa, onSubmit, null, null);
    }

    static void showXmltv(Activity activity, String title, String presetName, String presetScope, String presetUrl, OnUrlSubmit onSubmit) {
        new LanSubscriptionDialog(activity, 0, "xmltv", title, presetName, presetScope, presetUrl, "m3u", "", "", null, onSubmit, null).show();
    }

    static void showRuleUrl(Activity activity, String title, java.util.function.Consumer<String> onUrl) {
        new LanSubscriptionDialog(activity, 0, "rule", title, "", "", "", "m3u", "", "", null, (n, s, url) -> onUrl.accept(url), null).show();
    }

    static void showRuleImport(Activity activity, String title,
                               java.util.function.Consumer<String> onUrl,
                               java.util.function.Consumer<String> onJsonText) {
        new LanSubscriptionDialog(activity, 0, "rule", title, "", "", "", "m3u", "", "", null,
                (n, s, url) -> onUrl.accept(url),
                onJsonText == null ? null : (name, text) -> onJsonText.accept(text)).show();
    }

    static void showChannelNamesExport(Activity activity, Core core) {
        JSONObject reply;
        try {
            String lang = InterfaceLanguage.primaryLocale(activity.getResources()).toLanguageTag();
            reply = core.request("kind", "startUpload", "mode", "channelNames", "language", lang);
        } catch (IllegalStateException e) {
            Toast.makeText(activity, R.string.update_failed, Toast.LENGTH_SHORT).show();
            return;
        }
        int count = reply.optInt("count", 0);
        String address = reply.optString("upload_url", "");
        if (count <= 0 || address.isEmpty()) {
            try { core.request("kind", "stopUpload"); } catch (Exception ignored) {}
            Toast.makeText(activity, R.string.rules_export_channel_names_empty, Toast.LENGTH_SHORT).show();
            return;
        }
        String hint = activity.getString(R.string.rules_export_channel_names_count, count)
                + "\n" + activity.getString(R.string.rules_export_channel_names_hint);
        final boolean[] active = {true};
        Dialog dlg = buildQrDialog(activity, activity.getString(R.string.rules_export_channel_names), address, hint, () -> {
            if (active[0]) {
                active[0] = false;
                try { core.request("kind", "stopUpload"); } catch (Exception ignored) {}
            }
        });
        dlg.show();
    }

    static void showFileUpload(Activity activity, Core core, String title, java.util.function.Consumer<String> onUploaded, Runnable onCancel) {
        String address;
        try {
            address = core.request("kind", "startUpload").optString("upload_url", "");
            if (address.isEmpty()) throw new IllegalStateException();
        } catch (IllegalStateException e) {
            Toast.makeText(activity, R.string.update_failed, Toast.LENGTH_SHORT).show();
            if (onCancel != null) onCancel.run();
            return;
        }
        Handler main = new Handler(Looper.getMainLooper());
        final boolean[] active = {true};
        Dialog dlg = buildQrDialog(activity, title, address, activity.getString(R.string.lan_hint_upload), () -> {
            if (active[0]) {
                active[0] = false;
                try { core.request("kind", "stopUpload"); } catch (Exception ignored) {}
                if (onCancel != null) onCancel.run();
            }
        });
        dlg.show();
        Runnable[] poll = new Runnable[1];
        poll[0] = () -> {
            if (!active[0] || !dlg.isShowing()) return;
            try {
                JSONObject res = core.request("kind", "pollUpload");
                if (res.isNull("upload")) {
                    main.postDelayed(poll[0], 500);
                    return;
                }
                active[0] = false;
                try { core.request("kind", "stopUpload"); } catch (Exception ignored) {}
                dlg.dismiss();
                onUploaded.accept(res.optString("upload"));
            } catch (IllegalStateException e) {
                active[0] = false;
                try { core.request("kind", "stopUpload"); } catch (Exception ignored) {}
                dlg.dismiss();
                if (onCancel != null) onCancel.run();
            }
        };
        main.postDelayed(poll[0], 500);
    }

    private LanSubscriptionDialog(Activity activity, int slot, String mode, String titleText,
                                  String presetName, String presetScope, String presetUrl,
                                  String presetKind, String presetUser, String presetUa,
                                  OnSubmit onSubmit, OnUrlSubmit onUrlSubmit, OnFileSubmit onFileSubmit) {
        this.activity = activity;
        this.slot = slot;
        this.mode = mode;
        this.titleText = titleText;
        this.presetName = presetName == null ? "" : presetName;
        this.presetScope = presetScope == null ? "" : presetScope;
        this.presetUrl = presetUrl == null ? "" : presetUrl;
        this.presetKind = presetKind == null ? "m3u" : presetKind;
        this.presetUser = presetUser == null ? "" : presetUser;
        this.presetUa = presetUa == null ? "" : presetUa;
        this.onSubmit = onSubmit;
        this.onUrlSubmit = onUrlSubmit;
        this.onFileSubmit = onFileSubmit;
    }

    void show() {
        show(null);
    }

    void show(Runnable onClosed) {
        String host = localIpv4();
        int port;
        try {
            server = new ServerSocket(0);
            port = server.getLocalPort();
            running = true;
            Thread thread = new Thread(this::serveLoop, "LanSubscriptionServer");
            thread.setDaemon(true);
            thread.start();
        } catch (IOException e) {
            Toast.makeText(activity, R.string.update_failed, Toast.LENGTH_SHORT).show();
            return;
        }

        String url = "http://" + host + ":" + port + "/";
        String hintText = "xmltv".equals(mode)
                ? activity.getString(R.string.lan_hint_xmltv)
                : "rule".equals(mode)
                ? activity.getString(onFileSubmit != null ? R.string.lan_hint_rule_file : R.string.lan_hint_rule_url)
                : activity.getString(R.string.lan_hint_source);
        dialog = buildQrDialog(activity, titleText, url, hintText, () -> {
            stopServer();
            if (onClosed != null) onClosed.run();
        });
        dialog.show();
    }

    static Dialog buildQrDialog(Activity activity, String titleText, String url, String hintText, Runnable onDismiss) {
        float d = activity.getResources().getDisplayMetrics().density;
        int dp24 = Math.round(24 * d);
        int dp20 = Math.round(20 * d);
        int dp12 = Math.round(12 * d);
        int dp8 = Math.round(8 * d);

        LinearLayout root = new LinearLayout(activity);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp24, dp24, dp24, dp24);
        root.setBackground(MenuMaterial.panel(root, 22));

        LinearLayout header = new LinearLayout(activity);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        TextView title = new TextView(activity);
        title.setText(titleText);
        title.setTextColor(MenuMaterial.primaryInk(activity));
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        header.addView(title, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        TextView statusPill = new TextView(activity);
        statusPill.setText("●  " + activity.getString(R.string.waiting_for_phone));
        statusPill.setTextColor(0xFF38CC7A);
        statusPill.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        statusPill.setTypeface(Typeface.DEFAULT_BOLD);
        statusPill.setPadding(dp12, dp8 / 2, dp12, dp8 / 2);
        statusPill.setBackground(rounded(0x2838CC7A, 999 * d));
        header.addView(statusPill);
        root.addView(header);

        LinearLayout body = new LinearLayout(activity);
        body.setOrientation(LinearLayout.HORIZONTAL);
        body.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams bodyLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        bodyLp.topMargin = dp20;

        LinearLayout qrCol = new LinearLayout(activity);
        qrCol.setOrientation(LinearLayout.VERTICAL);
        qrCol.setGravity(Gravity.CENTER_HORIZONTAL);
        int qrBoxSize = Math.round(188 * d);
        FrameLayout qrCard = new FrameLayout(activity);
        qrCard.setBackground(rounded(0xFFFFFFFF, 16 * d));
        int qrPad = Math.round(12 * d);
        qrCard.setPadding(qrPad, qrPad, qrPad, qrPad);
        ImageView qrView = new ImageView(activity);
        Bitmap qrBitmap = SourceTransferDialog.QrCode.render(url, Math.round(164 * d));
        if (qrBitmap != null) qrView.setImageBitmap(qrBitmap);
        qrCard.addView(qrView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        qrCol.addView(qrCard, new LinearLayout.LayoutParams(qrBoxSize, qrBoxSize));

        TextView qrCaption = new TextView(activity);
        qrCaption.setText(R.string.scan_qr_to_open);
        qrCaption.setTextColor(MenuMaterial.primaryInk(activity));
        qrCaption.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        qrCaption.setTypeface(Typeface.DEFAULT_BOLD);
        LinearLayout.LayoutParams capLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        capLp.topMargin = dp8;
        qrCol.addView(qrCaption, capLp);
        body.addView(qrCol);

        LinearLayout rightCol = new LinearLayout(activity);
        rightCol.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams rightLp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        rightLp.leftMargin = dp24;

        TextView addrLabel = new TextView(activity);
        addrLabel.setText(R.string.lan_address);
        addrLabel.setTextColor(MenuMaterial.primaryInk(activity));
        addrLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        addrLabel.setTypeface(Typeface.DEFAULT_BOLD);
        rightCol.addView(addrLabel);

        TextView addrBox = new TextView(activity);
        addrBox.setText(url);
        addrBox.setTextColor(MenuMaterial.primaryInk(activity));
        addrBox.setTypeface(Typeface.MONOSPACE);
        addrBox.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        addrBox.setSingleLine(true);
        addrBox.setPadding(dp12, dp12, dp12, dp12);
        addrBox.setBackground(rounded(MenuMaterial.isLight(activity) ? 0x14141821 : 0x1CFFFFFF, 12 * d));
        LinearLayout.LayoutParams addrLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        addrLp.topMargin = dp8;
        rightCol.addView(addrBox, addrLp);

        TextView hint = new TextView(activity);
        hint.setText(hintText);
        hint.setTextColor(MenuMaterial.secondaryInk(activity));
        hint.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        LinearLayout.LayoutParams hintLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        hintLp.topMargin = dp12;
        rightCol.addView(hint, hintLp);

        body.addView(rightCol, rightLp);
        root.addView(body, bodyLp);

        Dialog dlg = new Dialog(activity);
        dlg.requestWindowFeature(Window.FEATURE_NO_TITLE);
        dlg.setContentView(root);
        dlg.setCancelable(true);
        dlg.setOnDismissListener(w -> {
            if (activeDialog == dlg) activeDialog = null;
            if (onDismiss != null) onDismiss.run();
        });
        dismissActive();
        activeDialog = dlg;
        Window window = dlg.getWindow();
        if (window != null) {
            window.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
            int maxWidth = Math.min(Math.round(640 * d),
                    Math.round(activity.getResources().getDisplayMetrics().widthPixels * 0.85f));
            window.setLayout(maxWidth, ViewGroup.LayoutParams.WRAP_CONTENT);
        }
        return dlg;
    }

    private void stopServer() {
        running = false;
        ServerSocket s = server;
        server = null;
        if (s != null) {
            try { s.close(); } catch (IOException ignored) {}
        }
    }

    private void serveLoop() {
        while (running) {
            ServerSocket s = server;
            if (s == null) break;
            try (Socket client = s.accept()) {
                client.setSoTimeout(10_000);
                handleClient(client);
            } catch (IOException ignored) {
                if (!running) break;
            }
        }
    }

    private void handleClient(Socket client) throws IOException {
        InputStream in = client.getInputStream();
        OutputStream out = client.getOutputStream();
        BufferedInputStream bin = new BufferedInputStream(in);
        String requestLine = readLine(bin);
        if (requestLine == null || requestLine.isEmpty()) return;
        String[] parts = requestLine.split(" ");
        String method = parts.length > 0 ? parts[0] : "GET";
        String path = parts.length > 1 ? parts[1] : "/";
        int contentLength = 0;
        String uploadNameHeader = "";
        String line;
        while ((line = readLine(bin)) != null && !line.isEmpty()) {
            int colon = line.indexOf(':');
            if (colon > 0) {
                String hName = line.substring(0, colon).trim();
                String hVal = line.substring(colon + 1).trim();
                if ("content-length".equalsIgnoreCase(hName)) {
                    try { contentLength = Integer.parseInt(hVal); }
                    catch (NumberFormatException ignored) {}
                } else if ("x-iptv-name".equalsIgnoreCase(hName)) {
                    try { uploadNameHeader = URLDecoder.decode(hVal, "UTF-8").trim(); }
                    catch (Exception ignored) { uploadNameHeader = hVal; }
                }
            }
        }
        if ("POST".equalsIgnoreCase(method) && path.startsWith("/upload-file") && onFileSubmit != null) {
            if (contentLength <= 0 || contentLength > 8 * 1024 * 1024) {
                writeResponse(out, 400, "application/json", "{\"error\":\"invalid file size\"}");
                return;
            }
            byte[] body = readExact(bin, contentLength);
            String text = new String(body, StandardCharsets.UTF_8);
            String fileName = uploadNameHeader.isEmpty() ? ("M3U " + slot) : uploadNameHeader;
            writeResponse(out, 200, "application/json", "{\"ok\":true}");
            final String finalName = fileName, finalText = text;
            main.post(() -> {
                if (!running || activity.isFinishing() || activity.isDestroyed()) return;
                stopServer();
                if (dialog != null && dialog.isShowing()) dialog.dismiss();
                onFileSubmit.accept(finalName, finalText);
            });
            return;
        }
        if ("POST".equalsIgnoreCase(method) && path.startsWith("/submit")) {
            if (contentLength <= 0 || contentLength > 64 * 1024) {
                writeResponse(out, 400, "application/json", "{\"error\":\"invalid\"}");
                return;
            }
            byte[] body = readExact(bin, contentLength);
            try {
                JSONObject json = new JSONObject(new String(body, StandardCharsets.UTF_8));
                if ("xmltv".equals(mode) || "rule".equals(mode)) {
                    String u = json.optString("url", "").trim();
                    if (u.isEmpty()) {
                        writeResponse(out, 400, "application/json", "{\"error\":\"missing url\"}");
                        return;
                    }
                    String n = json.optString("name", "").trim();
                    if (n.isEmpty()) n = presetName.isEmpty() ? "XMLTV" : presetName;
                    String s = json.optString("namespace", "").trim();
                    writeResponse(out, 200, "application/json", "{\"ok\":true}");
                    final String fn = n, fs = s, fu = u;
                    main.post(() -> {
                        if (!running || activity.isFinishing() || activity.isDestroyed()) return;
                        stopServer();
                        if (dialog != null && dialog.isShowing()) dialog.dismiss();
                        if (onUrlSubmit != null) onUrlSubmit.accept(fn, fs, fu);
                    });
                    return;
                }
                String liveInput = json.optString("live_input", "").trim().toLowerCase(java.util.Locale.ROOT);
                String kind = ("xtream".equalsIgnoreCase(json.optString("kind")) || "xtream".equals(liveInput))
                        ? "xtream" : "m3u";
                String name = json.optString("name", "").trim();
                if (name.isEmpty()) {
                    String prefix = "xtream".equals(kind) ? "Xtream "
                            : "jellyfin".equals(liveInput) ? "Jellyfin "
                            : "emby".equals(liveInput) ? "Emby "
                            : "channels_dvr".equals(liveInput) ? "Channels DVR "
                            : "plex".equals(liveInput) ? "Plex "
                            : "hdhomerun".equals(liveInput) ? "HDHomeRun "
                            : "tvheadend".equals(liveInput) ? "Tvheadend "
                            : "enigma2".equals(liveInput) ? "Enigma2 "
                            : "mirakurun".equals(liveInput) ? "Mirakurun "
                            : "nextpvr".equals(liveInput) ? "NextPVR "
                            : "dvbviewer".equals(liveInput) ? "DVBViewer "
                            : "fritzbox".equals(liveInput) ? "FRITZ!Box "
                            : "boxcast".equals(liveInput) ? "BoxCast "
                            : "direct".equals(liveInput) ? "Direct "
                            : "M3U ";
                    name = prefix + slot;
                }
                String scope = json.optString("namespace", "").trim();
                String ua = json.optString("user_agent", "").trim();
                JSONObject creds = new JSONObject();
                boolean needsLogin = "xtream".equals(kind) || "tvheadend".equals(liveInput);
                boolean needsToken = "jellyfin".equals(liveInput) || "emby".equals(liveInput) || "plex".equals(liveInput);
                if (needsLogin) {
                    String serverUrl = json.optString("server", json.optString("url", "")).trim();
                    String user = json.optString("username", "").trim();
                    String pass = json.optString("password", "").trim();
                    if (serverUrl.isEmpty() || user.isEmpty() || pass.isEmpty()) {
                        writeResponse(out, 400, "application/json", "{\"error\":\"missing fields\"}");
                        return;
                    }
                    creds.put("url", serverUrl);
                    creds.put("user", user);
                    creds.put("password", pass);
                    if ("tvheadend".equals(liveInput)) creds.put("live_input", "tvheadend");
                } else if (needsToken) {
                    String serverUrl = json.optString("server", json.optString("url", "")).trim();
                    String token = json.optString("token", json.optString("password", "")).trim();
                    if (serverUrl.isEmpty() || token.isEmpty()) {
                        writeResponse(out, 400, "application/json", "{\"error\":\"missing token\"}");
                        return;
                    }
                    creds.put("url", serverUrl);
                    creds.put("password", token);
                    creds.put("live_input", liveInput);
                } else {
                    String m3uUrl = json.optString("url", "").trim();
                    if (m3uUrl.isEmpty()) {
                        writeResponse(out, 400, "application/json", "{\"error\":\"missing url\"}");
                        return;
                    }
                    creds.put("url", m3uUrl);
                    if (!liveInput.isEmpty() && !"m3u".equals(liveInput)) creds.put("live_input", liveInput);
                }
                if (!ua.isEmpty()) creds.put("user_agent", ua);
                writeResponse(out, 200, "application/json", "{\"ok\":true}");
                final String finalKind = kind, finalName = name, finalScope = scope;
                main.post(() -> {
                    if (!running || activity.isFinishing() || activity.isDestroyed()) return;
                    stopServer();
                    if (dialog != null && dialog.isShowing()) dialog.dismiss();
                    onSubmit.accept(finalKind, finalName, finalScope, creds);
                });
            } catch (Exception ex) {
                writeResponse(out, 400, "application/json", "{\"error\":\"bad json\"}");
            }
            return;
        }
        writeResponse(out, 200, "text/html; charset=utf-8", htmlPage());
    }

    private static String readLine(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream();
        int prev = -1, ch;
        while ((ch = in.read()) != -1) {
            if (ch == '\n') {
                byte[] b = buf.toByteArray();
                int len = (prev == '\r' && b.length > 0) ? b.length - 1 : b.length;
                return new String(b, 0, len, StandardCharsets.UTF_8);
            }
            buf.write(ch);
            prev = ch;
            if (buf.size() > 8192) break;
        }
        return buf.size() == 0 ? null : buf.toString("UTF-8");
    }

    private static byte[] readExact(InputStream in, int length) throws IOException {
        byte[] out = new byte[length];
        int offset = 0;
        while (offset < length) {
            int n = in.read(out, offset, length - offset);
            if (n < 0) break;
            offset += n;
        }
        return out;
    }

    private static void writeResponse(OutputStream out, int code, String contentType, String body) throws IOException {
        byte[] bytes = body.getBytes(StandardCharsets.UTF_8);
        String head = "HTTP/1.1 " + code + (code == 200 ? " OK" : " Bad Request") + "\r\n"
                + "Content-Type: " + contentType + "\r\n"
                + "Content-Length: " + bytes.length + "\r\n"
                + "Connection: close\r\n\r\n";
        out.write(head.getBytes(StandardCharsets.US_ASCII));
        out.write(bytes);
        out.flush();
    }

    private static String localIpv4() {
        String best = null;
        int bestScore = -1;
        try {
            Enumeration<NetworkInterface> nets = NetworkInterface.getNetworkInterfaces();
            while (nets != null && nets.hasMoreElements()) {
                NetworkInterface iface = nets.nextElement();
                if (!iface.isUp() || iface.isLoopback()) continue;
                String name = iface.getName() == null ? "" : iface.getName().toLowerCase(java.util.Locale.ROOT);
                boolean vpn = name.startsWith("tun") || name.startsWith("tap") || name.startsWith("ppp")
                        || name.startsWith("wg") || name.startsWith("utun");
                int ifaceScore = (name.startsWith("eth") || name.startsWith("wlan")) ? 20 : (vpn ? 0 : 10);
                Enumeration<InetAddress> addrs = iface.getInetAddresses();
                while (addrs.hasMoreElements()) {
                    InetAddress addr = addrs.nextElement();
                    if (!(addr instanceof Inet4Address) || addr.isLoopbackAddress() || addr.isLinkLocalAddress()) continue;
                    String host = addr.getHostAddress();
                    if (host == null) continue;
                    int score = ifaceScore + (addr.isSiteLocalAddress() ? 10 : 0);
                    if (score > bestScore) {
                        bestScore = score;
                        best = host;
                    }
                }
            }
        } catch (Exception ignored) {}
        return best != null ? best : "127.0.0.1";
    }

    private static GradientDrawable rounded(int fill, float radius) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fill);
        d.setCornerRadius(radius);
        return d;
    }

    private static String escapeHtml(String s) {
        if (s == null || s.isEmpty()) return "";
        return s.replace("&", "&amp;")
                .replace("<", "&lt;")
                .replace(">", "&gt;")
                .replace("\"", "&quot;")
                .replace("'", "&#39;");
    }

    private String htmlPage() {
        String escName = escapeHtml(presetName);
        String escUrl = escapeHtml(presetUrl);
        String escScope = escapeHtml(presetScope);
        String escTitle = escapeHtml(titleText);
        if ("xmltv".equals(mode) || "rule".equals(mode)) {
            boolean isRule = "rule".equals(mode);
            boolean allowFile = isRule && onFileSubmit != null;
            return readRawTemplate(R.raw.lan_rule_page)
                    .replace("{{TITLE}}", escTitle)
                    .replace("{{MODE_CLASS}}", allowFile ? "" : "hide")
                    .replace("{{NAME_CLASS}}", isRule ? "hide" : "")
                    .replace("{{NAME}}", escName)
                    .replace("{{URL_LABEL}}", escapeHtml(activity.getString(isRule ? R.string.lan_rule_url_label : R.string.lan_xmltv_url_label)))
                    .replace("{{URL}}", escUrl)
                    .replace("{{NS_CLASS}}", isRule ? "hide" : "")
                    .replace("{{SCOPE}}", escScope);
        }
        String presetType = (presetKind == null || presetKind.isEmpty()) ? "m3u" : presetKind.toLowerCase(java.util.Locale.ROOT);
        String escUser = escapeHtml(presetUser);
        String escUa = escapeHtml(presetUa);
        String fileOpt = onFileSubmit != null
                ? "<option value=\"file\">" + escapeHtml(activity.getString(R.string.lan_file_upload_option)) + "</option>"
                : "";
        return readRawTemplate(R.raw.lan_source_page)
                .replace("{{TITLE}}", escTitle)
                .replace("{{FILE_OPTION}}", fileOpt)
                .replace("{{NAME}}", escName)
                .replace("{{URL}}", escUrl)
                .replace("{{USER}}", escUser)
                .replace("{{UA}}", escUa)
                .replace("{{SCOPE}}", escScope)
                .replace("{{PRESET}}", escapeHtml(presetType));
    }

    private String readRawTemplate(int resId) {
        try (java.io.InputStream in = activity.getResources().openRawResource(resId)) {
            java.io.ByteArrayOutputStream out = new java.io.ByteArrayOutputStream();
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
            return out.toString("UTF-8");
        } catch (IOException e) {
            return "";
        }
    }
}
