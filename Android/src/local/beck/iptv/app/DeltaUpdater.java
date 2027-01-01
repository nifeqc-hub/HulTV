package local.beck.iptv;

import android.app.AlertDialog;
import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.os.Build;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.IOException;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Locale;
import org.json.JSONObject;

final class DeltaUpdater {
    private static final String GITHUB_REPO = "nifeqc-hub/HulTV";
    private static final String[] MIRROR_PREFIXES = {
        "",
        "https://gh-proxy.com/",
        "https://ghfast.top/"
    };
    private static final int MAX_MANIFEST_BYTES = 256 * 1024;
    private static final int BUFFER_SIZE = 64 * 1024;

    private DeltaUpdater() {}

    private static String githubManifestUrl(String abi) {
        return "https://github.com/" + GITHUB_REPO + "/releases/latest/download/manifest-" + abi + ".json";
    }

    private static String applyMirror(String prefix, String url) {
        if (prefix == null || prefix.isEmpty()) return url;
        if (url != null && url.startsWith("https://github.com/")) {
            return prefix + url;
        }
        return url;
    }

    static void showDialog(LiveActivity host) {
        LinearLayout box = new LinearLayout(host);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(host.dp(20), host.dp(14), host.dp(20), host.dp(10));

        TextView status = new TextView(host);
        status.setTextSize(15);
        status.setTextColor(MenuMaterial.secondaryInk(host));
        status.setText(R.string.update_checking);
        box.addView(status, new LinearLayout.LayoutParams(-1, -2));

        final JSONObject[] pendingPlan = new JSONObject[1];
        final String[] activeMirror = new String[] { "" };
        final boolean[] busy = new boolean[] { true };
        final UpdateInstaller[] installer = new UpdateInstaller[1];
        final java.util.concurrent.atomic.AtomicBoolean cancelled = new java.util.concurrent.atomic.AtomicBoolean(false);

        AlertDialog dialog = MenuDialogs.builder(host)
            .setTitle(R.string.update_check_title)
            .setView(box)
            .setPositiveButton(R.string.update_check_action, null)
            .setNegativeButton(R.string.cancel, null)
            .setNeutralButton(R.string.update_save_apk, null)
            .create();
        dialog.setOnDismissListener(d -> cancelled.set(true));

        dialog.setOnShowListener(d -> {
            MenuDialogs.applyChrome(host, dialog);
            Button actionBtn = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
            actionBtn.setEnabled(false);
            Button saveBtn = dialog.getButton(AlertDialog.BUTTON_NEUTRAL);
            saveBtn.setVisibility(android.view.View.GONE);
            saveBtn.setOnClickListener(v -> {
                UpdateInstaller prepared = installer[0];
                if (prepared != null) host.exportUpdateApk(prepared.apk);
            });
            Core.ASYNC.execute(() -> checkUpdate(host, dialog, status, actionBtn, busy, pendingPlan, activeMirror));

            actionBtn.setOnClickListener(v -> {
                if (busy[0]) return;
                if (installer[0] != null) {
                    installer[0].tryNext();
                    return;
                }
                if (pendingPlan[0] != null) {
                    busy[0] = true;
                    actionBtn.setEnabled(false);
                    JSONObject plan = pendingPlan[0];
                    String mirror = activeMirror[0];
                    Core.ASYNC.execute(() -> prepareUpdate(host, dialog, status, actionBtn, busy,
                            cancelled, plan, mirror, apk -> {
                                if (!dialog.isShowing() || host.isFinishing() || host.isDestroyed()) {
                                    cleanupFiles(apk);
                                    return;
                                }
                                saveBtn.setVisibility(android.view.View.VISIBLE);
                                installer[0] = new UpdateInstaller(host, dialog, apk,
                                    (message, waiting, canRetry) -> {
                                        if (!dialog.isShowing()) return;
                                        busy[0] = waiting;
                                        status.setText(message);
                                        actionBtn.setText(message == R.string.update_installer_opened
                                            ? R.string.update_try_other_installer : R.string.update_install_action);
                                        boolean moveFocus = actionBtn.hasFocus() && !canRetry && !waiting;
                                        actionBtn.setEnabled(canRetry && !waiting);
                                        saveBtn.setEnabled(!waiting);
                                        if (moveFocus) saveBtn.requestFocus();
                                    });
                                installer[0].tryNext();
                            }));
                    return;
                }
                busy[0] = true;
                actionBtn.setEnabled(false);
                status.setText(R.string.update_checking);
                Core.ASYNC.execute(() -> checkUpdate(host, dialog, status, actionBtn, busy, pendingPlan, activeMirror));
            });
        });
        dialog.show();
    }

