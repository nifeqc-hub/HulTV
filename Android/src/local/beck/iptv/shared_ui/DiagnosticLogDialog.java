package local.beck.iptv;

import android.app.Activity;
import android.app.Dialog;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Typeface;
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
import java.util.UUID;

/**
 * Android TV QR modal for exporting sanitized crash & runtime diagnostic logs
 * to a phone on the same Wi-Fi (download .txt, send via email, or copy summary).
 */
final class DiagnosticLogDialog {
    private static Dialog activeDialog;

    static void dismissActive() {
        Dialog dlg = activeDialog;
        activeDialog = null;
        if (dlg != null && dlg.isShowing()) {
            try { dlg.dismiss(); } catch (Exception ignored) {}
        }
    }

    private final Activity activity;
    private final String appVersion;
    private final Handler main = new Handler(Looper.getMainLooper());
    private ServerSocket server;
    private volatile boolean running;
    private Dialog dialog;

    private DiagnosticLogDialog(Activity activity, String appVersion) {
        this.activity = activity;
        this.appVersion = appVersion;
    }

    static void show(Activity activity, String appVersion) {
        new DiagnosticLogDialog(activity, appVersion).open();
    }

    private void open() {
        String ip = localIPv4();
        if (ip == null) {
            Toast.makeText(activity, R.string.diag_no_lan, Toast.LENGTH_SHORT).show();
            return;
        }
        AppLogStore.Report report = AppLogStore.buildReport(activity, appVersion);
        String token = UUID.randomUUID().toString().replace("-", "").substring(0, 10);
        String url = startServer(ip, token, report);
        if (url == null) {
            Toast.makeText(activity, R.string.update_failed, Toast.LENGTH_SHORT).show();
            return;
        }

        float d = activity.getResources().getDisplayMetrics().density;
        int dp24 = Math.round(24 * d);
        int dp18 = Math.round(18 * d);
        int dp14 = Math.round(14 * d);
        int dp12 = Math.round(12 * d);
        int dp8 = Math.round(8 * d);

        LinearLayout root = new LinearLayout(activity);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp24, dp24, dp24, dp24);
        root.setBackground(MenuMaterial.panel(root, 24));

        LinearLayout header = new LinearLayout(activity);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        TextView title = new TextView(activity);
        title.setText(R.string.diag_export_title);
        title.setTextColor(MenuMaterial.primaryInk(activity));
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        header.addView(title, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        TextView badge = new TextView(activity);
        badge.setText(report.hasCrash ? activity.getString(R.string.diag_crash_detected)
                : activity.getString(R.string.diag_line_count, report.lineCount));
        badge.setTextColor(report.hasCrash ? 0xFFFF9F0A : MenuMaterial.secondaryInk(activity));
        badge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        badge.setTypeface(Typeface.DEFAULT_BOLD);
        badge.setPadding(dp12, dp8 / 2, dp12, dp8 / 2);
        badge.setBackground(rounded(report.hasCrash ? 0x28FF9F0A : 0x1F8E8E93, 999 * d));
        header.addView(badge);
        root.addView(header);

        LinearLayout body = new LinearLayout(activity);
        body.setOrientation(LinearLayout.HORIZONTAL);
        body.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams bodyLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        bodyLp.topMargin = dp18;

        FrameLayout qrCard = new FrameLayout(activity);
        qrCard.setBackground(rounded(0xFFFFFFFF, 18 * d));
        qrCard.setPadding(dp14, dp14, dp14, dp14);
        ImageView qrView = new ImageView(activity);
        Bitmap qrBitmap = SourceTransferDialog.QrCode.render(url, Math.round(168 * d));
        if (qrBitmap != null) qrView.setImageBitmap(qrBitmap);
        qrCard.addView(qrView, new FrameLayout.LayoutParams(Math.round(168 * d), Math.round(168 * d)));
        body.addView(qrCard);

        LinearLayout info = new LinearLayout(activity);
        info.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams infoLp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        infoLp.setMarginStart(dp24);

        TextView desc = new TextView(activity);
        desc.setText(R.string.diag_scan_hint);
        desc.setTextColor(MenuMaterial.primaryInk(activity));
        desc.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15.5f);
        info.addView(desc);

