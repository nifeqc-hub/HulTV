package tve.engine.core

import java.net.HttpURLConnection
import java.net.URI
import java.security.MessageDigest
import java.security.SecureRandom

/** Correlate requests within one process without keeping a URL-to-ID table or persisting the salt. */
object TVEPlaybackDiagnostics {
    private val salt by lazy { ByteArray(16).also { SecureRandom().nextBytes(it) } }
    private const val HEX = "0123456789abcdef"

    @JvmStatic fun fingerprint(value: String?): String {
        if (value.isNullOrEmpty()) return "-"
        return runCatching {
            val digest = MessageDigest.getInstance("SHA-256")
            digest.update(salt)
            val bytes = digest.digest(value.toByteArray(Charsets.UTF_8))
            buildString(12) {
                for (i in 0..5) {
                    val b = bytes[i].toInt() and 255
                    append(HEX[b ushr 4]).append(HEX[b and 15])
                }
            }
        }.getOrDefault("unknown")
    }

    @JvmStatic fun address(value: String): String =
        runCatching { address(URI(value)) }.getOrDefault("address=invalid")

    internal fun address(uri: URI): String {
        val scheme = when (uri.scheme?.lowercase()) {
            "https" -> "https"
            "http" -> "http"
            "udp" -> "udp"
            "rtp" -> "rtp"
            "rtsp" -> "rtsp"
            "rtsps" -> "rtsps"
            "rtmp" -> "rtmp"
            "rtmps" -> "rtmps"
            else -> "other"
        }
        val path = uri.rawPath.orEmpty()
        val format = when (path.substringAfterLast('.', "").lowercase()) {
            "m3u8", "m3u" -> "hls"
            "mpd" -> "dash"
            "flv" -> "flv"
            "ts" -> "ts"
            "mp4", "m4s", "m4v", "m4a" -> "mp4"
            else -> when (scheme) {
                "udp", "rtp", "rtsp", "rtsps" -> "ts"
                "rtmp", "rtmps" -> "flv"
                else -> "other"
            }
        }
        val query = uri.rawQuery.orEmpty()
        val count = if (query.isEmpty()) 0 else 1 + query.count { it == '&' }
        return "scheme=$scheme host=${fingerprint(uri.host?.lowercase())} port=${uri.port}" +
            " path=${fingerprint(path)} format=$format queryCount=$count queryId=${fingerprint(query)}" +
            " userInfo=${uri.rawUserInfo != null}"
    }

    internal fun redirect(from: URI, to: URI): String {
        val change = when {
            from.rawQuery == to.rawQuery -> "same"
            to.rawQuery.isNullOrEmpty() -> "removed"
            from.rawQuery.isNullOrEmpty() -> "added"
            else -> "changed"
        }
        return "sameOrigin=${TVERustMediaTransport.sameOrigin(from, to)}" +
            " pathChanged=${from.rawPath != to.rawPath} queryChange=$change target=[${address(to)}]"
    }

    /** Only read already available headers. Never log server-controlled text, cookies or challenges. */
    internal fun response(conn: HttpURLConnection): String = runCatching {
        val type = when (conn.getHeaderField("Content-Type")?.substringBefore(';')?.trim()?.lowercase()) {
            "application/x-mpegurl", "application/vnd.apple.mpegurl", "audio/mpegurl" -> "hls"
            "application/dash+xml" -> "dash"
            "video/x-flv", "flv-application/octet-stream" -> "flv"
            "video/mp2t" -> "ts"
            "video/mp4", "audio/mp4" -> "mp4"
            "text/html" -> "html"
            "application/json" -> "json"
            "text/plain" -> "text"
            null -> "none"
            else -> "other"
        }
        "type=$type setCookie=${conn.getHeaderField("Set-Cookie") != null}" +
            " challenge=${conn.getHeaderField("WWW-Authenticate") != null}"
    }.getOrDefault("type=unknown")
}
