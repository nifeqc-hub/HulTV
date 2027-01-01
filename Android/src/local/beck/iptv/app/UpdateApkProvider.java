package local.beck.iptv;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.regex.Pattern;

/** Grants the system installer read access to a single verified APK. */
public final class UpdateApkProvider extends ContentProvider {
    static final String APK_MIME_TYPE = "application/vnd.android.package-archive";
    private static final String AUTHORITY_SUFFIX = ".update.apk";
    private static final Pattern APK_NAME = Pattern.compile("update-[0-9]+\\.apk");
    private static final Pattern CACHE_NAME = Pattern.compile("update-[0-9]+\\.(apk|hvd1)");

    static File directory(Context context) {
        return new File(context.getCacheDir(), "update-installer");
    }

    static Uri uri(Context context, File apk) {
        return new Uri.Builder().scheme("content")
                .authority(context.getPackageName() + AUTHORITY_SUFFIX)
                .appendPath(apk.getName()).build();
    }

    static void removeExpiredFiles(File directory) {
        long cutoff = System.currentTimeMillis() - TimeUnit.DAYS.toMillis(1);
        File[] expired = directory.listFiles(file ->
                CACHE_NAME.matcher(file.getName()).matches() && file.lastModified() < cutoff);
        if (expired == null) return;
        for (File file : expired) file.delete();
    }

    @Override public boolean onCreate() {
        return true;
    }

    @Override public String getType(Uri uri) {
        return fileForUri(uri) == null ? null : APK_MIME_TYPE;
    }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        File file = fileForUri(uri);
        if (file == null || !"r".equals(mode)) throw new FileNotFoundException();
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection,
                                  String[] selectionArgs, String sortOrder) {
        String[] columns = projection == null
                ? new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE} : projection;
        MatrixCursor result = new MatrixCursor(columns, 1);
        File file = fileForUri(uri);
        if (file == null) return result;
        Object[] row = new Object[columns.length];
        for (int i = 0; i < columns.length; i++) {
            if (OpenableColumns.DISPLAY_NAME.equals(columns[i])) row[i] = "HulTV.apk";
            else if (OpenableColumns.SIZE.equals(columns[i])) row[i] = file.length();
        }
        result.addRow(row);
        return result;
    }

    private File fileForUri(Uri uri) {
        List<String> path = uri.getPathSegments();
        return path.size() == 1 ? cachedApk(getContext(), path.get(0)) : null;
    }

    static File cachedApk(Context context, String name) {
        if (name == null || !APK_NAME.matcher(name).matches()) return null;
        File file = new File(directory(context), name);
        return file.isFile() ? file : null;
    }

    @Override public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override public int update(Uri uri, ContentValues values, String selection, String[] selectionArgs) {
        throw new UnsupportedOperationException();
    }

    @Override public int delete(Uri uri, String selection, String[] selectionArgs) {
        throw new UnsupportedOperationException();
    }
}