        TextView urlBox = new TextView(activity);
        urlBox.setText(url);
        urlBox.setTextColor(MenuMaterial.primaryInk(activity));
        urlBox.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14.5f);
        urlBox.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        urlBox.setPadding(dp12, dp8, dp12, dp8);
        urlBox.setBackground(rounded(MenuMaterial.isLight(activity) ? 0x14000000 : 0x1AFFFFFF, 10 * d));
        LinearLayout.LayoutParams urlLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        urlLp.topMargin = dp12;
        info.addView(urlBox, urlLp);

        TextView privacy = new TextView(activity);
        privacy.setText(R.string.diag_privacy_note);
        privacy.setTextColor(MenuMaterial.secondaryInk(activity));
        privacy.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        LinearLayout.LayoutParams privLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        privLp.topMargin = dp12;
        info.addView(privacy, privLp);

        TextView closeBtn = new TextView(activity);
        closeBtn.setText(R.string.action_close);
        closeBtn.setGravity(Gravity.CENTER);
        closeBtn.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
        closeBtn.setTypeface(Typeface.DEFAULT_BOLD);
        closeBtn.setPadding(dp24, dp8, dp24, dp8);
        closeBtn.setFocusable(true);
        closeBtn.setFocusableInTouchMode(true);
        styleButton(closeBtn, true, d);
        closeBtn.setOnFocusChangeListener((v, focused) -> styleButton(closeBtn, focused, d));
        closeBtn.setOnClickListener(v -> {
            if (dialog != null) dialog.dismiss();
        });
        LinearLayout.LayoutParams btnLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        btnLp.topMargin = dp18;
        info.addView(closeBtn, btnLp);

        body.addView(info, infoLp);
        root.addView(body, bodyLp);

        dismissActive();
        dialog = new Dialog(activity);
        activeDialog = dialog;
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE);
        dialog.setContentView(root);
        dialog.setOnDismissListener(d0 -> {
            if (activeDialog == dialog) activeDialog = null;
            stopServer();
        });
        Window window = dialog.getWindow();
        if (window != null) {
            window.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
            int maxW = Math.min(Math.round(700 * d), activity.getResources().getDisplayMetrics().widthPixels - dp24 * 2);
            window.setLayout(maxW, ViewGroup.LayoutParams.WRAP_CONTENT);
        }
        dialog.show();
        main.post(closeBtn::requestFocus);
    }

    private void styleButton(TextView btn, boolean focused, float d) {
        btn.setTextColor(focused ? MenuMaterial.focusedInk(activity) : MenuMaterial.primaryInk(activity));
        btn.setBackground(focused
                ? MenuMaterial.highlight(btn, 12)
                : rounded(MenuMaterial.isLight(activity) ? 0x16000000 : 0x1EFFFFFF, 12 * d));
    }

    private static GradientDrawable rounded(int color, float radiusPx) {
        GradientDrawable g = new GradientDrawable();
        g.setColor(color);
        g.setCornerRadius(radiusPx);
        return g;
    }

    private String startServer(String ip, String token, AppLogStore.Report report) {
        try {
            server = new ServerSocket(0);
            int port = server.getLocalPort();
            running = true;
            Thread acceptThread = new Thread(() -> {
                while (running) {
                    try {
                        Socket client = server.accept();
                        new Thread(() -> handleClient(client, token, report), "iptv-log-http").start();
                    } catch (IOException e) {
                        break;
                    }
                }
            }, "iptv-log-server");
            acceptThread.setDaemon(true);
            acceptThread.start();
            return "http://" + ip + ":" + port + "/" + token;
        } catch (IOException e) {
            return null;
        }
    }

    private void stopServer() {
        running = false;
        ServerSocket s = server;
        server = null;
        if (s != null) {
            try { s.close(); } catch (IOException ignored) {}
        }
    }

    private void handleClient(Socket client, String token, AppLogStore.Report report) {
        try (Socket sock = client) {
            sock.setSoTimeout(5000);
            BufferedReader reader = new BufferedReader(
                    new InputStreamReader(sock.getInputStream(), StandardCharsets.UTF_8));
            String requestLine = reader.readLine();
            if (requestLine == null) return;
            String[] parts = requestLine.split(" ");
            if (parts.length < 2) return;
            String path = parts[1];
            OutputStream out = sock.getOutputStream();

            if (("/" + token).equals(path) || ("/" + token + "/").equals(path)) {
                byte[] body = buildHtml(report, token).getBytes(StandardCharsets.UTF_8);
                writeResponse(out, "200 OK", "text/html; charset=utf-8", null, body);
            } else if (("/" + token + "/download").equals(path)) {
                byte[] body = report.text.getBytes(StandardCharsets.UTF_8);
                writeResponse(out, "200 OK", "text/plain; charset=utf-8",
                        "attachment; filename=\"" + report.filename + "\"", body);
            } else {
                writeResponse(out, "404 Not Found", "text/plain; charset=utf-8", null,
                        "Not Found".getBytes(StandardCharsets.UTF_8));
            }
        } catch (IOException ignored) {}
    }

    private static void writeResponse(OutputStream out, String status, String contentType,
                                      String disposition, byte[] body) throws IOException {
        StringBuilder header = new StringBuilder();
        header.append("HTTP/1.1 ").append(status).append("\r\n");
        header.append("Content-Type: ").append(contentType).append("\r\n");
        header.append("Content-Length: ").append(body.length).append("\r\n");
        header.append("Cache-Control: no-store\r\n");
        if (disposition != null) header.append("Content-Disposition: ").append(disposition).append("\r\n");
        header.append("Connection: close\r\n\r\n");
        out.write(header.toString().getBytes(StandardCharsets.UTF_8));
        out.write(body);
        out.flush();
    }

    private static String escapeHtml(String s) {
        return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;");
    }

    private static String encodeUriComponent(String s) {
        try {
            return URLEncoder.encode(s, "UTF-8").replace("+", "%20");
        } catch (UnsupportedEncodingException e) {
            return "";
        }
    }

    private static String readRawTemplate(Activity activity, int resId) {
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

    private String buildHtml(AppLogStore.Report report, String token) {
        String preview = escapeHtml(report.previewTail);
        String subject = encodeUriComponent(activity.getString(R.string.diag_mail_subject, report.filename));
        String snippet = report.previewTail.length() > 1800
                ? report.previewTail.substring(report.previewTail.length() - 1800)
                : report.previewTail;
        String body = encodeUriComponent(activity.getString(R.string.diag_mail_body, snippet));
        String badgeClass = report.hasCrash ? "warn" : "ok";
        String badgeText = activity.getString(report.hasCrash ? R.string.diag_crash_detected : R.string.diag_runtime_log);
        return readRawTemplate(activity, R.raw.diagnostic_log_page)
                .replace("{{BADGE_CLASS}}", badgeClass)
                .replace("{{BADGE_TEXT}}", escapeHtml(badgeText))
                .replace("{{FILENAME}}", escapeHtml(report.filename))
                .replace("{{LINE_COUNT_TEXT}}", escapeHtml(activity.getString(R.string.diag_line_count, report.lineCount)))
                .replace("{{TOKEN}}", token)
                .replace("{{SUBJECT}}", subject)
                .replace("{{BODY}}", body)
                .replace("{{PREVIEW}}", preview);
    }

    private static String localIPv4() {
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            String fallback = null;
            while (ifaces != null && ifaces.hasMoreElements()) {
                NetworkInterface iface = ifaces.nextElement();
                if (!iface.isUp() || iface.isLoopback()) continue;
                Enumeration<InetAddress> addrs = iface.getInetAddresses();
                while (addrs.hasMoreElements()) {
                    InetAddress addr = addrs.nextElement();
                    if (addr instanceof Inet4Address && !addr.isLoopbackAddress()) {
                        String host = addr.getHostAddress();
                        if (iface.getName().startsWith("wlan") || iface.getName().startsWith("eth")) return host;
                        if (fallback == null) fallback = host;
                    }
                }
            }
            return fallback;
        } catch (SocketException e) {
            return null;
        }
    }
}
