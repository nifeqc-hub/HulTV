package tve.engine.core

import tve.rust.v0.CoreException
import tve.rust.v0.MediaEffectCommand
import tve.rust.v0.MediaEffectReceipt
import tve.rust.v0.MediaInitialization
import tve.rust.v0.MediaKind
import tve.rust.v0.MediaOutputFactKind
import tve.rust.v0.MediaPlatformFact
import tve.rust.v0.RationalTime
import tve.rust.v0.ScopeKey
import java.net.URI
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

data class TVERendererBackendErrorSummary(
    val domain: String,
    val code: Int,
    val reason: String,
)

sealed interface TVERendererBackendCloseResult {
    data object Succeeded : TVERendererBackendCloseResult
    data object Cancelled : TVERendererBackendCloseResult
    data class Failed(val error: TVERendererBackendErrorSummary) : TVERendererBackendCloseResult
}

data class TVEPlaybackStats(
    val status: String = "idle",
    val currentTimeSeconds: Double = 0.0,
    val rate: Float = 0f,
    val videoFrames: Long = 0L,
    val audioSamples: Long = 0L,
    val isReadyForDisplay: Boolean = false,
    val errorMessage: String? = null,
    val submittedVideoFrames: Long = 0L,
    val droppedVideoFrames: Long = 0L,
    val retiredVideoFrames: Long = 0L,
    val lateVideoFrames: Long = 0L,
    val audioProgressing: Boolean = false,
    val audioOnly: Boolean = false,
) {
    val progressCount: Long get() = if (audioOnly) audioSamples else videoFrames
    val outputReady: Boolean get() = if (audioOnly) audioSamples > 0 else isReadyForDisplay
}

enum class TVESourceErrorKind {
    INVALID_URL,
    UNSUPPORTED_REQUEST_HEADERS,
}

class TVESourceException(val kind: TVESourceErrorKind, message: String) : IllegalArgumentException(message)

data class TVERequestHeaders(
    val userAgent: String? = null,
    val referer: String? = null,
    val origin: URI? = null,
    val diagnosticAttempt: Long = 0, // Local correlation only, never sent as an HTTP header.
    val startAtMs: Long = 0,
) {
    companion object {
        fun parse(fields: Map<String, String>, origin: URI? = null): TVERequestHeaders {
            var ua: String? = null
            var ref: String? = null
            for ((rawKey, value) in fields) {
                if (value.any { it.isISOControl() }) {
                    throw TVESourceException(
                        TVESourceErrorKind.UNSUPPORTED_REQUEST_HEADERS,
                        "Header value contains control characters",
                    )
                }
                when (rawKey.lowercase()) {
                    "user-agent" -> {
                        if (ua != null) {
                            throw TVESourceException(
                                TVESourceErrorKind.UNSUPPORTED_REQUEST_HEADERS,
                                "Duplicate User-Agent header",
                            )
                        }
                        ua = value
                    }
                    "referer" -> {
                        if (ref != null) {
                            throw TVESourceException(
                                TVESourceErrorKind.UNSUPPORTED_REQUEST_HEADERS,
                                "Duplicate Referer header",
                            )
                        }
                        ref = value
                    }
                    else -> throw TVESourceException(
                        TVESourceErrorKind.UNSUPPORTED_REQUEST_HEADERS,
                        "Unsupported request header",
                    )
                }
            }
            return TVERequestHeaders(userAgent = ua, referer = ref, origin = origin)
        }

        fun normalizeLiveUrl(rawUrl: String): String = TVELiveProtocol.normalizeLiveUrl(rawUrl)

        fun validateUrl(rawUrl: String): URI = TVELiveProtocol.validateUrl(rawUrl)

        /** Maps schemes accepted by native transport onto OwnedCore-compatible canonical URLs. */
        fun canonicalCoreUrl(uri: URI): String = TVELiveProtocol.canonicalCoreUrl(uri)
    }
}

class TVEDirectStreamException(val code: String, message: String = code) : java.io.IOException(message)

