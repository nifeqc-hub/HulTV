package tve.engine.core

import java.net.InetSocketAddress
import java.net.Socket
import java.net.URI
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SNIHostName
import javax.net.ssl.SSLPeerUnverifiedException
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

/**
 * Unified live-streaming protocol policy, URL validation/normalization,
 * redirect resolution, TCP/TLS socket factory, and definitive error classification
 * shared across TVEngine and the Android app.
 */
object TVELiveProtocol {
    @Volatile private var mediaRoot: java.io.File? = null
    internal fun useMediaCache(cache: java.io.File) {
        mediaRoot = java.io.File(cache.canonicalFile, "TVEMedia")
    }
    internal fun localMedia(uri: URI): java.io.File? = runCatching {
        val root = mediaRoot ?: return null
        val file = java.io.File(uri).canonicalFile
        file.takeIf { it.path.startsWith(root.path + java.io.File.separator) && it.isFile && it.canRead() }
    }.getOrNull()

    @JvmField val SUPPORTED_SCHEMES: Set<String> =
        setOf("http", "https", "udp", "rtp", "rtsp", "rtsps", "rtmp", "rtmps")

    @JvmField val DIRECT_SCHEMES: Set<String> =
        setOf("udp", "rtp", "rtsp", "rtsps", "rtmp", "rtmps", "igmp")

    private val NON_RETRYABLE_STARTUP_CODES: Set<String> = setOf(
        "network-tls-handshake",
        "rtsp-401", "rtsp-403", "rtsp-404", "rtsp-410",
        "rtmp-not-found", "rtmp-rejected",
        "http-401", "http-403", "http-404", "http-410", "http-451",
    )

    @JvmStatic
    fun normalizeLiveUrl(rawUrl: String): String {
        val trimmed = rawUrl.trim()
        val sep = trimmed.indexOf("://")
        if (sep <= 0) return trimmed
        val scheme = trimmed.substring(0, sep).lowercase()
        val rest = trimmed.substring(sep + 3)
        return when {
            scheme == "igmp" -> "udp://${rest.removePrefix("@")}"
            (scheme == "udp" || scheme == "rtp") && rest.startsWith("@") -> "$scheme://${rest.substring(1)}"
            else -> trimmed
        }
    }

    @JvmStatic
    fun validateUrl(rawUrl: String): URI {
        val normalized = normalizeLiveUrl(rawUrl)
        val uri = try {
            URI(normalized)
        } catch (_: Exception) {
            throw TVESourceException(TVESourceErrorKind.INVALID_URL, "Malformed URL")
        }
        val scheme = uri.scheme?.lowercase()
        if (scheme == "file" && localMedia(uri) != null) return uri
        if (scheme !in SUPPORTED_SCHEMES || uri.host.isNullOrEmpty() ||
            uri.rawUserInfo != null || uri.rawFragment != null
        ) {
            throw TVESourceException(TVESourceErrorKind.INVALID_URL, "Unsupported URL")
        }
        return uri
    }

    /** Maps schemes handled by native transport onto OwnedCore-compatible canonical URLs. */
    @JvmStatic
    fun canonicalCoreUrl(uri: URI): String {
        val raw = uri.toString()
        val sep = raw.indexOf("://")
        if (sep <= 0) return raw
        return when (raw.substring(0, sep).lowercase()) {
            "rtsps" -> "rtsp://" + raw.substring(sep + 3)
            "rtmp" -> "http://" + raw.substring(sep + 3)
            "rtmps" -> "https://" + raw.substring(sep + 3)
            else -> raw
        }
    }

    @JvmStatic
    fun isDirectScheme(uri: URI): Boolean =
        uri.scheme?.lowercase() in DIRECT_SCHEMES

    @JvmStatic
    fun isNonRetryableStartupError(code: String?): Boolean =
        code != null && code in NON_RETRYABLE_STARTUP_CODES

    @JvmStatic
    fun isDefinitiveSourceError(message: String?): Boolean {
        return when (val code = message?.lowercase()) {
            "network-dns", "network-no-route", "network-connect", "network-offline",
            "network-tls-handshake", "network-ssl", "invalid_url", "authorization-required",
            "access-denied" -> true
            else -> isNonRetryableStartupError(code)
        }
    }

