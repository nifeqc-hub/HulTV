package local.beck.iptv;

import android.app.AlertDialog;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageInfo;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import android.text.InputType;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Locale;
import org.json.JSONObject;

final class DeltaUpdater {
    private static final String PREF_URL = "update_manifest_url";
    private static final String ACTION_INSTALL_RESULT = "local.beck.iptv.ACTION_DELTA_INSTALL_RESULT";
    private static final int MAX_MANIFEST_BYTES = 256 * 1024;
    private static final int BUFFER_SIZE = 64 * 1024;

    private DeltaUpdater() {}

    static void showDialog(LiveActivity host) {
        LinearLayout box = new LinearLayout(host);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(host.dp(20), host.dp(14), host.dp(20), host.dp(10));

        EditText urlInput = new EditText(host);
        urlInput.setSingleLine(true);
        urlInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        urlInput.setHint(R.string.update_url_hint);
        urlInput.setText(savedUrl(host));
        box.addView(urlInput, new LinearLayout.LayoutParams(-1, -2));

        TextView status = new TextView(host);
        status.setTextSize(14);
        status.setTextColor(MenuMaterial.secondaryInk(host));
        status.setText(R.string.update_check_sub);
        LinearLayout.LayoutParams statusLp = new LinearLayout.LayoutParams(-1, -2);
        statusLp.topMargin = host.dp(12);
        box.addView(status, statusLp);

        final JSONObject[] pendingPlan = new JSONObject[1];
        final boolean[] busy = new boolean[1];

        AlertDialog dialog = MenuDialogs.builder(host)
            .setTitle(R.string.update_check_title)
            .setView(box)
            .setPositiveButton(R.string.update_check_action, null)
            .setNegativeButton(R.string.cancel, null)
            .create();

        dialog.setOnShowListener(d -> {
            Button actionBtn = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
            actionBtn.setOnClickListener(v -> {
                if (busy[0]) return;
                if (pendingPlan[0] != null) {
                    if (Build.VERSION.SDK_INT >= 26 && !host.getPackageManager().canRequestPackageInstalls()) {
                        status.setText(R.string.update_permission_required);
                        try {
                            Intent perm = new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                Uri.parse("package:" + host.getPackageName()));
                            host.startActivity(perm);
                        } catch (Exception ignored) {}
                        return;
                    }
                    busy[0] = true;
                    actionBtn.setEnabled(false);
                    JSONObject plan = pendingPlan[0];
                    Core.ASYNC.execute(() -> performInstall(host, dialog, status, actionBtn, busy, plan));
                    return;
                }
                String url = urlInput.getText().toString().trim();
                if (url.isEmpty() || (!url.startsWith("http://") && !url.startsWith("https://"))) {
                    status.setText(R.string.update_error_url);
                    return;
                }
                saveUrl(host, url);
                busy[0] = true;
                actionBtn.setEnabled(false);
                status.setText(R.string.update_checking);
                Core.ASYNC.execute(() -> checkUpdate(host, dialog, status, actionBtn, busy, pendingPlan, url));
            });
        });
        dialog.show();
    }

    private static String savedUrl(Context ctx) {
        return ctx.getSharedPreferences("appearance", 0).getString(PREF_URL, "");
    }

    private static void saveUrl(Context ctx, String url) {
        ctx.getSharedPreferences("appearance", 0).edit().putString(PREF_URL, url).apply();
    }

    private static String currentAbi() {
        if (Build.SUPPORTED_ABIS != null) {
            for (String abi : Build.SUPPORTED_ABIS) {
                if ("arm64-v8a".equals(abi) || "armeabi-v7a".equals(abi)) return abi;
            }
        }
        return BuildFlags.LOCAL_AI ? "arm64-v8a" : "armeabi-v7a";
    }

    private static long currentBuild(Context ctx) {
        try {
            PackageInfo info = ctx.getPackageManager().getPackageInfo(ctx.getPackageName(), 0);
            if (Build.VERSION.SDK_INT >= 28) return info.getLongVersionCode();
            @SuppressWarnings("deprecation")
            long code = info.versionCode;
            return code;
        } catch (Exception e) {
            return 0;
        }
    }

    private static void checkUpdate(LiveActivity host, AlertDialog dialog, TextView status,
                                    Button actionBtn, boolean[] busy, JSONObject[] pendingPlan,
                                    String manifestUrl) {
        try {
            String manifestJson = downloadText(manifestUrl);
            File baseApk = new File(host.getApplicationInfo().sourceDir);
            String baseSha = sha256File(baseApk);
            JSONObject req = new JSONObject()
                .put("kind", "update")
                .put("input", new JSONObject()
                    .put("action", "plan")
                    .put("manifest", manifestJson)
                    .put("current_build", currentBuild(host))
                    .put("current_abi", currentAbi())
                    .put("base_sha256", baseSha));
            JSONObject plan = host.core.send(req);
            String resultStatus = plan.optString("status");
            host.runOnUiThread(() -> {
                busy[0] = false;
                actionBtn.setEnabled(true);
                if (!dialog.isShowing()) return;
                if ("upToDate".equals(resultStatus)) {
                    pendingPlan[0] = null;
                    status.setText(host.getString(R.string.update_up_to_date,
                        plan.optString("latestVersion"), plan.optLong("latestBuild")));
                } else if ("updateAvailable".equals(resultStatus)) {
                    pendingPlan[0] = plan;
                    String ver = plan.optString("latestVersion");
                    long bld = plan.optLong("latestBuild");
                    String sizeLabel = formatBytes(plan.optLong("size"));
                    String fullLabel = formatBytes(plan.optLong("fullSize"));
                    if ("delta".equals(plan.optString("mode"))) {
                        status.setText(host.getString(R.string.update_available_delta, ver, bld, sizeLabel, fullLabel));
                    } else {
                        status.setText(host.getString(R.string.update_available_full, ver, bld, sizeLabel));
                    }
                    actionBtn.setText(R.string.update_install_action);
                } else {
                    status.setText(R.string.update_error_failed);
                }
            });
        } catch (Exception e) {
            String msg = e.getMessage();
            host.runOnUiThread(() -> {
                busy[0] = false;
                actionBtn.setEnabled(true);
                if (!dialog.isShowing()) return;
                status.setText(host.getString(R.string.update_error_network, msg != null ? msg : "error"));
            });
        }
    }

    private static void performInstall(LiveActivity host, AlertDialog dialog, TextView status,
                                       Button actionBtn, boolean[] busy, JSONObject plan) {
        File workDir = new File(host.getCacheDir(), "update");
        if (!workDir.exists()) workDir.mkdirs();
        File patchFile = new File(workDir, "update.hvd1");
        File stagedApk = new File(workDir, "staged.apk");
        try {
            cleanupFiles(patchFile, stagedApk);
            String mode = plan.optString("mode", "full");
            String fullUrl = plan.optString("fullUrl");
            String fullSha = plan.optString("fullSha256");
            boolean ready = false;

            if ("delta".equals(mode)) {
                try {
                    postStatus(host, dialog, status, host.getString(R.string.update_downloading, 0));
                    String patchSha = downloadFile(plan.optString("url"), patchFile, plan.optLong("size"),
                        pct -> postStatus(host, dialog, status, host.getString(R.string.update_downloading, pct)));
                    if (!patchSha.equalsIgnoreCase(plan.optString("sha256"))) {
                        throw new IllegalStateException("patchChecksumMismatch");
                    }
                    postStatus(host, dialog, status, host.getString(R.string.update_patching));
                    String baseApk = host.getApplicationInfo().sourceDir;
                    JSONObject patchReq = new JSONObject()
                        .put("kind", "update")
                        .put("input", new JSONObject()
                            .put("action", "applyDelta")
                            .put("old_path", baseApk)
                            .put("patch_path", patchFile.getAbsolutePath())
                            .put("new_path", stagedApk.getAbsolutePath())
                            .put("expected_sha256", fullSha));
                    host.core.send(patchReq);
                    ready = stagedApk.isFile() && stagedApk.length() > 0;
                } catch (Exception deltaFailure) {
                    cleanupFiles(patchFile, stagedApk);
                    ready = false;
                }
            }

            if (!ready) {
                postStatus(host, dialog, status, host.getString(R.string.update_downloading, 0));
                String dlSha = downloadFile(fullUrl, stagedApk, plan.optLong("fullSize"),
                    pct -> postStatus(host, dialog, status, host.getString(R.string.update_downloading, pct)));
                if (!dlSha.equalsIgnoreCase(fullSha)) {
                    throw new IllegalStateException("fullChecksumMismatch");
                }
            }

            postStatus(host, dialog, status, host.getString(R.string.update_verifying));
            if (!verifySameSignature(host, stagedApk)) {
                cleanupFiles(patchFile, stagedApk);
                host.runOnUiThread(() -> {
                    busy[0] = false;
                    actionBtn.setEnabled(true);
                    if (dialog.isShowing()) status.setText(R.string.update_error_signature);
                });
                return;
            }

            postStatus(host, dialog, status, host.getString(R.string.update_installing));
            commitPackageSession(host, stagedApk);
            cleanupFiles(patchFile, stagedApk);
            host.runOnUiThread(() -> {
                busy[0] = false;
                actionBtn.setEnabled(true);
            });
        } catch (Exception e) {
            cleanupFiles(patchFile, stagedApk);
            String msg = e.getMessage();
            host.runOnUiThread(() -> {
                busy[0] = false;
                actionBtn.setEnabled(true);
                if (dialog.isShowing()) {
                    status.setText(host.getString(R.string.update_error_network, msg != null ? msg : "error"));
                }
            });
        }
    }

    private static void postStatus(LiveActivity host, AlertDialog dialog, TextView status, String text) {
        host.runOnUiThread(() -> {
            if (dialog.isShowing()) status.setText(text);
        });
    }

    private static void cleanupFiles(File... files) {
        for (File f : files) {
            if (f != null && f.exists()) f.delete();
        }
    }

    private static String downloadText(String urlStr) throws Exception {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        conn.setConnectTimeout(8000);
        conn.setReadTimeout(15000);
        conn.setInstanceFollowRedirects(true);
        try {
            int code = conn.getResponseCode();
            if (code < 200 || code >= 300) throw new IllegalStateException("HTTP " + code);
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            try (InputStream in = conn.getInputStream()) {
                int n;
                while ((n = in.read(buf)) != -1) {
                    if (out.size() + n > MAX_MANIFEST_BYTES) throw new IllegalStateException("manifestTooLarge");
                    out.write(buf, 0, n);
                }
            }
            return out.toString(StandardCharsets.UTF_8.name());
        } finally {
            conn.disconnect();
        }
    }

    private interface ProgressSink {
        void onPercent(int percent);
    }

    private static String downloadFile(String urlStr, File dest, long expectedSize, ProgressSink sink) throws Exception {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        conn.setConnectTimeout(10000);
        conn.setReadTimeout(30000);
        conn.setInstanceFollowRedirects(true);
        try {
            int code = conn.getResponseCode();
            if (code < 200 || code >= 300) throw new IllegalStateException("HTTP " + code);
            long total = conn.getContentLengthLong();
            if (total <= 0) total = expectedSize;
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            byte[] buf = new byte[BUFFER_SIZE];
            long done = 0;
            int lastPct = -1;
            try (InputStream in = conn.getInputStream(); FileOutputStream out = new FileOutputStream(dest)) {
                int n;
                while ((n = in.read(buf)) != -1) {
                    out.write(buf, 0, n);
                    md.update(buf, 0, n);
                    done += n;
                    if (total > 0 && sink != null) {
                        int pct = (int) Math.min(100, (done * 100) / total);
                        if (pct != lastPct) {
                            lastPct = pct;
                            sink.onPercent(pct);
                        }
                    }
                }
            }
            return toHex(md.digest());
        } finally {
            conn.disconnect();
        }
    }

    private static String sha256File(File file) throws Exception {
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        byte[] buf = new byte[BUFFER_SIZE];
        try (InputStream in = new FileInputStream(file)) {
            int n;
            while ((n = in.read(buf)) != -1) md.update(buf, 0, n);
        }
        return toHex(md.digest());
    }

    private static String toHex(byte[] bytes) {
        StringBuilder sb = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) sb.append(String.format(Locale.US, "%02x", b & 0xff));
        return sb.toString();
    }

    private static String formatBytes(long bytes) {
        if (bytes >= 1024 * 1024) return String.format(Locale.US, "%.1f MB", bytes / (1024.0 * 1024.0));
        return String.format(Locale.US, "%.0f KB", Math.max(1.0, bytes / 1024.0));
    }

    private static boolean verifySameSignature(Context ctx, File apkFile) {
        try {
            PackageManager pm = ctx.getPackageManager();
            if (Build.VERSION.SDK_INT >= 28) {
                PackageInfo installed = pm.getPackageInfo(ctx.getPackageName(), PackageManager.GET_SIGNING_CERTIFICATES);
                PackageInfo archive = pm.getPackageArchiveInfo(apkFile.getAbsolutePath(), PackageManager.GET_SIGNING_CERTIFICATES);
                if (installed == null || archive == null || installed.signingInfo == null || archive.signingInfo == null) {
                    return false;
                }
                Signature[] a = installed.signingInfo.getApkContentsSigners();
                Signature[] b = archive.signingInfo.getApkContentsSigners();
                return a != null && b != null && a.length > 0 && Arrays.equals(a, b);
            }
            @SuppressWarnings("deprecation")
            PackageInfo installed = pm.getPackageInfo(ctx.getPackageName(), PackageManager.GET_SIGNATURES);
            @SuppressWarnings("deprecation")
            PackageInfo archive = pm.getPackageArchiveInfo(apkFile.getAbsolutePath(), PackageManager.GET_SIGNATURES);
            if (installed == null || archive == null) return false;
            @SuppressWarnings("deprecation")
            Signature[] a = installed.signatures;
            @SuppressWarnings("deprecation")
            Signature[] b = archive.signatures;
            return a != null && b != null && a.length > 0 && Arrays.equals(a, b);
        } catch (Exception e) {
            return false;
        }
    }

    private static void commitPackageSession(LiveActivity host, File apkFile) throws Exception {
        PackageInstaller installer = host.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
            PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setSize(apkFile.length());
        int sessionId = installer.createSession(params);
        try (PackageInstaller.Session session = installer.openSession(sessionId)) {
            try (InputStream in = new FileInputStream(apkFile);
                 OutputStream out = session.openWrite("base.apk", 0, apkFile.length())) {
                byte[] buf = new byte[BUFFER_SIZE];
                int n;
                while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
                session.fsync(out);
            }
            Context appCtx = host.getApplicationContext();
            BroadcastReceiver receiver = new BroadcastReceiver() {
                @Override public void onReceive(Context context, Intent intent) {
                    int st = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
                    if (st == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                        @SuppressWarnings("deprecation")
                        Intent confirm = intent.getParcelableExtra(Intent.EXTRA_INTENT);
                        if (confirm != null) {
                            confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                            try {
                                context.startActivity(confirm);
                            } catch (android.content.ActivityNotFoundException missing) {
                                // MIUI / OEM TVs may omit com.android.packageinstaller; retry without fixed package.
                                confirm.setPackage(null);
                                confirm.setComponent(null);
                                try {
                                    context.startActivity(confirm);
                                } catch (RuntimeException fallbackErr) {
                                    android.util.Log.w("DeltaUpdater", "confirm-install-unavailable: " + fallbackErr.getMessage());
                                }
                            } catch (RuntimeException err) {
                                android.util.Log.w("DeltaUpdater", "confirm-install-failed: " + err.getMessage());
                            }
                        }
                    }
                    try {
                        appCtx.unregisterReceiver(this);
                    } catch (Exception ignored) {}
                }
            };
            IntentFilter filter = new IntentFilter(ACTION_INSTALL_RESULT);
            if (Build.VERSION.SDK_INT >= 33) {
                appCtx.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
            } else {
                appCtx.registerReceiver(receiver, filter);
            }
            Intent callback = new Intent(ACTION_INSTALL_RESULT).setPackage(host.getPackageName());
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
            PendingIntent pi = PendingIntent.getBroadcast(appCtx, sessionId, callback, flags);
            session.commit(pi.getIntentSender());
        }
    }
}