sealed class TVERustMediaFailure(message: String) : RuntimeException(message) {
    class VideoPts : TVERustMediaFailure(CODE) {
        companion object { const val CODE = "unmatched-video-pts" }
    }
    class ManifestStatus(val status: Int) : TVERustMediaFailure("http-$status")
    class Status(val code: Int) : TVERustMediaFailure("Rust native status=$code")
    class Platform(val reason: String) : TVERustMediaFailure("Platform failure: $reason")
}

object TVEAndroidLog {
    @JvmField
    @Volatile
    var sink: ((String) -> Unit)? = null
}

// Call with structured values only, never full exceptions or request headers.
internal fun tvePlaybackLog(message: String) {
    runCatching { android.util.Log.i("TVEngine", message) }
    runCatching { TVEAndroidLog.sink?.invoke(message) }
}

internal fun Throwable.diagnosticCode(): String = when (this) {
    is TVERustMediaFailure.VideoPts -> TVERustMediaFailure.VideoPts.CODE
    is TVERustMediaFailure.ManifestStatus -> "http-$status"
    is TVERustMediaFailure.Status -> "native-$code"
    // Preserve the failing component, never the free-form vendor diagnostic suffix.
    is TVERustMediaFailure.Platform -> when {
        reason == "surface-lost" || reason.startsWith("video-surface-") -> "surface-lost"
        reason.startsWith("decoder-") -> "decode-failed"
        reason == "hvcc-parse" || reason == "avcc-parse" || reason == "avcc-to-annexb" -> "invalid-data"
        reason.startsWith("unsupported-pcm-") -> "format-unsupported"
        reason.startsWith("audio-") || reason == "unmatched-audio-pts" -> "player-error"
        else -> "unknown"
    }
    is android.media.MediaCodec.CodecException -> "decode-failed"
    is TVESourceException -> kind.name
    is TVEDirectStreamException -> code
    is java.net.SocketTimeoutException -> "network-timeout"
    is java.net.UnknownHostException -> "network-dns"
    is java.net.ConnectException -> "network-connect"
    is java.net.NoRouteToHostException -> "network-no-route"
    is java.net.SocketException -> "network-socket"
    is javax.net.ssl.SSLHandshakeException, is javax.net.ssl.SSLPeerUnverifiedException -> "network-tls-handshake"
    is javax.net.ssl.SSLException -> "network-ssl"
    is java.io.EOFException -> "network-eof"
    is java.net.ProtocolException -> "network-protocol"
    is java.io.InterruptedIOException -> "network-interrupted-io"
    is java.io.IOException -> "network-io"
    else -> javaClass.simpleName
}

fun tveRustMediaCause(error: Throwable): CoreException {
    if (error is CoreException) return error
    if (error is TVERustMediaFailure.ManifestStatus) return CoreException.Extent()
    if (error is TVERustMediaFailure.Status) {
        return when (error.code) {
            1 -> CoreException.WrongAbi()
            2 -> CoreException.MissingCapability()
            3 -> CoreException.InvalidIdentity()
            4 -> CoreException.InvalidTime()
            5 -> CoreException.Overflow()
            6 -> CoreException.Extent()
            7 -> CoreException.Budget()
            8 -> CoreException.Expired()
            9 -> CoreException.Revoked()
            10 -> CoreException.InvalidHandle()
            11 -> CoreException.ForeignScope()
            12 -> CoreException.StaleAck()
            13 -> CoreException.AckConflict()
            14 -> CoreException.LedgerFull()
            15 -> CoreException.NotSealed()
            16 -> CoreException.InvalidState()
            18 -> CoreException.Allocation()
            19 -> CoreException.Poisoned()
            20 -> CoreException.Panic()
            21 -> CoreException.Unsupported()
            else -> CoreException.HostFailure()
        }
    }
    return CoreException.HostFailure()
}

fun rationalToMicros(time: RationalTime): Long {
    require(time.epoch == 0L && time.scale > 0u) { "Invalid RationalTime: $time" }
    val scale = time.scale.toLong()
    val whole = time.ticks / scale
    val rem = time.ticks % scale
    return whole * 1_000_000L + (rem * 1_000_000L) / scale
}

fun microsToRational(us: Long): RationalTime = RationalTime(ticks = us, scale = 1_000_000u, epoch = 0L)

