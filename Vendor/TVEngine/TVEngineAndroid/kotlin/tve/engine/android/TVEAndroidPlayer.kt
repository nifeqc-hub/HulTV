package tve.engine.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.view.PixelCopy
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import tve.engine.core.TVEPlaybackStats
import tve.engine.core.TVEPlayerController
import tve.engine.core.TVERequestHeaders

/** Synchronous render clock snapshot for subtitle alignment. */
data class TVERenderClockSnapshot(
    val sessionId: Long,
    val sourceRevision: Long,
    val renderTimeUs: Long,
    val seconds: Double,
    val rate: Float,
    val isPlaying: Boolean,
    val hostUptimeNs: Long,
    val bufferedVideoEndUs: Long? = null,
    val expectsVideo: Boolean? = null,
)

/** Owned, interleaved native-endian PCM after channel conversion, before AudioTrack presentation.
 * Encoding and output channel mask are AudioFormat constants. Frames count all channels once. */
data class TVEAudioPcmFrame(
    val sessionId: Long,
    val sourceRevision: Long,
    val renderPtsUs: Long,
    val durationUs: Long,
    val sampleRate: Int,
    val channels: Int,
    val encoding: Int,
    val channelMask: Int,
    val frameCount: Int,
    val pcm: ByteArray,
    /** Estimated drain time of previously written PCM in System.nanoTime units.
     * Zero when unknown. Scheduling hint only, never a presentation timestamp. */
    val bufferedUntilNs: Long = 0L,
)

/**
 * Public Android / Android TV playback facade mirroring Apple's TVEnginePlayer.
 */
class TVEnginePlayer(context: Context) {
    enum class State {
        IDLE,
        PREPARING,
        PLAYING,
        STOPPING,
        FAILED,
    }

    enum class Presentation { OPENING, DECODING, BUFFERING, PLAYING }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ocrCopyThread by lazy {
        HandlerThread("TVEngine.android.ocrCopy").apply { start() }
    }
    private val ocrCopyHandler by lazy { Handler(ocrCopyThread.looper) }
    private val surfaceView = SurfaceView(context)
    private val videoHandoffCover = TVEVideoHandoffCover(surfaceView)
    private var currentSurface: Surface? = null
    val sessionGeneration: Long get() = controller.generation
    private var elapsedBase = 0.0
    private var startTimeSeconds: Double? = null
    private var lastReportedFrame = 0L
    @Volatile var playbackStats = TVEPlaybackStats()
        private set

    @Volatile var state: State = State.IDLE
        private set

    val lastError: String?
        get() = (controller.state as? TVEPlayerController.State.Failed)?.message ?: playbackStats.errorMessage

    @Volatile var currentTimeSeconds: Double = 0.0
        private set

    var onStateChanged: ((State) -> Unit)? = null
    var onTimeChanged: ((Double) -> Unit)? = null
    var onPresentationChanged: ((Presentation) -> Unit)? = null
    private var presentation = Presentation.OPENING
    @Volatile var onAudioPcmFrame: ((TVEAudioPcmFrame) -> Unit)? = null
        set(value) {
            field = value
            (controller.renderer as? TVEAndroidPlaybackRenderer)?.setAudioPcmTap(value)
        }
    @Volatile var onPreviewAudioPcmFrame: ((TVEAudioPcmFrame) -> Unit)? = null
        set(value) {
            field = value
            (controller.renderer as? TVEAndroidPlaybackRenderer)?.setPreviewAudioPcmTap(value)
        }

    /** Audio channel routing: 0 = auto, 1 = stereo, 2 = left only (L->L+R), 3 = right only (R->L+R). */
    @Volatile var audioChannelMode: Int = 0
        set(value) {
            val clamped = value.coerceIn(0, 3)
            field = clamped
            (controller.renderer as? TVEAndroidPlaybackRenderer)?.setAudioChannelMode(clamped)
        }

    var speechPreviewRequested: Boolean
        get() = controller.speechPreviewRequested
        set(value) { controller.speechPreviewRequested = value }

    var captionStartupMs: Int
        get() = controller.captionStartupMs
        set(value) { controller.captionStartupMs = value.coerceIn(0, 10_000) }

    var requiresCaptionStartup: Boolean
        get() = controller.requiresCaptionStartup
        set(value) { controller.requiresCaptionStartup = value }

    fun releaseCaptionStartup(session: Long) = controller.releaseCaptionStartup(session, ready = false)
    fun captionStartupReady(session: Long) = controller.releaseCaptionStartup(session, ready = true)
    fun beginInPlaceTranslationHold(maxHoldMs: Int): Boolean = controller.beginInPlaceTranslationHold(maxHoldMs)
    fun endInPlaceTranslationPreroll() = controller.endInPlaceTranslationPreroll()
    val isInPlaceTranslationHeld: Boolean get() = controller.isInPlaceTranslationHeld

