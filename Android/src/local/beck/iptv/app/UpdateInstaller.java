package local.beck.iptv;

import android.app.AlertDialog;
import android.app.PendingIntent;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import android.util.Log;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.util.Iterator;
import java.util.UUID;

final class UpdateInstaller {
    private static final String TAG = "UpdateInstaller";
    private static final String[] APK_ACTIONS = {Intent.ACTION_INSTALL_PACKAGE, Intent.ACTION_VIEW};
    private static final long CONFIRMATION_TIMEOUT_MS = 15_000;
    private static final long RESULT_TIMEOUT_MS = 180_000;

    interface Status {
        void show(int message, boolean waiting, boolean canRetry);
    }

    final File apk;
    private final LiveActivity host;
    private final AlertDialog dialog;
    private final Status status;
    private int nextAction;
    private boolean sessionRequested;

    UpdateInstaller(LiveActivity host, AlertDialog dialog, File apk, Status status) {
        this.host = host;
        this.dialog = dialog;
        this.apk = apk;
        this.status = status;
    }

    void tryNext() {
        if (!windowActive()) {
            status.show(R.string.update_installer_resume, false, true);
            return;
        }
        if (Build.VERSION.SDK_INT >= 26 && !host.getPackageManager().canRequestPackageInstalls()) {
            status.show(R.string.update_permission_required, false, true);
            if (!start(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:" + host.getPackageName())))) {
                start(new Intent(Settings.ACTION_SECURITY_SETTINGS));
            }
            return;
        }

        // AOSP installers before Android 7 use file URIs for direct APK installation.
        if (Build.VERSION.SDK_INT < 24 && !sessionRequested) {
            requestSession();
            return;
        }
        while (nextAction < APK_ACTIONS.length) {
            String action = APK_ACTIONS[nextAction++];
            if (openApk(action)) {
                status.show(R.string.update_installer_opened, false,
                        nextAction < APK_ACTIONS.length || !sessionRequested);
                return;
            }
        }
        if (sessionRequested) {
            status.show(R.string.update_error_install, false, false);
            return;
        }
        requestSession();
    }

    private void requestSession() {
        sessionRequested = true;
        status.show(R.string.update_installer_waiting, true, false);
        Core.ASYNC.execute(this::stageSession);
    }

    private boolean windowActive() {
        return dialog.isShowing() && !host.isFinishing() && !host.isDestroyed()
                && dialog.getWindow() != null && dialog.getWindow().getDecorView().hasWindowFocus();
    }

    private boolean openApk(String action) {
        Uri uri = UpdateApkProvider.uri(host, apk);
        Intent intent = new Intent(action)
                .setDataAndType(uri, UpdateApkProvider.APK_MIME_TYPE)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        intent.setClipData(ClipData.newRawUri("HulTV.apk", uri));
        PackageManager pm = host.getPackageManager();
        int queryFlags = PackageManager.MATCH_DEFAULT_ONLY | PackageManager.GET_RESOLVED_FILTER;
        for (ResolveInfo match : pm.queryIntentActivities(intent, queryFlags)) {
            if (match.activityInfo == null || !match.activityInfo.exported) continue;
            int flags = match.activityInfo.applicationInfo.flags;
            if ((flags & (ApplicationInfo.FLAG_SYSTEM | ApplicationInfo.FLAG_UPDATED_SYSTEM_APP)) == 0) continue;
            if (Intent.ACTION_VIEW.equals(action) && !acceptsApkMimeType(match)) continue;
            Intent explicit = new Intent(intent).setComponent(
                    new ComponentName(match.activityInfo.packageName, match.activityInfo.name));
            if (start(explicit)) return true;
        }
        return false;
    }

    private static boolean acceptsApkMimeType(ResolveInfo handler) {
        Iterator<String> types = handler.filter == null ? null : handler.filter.typesIterator();
        if (types == null) return false;
        while (types.hasNext()) {
            if (UpdateApkProvider.APK_MIME_TYPE.equals(types.next())) return true;
        }
        return false;
    }

    private boolean start(Intent intent) {
        try {
            host.startActivity(intent);
            return true;
        } catch (ActivityNotFoundException | SecurityException error) {
            Log.w(TAG, "Activity unavailable for " + intent.getAction() + ": "
                    + error.getClass().getSimpleName());
            return false;
        }
    }

    private void stageSession() {
        PackageInstaller installer = host.getPackageManager().getPackageInstaller();
        int sessionId = -1;
        try {
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
                    PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(host.getPackageName());
            params.setSize(apk.length());
            if (Build.VERSION.SDK_INT >= 33) {
                params.setPackageSource(PackageInstaller.PACKAGE_SOURCE_DOWNLOADED_FILE);
            }
            if (Build.VERSION.SDK_INT >= 31) {
                params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED);
            }
            sessionId = installer.createSession(params);
            try (PackageInstaller.Session session = installer.openSession(sessionId);
                 FileInputStream in = new FileInputStream(apk);
                 OutputStream out = session.openWrite("base.apk", 0, apk.length())) {
                copy(in, out);
                session.fsync(out);
            }
            int stagedSession = sessionId;
            host.runOnUiThread(() -> new InstallConfirmation(installer, stagedSession).commit());
        } catch (IOException | RuntimeException error) {
            if (sessionId != -1) abandon(installer, sessionId);
            Log.w(TAG, "Could not stage install session: " + error.getClass().getSimpleName());
            host.runOnUiThread(() -> status.show(R.string.update_error_install, false,
                    nextAction < APK_ACTIONS.length));
        }
    }