data class TVEPhysicalFacts(
    val slots: Int,
    val codecIdle: Boolean,
)

/**
 * Thread-safe ingress slot reservation pool for backpressure and Stop accounting.
 */
class TVEIngressSlotPool(
    val videoCapacity: Int = 64,
    val audioCapacity: Int = 64,
) {
    private val lock = ReentrantLock()
    private var videoUsed = 0
    private var audioUsed = 0
    private var onAvailable: (() -> Unit)? = null

    fun setAvailabilityCallback(callback: (() -> Unit)?) {
        lock.withLock { onAvailable = callback }
    }

    fun reserve(kind: MediaKind): TVEPlaybackIngressReservation? = lock.withLock {
        when (kind) {
            MediaKind.VIDEO -> {
                if (videoUsed >= videoCapacity) return null
                videoUsed += 1
            }
            MediaKind.AUDIO -> {
                if (audioUsed >= audioCapacity) return null
                audioUsed += 1
            }
        }
        TVEPlaybackIngressReservation(this, kind)
    }

    internal fun release(kind: MediaKind) {
        val callback = lock.withLock {
            when (kind) {
                MediaKind.VIDEO -> videoUsed = maxOf(0, videoUsed - 1)
                MediaKind.AUDIO -> audioUsed = maxOf(0, audioUsed - 1)
            }
            onAvailable
        }
        callback?.invoke()
    }

    fun counts(): Triple<Int, Int, Int> = lock.withLock {
        Triple(videoUsed, audioUsed, videoUsed + audioUsed)
    }
}

class TVEPlaybackIngressReservation(
    private val pool: TVEIngressSlotPool,
    private val kind: MediaKind,
) {
    private enum class State { RESERVED, TRANSFERRED, RELEASED }
    private val lock = ReentrantLock()
    private var state = State.RESERVED

    fun transfer(targetKind: MediaKind): Boolean = lock.withLock {
        if (state != State.RESERVED || targetKind != kind) return false
        state = State.TRANSFERRED
        true
    }

    fun cancel() {
        val shouldRelease = lock.withLock {
            if (state != State.RESERVED) return@withLock false
            state = State.RELEASED
            true
        }
        if (shouldRelease) pool.release(kind)
    }

    fun releaseTransferred() {
        val shouldRelease = lock.withLock {
            if (state != State.TRANSFERRED) return@withLock false
            state = State.RELEASED
            true
        }
        if (shouldRelease) pool.release(kind)
    }
}

/**
 * Platform-neutral playback output backend implemented by TVEAndroidPlaybackRenderer (MediaCodec/AudioTrack)
 * on Android and by test doubles on JVM.
 */
interface TVEMediaOutputBackend {
    val hasPreviewSubscriber: Boolean get() = false
    fun requestAudioPreview(host: TVERustMediaHost) {}
    fun beginInPlaceTranslationHold(): Long? = null
    fun releaseInPlaceTranslationHold() {}
    var onStatsUpdate: ((ScopeKey, TVEPlaybackStats) -> Unit)?

    fun prepareForNewSession(host: TVERustMediaHost)
    fun configureRust(
        host: TVERustMediaHost,
        initializations: List<MediaInitialization>,
        completion: (Result<Unit>) -> Unit,
    )
    fun withRustCapacity(completion: (List<MediaKind>) -> Unit)
    // Called inside the capacity callback. A submitted job must signal
    // notifyEnqueueHandled once, after its last publication or cancellation.
    fun requestRustInput(kind: MediaKind, host: TVERustMediaHost)
    fun observeRustMedia(
        expectedRustKey: ScopeKey,
        completion: (Result<MediaPlatformFact?>) -> Unit,
    )
    fun executeRustMediaEffect(
        command: MediaEffectCommand,
        host: TVERustMediaHost,
        completion: (Result<MediaEffectReceipt?>) -> Unit,
    )
    fun muteOutput()
    fun stop(completion: (TVERendererBackendCloseResult) -> Unit)
    fun rustPhysicalFacts(): TVEPhysicalFacts
    fun diagnosticSummary(): String = ""
    fun detachRustHost()
}
