package tve.engine.core

import java.net.CookieManager
import java.net.CookiePolicy
import java.net.HttpURLConnection
import java.net.URI

/** Private to one transport. Never install a process-wide CookieHandler or forward a
 * previous hop's headers. Explicit origins also isolate tenants on different ports. */
internal class TVEPlaybackHttp(private val headers: TVERequestHeaders) {
    private val jars = LinkedHashMap<String, CookieManager>(4, 0.75f, true)

    private fun origin(uri: URI): String? {
        val host = uri.host?.lowercase() ?: return null
        val scheme = uri.scheme?.lowercase() ?: return null
        val port = if (uri.port >= 0) uri.port else if (scheme == "https") 443 else 80
        return "$scheme://$host:$port"
    }

    fun sendsReferer(uri: URI): Boolean = headers.referer != null &&
        headers.origin != null && TVERustMediaTransport.sameOrigin(headers.origin, uri)

    fun configure(conn: HttpURLConnection, uri: URI): Boolean {
        headers.userAgent?.let { conn.setRequestProperty("User-Agent", it) }
        if (sendsReferer(uri)) conn.setRequestProperty("Referer", headers.referer)
        val key = origin(uri) ?: return false
        val jar = synchronized(jars) { jars[key] } ?: return false
        return runCatching {
            val values = synchronized(jar) { jar.get(uri, emptyMap())["Cookie"] }
            val value = values?.joinToString("; ").orEmpty()
            if (value.isEmpty() || value.length > 8192 || value.any { it.isISOControl() }) false
            else {
                conn.setRequestProperty("Cookie", value)
                true
            }
        }.getOrDefault(false)
    }

    fun receive(conn: HttpURLConnection, uri: URI) {
        // Ignore malformed or excessive cookies without aborting playback.
        runCatching {
            if (conn.getHeaderField("Set-Cookie") == null) return
            val key = origin(uri) ?: return
            val cookies = conn.headerFields.entries.firstOrNull { "Set-Cookie".equals(it.key, true) }
                ?.value?.take(16)?.filter { it.length <= 4096 } ?: return
            if (cookies.isEmpty()) return
            val jar = synchronized(jars) {
                jars[key] ?: CookieManager(null, CookiePolicy.ACCEPT_ORIGINAL_SERVER).also {
                    if (jars.size >= 8) jars.remove(jars.keys.first())
                    jars[key] = it
                }
            }
            synchronized(jar) {
                jar.put(uri, mapOf("Set-Cookie" to cookies))
                if (jar.cookieStore.cookies.size > 32) jar.cookieStore.removeAll()
            }
        }
    }

    companion object {
        fun redirect(base: URI, location: String): URI =
            TVELiveProtocol.resolveLocationUri(base, location)
    }
}
