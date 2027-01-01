package tve.engine.core

import tve.rust.v0.ContinuousHeaderDrain
import tve.rust.v0.ContractLimits
import tve.rust.v0.ContractScope
import tve.rust.v0.CoreException
import tve.rust.v0.FetchKind
import tve.rust.v0.FetchRequest
import tve.rust.v0.Id128
import tve.rust.v0.MediaAdvance
import tve.rust.v0.MediaAuthorization
import tve.rust.v0.MediaControlEvent
import tve.rust.v0.MediaKind
import tve.rust.v0.MediaPacket
import tve.rust.v0.MediaRecoveryReject
import tve.rust.v0.MediaRecoveryPhase
import tve.rust.v0.MediaRenderTiming
import tve.rust.v0.MediaSnapshot
import tve.rust.v0.MediaStartupReceipt
import tve.rust.v0.NativeMediaTerminal
import tve.rust.v0.ScopeKey
import tve.rust.v0.ScopeSnapshot
import tve.rust.v0.abiInfo
import tve.rust.v0.clockInfo
import tve.rust.v0.clockNowNs
import tve.rust.v0.mediaOrphanTerminal
import java.net.URI
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * One playback operation on Android/JVM.
 * Native executors perform IO/codec work; Rust owns policy, budget, and lifetime accounting.
 */