    var audioPrerollMs: Int
        get() = controller.audioPrerollMs
        set(value) { controller.audioPrerollMs = value }

    /** Contains private URLs. Query only on selection or timeline changes. */
    fun subtitleSource(): String? = controller.subtitleSource()

    /** JSON snapshot of available HLS audio tracks and the currently selected rendition URL. */
    val durationMilliseconds: Long get() = controller.durationMs()
    val canSeek: Boolean get() = controller.localAnchor() != null && durationMilliseconds > 0
    fun seekToMilliseconds(ms: Long): Boolean {
        if (!controller.reopenLocal(ms)) return false
        mainHandler.post {
            startTimeSeconds = null
            elapsedBase = 0.0
            currentTimeSeconds = 0.0
        }
        return true
    }

    fun audioTracks(): String? = controller.audioTracks()

    /** Switch the active HLS audio track by 0-based index within the active variant's audio group. */
    fun selectAudioTrack(index: Int): Boolean = controller.selectAudioTrack(index)

    fun canPreviewAudio(): Boolean =
        (controller.renderer as? TVEAndroidPlaybackRenderer)?.canPreviewAudio == true

    fun currentRenderClock(): TVERenderClockSnapshot {
        return (controller.renderer as? TVEAndroidPlaybackRenderer)?.currentRenderClock()
            ?: TVERenderClockSnapshot(
                sessionId = controller.generation,
                sourceRevision = 0L,
                renderTimeUs = 0L,
                seconds = 0.0,
                rate = 0f,
                isPlaying = false,
                hostUptimeNs = System.nanoTime(),
            )
    }

    fun audioPresentationErrorUs(): Long? =
        (controller.renderer as? TVEAndroidPlaybackRenderer)?.audioPresentationErrorUs()

    /**
     * Best-effort GPU crop copy of the active video surface for on-screen OCR.
     * Caller owns and must recycle the returned Bitmap when non-null.
     */
    fun captureVideoFrame(
        topFraction: Float,
        bottomFraction: Float,
        maxWidth: Int,
        onFrame: (Bitmap?) -> Unit,
    ) {
        val surface = currentSurface
        val vw = surfaceView.width
        val vh = surfaceView.height
        if (Build.VERSION.SDK_INT < 24 || surface == null || !surface.isValid || vw <= 0 || vh <= 0 || state != State.PLAYING) {
            onFrame(null)
            return
        }
        val top = (vh * topFraction.coerceIn(0f, 0.95f)).toInt().coerceIn(0, vh - 1)
        val bottom = (vh * bottomFraction.coerceIn(topFraction + 0.05f, 1f)).toInt().coerceIn(top + 1, vh)
        val srcRect = Rect(0, top, vw, bottom)
        val srcW = srcRect.width()
        val srcH = srcRect.height()
        if (srcW <= 0 || srcH <= 0) {
            onFrame(null)
            return
        }
        val scale = minOf(1.0f, maxWidth.coerceAtLeast(64).toFloat() / srcW.toFloat())
        val dstW = (srcW * scale).toInt().coerceAtLeast(1)
        val dstH = (srcH * scale).toInt().coerceAtLeast(1)
        val bitmap = try {
            Bitmap.createBitmap(dstW, dstH, Bitmap.Config.ARGB_8888)
        } catch (_: Throwable) {
            onFrame(null)
            return
        }
        try {
            PixelCopy.request(surface, srcRect, bitmap, { result ->
                if (result == PixelCopy.SUCCESS) {
                    onFrame(bitmap)
                } else {
                    bitmap.recycle()
                    onFrame(null)
                }
            }, ocrCopyHandler)
        } catch (_: Throwable) {
            bitmap.recycle()
            onFrame(null)
        }
    }

    val renderingView: View
        get() = surfaceView

    val completedNormally: Boolean get() = controller.completedNormally
    private val controller: TVEPlayerController

