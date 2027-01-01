package tve.engine.core

import java.net.URI
import tve.rust.v0.CoreException
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

// Each attempted playback owns its queues. Retire idle workers without preventing reuse.
internal fun playbackQueue(name: String) = ScheduledThreadPoolExecutor(1) { task ->
    Thread(task, name).apply { isDaemon = true }
}.apply {
    removeOnCancelPolicy = true
    setKeepAliveTime(15, TimeUnit.SECONDS)
    allowCoreThreadTimeOut(true)
}

/**
 * Mirrors Apple TVEPlayerController:
 * - Requires rate one and output progress on the selected tracks, including audio-only sources.
 * - Serializes A -> B channel switches with mute-on-stop and renderer isolation if physicalReturned fails.
 */
class TVEPlayerController(
    private val rendererFactory: () -> TVEMediaOutputBackend,
    private val onStateChanged: ((State) -> Unit)? = null,
    private val onStatsChanged: ((TVEPlaybackStats) -> Unit)? = null,
    private val onRendererReplaced: ((TVEMediaOutputBackend) -> Unit)? = null,
    private val onTerminalSummary: ((String) -> Unit)? = null,
) {
    sealed interface State {
        data object Idle : State
        data object Loading : State
        data object Playing : State
        data object Stopping : State
        data class Failed(val message: String) : State
    }

    private data class PendingPlayback(val uri: URI, val headers: TVERequestHeaders)

    private val lock = ReentrantLock()
    var renderer: TVEMediaOutputBackend = rendererFactory()
        private set
    var state: State = State.Idle
        private set
    var stats: TVEPlaybackStats = TVEPlaybackStats()
        private set
    var lastTerminalSummary: String = "—"
        private set

    private var activeHost: TVERustMediaHost? = null

    internal fun subtitleSource(): String? = lock.withLock {
        val host = activeHost ?: return null
        if (state != State.Playing || host.isCancelled) return null
        val data = ByteArray(40960)
        if (TVERustMediaBuffer.api.tve_rust_subtitle_source(1, host.scopeHandle.toLong(), data, data.size.toLong()) != 0) return null
        val end = data.indexOf(0)
        if (end <= 0) null else String(data, 0, end, Charsets.UTF_8)
    }

    internal fun durationMs(): Long = lock.withLock {
        activeHost?.let { TVERustMediaBuffer.mediaDurationMs(it.scopeHandle).toLong() } ?: 0L
    }

    internal fun localAnchor(): Long? = lock.withLock {
        val host = activeHost ?: return@withLock null
        val out = com.sun.jna.ptr.LongByReference()
        if (TVERustMediaBuffer.api.tve_rust_local_seekable(1, host.scopeHandle.toLong(), out) == 0) out.value else null
    }

    internal fun reopenLocal(ms: Long): Boolean = lock.withLock {
        val source = currentSource ?: return@withLock false
        if (source.uri.scheme != "file" || localAnchor() == null || ms !in 0 until durationMs()) return@withLock false
        play(source.uri, source.headers.copy(startAtMs = ms))
        true
    }

    internal fun audioTracks(): String? = lock.withLock {
        val host = activeHost ?: return null
        if (state != State.Playing || host.isCancelled) return null
        val data = ByteArray(40960)
        if (TVERustMediaBuffer.api.tve_rust_audio_tracks(1, host.scopeHandle.toLong(), data, data.size.toLong()) != 0) return null
        val end = data.indexOf(0)
        if (end <= 0) null else String(data, 0, end, Charsets.UTF_8)
    }

    internal fun selectAudioTrack(index: Int): Boolean = lock.withLock {
        val host = activeHost ?: return false
        if (index < 0 || state != State.Playing || host.isCancelled) return false
        TVERustMediaBuffer.api.tve_rust_select_audio_track(1, host.scopeHandle.toLong(), index) == 0
    }

    private var pendingPlayback: PendingPlayback? = null
    private var currentSource: PendingPlayback? = null
    @Volatile var completedNormally = false
        private set
    private var userRequestedStop = false
    private var reconnectAttempts = 0
    @Volatile var generation = 0L
        private set
    @Volatile var captionStartupMs = 0
    @Volatile var requiresCaptionStartup = false
    internal fun releaseCaptionStartup(session: Long, ready: Boolean) {
        lock.withLock {
            val host = activeHost ?: return
            if (session != generation) return
            if (state == State.Loading || (state == State.Playing && host.isInPlaceTranslationHeld)) {
                val now = System.nanoTime()
                displayDeadlineNs = maxOf(displayDeadlineNs ?: 0L, now + STALL_NS)
                host.releaseCaptionStartup(ready)
            }
        }
    }

    internal fun beginInPlaceTranslationHold(maxHoldMs: Int): Boolean {
        return lock.withLock {
            val host = activeHost ?: return false
            if (state != State.Playing || host.isCancelled) return false
            val clampedMs = maxHoldMs.coerceIn(1_000, 20_000).toLong()
            if (!host.beginInPlaceTranslationHold(clampedMs)) return false
            val now = System.nanoTime()
            val holdDeadline = now + clampedMs * 1_000_000L + STALL_NS
            displayDeadlineNs = maxOf(displayDeadlineNs ?: 0L, holdDeadline)
            displayWatch?.cancel(false)
            watchDisplay(host, (displayDeadlineNs ?: holdDeadline) - now)
            true
        }
    }

    internal fun endInPlaceTranslationPreroll() {
        lock.withLock {
            val host = activeHost ?: return
            if (host.isInPlaceTranslationHeld) {
                val now = System.nanoTime()
                displayDeadlineNs = maxOf(displayDeadlineNs ?: 0L, now + STALL_NS)
                host.endInPlaceTranslationPreroll()
            }
        }
    }

    internal val isInPlaceTranslationHeld: Boolean
        get() = activeHost?.isInPlaceTranslationHeld == true

    @Volatile var speechPreviewRequested = false
    @Volatile var audioPrerollMs: Int = 0
        set(value) { field = value.coerceIn(0, 10_000) }

    private fun startupBudgetNs(): Long = STARTUP_NS + maxOf(audioPrerollMs, captionStartupMs) * 1_000_000L
    @Volatile private var callbackEpoch = 0L
    internal var deliver: (() -> Unit) -> Unit = { it() }
    internal var historySession: (() -> ((ULong, Long) -> Unit)?)? = null
    private var historyAtNs = STABLE_PLAYBACK_RESET_NS
    private var stableAudioSince: Long? = null
    private var playingStartedNs = 0L
    private var lastDisplayNs: Long? = null
    private var sessionStartedNs: Long = 0
    private var displayDeadlineNs: Long? = null
    private var displayWatch: ScheduledFuture<*>? = null
    private var reconnectFuture: ScheduledFuture<*>? = null
    private val reconnectScheduler = playbackQueue("TVEngine.reconnect")
    private var hasUnreturnedSession = false
    private var playbackBlocked = false

    companion object {
        private const val MAX_RECONNECT_ATTEMPTS = 2
        private const val STARTUP_NS = 11_000_000_000L
        private const val STALL_NS = 9_000_000_000L
        private const val RETRY_DELAY_NS = 500_000_000L
        private const val RETRY_RUNWAY_NS = 2_000_000_000L
        private const val STABLE_PLAYBACK_RESET_NS = 10_000_000_000L
    }

    init {
        observe(renderer)
    }

    // Called under lock. The Android facade dispatches to the main looper;
    // recheck the epoch there as a stop or switch can overtake queued callbacks.
    private fun emit(block: () -> Unit) {
        val epoch = callbackEpoch
        deliver { if (callbackEpoch == epoch) block() }
    }

    private fun resetAttempt() {
        callbackEpoch++
        displayWatch?.cancel(false)
        displayWatch = null
        displayDeadlineNs = null
        lastDisplayNs = null
    }

    private fun expireDisplay(host: TVERustMediaHost) {
        host.fail(CoreException.Expired())
    }

    private fun watchDisplay(host: TVERustMediaHost, remaining: Long) {
        displayWatch = reconnectScheduler.schedule({
            lock.withLock {
                if (activeHost !== host || host.isCancelled) return@withLock
                val deadline = displayDeadlineNs ?: return@withLock
                val left = deadline - System.nanoTime()
                if (left > 0) watchDisplay(host, left)
                else expireDisplay(host)
            }
        }, remaining.coerceAtLeast(1L), TimeUnit.NANOSECONDS)
    }

    private fun observe(target: TVEMediaOutputBackend) {
        target.onStatsUpdate = { key, newStats ->
            lock.withLock {
                val host = activeHost ?: return@withLock
                if (host.key != key || host.isCancelled || (state != State.Loading && state != State.Playing)
                    || newStats.videoFrames < stats.videoFrames) return@withLock
                val now = System.nanoTime()
                val deadline = displayDeadlineNs ?: return@withLock
                if (now - deadline >= 0) {
                    expireDisplay(host)
                    return@withLock
                }
                val progressed = newStats.progressCount > stats.progressCount
                stats = newStats
                if (!newStats.audioProgressing || newStats.status != "playing" || newStats.rate != 1f) {
                    stableAudioSince = null
                }
                if (progressed && newStats.status == "playing" && newStats.rate == 1f &&
                    newStats.outputReady && newStats.currentTimeSeconds.isFinite()) {
                    val last = lastDisplayNs
                    if (last == null || now - last > RETRY_RUNWAY_NS) playingStartedNs = now
                    if (last == null) {
                        tvePlaybackLog("display gen=$generation attempt=${currentSource?.headers?.diagnosticAttempt} firstFrameMS=${(now - sessionStartedNs) / 1_000_000}")
                    }
                    lastDisplayNs = now
                    displayDeadlineNs = now + STALL_NS
                    if (state == State.Loading) {
                        state = State.Playing
                        emit { onStateChanged?.invoke(State.Playing) }
                    }
                    if (newStats.audioProgressing && stableAudioSince == null) stableAudioSince = now
                    val stable = now - maxOf(playingStartedNs, stableAudioSince ?: now)
                    if (stable >= STABLE_PLAYBACK_RESET_NS) reconnectAttempts = 0
                    if (stable >= historyAtNs) {
                        host.history?.invoke(host.scopeHandle, stable / 1_000_000_000L)
                        historyAtNs = if (historyAtNs == STABLE_PLAYBACK_RESET_NS) 60_000_000_000L
                            else stable + 300_000_000_000L
                    }
                }
                emit { onStatsChanged?.invoke(newStats) }
            }
        }
    }

    fun play(rawUrl: String, headers: Map<String, String> = emptyMap()) {
        val uri = TVERequestHeaders.validateUrl(rawUrl)
        val parsedHeaders = TVERequestHeaders.parse(headers, origin = uri)
        play(uri, parsedHeaders)
    }

    fun play(uri: URI, headers: TVERequestHeaders = TVERequestHeaders()) {
        val source = PendingPlayback(uri, headers)
        val currentToStop = lock.withLock {
            resetAttempt()
            reconnectFuture?.cancel(false)
            reconnectFuture = null
            reconnectAttempts = 0
            completedNormally = false
            userRequestedStop = false
            currentSource = source
            val current = activeHost
            if (current != null) {
                pendingPlayback = source
                renderer.muteOutput()
                state = State.Stopping
                emit { onStateChanged?.invoke(State.Stopping) }
                current
            } else {
                null
            }
        }
        if (currentToStop != null) {
            currentToStop.requestStop()
            return
        }
        startIfCurrent(source)
    }

    fun stop() {
        val currentToStop = lock.withLock {
            resetAttempt()
            reconnectFuture?.cancel(false)
            reconnectFuture = null
            reconnectAttempts = 0
            userRequestedStop = true
            currentSource = null
            pendingPlayback = null
            val current = activeHost
            if (current == null) {
                state = State.Idle
                emit { onStateChanged?.invoke(State.Idle) }
                null
            } else {
                renderer.muteOutput()
                state = State.Stopping
                emit { onStateChanged?.invoke(State.Stopping) }
                current
            }
        }
        currentToStop?.requestStop()
    }

    // Identity matters when a channel is selected twice with the same URL.
    // Keep validation and host startup atomic with respect to stop and replacement.
    private fun startIfCurrent(source: PendingPlayback, freshDeadline: Boolean = false) {
        lock.withLock {
            if (userRequestedStop || currentSource !== source || activeHost != null) return
            if (freshDeadline) displayDeadlineNs = System.nanoTime() + startupBudgetNs()
            startSession(source.uri, source.headers, recoveringPlayback = freshDeadline)
        }
    }

    private fun startSession(uri: URI, headers: TVERequestHeaders, recoveringPlayback: Boolean = false) {
        if (playbackBlocked) {
            val failed = State.Failed("Previous playback did not release its resources")
            state = failed
            emit { onStateChanged?.invoke(failed) }
            return
        }
        try {
            val now = System.nanoTime()
            val deadline = displayDeadlineNs ?: (now + startupBudgetNs())
            if (deadline - now <= 0L) {
                val failed = State.Failed("Playback timed out")
                state = failed
                emit { onStateChanged?.invoke(failed) }
                return
            }
            callbackEpoch++
            generation++
            sessionStartedNs = now
            tvePlaybackLog("session gen=$generation attempt=${headers.diagnosticAttempt} recovering=$recoveringPlayback budgetMS=${(deadline - now) / 1_000_000} prerollMS=$audioPrerollMs")
            displayDeadlineNs = deadline
            lastDisplayNs = null
            stableAudioSince = null
            val effectivePrerollMs = if (recoveringPlayback) minOf(audioPrerollMs, 3500) else audioPrerollMs
            val host = TVERustMediaHost(renderer = renderer, headers = headers, generation = generation.toULong(),
                audioPrerollMs = effectivePrerollMs, recoveringPlayback = recoveringPlayback,
                speechPreviewRequested = speechPreviewRequested,
                captionStartupMs = if (recoveringPlayback && !requiresCaptionStartup) 0 else captionStartupMs,
                requiresCaptionStartup = requiresCaptionStartup)
            host.history = historySession?.invoke()
            historyAtNs = STABLE_PLAYBACK_RESET_NS
            activeHost = host
            stats = TVEPlaybackStats()
            state = State.Loading
            lastTerminalSummary = "—"
            emit { onStatsChanged?.invoke(TVEPlaybackStats()) }
            emit { onStateChanged?.invoke(State.Loading) }
            watchDisplay(host, deadline - now)

            host.start(url = uri) { result ->
                var nextToStart: PendingPlayback? = null
                var replacementRenderer: TVEMediaOutputBackend? = null
                var terminalSummary: String? = null
                var newState: State? = null
                var terminalEpoch = 0L

                lock.withLock {
                    if (activeHost !== host) return@withLock
                    callbackEpoch++
                    terminalEpoch = callbackEpoch
                    displayWatch?.cancel(false)
                    displayWatch = null
                    activeHost = null
                    val physicalOk = (result.scope?.physicalReturned == true) &&
                        (result.media?.physicalReturned == true)
                    val summary = "physicalReturned=$physicalOk retirement=${result.retirement} error=${result.error}"
                    lastTerminalSummary = summary
                    terminalSummary = summary
                    val next = pendingPlayback
                    pendingPlayback = null

                    if (!physicalOk) {
                        val mayIsolate = !hasUnreturnedSession &&
                            result.retirement is TVERendererBackendCloseResult.Succeeded &&
                            result.scope != null && result.media != null
                        hasUnreturnedSession = true
                        if (!mayIsolate) {
                            playbackBlocked = true
                            val failed = State.Failed("Previous playback did not release its resources")
                            state = failed
                            newState = failed
                            return@withLock
                        }
                        val replacement = rendererFactory()
                        observe(replacement)
                        renderer = replacement
                        replacementRenderer = replacement
                    }

                    if (next != null) {
                        nextToStart = next
                    } else if (result.error != null) {
                        val source = currentSource
                        val remaining = displayDeadlineNs?.minus(System.nanoTime()) ?: 0L
                        // A fetch deadline may fire just before the display watchdog.
                        // Only a session that actually displayed frames earns a fresh budget.
                        val freshStart = lastDisplayNs != null && result.retryable
                        val retryDelayNs = if (freshStart) 100_000_000L else RETRY_DELAY_NS
                        // The renderer has already exhausted its bounded PTS recovery.
                        // Reopening the same decoder during initial startup repeats the failing path,
                        // even if 1-2 initial frames rendered before the reorder/deinterlace window hit MISS_LIMIT.
                        val nowNs = System.nanoTime()
                        val incompatibleStartup = (result.error == TVERustMediaFailure.VideoPts.CODE &&
                            (lastDisplayNs == null || (nowNs - playingStartedNs < RETRY_RUNWAY_NS && stats.progressCount < 10L))) ||
                            (lastDisplayNs == null && TVELiveProtocol.isNonRetryableStartupError(result.error))
                        if (incompatibleStartup) tvePlaybackLog("reconnect-skip gen=$generation attempt=${headers.diagnosticAttempt} reason=${result.error} frames=${stats.videoFrames}")
                        if (!incompatibleStartup && result.retryable && !userRequestedStop && source != null &&
                            (freshStart || remaining > retryDelayNs + RETRY_RUNWAY_NS) &&
                            reconnectAttempts < MAX_RECONNECT_ATTEMPTS) {
                            reconnectAttempts += 1
                            state = State.Loading
                            newState = State.Loading
                            reconnectFuture?.cancel(false)
                            tvePlaybackLog("reconnect gen=$generation attempt=${headers.diagnosticAttempt} retry=$reconnectAttempts afterOutput=$freshStart delayMS=${retryDelayNs / 1_000_000}")
                            reconnectFuture = reconnectScheduler.schedule({
                                startIfCurrent(source, freshDeadline = freshStart)
                            }, retryDelayNs, TimeUnit.NANOSECONDS)
                        } else {
                            val failed = State.Failed(result.error)
                            state = failed
                            newState = failed
                        }
                    } else {
                        completedNormally = host.reachedEnd && !userRequestedStop
                        state = State.Idle
                        newState = State.Idle
                    }
                }

                terminalSummary?.let { onTerminalSummary?.invoke(it) }
                replacementRenderer?.let { onRendererReplaced?.invoke(it) }
                newState?.let { value -> deliver { if (callbackEpoch == terminalEpoch) onStateChanged?.invoke(value) } }
                nextToStart?.let { startIfCurrent(it) }
            }
        } catch (error: Throwable) {
            val failed = State.Failed(error.diagnosticCode())
            state = failed
            emit { onStateChanged?.invoke(failed) }
        }
    }
}