    private static String currentAbi(Context context) throws IOException {
        String[] splits = context.getApplicationInfo().splitSourceDirs;
        String base = context.getApplicationInfo().sourceDir;
        String abi = apkAbi(base);
        if (abi != null) return abi;
        if (splits != null) {
            for (String split : splits) {
                abi = apkAbi(split);
                if (abi != null) return abi;
            }
        }
        throw new IOException("Installed APK has no supported TV ABI");
    }

    private static String apkAbi(String path) throws IOException {
        try (java.util.zip.ZipFile apk = new java.util.zip.ZipFile(path)) {
            if (apk.getEntry("lib/arm64-v8a/libiptv.so") != null) return "arm64-v8a";
            if (apk.getEntry("lib/armeabi-v7a/libiptv.so") != null) return "armeabi-v7a";
            return null;
        }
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
                                    String[] activeMirror) {
        try {
            String abi = currentAbi(host);
            String manifestJson = null;
            String chosenMirror = "";
            Exception lastError = null;
            if (!BuildFlags.UPDATE_MANIFEST_URL.isEmpty()) {
                manifestJson = downloadText(BuildFlags.UPDATE_MANIFEST_URL);
            } else {
                String canonicalUrl = githubManifestUrl(abi);
                for (String prefix : MIRROR_PREFIXES) {
                    try {
                        manifestJson = downloadText(applyMirror(prefix, canonicalUrl));
                        chosenMirror = prefix;
                        break;
                    } catch (Exception e) {
                        lastError = e;
                    }
                }
            }
            if (manifestJson == null) {
                throw lastError != null ? lastError : new IllegalStateException("manifestUnavailable");
            }
            activeMirror[0] = chosenMirror;
            File baseApk = new File(host.getApplicationInfo().sourceDir);
            String baseSha = sha256File(baseApk);
            JSONObject req = new JSONObject()
                .put("kind", "update")
                .put("input", new JSONObject()
                    .put("action", "plan")
                    .put("manifest", manifestJson)
                    .put("current_build", currentBuild(host))
                    .put("current_abi", abi)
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
            host.runOnUiThread(() -> {
                busy[0] = false;
                actionBtn.setEnabled(true);
                if (!dialog.isShowing()) return;
                status.setText(R.string.update_error_failed);
            });
        }
    }

    interface PreparedUpdate {
        void ready(File apk);
    }

    private static void prepareUpdate(LiveActivity host, AlertDialog dialog, TextView status,
                                       Button actionBtn, boolean[] busy,
                                       java.util.concurrent.atomic.AtomicBoolean cancelled,
                                       JSONObject plan, String preferredMirror, PreparedUpdate prepared) {
        File patchFile = null;
        File stagedApk = null;
        boolean handedOff = false;
        try {
            File workDir = UpdateApkProvider.directory(host);
            if (!workDir.isDirectory() && !workDir.mkdirs() && !workDir.isDirectory()) {
                throw new IOException("Update cache unavailable");
            }
            UpdateApkProvider.removeExpiredFiles(workDir);
            patchFile = File.createTempFile("update-", ".hvd1", workDir);
            stagedApk = File.createTempFile("update-", ".apk", workDir);
            String mode = plan.optString("mode", "full");
            String fullUrl = plan.optString("fullUrl");
            String fullSha = plan.optString("fullSha256");
            boolean ready = false;

            if ("delta".equals(mode)) {
                try {
                    postStatus(host, dialog, status, host.getString(R.string.update_downloading, 0));
                    String patchSha = downloadFileWithFallback(plan.optString("url"), preferredMirror,
                        patchFile, plan.optLong("size"), cancelled,
                        pct -> postStatus(host, dialog, status, host.getString(R.string.update_downloading, pct)));
                    if (cancelled.get()) return;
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
                    if (cancelled.get()) return;
                    ready = false;
                }
            }

            if (!ready) {
                if (cancelled.get()) return;
                postStatus(host, dialog, status, host.getString(R.string.update_downloading, 0));
                String dlSha = downloadFileWithFallback(fullUrl, preferredMirror, stagedApk,
                    plan.optLong("fullSize"), cancelled,
                    pct -> postStatus(host, dialog, status, host.getString(R.string.update_downloading, pct)));
                if (cancelled.get()) return;
                if (!dlSha.equalsIgnoreCase(fullSha)) {
                    throw new IllegalStateException("fullChecksumMismatch");
                }
            }

            if (cancelled.get()) return;
            postStatus(host, dialog, status, host.getString(R.string.update_verifying));
            if (!verifyUpdatePackage(host, stagedApk, plan.optLong("latestBuild"))) {
                host.runOnUiThread(() -> {
                    busy[0] = false;
                    actionBtn.setEnabled(true);
                    if (dialog.isShowing()) status.setText(R.string.update_error_signature);
                });
                return;
            }

            if (cancelled.get()) return;
            File verifiedApk = stagedApk;
            host.runOnUiThread(() -> prepared.ready(verifiedApk));
            handedOff = true;
        } catch (Exception e) {
            if (cancelled.get()) return;
            host.runOnUiThread(() -> {
                busy[0] = false;
                actionBtn.setEnabled(true);
                if (dialog.isShowing()) status.setText(R.string.update_error_failed);
            });
        } finally {
            cleanupFiles(patchFile, handedOff ? null : stagedApk);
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

    private static String downloadFileWithFallback(String canonicalUrl, String preferredMirror,
                                                   File dest, long expectedSize,
                                                   java.util.concurrent.atomic.AtomicBoolean cancelled,
                                                   ProgressSink sink) throws Exception {
        Exception lastError = null;
        String[] order = new String[MIRROR_PREFIXES.length];
        int idx = 0;
        order[idx++] = preferredMirror != null ? preferredMirror : "";
        for (String prefix : MIRROR_PREFIXES) {
            if (!prefix.equals(order[0]) && idx < order.length) {
                order[idx++] = prefix;
            }
        }
        for (int i = 0; i < idx; i++) {
            if (cancelled.get()) throw new java.io.InterruptedIOException("cancelled");
            try {
                cleanupFiles(dest);
                return downloadFile(applyMirror(order[i], canonicalUrl), dest, expectedSize, cancelled, sink);
            } catch (Exception e) {
                lastError = e;
            }
        }
        throw lastError != null ? lastError : new IllegalStateException("downloadFailed");
    }

    private static final long DOWNLOAD_DEADLINE_MS = 180_000L;

    private static String downloadFile(String urlStr, File dest, long expectedSize,
                                       java.util.concurrent.atomic.AtomicBoolean cancelled,
                                       ProgressSink sink) throws Exception {
        long deadlineMs = android.os.SystemClock.elapsedRealtime() + DOWNLOAD_DEADLINE_MS;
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
                    if (cancelled.get()) throw new java.io.InterruptedIOException("cancelled");
                    if (android.os.SystemClock.elapsedRealtime() > deadlineMs) {
                        throw new java.net.SocketTimeoutException("downloadTimeout");
                    }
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

    private static boolean verifyUpdatePackage(Context ctx, File apkFile, long expectedBuild) {
        try {
            PackageManager pm = ctx.getPackageManager();
            int flags = Build.VERSION.SDK_INT >= 28
                    ? PackageManager.GET_SIGNING_CERTIFICATES : PackageManager.GET_SIGNATURES;
            PackageInfo installed = pm.getPackageInfo(ctx.getPackageName(), flags);
            PackageInfo archive = pm.getPackageArchiveInfo(apkFile.getAbsolutePath(), flags);
            if (archive == null || !installed.packageName.equals(archive.packageName)) return false;
            long build = Build.VERSION.SDK_INT >= 28 ? archive.getLongVersionCode() : archive.versionCode;
            if (build != expectedBuild || build <= currentBuild(ctx)) return false;
            if (Build.VERSION.SDK_INT >= 28) {
                if (installed.signingInfo == null || archive.signingInfo == null) return false;
                return matchingSigners(installed.signingInfo.getApkContentsSigners(),
                        archive.signingInfo.getApkContentsSigners());
            }
            return matchingSigners(installed.signatures, archive.signatures);
        } catch (Exception e) {
            return false;
        }
    }

    private static boolean matchingSigners(Signature[] installed, Signature[] archive) {
        return installed != null && installed.length > 0 && archive != null
                && installed.length == archive.length
                && Arrays.asList(archive).containsAll(Arrays.asList(installed));
    }
}
