package tve.engine.core

import tve.rust.v0.ContinuousHeaderDrain
import tve.rust.v0.ContractScope
import tve.rust.v0.CoreException
import tve.rust.v0.FetchKind
import tve.rust.v0.FetchRequest
import tve.rust.v0.HttpCompletion
import tve.rust.v0.MediaBodyResponse
import tve.rust.v0.MediaBodyDisposition
import tve.rust.v0.abiInfo
import tve.rust.v0.clockNowNs
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URI
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Native HTTP/HTTPS transport for Android/JVM hosts.
 * Owns only actual connection/stream custody; Rust remains the sole policy/redirect/budget authority.
 */
class TVERustMediaTransport(
    private val headers: TVERequestHeaders = TVERequestHeaders(),
    recoveringPlayback: Boolean = false,
    onRecoveryFetchReturned: () -> Unit = {},
) {
    sealed interface BodyReturn {
        data object NotAcquired : BodyReturn
        data object Returned : BodyReturn
        data class Failed(val handle: ULong, val status: Int) : BodyReturn

        val discharged: Boolean
            get() = this is NotAcquired || this is Returned
    }

    class ProbeFailure(val action: Int = 1) : RuntimeException("probe-transport-" + action)
    class NoResponse : RuntimeException("no-response")
    class SlowSegment : RuntimeException("slow-segment")
    class TransientHttpStatus(val statusCode: Int) : RuntimeException("http-$statusCode")

    private sealed interface TransferCheck {
        data object Headers : TransferCheck
        data class Progress(val checkpointNs: ULong) : TransferCheck
        data class FinalAttempt(val checkNs: ULong) : TransferCheck
    }

    class FetchFailure(
        val causeError: Throwable,
        val body: BodyReturn,
    ) : RuntimeException(causeError.diagnosticCode())

    sealed interface FetchReturn {
        data class Body(val buffer: ULong, val completion: HttpCompletion) : FetchReturn
        data class Drained(val receipt: ContinuousHeaderDrain) : FetchReturn
    }

    private val lock = ReentrantLock()
    private var stopping = false
    private val http = TVEPlaybackHttp(headers)
    private val sourceAliases = HashMap<String, URI>()

    fun registerSourceAlias(coreUrl: String, actualUri: URI) {
        lock.withLock { sourceAliases[coreUrl] = actualUri }
    }

    private fun resolveActualUri(coreUrl: String): URI =
        lock.withLock { sourceAliases[coreUrl] } ?: URI(coreUrl)
    private val recoveryAudio = if (recoveringPlayback) {
        RecoveryAudioPrefetch(headers, http, onRecoveryFetchReturned)
    } else null
    private var parked: ActiveRequest? = null
    private val activeConnections = linkedSetOf<ActiveRequest>()
    private var hlsTail: HlsStreamingTail? = null
    private var firstMediaId: ULong? = null
    private var awaitingPrefixDecision = false
    private var firstSegPrefetch: FirstSegmentPrefetch? = null
    private val splitPrefetch = linkedMapOf<String, BackgroundPrefetch>()
    private var aesStartupPrefetch: BackgroundPrefetch? = null
    private class LocalFileStream(
        val url: String,
        val raf: java.io.RandomAccessFile,
        var offset: ULong,
        val totalBytes: ULong,
    )
    private var localFile: LocalFileStream? = null
    private var liveProtocol: TVERustLiveProtocolStream? = null
    @Volatile var lastMediaThroughputBps: Long = 0L
        private set
    @Volatile var ewmaThroughputBps: Long = 0L
        private set

    private fun recordThroughput(bytes: ULong, durationNs: Long) {
        if (bytes == 0uL || durationNs <= 0L) return
        val bps = (bytes.toDouble() * 8_000_000_000.0 / durationNs.toDouble()).toLong().coerceAtLeast(1L)
        lastMediaThroughputBps = bps
        val prev = ewmaThroughputBps
        ewmaThroughputBps = if (prev <= 0L) bps else (prev * 7L + bps * 3L) / 10L
    }

    // A continuous reader parked between windows is idle for this fetch only.
    // Physical retirement still requires the connection to be gone.
    val fetchIdle: Boolean
        get() = lock.withLock {
            val live = parked
            if (live == null) activeConnections.isEmpty() else activeConnections.singleOrNull() === live
        }

    val isJoined: Boolean
        get() = lock.withLock { activeConnections.isEmpty() && parked == null } && recoveryAudio?.isJoined != false

    fun markStopping() {
        val snapshot: List<ActiveRequest>
        val tailToCancel: HlsStreamingTail?
        val firstToCancel: FirstSegmentPrefetch?
        val splitToCancel: List<BackgroundPrefetch>
        val aesToCancel: BackgroundPrefetch?
        lock.withLock {
            stopping = true
            snapshot = activeConnections.toList()
            tailToCancel = hlsTail
            hlsTail = null
            firstToCancel = firstSegPrefetch
            firstSegPrefetch = null
            splitToCancel = splitPrefetch.values.toList()
            splitPrefetch.clear()
            aesToCancel = aesStartupPrefetch
            aesStartupPrefetch = null
        }
        recoveryAudio?.cancel()
        tailToCancel?.cancel()
        firstToCancel?.cancel()
        splitToCancel.forEach { it.cancel() }
        aesToCancel?.cancel()
        snapshot.forEach { it.markStopping() }
    }

    fun cancel() {
        markStopping()
        val snapshot = lock.withLock { activeConnections.toList() }
        snapshot.forEach { it.cancel() }
        lock.withLock {
            parked?.let { activeConnections.remove(it) }
            parked = null
            val f = localFile
            localFile = null
            runCatching { f?.raf?.close() }
            val p = liveProtocol
            liveProtocol = null
            runCatching { p?.cancel() }
        }
    }

    fun fetch(request: FetchRequest, scope: ContractScope): FetchReturn {
        if (request.url.lowercase().startsWith("file://")) {
            return fetchLocalFile(request, scope)
        }
        if (TVERustLiveProtocolFactory.isSupported(request.url)) {
            return fetchLiveProtocol(request, scope)
        }
        beginSplitStartup(request, scope)
        if (request.kind == FetchKind.KEY) {
            beginAesStartupPrefetch(request, scope)
        }
        splitStartupFetch(request, scope)?.let { return it }
        if (request.kind == FetchKind.MEDIA && request.rangeStart == null && request.rangeLength == null) {
            val replayFromStart = lock.withLock {
                if (firstMediaId == null) firstMediaId = request.id
                val retry = awaitingPrefixDecision
                awaitingPrefixDecision = false
                retry
            }
            // Rust rejected the prefix. Only replay bytes retained by the same GET.
            if (replayFromStart) {
                serveHlsStreamingTail(request, scope, replayFromStart = true)?.let { return it }
                tvePlaybackLog("hls-full gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} reused=false")
            }
            val prefetched = recoveryAudio?.takeOrStart(request, scope)
            if (prefetched != null) return publishRecoveryAudio(request, scope, prefetched)
            serveFirstSegmentPrefetch(request, scope)?.let { return it }
            serveAesStartupPrefetch(request, scope)?.let { return it }
        }
        if (request.kind == FetchKind.MEDIA && request.rangeStart != null && request.rangeLength != null) {
            lock.withLock { awaitingPrefixDecision = false }
            serveHlsStreamingTail(request, scope)?.let { return it }
        }
        val tsCheckpoint: ULong? = if (request.kind == FetchKind.MEDIA && request.rangeStart == null && request.rangeLength == null) {
            val out = com.sun.jna.ptr.LongByReference()
            if (TVERustMediaBuffer.api.tve_rust_ts_retry(1, scope.resourceScopeHandle().toLong(), request.id.toLong(), 0, out) == 0) {
                out.value.toULong()
            } else null
        } else null
        val initialCheck: TransferCheck? = when {
            tsCheckpoint != null -> TransferCheck.Progress(tsCheckpoint)
            else -> TransferCheck.Headers
        }
        var noResponseRetries = 0
        var transientStatusRetries = 0
        while (true) {
            try {
                val check: TransferCheck? = if (noResponseRetries > 0 || transientStatusRetries > 0) {
                    if (noResponseRetries + transientStatusRetries < 2) TransferCheck.Headers else null
                } else {
                    initialCheck
                }
                return runFetchOnce(request, scope, check)
            } catch (failure: FetchFailure) {
                when (val cause = failure.causeError) {
                    is TransientHttpStatus -> {
                        val now = clockNowNs()
                        val isStopping = lock.withLock { stopping }
                        transientStatusRetries += 1
                        val backoffMs = if (transientStatusRetries == 1) 350L else 700L
                        val backoffNs = backoffMs.toULong() * 1_000_000uL
                        if (transientStatusRetries > 2 || failure.body !is BodyReturn.NotAcquired || scope.snapshot().revoked ||
                            now >= request.deadlineNs || request.deadlineNs - now < backoffNs + 800_000_000uL || isStopping
                        ) {
                            if (!scope.snapshot().revoked) runCatching { scope.stopMedia(CoreException.HostFailure()) }
                            throw FetchFailure(CoreException.HostFailure(), failure.body)
                        }
                        tvePlaybackLog("http gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} kind=${request.kind} retry=http-${cause.statusCode} attempt=$transientStatusRetries backoffMS=$backoffMs remainingMS=${(request.deadlineNs - now) / 1_000_000uL}")
                        try { Thread.sleep(backoffMs) } catch (_: InterruptedException) {
                            throw FetchFailure(CoreException.Revoked(), failure.body)
                        }
                        if (scope.snapshot().revoked || lock.withLock { stopping }) {
                            throw FetchFailure(CoreException.Revoked(), failure.body)
                        }
                    }
                    is NoResponse -> {
                        val now = clockNowNs()
                        val isStopping = lock.withLock { stopping }
                        noResponseRetries += 1
                        if (noResponseRetries > 2 || failure.body !is BodyReturn.NotAcquired || scope.snapshot().revoked ||
                            now >= request.deadlineNs || request.deadlineNs - now < 800_000_000uL || isStopping
                        ) {
                            throw FetchFailure(CoreException.Expired(), failure.body)
                        }
                        tvePlaybackLog("http gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} kind=${request.kind} retry=no-headers attempt=$noResponseRetries remainingMS=${(request.deadlineNs - now) / 1_000_000uL}")
                    }
                    is SlowSegment -> {
                        val lastCheck = com.sun.jna.ptr.LongByReference()
                        val isStopping = lock.withLock { stopping }
                        val retryStatus = if (failure.body.discharged && !isStopping) {
                            TVERustMediaBuffer.api.tve_rust_ts_retry(1, scope.resourceScopeHandle().toLong(), request.id.toLong(), 1, lastCheck)
                        } else -1
                        if (!failure.body.discharged || isStopping || retryStatus != 0) {
                            tvePlaybackLog("http gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} retry=slow-segment-rejected discharged=${failure.body.discharged} stopping=$isStopping status=$retryStatus")
                            throw FetchFailure(CoreException.Expired(), failure.body)
                        }
                        tvePlaybackLog("http gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} retry=slow-segment")
                        val finalNs = lastCheck.value.toULong()
                        return runFetchOnce(request, scope, if (finalNs > 0uL) TransferCheck.FinalAttempt(finalNs) else null)
                    }
                    else -> throw failure
                }
            }
        }
    }

    private fun runFetchOnce(request: FetchRequest, scope: ContractScope, check: TransferCheck?): FetchReturn {
        val active = lock.withLock {
            if (stopping || activeConnections.size >= 8) {
                throw FetchFailure(TVERustMediaFailure.Platform("transport-stopped-or-full"), BodyReturn.NotAcquired)
            }
            val live = parked
            if (live != null) {
                live.advance(request, scope)
                parked = null
                live
            } else {
                ActiveRequest(request, scope, headers, http, request.id == firstMediaId, check, ::recordThroughput, ::installHlsTail, ::onPlaylistReceived, ::resolveActualUri).also { activeConnections.add(it) }
            }
        }
        var keep = false
        return try {
            val result = active.run()
            when (result) {
                is FetchReturn.Drained -> result
                is FetchReturn.Body -> {
                    val sealed = TVERustMediaBuffer.seal(result.buffer, result.completion.actualBytes, clockNowNs())
                    if (sealed != 0) {
                        throw FetchFailure(
                            TVERustMediaFailure.Status(sealed),
                            returnFailedFetchBody(result.buffer),
                        )
                    }
                    keep = active.hasStream
                    result
                }
            }
        } finally {
            val retained = lock.withLock {
                if (keep && !stopping && parked == null) {
                    parked = active
                    true
                } else false
            }
            if (!retained) {
                active.cancel()
                lock.withLock { activeConnections.remove(active) }
            }
        }
    }

    private fun onPlaylistReceived(finalUrl: String, data: ByteArray) {
        if (!lock.withLock { firstMediaId == null && !stopping && firstSegPrefetch == null }) return
        val text = runCatching { String(data, Charsets.UTF_8) }.getOrNull() ?: return
        if (!text.startsWith("#EXTM3U") ||
            !text.contains("#EXTINF:") ||
            text.contains("#EXT-X-STREAM-INF:") ||
            text.contains("#EXT-X-KEY:") ||
            text.contains("#EXT-X-MAP:") ||
            text.contains("#EXT-X-BYTERANGE:") ||
            text.contains("#EXT-X-DISCONTINUITY") ||
            text.contains("HOLD-BACK=") ||
            text.contains("#EXT-X-SKIP:")
        ) return
        val segments = ArrayList<String>(8)
        var endList = false
        for (rawLine in text.lineSequence()) {
            val line = rawLine.trim()
            if (line.isEmpty()) continue
            if (line.startsWith("#EXT-X-ENDLIST")) endList = true
            else if (!line.startsWith("#")) segments.add(line)
        }
        if (segments.isEmpty() || segments.toSet().size != segments.size) return
        val chosen = if (!endList && segments.size >= 3) segments[segments.size - 3] else segments[0]
        val baseUri = runCatching { URI(finalUrl) }.getOrNull() ?: return
        val targetUri = runCatching { baseUri.resolve(chosen) }.getOrNull() ?: return
        if (targetUri.userInfo != null || !sameOrigin(baseUri, targetUri)) return
        val targetUrl = targetUri.toString()
        val task = FirstSegmentPrefetch(targetUrl, headers, http, 16 * 1024 * 1024)
        val started = lock.withLock {
            if (firstMediaId == null && !stopping && firstSegPrefetch == null) {
                firstSegPrefetch = task
                true
            } else false
        }
        if (started) {
            task.start()
            tvePlaybackLog("hls-speculative-start attempt=${headers.diagnosticAttempt} ${TVEPlaybackDiagnostics.address(targetUri)}")
        }
    }

    private fun serveFirstSegmentPrefetch(request: FetchRequest, scope: ContractScope): FetchReturn? {
        val candidate = lock.withLock {
            val c = firstSegPrefetch
            firstSegPrefetch = null
            c
        } ?: return null
        if (candidate.url != request.url) {
            candidate.cancel()
            return null
        }
        val outcome = candidate.awaitPrefixOrComplete(
            deadlineNs = request.deadlineNs,
            prefixBytesFor = { total ->
                val p = TVERustMediaBuffer.tsPrefixBytes(scope.resourceScopeHandle(), request.id, total)
                if (p > 0uL && p < total) p else 0uL
            },
            isStopping = { lock.withLock { stopping } || scope.snapshot().revoked },
            onCompleteTotal = { completedTotal ->
                runCatching { TVERustMediaBuffer.noteCachedTsTail(scope.resourceScopeHandle(), completedTotal) }
            },
        )
        if (outcome == null || outcome.status != 200 || outcome.finalUrl != request.url ||
            outcome.length <= 0 || outcome.length.toULong() > request.maximumBytes
        ) {
            candidate.cancel()
            return null
        }
        if (outcome.isStreamingPrefix && outcome.tail != null) {
            installHlsTail(outcome.tail)
            tvePlaybackLog("hls-prefix-spec gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} prefixBytes=${outcome.length} totalBytes=${outcome.contentLength} firstReadMS=${outcome.firstReadMs} elapsedMS=${(System.nanoTime() - outcome.startedNs) / 1_000_000L}")
        }
        var buffer: ULong? = null
        try {
            val size = outcome.length.toULong()
            val opened = scope.openMediaBodyWithContinuousDisposition(
                MediaBodyResponse(request.id, request.key, outcome.finalUrl, 200u, outcome.contentLength ?: size, null),
                clockNowNs(),
            )
            check(opened is MediaBodyDisposition.Opened)
            val handle = opened.buffer
            buffer = handle
            val appended = candidate.appendTo(handle, outcome.length)
            if (appended != 0) throw TVERustMediaFailure.Status(appended)
            val sealed = TVERustMediaBuffer.seal(handle, size, clockNowNs())
            if (sealed != 0) throw TVERustMediaFailure.Status(sealed)
            return FetchReturn.Body(
                handle,
                HttpCompletion(
                    request.id, request.key, outcome.finalUrl, 200u, outcome.contentLength ?: size, null, size,
                    taskReturned = true, failed = false,
                ),
            )
        } catch (error: Exception) {
            throw FetchFailure(error, returnFailedFetchBody(buffer))
        } finally {
            // cancel clears the shared chunks. Publish the body before releasing it.
            if (!outcome.isStreamingPrefix) candidate.cancel()
        }
    }

    private fun installHlsTail(tail: HlsStreamingTail) {
        val old = lock.withLock {
            if (stopping) {
                tail
            } else {
                val prev = hlsTail
                hlsTail = tail
                awaitingPrefixDecision = true
                prev
            }
        }
        old?.cancel()
    }

    private fun beginSplitStartup(request: FetchRequest, scope: ContractScope) {
        if (request.kind != FetchKind.VIDEO_PLAYLIST &&
            request.kind != FetchKind.INITIALIZATION &&
            request.kind != FetchKind.MEDIA
        ) return
        if (lock.withLock { stopping }) return
        val json = TVERustMediaBuffer.splitStartupPlan(scope.resourceScopeHandle(), request.id) ?: return
        val array = runCatching { org.json.JSONArray(json) }.getOrNull() ?: return
        var admitted = 0
        for (i in 0 until array.length()) {
            val item = array.optJSONObject(i) ?: continue
            val kind = item.optString("kind", "")
            val url = item.optString("url", "")
            val maximum = item.optInt("maximum", 0)
            if ((kind != "audioPlaylist" && kind != "initialization" && kind != "media") ||
                url.isEmpty() || maximum <= 0
            ) continue
            val key = "$kind:$url"
            val task = BackgroundPrefetch(url, headers, http, maximum.coerceAtMost(8 * 1024 * 1024))
            val started = lock.withLock {
                if (!stopping && !splitPrefetch.containsKey(key) && splitPrefetch.size < 2) {
                    splitPrefetch[key] = task
                    true
                } else false
            }
            if (started) {
                task.start()
                admitted++
            }
        }
        if (admitted > 0) {
            tvePlaybackLog("split-prefetch gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} count=$admitted")
        }
    }

    private fun splitStartupFetch(request: FetchRequest, scope: ContractScope): FetchReturn? {
        if (request.rangeStart != null) return null
        val kind = when (request.kind) {
            FetchKind.AUDIO_PLAYLIST -> "audioPlaylist"
            FetchKind.INITIALIZATION -> "initialization"
            FetchKind.MEDIA -> "media"
            else -> return null
        }
        val candidate = lock.withLock { splitPrefetch.remove("$kind:${request.url}") } ?: return null
        try {
            val now = clockNowNs()
            if (now >= request.deadlineNs || scope.snapshot().revoked) return null
            val waitBudget = minOf(500_000_000uL, (request.deadlineNs - now) / 4uL)
            val result = candidate.awaitComplete(now + waitBudget) {
                lock.withLock { stopping } || scope.snapshot().revoked
            } ?: return null
            if (result.status != 200 || result.finalUrl != request.url || result.data.isEmpty() ||
                result.data.size.toULong() > request.maximumBytes
            ) return null
            return publishPrefetchedBytes(request, scope, result.finalUrl, result.contentLength, result.data, "split-hit")
        } finally {
            candidate.cancel()
        }
    }

    private fun beginAesStartupPrefetch(request: FetchRequest, scope: ContractScope) {
        if (lock.withLock { stopping || aesStartupPrefetch != null }) return
        val url = TVERustMediaBuffer.startupTsUrl(scope.resourceScopeHandle(), request.id) ?: return
        val task = BackgroundPrefetch(url, headers, http, 16 * 1024 * 1024)
        val started = lock.withLock {
            if (!stopping && aesStartupPrefetch == null) {
                aesStartupPrefetch = task
                true
            } else false
        }
        if (started) {
            task.start()
            tvePlaybackLog("aes-prefetch gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id}")
        }
    }

    private fun serveAesStartupPrefetch(request: FetchRequest, scope: ContractScope): FetchReturn? {
        val candidate = lock.withLock {
            val c = aesStartupPrefetch
            if (c != null && c.url == request.url) {
                aesStartupPrefetch = null
                c
            } else null
        } ?: return null
        try {
            val now = clockNowNs()
            if (now >= request.deadlineNs || scope.snapshot().revoked) return null
            val waitBudget = minOf(1_500_000_000uL, (request.deadlineNs - now) / 2uL)
            val result = candidate.awaitComplete(now + waitBudget) {
                lock.withLock { stopping } || scope.snapshot().revoked
            } ?: return null
            if (result.status != 200 || result.finalUrl != request.url || result.data.isEmpty() ||
                result.data.size.toULong() > request.maximumBytes
            ) return null
            return publishPrefetchedBytes(request, scope, result.finalUrl, result.contentLength, result.data, "aes-hit")
        } finally {
            candidate.cancel()
        }
    }

    private fun publishPrefetchedBytes(
        request: FetchRequest,
        scope: ContractScope,
        finalUrl: String,
        contentLength: ULong?,
        data: ByteArray,
        tag: String,
    ): FetchReturn {
        var buffer: ULong? = null
        try {
            val size = data.size.toULong()
            val opened = scope.openMediaBodyWithContinuousDisposition(
                MediaBodyResponse(request.id, request.key, finalUrl, 200u, contentLength ?: size, null),
                clockNowNs(),
            )
            check(opened is MediaBodyDisposition.Opened)
            val handle = opened.buffer
            buffer = handle
            val appended = TVERustMediaBuffer.append(handle, data, data.size, clockNowNs())
            if (appended != 0) throw TVERustMediaFailure.Status(appended)
            val sealed = TVERustMediaBuffer.seal(handle, size, clockNowNs())
            if (sealed != 0) throw TVERustMediaFailure.Status(sealed)
            tvePlaybackLog("http gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} kind=${request.kind} status=200 bytes=$size $tag=1")
            return FetchReturn.Body(
                handle,
                HttpCompletion(
                    request.id, request.key, finalUrl, 200u, contentLength ?: size, null, size,
                    taskReturned = true, failed = false,
                ),
            )
        } catch (error: Exception) {
            throw FetchFailure(error, returnFailedFetchBody(buffer))
        }
    }

    private fun serveHlsStreamingTail(request: FetchRequest, scope: ContractScope, replayFromStart: Boolean = false): FetchReturn? {
        val cachedDeadline = if (replayFromStart) null else TVERustMediaBuffer.cachedTsTailDeadline(scope.resourceScopeHandle(), request.id)
        val candidate = lock.withLock {
            val t = hlsTail ?: return null
            if (!replayFromStart && t.url != request.url) return null
            if (cachedDeadline != null && (!t.isCompleted || clockNowNs() >= cachedDeadline)) return null
            t
        }
        val total = candidate.totalBytes
        val start = if (replayFromStart) 0uL else request.rangeStart ?: return null
        val expanded = if (replayFromStart && candidate.url == request.url && candidate.canExtend) {
            TVERustMediaBuffer.tsPrefixBytes(scope.resourceScopeHandle(), request.id, total)
                .takeIf { it > candidate.prefixOffset && it < total }
        } else null
        val len = if (replayFromStart) expanded ?: total else request.rangeLength ?: return null
        val declared = if (replayFromStart) total else len
        // Only speculative transfers retain the initial bytes. Allow an actively
        // progressing whole-segment download to finish up to the request deadline
        // (avoids wasting 5MB+ already downloaded or hitting one-time/rotated CDN
        // segments with a doomed 2nd GET), while still aborting if bytes stall for 1.8s.
        val now = clockNowNs()
        val remaining = request.deadlineNs - minOf(now, request.deadlineNs)
        val wholeBudget = if (remaining > 250_000_000uL) remaining - 250_000_000uL else remaining
        val deadline = if (replayFromStart) now + wholeBudget else request.deadlineNs
        val stallTimeout = if (replayFromStart) 1_800_000_000uL else null
        val ready = candidate.url == request.url && declared <= request.maximumBytes &&
            candidate.awaitRange(start, len, deadline, stallTimeout) {
                lock.withLock { stopping } || scope.snapshot().revoked
            }
        if (!ready) {
            lock.withLock { if (hlsTail === candidate) hlsTail = null }
            candidate.cancel()
            if (replayFromStart) {
                val left = request.deadlineNs - minOf(clockNowNs(), request.deadlineNs)
                if (left < 600_000_000uL) {
                    tvePlaybackLog("hls-full gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} reused=false reason=budget-exhausted leftMS=${left / 1_000_000uL}")
                    throw FetchFailure(java.net.SocketTimeoutException("whole-segment reuse budget exhausted"), BodyReturn.NotAcquired)
                }
            }
            return null
        }
        val status = if (replayFromStart) 200u else 206u
        val contentRange = if (replayFromStart) null else "bytes $start-${start + len - 1uL}/$total"
        var buffer: ULong? = null
        try {
            val opened = scope.openMediaBodyWithContinuousDisposition(
                MediaBodyResponse(request.id, request.key, candidate.url, status, declared, contentRange),
                clockNowNs(),
            )
            check(opened is MediaBodyDisposition.Opened)
            val handle = opened.buffer
            buffer = handle
            val appended = candidate.appendRangeTo(handle, start, len)
            if (appended != 0) throw TVERustMediaFailure.Status(appended)
            val sealed = TVERustMediaBuffer.seal(handle, len, clockNowNs())
            if (sealed != 0) throw TVERustMediaFailure.Status(sealed)
            if (expanded != null) {
                lock.withLock {
                    if (!stopping && hlsTail === candidate) awaitingPrefixDecision = true
                }
                tvePlaybackLog("hls-prefix-expand gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} reused=true prefixBytes=$len totalBytes=$total waitMS=${(clockNowNs() - now) / 1_000_000uL}")
            } else if (start + len >= total && cachedDeadline == null) {
                lock.withLock { if (hlsTail === candidate) hlsTail = null }
                candidate.cancel()
                if (replayFromStart) tvePlaybackLog("hls-full gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} waitMS=${(clockNowNs() - now) / 1_000_000uL} reused=true")
            }
            return FetchReturn.Body(
                handle,
                HttpCompletion(
                    request.id, request.key, candidate.url, status, declared, contentRange, len,
                    taskReturned = true, failed = false,
                ),
            )
        } catch (error: Exception) {
            throw FetchFailure(error, returnFailedFetchBody(buffer))
        }
    }

    private fun fetchLiveProtocol(request: FetchRequest, scope: ContractScope): FetchReturn {
        var buffer: ULong? = null
        try {
            val existing = lock.withLock { liveProtocol }
            val stream: TVERustLiveProtocolStream
            val targetBytes: Int
            if (request.kind == FetchKind.MEDIA && existing != null && existing.streamUrl == request.url) {
                stream = existing
                targetBytes = minOf(request.maximumBytes, WINDOW_LIMIT).toInt()
            } else {
                val opened = TVERustLiveProtocolFactory.open(request.url, request.deadlineNs)
                val prev = lock.withLock {
                    val old = liveProtocol
                    liveProtocol = opened
                    old
                }
                runCatching { prev?.cancel() }
                stream = opened
                targetBytes = FIRST_WINDOW.toInt()
            }
            val data = stream.readWindow(targetBytes, request.deadlineNs)
            val opened = scope.openMediaBodyWithContinuousDisposition(
                MediaBodyResponse(request.id, request.key, request.url, 200u, null, null),
                clockNowNs(),
            )
            if (opened !is MediaBodyDisposition.Opened) {
                throw FetchFailure(CoreException.InvalidState(), BodyReturn.NotAcquired)
            }
            val handle = opened.buffer
            buffer = handle
            if (data.isNotEmpty()) {
                val appended = TVERustMediaBuffer.append(handle, data, data.size, clockNowNs())
                if (appended != 0) throw TVERustMediaFailure.Status(appended)
            }
            val sealed = TVERustMediaBuffer.seal(handle, data.size.toULong(), clockNowNs())
            if (sealed != 0) throw TVERustMediaFailure.Status(sealed)
            return FetchReturn.Body(
                handle,
                HttpCompletion(
                    request.id, request.key, request.url, 200u, null, null,
                    data.size.toULong(), taskReturned = true, failed = false,
                ),
            )
        } catch (failure: FetchFailure) {
            throw failure
        } catch (error: Exception) {
            throw FetchFailure(error, returnFailedFetchBody(buffer))
        }
    }

    private fun fetchLocalFile(request: FetchRequest, scope: ContractScope): FetchReturn {
        var buffer: ULong? = null
        try {
            val file = TVELiveProtocol.localMedia(URI(request.url))
            if (file == null) {
                throw FetchFailure(CoreException.InvalidIdentity(), BodyReturn.NotAcquired)
            }
            val totalSize = file.length().toULong()
            if (totalSize == 0uL) {
                throw FetchFailure(CoreException.Extent(), BodyReturn.NotAcquired)
            }
            val data: ByteArray
            val status: UInt
            val declaredLength: ULong?
            val contentRange: String?

            val rStart = request.rangeStart
            val rLen = request.rangeLength
            val existing = lock.withLock { localFile }
            if (rStart != null && rLen != null) {
                if (rStart >= totalSize || rLen == 0uL || rLen > request.maximumBytes) {
                    throw FetchFailure(CoreException.Extent(), BodyReturn.NotAcquired)
                }
                val readLen = minOf(rLen, totalSize - rStart).toInt()
                data = ByteArray(readLen)
                java.io.RandomAccessFile(file, "r").use { raf ->
                    raf.seek(rStart.toLong())
                    var got = 0
                    while (got < readLen) {
                        val n = raf.read(data, got, readLen - got)
                        if (n <= 0) break
                        got += n
                    }
                }
                status = 206u
                declaredLength = data.size.toULong()
                contentRange = "bytes $rStart-${rStart + (data.size - 1).coerceAtLeast(0).toULong()}/$totalSize"
            } else if (request.kind == FetchKind.MEDIA && existing != null && existing.url == request.url) {
                val remaining = if (existing.totalBytes > existing.offset) existing.totalBytes - existing.offset else 0uL
                val readLen = minOf(request.maximumBytes, remaining).toInt()
                val buf = ByteArray(readLen)
                var got = 0
                if (readLen > 0) {
                    existing.raf.seek(existing.offset.toLong())
                    while (got < readLen) {
                        val n = existing.raf.read(buf, got, readLen - got)
                        if (n <= 0) break
                        got += n
                    }
                }
                data = if (got == readLen) buf else buf.copyOf(got)
                val nextOffset = existing.offset + got.toULong()
                if (nextOffset >= existing.totalBytes) {
                    lock.withLock { localFile = null }
                    runCatching { existing.raf.close() }
                } else {
                    lock.withLock { localFile?.offset = nextOffset }
                }
                status = 200u
                if (got != readLen) throw CoreException.Extent()
                declaredLength = if (nextOffset == existing.totalBytes) got.toULong() else null
                contentRange = null
            } else if (request.kind == FetchKind.MASTER && (totalSize > request.maximumBytes ||
                    file.extension.lowercase() in setOf("mp4", "mov", "m4v", "m4a"))) {
                val raf = java.io.RandomAccessFile(file, "r")
                var parkedFile = false
                try {
                    val offset = com.sun.jna.ptr.LongByReference()
                    val indexed = android.os.ParcelFileDescriptor.dup(raf.fd).use { descriptor ->
                        TVERustMediaBuffer.api.tve_rust_local_index(1, scope.resourceScopeHandle().toLong(),
                            request.id.toLong(), descriptor.fd, headers.startAtMs, offset) == 0
                    }
                    if (!indexed && headers.startAtMs != 0L) throw CoreException.Unsupported()
                    val start = if (indexed) offset.value.toULong() else 0uL
                    val window = if (!indexed && totalSize <= request.maximumBytes) totalSize else FIRST_WINDOW
                    val length = minOf(window, totalSize - start)
                    raf.seek(start.toLong())
                    data = ByteArray(length.toInt())
                    raf.readFully(data)
                    val end = start + length
                    val prev = lock.withLock {
                        val old = localFile
                        parkedFile = end < totalSize
                        localFile = if (parkedFile) LocalFileStream(request.url, raf, end, totalSize) else null
                        old
                    }
                    runCatching { prev?.raf?.close() }
                    status = 200u
                    declaredLength = if (parkedFile) null else length
                    contentRange = null
                } finally {
                    if (!parkedFile) runCatching { raf.close() }
                }
            } else {
                if (totalSize > request.maximumBytes) {
                    throw FetchFailure(CoreException.Budget(), BodyReturn.NotAcquired)
                }
                data = file.readBytes()
                status = 200u
                declaredLength = data.size.toULong()
                contentRange = null
            }

            val opened = scope.openMediaBodyWithContinuousDisposition(
                MediaBodyResponse(request.id, request.key, request.url, status, declaredLength, contentRange),
                clockNowNs(),
            )
            if (opened !is MediaBodyDisposition.Opened) {
                throw FetchFailure(CoreException.InvalidState(), BodyReturn.NotAcquired)
            }
            val handle = opened.buffer
            buffer = handle
            if (data.isNotEmpty()) {
                val appended = TVERustMediaBuffer.append(handle, data, data.size, clockNowNs())
                if (appended != 0) throw TVERustMediaFailure.Status(appended)
            }
            val sealed = TVERustMediaBuffer.seal(handle, data.size.toULong(), clockNowNs())
            if (sealed != 0) throw TVERustMediaFailure.Status(sealed)
            return FetchReturn.Body(
                handle,
                HttpCompletion(
                    request.id, request.key, request.url, status, declaredLength, contentRange,
                    data.size.toULong(), taskReturned = true, failed = false,
                ),
            )
        } catch (failure: FetchFailure) {
            throw failure
        } catch (error: Exception) {
            throw FetchFailure(error, returnFailedFetchBody(buffer))
        }
    }

    private fun publishRecoveryAudio(request: FetchRequest, scope: ContractScope, data: ByteArray): FetchReturn {
        var buffer: ULong? = null
        try {
            val size = data.size.toULong()
            val opened = scope.openMediaBodyWithContinuousDisposition(
                MediaBodyResponse(request.id, request.key, request.url, 200u, size, null), clockNowNs()
            )
            check(opened is MediaBodyDisposition.Opened)
            val handle = opened.buffer
            buffer = handle
            val appended = TVERustMediaBuffer.append(handle, data, data.size, clockNowNs())
            if (appended != 0) throw TVERustMediaFailure.Status(appended)
            val status = TVERustMediaBuffer.seal(handle, size, clockNowNs())
            if (status != 0) throw TVERustMediaFailure.Status(status)
            android.util.Log.i("TVEngine", "recovery audio prefetched bytes=$size")
            return FetchReturn.Body(
                handle,
                HttpCompletion(request.id, request.key, request.url, 200u, size, null, size,
                    taskReturned = true, failed = false)
            )
        } catch (error: Exception) {
            throw FetchFailure(error, returnFailedFetchBody(buffer))
        }
    }

    companion object {
        init {
            // Keep Android's built-in HTTP/TLS connection pool warm across channel zaps & segments.
            System.setProperty("http.keepAlive", "true")
            System.setProperty("http.maxConnections", "12")
            System.setProperty("http.keepAliveDuration", "120000")
        }
        private val supportsWindows by lazy { (abiInfo().capabilities and 0x400uL) != 0uL }
        private const val FIRST_WINDOW: ULong = 96256uL
        private const val WINDOW_LIMIT: ULong = 1048576uL
        fun sameOrigin(a: URI, b: URI): Boolean {
            val sa = a.scheme?.lowercase()
            val sb = b.scheme?.lowercase()
            if (sa != sb || !a.host.equals(b.host, ignoreCase = true)) return false
            val defaultPort: (String?) -> Int = { if (it == "https") 443 else if (it == "http") 80 else -1 }
            val pa = if (a.port > 0) a.port else defaultPort(sa)
            val pb = if (b.port > 0) b.port else defaultPort(sb)
            return pa == pb
        }

        private fun returnFailedFetchBody(buffer: ULong?): BodyReturn {
            if (buffer == null) return BodyReturn.NotAcquired
            val status = TVERustMediaBuffer.releaseBuffer(buffer)
            return if (status == 0) BodyReturn.Returned else BodyReturn.Failed(buffer, status)
        }
    }

    /** 64 KB chunked buffer avoids ART Large Object Space (LOS) allocations and GC stalls during startup. */
    private class ChunkedBuffer {
        private val blocks = ArrayList<ByteArray>(16)
        private var lastFilled = BLOCK_SIZE
        var size = 0
            private set

        fun append(src: ByteArray, offset: Int, len: Int) {
            var pos = offset
            var rem = len
            while (rem > 0) {
                if (lastFilled >= BLOCK_SIZE) {
                    blocks.add(ByteArray(BLOCK_SIZE))
                    lastFilled = 0
                }
                val dst = blocks[blocks.size - 1]
                val copy = minOf(rem, BLOCK_SIZE - lastFilled)
                System.arraycopy(src, pos, dst, lastFilled, copy)
                pos += copy
                lastFilled += copy
                size += copy
                rem -= copy
            }
        }

        fun appendRangeTo(handle: ULong, start: Int, len: Int): Int {
            var remaining = len
            var blockIdx = start / BLOCK_SIZE
            var blockOff = start % BLOCK_SIZE
            while (remaining > 0) {
                val block = blocks[blockIdx]
                val take = minOf(remaining, BLOCK_SIZE - blockOff)
                val slice = if (blockOff == 0) block else block.copyOfRange(blockOff, blockOff + take)
                val status = TVERustMediaBuffer.append(handle, slice, take, clockNowNs())
                if (status != 0) return status
                remaining -= take
                blockIdx++
                blockOff = 0
            }
            return 0
        }

        fun clear() {
            blocks.clear()
            lastFilled = BLOCK_SIZE
            size = 0
        }

        companion object {
            const val BLOCK_SIZE = 64 * 1024
        }
    }

    private class FirstSegmentPrefetch(
        val url: String,
        private val headers: TVERequestHeaders,
        private val http: TVEPlaybackHttp,
        private val maxBytes: Int,
    ) {
        data class Outcome(
            val status: Int,
            val finalUrl: String,
            val contentLength: ULong?,
            val length: Int,
            val isStreamingPrefix: Boolean,
            val tail: HlsStreamingTail?,
            val startedNs: Long,
            val firstReadMs: Long,
        )

        private val pLock = ReentrantLock()
        private val cond = pLock.newCondition()
        private val startedNs = System.nanoTime()
        private var firstReadMs = 0L
        private var status = 0
        private var finalUrl = url
        private var declaredLength: ULong? = null
        private var headersReady = false
        private val chunks = ChunkedBuffer()
        private var filled = 0
        private var finished = false
        private var failed = false
        private var handedToTail = false
        private var onCompleteTotal: ((ULong) -> Unit)? = null
        @Volatile private var cancelled = false
        @Volatile private var activeConn: HttpURLConnection? = null
        @Volatile private var activeInput: InputStream? = null

        fun start() {
            Thread({
                var conn: HttpURLConnection? = null
                var clean = false
                try {
                    val current = URI(url)
                    val begin = System.nanoTime()
                    while (!cancelled) {
                        val c = (current.toURL().openConnection() as HttpURLConnection).apply {
                            instanceFollowRedirects = false
                            useCaches = false
                            connectTimeout = 4000
                            readTimeout = 8000
                            requestMethod = "GET"
                            setRequestProperty("Accept-Encoding", "identity")
                            setRequestProperty("Connection", "keep-alive")
                            http.configure(this, current)
                        }
                        conn = c
                        activeConn = c
                        val code = c.responseCode
                        http.receive(c, current)
                        tvePlaybackLog("prefetch attempt=${headers.diagnosticAttempt} mode=first hop=0 status=$code" +
                            " elapsedMS=${(System.nanoTime() - begin) / 1_000_000} ${TVEPlaybackDiagnostics.address(current)}")
                        // Only the authoritative request can obtain Rust redirect approval.
                        val encoding = c.getHeaderField("Content-Encoding")
                        if (code != 200 || (encoding != null && !encoding.equals("identity", ignoreCase = true))) {
                            pLock.withLock { failed = true; headersReady = true; cond.signalAll() }
                            break
                        }
                        val declared = c.getHeaderField("Content-Length")?.trim()?.toULongOrNull()
                        if (declared == null || declared < 1024uL || declared > maxBytes.toULong()) {
                            pLock.withLock { failed = true; headersReady = true; cond.signalAll() }
                            break
                        }
                        val totalInt = declared.toInt()
                        val resolvedUrl = c.url?.toString() ?: current.toString()
                        val inp = c.inputStream
                        activeInput = inp
                        pLock.withLock {
                            status = code
                            finalUrl = resolvedUrl
                            declaredLength = declared
                            headersReady = true
                            cond.signalAll()
                        }
                        val chunk = ByteArray(ChunkedBuffer.BLOCK_SIZE)
                        while (!cancelled && filled < totalInt) {
                            val want = minOf(chunk.size, totalInt - filled)
                            val n = inp.read(chunk, 0, want)
                            if (n < 0) break
                            if (n == 0) continue
                            pLock.withLock {
                                if (cancelled) return@withLock
                                if (filled == 0) firstReadMs = (System.nanoTime() - startedNs) / 1_000_000L
                                chunks.append(chunk, 0, n)
                                filled += n
                                cond.signalAll()
                            }
                        }
                        runCatching { inp.close() }
                        if (!cancelled && filled == totalInt) {
                            clean = true
                            val cb = pLock.withLock {
                                finished = true
                                cond.signalAll()
                                onCompleteTotal
                            }
                            cb?.invoke(declared)
                        } else {
                            pLock.withLock { failed = true; finished = true; cond.signalAll() }
                        }
                        break
                    }
                } catch (error: Throwable) {
                    if (!cancelled) tvePlaybackLog("prefetch attempt=${headers.diagnosticAttempt} mode=first" +
                        " error=${error.diagnosticCode()} ${TVEPlaybackDiagnostics.address(url)}")
                    pLock.withLock { failed = true; finished = true; cond.signalAll() }
                } finally {
                    if (!clean) runCatching { conn?.disconnect() }
                    activeConn = null
                    activeInput = null
                    pLock.withLock {
                        if (!finished) {
                            failed = true
                            finished = true
                            cond.signalAll()
                        }
                    }
                }
            }, "tve-first-seg").apply { isDaemon = true }.start()
        }

        fun appendTo(handle: ULong, length: Int): Int = pLock.withLock {
            if (cancelled) throw CoreException.Revoked()
            chunks.appendRangeTo(handle, 0, length)
        }

        fun awaitPrefixOrComplete(
            deadlineNs: ULong,
            prefixBytesFor: (ULong) -> ULong,
            isStopping: () -> Boolean,
            onCompleteTotal: (ULong) -> Unit,
        ): Outcome? {
            var alreadyCompletedTotal: ULong? = null
            val outcome = pLock.withLock {
                while (!headersReady && !failed && !cancelled && !isStopping()) {
                    val now = clockNowNs()
                    if (now >= deadlineNs) return null
                    cond.await(((deadlineNs - now) / 1_000_000uL).coerceIn(10uL, 40uL).toLong(), java.util.concurrent.TimeUnit.MILLISECONDS)
                }
                if (failed || cancelled || isStopping()) return null
                val total = declaredLength ?: return null
                val prefix = prefixBytesFor(total)
                val targetBytes = if (prefix > 0uL && prefix < total) prefix.toInt() else total.toInt()
                val isPrefix = targetBytes < total.toInt()
                if (isPrefix) {
                    if (finished && !failed) alreadyCompletedTotal = total
                    else this.onCompleteTotal = onCompleteTotal
                }
                while (filled < targetBytes && !failed && !finished && !cancelled && !isStopping()) {
                    val now = clockNowNs()
                    if (now >= deadlineNs) return null
                    cond.await(((deadlineNs - now) / 1_000_000uL).coerceIn(10uL, 40uL).toLong(), java.util.concurrent.TimeUnit.MILLISECONDS)
                }
                if (filled < targetBytes || cancelled || isStopping()) return null
                val tail = if (isPrefix) {
                    handedToTail = true
                    HlsStreamingTail.fromShared(
                        url = finalUrl,
                        totalBytes = total,
                        prefixOffset = targetBytes.toULong(),
                        sharedLock = pLock,
                        sharedCond = cond,
                        sharedChunks = chunks,
                        filledProvider = { filled },
                        completedProvider = { finished && !failed },
                        failedProvider = { failed },
                        cancelAction = { cancel() },
                    )
                } else null
                Outcome(status, finalUrl, total, targetBytes, isPrefix, tail, startedNs, firstReadMs)
            }
            alreadyCompletedTotal?.let(onCompleteTotal)
            return outcome
        }

        fun cancel() {
            cancelled = true
            runCatching { activeInput?.close() }
            runCatching { activeConn?.disconnect() }
            pLock.withLock {
                failed = true
                finished = true
                chunks.clear()
                cond.signalAll()
            }
        }
    }

    private class HlsStreamingTail private constructor(
        val url: String,
        val totalBytes: ULong,
        val prefixOffset: ULong,
        private val conn: HttpURLConnection?,
        private val input: InputStream?,
        private val onComplete: ((ULong) -> Unit)?,
        private val tailLock: ReentrantLock,
        private val readyCond: java.util.concurrent.locks.Condition,
        private val chunks: ChunkedBuffer,
        private val baseIndex: Int,
        private val externalFilled: (() -> Int)?,
        private val externalCompleted: (() -> Boolean)?,
        private val externalFailed: (() -> Boolean)?,
        private val externalCancel: (() -> Unit)?,
    ) {
        constructor(
            url: String,
            totalBytes: ULong,
            prefixOffset: ULong,
            conn: HttpURLConnection,
            input: InputStream,
            onComplete: (ULong) -> Unit,
        ) : this(
            url = url,
            totalBytes = totalBytes,
            prefixOffset = prefixOffset,
            conn = conn,
            input = input,
            onComplete = onComplete,
            tailLock = ReentrantLock(),
            readyCond = ReentrantLock().newCondition(),
            chunks = ChunkedBuffer(),
            baseIndex = prefixOffset.toInt(),
            externalFilled = null,
            externalCompleted = null,
            externalFailed = null,
            externalCancel = null,
        )

        companion object {
            fun fromShared(
                url: String,
                totalBytes: ULong,
                prefixOffset: ULong,
                sharedLock: ReentrantLock,
                sharedCond: java.util.concurrent.locks.Condition,
                sharedChunks: ChunkedBuffer,
                filledProvider: () -> Int,
                completedProvider: () -> Boolean,
                failedProvider: () -> Boolean,
                cancelAction: () -> Unit,
            ): HlsStreamingTail = HlsStreamingTail(
                url = url,
                totalBytes = totalBytes,
                prefixOffset = prefixOffset,
                conn = null,
                input = null,
                onComplete = null,
                tailLock = sharedLock,
                readyCond = sharedCond,
                chunks = sharedChunks,
                baseIndex = 0,
                externalFilled = filledProvider,
                externalCompleted = completedProvider,
                externalFailed = failedProvider,
                externalCancel = cancelAction,
            )
        }

        private val ownCond = if (externalFilled == null) tailLock.newCondition() else readyCond
        private val remainingLen = (totalBytes - prefixOffset).toInt()
        private var filled = 0
        @Volatile private var ownCompleted = false
        @Volatile private var failed = false
        @Volatile private var cancelled = false

        val isCompleted: Boolean
            get() = externalCompleted?.invoke() ?: ownCompleted

        val canExtend: Boolean
            get() = baseIndex == 0 && tailLock.withLock { !isCompleted && !cancelled && externalFailed?.invoke() != true }

        fun start() {
            val inp = input ?: return
            val c = conn ?: return
            Thread({
                val buf = ByteArray(ChunkedBuffer.BLOCK_SIZE)
                var cleanClose = false
                try {
                    while (!cancelled && filled < remainingLen) {
                        val want = minOf(buf.size, remainingLen - filled)
                        val n = inp.read(buf, 0, want)
                        if (n < 0) break
                        if (n == 0) continue
                        tailLock.withLock {
                            if (cancelled) return@withLock
                            chunks.append(buf, 0, n)
                            filled += n
                            ownCond.signalAll()
                        }
                    }
                    if (!cancelled && filled == remainingLen) {
                        cleanClose = true
                        tailLock.withLock {
                            ownCompleted = true
                            ownCond.signalAll()
                        }
                        onComplete?.invoke(totalBytes)
                    } else {
                        tailLock.withLock {
                            failed = true
                            ownCond.signalAll()
                        }
                    }
                } catch (_: Throwable) {
                    tailLock.withLock {
                        failed = true
                        ownCond.signalAll()
                    }
                } finally {
                    runCatching { inp.close() }
                    if (!cleanClose) runCatching { c.disconnect() }
                }
            }, "tve-hls-tail").apply { isDaemon = true }.start()
        }

        fun awaitRange(
            start: ULong,
            length: ULong,
            deadlineNs: ULong,
            stallTimeoutNs: ULong? = null,
            isStopping: () -> Boolean,
        ): Boolean {
            val replay = start == 0uL && length > prefixOffset && baseIndex == 0
            if ((!replay && start < prefixOffset) || start > totalBytes || length > totalBytes - start) return false
            val relEnd = start.toInt() - baseIndex + length.toInt()
            tailLock.withLock {
                var lastFilled = externalFilled?.invoke() ?: filled
                var lastProgressNs = clockNowNs()
                while (true) {
                    val currentFilled = externalFilled?.invoke() ?: filled
                    if (currentFilled >= relEnd || (externalFailed?.invoke() ?: failed) || cancelled || isStopping()) {
                        return currentFilled >= relEnd && !cancelled && !isStopping()
                    }
                    val now = clockNowNs()
                    if (currentFilled > lastFilled) {
                        lastFilled = currentFilled
                        lastProgressNs = now
                    }
                    val stallDeadline = stallTimeoutNs?.let { lastProgressNs + it }
                    val effectiveDeadline = if (stallDeadline != null) minOf(deadlineNs, stallDeadline) else deadlineNs
                    if (now >= effectiveDeadline) return false
                    val waitMs = ((effectiveDeadline - now) / 1_000_000uL).coerceIn(10uL, 100uL).toLong()
                    ownCond.await(waitMs, java.util.concurrent.TimeUnit.MILLISECONDS)
                }
            }
        }

        fun appendRangeTo(handle: ULong, start: ULong, length: ULong): Int {
            val relStart = start.toInt() - baseIndex
            return tailLock.withLock {
                if (cancelled) throw CoreException.Revoked()
                chunks.appendRangeTo(handle, relStart, length.toInt())
            }
        }

        fun cancel() {
            cancelled = true
            externalCancel?.invoke()
            tailLock.withLock {
                if (externalFilled == null) chunks.clear()
                ownCond.signalAll()
            }
            runCatching { input?.close() }
            runCatching { conn?.disconnect() }
        }
    }

    private class BackgroundPrefetch(
        val url: String,
        private val headers: TVERequestHeaders,
        private val http: TVEPlaybackHttp,
        private val maxBytes: Int,
    ) {
        data class Result(val status: Int, val finalUrl: String, val contentLength: ULong?, val data: ByteArray)

        private val pLock = ReentrantLock()
        private val doneCond = pLock.newCondition()
        private var result: Result? = null
        private var finished = false
        @Volatile private var cancelled = false
        @Volatile private var activeConn: HttpURLConnection? = null

        fun start() {
            Thread({
                var conn: HttpURLConnection? = null
                var clean = false
                try {
                    val current = URI(url)
                    val begin = System.nanoTime()
                    while (!cancelled) {
                        val c = (current.toURL().openConnection() as HttpURLConnection).apply {
                            instanceFollowRedirects = false
                            useCaches = false
                            connectTimeout = 4000
                            readTimeout = 6000
                            requestMethod = "GET"
                            setRequestProperty("Accept-Encoding", "identity")
                            setRequestProperty("Connection", "keep-alive")
                            http.configure(this, current)
                        }
                        conn = c
                        activeConn = c
                        val code = c.responseCode
                        http.receive(c, current)
                        tvePlaybackLog("prefetch attempt=${headers.diagnosticAttempt} mode=parallel hop=0 status=$code" +
                            " elapsedMS=${(System.nanoTime() - begin) / 1_000_000} ${TVEPlaybackDiagnostics.address(current)}")
                        // Only the authoritative request can obtain Rust redirect approval.
                        val encoding = c.getHeaderField("Content-Encoding")
                        if (code != 200 || (encoding != null && !encoding.equals("identity", ignoreCase = true))) break
                        val declared = c.getHeaderField("Content-Length")?.trim()?.toULongOrNull()
                        if (declared != null && declared > maxBytes.toULong()) break
                        val out = java.io.ByteArrayOutputStream((declared?.toInt() ?: 65536).coerceAtMost(maxBytes))
                        val buf = ByteArray(32 * 1024)
                        c.inputStream.use { inp ->
                            while (!cancelled) {
                                val n = inp.read(buf)
                                if (n < 0) break
                                if (out.size() + n > maxBytes) return@Thread
                                out.write(buf, 0, n)
                            }
                        }
                        if (!cancelled) {
                            clean = true
                            val finalUrl = c.url?.toString() ?: current.toString()
                            pLock.withLock {
                                result = Result(code, finalUrl, declared, out.toByteArray())
                            }
                        }
                        break
                    }
                } catch (error: Throwable) {
                    if (!cancelled) tvePlaybackLog("prefetch attempt=${headers.diagnosticAttempt} mode=parallel" +
                        " error=${error.diagnosticCode()} ${TVEPlaybackDiagnostics.address(url)}")
                } finally {
                    if (!clean) runCatching { conn?.disconnect() }
                    activeConn = null
                    pLock.withLock {
                        finished = true
                        doneCond.signalAll()
                    }
                }
            }, "tve-prefetch").apply { isDaemon = true }.start()
        }

        fun awaitComplete(deadlineNs: ULong, isStopping: () -> Boolean): Result? {
            pLock.withLock {
                while (!finished && !cancelled && !isStopping()) {
                    val now = clockNowNs()
                    if (now >= deadlineNs) return null
                    val waitMs = ((deadlineNs - now) / 1_000_000uL).coerceIn(10uL, 50uL).toLong()
                    doneCond.await(waitMs, java.util.concurrent.TimeUnit.MILLISECONDS)
                }
                return if (cancelled || isStopping()) null else result
            }
        }

        fun cancel() {
            cancelled = true
            runCatching { activeConn?.disconnect() }
            pLock.withLock {
                finished = true
                doneCond.signalAll()
            }
        }
    }

    private class ActiveRequest(
        private var request: FetchRequest,
        private val scope: ContractScope,
        private val headers: TVERequestHeaders,
        private val http: TVEPlaybackHttp,
        private val firstMedia: Boolean,
        private val transferCheck: TransferCheck? = null,
        private val onThroughput: (ULong, Long) -> Unit = { _, _ -> },
        private val onHlsTail: (HlsStreamingTail) -> Unit = {},
        private val onPlaylist: (String, ByteArray) -> Unit = { _, _ -> },
        private val resolveUri: (String) -> URI = { URI(it) },
    ) {
        private val probeDeadline: ULong? = com.sun.jna.ptr.LongByReference().let { out ->
            val status = TVERustMediaBuffer.api.tve_rust_abr_deadline(
                1, scope.resourceScopeHandle().toLong(), request.id.toLong(), out
            )
            if (status == 0) out.value.toULong() else null
        }
        private val isProbe = probeDeadline != null
        private val stateLock = ReentrantLock()
        @Volatile private var cancelled = false
        private var currentConnection: HttpURLConnection? = null
        private var buffer: ULong? = null
        private var inputStream: InputStream? = null
        private var scratch: ByteArray? = null

        // The same ActiveRequest owns all reads on a live connection.
        private fun readBuffer(bound: ULong): ByteArray {
            val size = when {
                bound <= 8192uL -> bound.toInt().coerceAtLeast(1)
                bound <= 65536uL -> 16 * 1024
                bound <= 262144uL -> 32 * 1024
                else -> 64 * 1024
            }
            val current = scratch
            if (current != null && current.size >= size) return current
            return ByteArray(size).also { scratch = it }
        }
        val hasStream: Boolean get() = inputStream != null || directStream != null
        private var directStream: InputStream? = null
        private var directUrl: String? = null

        fun advance(next: FetchRequest, owner: ContractScope) {
            if (scope !== owner || next.key != request.key || next.kind != FetchKind.MEDIA ||
                next.rangeStart != null || next.rangeLength != null ||
                next.url != (directUrl ?: currentConnection?.url?.toString()) || next.maximumBytes == 0uL ||
                next.maximumBytes > WINDOW_LIMIT) {
                throw FetchFailure(CoreException.InvalidState(), BodyReturn.NotAcquired)
            }
            request = next
        }

        fun markStopping() {
            cancelled = true
        }

        fun cancel() {
            val (conn, direct) = stateLock.withLock {
                cancelled = true
                Pair(currentConnection, directStream)
            }
            try {
                conn?.disconnect()
            } catch (_: Throwable) {
            }
            try {
                direct?.close()
            } catch (_: Throwable) {
            }
        }

        private var responseHeadersSeen = false
        private var startedNs = 0L
        private var headersReadyNs = 0L
        private var bytesReceived = 0uL
        private var windowOffset = 0uL
        private var expectedTotalBytes: ULong? = null
        private var httpStatusCode: Int? = null
        private var hop = 0u
        private var endpoint: URI? = null
        private var step = "open"
        private var firstByteNs = 0L

        private fun traceId() = "gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt}" +
            " req=${request.id} kind=${request.kind} hop=$hop"

        private fun failureDetails(): String {
            val target = endpoint ?: return ""
            return " step=$step " + TVEPlaybackDiagnostics.address(target)
        }

        fun run(): FetchReturn {
            startedNs = System.nanoTime()
            headersReadyNs = 0L
            firstByteNs = 0L
            hop = 0u
            endpoint = null
            step = "open"
            bytesReceived = 0uL
            expectedTotalBytes = null
            httpStatusCode = null
            responseHeadersSeen = inputStream != null || directStream != null
            try {
                return runInternal()
            } catch (error: FetchFailure) {
                tvePlaybackLog("http ${traceId()} error=${error.causeError.diagnosticCode()}" +
                    " elapsedMS=${(System.nanoTime() - startedNs) / 1_000_000}${failureDetails()}")
                throw error
            } catch (error: Throwable) {
                val remaining = stateLock.withLock {
                    val b = buffer
                    buffer = null
                    b
                }
                // The ABI rejects a non-2xx response as Extent. Preserve its HTTP cause
                // only for this manifest request, never for probes, media or stale work.
                val status = httpStatusCode
                val manifest = request.kind == FetchKind.MASTER || request.kind == FetchKind.VIDEO_PLAYLIST ||
                    request.kind == FetchKind.AUDIO_PLAYLIST
                val cause = if (!cancelled && !isProbe && manifest && step == "response" &&
                    error is CoreException.Extent && status != null && status >= 400
                ) {
                    TVERustMediaFailure.ManifestStatus(status)
                } else if (isProbe && !cancelled) {
                    when (error) {
                        is java.net.SocketTimeoutException, is java.net.SocketException,
                        is java.net.UnknownHostException, is java.io.EOFException -> ProbeFailure()
                        else -> error
                    }
                } else error
                val bytesInfo = expectedTotalBytes?.let { "$bytesReceived/$it" } ?: "$bytesReceived/-"
                val statusInfo = httpStatusCode?.let { " status=$it" }.orEmpty()
                val rawErrorInfo = if (cause !== error) " rawError=${error.diagnosticCode()}" else ""
                tvePlaybackLog("http ${traceId()} headers=$responseHeadersSeen$statusInfo bytes=$bytesInfo" +
                    " elapsedMS=${(System.nanoTime() - startedNs) / 1_000_000}" +
                    " error=${cause.diagnosticCode()}$rawErrorInfo${failureDetails()}")
                throw FetchFailure(cause, returnFailedFetchBody(remaining))
            }
        }

        private fun checkActive(): ULong {
            if (cancelled) throw CoreException.Revoked()
            val snapshot = scope.snapshot()
            if (snapshot.revoked) throw (snapshot.firstError ?: CoreException.Revoked())
            val now = clockNowNs()
            if (probeDeadline != null && now >= probeDeadline) throw ProbeFailure()
            if (now >= request.deadlineNs) {
                runCatching { scope.stopMedia(CoreException.Expired()) }
                throw CoreException.Expired()
            }
            return now
        }

        private fun runDirectStream(actualUri: URI, coreUrl: String): FetchReturn {
            endpoint = actualUri
            val now = checkActive()
            val budget = minOf(probeDeadline ?: request.deadlineNs, request.deadlineNs) - now
            val timeoutMs = ((budget - 1uL) / 1_000_000uL + 1uL).toLong().coerceIn(500L, 5_000L).toInt()
            val stream = stateLock.withLock { directStream }
                ?: TVEDirectStreamInputStream.open(actualUri, timeoutMs, headers.userAgent).also { opened ->
                    stateLock.withLock {
                        if (cancelled) { opened.close(); throw CoreException.Revoked() }
                        directStream = opened
                        directUrl = coreUrl
                    }
                }
            val targetBytes = minOf(request.maximumBytes, if (responseHeadersSeen) request.maximumBytes else FIRST_WINDOW)
            val fields = MediaBodyResponse(
                requestId = request.id,
                key = request.key,
                finalUrl = coreUrl,
                status = 200u,
                contentLength = null,
                contentRange = null,
            )
            val bodyStart = scope.openMediaBodyWithContinuousDisposition(fields, clockNowNs())
            val handle = when (bodyStart) {
                is MediaBodyDisposition.Opened -> bodyStart.buffer
                else -> throw CoreException.InvalidState()
            }
            stateLock.withLock { buffer = handle }
            var totalBytes = 0uL
            val chunk = readBuffer(targetBytes)
            while (totalBytes < targetBytes) {
                checkActive()
                val want = minOf(chunk.size.toULong(), targetBytes - totalBytes).toInt()
                val read = try {
                    stream.read(chunk, 0, want)
                } catch (_: java.net.SocketTimeoutException) {
                    continue
                }
                if (read < 0) {
                    if (totalBytes == 0uL) throw CoreException.Extent()
                    break
                }
                if (read == 0) continue
                val status = TVERustMediaBuffer.append(handle, chunk, read, clockNowNs())
                if (status != 0) throw TVERustMediaFailure.Status(status)
                totalBytes += read.toULong()
                bytesReceived = totalBytes
            }
            if (request.kind == FetchKind.MEDIA && totalBytes > 0uL) {
                onThroughput(totalBytes, System.nanoTime() - startedNs)
            }
            val takenHandle = stateLock.withLock {
                val b = buffer ?: throw CoreException.InvalidHandle()
                buffer = null
                b
            }
            return FetchReturn.Body(
                buffer = takenHandle,
                completion = HttpCompletion(
                    requestId = request.id,
                    key = request.key,
                    finalUrl = coreUrl,
                    status = 200u,
                    contentLength = null,
                    contentRange = null,
                    actualBytes = totalBytes,
                    taskReturned = true,
                    failed = false,
                ),
            )
        }

        private fun runInternal(): FetchReturn {
            val actualInitial = resolveUri(request.url)
            if (directStream != null || TVEDirectStreamInputStream.isDirectScheme(actualInitial)) {
                return runDirectStream(actualInitial, request.url)
            }
            var currentUri = actualInitial
            endpoint = currentUri
            val resumed = inputStream
            inputStream = null
            var conn: HttpURLConnection
            var retriedStaleSocket = false

            while (true) {
                if (resumed != null) {
                    conn = currentConnection ?: throw CoreException.InvalidHandle()
                    break
                }
                val now = checkActive()
                val budget = minOf(probeDeadline ?: request.deadlineNs, request.deadlineNs) - now
                step = "open"
                responseHeadersSeen = false
                httpStatusCode = null
                // Round up to a nonzero socket timeout, without adding a second
                // beyond the core deadline. Recompute the budget on redirects.
                val remainingMs = ((budget - 1uL) / 1_000_000uL + 1uL).toLong()
                val headerRescueMs: Long? = if (!isProbe && transferCheck is TransferCheck.Headers &&
                    hop == 0u && budget >= 3_000_000_000uL
                ) {
                    minOf(budget / 2uL, 1_800_000_000uL).toLong() / 1_000_000L
                } else null
                val connectMs = (headerRescueMs ?: remainingMs).coerceAtMost(15_000L).toInt()

                val opened = (currentUri.toURL().openConnection() as? HttpURLConnection)
                    ?: throw TVERustMediaFailure.Platform("non-http-connection")
                opened.instanceFollowRedirects = false
                opened.useCaches = false
                opened.requestMethod = "GET"
                opened.connectTimeout = connectMs
                opened.readTimeout = connectMs
                opened.setRequestProperty("Accept-Encoding", "identity")
                opened.setRequestProperty("Connection", if (retriedStaleSocket) "close" else "keep-alive")
                val sentCookie = http.configure(opened, currentUri)
                val rangeStart = request.rangeStart
                val rangeLength = request.rangeLength
                if (rangeStart != null && rangeLength != null) {
                    if (rangeLength == 0uL) throw CoreException.Extent()
                    val end = rangeStart + rangeLength - 1uL
                    if (end < rangeStart) throw CoreException.Overflow()
                    opened.setRequestProperty("Range", "bytes=$rangeStart-$end")
                }

                stateLock.withLock {
                    if (cancelled) {
                        opened.disconnect()
                        throw CoreException.Revoked()
                    }
                    currentConnection = opened
                }

                step = "headers"
                val hopStart = System.nanoTime()
                val traceStartup = request.id <= 8uL
                if (traceStartup) {
                    tvePlaybackLog("http-start ${traceId()} budgetMS=${budget / 1_000_000uL} timeoutMS=$connectMs" +
                        " ${TVEPlaybackDiagnostics.address(currentUri)} ua=${TVEPlaybackDiagnostics.fingerprint(headers.userAgent)}" +
                        " referer=${http.sendsReferer(currentUri)} sentCookie=$sentCookie range=${rangeStart != null && rangeLength != null}")
                }
                val statusCode = try {
                    opened.responseCode
                } catch (timeout: java.net.SocketTimeoutException) {
                    if (headerRescueMs != null && !cancelled && clockNowNs() + 850_000_000uL < request.deadlineNs) {
                        throw NoResponse()
                    }
                    throw timeout
                } catch (stale: java.io.IOException) {
                    val isStaleKeepAlive = stale !is java.net.UnknownHostException &&
                        stale !is javax.net.ssl.SSLException &&
                        stale !is java.net.ConnectException &&
                        stale !is java.net.NoRouteToHostException &&
                        stale !is java.net.SocketTimeoutException
                    val hopElapsedNs = System.nanoTime() - hopStart
                    val ioLimit = minOf(probeDeadline ?: request.deadlineNs, request.deadlineNs)
                    if (isStaleKeepAlive && !retriedStaleSocket && !cancelled &&
                        hopElapsedNs < 1_000_000_000L && clockNowNs() + 1_000_000_000uL < ioLimit
                    ) {
                        runCatching { opened.disconnect() }
                        stateLock.withLock { if (currentConnection === opened) currentConnection = null }
                        retriedStaleSocket = true
                        tvePlaybackLog("http ${traceId()} retry=stale-keepalive error=${stale.diagnosticCode()} hopMS=${hopElapsedNs / 1_000_000}")
                        continue
                    }
                    throw stale
                }
                responseHeadersSeen = true
                headersReadyNs = System.nanoTime()
                httpStatusCode = statusCode
                http.receive(opened, currentUri)
                // Restore full remaining read timeout for body transfer.
                val postHeaderBudget = minOf(probeDeadline ?: request.deadlineNs, request.deadlineNs)
                val postHeaderNow = clockNowNs()
                if (postHeaderNow < postHeaderBudget) {
                    val bodyMs = (((postHeaderBudget - postHeaderNow) - 1uL) / 1_000_000uL + 1uL).toLong()
                    runCatching { opened.readTimeout = bodyMs.coerceAtMost(15_000L).toInt() }
                }
                if (traceStartup || statusCode >= 400) {
                    val route = if (traceStartup) "" else " " + TVEPlaybackDiagnostics.address(currentUri) +
                        if (hop == 0u) "" else " initial=[${TVEPlaybackDiagnostics.address(request.url)}]"
                    tvePlaybackLog("http ${traceId()} status=$statusCode headersMS=${(headersReadyNs - startedNs) / 1_000_000}" +
                        " hopMS=${(headersReadyNs - hopStart) / 1_000_000} ${TVEPlaybackDiagnostics.response(opened)}$route")
                }
                if (statusCode in listOf(301, 302, 303, 307, 308)) {
                    step = "redirect"
                    val location = opened.getHeaderField("Location")
                    runCatching { opened.inputStream?.close() }
                    runCatching { opened.errorStream?.close() }
                    runCatching { opened.disconnect() }
                    stateLock.withLock { if (currentConnection === opened) currentConnection = null }
                    if (location.isNullOrBlank()) throw CoreException.Unsupported()
                    val nextUri = TVEPlaybackHttp.redirect(currentUri, location)
                    if (traceStartup) tvePlaybackLog("redirect ${traceId()} ${TVEPlaybackDiagnostics.redirect(currentUri, nextUri)}")
                    step = "authorizeRedirect"
                    val coreNext = TVERequestHeaders.canonicalCoreUrl(nextUri)
                    scope.authorizeMediaRedirect(request.id, coreNext, hop + 1u, clockNowNs())
                    hop++
                    retriedStaleSocket = false
                    currentUri = nextUri
                    endpoint = nextUri
                    if (TVEDirectStreamInputStream.isDirectScheme(currentUri)) {
                        return runDirectStream(currentUri, coreNext)
                    }
                    continue
                }
                conn = opened
                break
            }

            step = "response"
            var keepAliveReusable = false
            return try {
                checkActive()
                val statusCode = conn.responseCode
                httpStatusCode = statusCode
                if (isProbe && statusCode >= 400) throw ProbeFailure(statusCode)
                if (!isProbe && hop == 0u &&
                    (statusCode == 502 || statusCode == 503 || statusCode == 504 || statusCode == 429)
                ) {
                    val now = clockNowNs()
                    if (now < request.deadlineNs && request.deadlineNs - now >= 1_200_000_000uL) {
                        throw TransientHttpStatus(statusCode)
                    }
                }
                val contentEncoding = conn.getHeaderField("Content-Encoding")?.trim()?.lowercase()
                val isGzip = contentEncoding == "gzip" || contentEncoding == "x-gzip"
                val isDeflate = contentEncoding == "deflate"
                val isCompressed = isGzip || isDeflate
                val contentLengthHeader = if (isCompressed) null else conn.getHeaderField("Content-Length")
                val declaredLength = if (contentLengthHeader != null) {
                    contentLengthHeader.trim().toULongOrNull() ?: throw CoreException.Extent()
                } else {
                    null
                }
                expectedTotalBytes = declaredLength
                val contentRange = conn.getHeaderField("Content-Range")
                val probeMaster = request.kind == FetchKind.MASTER && statusCode == 200 &&
                    contentRange == null && (declaredLength == null ||
                        (supportsWindows && declaredLength > request.maximumBytes))
                val contentLength = when {
                    resumed != null -> declaredLength?.takeIf { it > windowOffset }
                        ?.minus(windowOffset)?.takeIf { it <= request.maximumBytes }
                    probeMaster -> null
                    else -> declaredLength
                }
                val finalUrl = conn.url?.toString() ?: currentUri.toString()

                val responseMeta = MediaBodyResponse(
                    requestId = request.id,
                    key = request.key,
                    finalUrl = finalUrl,
                    status = statusCode.toUInt(),
                    contentLength = contentLength,
                    contentRange = contentRange,
                )

                val bodyStart = scope.openMediaBodyWithContinuousDisposition(responseMeta, clockNowNs())
                step = "body"
                val rawStream: InputStream? = if (statusCode in 200..299) resumed ?: conn.inputStream else conn.errorStream
                val stream: InputStream? = when {
                    rawStream == null || resumed != null || statusCode !in 200..299 -> rawStream
                    isGzip -> java.util.zip.GZIPInputStream(rawStream)
                    isDeflate -> java.util.zip.InflaterInputStream(rawStream)
                    else -> rawStream
                }
                val chunk = readBuffer(if (probeMaster) FIRST_WINDOW else contentLength ?: request.maximumBytes)
                var totalBytes = 0uL

                when (bodyStart) {
                    is MediaBodyDisposition.Opened -> {
                        val handle = bodyStart.buffer
                        stateLock.withLock { buffer = handle }
                        val hlsPrefixBytes: ULong = if (
                            resumed == null &&
                            firstMedia && request.id <= 4uL && !isProbe &&
                            request.kind == FetchKind.MEDIA &&
                            request.rangeStart == null &&
                            request.rangeLength == null &&
                            statusCode == 200 &&
                            contentRange == null &&
                            declaredLength != null &&
                            declaredLength >= 256uL * 1024uL &&
                            declaredLength <= 16uL * 1024uL * 1024uL
                        ) {
                            val p = TVERustMediaBuffer.tsPrefixBytes(scope.resourceScopeHandle(), request.id, declaredLength)
                            if (p > 0uL && p < declaredLength) p else 0uL
                        } else 0uL
                        var hlsPrefixCutoff = false
                        var handedToTail = false
                        val playlistCapture: java.io.ByteArrayOutputStream? = if (
                            resumed == null &&
                            statusCode == 200 &&
                            (request.kind == FetchKind.VIDEO_PLAYLIST || request.kind == FetchKind.MASTER) &&
                            (declaredLength == null || declaredLength <= 256uL * 1024uL)
                        ) java.io.ByteArrayOutputStream(4096) else null
                        var playlistTooLarge = false
                        var liveTsLimit: ULong? = when {
                            resumed != null -> request.maximumBytes
                            hlsPrefixBytes > 0uL -> hlsPrefixBytes
                            else -> null
                        }
                        var liveTsCutoff = false
                        val ioDeadline = minOf(probeDeadline ?: request.deadlineNs, request.deadlineNs)
                        val bodyStartNow = clockNowNs()
                        var progressCheckpoint: ULong? = null
                        var earlyCheckPending = false
                        val finalAttempt = transferCheck is TransferCheck.FinalAttempt
                        var nextCheck: ULong? = when (val c = transferCheck) {
                            is TransferCheck.Progress -> {
                                progressCheckpoint = c.checkpointNs
                                if (c.checkpointNs > bodyStartNow + 2_200_000_000uL &&
                                    ioDeadline > bodyStartNow + 3_500_000_000uL
                                ) {
                                    earlyCheckPending = true
                                    bodyStartNow + 2_000_000_000uL
                                } else c.checkpointNs
                            }
                            is TransferCheck.FinalAttempt -> c.checkNs
                            else -> null
                        }
                        var halfwayBytes: ULong? = null
                        stream?.let { input ->
                            while (true) {
                                val loopNow = checkActive()
                                val checkAt = nextCheck
                                if (checkAt != null && loopNow < checkAt) {
                                    val waitMs = ((checkAt - loopNow) / 1_000_000uL).toLong().coerceIn(250L, 15_000L)
                                    runCatching { conn.readTimeout = waitMs.toInt() }
                                }
                                val room = liveTsLimit?.let { (it - totalBytes).toInt() } ?: chunk.size
                                val read = try {
                                    input.read(chunk, 0, minOf(chunk.size, room))
                                } catch (timeout: java.net.SocketTimeoutException) {
                                    if (nextCheck != null && clockNowNs() < ioDeadline) 0 else throw timeout
                                }
                                if (read < 0) break
                                if (read > 0) {
                                    if (firstByteNs == 0L) firstByteNs = System.nanoTime()
                                    val limit = liveTsLimit
                                    val toAppend = if (limit != null && totalBytes + read.toULong() >= limit) {
                                        liveTsCutoff = true
                                        (limit - totalBytes).toInt().coerceAtLeast(0)
                                    } else {
                                        read
                                    }
                                    if (toAppend > 0) {
                                        val nextTotal = totalBytes + toAppend.toULong()
                                        if (nextTotal < totalBytes || nextTotal > request.maximumBytes) {
                                            throw CoreException.Budget()
                                        }
                                        val status = TVERustMediaBuffer.append(handle, chunk, toAppend, clockNowNs())
                                        if (status != 0) throw TVERustMediaFailure.Status(status)
                                        if (playlistCapture != null && !playlistTooLarge) {
                                            if (playlistCapture.size() + toAppend <= 256 * 1024) {
                                                playlistCapture.write(chunk, 0, toAppend)
                                            } else {
                                                playlistTooLarge = true
                                            }
                                        }
                                        if (probeMaster && totalBytes < 4608uL && nextTotal >= 4608uL) {
                                            val hint = TVERustMediaBuffer.liveHint(handle)
                                            if (hint != 0L) {
                                                liveTsLimit = if (supportsWindows) FIRST_WINDOW
                                                    else if (hint == 1L) 512uL * 1024uL / 188uL * 188uL
                                                    else 512uL * 1024uL
                                            } else if (declaredLength != null) {
                                                throw CoreException.Budget()
                                            }
                                        }
                                        totalBytes = nextTotal
                                        bytesReceived = totalBytes
                                    }
                                    if (liveTsCutoff) {
                                        if (hlsPrefixBytes > 0uL && totalBytes == hlsPrefixBytes && declaredLength != null) {
                                            hlsPrefixCutoff = true
                                            handedToTail = true
                                            val tail = HlsStreamingTail(
                                                url = finalUrl,
                                                totalBytes = declaredLength,
                                                prefixOffset = hlsPrefixBytes,
                                                conn = conn,
                                                input = input,
                                            ) { completedTotal ->
                                                runCatching {
                                                    TVERustMediaBuffer.noteCachedTsTail(scope.resourceScopeHandle(), completedTotal)
                                                }
                                            }
                                            onHlsTail(tail)
                                            tail.start()
                                            tvePlaybackLog("hls-prefix gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} prefixBytes=$hlsPrefixBytes totalBytes=$declaredLength elapsedMS=${(System.nanoTime() - startedNs) / 1_000_000L}")
                                            break
                                        }
                                        if (supportsWindows) {
                                            windowOffset += totalBytes
                                            inputStream = if (windowOffset == declaredLength) null else input
                                        }
                                        break
                                    }
                                }
                                val afterNow = clockNowNs()
                                val at = nextCheck
                                if (at != null && afterNow >= at) {
                                    nextCheck = null
                                    val isEarly = earlyCheckPending
                                    earlyCheckPending = false
                                    val minRemain = if (finalAttempt) 100_000_000uL else 850_000_000uL
                                    if (ioDeadline > afterNow && ioDeadline - afterNow >= minRemain &&
                                        !(contentLength != null && totalBytes >= contentLength)
                                    ) {
                                        if (isEarly) {
                                            val severelySlow = totalBytes == 0uL ||
                                                (contentLength != null && totalBytes < contentLength / 5uL && totalBytes < 375_000uL)
                                            if (severelySlow) throw SlowSegment()
                                            nextCheck = progressCheckpoint
                                        } else {
                                            val stalled = totalBytes == 0uL || totalBytes == halfwayBytes
                                            val remainNs = ioDeadline - afterNow
                                            // Do not discard an actively progressing transfer that is already past
                                            // half or has < 2.5s left (restarting from byte 0 needs >2x throughput).
                                            val canRestartAhead = remainNs >= 2_500_000_000uL &&
                                                (contentLength == null || totalBytes < contentLength / 2uL)
                                            val behind = contentLength != null &&
                                                totalBytes < contentLength * (if (halfwayBytes == null && !finalAttempt) 1uL else 2uL) / 3uL &&
                                                (finalAttempt || canRestartAhead)
                                            if (stalled || behind) throw SlowSegment()
                                            if (halfwayBytes == null && !finalAttempt) {
                                                halfwayBytes = totalBytes
                                                nextCheck = at + (ioDeadline - at) / 2uL
                                            }
                                        }
                                    }
                                }
                            }
                            if (!hasStream && !handedToTail) input.close()
                        }
                        checkActive()
                        if (isProbe) {
                            if (contentLength != null && totalBytes < contentLength) throw ProbeFailure()
                        }
                        val completedNs = System.nanoTime()
                        val totalMs = (completedNs - startedNs) / 1_000_000L
                        val bodyNs = if (headersReadyNs >= startedNs) (completedNs - headersReadyNs) else (completedNs - startedNs)
                        if (request.kind == FetchKind.MEDIA && totalBytes > 0uL) {
                            onThroughput(totalBytes, bodyNs.coerceAtLeast(1L))
                        }
                        if (isProbe) {
                            val probeBps = if (totalBytes > 0uL && bodyNs > 0L) {
                                (totalBytes.toDouble() * 8_000_000_000.0 / bodyNs.toDouble()).toLong()
                            } else 0L
                            tvePlaybackLog("abr probe-ok gen=${request.key.hostGeneration} attempt=${headers.diagnosticAttempt} req=${request.id} kind=${request.kind} status=$statusCode bytes=$totalBytes elapsedMS=$totalMs throughputBps=$probeBps")
                        }
                        if (request.id <= 8uL || totalMs >= 1000L) {
                            val headersMs = if (headersReadyNs >= startedNs) (headersReadyNs - startedNs) / 1_000_000L else -1L
                            val bodyMs = bodyNs / 1_000_000L
                            val firstMs = if (firstByteNs != 0L) (firstByteNs - startedNs) / 1_000_000L else -1L
                            val tag = if (totalMs >= 1000L) "http-slow" else "http-body"
                            tvePlaybackLog("$tag ${traceId()} status=$statusCode bytes=$totalBytes headersMS=$headersMs" +
                                " firstReadMS=$firstMs bodyMS=$bodyMs elapsedMS=$totalMs partial=$liveTsCutoff")
                        }
                        val takenHandle = stateLock.withLock {
                            val b = buffer ?: throw CoreException.InvalidHandle()
                            buffer = null
                            b
                        }
                        if (playlistCapture != null && !playlistTooLarge && playlistCapture.size() > 0) {
                            onPlaylist(finalUrl, playlistCapture.toByteArray())
                        }
                        if (!hasStream && !liveTsCutoff) keepAliveReusable = true
                        if (handedToTail) keepAliveReusable = true
                        FetchReturn.Body(
                            buffer = takenHandle,
                            completion = HttpCompletion(
                                requestId = request.id,
                                key = request.key,
                                finalUrl = finalUrl,
                                status = statusCode.toUInt(),
                                contentLength = if (liveTsCutoff && !hlsPrefixCutoff && hasStream) null else contentLength,
                                contentRange = contentRange,
                                actualBytes = totalBytes,
                                taskReturned = true,
                                failed = false,
                            ),
                        )
                    }

                    is MediaBodyDisposition.DrainWithoutBody -> {
                        val expectedBytes = bodyStart.expectedBytes
                        expectedTotalBytes = expectedBytes
                        stream?.use { input ->
                            while (true) {
                                checkActive()
                                val read = input.read(chunk)
                                if (read < 0) break
                                if (read == 0) continue
                                val nextTotal = totalBytes + read.toULong()
                                if (nextTotal < totalBytes || nextTotal > expectedBytes) {
                                    throw CoreException.Extent()
                                }
                                totalBytes = nextTotal
                                bytesReceived = totalBytes
                            }
                        }
                        if (totalBytes != expectedBytes) throw CoreException.Extent()
                        keepAliveReusable = true
                        FetchReturn.Drained(
                            ContinuousHeaderDrain(
                                key = request.key,
                                requestId = request.id,
                                reason = bodyStart.reason,
                                actualBytes = totalBytes,
                                completedNs = clockNowNs(),
                            ),
                        )
                    }
                }
            } finally {
                if (!hasStream) {
                    scratch = null
                    stateLock.withLock { if (currentConnection === conn) currentConnection = null }
                    // Only tear down the underlying TCP/TLS socket on abort/error;
                    // normally-drained responses return cleanly to the keep-alive pool.
                    if (!keepAliveReusable) {
                        runCatching { conn.disconnect() }
                    }
                }
            }
        }
    }
}
