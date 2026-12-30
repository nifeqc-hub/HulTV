package tve.engine.core

import org.json.JSONArray
import tve.rust.v0.ContractScope
import tve.rust.v0.FetchRequest
import tve.rust.v0.clockNowNs
import java.net.HttpURLConnection
import java.net.URI
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** One optional, same-origin GET authorized by the current Rust startup plan. */
internal class RecoveryAudioPrefetch(
    private val headers: TVERequestHeaders,
    private val http: TVEPlaybackHttp,
    private val onReturned: () -> Unit,
) {
    private val lock = Any()
    private var attempted = false
    private var stopped = false
    private var running = false
    private var transfer: Transfer? = null

    val isJoined: Boolean get() = synchronized(lock) { !running }

    fun takeOrStart(request: FetchRequest, scope: ContractScope): ByteArray? {
        val previous = synchronized(lock) {
            if (stopped) return null
            if (!attempted) {
                attempted = true
                start(request, scope)
                return null
            }
            transfer.also { transfer = null }
        } ?: return null
        try {
            if (previous.uri.toString() != request.url) return null
            val now = clockNowNs()
            if (now >= request.deadlineNs) return null
            val wait = minOf(50_000_000uL, (request.deadlineNs - now) / 8uL)
            if (!previous.done.await(wait.toLong(), TimeUnit.NANOSECONDS)) return null
            return previous.body?.takeIf { it.size.toULong() <= request.maximumBytes }
        } finally {
            previous.cancel()
        }
    }

    private fun start(request: FetchRequest, scope: ContractScope) {
        val output = ByteArray(32 * 1024)
        val next = runCatching {
            val status = TVERustMediaBuffer.api.tve_rust_split_startup_plan(
                1, scope.resourceScopeHandle().toLong(), request.id.toLong(), output, output.size.toLong()
            )
            if (status != 0) return
            val end = output.indexOf(0)
            if (end <= 0) return
            val plan = JSONArray(String(output, 0, end, Charsets.UTF_8))
            val entry = plan.optJSONObject(0) ?: return
            if (plan.length() != 1 || entry.optString("kind") != "media") return
            val uri = URI(entry.getString("url"))
            val maximum = entry.getInt("maximum")
            if (!TVERustMediaTransport.sameOrigin(URI(request.url), uri) || maximum !in 1..262144) return
            Transfer(uri, maximum, request.deadlineNs)
        }.getOrNull() ?: return
        transfer = next
        running = true
        Thread({
            try {
                next.download()
            } finally {
                synchronized(lock) { running = false }
                next.done.countDown()
                onReturned()
            }
        }, "TVEngine.recovery-audio").apply { isDaemon = true }.start()
    }

    fun cancel() {
        val current = synchronized(lock) {
            stopped = true
            transfer.also { transfer = null }
        }
        current?.cancel()
    }

    private inner class Transfer(val uri: URI, val maximum: Int, val deadline: ULong) {
        val done = CountDownLatch(1)
        @Volatile var body: ByteArray? = null
            private set
        @Volatile private var cancelled = false
        private val connection = java.util.concurrent.atomic.AtomicReference<HttpURLConnection>()

        fun cancel() {
            cancelled = true
            connection.getAndSet(null)?.disconnect()
        }

        fun download() {
            try {
                val now = clockNowNs()
                if (cancelled || now >= deadline) return
                val timeout = ((deadline - now) / 1_000_000uL).coerceIn(1uL, 2_000uL).toInt()
                val conn = uri.toURL().openConnection() as HttpURLConnection
                connection.set(conn)
                if (cancelled) return
                conn.instanceFollowRedirects = false
                conn.useCaches = false
                conn.connectTimeout = timeout
                conn.readTimeout = timeout
                conn.setRequestProperty("Accept-Encoding", "identity")
                http.configure(conn, uri)
                val encoding = conn.getHeaderField("Content-Encoding")
                val status = conn.responseCode
                http.receive(conn, uri)
                tvePlaybackLog("prefetch attempt=${headers.diagnosticAttempt} mode=recovery-audio status=$status" +
                    " ${TVEPlaybackDiagnostics.address(uri)}")
                if (status != 200 || conn.getHeaderField("Content-Range") != null ||
                    (encoding != null && !encoding.equals("identity", ignoreCase = true))) return
                val length = conn.contentLengthLong
                if (length == 0L || length > maximum) return
                val raw = ByteArray(maximum + 1)
                conn.inputStream.use { input ->
                    var total = 0
                    while (!cancelled && clockNowNs() < deadline && total < raw.size) {
                        val read = input.read(raw, total, raw.size - total)
                        if (read < 0) {
                            if (total > 0 && (length < 0L || length == total.toLong()) &&
                                !cancelled && clockNowNs() < deadline) body = raw.copyOf(total)
                            return
                        }
                        total += read
                    }
                }
            } catch (error: java.io.IOException) {
                if (!cancelled) tvePlaybackLog("prefetch attempt=${headers.diagnosticAttempt} mode=recovery-audio" +
                    " error=${error.diagnosticCode()} ${TVEPlaybackDiagnostics.address(uri)}")
                // The matching Rust request will use the regular transport.
            } finally {
                connection.getAndSet(null)?.disconnect()
            }
        }
    }
}
