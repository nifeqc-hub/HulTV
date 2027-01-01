package tve.engine.android

import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.media.MediaCodecInfo
import android.view.Surface
import tve.engine.core.TVEAvccCodecConfig
import tve.engine.core.TVEIngressSlotPool
import tve.engine.core.TVEMediaOutputBackend
import tve.engine.core.TVEPhysicalFacts
import tve.engine.core.TVEPlaybackStats
import tve.engine.core.TVERendererBackendCloseResult
import tve.engine.core.TVERendererBackendErrorSummary
import tve.engine.core.TVERustMediaFailure
import tve.engine.core.TVERustMediaBuffer
import tve.engine.core.TVERustMediaHost
import tve.engine.core.diagnosticCode
import tve.engine.core.rationalToMicros
import tve.engine.core.tvePlaybackLog
import tve.rust.v0.ContractScope
import tve.rust.v0.CoreException
import tve.rust.v0.MediaEffectCommand
import tve.rust.v0.MediaEffectKind
import tve.rust.v0.MediaEffectReceipt
import tve.rust.v0.MediaInitialization
import tve.rust.v0.MediaKind
import tve.rust.v0.MediaOutputFact
import tve.rust.v0.MediaOutputFactKind
import tve.rust.v0.MediaPacket
import tve.rust.v0.MediaPendingSample
import tve.rust.v0.MediaPlatformFact
import tve.rust.v0.MediaRenderTiming
import tve.rust.v0.MediaRendererBinding
import tve.rust.v0.MediaStartupAck
import tve.rust.v0.MediaStartupReceipt
import tve.rust.v0.ScopeKey
import tve.rust.v0.clockNowNs
import java.nio.ByteBuffer
import java.util.ArrayDeque
import tve.engine.core.playbackQueue
import android.os.Handler
import android.os.Looper
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Android native A/V playback renderer using MediaCodec (H.264 -> Surface, AAC -> PCM)
 * and AudioTrack, driven by Rust OwnedCore policy.
 */
class TVEAndroidPlaybackRenderer : TVEMediaOutputBackend {
    companion object {
        private val previewQueue = playbackQueue("TVEngine.caption.audio")
        const val VIDEO_QUEUE_CAPACITY = 64
        const val AUDIO_QUEUE_CAPACITY = 64
        private const val MAX_DECODE_IN_FLIGHT = 16
        private const val AUDIO_INPUT_BURST = 2
        private const val VIDEO_BURST = 3
        private const val AUDIO_REFILL_US = 120_000L
        private const val AUDIO_MAX_HEADROOM_US = 250_000L
        private const val HANDOFF_AUDIO_HEADROOM_US = 650_000L
        private const val STARTUP_AUDIO_US = 180_000L
        private const val STARTUP_AUDIO_FILL_LIMIT_NS = 250_000_000L
        private const val CAPTION_START_AUDIO_US = 850_000L
        private const val CAPTION_FILL_LIMIT_NS = 800_000_000L
        private const val VIDEO_LEAD_NS = 80_000_000L
        private const val MAX_VIDEO_LEAD_NS = 150_000_000L
        private const val MAX_RELEASE_LEAD_US = 500_000L
        private const val DRAIN_INTERVAL_MS = 8L
        private const val LATE_THRESHOLD_US = -45_000L
        private val KINDS_AUDIO = listOf(MediaKind.AUDIO)
        private val KINDS_VIDEO = listOf(MediaKind.VIDEO)
        private val KINDS_BOTH = listOf(MediaKind.AUDIO, MediaKind.VIDEO)
    }

    private data class InFlightSample(
        val packet: MediaPacket,
        val timing: MediaRenderTiming,
        val kind: MediaKind,
        override val ptsUs: Long,
        val slot: tve.engine.core.TVEPlaybackIngressReservation,
    ) : TVEVideoPtsMatcher.Input {
        override val durationUs: Long get() = rationalToMicros(timing.duration)
    }

