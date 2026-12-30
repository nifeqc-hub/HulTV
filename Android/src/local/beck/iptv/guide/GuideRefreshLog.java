package local.beck.iptv;

import android.util.Log;
import java.io.IOException;
import java.io.InterruptedIOException;
import java.net.ConnectException;
import java.net.SocketTimeoutException;
import java.net.UnknownHostException;
import java.nio.charset.CharacterCodingException;
import javax.net.ssl.SSLException;

final class GuideRefreshLog {
    private static final String TAG = "IPTVGuideRefresh";

    private GuideRefreshLog() {}

    static final class HttpFailure extends IOException {
        final int status;
        HttpFailure(int status) { this.status = status; }
    }

    static final class ImportFailure extends IOException {
        ImportFailure(IllegalStateException cause) { super(cause); }
    }

    static void result(int slot, String stage, String outcome, int count) {
        Log.i(TAG, "slot=" + slot + " stage=" + stage + " outcome=" + outcome + " count=" + count);
    }

    static void failure(int slot, String stage, Exception error) {
        Log.w(TAG, "slot=" + slot + " stage=" + stage + " outcome=" + reason(error));
    }

    // Never emit the original exception message, URL, or credential.
    static String reason(Exception error) {
        if (error instanceof HttpFailure) return "http_" + ((HttpFailure) error).status;
        if (error instanceof SocketTimeoutException) return "timeout";
        if (error instanceof InterruptedIOException) return "cancelled";
        if (error instanceof UnknownHostException) return "dns";
        if (error instanceof ConnectException) return "connection";
        if (error instanceof SSLException) return "tls";
        if (error instanceof CharacterCodingException) return "encoding";
        if (error instanceof ImportFailure) return coreReason(error.getCause(), "guide_import_rejected");
        if (error instanceof IllegalStateException) return coreReason(error, "request_rejected");
        return "io_error";
    }

    private static String coreReason(Throwable error, String fallback) {
        String code = error.getMessage();
        if (code == null) return fallback;
        switch (code) {
            case "emptyPlaylist": case "invalidPlaylist": case "invalidSource": case "staleSource":
            case "invalidGuide": case "invalidGuideSource": case "guideLimit":
            case "guideCancelled": case "staleGuideSource": case "noReply":
                return code;
            default:
                return fallback;
        }
    }
}