    /**
     * Parses a redirect Location header tolerating unencoded spaces/pipes/non-ASCII while
     * preserving IPv6 brackets in authority and query-only `?sig=...` references.
     */
    @JvmStatic
    fun parseLocationUri(raw: String): URI {
        val trimmed = raw.trim()
        runCatching { return URI(trimmed) }
        val schemeEnd = trimmed.indexOf("://")
        val authorityStart = if (schemeEnd >= 0) schemeEnd + 3 else if (trimmed.startsWith("//")) 2 else -1
        val authorityEnd = if (authorityStart >= 0) {
            listOf('/', '?', '#').map { trimmed.indexOf(it, authorityStart) }.filter { it >= 0 }.minOrNull()
                ?: trimmed.length
        } else -1
        val sb = StringBuilder(trimmed.length + 16)
        for (i in trimmed.indices) {
            val ch = trimmed[i]
            val inAuthority = authorityStart in 0..i && i < authorityEnd
            val safe = ch in 'a'..'z' || ch in 'A'..'Z' || ch in '0'..'9' ||
                ch in "-._~:/?#@!$&'()*+,;=%" || (inAuthority && (ch == '[' || ch == ']'))
            if (safe) {
                sb.append(ch)
            } else {
                for (b in ch.toString().toByteArray(Charsets.UTF_8)) {
                    val v = b.toInt() and 0xff
                    sb.append('%')
                    sb.append("0123456789ABCDEF"[v ushr 4])
                    sb.append("0123456789ABCDEF"[v and 0x0f])
                }
            }
        }
        return URI(sb.toString())
    }

    @JvmStatic
    fun resolveLocationUri(base: URI, location: String): URI {
        val ref = parseLocationUri(location)
        return if (ref.scheme == null && ref.rawAuthority == null && ref.rawPath.isNullOrEmpty() && ref.rawQuery != null) {
            URI(base.toString().substringBefore('#').substringBefore('?') + "?" + ref.rawQuery)
        } else {
            base.resolve(ref)
        }
    }

    /**
     * Resolves an SDP `a=control:` URI against an RTSP base URL without corrupting `?query`.
     * Example: base `rtsp://host/live?token=1` + control `trackID=0` -> `rtsp://host/live/trackID=0?token=1`.
     */
    @JvmStatic
    fun resolveSdpControlUrl(baseUrl: String, controlValue: String): String? {
        val value = controlValue.trim()
        if (value.isEmpty() || value == "*") return null
        val lower = value.lowercase()
        if (lower.startsWith("rtsp://") || lower.startsWith("rtsps://")) return value
        val baseClean = baseUrl.trim().substringBefore('#')
        val qIdx = baseClean.indexOf('?')
        val baseWithoutQuery = if (qIdx >= 0) baseClean.substring(0, qIdx) else baseClean
        val baseQuery = if (qIdx >= 0) baseClean.substring(qIdx + 1) else null
        val baseWithSlash = if (baseWithoutQuery.endsWith("/")) baseWithoutQuery else "$baseWithoutQuery/"
        val resolved = runCatching { URI(baseWithSlash).resolve(value) }.getOrNull() ?: return null
        val resolvedStr = resolved.toString()
        return if (resolved.rawQuery == null && !baseQuery.isNullOrEmpty()) {
            "$resolvedStr?$baseQuery"
        } else {
            resolvedStr
        }
    }

    /** Opens a TCP or verified TLS (SNI + default HostnameVerifier) socket with bounded connect timeout. */
    internal fun openTcpOrTlsSocket(host: String, port: Int, tls: Boolean, timeoutMs: Int): Socket {
        return if (tls) {
            val ssl = SSLSocketFactory.getDefault().createSocket() as SSLSocket
            try {
                ssl.soTimeout = timeoutMs
                ssl.tcpNoDelay = true
                ssl.connect(InetSocketAddress(host, port), timeoutMs)
                runCatching {
                    val params = ssl.sslParameters
                    params.serverNames = listOf(SNIHostName(host))
                    ssl.sslParameters = params
                }
                ssl.startHandshake()
                if (!HttpsURLConnection.getDefaultHostnameVerifier().verify(host, ssl.session)) {
                    throw SSLPeerUnverifiedException("Hostname verification failed")
                }
                ssl
            } catch (e: Throwable) {
                runCatching { ssl.close() }
                throw e
            }
        } else {
            Socket().also { s ->
                try {
                    s.soTimeout = timeoutMs
                    s.tcpNoDelay = true
                    s.connect(InetSocketAddress(host, port), timeoutMs)
                } catch (e: Throwable) {
                    runCatching { s.close() }
                    throw e
                }
            }
        }
    }
}