    private val queue = playbackQueue("TVEngine.android.renderer")
    private val videoInput = playbackQueue("TVEngine.android.input")
    private val audioInput = playbackQueue("TVEngine.android.audioInput").apply {
        // Reapply on worker recreation after idle timeout. Never boost the
        // optional PCM consumer, network fetches or the video input worker.
        val factory = threadFactory
        threadFactory = java.util.concurrent.ThreadFactory { task ->
            factory.newThread {
                try {
                    android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY)
                } catch (_: SecurityException) { }
                task.run()
            }
        }
    }
    private val frameHandler = Handler(Looper.getMainLooper())
    private data class Input(val sample: InFlightSample, val data: ByteArray, val size: Int)
    private data class Pcm(val sample: InFlightSample, val data: ByteBuffer, val last: Boolean)
    private val videoScratch = Array(VIDEO_BURST) { ByteArray(0) }
    private val audioScratch = Array(AUDIO_INPUT_BURST) { ByteArray(0) }
    private val preparing = mutableSetOf<MediaKind>()
    private val pending = mutableMapOf<MediaKind, ArrayDeque<Input>>()
    private var pendingPcm: Pcm? = null
    private data class Presentation(val revision: ULong, val token: ULong, val ptsUs: Long, val codecPtsUs: Long)
    private data class HeldStartupFrame(val index: Int, val presentation: Presentation)
    private val heldStartupVideo = ArrayDeque<HeldStartupFrame>()
    private var deferredVideoFrame: HeldStartupFrame? = null
    private val awaitingPresentation = ArrayDeque<Presentation>()
    internal var videoHandoffCover: TVEVideoHandoffCover? = null
    private var handoffCapture: TVEVideoHandoffCover.Capture? = null
    private var handoffCodec: MediaCodec? = null
    private var videoIsSdr = false
    private var observedRevision = 0uL
    private var codecEpoch = 0L
    private var videoEos = false
    private var audioEos = false
    private var scheduledVideoNs = 0L
    private var deferredVideo = false
    private val finalMask = com.sun.jna.ptr.LongByReference()
    private var submittedFrames = 0L
    @Volatile private var droppedFrames = 0L
    private var retiredFrames = 0L
    @Volatile private var lateFrames = 0L
    @Volatile private var lastVideoEndUs = Long.MIN_VALUE
    @Volatile private var lastQueuedVideoEndUs = Long.MIN_VALUE
    @Volatile private var underrunStalled = false
    private var underrunStalledFrames = 0L
    private var underrunFirstVideoPtsUs = Long.MIN_VALUE
    @Volatile private var translationHeld = false
    private var translationHoldUs = Long.MIN_VALUE
    private var lastFrameReport = 0L
    private val slots = TVEIngressSlotPool(VIDEO_QUEUE_CAPACITY, AUDIO_QUEUE_CAPACITY)
    private val clock = TVEAndroidMediaClock()
    private val muted = AtomicBoolean(false)

    @Volatile private var outputSurface: Surface? = null
    private val surfaceLock = Object()
    @Volatile override var onStatsUpdate: ((ScopeKey, TVEPlaybackStats) -> Unit)? = null

    @Volatile private var activeHost: TVERustMediaHost? = null
    @Volatile private var binding: MediaRendererBinding? = null
    @Volatile private var generation = 0L
    private var factSequence = 0uL
    private var actuationSequence = 0uL
    @Volatile private var installedSourceRevision = 0uL
    @Volatile private var audioPcmTap: ((TVEAudioPcmFrame) -> Unit)? = null
    @Volatile private var previewPcmTap: ((TVEAudioPcmFrame) -> Unit)? = null
    @Volatile private var previewFormat: MediaInitialization? = null
    override val hasPreviewSubscriber: Boolean get() = previewPcmTap != null
    val canPreviewAudio: Boolean get() = previewFormat != null
    private val previewPending = AtomicBoolean()
    private var decoderFormat: MediaInitialization? = null
    private var previewDecoder: TVEAndroidAudioPreview? = null
    private var previewRevision = 0uL
    private var previewReceiver: ((TVEAudioPcmFrame) -> Unit)? = null

    @Volatile private var audioChannelMode: Int = 0
    @Volatile private var forceStereoOutput: Boolean = false

    fun setAudioChannelMode(mode: Int) {
        val clamped = mode.coerceIn(0, 3)
        audioChannelMode = clamped
        if (clamped != 0) {
            queue.execute {
                val cur = pcmOutput
                if (!retirementStarted && cur != null && cur.outputMask != AudioFormat.CHANNEL_OUT_STEREO) {
                    runCatching { switchToStereoOnQueue("channel-mode-$clamped") }
                }
            }
        }
    }

    fun setAudioPcmTap(handler: ((TVEAudioPcmFrame) -> Unit)?) {
        audioPcmTap = handler
    }

    fun setPreviewAudioPcmTap(handler: ((TVEAudioPcmFrame) -> Unit)?) {
        previewPcmTap = handler
        if (handler != null) activeHost?.let { host ->
            requestAudioPreview(host)
            host.wake()
        }
        if (handler == null) previewQueue.execute {
            if (previewPcmTap == null) discardPreviewOnQueue()
        }
    }

    override fun requestAudioPreview(host: TVERustMediaHost) {
        if (!hasPreviewSubscriber || !previewPending.compareAndSet(false, true)) return
        previewQueue.execute {
            try {
                previewAudioOnQueue(host, continuation = false)
            } finally {
                previewPending.set(false)
            }
        }
    }

    private fun discardPreviewOnQueue() {
        decoderFormat = null
        previewDecoder?.close()
        previewDecoder = null
        previewReceiver = null
        previewRevision = 0uL
    }

    private fun previewAudioOnQueue(host: TVERustMediaHost, continuation: Boolean) {
        if (activeHost !== host || host.isCancelled || retirementStarted) return
        val current = binding ?: return
        if (current.key != host.key) return
        val scope = host.currentScope() ?: return
        val format = previewFormat ?: return
        val receiver = previewPcmTap ?: return
        val revision = installedSourceRevision
        if (revision == 0uL || retirementStarted) return
        if (previewRevision != revision || previewReceiver !== receiver || decoderFormat !== format) discardPreviewOnQueue()
        val decoder = previewDecoder ?: TVEAndroidAudioPreview(format, generation, revision.toLong()) { frame ->
            if (activeHost === host && installedSourceRevision == revision && previewFormat === format && !retirementStarted && !host.isCancelled && previewPcmTap === receiver)
                receiver(frame)
        }.also {
            decoderFormat = format
            previewDecoder = it
            previewReceiver = receiver
            previewRevision = revision
        }
        if (!decoder.available) return
        val readStartedNs = System.nanoTime()
        val packets = try {
            scope.previewMediaAudio(current, revision, decoder.cursor, clock.currentRational(), clockNowNs())
        } catch (_: CoreException) { return }
        val next = packets.takeWhile { it.configurationDigest.contentEquals(format.configurationDigest) }
        decoder.submit(next, readStartedNs, continuation) { through ->
            // A normal capacity wake may have won the race. Never resume an
            // old decoder, advance twice or retain the borrowed Rust scope.
            previewQueue.execute {
                if (previewDecoder !== decoder || !decoder.available || decoder.cursor != through ||
                    binding !== current || installedSourceRevision != revision ||
                    previewFormat !== format || previewPcmTap !== receiver) return@execute
                previewAudioOnQueue(host, continuation = true)
            }
        }
    }

    /** Synchronous, non-blocking render clock snapshot for 60Hz subtitle alignment. */
    fun currentRenderClock(): TVERenderClockSnapshot {
        val us = clock.currentTimeUs()
        val rate = clock.currentRate()
        val bufferedEnd = maxOf(lastVideoEndUs, lastQueuedVideoEndUs)
        return TVERenderClockSnapshot(
            sessionId = generation,
            sourceRevision = installedSourceRevision.toLong(),
            renderTimeUs = us,
            seconds = us / 1_000_000.0,
            rate = rate,
            isPlaying = rate > 0f,
            hostUptimeNs = System.nanoTime(),
            bufferedVideoEndUs = bufferedEnd.takeUnless { it == Long.MIN_VALUE },
            expectsVideo = expectsVideo.takeIf { installedSourceRevision != 0uL },
        )
    }

    fun audioPresentationErrorUs(): Long? =
        if (clock.currentRate() == 1f) audioProgress?.presentationErrorUs(System.nanoTime()) else null
    private var startupReceipt: MediaStartupReceipt? = null
    private var lastDiagnosticStatsNs: Long? = null
    @Volatile private var retirementStarted = false
    @Volatile private var videoFrames = 0L
    @Volatile private var audioSamples = 0L
    @Volatile private var audioWriteBlocked = false
    private var startupFillSinceNs: Long? = null
    private var startupAudioFilling = false
    private var audioHandoffCushion = false
    private var loggedStartupAudioBlock = false
    private var isReadyForDisplay = false

    @Volatile private var videoCodec: MediaCodec? = null
    @Volatile private var audioCodec: MediaCodec? = null
    @Volatile private var ffmpegVideo: TVEFfmpegDecoder.VideoSession? = null
    @Volatile private var ffmpegAudio: TVEFfmpegDecoder.AudioSession? = null
    @Volatile private var rawPcmInit: MediaInitialization? = null
    private var softwareAudioChannels = 0
    private var activeVideoMime: String = ""
    private var activeVideoHardware: Boolean = false
    @Volatile private var expectsVideo = false
    private var expectsAudio = false
    private val hasVideoDecoder: Boolean get() = videoCodec != null || ffmpegVideo != null
    private val hasAudioDecoder: Boolean get() = audioCodec != null || ffmpegAudio != null || rawPcmInit != null
    private var failedCandidate: MediaCodec? = null
    private var audioTrack: AudioTrack? = null
    private var audioSampleRate = 48_000
    private var pcmOutput: TVEPcmOutput? = null
    @Volatile private var audioProgress: TVEAudioProgress? = null
    private var lastAudioRestartNs: Long? = null
    @Volatile private var nalLengthBytes = 4
    @Volatile private var videoConfigDigest: ByteArray = byteArrayOf()
    @Volatile private var videoInitDigest: ByteArray = byteArrayOf()
    @Volatile private var audioConfigDigest: ByteArray = byteArrayOf()
    @Volatile private var audioInitDigest: ByteArray = byteArrayOf()

    private var videoPts = TVEVideoPtsMatcher()
    private var videoDecoderName = "unknown"
    private val inFlightVideo = ArrayDeque<InFlightSample>()
    private val inFlightAudio = ArrayDeque<InFlightSample>()
    private var drainTask: Future<*>? = null
    private var codecSurface: Surface? = null
    private var surfaceUnavailableSince: Long? = null
    private var sourceDiagnosticsAvailable = true

    fun setSurface(surface: Surface?) {
        synchronized(surfaceLock) {
            outputSurface = surface
            if (surface != null && surface.isValid) {
                surfaceLock.notifyAll()
            }
        }
        queue.execute {
            if (surface == null || surface !== codecSurface) clearHandoffCoverOnQueue()
            val codec = videoCodec ?: return@execute
            if (!retirementStarted && surface != null && surface === outputSurface && surface.isValid) {
                if (android.os.Build.VERSION.SDK_INT >= 23) {
                    runCatching { codec.setOutputSurface(surface) }
                        .onSuccess {
                            codecSurface = surface
                            surfaceUnavailableSince = null
                            tvePlaybackLog("surface bound gen=$generation id=${System.identityHashCode(surface)} monoMS=${System.nanoTime() / 1_000_000L}")
                            activeHost?.wake()
                        }
                        .onFailure {
                            tvePlaybackLog("surface bind-failed gen=$generation id=${System.identityHashCode(surface)} error=${it.diagnosticCode()} monoMS=${System.nanoTime() / 1_000_000L}")
                            activeHost?.fail(it)
                        }
                } else {
                    activeHost?.fail(UnsupportedOperationException("setOutputSurface requires API 23"))
                }
            }
        }
    }

    override fun prepareForNewSession(host: TVERustMediaHost) {
        queue.submit {
            // Keep rendering responsive under background CPU load. Some TV
            // builds disallow raising the priority, so retain the default there.
            try {
                android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY)
            } catch (_: SecurityException) { }
            activeHost = host
            binding = null
            generation += 1L
            awaitingPresentation.clear()
            observedRevision = 0uL
            factSequence = 0uL
            installedSourceRevision = 0uL
            startupReceipt = null
            lastDiagnosticStatsNs = null
            retirementStarted = false
            submittedFrames = 0L
            droppedFrames = 0L
            retiredFrames = 0L
            lateFrames = 0L
            scheduledVideoNs = 0L
            lastVideoEndUs = Long.MIN_VALUE
            lastQueuedVideoEndUs = Long.MIN_VALUE
            underrunStalled = false
            underrunStalledFrames = 0L
            underrunFirstVideoPtsUs = Long.MIN_VALUE
            translationHeld = false
            translationHoldUs = Long.MIN_VALUE
            lastFrameReport = 0L
            videoFrames = 0L
            audioSamples = 0L
            audioWriteBlocked = false
            startupFillSinceNs = null
            startupAudioFilling = false
            audioHandoffCushion = false
            loggedStartupAudioBlock = false
            pcmOutput = null
            audioProgress = null
            lastAudioRestartNs = null
            isReadyForDisplay = false
            muted.set(false)
            clock.reset()
            releaseCodecsOnQueue()?.let { throw TVERustMediaFailure.Platform(it.reason) }
            emitStatsOnQueue("loading", null)
        }.get()
    }

    override fun configureRust(
        host: TVERustMediaHost,
        initializations: List<MediaInitialization>,
        completion: (Result<Unit>) -> Unit,
    ) {
        queue.execute {
            try {
                if (activeHost !== host || retirementStarted) throw CoreException.Revoked()
                if (binding != null) {
                    if (underrunStalled) {
                        val nowUs = clock.currentTimeUs()
                        underrunStalled = false
                        underrunFirstVideoPtsUs = Long.MIN_VALUE
                        clock.setRate(1f, nowUs)
                        if (!muted.get()) runCatching { audioTrack?.play() }
                        tvePlaybackLog("stall underrun-resume reason=format-switch clockUs=$nowUs")
                    }
                    val audio = initializations.singleOrNull { it.kind == MediaKind.AUDIO }
                    val keepAudio = audioCodec != null && audio != null &&
                        audio.configurationDigest.contentEquals(audioConfigDigest) &&
                        audio.digest.contentEquals(audioInitDigest)
                    handoffOnQueue(host, initializations, keepAudio, System.nanoTime(), completion)
                    return@execute
                }
                var step = "bindMediaRenderer"
                try {
                    val scope = host.currentScope() ?: throw CoreException.Revoked()
                    val newBinding = MediaRendererBinding(
                        key = host.key,
                        rendererGeneration = generation.toULong(),
                        programmeAxis = host.axis,
                        scheduleRevision = 1uL,
                    )
                    scope.bindMediaRenderer(newBinding, clockNowNs())
                    step = "mediaIngressSupply"
                    scope.mediaIngressSupply(
                        key = host.key,
                        revision = 1uL,
                        videoSlots = VIDEO_QUEUE_CAPACITY.toUInt(),
                        audioSlots = AUDIO_QUEUE_CAPACITY.toUInt(),
                        nowNs = clockNowNs(),
                    )
                    step = "configureCodecs"
                    configureCodecsOnQueue(initializations)
                    binding = newBinding
                    installedSourceRevision = 1uL
                    startDrainLoopOnQueue()
                    emitStatsOnQueue("formats-ready", null)
                    completion(Result.success(Unit))
                } catch (error: Throwable) {
                    tvePlaybackLog(
                        "format configure-failed step=$step err=${error.diagnosticCode()} gen=$generation initCount=${initializations.size}",
                    )
                    throw error
                }
            } catch (error: Throwable) {
                completion(Result.failure(error))
            }
        }
    }

    // The copy worker may already own the last old packet. Never queue EOS
    // ahead of its publication, and never block the renderer's drain loop.
    private fun flushTrackOnQueue(kind: MediaKind) {
        if (kind in preparing || kind in pending) return
        val video = kind == MediaKind.VIDEO
        if (video && (videoEos || inFlightVideo.isEmpty())) return
        if (!video && (audioEos || inFlightAudio.isEmpty())) return
        val codec = (if (video) videoCodec else audioCodec) ?: return
        val index = codec.dequeueInputBuffer(0L)
        if (index < 0) return
        codec.queueInputBuffer(index, 0, 0, 0L, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
        if (video) videoEos = true else audioEos = true
    }

    private fun handoffOnQueue(
        host: TVERustMediaHost,
        formats: List<MediaInitialization>,
        keepAudio: Boolean,
        started: Long,
        completion: (Result<Unit>) -> Unit,
    ) {
        deferredVideoFrame?.let { deferred ->
            runCatching { videoCodec?.releaseOutputBuffer(deferred.index, false) }
            deferredVideoFrame = null
        }
        if (keepAudio) audioHandoffCushion = true
        val result = runCatching {
            if (activeHost !== host || host.isCancelled || retirementStarted) throw CoreException.Revoked()
            flushTrackOnQueue(MediaKind.VIDEO)
            if (!keepAudio) flushTrackOnQueue(MediaKind.AUDIO)
            val videoBusy = MediaKind.VIDEO in preparing || MediaKind.VIDEO in pending ||
                inFlightVideo.isNotEmpty() || scheduledVideoNs - System.nanoTime() > 0L
            val audioBusy = !keepAudio && (MediaKind.AUDIO in preparing || MediaKind.AUDIO in pending ||
                inFlightAudio.isNotEmpty() || pendingPcm != null)
            val canCover = keepAudio && videoIsSdr && videoFrames > 0 && !muted.get() &&
                formats.firstOrNull { it.kind == MediaKind.VIDEO }.isSdr()
            if (canCover && handoffCapture == null && inFlightVideo.size <= 3 &&
                scheduledVideoNs - System.nanoTime() <= 200_000_000L
            ) {
                handoffCapture = codecSurface?.takeIf { it === outputSurface && it.isValid }
                    ?.let { videoHandoffCover?.capture(it, videoFrames) }
            } else if (!canCover) {
                clearHandoffCoverOnQueue()
            }
            if (videoBusy || audioBusy) {
                if (System.nanoTime() - started >= 4_000_000_000L) {
                    throw TVERustMediaFailure.Platform("decoder-handoff-timeout")
                }
                queue.schedule({
                    handoffOnQueue(host, formats, keepAudio, started, completion)
                }, DRAIN_INTERVAL_MS, TimeUnit.MILLISECONDS)
                return
            }
            handoffCapture?.let { captured ->
                // Wall time may advance during a held clock. Prefer a frame
                // from the current picture over one copied several frames ago.
                if (captured.revealDeadlineNs == 0L &&
                    (!captured.fresh || videoFrames - captured.afterFrame > 4)
                ) {
                    clearHandoffCoverOnQueue()
                    handoffCapture = codecSurface?.takeIf { it === outputSurface && it.isValid }
                        ?.let { videoHandoffCover?.capture(it, videoFrames) }
                }
            }
            handoffCapture?.let { request ->
                videoHandoffCover?.reveal(request)
                if (request.waiting) {
                    queue.schedule({
                        handoffOnQueue(host, formats, keepAudio, started, completion)
                    }, DRAIN_INTERVAL_MS, TimeUnit.MILLISECONDS)
                    return
                }
            }
            if (keepAudio) {
                releaseVideoOnQueue()
            } else {
                releaseCodecsOnQueue()?.let { throw TVERustMediaFailure.Platform(it.reason) }
            }
            configureCodecsOnQueue(formats, keepAudio)
            if (handoffCapture != null) handoffCodec = videoCodec
            Unit
        }
        audioHandoffCushion = false
        if (result.isFailure) clearHandoffCoverOnQueue()
        completion(result)
    }

    private fun MediaInitialization?.isSdr(): Boolean =
        this != null && (colorInfo == null || colorInfo?.dynamicRange == tve.rust.v0.VideoDynamicRange.SDR)

    private fun clearHandoffCoverOnQueue() {
        handoffCapture?.let { videoHandoffCover?.clear(it) }
        handoffCapture = null
        handoffCodec = null
    }

    private fun flushFinalOnQueue() {
        val host = activeHost ?: return
        if (retirementStarted || host.isCancelled ||
            ((videoEos || inFlightVideo.isEmpty()) && (audioEos || inFlightAudio.isEmpty()))) return
        if (TVERustMediaBuffer.api.tve_rust_final_drain(1, host.scopeHandle.toLong(), finalMask) != 0) return
        if ((finalMask.value and 1L) != 0L) flushTrackOnQueue(MediaKind.VIDEO)
        if ((finalMask.value and 2L) != 0L) flushTrackOnQueue(MediaKind.AUDIO)
    }

    // During startup and short refills, publish the first access unit
    // immediately. A full decoder already has enough input to batch again.
    private fun audioHeadroomUs(): Long? =
        audioProgress?.queuedDurationUs(System.nanoTime()) ?: clock.audioHeadroomUs()

    private fun needsAudioInput(): Boolean =
        inFlightAudio.size < AUDIO_INPUT_BURST * 2 &&
            (startupReceipt == null || (audioHeadroomUs() ?: Long.MAX_VALUE) < AUDIO_REFILL_US)

    // Yield only surplus video work. Never gate startup, a paused clock, a
    // missing audio track, or a distant timestamp across a discontinuity.
    private fun favorAudio(): Boolean {
        if (audioEos || !hasAudioDecoder || startupReceipt == null) return false
        val ahead = scheduledVideoNs - System.nanoTime()
        if (ahead !in VIDEO_LEAD_NS..500_000_000L) return false
        return (audioHeadroomUs() ?: return false) < AUDIO_REFILL_US
    }

    override fun withRustCapacity(completion: (List<MediaKind>) -> Unit) {
        queue.execute {
            if (retirementStarted || binding == null) {
                completion(emptyList())
                return@execute
            }
            val audioReady = canAccept(MediaKind.AUDIO)
            val videoReady = canAccept(MediaKind.VIDEO)
            deferredVideo = videoReady && favorAudio()
            val videoAccepted = videoReady && !deferredVideo
            val kinds = when {
                audioReady && videoAccepted -> KINDS_BOTH
                audioReady -> KINDS_AUDIO
                videoAccepted -> KINDS_VIDEO
                else -> emptyList()
            }
            completion(kinds)
        }
    }

    // Only the renderer queue grants capacity and publishes inputs. Independent
    // workers own native reservations and copies, never codecs or output facts.
    override fun requestRustInput(kind: MediaKind, host: TVERustMediaHost) {
        if (activeHost !== host || retirementStarted || !canAccept(kind)) {
            host.notifyEnqueueHandled()
            return
        }
        val video = kind == MediaKind.VIDEO
        val epoch = codecEpoch
        val codec: Any? = if (video) (videoCodec ?: ffmpegVideo) else (audioCodec ?: ffmpegAudio ?: rawPcmInit)
        val budget = if (video || needsAudioInput()) 1
            else minOf(AUDIO_INPUT_BURST, MAX_DECODE_IN_FLIGHT - inFlightAudio.size)
        val config = if (video) videoConfigDigest else audioConfigDigest
        val init = if (video) videoInitDigest else audioInitDigest
        val length = nalLengthBytes
        val expected = binding
        val revision = installedSourceRevision
        preparing.add(kind)
        val worker = if (video) videoInput else audioInput
        val scratchPool = if (video) videoScratch else audioScratch
        worker.execute {
            val inputs = ArrayDeque<Input>(budget)
            val prepared = runCatching {
                while (inputs.size < budget && !host.isCancelled && !retirementStarted) {
                    val (packet, timing) = host.reserveInput(kind) ?: break
                    val unit = packet.binding.unit
                    if (timing.binding != expected || timing.token != packet.token ||
                        unit.playlistRevision > revision || !unit.configDigest.contentEquals(config) ||
                        !unit.initDigest.contentEquals(init)) {
                        host.reject(packet)
                        break
                    }
                    val slot = slots.reserve(kind)
                    if (slot == null) {
                        host.reject(packet)
                        break
                    }
                    try {
                        val slotIdx = inputs.size
                        val (raw, rawLen) = host.copySamplePayloadInto(packet) { needed ->
                            if (slotIdx < scratchPool.size && needed <= 1024 * 1024) {
                                var existing = scratchPool[slotIdx]
                                if (existing.size < needed) {
                                    existing = ByteArray(maxOf(needed, existing.size * 2, 16384))
                                    scratchPool[slotIdx] = existing
                                }
                                existing
                            } else {
                                ByteArray(needed)
                            }
                        }
                        val (data, dataLen) = if (video && length > 0) TVEAvccCodecConfig.avccSampleToAnnexB(raw, rawLen, length)
                            ?: throw TVERustMediaFailure.Platform("avcc-to-annexb") else (raw to rawLen)
                        inputs.addLast(Input(InFlightSample(packet, timing, kind, rationalToMicros(timing.pts), slot), data, dataLen))
                    } catch (error: Throwable) {
                        slot.cancel()
                        throw error
                    }
                }
            }
            queue.execute publish@{
                try {
                    if (epoch != codecEpoch || codec !== (if (video) (videoCodec ?: ffmpegVideo) else (audioCodec ?: ffmpegAudio ?: rawPcmInit)) ||
                        activeHost !== host || retirementStarted || host.isCancelled) return@publish
                    preparing.remove(kind)
                    prepared.getOrThrow()
                    if (inputs.isEmpty()) return@publish
                    for (input in inputs) {
                        if (!input.sample.slot.transfer(kind)) throw CoreException.HostFailure()
                    }
                    pending[kind] = inputs
                    feedOnQueue(kind)
                } catch (error: Throwable) {
                    host.fail(error)
                } finally {
                    if (pending[kind] !== inputs) {
                        for (input in inputs) {
                            input.sample.slot.cancel()
                            input.sample.slot.releaseTransferred()
                        }
                    }
                    host.notifyEnqueueHandled()
                }
            }
        }
    }

    private fun hasCodecSurface(): Boolean =
        codecSurface?.let { it === outputSurface && it.isValid } == true

    private fun canAccept(kind: MediaKind): Boolean {
        if (kind in preparing || kind in pending) return false
        if (if (kind == MediaKind.VIDEO) videoEos else audioEos) return false
        return if (kind == MediaKind.VIDEO) hasVideoDecoder && hasCodecSurface() && inFlightVideo.size < MAX_DECODE_IN_FLIGHT
        else hasAudioDecoder && pendingPcm == null && inFlightAudio.size < MAX_DECODE_IN_FLIGHT
    }

    private fun feedOnQueue(kind: MediaKind) {
        val inputs = pending[kind] ?: return
        val video = kind == MediaKind.VIDEO
        if (video && !hasCodecSurface()) return
        if (video && ffmpegVideo != null) {
            val swVideo = ffmpegVideo!!
            val target = outputSurface?.takeIf { it.isValid } ?: return
            while (inputs.isNotEmpty()) {
                val input = inputs.removeFirst()
                val rendered = swVideo.decodeToSurface(input.data, input.size, target)
                submittedFrames++
                if (rendered > 0) {
                    videoFrames += rendered.toLong()
                    isReadyForDisplay = true
                    recordPresentedSample(input.sample.ptsUs, System.nanoTime())
                    val now = System.nanoTime()
                    if (startupReceipt != null && clock.currentRate() > 0f &&
                        (lastFrameReport == 0L || now - lastFrameReport >= 500_000_000L)
                    ) {
                        lastFrameReport = now
                        emitStatsOnQueue("playing", null)
                    }
                }
                try {
                    recordOutputOnQueue(MediaOutputFactKind.VIDEO_BACKEND_ACCEPTED, input.sample)
                } finally {
                    input.sample.slot.releaseTransferred()
                }
            }
            pending.remove(kind)
            activeHost?.wake()
            return
        }
        if (!video && (ffmpegAudio != null || rawPcmInit != null)) {
            val swAudio = ffmpegAudio
            val rawPcm = rawPcmInit
            while (inputs.isNotEmpty() && pendingPcm == null) {
                val input = inputs.removeFirst()
                var retained = false
                try {
                    val pcmBytes: ByteArray?
                    val sr: Int
                    val ch: Int
                    if (rawPcm != null) {
                        pcmBytes = TVEAudioDecoderFormat.convertRawPcmTo16Bit(input.data, input.size, rawPcm.configuration)
                        sr = rawPcm.sampleRate.toInt()
                        ch = rawPcm.channels.toInt()
                    } else {
                        pcmBytes = swAudio!!.decode(input.data, input.size)
                        sr = swAudio.sampleRate
                        ch = swAudio.channels
                    }
                    if (pcmBytes == null || pcmBytes.isEmpty()) continue
                    if (audioTrack == null || sr != audioSampleRate ||
                        ch != softwareAudioChannels
                    ) {
                        val fmt = MediaFormat.createAudioFormat(
                            MediaFormat.MIMETYPE_AUDIO_RAW,
                            sr,
                            ch,
                        )
                        fmt.setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
                        configurePcmOnQueue(fmt)
                        softwareAudioChannels = ch
                    }
                    val output = pcmOutput ?: throw CoreException.HostFailure()
                    val buf = ByteBuffer.wrap(pcmBytes)
                    val bytes = output.copy(buf, audioChannelMode)
                    if (!bytes.hasRemaining()) continue
                    audioPcmTap?.let { tap ->
                        val size = bytes.remaining()
                        val frames = size / output.outputFrameBytes
                        if (size in 1..2_097_152 && frames in 1..(audioSampleRate / 4) &&
                            frames * output.outputFrameBytes == size
                        ) {
                            val copy = ByteArray(size)
                            bytes.duplicate().get(copy)
                            val frame = TVEAudioPcmFrame(
                                sessionId = generation,
                                sourceRevision = installedSourceRevision.toLong(),
                                renderPtsUs = input.sample.ptsUs,
                                durationUs = frames * 1_000_000L / audioSampleRate,
                                sampleRate = audioSampleRate,
                                channels = output.track.channelCount,
                                encoding = output.outputEncoding,
                                channelMask = output.outputMask,
                                frameCount = frames,
                                pcm = copy,
                                bufferedUntilNs = bufferedUntilNs(),
                            )
                            runCatching { tap(frame) }.onFailure { if (audioPcmTap === tap) audioPcmTap = null }
                        }
                    }
                    pendingPcm = Pcm(input.sample, bytes, false)
                    retained = true
                } finally {
                    if (!retained) input.sample.slot.releaseTransferred()
                }
            }
            if (inputs.isEmpty()) pending.remove(kind)
            val host = activeHost ?: return
            if (!retirementStarted && canAccept(kind) && needsAudioInput()) {
                host.dispatchInput(kind)
            } else {
                host.wake()
            }
            return
        }
        val codec = (if (video) videoCodec else audioCodec) ?: throw CoreException.HostFailure()
        try {
            while (inputs.isNotEmpty()) {
                val input = inputs.first
                val index = codec.dequeueInputBuffer(0L)
                if (index < 0) return // keep the unsubmitted suffix for the next drain
                val buffer = codec.getInputBuffer(index) ?: throw CoreException.HostFailure()
                buffer.clear()
                buffer.put(input.data, 0, input.size)
                codec.queueInputBuffer(index, 0, input.size, input.sample.ptsUs, 0)
                inputs.removeFirst()
                if (video) {
                    inFlightVideo.addLast(input.sample)
                    val endUs = input.sample.ptsUs + input.sample.durationUs.coerceAtLeast(33_333L)
                    if (lastQueuedVideoEndUs == Long.MIN_VALUE || endUs > lastQueuedVideoEndUs) {
                        lastQueuedVideoEndUs = endUs
                    }
                } else {
                    inFlightAudio.addLast(input.sample)
                }
            }
        } catch (ce: MediaCodec.CodecException) {
            if (video && activeVideoHardware && activeVideoMime.isNotEmpty()) {
                TVEDecoderSelector.markHardwareUnstable(activeVideoMime)
                tvePlaybackLog("hw-decoder-unstable step=feed mime=$activeVideoMime -> fallback-software")
            }
            throw ce
        }
        pending.remove(kind)
        val host = activeHost ?: return
        // Only a successful codec submission can chain a refill. A dry
        // source returns to the normal host wake/deadline path.
        if (kind == MediaKind.AUDIO && !retirementStarted && canAccept(kind) && needsAudioInput()) {
            host.dispatchInput(kind)
        } else {
            host.wake()
        }
    }

    override fun observeRustMedia(
        expectedRustKey: ScopeKey,
        completion: (Result<MediaPlatformFact?>) -> Unit,
    ) {
        queue.execute {
            try {
                if (activeHost?.key != expectedRustKey) {
                    completion(Result.success(null))
                    return@execute
                }
                flushFinalOnQueue()
                val host = activeHost
                val scope = host?.currentScope()
                val current = binding
                if (host != null && scope != null && current != null) {
                    requestAudioPreview(host)
                    if (startupReceipt == null) tryStartupOnQueue(scope, current, host)
                }
                val fact = platformFactOnQueue()
                if (fact != null) {
                    emitStatsOnQueue(if (clock.currentRate() > 0f) "playing" else if (underrunStalled) "buffering" else "held", null)
                }
                completion(Result.success(fact))
            } catch (error: Throwable) {
                completion(Result.failure(error))
            }
        }
    }

    override fun executeRustMediaEffect(
        command: MediaEffectCommand,
        host: TVERustMediaHost,
        completion: (Result<MediaEffectReceipt?>) -> Unit,
    ) {
        queue.execute {
            try {
                if (activeHost !== host || retirementStarted) throw CoreException.Revoked()
                val scope = host.currentScope() ?: throw CoreException.Revoked()
                val fact = platformFactOnQueue() ?: throw CoreException.Revoked()
                val beforeRational = clock.currentRational()
                val beforeUs = clock.currentTimeUs()
                val targetUs = command.renderTarget?.let(::rationalToMicros) ?: beforeUs
                val targetRational = command.renderTarget ?: beforeRational

                val claimed = scope.claimMediaEffect(command, fact, clockNowNs())
                if (claimed.effect == null) {
                    completion(Result.success(null))
                    return@execute
                }
                val sequence = when (command.kind) {
                    MediaEffectKind.HOLD -> {
                        underrunStalled = false
                        underrunFirstVideoPtsUs = Long.MIN_VALUE
                        translationHeld = false
                        translationHoldUs = Long.MIN_VALUE
                        scheduledVideoNs = 0L
                        actuationSequence += 1uL
                        audioProgress?.resetFilter()
                        clock.setRate(0f, beforeUs)
                        runCatching { audioTrack?.pause() }
                        emitStatsOnQueue("buffering", null)
                        actuationSequence
                    }
                    MediaEffectKind.INSTALL_CONTINUATION -> {
                        underrunStalled = false
                        underrunFirstVideoPtsUs = Long.MIN_VALUE
                        translationHeld = false
                        translationHoldUs = Long.MIN_VALUE
                        scheduledVideoNs = 0L
                        lastVideoEndUs = Long.MIN_VALUE
                        lastQueuedVideoEndUs = Long.MIN_VALUE
                        installedSourceRevision = command.sourceRevision
                        0uL
                    }
                    MediaEffectKind.RESUME -> {
                        underrunStalled = false
                        underrunFirstVideoPtsUs = Long.MIN_VALUE
                        translationHeld = false
                        translationHoldUs = Long.MIN_VALUE
                        scheduledVideoNs = 0L
                        actuationSequence += 1uL
                        clock.setRate(1f, targetUs)
                        if (!muted.get()) runCatching { audioTrack?.play() }
                        emitStatsOnQueue("playing", null)
                        actuationSequence
                    }
                }
                val afterRational = clock.currentRational()
                val actualTarget = if (command.kind == MediaEffectKind.HOLD) beforeRational else targetRational
                val receipt = MediaEffectReceipt(
                    command = command,
                    succeeded = command.kind == MediaEffectKind.INSTALL_CONTINUATION || sequence > 0uL,
                    actuationSequence = sequence,
                    actualClock = afterRational,
                    actualTarget = actualTarget,
                    rateIsZero = clock.currentRate() == 0f,
                    rateIsOne = clock.currentRate() == 1f,
                    nativeMonotonicNs = System.nanoTime().toULong(),
                )
                completion(Result.success(receipt))
            } catch (error: Throwable) {
                completion(Result.failure(error))
            }
        }
    }

    override fun beginInPlaceTranslationHold(): Long? {
        return try {
            queue.submit<Long?> {
                if (retirementStarted || startupReceipt == null) return@submit null
                if (translationHeld) return@submit translationHoldUs
                if (clock.currentRate() != 1f) return@submit null
                val nowUs = clock.currentTimeUs()
                underrunStalled = false
                underrunFirstVideoPtsUs = Long.MIN_VALUE
                scheduledVideoNs = 0L
                audioProgress?.resetFilter()
                translationHeld = true
                translationHoldUs = nowUs
                clock.setRate(0f, nowUs)
                runCatching { audioTrack?.pause() }
                tvePlaybackLog("translation in-place-hold clockUs=$nowUs")
                emitStatsOnQueue("held", null)
                nowUs
            }.get(500, TimeUnit.MILLISECONDS)
        } catch (_: Throwable) {
            null
        }
    }

    override fun releaseInPlaceTranslationHold() {
        queue.execute {
            if (!translationHeld || retirementStarted) return@execute
            val resumeUs = if (translationHoldUs != Long.MIN_VALUE) translationHoldUs else clock.currentTimeUs()
            translationHeld = false
            translationHoldUs = Long.MIN_VALUE
            scheduledVideoNs = 0L
            clock.setRate(1f, resumeUs)
            if (!muted.get()) runCatching { audioTrack?.play() }
            tvePlaybackLog("translation in-place-resume clockUs=$resumeUs")
            emitStatsOnQueue("playing", null)
            activeHost?.wake()
        }
    }

    override fun muteOutput() {
        muted.set(true)
        queue.execute {
            clearHandoffCoverOnQueue()
            runCatching { audioTrack?.setVolume(0f) }
            runCatching { audioTrack?.pause() }
        }
    }

    override fun stop(completion: (TVERendererBackendCloseResult) -> Unit) {
        synchronized(surfaceLock) {
            retirementStarted = true
            surfaceLock.notifyAll()
        }
        queue.execute {
            retirementStarted = true
            underrunStalled = false
            underrunFirstVideoPtsUs = Long.MIN_VALUE
            lastVideoEndUs = Long.MIN_VALUE
            lastQueuedVideoEndUs = Long.MIN_VALUE
            drainTask?.cancel(false)
            drainTask = null
            clock.setRate(0f, clock.currentTimeUs())
            val closeError = releaseCodecsOnQueue()
            emitStatsOnQueue("stopped", closeError?.reason)
            completion(
                if (closeError == null) TVERendererBackendCloseResult.Succeeded
                else TVERendererBackendCloseResult.Failed(closeError),
            )
        }
    }

    override fun rustPhysicalFacts(): TVEPhysicalFacts = queue.submit<TVEPhysicalFacts> {
        val counts = slots.counts()
        val idle = !hasVideoDecoder && !hasAudioDecoder && failedCandidate == null && audioTrack == null &&
            inFlightVideo.isEmpty() && inFlightAudio.isEmpty()
        TVEPhysicalFacts(slots = counts.third, codecIdle = idle)
    }.get()

    override fun diagnosticSummary(): String {
        val endUs = lastVideoEndUs
        val vBufMs = if (endUs != Long.MIN_VALUE) (endUs - clock.currentTimeUs()) / 1_000L else -1L
        val aBufMs = clock.audioHeadroomUs()?.div(1_000L) ?: -1L
        return "vBufMs=$vBufMs aBufMs=$aBufMs aSamples=$audioSamples aBlocked=$audioWriteBlocked lateFrames=$lateFrames droppedFrames=$droppedFrames rendered=$videoFrames stalled=$underrunStalled"
    }

    override fun detachRustHost() {
        queue.execute { activeHost = null }
    }

    // MARK: - Private codec lifecycle

    // A video-only change must not invalidate an audio input queued on the copy worker.
    private fun releaseVideoOnQueue() {
        preparing.remove(MediaKind.VIDEO)
        pending.remove(MediaKind.VIDEO)?.forEach {
            it.sample.slot.releaseTransferred()
            retiredFrames++
        }
        retiredFrames += inFlightVideo.size.toLong()
        inFlightVideo.forEach { it.slot.releaseTransferred() }
        inFlightVideo.clear()
        deferredVideoFrame = null
        lastQueuedVideoEndUs = Long.MIN_VALUE
        scheduledVideoNs = 0L
        // This codec is discarded, never reconfigured. Keep its handle if release fails.
        videoCodec?.release()
        videoCodec = null
        ffmpegVideo?.release()
        ffmpegVideo = null
    }

    private fun configureCodecsOnQueue(initializations: List<MediaInitialization>, keepAudio: Boolean = false) {
        try {
            installCodecsOnQueue(initializations, keepAudio)
        } catch (failure: Throwable) {
            // An audio failure or a lost surface must not leave a live video decoder.
            releaseCodecsOnQueue()?.let { failure.addSuppressed(TVERustMediaFailure.Platform(it.reason)) }
            throw failure
        }
    }

    private fun installCodecsOnQueue(initializations: List<MediaInitialization>, keepAudio: Boolean) {
        var videoInit: MediaInitialization? = null
        var audioInit: MediaInitialization? = null
        for (init in initializations) {
            when (init.kind) {
                MediaKind.VIDEO -> {
                    if (videoInit != null) throw CoreException.InvalidIdentity()
                    videoInit = init
                }
                MediaKind.AUDIO -> {
                    if (audioInit != null) throw CoreException.InvalidIdentity()
                    audioInit = init
                }
            }
        }
        if (videoInit == null && audioInit == null) throw CoreException.Unsupported()
        expectsVideo = videoInit != null
        expectsAudio = audioInit != null
        val vInit = videoInit
        val aInit = audioInit

        if (vInit != null) {
            if (vInit.codec != tve.rust.v0.MediaCodec.H264 && vInit.codec != tve.rust.v0.MediaCodec.HEVC
                && vInit.codec != tve.rust.v0.MediaCodec.AV1 && vInit.codec != tve.rust.v0.MediaCodec.VP9
                && vInit.codec != tve.rust.v0.MediaCodec.MPEG2)
                throw CoreException.Unsupported()
            if (vInit.width.toInt() <= 0 || vInit.height.toInt() <= 0) throw CoreException.InvalidIdentity()
        }
        if (aInit != null) {
            val sr = aInit.sampleRate.toInt()
            val ch = aInit.channels.toInt()
            if (sr <= 0 || ch !in 1..8) throw CoreException.Unsupported()
        }

        val target: Surface? = if (vInit != null) {
            var surface = outputSurface?.takeIf { it.isValid }
            if (surface == null && !retirementStarted) {
                val deadlineMs = android.os.SystemClock.elapsedRealtime() + 500L
                synchronized(surfaceLock) {
                    while (outputSurface?.takeIf { it.isValid } == null && !retirementStarted) {
                        val remaining = deadlineMs - android.os.SystemClock.elapsedRealtime()
                        if (remaining <= 0L) break
                        try {
                            surfaceLock.wait(remaining)
                        } catch (_: InterruptedException) {
                            Thread.currentThread().interrupt()
                            throw CoreException.Revoked()
                        }
                    }
                    surface = outputSurface?.takeIf { it.isValid }
                }
            }
            if (retirementStarted || activeHost?.isCancelled != false) throw CoreException.Revoked()
            surface ?: throw TVERustMediaFailure.Platform("video-surface-unavailable")
        } else null

        fun checkActive() {
            if (retirementStarted || activeHost?.isCancelled != false) throw CoreException.Revoked()
            if (target != null && (target !== outputSurface || !target.isValid))
                throw TVERustMediaFailure.Platform("video-surface-changed")
        }

        // Open audio decoder in parallel with the hardware video decoder (~50ms faster startup).
        // If Android MediaCodec lacks the audio codec (e.g. AC-3 / E-AC-3 / MP2), fall back to LGPL FFmpeg.
        val isRawPcm = aInit?.codec == tve.rust.v0.MediaCodec.PCM
        val audioFuture: java.util.concurrent.FutureTask<Pair<MediaCodec?, TVEFfmpegDecoder.AudioSession?>>? =
            if (aInit != null && !keepAudio && !isRawPcm) {
                val audioMime = TVEAudioDecoderFormat.mime(aInit)
                java.util.concurrent.FutureTask {
                    val audioSelector = TVEDecoderSelector(::checkActive) { candidate ->
                        runCatching { candidate.release() }
                    }
                    val mc = audioSelector.open(audioMime, null) {
                        TVEAudioDecoderFormat.input(aInit)
                    }
                    if (mc != null) {
                        Pair(mc, null)
                    } else {
                        val sw = TVEAudioDecoderFormat.software(aInit)
                        if (sw != null) Pair(null, sw) else audioSelector.exhausted()
                    }
                }.also { task ->
                    Thread(task, "tve-audio-init").apply { isDaemon = true }.start()
                }
            } else null

        if (vInit != null) {
            val isHevc = vInit.codec == tve.rust.v0.MediaCodec.HEVC
            val isAvc = vInit.codec == tve.rust.v0.MediaCodec.H264
            val isDolbyVision = vInit.colorInfo?.dynamicRange == tve.rust.v0.VideoDynamicRange.DOLBY_VISION
            val dvProfile = vInit.colorInfo?.dolbyVisionProfile?.toInt()
            val dvConfig = vInit.colorInfo?.dolbyVisionConfig
            val compatibleBase = if (isDolbyVision) {
                if (!isHevc || dvConfig == null || dvConfig.size < 5 ||
                    (dvConfig[2].toInt() and 255) ushr 1 != dvProfile ||
                    (dvConfig[3].toInt() and 7) != 5) throw CoreException.Unsupported()
                dvProfile == 8 && ((dvConfig[4].toInt() and 255) ushr 4) in setOf(1, 2, 4)
            } else false
            val fallbackMime = when (vInit.codec) {
                tve.rust.v0.MediaCodec.HEVC -> MediaFormat.MIMETYPE_VIDEO_HEVC
                tve.rust.v0.MediaCodec.AV1 -> "video/av01"
                tve.rust.v0.MediaCodec.VP9 -> MediaFormat.MIMETYPE_VIDEO_VP9
                tve.rust.v0.MediaCodec.MPEG2 -> MediaFormat.MIMETYPE_VIDEO_MPEG2
                else -> MediaFormat.MIMETYPE_VIDEO_AVC
            }

            val hvcc = if (isHevc) TVEAvccCodecConfig.parseHvcc(vInit.configuration)
                ?: throw TVERustMediaFailure.Platform("hvcc-parse") else null
            val avcc = if (isAvc) TVEAvccCodecConfig.parseAvcc(vInit.configuration)
                ?: throw TVERustMediaFailure.Platform("avcc-parse") else null
            nalLengthBytes = hvcc?.nalLengthBytes ?: avcc?.nalLengthBytes ?: 0

            fun buildVideoFormat(targetMime: String): MediaFormat {
                val fmt = MediaFormat.createVideoFormat(targetMime, vInit.width.toInt(), vInit.height.toInt())
                if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
                    fmt.setInteger(MediaFormat.KEY_PRIORITY, 0)
                }
                if (targetMime == MediaFormat.MIMETYPE_VIDEO_DOLBY_VISION) {
                    val profile = when (dvProfile) {
                        5 -> MediaCodecInfo.CodecProfileLevel.DolbyVisionProfileDvheStn
                        8 -> MediaCodecInfo.CodecProfileLevel.DolbyVisionProfileDvheSt
                        else -> throw CoreException.Unsupported()
                    }
                    fmt.setInteger(MediaFormat.KEY_PROFILE, profile)
                }
                if (hvcc != null) {
                    fmt.setByteBuffer("csd-0", ByteBuffer.wrap(hvcc.csd0VpsSpsPps))
                } else if (avcc != null) {
                    fmt.setByteBuffer("csd-0", ByteBuffer.wrap(avcc.csd0Sps))
                    fmt.setByteBuffer("csd-1", ByteBuffer.wrap(avcc.csd1Pps))
                } else if (vInit.configuration.isNotEmpty()) {
                    fmt.setByteBuffer("csd-0", ByteBuffer.wrap(vInit.configuration))
                }
                vInit.colorInfo?.let { color ->
                    when (color.primaries.toInt()) {
                        9 -> fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT2020)
                        1 -> fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
                        5 -> fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT601_PAL)
                        6 -> fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT601_NTSC)
                        else -> when (color.matrix.toInt()) {
                            1 -> fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
                            9 -> fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT2020)
                        }
                    }
                    when (color.transfer.toInt()) {
                        16 -> fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_ST2084)
                        18 -> fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_HLG)
                        1, 6, 14, 15 -> fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
                    }
                    fmt.setInteger(
                        MediaFormat.KEY_COLOR_RANGE,
                        if (color.fullRange) MediaFormat.COLOR_RANGE_FULL else MediaFormat.COLOR_RANGE_LIMITED,
                    )
                    buildCta861HdrStaticInfo(color.masteringDisplay, color.contentLightLevel)?.let { hdrStatic ->
                        fmt.setByteBuffer(MediaFormat.KEY_HDR_STATIC_INFO, ByteBuffer.wrap(hdrStatic))
                    }
                }
                return fmt
            }

            val videoTarget = requireNotNull(target)
            val selector = TVEDecoderSelector(::checkActive) { candidate ->
                // Keep ownership if release throws. Do not allocate a second candidate.
                failedCandidate = candidate
                candidate.release()
                failedCandidate = null
            }
            val preferSwVideo = TVEDecoderSelector.shouldPreferSoftware(fallbackMime)
            var swVideoSession: TVEFfmpegDecoder.VideoSession? = null
            val vCodec: MediaCodec? = try {
                val nativeDolby = if (isDolbyVision && !preferSwVideo) {
                    selector.open(MediaFormat.MIMETYPE_VIDEO_DOLBY_VISION, videoTarget, preferSoftware = false) {
                        buildVideoFormat(MediaFormat.MIMETYPE_VIDEO_DOLBY_VISION)
                    }
                } else null
                if (isDolbyVision && nativeDolby == null && !compatibleBase) selector.exhausted()
                val mc = nativeDolby ?: selector.open(
                    fallbackMime, videoTarget, TVEDecoderSelector.profile(isHevc, vInit.configuration),
                    preferSoftware = preferSwVideo,
                ) { buildVideoFormat(fallbackMime) }
                if (mc != null) {
                    mc
                } else if (TVEDecoderSelector.decodeMode == TVEDecoderSelector.DecodeMode.SOFTWARE_ONLY) {
                    // Raw Surface posting is still an explicit software-decoder path.
                    // Automatic playback only selects video decoders with scheduled presentation.
                    swVideoSession = TVEFfmpegDecoder.openVideo(
                        vInit.codec, vInit.width.toInt(), vInit.height.toInt(), vInit.configuration,
                    )
                    if (swVideoSession != null) null else selector.exhausted()
                } else {
                    selector.exhausted()
                }
            } catch (videoFailure: Throwable) {
                if (audioFuture != null) {
                    runCatching {
                        val pair = audioFuture.get()
                        pair.first?.release()
                        pair.second?.release()
                    }
                }
                throw videoFailure
            }
            videoEos = false
            deferredVideo = false
            scheduledVideoNs = 0L
            awaitingPresentation.clear()
            videoCodec = vCodec
            ffmpegVideo = swVideoSession
            activeVideoMime = fallbackMime
            activeVideoHardware = vCodec != null && selector.lastOpenedHardware
            videoPts = TVEVideoPtsMatcher()
            videoDecoderName = if (vCodec != null) {
                runCatching { vCodec.name.take(96).replace(Regex("[^A-Za-z0-9._-]"), "_") }.getOrDefault("unknown")
            } else {
                "ffmpeg-sw-${vInit.codec.name.lowercase(java.util.Locale.ROOT)}"
            }
            videoIsSdr = vInit.isSdr()
            codecSurface = videoTarget
            surfaceUnavailableSince = null
            val epoch = codecEpoch
            if (vCodec != null && android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
                vCodec.setOnFrameRenderedListener({ codec, ptsUs, nanoTime ->
                    queue.execute frame@{
                        if (codecEpoch != epoch || videoCodec !== codec || retirementStarted ||
                            muted.get() || outputSurface?.isValid != true || activeHost?.isCancelled != false
                        ) return@frame
                        if (handoffCodec === codec) {
                            clearHandoffCoverOnQueue()
                            android.util.Log.i("TVEngine", "video handoff first frame rendered")
                        }
                        recordPresentedSample(ptsUs, nanoTime)
                        videoFrames++
                        isReadyForDisplay = true
                        val now = System.nanoTime()
                        if (startupReceipt != null && clock.currentRate() > 0f &&
                            (lastFrameReport == 0L || now - lastFrameReport >= 500_000_000L)
                        ) {
                            lastFrameReport = now
                            emitStatsOnQueue("playing", null)
                        }
                    }
                }, frameHandler)
            }
        } else {
            nalLengthBytes = 0
            videoEos = true
            deferredVideo = false
            scheduledVideoNs = 0L
            awaitingPresentation.clear()
            videoCodec = null
            ffmpegVideo = null
            videoIsSdr = true
        }
        if (!keepAudio) audioEos = aInit == null

        if (audioFuture != null) {
            val pair = try {
                audioFuture.get()
            } catch (exec: java.util.concurrent.ExecutionException) {
                throw exec.cause ?: exec
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                throw CoreException.Revoked()
            }
            audioCodec = pair.first
            ffmpegAudio = pair.second
            rawPcmInit = null
            softwareAudioChannels = 0
        } else if (isRawPcm && !keepAudio) {
            audioCodec = null
            ffmpegAudio = null
            rawPcmInit = aInit
            softwareAudioChannels = 0
        }
        checkActive()
        videoConfigDigest = vInit?.configurationDigest ?: byteArrayOf()
        videoInitDigest = vInit?.digest ?: byteArrayOf()
        audioConfigDigest = aInit?.configurationDigest ?: byteArrayOf()
        audioInitDigest = aInit?.digest ?: byteArrayOf()
        // A video-only handoff must preserve the audio decoder and its cursor.
        if (aInit != null && (!keepAudio || previewFormat == null)) {
            previewFormat = aInit
            previewQueue.execute { if (decoderFormat !== previewFormat) discardPreviewOnQueue() }
        }
    }

    // Use the decoder output, including device downmixes and sample rate changes.
    private fun configurePcmOnQueue(format: MediaFormat) {
        val sampleRate = format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
        val channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
        val encoding = if (format.containsKey(MediaFormat.KEY_PCM_ENCODING))
            format.getInteger(MediaFormat.KEY_PCM_ENCODING) else AudioFormat.ENCODING_PCM_16BIT
        when (encoding) {
            AudioFormat.ENCODING_PCM_16BIT, AudioFormat.ENCODING_PCM_FLOAT -> Unit
            else -> throw CoreException.Unsupported()
        }
        val reported = if (format.containsKey(MediaFormat.KEY_CHANNEL_MASK))
            format.getInteger(MediaFormat.KEY_CHANNEL_MASK) else 0
        if (channels !in 1..8 || sampleRate <= 0) throw CoreException.Unsupported()
        val channelMask = if (reported > 1 && reported and 3 == 0 && Integer.bitCount(reported) == channels) {
            reported
        } else when (channels) {
            1 -> AudioFormat.CHANNEL_OUT_MONO
            2 -> AudioFormat.CHANNEL_OUT_STEREO
            3 -> AudioFormat.CHANNEL_OUT_STEREO or AudioFormat.CHANNEL_OUT_FRONT_CENTER
            4 -> AudioFormat.CHANNEL_OUT_QUAD
            5 -> AudioFormat.CHANNEL_OUT_QUAD or AudioFormat.CHANNEL_OUT_FRONT_CENTER
            6 -> AudioFormat.CHANNEL_OUT_5POINT1
            7 -> AudioFormat.CHANNEL_OUT_5POINT1 or AudioFormat.CHANNEL_OUT_BACK_CENTER
            8 -> AudioFormat.CHANNEL_OUT_7POINT1_SURROUND
            else -> throw CoreException.Unsupported()
        }
        val wantForceStereo = forceStereoOutput || audioChannelMode != 0
        if (audioSampleRate == sampleRate && pcmOutput?.inputMask == channelMask &&
            pcmOutput?.inputEncoding == encoding &&
            (!wantForceStereo || pcmOutput?.outputMask == AudioFormat.CHANNEL_OUT_STEREO)) return
        val output = TVEPcmOutput.open(sampleRate, channelMask, encoding, forceStereo = wantForceStereo)
        val track = output.track
        audioTrack?.let { old ->
            runCatching { old.pause() }
            runCatching { old.flush() }
            runCatching { old.release() }
        }
        clock.detachAudio()
        audioSampleRate = sampleRate
        pcmOutput = output
        audioProgress = TVEAudioProgress(sampleRate)
        audioTrack = track
        if (muted.get()) track.setVolume(0f)
        if (!muted.get() && clock.currentRate() > 0f) track.play()
    }

    private fun switchToStereoOnQueue(reason: String) {
        val old = pcmOutput ?: return
        if (old.outputMask == AudioFormat.CHANNEL_OUT_STEREO) return
        tvePlaybackLog("audio-stereo-fallback gen=$generation reason=$reason inMask=${old.inputMask} sr=$audioSampleRate")
        val output = TVEPcmOutput.open(audioSampleRate, old.inputMask, old.inputEncoding, forceStereo = true)
        clock.detachAudio()
        audioTrack = output.track
        pcmOutput = output
        pendingPcm?.sample?.slot?.releaseTransferred()
        pendingPcm = null
        audioProgress = TVEAudioProgress(audioSampleRate)
        runCatching { old.track.pause() }
        runCatching { old.track.flush() }
        old.track.release()
        if (muted.get()) output.track.setVolume(0f)
        if (!muted.get() && !retirementStarted && clock.currentRate() > 0f) output.track.play()
    }

    private fun restartAudioOnQueue(reason: String) {
        val now = System.nanoTime()
        val diag = audioProgress?.diagnosticSummary() ?: "no-progress"
        val exhausted = lastAudioRestartNs?.let { now - it < 10_000_000_000L } == true
        tvePlaybackLog("audio-restart gen=$generation reason=$reason exhausted=$exhausted $diag")
        if (exhausted) {
            throw TVERustMediaFailure.Platform("audio-recovery-exhausted")
        }
        val old = pcmOutput ?: throw CoreException.HostFailure()
        lastAudioRestartNs = now
        val output = old.reopen(audioSampleRate)
        clock.detachAudio()
        audioTrack = output.track
        pcmOutput = output
        audioProgress = TVEAudioProgress(audioSampleRate)
        runCatching { old.track.pause() }
        runCatching { old.track.flush() }
        old.track.release()
        // The old sink's queued bytes cannot be recovered. Keep the unwritten
        // suffix and its original slot, with the anchor adjusted for short writes.
        if (!muted.get() && !retirementStarted && clock.currentRate() > 0f) output.track.play()
        emitStatsOnQueue("audio-recovering", null)
    }

    private fun startDrainLoopOnQueue() {
        drainTask?.cancel(false)
        drainTask = queue.scheduleWithFixedDelay({
            if (!retirementStarted) {
                try {
                    drainCodecsOnQueue()
                } catch (error: Throwable) {
                    drainTask?.cancel(false)
                    activeHost?.fail(error)
                }
            }
        }, DRAIN_INTERVAL_MS, DRAIN_INTERVAL_MS, TimeUnit.MILLISECONDS)
    }

    // Some devices report a head delayed by downstream buffering. Never
    // promise optional work more time than the media write horizon allows.
    private fun bufferedUntilNs(): Long {
        val now = System.nanoTime()
        val head = audioProgress?.bufferedUntilNs(now) ?: return 0L
        if (head == 0L) return 0L
        val ahead = audioHeadroomUs() ?: return 0L
        return now + minOf(head - now, ahead.coerceAtMost(1_000_000L) * 1_000L)
    }

    private val outputBufferInfo = MediaCodec.BufferInfo()

    private fun drainCodecsOnQueue() {
        val host = activeHost ?: return
        if (retirementStarted || host.isCancelled) return
        val info = outputBufferInfo
        var drainedAny = false

        val surface = codecSurface
        if (hasVideoDecoder && !hasCodecSurface()) {
            // Stop feeding while the holder is recreating the surface. Keep
            // native ownership and let the stop/tune path preempt this wait.
            val now = System.nanoTime()
            val since = surfaceUnavailableSince ?: now.also {
                tvePlaybackLog("surface unavailable gen=$generation codecId=${codecSurface?.let { s -> System.identityHashCode(s) }} outputId=${outputSurface?.let { s -> System.identityHashCode(s) }} valid=${outputSurface?.isValid} monoMS=${now / 1_000_000L}")
            }
            surfaceUnavailableSince = since
            if (now - since >= 3_000_000_000L) throw TVERustMediaFailure.Platform("surface-lost")
            return
        }
        surfaceUnavailableSince = null
        // Give AudioTrack its refill before working through a burst of video.
        feedOnQueue(MediaKind.AUDIO)
        // Preserve the startup reserve while the recognition worker warms up.
        // Reducing it to steady-state headroom immediately starves cold AudioTracks.
        val audioLimitUs = when {
            host.reserveStartupAudio && startupFillSinceNs != null &&
                (audioProgress?.submittedDurationUs() ?: Long.MAX_VALUE) < 5_000_000L -> CAPTION_START_AUDIO_US
            audioHandoffCushion -> HANDOFF_AUDIO_HEADROOM_US
            else -> AUDIO_MAX_HEADROOM_US
        }
        var writeBlocked = false
        if (audioCodec != null || ffmpegAudio != null || rawPcmInit != null) {
            while (!retirementStarted && !muted.get()) {
                if (!audioEos && clock.currentRate() > 0f && startupReceipt != null &&
                    (audioHeadroomUs() ?: 0L) >= audioLimitUs
                ) break
                val pcm = pendingPcm
                if (pcm != null) {
                    val track = audioTrack ?: throw CoreException.HostFailure()
                    val frameBytes = pcmOutput?.outputFrameBytes ?: throw CoreException.HostFailure()
                    val offsetFrames = pcm.data.position() / frameBytes
                    val left = pcm.data.remaining()
                    val written = track.write(pcm.data, left, AudioTrack.WRITE_NON_BLOCKING)
                    if (written == AudioTrack.ERROR_DEAD_OBJECT) {
                        restartAudioOnQueue("dead-object")
                        break
                    }
                    if (written < 0 && pcmOutput?.outputMask != AudioFormat.CHANNEL_OUT_STEREO) {
                        forceStereoOutput = true
                        switchToStereoOnQueue("write-error-$written")
                        break
                    }
                    if (written !in 0..left || written % frameBytes != 0) throw TVERustMediaFailure.Platform("audio-write-$written")
                    if (written == 0) {
                        writeBlocked = true
                        if (startupReceipt == null && !loggedStartupAudioBlock) {
                            loggedStartupAudioBlock = true
                            val bufFrames = if (android.os.Build.VERSION.SDK_INT >= 23) track.bufferSizeInFrames else -1
                            tvePlaybackLog("startup-audio-blocked gen=$generation aSamples=$audioSamples rendered=$videoFrames aPtsUs=${pcm.sample.ptsUs} vEndUs=$lastVideoEndUs trackBufFrames=$bufFrames")
                        }
                        break
                    }
                    val pts = pcm.sample.ptsUs + offsetFrames * 1_000_000L / audioSampleRate
                    val frames = written / frameBytes
                    audioProgress?.wrote(frames, pts)
                    clock.audioWrittenThrough(pts + frames * 1_000_000L / audioSampleRate)
                    if (pcm.data.hasRemaining()) break
                    pendingPcm = null
                    if (pcm.last) clock.detachAudio()
                    try {
                        recordOutputOnQueue(MediaOutputFactKind.AUDIO_BACKEND_ACCEPTED, pcm.sample)
                    } finally {
                        pcm.sample.slot.releaseTransferred()
                    }
                    drainedAny = true
                }
                val codec = audioCodec ?: break
                val index = codec.dequeueOutputBuffer(info, 0L)
                if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    configurePcmOnQueue(codec.outputFormat)
                    continue
                }
                if (index < 0) break
                try {
                    if (info.size == 0 && info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) {
                        clock.detachAudio()
                        break
                    }
                    if (info.size == 0 || info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) continue
                    if (audioTrack == null) configurePcmOnQueue(codec.getOutputFormat(index))
                    val buffer = codec.getOutputBuffer(index) ?: throw CoreException.HostFailure()
                    if (info.offset < 0 || info.size < 0 || info.offset > buffer.capacity() - info.size)
                        throw TVERustMediaFailure.Platform("invalid-pcm-range")
                    buffer.limit(info.offset + info.size)
                    buffer.position(info.offset)
                    val output = pcmOutput ?: throw CoreException.HostFailure()
                    val bytes = output.copy(buffer, audioChannelMode)
                    val sample = popMatchingInFlight(inFlightAudio, info.presentationTimeUs)
                        ?: throw TVERustMediaFailure.Platform("unmatched-audio-pts")
                    if (!bytes.hasRemaining()) {
                        sample.slot.releaseTransferred()
                        continue
                    }
                    audioPcmTap?.let { tap ->
                        val size = bytes.remaining()
                        val frames = size / output.outputFrameBytes
                        if (size > 2_097_152 || frames !in 1..(audioSampleRate / 4) ||
                            frames * output.outputFrameBytes != size) return@let
                        val copy = ByteArray(size)
                        bytes.duplicate().get(copy)
                        val frame = TVEAudioPcmFrame(
                            sessionId = generation,
                            sourceRevision = installedSourceRevision.toLong(),
                            renderPtsUs = sample.ptsUs,
                            durationUs = frames * 1_000_000L / audioSampleRate,
                            sampleRate = audioSampleRate,
                            channels = output.track.channelCount,
                            encoding = output.outputEncoding,
                            channelMask = output.outputMask,
                            frameCount = frames,
                            pcm = copy,
                            bufferedUntilNs = bufferedUntilNs(),
                        )
                        try {
                            tap(frame)
                        } catch (_: RuntimeException) {
                            // A failed optional consumer must not interrupt playback.
                            if (audioPcmTap === tap) audioPcmTap = null
                        }
                    }
                    pendingPcm = Pcm(sample, bytes, info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0)
                } finally {
                    codec.releaseOutputBuffer(index, false)
                }
            }
        }
        audioWriteBlocked = writeBlocked
        if (!muted.get() && !retirementStarted) {
            val snapped = audioTrack?.let { audioProgress?.observe(it, clock, writeBlocked) } == true
            if (snapped) {
                scheduledVideoNs = 0L
                tvePlaybackLog("audio-pts-snap gen=$generation deltaMs=${(audioProgress?.lastDriftUs ?: 0L) / 1000L} clockUs=${clock.currentTimeUs()}")
            }
            if (audioProgress?.needsRestart == true) {
                restartAudioOnQueue(audioProgress?.lastRestartReason ?: "progress-stall")
            } else if (audioProgress?.discontinuous == true) {
                tvePlaybackLog("audio-discontinuity gen=$generation ${audioProgress?.diagnosticSummary() ?: "no-progress"}")
                // A moving head on the wrong timeline cannot be repaired by
                // rebuilding the same AudioTrack with the same pending PTS.
                throw TVERustMediaFailure.Platform("audio-clock-discontinuity")
            }
        }
        feedOnQueue(MediaKind.VIDEO)
        videoCodec?.let { codec ->
            if (clock.currentRate() > 0f && !muted.get() && surface === outputSurface && surface?.isValid == true) {
                while (heldStartupVideo.isNotEmpty()) {
                    val held = heldStartupVideo.removeFirst()
                    presentVideoOnQueue(codec, held.index, held.presentation)
                }
                deferredVideoFrame?.let { deferred ->
                    val delta = deferred.presentation.ptsUs - clock.currentTimeUs()
                    if (delta <= MAX_RELEASE_LEAD_US || !hasAudioDecoder || audioEos) {
                        deferredVideoFrame = null
                        presentVideoOnQueue(codec, deferred.index, deferred.presentation)
                    }
                }
            }
            var budget = VIDEO_BURST
            while (budget-- > 0 && deferredVideoFrame == null && surface === outputSurface && surface?.isValid == true) {
                if (!videoEos && clock.currentRate() > 0f && startupReceipt != null &&
                    scheduledVideoNs - System.nanoTime() > MAX_VIDEO_LEAD_NS
                ) break
                val staging = host.reserveStartupAudio && startupReceipt == null
                if (startupAudioFilling) break
                val startupNeedsAdvance = !staging && startupReceipt == null &&
                    (droppedFrames > 0L || audioSamples >= 2L || audioWriteBlocked)
                if (!videoEos && !staging && startupReceipt == null &&
                    submittedFrames >= if (startupNeedsAdvance) 120L else 2L
                ) break
                if (staging && heldStartupVideo.size >= 2) break
                val index = try {
                    codec.dequeueOutputBuffer(info, 0L)
                } catch (ce: MediaCodec.CodecException) {
                    if (activeVideoHardware && activeVideoMime.isNotEmpty()) {
                        TVEDecoderSelector.markHardwareUnstable(activeVideoMime)
                        tvePlaybackLog("hw-decoder-unstable step=drain mime=$activeVideoMime -> fallback-software")
                    }
                    throw ce
                }
                if (index < 0) break
                drainedAny = true
                if (info.size == 0 && (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                    codec.releaseOutputBuffer(index, false)
                    break
                }
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                    codec.releaseOutputBuffer(index, false)
                    continue
                }
                val sample = videoPts.take(inFlightVideo, info.presentationTimeUs, info.size > 0)
                if (sample == null) {
                    codec.releaseOutputBuffer(index, false)
                    if (info.size > 0) {
                        droppedFrames++
                        logVideoPts(host, info, videoPts.nearestUs, if (videoPts.duplicate) "duplicate" else "unmatched")
                        if (videoPts.consecutiveMisses >= TVEVideoPtsMatcher.MISS_LIMIT) throw TVERustMediaFailure.VideoPts()
                    }
                    continue
                }
                try {
                    if (sample.ptsUs != info.presentationTimeUs) logVideoPts(host, info, sample.ptsUs, "adjusted")
                    recordOutputOnQueue(MediaOutputFactKind.VIDEO_DECODED, sample)
                    if (retirementStarted || muted.get() || outputSurface?.isValid != true) {
                        codec.releaseOutputBuffer(index, false)
                        if (retirementStarted || muted.get()) retiredFrames++ else {
                            droppedFrames++
                            throw TVERustMediaFailure.Platform("surface-lost")
                        }
                        break
                    }
                    val presentation = Presentation(sample.packet.binding.unit.playlistRevision,
                        sample.packet.token, sample.ptsUs, info.presentationTimeUs)
                    if (staging) {
                        heldStartupVideo.addLast(HeldStartupFrame(index, presentation))
                        val frameEndUs = presentation.ptsUs + 33_333L
                        if (lastVideoEndUs == Long.MIN_VALUE || frameEndUs > lastVideoEndUs) {
                            lastVideoEndUs = frameEndUs
                        }
                    } else if (startupReceipt == null && submittedFrames >= 2L) {
                        // Advance silently past a dropped initial IDR or pre-audio lead so OwnedCore
                        // can reach the next valid keyframe / A-V overlap instead of deadlocking.
                        codec.releaseOutputBuffer(index, false)
                        submittedFrames++
                        val frameEndUs = presentation.ptsUs + 33_333L
                        if (lastVideoEndUs == Long.MIN_VALUE || frameEndUs > lastVideoEndUs) {
                            lastVideoEndUs = frameEndUs
                        }
                    } else if (hasAudioDecoder && !audioEos && clock.currentRate() > 0f &&
                        presentation.ptsUs - clock.currentTimeUs() > MAX_RELEASE_LEAD_US
                    ) {
                        // Hold a post-discontinuity frame until the audio head crosses
                        // the same PTS jump and re-anchors the clock, avoiding a 500ms stall.
                        deferredVideoFrame = HeldStartupFrame(index, presentation)
                    } else {
                        presentVideoOnQueue(codec, index, presentation)
                    }
                    recordOutputOnQueue(MediaOutputFactKind.VIDEO_BACKEND_ACCEPTED, sample)
                    videoPts.retireStale(inFlightVideo, sample.ptsUs) { stale ->
                        try {
                            val status = TVERustMediaBuffer.api.tve_rust_discard_decoded_video(
                                1, host.scopeHandle.toLong(), stale.packet.token.toLong())
                            if (status != 0) throw TVERustMediaFailure.Status(status)
                            logVideoPts(host, info, stale.ptsUs, "retired")
                        } finally {
                            stale.slot.releaseTransferred()
                        }
                    }
                    if (staging && startupReceipt != null) break
                } finally {
                    sample.slot.releaseTransferred()
                }
            }
        }

        // A drain may return several slots. Notify once, including when the
        // presentation deadline passes without a new decoder output.
        if (startupReceipt == null && (audioWriteBlocked || heldStartupVideo.isNotEmpty() || submittedFrames > 0L)) {
            val scope = host.currentScope()
            val current = binding
            if (scope != null && current != null) {
                tryStartupOnQueue(scope, current, host)
            }
        }
        if (deferredVideo && !favorAudio()) {
            deferredVideo = false
            drainedAny = true
        }
        if (drainedAny) host.wake()
    }

    private fun presentVideoOnQueue(codec: MediaCodec, index: Int, presentation: Presentation) {
        val delta = if (clock.currentRate() > 0f) presentation.ptsUs - clock.currentTimeUs() else 0L
        if (delta < LATE_THRESHOLD_US) lateFrames++
        val releaseAt = System.nanoTime() + delta.coerceIn(0L, MAX_RELEASE_LEAD_US) * 1_000L
        if (observedRevision != installedSourceRevision) {
            if (awaitingPresentation.size >= 128) awaitingPresentation.removeFirst()
            awaitingPresentation.addLast(presentation)
        }
        codec.releaseOutputBuffer(index, releaseAt)
        if (android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.M) {
            if (handoffCodec === codec) {
                clearHandoffCoverOnQueue()
                android.util.Log.i("TVEngine", "video handoff first frame rendered")
            }
            recordPresentedSample(presentation.codecPtsUs, releaseAt)
            videoFrames++
            isReadyForDisplay = true
            val now = System.nanoTime()
            if (startupReceipt != null && clock.currentRate() > 0f &&
                (lastFrameReport == 0L || now - lastFrameReport >= 100_000_000L)
            ) {
                lastFrameReport = now
                emitStatsOnQueue("playing", null)
            }
        }
        scheduledVideoNs = maxOf(scheduledVideoNs, releaseAt)
        submittedFrames++
        val frameEndUs = presentation.ptsUs + 33_333L
        if (lastVideoEndUs == Long.MIN_VALUE || frameEndUs > lastVideoEndUs) {
            lastVideoEndUs = frameEndUs
        }
        if (underrunStalled) {
            if (underrunFirstVideoPtsUs == Long.MIN_VALUE) {
                underrunFirstVideoPtsUs = presentation.ptsUs
            }
            resumeFromUnderrunIfReady(videoReady = canAccept(MediaKind.VIDEO), hasPendingVideo = false)
        }
    }

    private fun recordPresentedSample(ptsUs: Long, nanoTime: Long) {
        val host = activeHost ?: return
        val revision = installedSourceRevision
        if (observedRevision == revision) return
        val matches = awaitingPresentation.filter { it.codecPtsUs == ptsUs }
        awaitingPresentation.removeAll { it.codecPtsUs == ptsUs }
        val sample = matches.singleOrNull()?.takeIf { it.revision == revision } ?: return
        observedRevision = revision
        val source = LongArray(9)
        val status = if (sourceDiagnosticsAvailable) {
            try {
                TVERustMediaBuffer.api.tve_rust_frame_source(
                    1, host.scopeHandle.toLong(), sample.token.toLong(), source, 9
                )
            } catch (_: UnsatisfiedLinkError) {
                sourceDiagnosticsAvailable = false
                -1
            }
        } else -1
        val details = if (status == 0) source.joinToString(",") else "unavailable"
        android.util.Log.i("TVEngine", "present session=$generation revision=$revision token=${sample.token} ptsUs=$ptsUs nativeNs=$nanoTime source=$details")
    }

    private fun logVideoPts(host: TVERustMediaHost, info: MediaCodec.BufferInfo, inputUs: Long?, action: String) {
        if (!videoPts.shouldReport()) return
        val delta = inputUs?.let { info.presentationTimeUs - it }
        tvePlaybackLog("video-pts gen=$generation attempt=${host.diagnosticAttempt} codec=$videoDecoderName action=$action" +
            " inUs=$inputUs outUs=${info.presentationTimeUs} deltaUs=$delta flags=${info.flags} bytes=${info.size}" +
            " streak=${videoPts.consecutiveMisses} pending=${inFlightVideo.size} rendered=$videoFrames" +
            " queueUs=${inFlightVideo.joinToString(",") { it.ptsUs.toString() }}")
    }

    private fun popMatchingInFlight(queue: ArrayDeque<InFlightSample>, ptsUs: Long): InFlightSample? {
        val head = queue.peekFirst() ?: return null
        if (kotlin.math.abs(head.ptsUs - ptsUs) <= 1_000L) return queue.removeFirst()

        val iter = queue.iterator()
        iter.next() // The head was already checked on the renderer queue.
        while (iter.hasNext()) {
            val item = iter.next()
            if (kotlin.math.abs(item.ptsUs - ptsUs) <= 1_000L) {
                iter.remove()
                return item
            }
        }
        return null
    }

    private fun recordOutputOnQueue(kind: MediaOutputFactKind, sample: InFlightSample) {
        val host = activeHost ?: return
        val scope = host.currentScope() ?: return
        if (retirementStarted || host.isCancelled) return
        try {
            factSequence += 1uL
            scope.recordMediaOutput(
                fact = MediaOutputFact(
                    binding = sample.timing.binding,
                    sequence = factSequence,
                    token = sample.packet.token,
                    kind = kind,
                    actualPts = sample.timing.pts,
                    actualDuration = sample.timing.duration,
                ),
                nowNs = clockNowNs(),
            )
            if (kind == MediaOutputFactKind.AUDIO_BACKEND_ACCEPTED) audioSamples += 1L

            tryStartupOnQueue(scope, sample.timing.binding, host)
        } catch (error: Throwable) {
            host.fail(error)
        }
    }

    private fun tryStartupOnQueue(scope: ContractScope, binding: MediaRendererBinding, host: TVERustMediaHost) {
        if (startupReceipt != null || retirementStarted || host.isCancelled || muted.get()) return
        // Caption preroll already holds video. Absorb cold decoder and ASR work
        // with real PCM, without moving the timeline or waiting on a full track.
        if (host.reserveStartupAudio && audioSamples > 0 && !audioEos && !audioWriteBlocked &&
            (audioProgress?.submittedDurationUs() ?: Long.MAX_VALUE) < CAPTION_START_AUDIO_US
        ) {
            val now = System.nanoTime()
            val since = startupFillSinceNs ?: now.also { startupFillSinceNs = it }
            if (now - since < CAPTION_FILL_LIMIT_NS && !finalInputDrained()) return
        }
        val command = scope.prepareMediaStartup(binding, clockNowNs()) ?: return
        if (!host.canStartPlayback) return
        // Pre-fill AudioTrack past typical TV AudioFlinger mixer latency (~100ms)
        // before calling play() so cold startup does not immediately underrun.
        if (!host.reserveStartupAudio && expectsAudio && audioSamples > 0 && !audioEos && !audioWriteBlocked &&
            (audioProgress?.submittedDurationUs() ?: Long.MAX_VALUE) < STARTUP_AUDIO_US
        ) {
            val now = System.nanoTime()
            val since = startupFillSinceNs ?: now.also { startupFillSinceNs = it }
            if (now - since < STARTUP_AUDIO_FILL_LIMIT_NS && !finalInputDrained()) {
                startupAudioFilling = true
                return
            }
        }
        startupAudioFilling = false
        val targetUs = rationalToMicros(command.renderTarget)
        scope.claimMediaStartup(command, clockNowNs())
        actuationSequence += 1uL
        clock.setRate(1f, targetUs)
        runCatching { audioTrack?.play() }
        val receipt = MediaStartupReceipt(
            binding = command.binding, commandId = command.commandId, actuationSequence = actuationSequence,
            requestedRateIsOne = true, returnedRateIsOne = clock.currentRate() == 1f,
            actualTarget = command.renderTarget,
            nativeMonotonicMicroseconds = (System.nanoTime() / 1_000L).toULong(),
        )
        startupReceipt = receipt
        startupFillSinceNs?.let { since ->
            tvePlaybackLog("startup-pcm us=${audioProgress?.submittedDurationUs()} waitMs=${(System.nanoTime() - since) / 1_000_000L}")
        }
        host.recordStartup(receipt)
        if (scope.ackMediaStartup(receipt) == MediaStartupAck.APPLIED) emitStatsOnQueue("playing", null)
    }

    private fun platformFactOnQueue(): MediaPlatformFact? {
        val currentBinding = binding ?: return null
        if (retirementStarted || startupReceipt == null) return null
        factSequence += 1uL
        val counts = slots.counts()
        val videoPending = (inFlightVideo.peekFirst() ?: pending[MediaKind.VIDEO]?.peekFirst()?.sample)?.let {
            MediaPendingSample(it.packet.token, it.timing.pts, it.timing.duration)
        }
        val audioPending = (pendingPcm?.sample ?: inFlightAudio.peekFirst() ?: pending[MediaKind.AUDIO]?.peekFirst()?.sample)?.let {
            MediaPendingSample(it.packet.token, it.timing.pts, it.timing.duration)
        }
        val videoReady = canAccept(MediaKind.VIDEO)
        if (translationHeld) {
            // Keep Rust core feeding and demuxing ahead while render clock is held for translation.
        } else if (underrunStalled) {
            resumeFromUnderrunIfReady(videoReady = videoReady, hasPendingVideo = videoPending != null)
        } else if (clock.currentRate() == 1f && lastVideoEndUs != Long.MIN_VALUE &&
            videoPending == null && inFlightVideo.isEmpty() && deferredVideoFrame == null && videoReady
        ) {
            val nowUs = clock.currentTimeUs()
            val leadUs = lastVideoEndUs - nowUs
            if (leadUs <= 20_000L && leadUs > -30_000_000L && !finalInputDrained()) {
                audioProgress?.resetFilter()
                scheduledVideoNs = 0L
                clock.setRate(0f, nowUs)
                runCatching { audioTrack?.pause() }
                underrunStalled = true
                underrunStalledFrames = submittedFrames
                underrunFirstVideoPtsUs = Long.MIN_VALUE
                tvePlaybackLog("stall underrun-pause clockUs=$nowUs lastEndUs=$lastVideoEndUs")
            }
        }
        return MediaPlatformFact(
            binding = currentBinding,
            sequence = factSequence,
            clock = clock.currentRational(),
            rateIsZero = clock.currentRate() == 0f && !underrunStalled && !translationHeld,
            rateIsOne = clock.currentRate() == 1f || underrunStalled || translationHeld,
            videoPending = videoPending,
            audioPending = audioPending,
            decodeInFlight = inFlightVideo.size.toUInt(),
            videoReady = videoReady,
            audioReady = canAccept(MediaKind.AUDIO),
            videoFailed = expectsVideo && !hasVideoDecoder,
            audioFailed = expectsAudio && !hasAudioDecoder,
            configuring = false,
            freeVideoSlots = maxOf(0, VIDEO_QUEUE_CAPACITY - counts.first).toUInt(),
            freeAudioSlots = maxOf(0, AUDIO_QUEUE_CAPACITY - counts.second).toUInt(),
            nativeMonotonicNs = System.nanoTime().toULong(),
        )
    }

    private fun finalInputDrained(): Boolean {
        val host = activeHost ?: return false
        return !host.isCancelled &&
            TVERustMediaBuffer.api.tve_rust_final_drain(1, host.scopeHandle.toLong(), finalMask) == 0 &&
            (finalMask.value and 3L) == 3L
    }

    private fun resumeFromUnderrunIfReady(videoReady: Boolean, hasPendingVideo: Boolean) {
        if (!underrunStalled) return
        val clockNowUs = clock.currentTimeUs()
        val leadUs = if (lastVideoEndUs != Long.MIN_VALUE) lastVideoEndUs - clockNowUs else Long.MIN_VALUE
        val reason = when {
            finalInputDrained() -> "final-drain"
            leadUs >= 600_000L -> "lead"
            !videoReady -> "renderer-full"
            else -> null
        } ?: return
        var resumeUs = clockNowUs
        if (underrunFirstVideoPtsUs != Long.MIN_VALUE) {
            val gapUs = underrunFirstVideoPtsUs - clockNowUs
            if (gapUs in 350_001L..29_999_999L) {
                resumeUs = underrunFirstVideoPtsUs
            }
        }
        underrunStalled = false
        underrunFirstVideoPtsUs = Long.MIN_VALUE
        scheduledVideoNs = 0L
        audioProgress?.resetFilter()
        clock.setRate(1f, resumeUs)
        if (!muted.get()) runCatching { audioTrack?.play() }
        tvePlaybackLog("stall underrun-resume reason=$reason clockUs=$resumeUs leadMs=${if (leadUs == Long.MIN_VALUE) -1 else leadUs / 1000} vReady=$videoReady")
        activeHost?.wake()
    }

    private fun releaseCodecsOnQueue(): TVERendererBackendErrorSummary? {
        clearHandoffCoverOnQueue()
        previewFormat = null
        previewQueue.execute { discardPreviewOnQueue() }
        heldStartupVideo.clear()
        deferredVideoFrame = null
        audioHandoffCushion = false
        codecEpoch++
        preparing.clear()
        if (MediaKind.VIDEO in pending) retiredFrames++
        for (inputs in pending.values) inputs.forEach { it.sample.slot.releaseTransferred() }
        pending.clear()
        pendingPcm?.sample?.slot?.releaseTransferred()
        pendingPcm = null
        retiredFrames += inFlightVideo.size.toLong()
        inFlightVideo.forEach { it.slot.releaseTransferred() }
        inFlightAudio.forEach { it.slot.releaseTransferred() }
        inFlightVideo.clear()
        inFlightAudio.clear()
        scheduledVideoNs = 0L
        isReadyForDisplay = false
        pcmOutput = null
        audioProgress = null
        lastFrameReport = 0L
        var firstError: TVERendererBackendErrorSummary? = null
        // release() is terminal even for a codec in the error state. An extra
        // stop() can fail after surface loss and falsely report a live resource.
        fun release(codec: MediaCodec, track: String): MediaCodec? {
            return try {
                codec.release()
                null
            } catch (failure: Exception) {
                firstError = firstError ?: TVERendererBackendErrorSummary("MediaCodec", -2, "$track-release: ${failure.javaClass.simpleName}")
                codec
            }
        }
        failedCandidate = failedCandidate?.let { release(it, "candidate") }
        videoCodec = videoCodec?.let { release(it, "video") }
        audioCodec = audioCodec?.let { release(it, "audio") }
        ffmpegVideo?.release()
        ffmpegVideo = null
        ffmpegAudio?.release()
        ffmpegAudio = null
        rawPcmInit = null

        audioTrack?.let { track ->
            runCatching { track.pause() }
            runCatching { track.flush() }
            runCatching { track.release() }
                .onSuccess { audioTrack = null }
                .onFailure {
                    firstError = firstError ?: TVERendererBackendErrorSummary("AudioTrack", -1, "release: ${it.javaClass.simpleName}")
                }
        }
        if (!hasVideoDecoder) codecSurface = null
        surfaceUnavailableSince = null
        return firstError
    }

    private fun emitStatsOnQueue(status: String, error: String?) {
        val host = activeHost ?: return
        val stats = TVEPlaybackStats(
            status = status,
            currentTimeSeconds = clock.currentTimeUs() / 1_000_000.0,
            rate = clock.currentRate(),
            videoFrames = videoFrames,
            submittedVideoFrames = submittedFrames,
            droppedVideoFrames = droppedFrames,
            retiredVideoFrames = retiredFrames,
            lateVideoFrames = lateFrames,
            audioSamples = audioSamples,
            audioOnly = expectsAudio && !expectsVideo,
            audioProgressing = audioProgress?.stable(System.nanoTime()) == true,
            isReadyForDisplay = isReadyForDisplay,
            errorMessage = error,
        )
        val now = System.nanoTime()
        val last = lastDiagnosticStatsNs
        if (status == "stopped" || (status == "playing" && stats.outputReady &&
                    (last == null || now - last >= 5_000_000_000L))) {
            lastDiagnosticStatsNs = now
            tvePlaybackLog("stats attempt=${host.diagnosticAttempt} gen=$generation rev=$installedSourceRevision" +
                " status=$status monoMs=${now / 1_000_000L} rate=${stats.rate}" +
                " rendered=${stats.videoFrames} submitted=${stats.submittedVideoFrames}" +
                " dropped=${stats.droppedVideoFrames} late=${stats.lateVideoFrames}" +
                " retired=${stats.retiredVideoFrames} audioSamples=${stats.audioSamples}")
        }
        onStatsUpdate?.invoke(host.key, stats)
    }

    /**
     * Converts MP4 mdcv (24B big-endian, G/B/R/WP + 32-bit 0.0001 cd/m^2 luminance) and
     * clli (4B big-endian) into CTA-861.3 Type 1 HDR Static Metadata (25B little-endian).
     */
    private fun buildCta861HdrStaticInfo(mdcv: ByteArray?, clli: ByteArray?): ByteArray? {
        if ((mdcv == null || mdcv.size != 24) && (clli == null || clli.size != 4)) return null
        val out = ByteArray(25)
        out[0] = 0x00 // Static Metadata Type 1
        fun u16be(b: ByteArray, off: Int): Int = ((b[off].toInt() and 0xff) shl 8) or (b[off + 1].toInt() and 0xff)
        fun u32be(b: ByteArray, off: Int): Long =
            ((b[off].toLong() and 0xff) shl 24) or ((b[off + 1].toLong() and 0xff) shl 16) or
                ((b[off + 2].toLong() and 0xff) shl 8) or (b[off + 3].toLong() and 0xff)
        fun put16le(off: Int, value: Int) {
            out[off] = (value and 0xff).toByte()
            out[off + 1] = ((value shr 8) and 0xff).toByte()
        }
        if (mdcv != null && mdcv.size == 24) {
            // MP4 mdcv order: G(0..3), B(4..7), R(8..11), WP(12..15), maxLum(16..19), minLum(20..23)
            // CTA-861.3 order: R(1..4), G(5..8), B(9..12), WP(13..16), maxLum cd/m^2 (17..18), minLum 0.0001 cd/m^2 (19..20)
            put16le(1, u16be(mdcv, 8)); put16le(3, u16be(mdcv, 10))   // R
            put16le(5, u16be(mdcv, 0)); put16le(7, u16be(mdcv, 2))    // G
            put16le(9, u16be(mdcv, 4)); put16le(11, u16be(mdcv, 6))   // B
            put16le(13, u16be(mdcv, 12)); put16le(15, u16be(mdcv, 14)) // WP
            val maxNits = (u32be(mdcv, 16) / 10_000L).coerceIn(0L, 65535L).toInt()
            val minUnits = u32be(mdcv, 20).coerceIn(0L, 65535L).toInt()
            put16le(17, maxNits)
            put16le(19, minUnits)
        }
        if (clli != null && clli.size == 4) {
            put16le(21, u16be(clli, 0)) // maxCLL
            put16le(23, u16be(clli, 2)) // maxFALL
        }
        return out
    }
}
