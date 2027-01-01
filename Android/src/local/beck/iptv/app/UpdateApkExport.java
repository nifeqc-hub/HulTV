package local.beck.iptv;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;

final class UpdateApkExport {
    static final int REQUEST_CODE = 0x4854;
    private static final String APK_FILENAME = "HulTV-update.apk";

    private UpdateApkExport() {}

    static boolean chooseDestination(LiveActivity host, File apk) {
        Intent create = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType(UpdateApkProvider.APK_MIME_TYPE)
                .putExtra(Intent.EXTRA_TITLE, APK_FILENAME);
        try {
            host.startActivityForResult(create, REQUEST_CODE);
            return true;
        } catch (ActivityNotFoundException | SecurityException error) {
            if (Build.VERSION.SDK_INT >= 29) {
                Core.ASYNC.execute(() -> saveToDownloads(host, apk));
            } else {
                Core.ASYNC.execute(() -> saveToLegacyDownloads(host, apk));
            }
            return false;
        }
    }

    static void finishSelection(LiveActivity host, File apk, int resultCode, Intent result) {
        if (apk == null || resultCode != Activity.RESULT_OK || result == null || result.getData() == null) return;
        Core.ASYNC.execute(() -> {
            try {
                write(host.getContentResolver(), apk, result.getData());
                report(host, R.string.update_apk_saved);
            } catch (IOException | RuntimeException e) {
                report(host, R.string.update_apk_save_failed);
            }
        });
    }

    private static void saveToDownloads(LiveActivity host, File apk) {
        ContentResolver resolver = host.getContentResolver();
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, APK_FILENAME);
        values.put(MediaStore.MediaColumns.MIME_TYPE, UpdateApkProvider.APK_MIME_TYPE);
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
        values.put(MediaStore.MediaColumns.IS_PENDING, 1);
        Uri destination = null;
        try {
            destination = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
            if (destination == null) throw new IOException("Downloads unavailable");
            write(resolver, apk, destination);
            values.clear();
            values.put(MediaStore.MediaColumns.IS_PENDING, 0);
            if (resolver.update(destination, values, null, null) == 0) {
                throw new IOException("Could not publish APK");
            }
            report(host, R.string.update_apk_saved);
        } catch (IOException | RuntimeException error) {
            if (destination != null) {
                try {
                    resolver.delete(destination, null, null);
                } catch (RuntimeException ignored) {
                    // The media provider may be unavailable.
                }
            }
            report(host, R.string.update_apk_save_failed);
        }
    }

    private static void saveToLegacyDownloads(LiveActivity host, File apk) {
        File destination = null;
        try {
            File directory = host.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
            if (directory == null) {
                report(host, R.string.update_manual_download);
                return;
            }
            destination = File.createTempFile("HulTV-update-", ".apk", directory);
            try (FileInputStream input = new FileInputStream(apk);
                 FileOutputStream output = new FileOutputStream(destination)) {
                UpdateInstaller.copy(input, output);
            }
            String location = "Android/data/" + host.getPackageName() + "/files/"
                    + Environment.DIRECTORY_DOWNLOADS + "/" + destination.getName();
            report(host, R.string.update_apk_saved_location, location);
        } catch (IOException | RuntimeException error) {
            if (destination != null) destination.delete();
            report(host, R.string.update_apk_save_failed);
        }
    }

    private static void write(ContentResolver resolver, File apk, Uri destination) throws IOException {
        try (FileInputStream input = new FileInputStream(apk);
             OutputStream output = resolver.openOutputStream(destination, "w")) {
            if (output == null) throw new IOException("Cannot open APK destination");
            UpdateInstaller.copy(input, output);
        }
    }

    private static void report(LiveActivity host, int message, Object... arguments) {
        host.runOnUiThread(() -> {
            if (!host.isFinishing() && !host.isDestroyed()) {
                android.widget.Toast.makeText(host, host.getString(message, arguments),
                        android.widget.Toast.LENGTH_LONG).show();
            }
        });
    }
}