    static void copy(FileInputStream in, OutputStream out) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        int length;
        while ((length = in.read(buffer)) != -1) out.write(buffer, 0, length);
    }

    private static void abandon(PackageInstaller installer, int sessionId) {
        try {
            installer.abandonSession(sessionId);
        } catch (IllegalArgumentException | IllegalStateException | SecurityException ignored) {
            // The system may have already closed the session.
        }
    }

    private final class InstallConfirmation extends BroadcastReceiver {
        private final PackageInstaller installer;
        private final int sessionId;
        private final Context context = host.getApplicationContext();
        private final String action = host.getPackageName() + ".UPDATE." + UUID.randomUUID();
        private final Runnable timeout = () -> finish(R.string.update_error_install, true, false);
        private final Runnable resultTimeout = this::close;
        private PendingIntent callback;
        private boolean approvalOpened;
        private boolean registered;

        InstallConfirmation(PackageInstaller installer, int sessionId) {
            this.installer = installer;
            this.sessionId = sessionId;
        }

        void commit() {
            if (!windowActive()) {
                finish(R.string.update_installer_resume, true, true);
                return;
            }
            try (PackageInstaller.Session session = installer.openSession(sessionId)) {
                IntentFilter filter = new IntentFilter(action);
                if (Build.VERSION.SDK_INT >= 33) {
                    context.registerReceiver(this, filter, Context.RECEIVER_NOT_EXPORTED);
                } else {
                    context.registerReceiver(this, filter);
                }
                registered = true;
                int flags = Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0;
                callback = PendingIntent.getBroadcast(context, sessionId,
                        new Intent(action).setPackage(host.getPackageName()), flags);
                session.commit(callback.getIntentSender());
                host.clock.postDelayed(timeout, CONFIRMATION_TIMEOUT_MS);
            } catch (IOException | RuntimeException error) {
                Log.w(TAG, "Could not commit install session: " + error.getClass().getSimpleName());
                finish(R.string.update_error_install, true, false);
            }
        }

        @Override public void onReceive(Context context, Intent result) {
            if (!action.equals(result.getAction())
                    || result.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1) != sessionId) return;
            int code = result.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
            if (code == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                if (!windowActive()) {
                    finish(R.string.update_installer_resume, true, true);
                    return;
                }
                @SuppressWarnings("deprecation")
                Intent confirm = result.getParcelableExtra(Intent.EXTRA_INTENT);
                if (approvalOpened) return;
                if (confirm == null || !start(confirm)) {
                    finish(R.string.update_error_install, true, false);
                    return;
                }
                approvalOpened = true;
                host.clock.removeCallbacks(timeout);
                host.clock.postDelayed(resultTimeout, RESULT_TIMEOUT_MS);
                status.show(R.string.update_installer_opened, false,
                        nextAction < APK_ACTIONS.length);
            } else if (code == PackageInstaller.STATUS_SUCCESS) {
                finish(R.string.update_installer_completed, false, false);
            } else {
                Log.w(TAG, "Install session rejected: status " + code);
                int message = code == PackageInstaller.STATUS_FAILURE_BLOCKED
                        ? R.string.update_installer_blocked : R.string.update_error_install;
                finish(message, false, false);
            }
        }

        private void finish(int message, boolean abandonSession, boolean retry) {
            close();
            if (abandonSession) Core.ASYNC.execute(() -> abandon(installer, sessionId));
            if (retry) sessionRequested = false;
            status.show(message, false, retry || nextAction < APK_ACTIONS.length);
        }

        private void close() {
            host.clock.removeCallbacks(timeout);
            host.clock.removeCallbacks(resultTimeout);
            if (registered) {
                context.unregisterReceiver(this);
                registered = false;
            }
            if (callback != null) callback.cancel();
        }
    }
}