    init {
        tve.engine.core.TVELiveProtocol.useMediaCache(context.cacheDir)
        controller = TVEPlayerController(
            rendererFactory = {
                TVEAndroidPlaybackRenderer().also { r ->
                    r.videoHandoffCover = videoHandoffCover
                    currentSurface?.let { r.setSurface(it) }
                    r.setAudioPcmTap(onAudioPcmFrame)
                    r.setAudioChannelMode(audioChannelMode)
                    r.setPreviewAudioPcmTap(onPreviewAudioPcmFrame)
                }
            },
            onStateChanged = { rawState ->
                val mapped = when (rawState) {
                    TVEPlayerController.State.Idle -> State.IDLE
                    TVEPlayerController.State.Loading -> {
                        updatePresentation(Presentation.OPENING)
                        lastReportedFrame = 0L
                        startTimeSeconds = null
                        elapsedBase = currentTimeSeconds
                        State.PREPARING
                    }
                    TVEPlayerController.State.Playing -> State.PLAYING
                    TVEPlayerController.State.Stopping -> State.STOPPING
                    is TVEPlayerController.State.Failed -> State.FAILED
                }
                state = mapped
                onStateChanged?.invoke(mapped)
            },
            onStatsChanged = { stats: TVEPlaybackStats ->
                playbackStats = stats
                when (stats.status) {
                    "formats-ready" -> updatePresentation(Presentation.DECODING)
                    "buffering", "audio-recovering" -> updatePresentation(Presentation.BUFFERING)
                    "playing" -> if (stats.rate == 1f && stats.outputReady) updatePresentation(Presentation.PLAYING)
                }
                if (state == State.PLAYING && stats.status == "playing" && stats.rate == 1f &&
                    stats.outputReady && stats.progressCount > lastReportedFrame &&
                    stats.currentTimeSeconds.isFinite()
                ) {
                    lastReportedFrame = stats.progressCount
                    if (startTimeSeconds == null) controller.localAnchor()?.let { elapsedBase = it / 1000.0 }
                    val anchor = startTimeSeconds ?: stats.currentTimeSeconds
                    startTimeSeconds = anchor
                    val elapsed = elapsedBase + maxOf(0.0, stats.currentTimeSeconds - anchor)
                    if (elapsed > currentTimeSeconds) {
                        currentTimeSeconds = elapsed
                        onTimeChanged?.invoke(elapsed)
                    }
                }
            },
            onRendererReplaced = { newRenderer ->
                (newRenderer as? TVEAndroidPlaybackRenderer)?.apply {
                    setSurface(currentSurface)
                    setAudioPcmTap(onAudioPcmFrame)
                    setAudioChannelMode(audioChannelMode)
                    setPreviewAudioPcmTap(onPreviewAudioPcmFrame)
                }
            },
        )

        val appContext = context.applicationContext
        controller.historySession = { TVEPlaybackHistory.session(appContext) }
        controller.deliver = { callback -> mainHandler.post { callback() } }

        surfaceView.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) {
                tve.engine.core.tvePlaybackLog("surface created id=${System.identityHashCode(holder.surface)} valid=${holder.surface?.isValid} monoMS=${System.nanoTime() / 1_000_000L}")
                currentSurface = holder.surface
                (controller.renderer as? TVEAndroidPlaybackRenderer)?.setSurface(holder.surface)
            }

            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                tve.engine.core.tvePlaybackLog("surface changed id=${System.identityHashCode(holder.surface)} valid=${holder.surface?.isValid} fmt=$format size=${width}x${height} monoMS=${System.nanoTime() / 1_000_000L}")
                currentSurface = holder.surface
                (controller.renderer as? TVEAndroidPlaybackRenderer)?.setSurface(holder.surface)
            }

            override fun surfaceDestroyed(holder: SurfaceHolder) {
                tve.engine.core.tvePlaybackLog("surface destroyed id=${System.identityHashCode(holder.surface)} monoMS=${System.nanoTime() / 1_000_000L}")
                currentSurface = null
                (controller.renderer as? TVEAndroidPlaybackRenderer)?.setSurface(null)
            }
        })
    }

    private fun updatePresentation(next: Presentation) {
        if (next == presentation) return
        presentation = next
        onPresentationChanged?.invoke(next)
    }

    companion object {
        /** Process-wide. Enable before opening a new session. Disabling preserves the cache file. */
        fun setPlaybackTuningCacheEnabled(enabled: Boolean) {
            TVEPlaybackHistory.setEnabled(enabled)
        }

        fun clearPlaybackHistory(context: Context) {
            TVEPlaybackHistory.clear(context.applicationContext)
        }

        /** Process-wide. Force software video decoding (system SW MediaCodec + LGPL FFmpeg fallback). */
        @JvmStatic
        fun setSoftwareDecodeOnly(enabled: Boolean) {
            TVEDecoderSelector.decodeMode = if (enabled) {
                TVEDecoderSelector.DecodeMode.SOFTWARE_ONLY
            } else {
                TVEDecoderSelector.DecodeMode.AUTO
            }
        }

        fun validateSource(url: String, headers: Map<String, String> = emptyMap()) {
            val uri = TVERequestHeaders.validateUrl(url)
            TVERequestHeaders.parse(headers, origin = uri)
        }
    }

    fun play(url: String, headers: Map<String, String> = emptyMap()) = play(url, headers, 0L)

    fun play(url: String, headers: Map<String, String>, diagnosticAttempt: Long) {
        val uri = TVERequestHeaders.validateUrl(url)
        val parsed = TVERequestHeaders.parse(headers, origin = uri).copy(diagnosticAttempt = diagnosticAttempt)
        mainHandler.post {
            elapsedBase = 0.0
            currentTimeSeconds = 0.0
            surfaceView.visibility = View.VISIBLE
        }
        controller.play(uri, parsed)
    }

    fun stop() {
        mainHandler.post { surfaceView.visibility = View.INVISIBLE }
        controller.stop()
    }
}