class TVERustMediaHost(
    val renderer: TVEMediaOutputBackend,
    headers: TVERequestHeaders = TVERequestHeaders(),
    requiresVideo: Boolean = true,
    requiresAudio: Boolean = true,
    generation: ULong = 1uL,
    val audioPrerollMs: Int = 0,
    recoveringPlayback: Boolean = false,
    speechPreviewRequested: Boolean = false,
    private val captionStartupMs: Int = 0,
    private val requiresCaptionStartup: Boolean = false,
) {
    // A local PCM reserve protects the audio sink. Only explicit preroll
    // requests may extend the playback deadline or delay the Rust timeline.
    val reserveStartupAudio = requiresAudio && (speechPreviewRequested || audioPrerollMs > 0 || captionStartupMs > 0)

    data class Result(
        val error: String?,
        val scope: ScopeSnapshot?,
        val media: MediaSnapshot?,
        val startup: MediaStartupReceipt?,
        val retirement: TVERendererBackendCloseResult,
    ) {
        val retryable: Boolean
            get() = error != null && retirement is TVERendererBackendCloseResult.Succeeded &&
                scope?.physicalReturned == true && media?.physicalReturned == true &&
                when (scope?.firstError) {
                    is CoreException.Expired, is CoreException.HostFailure, is CoreException.InvalidTime -> true
                    else -> false
                }
    }

    companion object {
        private const val CAPACITY_SAMPLE_NS = 50_000_000L
        val NATIVE_PROFILE = Id128(hi = 0x5456455255535456uL, lo = 1uL)

        fun identity(): Id128 {
            val uuid = UUID.randomUUID()
            return Id128(hi = uuid.mostSignificantBits.toULong(), lo = uuid.leastSignificantBits.toULong())
        }

        fun verifyABI() {
            val abi = abiInfo()
            if (abi.controlMajor != 1u || abi.resourceMajor != 1u || (abi.capabilities and 0x3ffuL) != 0x3ffuL) {
                throw CoreException.MissingCapability()
            }
        }
    }

    private val control: ScheduledExecutorService = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "TVEngine.rust.media.control").apply { isDaemon = true }
    }
    private val io = Executors.newSingleThreadExecutor { r ->
        Thread(r, "TVEngine.rust.media.io").apply { isDaemon = true }
    }
    private val lifeLock = ReentrantLock()
    private val returnedLatch = CountDownLatch(1)
    internal val diagnosticAttempt = headers.diagnosticAttempt
    private val transport = TVERustMediaTransport(headers, recoveringPlayback) {
        runCatching { control.execute { finishIfReturned() } }
    }
    private val pendingEnqueues = java.util.concurrent.atomic.AtomicInteger(0)

    private var scope: ContractScope?
    val key: ScopeKey
    val authorization: MediaAuthorization
    val scopeHandle: ULong
    internal var history: ((ULong, Long) -> Unit)? = null
    val axis: Id128 = identity()

    private var cancelled = false
    private var ioJoined = true
    private var activeFetch: FetchRequest? = null
    private var lastFetch: Pair<ULong, FetchKind>? = null
    private var loggedPhase: MediaRecoveryPhase? = null
    private var loggedRejection: MediaRecoveryReject? = null
    private var lastVideoFormatSummary: String? = null
    private var lastContinuationRevision: ULong = 1uL
    private val openedAtNs = System.nanoTime()
    private var unresolvedFetchBody: TVERustMediaTransport.BodyReturn? = null
    private var pendingRefresh: FetchRequest? = null
    private var retirement: TVERendererBackendCloseResult? = null
    private var failure: Throwable? = null
    private var completionCallback: ((Result) -> Unit)? = null
    private var started = false
    private var pumpPending = false
    private var pumpRequested = false
    private var openedCallback: (() -> Unit)? = null
    private var configurationPending = false
    private var observationPending = false
    private var lastObservationNs: Long? = null
    private var effectPending: ULong? = null
    private var scheduledWake: ScheduledFuture<*>? = null
    private var scheduledWakeNs: ULong? = null
    private var loaded = false
    private var completed = false
    private var startup: MediaStartupReceipt? = null
    private val captionGate = java.util.concurrent.atomic.AtomicBoolean(false)
    @Volatile private var captionStartupCutoffNs: ULong? = null
    @Volatile private var inPlaceHoldDeadlineNs: ULong? = null
    val isInPlaceTranslationHeld: Boolean get() = inPlaceHoldDeadlineNs != null
    @Volatile var canStartPlayback = !requiresCaptionStartup
        private set

    fun beginInPlaceTranslationHold(maxHoldMs: Long): Boolean {
        if (isCancelled || control.isShutdown) return false
        if (renderer.beginInPlaceTranslationHold() == null) return false
        val deadlineNs = clockNowNs() + maxHoldMs.coerceIn(1_000L, 20_000L).toULong() * 1_000_000uL
        inPlaceHoldDeadlineNs = deadlineNs
        control.execute {
            if (isCancelled) {
                inPlaceHoldDeadlineNs = null
                return@execute
            }
            val now = clockNowNs()
            TVERustMediaBuffer.api.tve_rust_recognition_window(1, scopeHandle.toLong(), 8_000)
            if (loaded) renderer.requestAudioPreview(this)
            observe()
            pump()
            armWake(minOf(deadlineNs, now + 100_000_000uL))
        }
        return true
    }

    fun endInPlaceTranslationPreroll() {
        if (control.isShutdown) return
        control.execute {
            if (inPlaceHoldDeadlineNs != null) {
                inPlaceHoldDeadlineNs = null
                renderer.releaseInPlaceTranslationHold()
            }
        }
    }

    fun releaseCaptionStartup(ready: Boolean) {
        if (control.isShutdown) return
        control.execute {
            if (isCancelled) return@execute
            if (inPlaceHoldDeadlineNs != null) {
                inPlaceHoldDeadlineNs = null
                renderer.releaseInPlaceTranslationHold()
                return@execute
            }
            if (requiresCaptionStartup && !ready) return@execute
            val held = captionGate.getAndSet(false)
            if (!held && canStartPlayback) return@execute
            captionStartupCutoffNs = null
            if (held) {
                val status = TVERustMediaBuffer.api.tve_rust_translation_preroll(1, scopeHandle.toLong(), 0L)
                tvePlaybackLog("caption-start release status=$status")
                if (status != 0) {
                    beginStop(CoreException.InvalidState())
                    return@execute
                }
            }
            canStartPlayback = true
            observe()
            pump()
        }
    }

    @Volatile var reachedEnd = false
        private set
    val isCancelled: Boolean
        get() = lifeLock.withLock { cancelled }

    fun currentScope(): ContractScope? = lifeLock.withLock { scope }

    init {
        verifyABI()
        val k = ScopeKey(
            source = identity(),
            sourceGeneration = 1uL,
            request = identity(),
            hostGeneration = generation,
            clockDomain = clockInfo().domain,
        )
        key = k
        authorization = MediaAuthorization(
            key = k,
            reader = identity(),
            readerGeneration = 1uL,
            profile = NATIVE_PROFILE,
            requiresVideo = requiresVideo,
            requiresAudio = requiresAudio,
            pcmAnalysis = false,
            translation = false,
            historyStore = false,
        )
        val createdScope = ContractScope.newMediaSession(
            authorization = authorization,
            nowNs = clockNowNs(),
            limits = ContractLimits(
                storageBytes = 64uL * 1024uL * 1024uL,
                resourceBytes = 24uL * 1024uL * 1024uL,
                metadataBytes = 4uL * 1024uL * 1024uL,
                maxCommands = 64u,
            ),
            controlMajor = 1u,
            resourceMajor = 1u,
            requiredCaps = 0x3ffuL,
        )
        scope = createdScope
        scopeHandle = createdScope.resourceScopeHandle()
    }

    fun start(
        url: URI,
        opened: () -> Unit = {},
        completion: (Result) -> Unit,
    ) {
        control.execute {
            if (started || isCancelled) {
                completion(Result("start-refused", null, null, null, TVERendererBackendCloseResult.Cancelled))
                return@execute
            }
            started = true
            completionCallback = completion
            openedCallback = opened
            renderer.prepareForNewSession(this)
            try {
                val activeScope = currentScope() ?: throw CoreException.Revoked()
                if (captionStartupMs > 0) {
                    val cutoff = clockNowNs() + captionStartupMs.toULong() * 1_000_000uL
                    val status = TVERustMediaBuffer.api.tve_rust_translation_preroll(1, scopeHandle.toLong(), cutoff.toLong())
                    captionGate.set(status == 0)
                    if (status == 0) {
                        captionStartupCutoffNs = cutoff
                        armWake(cutoff)
                    }
                    tvePlaybackLog("caption-start capMs=$captionStartupMs status=$status")
                } else if (audioPrerollMs > 0) activeScope.requestMediaAudioDelay(audioPrerollMs.toUInt(), clockNowNs())
                if (captionStartupMs > 0 || (reserveStartupAudio && audioPrerollMs == 0)) {
                    // Demand only: up to four seconds of speech, three of decoding
                    // and one of scheduling margin. Never hold the playback clock.
                    val status = TVERustMediaBuffer.api.tve_rust_recognition_window(1, scopeHandle.toLong(), 8_000)
                    if (status != 0) tvePlaybackLog("preview-window fallback status=$status")
                }
                val coreUrl = TVERequestHeaders.canonicalCoreUrl(url)
                if (coreUrl != url.toString()) {
                    transport.registerSourceAlias(coreUrl, url)
                }
                val advance = activeScope.beginMediaSource(coreUrl, clockNowNs())
                history?.invoke(scopeHandle, 0L)
                perform(advance)
            } catch (error: Throwable) {
                beginStop(error)
            }
        }
    }

    private fun perform(advance: MediaAdvance) {
        if (isCancelled) {
            finishIfReturned()
            return
        }
        if (loggedPhase != advance.phase) {
            loggedPhase = advance.phase
            tvePlaybackLog("phase gen=${key.hostGeneration} attempt=$diagnosticAttempt phase=${advance.phase}")
        }
        advance.rejected?.let {
            if (it != loggedRejection) {
                loggedRejection = it
                tvePlaybackLog("phase gen=${key.hostGeneration} attempt=$diagnosticAttempt phase=${advance.phase} rejected=$it")
            }
        }
        if (advance.cancelNative) {
            reachedEnd = !isCancelled && (advance.phase == MediaRecoveryPhase.RUNNING || advance.phase == MediaRecoveryPhase.RESUMED)
            beginStop(currentScope()?.snapshot()?.firstError)
            return
        }
        advance.fetch?.let { request ->
            try {
                dispatchOrKeepRefresh(request, advance.phase)
            } catch (error: Throwable) {
                beginStop(error)
                return
            }
        }
        if (advance.initializations.isNotEmpty()) {
            if (configurationPending) {
                beginStop(CoreException.InvalidState())
                return
            }
            val vInit = advance.initializations.firstOrNull { it.kind == MediaKind.VIDEO }
            val aInit = advance.initializations.firstOrNull { it.kind == MediaKind.AUDIO }
            val nextFmt = buildString {
                if (vInit != null) {
                    append("${vInit.codec}:${vInit.width}x${vInit.height}")
                    vInit.colorInfo?.dynamicRange?.let { append("/$it") }
                } else {
                    append("no-video")
                }
                if (aInit != null) {
                    append("+${aInit.codec}:${aInit.sampleRate}Hz/${aInit.channels}ch")
                }
            }
            val prevFmt = lastVideoFormatSummary
            if (prevFmt != nextFmt) {
                lastVideoFormatSummary = nextFmt
                tvePlaybackLog("abr format gen=${key.hostGeneration} attempt=$diagnosticAttempt from=${prevFmt ?: "none"} to=$nextFmt" +
                    " lastBps=${transport.lastMediaThroughputBps} ewmaBps=${transport.ewmaThroughputBps}")
            }
            configurationPending = true
            renderer.configureRust(this, advance.initializations) { result ->
                control.execute {
                    configurationPending = false
                    if (isCancelled) {
                        finishIfReturned()
                        return@execute
                    }
                    try {
                        result.getOrThrow()
                        val activeScope = currentScope() ?: throw CoreException.Revoked()
                        val next = activeScope.advanceMedia(MediaControlEvent.ConfigurationReturned(true), clockNowNs())
                        loaded = true
                        val opened = openedCallback
                        openedCallback = null
                        opened?.invoke()
                        perform(next)
                        pump()
                        observe()
                    } catch (error: Throwable) {
                        beginStop(error)
                    }
                }
            }
        }
        val command = advance.effect
        if (command != null && effectPending == null) {
            if (command.kind == tve.rust.v0.MediaEffectKind.INSTALL_CONTINUATION &&
                command.sourceRevision != lastContinuationRevision
            ) {
                val prevRev = lastContinuationRevision
                lastContinuationRevision = command.sourceRevision
                tvePlaybackLog("abr switch gen=${key.hostGeneration} attempt=$diagnosticAttempt fromRev=$prevRev toRev=${command.sourceRevision}" +
                    " lastBps=${transport.lastMediaThroughputBps} ewmaBps=${transport.ewmaThroughputBps}")
            }
            effectPending = command.commandId
            renderer.executeRustMediaEffect(command, this) { result ->
                control.execute {
                    effectPending = null
                    try {
                        val receipt = result.getOrThrow()
                        if (receipt != null) {
                            val activeScope = currentScope() ?: throw CoreException.Revoked()
                            activeScope.ackMediaEffect(receipt)
                        }
                        if (isCancelled) {
                            finishIfReturned()
                        } else {
                            val activeScope = currentScope() ?: throw CoreException.Revoked()
                            perform(activeScope.advanceMedia(MediaControlEvent.Wake, clockNowNs()))
                            pump()
                            observe()
                        }
                    } catch (error: Throwable) {
                        if (isCancelled) finishIfReturned() else beginStop(error)
                    }
                }
            }
        }
        advance.observeAtNs?.let { armWake(it) }
        if (startup == null && captionGate.get()) {
            captionStartupCutoffNs?.let { cutoff ->
                if (clockNowNs() < cutoff) armWake(cutoff)
            }
        }
        // Keep the caption reader live even when video produces no slot wakes.
        if (loaded && renderer.hasPreviewSubscriber &&
            (advance.phase == MediaRecoveryPhase.RUNNING || advance.phase == MediaRecoveryPhase.PREPARING)
        ) {
            armWake(clockNowNs() + 60_000_000uL)
        }
    }

    private fun dispatchOrKeepRefresh(request: FetchRequest, phase: MediaRecoveryPhase) {
        if (request.key != key) throw CoreException.ForeignScope()
        if (ioJoined) {
            if (pendingRefresh != null) throw CoreException.InvalidState()
            dispatchFetch(request)
            return
        }
        val owner = activeFetch
        val allowed = owner != null && owner.key == request.key && owner.id != request.id &&
            (phase == MediaRecoveryPhase.RUNNING ||
                (phase == MediaRecoveryPhase.PREPARING && request.kind == FetchKind.VIDEO_PLAYLIST && owner.kind == FetchKind.MEDIA))
        if (!allowed) {
            throw CoreException.InvalidState()
        }
        val existing = pendingRefresh
        if (existing != null) {
            if (existing != request) throw CoreException.InvalidState()
            return
        }
        pendingRefresh = request
    }

    private fun dispatchFetch(request: FetchRequest) {
        check(ioJoined && activeFetch == null)
        activeFetch = request
        lastFetch = request.id to request.kind
        ioJoined = false
        io.execute {
            var advanceResult: kotlin.Result<MediaAdvance>? = null
            var bodyReturn: TVERustMediaTransport.BodyReturn? = null
            var drained: ContinuousHeaderDrain? = null
            try {
                val activeScope = currentScope()
                if (activeScope == null) {
                    advanceResult = kotlin.Result.failure(CoreException.Revoked())
                    bodyReturn = TVERustMediaTransport.BodyReturn.NotAcquired
                } else {
                    when (val returned = transport.fetch(request, activeScope)) {
                        is TVERustMediaTransport.FetchReturn.Drained -> {
                            bodyReturn = TVERustMediaTransport.BodyReturn.NotAcquired
                            drained = returned.receipt
                        }
                        is TVERustMediaTransport.FetchReturn.Body -> {
                            val completedResult = runCatching {
                                activeScope.completeMediaFetch(returned.buffer, returned.completion, clockNowNs())
                            }
                            val releaseStatus = TVERustMediaBuffer.releaseBuffer(returned.buffer)
                            bodyReturn = if (releaseStatus == 0) {
                                TVERustMediaTransport.BodyReturn.Returned
                            } else {
                                TVERustMediaTransport.BodyReturn.Failed(returned.buffer, releaseStatus)
                            }
                            advanceResult = if (completedResult.isSuccess && releaseStatus != 0) {
                                kotlin.Result.failure(TVERustMediaFailure.Status(releaseStatus))
                            } else {
                                completedResult
                            }
                        }
                    }
                }
            } catch (failure: TVERustMediaTransport.FetchFailure) {
                advanceResult = kotlin.Result.failure(failure.causeError)
                bodyReturn = failure.body
            } catch (error: Throwable) {
                advanceResult = kotlin.Result.failure(error)
                bodyReturn = null
            }

            control.execute {
                if (activeFetch != request) {
                    beginStop(CoreException.InvalidState())
                    return@execute
                }
                if (bodyReturn?.discharged != true || !transport.fetchIdle) {
                    if (bodyReturn != null && !bodyReturn.discharged) {
                        unresolvedFetchBody = bodyReturn
                    }
                    beginStop(advanceResult?.exceptionOrNull() ?: CoreException.InvalidState())
                    return@execute
                }
                activeFetch = null
                ioJoined = true
                if (isCancelled) {
                    finishIfReturned()
                    return@execute
                }
                val drainedReceipt = drained
                if (drainedReceipt != null) {
                    try {
                        if (bodyReturn !is TVERustMediaTransport.BodyReturn.NotAcquired || pendingRefresh != null ||
                            drainedReceipt.key != request.key || drainedReceipt.requestId != request.id
                        ) {
                            throw CoreException.InvalidState()
                        }
                        val activeScope = currentScope() ?: throw CoreException.InvalidState()
                        activeScope.finishContinuousHeaderDrain(drainedReceipt, clockNowNs())
                        perform(activeScope.advanceMedia(MediaControlEvent.Wake, clockNowNs()))
                    } catch (error: Throwable) {
                        beginStop(error)
                    }
                    return@execute
                }
                val finalResult = advanceResult
                if (finalResult == null) {
                    beginStop(CoreException.InvalidState())
                    return@execute
                }
                finalResult.fold(
                    onSuccess = { next ->
                        val existingPending = pendingRefresh
                        if (existingPending != null && next.fetch != null) {
                            if (existingPending == next.fetch) {
                                pendingRefresh = null
                            } else {
                                beginStop(CoreException.InvalidState())
                                return@fold
                            }
                        }
                        perform(next)
                        val pending = pendingRefresh
                        if (!isCancelled && ioJoined && pending != null) {
                            val activeScope = currentScope()
                            if (activeScope == null) {
                                beginStop(CoreException.Revoked())
                                return@fold
                            }
                            val snapshot = activeScope.snapshot()
                            if (snapshot.key != pending.key || snapshot.revoked) {
                                beginStop(snapshot.firstError)
                                return@fold
                            }
                            if (clockNowNs() >= pending.deadlineNs) {
                                beginStop(CoreException.Expired())
                                return@fold
                            }
                            pendingRefresh = null
                            dispatchFetch(pending)
                        }
                    },
                    onFailure = { error ->
                        val owner = currentScope()
                        if (error is TVERustMediaTransport.SlowSegment && owner != null && pendingRefresh == null) {
                            val ignored = com.sun.jna.ptr.LongByReference()
                            if (TVERustMediaBuffer.api.tve_rust_ts_retry(
                                    1, scopeHandle.toLong(), request.id.toLong(), 2, ignored
                                ) == 0
                            ) {
                                tvePlaybackLog("http gen=${request.key.hostGeneration} attempt=$diagnosticAttempt req=${request.id} skip=slow-segment")
                                try {
                                    perform(owner.advanceMedia(MediaControlEvent.Wake, clockNowNs()))
                                } catch (wakeError: Throwable) {
                                    beginStop(wakeError)
                                }
                            } else {
                                beginStop(CoreException.Expired())
                            }
                        } else if (error is TVERustMediaTransport.ProbeFailure && owner != null &&
                            pendingRefresh == null && TVERustMediaBuffer.api.tve_rust_abr_probe(
                                1, scopeHandle.toLong(), request.id.toLong(), error.action
                            ) == 0
                        ) {
                            tvePlaybackLog("abr probe-failed gen=${request.key.hostGeneration} attempt=$diagnosticAttempt req=${request.id}" +
                                " kind=${request.kind} action=${error.action}" +
                                " lastBps=${transport.lastMediaThroughputBps} ewmaBps=${transport.ewmaThroughputBps}")
                            try {
                                perform(owner.advanceMedia(MediaControlEvent.Wake, clockNowNs()))
                            } catch (failure: Throwable) {
                                beginStop(failure)
                            }
                        } else beginStop(error)
                    },
                )
            }
        }
    }

    private fun armWake(deadlineNs: ULong) {
        if (isCancelled) return
        val existing = scheduledWakeNs
        if (existing != null && existing <= deadlineNs) return
        scheduledWake?.cancel(false)
        val now = clockNowNs()
        val remainingNs = if (deadlineNs > now) (deadlineNs - now).toLong() else 0L
        scheduledWakeNs = deadlineNs
        scheduledWake = control.schedule({
            scheduledWake = null
            scheduledWakeNs = null
            if (isCancelled) {
                finishIfReturned()
                return@schedule
            }
            try {
                val activeScope = currentScope() ?: throw CoreException.Revoked()
                perform(activeScope.advanceMedia(MediaControlEvent.Wake, clockNowNs()))
                if (loaded) renderer.requestAudioPreview(this)
                observe()
                pump()
                val holdDeadline = inPlaceHoldDeadlineNs
                if (holdDeadline != null) {
                    val nowNs = clockNowNs()
                    if (nowNs >= holdDeadline) {
                        inPlaceHoldDeadlineNs = null
                        renderer.releaseInPlaceTranslationHold()
                    } else {
                        armWake(minOf(holdDeadline, nowNs + 100_000_000uL))
                    }
                }
            } catch (error: Throwable) {
                beginStop(error)
            }
        }, remainingNs, TimeUnit.NANOSECONDS)
    }

    private fun observe() {
        if (!loaded || isCancelled || observationPending) return
        lastObservationNs = System.nanoTime()
        observationPending = true
        renderer.observeRustMedia(key) { result ->
            control.execute {
                observationPending = false
                if (isCancelled) {
                    finishIfReturned()
                    return@execute
                }
                try {
                    val fact = result.getOrThrow()
                    if (fact != null) {
                        val activeScope = currentScope() ?: throw CoreException.Revoked()
                        perform(activeScope.advanceMedia(MediaControlEvent.Platform(fact), clockNowNs()))
                    }
                } catch (error: Throwable) {
                    beginStop(error)
                }
            }
        }
    }

    // Slot release, codec input and drain can signal the same capacity change.
    // Consume one wake at a time, rearming before the capacity snapshot.
    private val wakeQueued = java.util.concurrent.atomic.AtomicBoolean(false)

    fun wake() {
        if (control.isShutdown || !wakeQueued.compareAndSet(false, true)) return
        control.execute {
            wakeQueued.set(false)
            if (isCancelled) finishIfReturned() else {
                pump()
                // Every slot can immediately supply input. Only coalesce the
                // extra platform snapshots when Rust has armed a follow-up.
                // Explicit deadlines, configuration and effect receipts bypass this.
                val last = lastObservationNs
                if (scheduledWake == null || last == null || System.nanoTime() - last >= CAPACITY_SAMPLE_NS) {
                    observe()
                }
            }
        }
    }

    private fun pump() {
        pumpRequested = true
        if (!loaded || isCancelled || pumpPending || currentScope() == null) return
        pumpRequested = false
        pumpPending = true
        renderer.withRustCapacity { kinds ->
            try {
                for (kind in kinds) {
                    if (isCancelled) break
                    dispatchInput(kind)
                }
            } catch (error: Throwable) {
                fail(error)
            } finally {
                if (!control.isShutdown) {
                    control.execute {
                        pumpPending = false
                        if (isCancelled) finishIfReturned()
                        else if (pumpRequested) pump()
                    }
                }
            }
        }
    }

    // Called on the renderer queue for an available track. A refill chains
    // from an existing grant and still owns a separate stop/join reference.
    internal fun dispatchInput(kind: MediaKind) {
        if (isCancelled) return
        pendingEnqueues.incrementAndGet()
        try {
            renderer.requestRustInput(kind, this)
        } catch (error: Throwable) {
            notifyEnqueueHandled()
            throw error
        }
    }

    // No renderer or control queue is held during the two native calls.
    // Until this returns, the host owns the lease even on a failed timing lookup.
    fun reserveInput(kind: MediaKind): Pair<MediaPacket, MediaRenderTiming>? {
        if (isCancelled) return null
        val activeScope = currentScope() ?: return null
        val now = clockNowNs()
        val packet = activeScope.reserveMediaPacket(kind, now) ?: return null
        try {
            return packet to activeScope.mediaRenderTiming(key, packet.token, now)
        } catch (error: Throwable) {
            reject(packet)
            throw error
        }
    }

    fun fail(error: Throwable) {
        if (control.isShutdown) return
        control.execute { beginStop(error) }
    }

    private fun beginStop(error: Throwable?) {
        if (error != null && failure == null && !isCancelled) failure = error
        val first = lifeLock.withLock {
            if (cancelled) false else {
                cancelled = true
                true
            }
        }
        if (first) {
            if (error != null) {
                val snapshot = runCatching { currentScope()?.mediaRecoverySnapshot() }.getOrNull()
                val mediaSnap = runCatching { currentScope()?.mediaSnapshot() }.getOrNull()
                val request = lastFetch?.let { " lastReq=${it.first} kind=${it.second}" }.orEmpty()
                val detail = (error as? TVERustMediaFailure.Platform)?.reason?.let { " detail=$it" }.orEmpty()
                val renderDiag = runCatching { renderer.diagnosticSummary() }.getOrNull()
                    ?.takeIf { it.isNotEmpty() }?.let { " $it" }.orEmpty()
                val queueDiag = mediaSnap?.let { " queued=${it.queued} queuedKB=${it.queuedBytes / 1024uL}" }.orEmpty()
                tvePlaybackLog("stop gen=${key.hostGeneration} attempt=$diagnosticAttempt clockStarted=${startup != null}" +
                    " elapsedMS=${(System.nanoTime() - openedAtNs) / 1_000_000}$request" +
                    " phase=${snapshot?.phase} rev=${snapshot?.sourceRevision}" +
                    " reject=${snapshot?.firstReject} sourceErr=${snapshot?.lastSourceError?.diagnosticCode()}" +
                    " error=${error.diagnosticCode()}$detail$queueDiag$renderDiag")
            }
            scheduledWake?.cancel(false)
            scheduledWake = null
            scheduledWakeNs = null
            openedCallback = null
            transport.markStopping()
            val cause = error?.let(::tveRustMediaCause)
            runCatching { currentScope()?.stopMedia(cause) }
            transport.cancel()
            renderer.stop { result ->
                control.execute {
                    retirement = result
                    finishIfReturned()
                }
            }
        }
        finishIfReturned()
    }

    fun requestStop() {
        if (control.isShutdown) return
        control.execute { beginStop(null) }
    }

    fun close() {
        if (!started) {
            val activeScope = lifeLock.withLock {
                val s = scope
                scope = null
                s
            }
            if (activeScope != null) {
                runCatching { activeScope.stopMedia(null) }
                runCatching {
                    activeScope.mediaNativeTerminal(
                        NativeMediaTerminal(
                            key = key, ioTasks = 0u, consumers = 0u, configureTasks = 0u,
                            decodeInFlight = 0u, outputLeases = 0u, ingressSlots = 0u,
                            workJoined = true, hostDetached = true, retirementSucceeded = true,
                        ),
                    )
                }
                activeScope.close()
            }
            control.shutdown()
            io.shutdown()
            returnedLatch.countDown()
            return
        }
        requestStop()
        returnedLatch.await()
    }

    fun recordStartup(receipt: MediaStartupReceipt) {
        if (control.isShutdown) return
        control.execute {
            if (startup == null) {
                tvePlaybackLog("clock gen=${key.hostGeneration} attempt=$diagnosticAttempt appliedMS=${(System.nanoTime() - openedAtNs) / 1_000_000}")
            }
            startup = receipt
        }
    }

    fun notifyEnqueueHandled() {
        if (pendingEnqueues.decrementAndGet() == 0 && isCancelled) {
            wake()
        }
    }

    private fun finishIfReturned() {
        val currentRetirement = retirement
        if (!isCancelled || !ioJoined || unresolvedFetchBody != null || !transport.isJoined ||
            currentRetirement == null || configurationPending || observationPending || effectPending != null ||
            pumpPending || pendingEnqueues.get() != 0 || completed
        ) {
            return
        }
        val physical = renderer.rustPhysicalFacts()
        if (physical.slots != 0) return
        if (!physical.codecIdle && currentRetirement !is TVERendererBackendCloseResult.Failed) return
        // A failed device release is terminal once callbacks and slot owners
        // have joined. Keep the handle in the renderer and report physical
        // return as incomplete so the controller blocks reuse.
        renderer.detachRustHost()

        try {
            val terminal = NativeMediaTerminal(
                key = key, ioTasks = 0u, consumers = 0u, configureTasks = 0u,
                decodeInFlight = 0u, outputLeases = 0u, ingressSlots = 0u,
                workJoined = true, hostDetached = true,
                retirementSucceeded = currentRetirement is TVERendererBackendCloseResult.Succeeded,
            )
            val activeScope = currentScope()
            val result = if (activeScope != null) {
                activeScope.mediaNativeTerminal(terminal)
                val snapshot = activeScope.snapshot()
                val media = runCatching { activeScope.mediaSnapshot() }.getOrNull()
                // A revoked operation can be the first host observation of a
                // previously frozen core failure. Keep explicit stops silent.
                val err = failure?.let { error ->
                    if (tveRustMediaCause(error) is CoreException.Revoked) {
                        snapshot.firstError?.diagnosticCode() ?: error.diagnosticCode()
                    } else error.diagnosticCode()
                }
                    ?: if (snapshot.physicalReturned && media?.physicalReturned == true) null
                    else "physical-return-incomplete(scope=${snapshot.physicalReturned},media=${media?.physicalReturned},leases=${snapshot.leaseHandles},buffers=${snapshot.resourceHandles},backings=${snapshot.liveBackings},activeFetches=${media?.activeFetches},queued=${media?.queued})"
                Result(err, snapshot, media, startup, currentRetirement)
            } else {
                mediaOrphanTerminal(scopeHandle, terminal)
                Result(failure?.diagnosticCode(), null, null, startup, currentRetirement)
            }
            pendingRefresh = null
            completed = true
            val cb = completionCallback
            completionCallback = null
            lifeLock.withLock {
                val old = scope
                scope = null
                old
            }?.close()
            control.execute {
                cb?.invoke(result)
                returnedLatch.countDown()
                control.shutdown()
                io.shutdown()
            }
        } catch (error: Throwable) {
            if (failure == null) failure = error
        }
    }

    fun reject(packet: MediaPacket) {
        val status = TVERustMediaBuffer.hostLeaseReturn(packet.lease, 2)
        if (status != 0) {
            fail(TVERustMediaFailure.Status(status))
            return
        }
        try {
            currentScope()?.mediaPacketReturned(key, packet.token)
        } catch (error: Throwable) {
            fail(error)
        }
    }

    fun copySamplePayload(packet: MediaPacket): ByteArray =
        copySamplePayloadInto(packet) { ByteArray(it) }.first

    fun copySamplePayloadInto(packet: MediaPacket, bufferProvider: (Int) -> ByteArray): Pair<ByteArray, Int> {
        val activeScope = currentScope()
        if (activeScope == null) {
            reject(packet)
            throw CoreException.Revoked()
        }
        return try {
            TVERustMediaBuffer.copyPayloadIntoAndReleaseLease(
                scopeHandle = scopeHandle,
                key = key,
                token = packet.token,
                lease = packet.lease,
                nowNs = clockNowNs(),
                onAdmitted = { activeScope.acceptMediaPacket(key, packet.token, clockNowNs()) },
                bufferProvider = bufferProvider,
            )
        } catch (error: Throwable) {
            runCatching { activeScope.mediaPacketReturned(key, packet.token) }
            throw error
        }
    }
}
