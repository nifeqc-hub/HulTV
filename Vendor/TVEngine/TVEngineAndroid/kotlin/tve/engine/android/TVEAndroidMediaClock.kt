package tve.engine.android

import tve.engine.core.microsToRational
import tve.rust.v0.RationalTime
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Monotonic media presentation clock for Android playback.
 * Supports Hold (rate=0) and Startup/Resume (rate=1) anchored on System.nanoTime().
 */
class TVEAndroidMediaClock internal constructor(private val nowNs: () -> Long) {
    constructor() : this(System::nanoTime)

    // Bound extrapolation across short output starvation. A missing track must
    // not hold video indefinitely or replace Rust's own Hold/Resume policy.
    private companion object { const val MAX_AUDIO_WAIT_US = 2_000_000L }
    private var audioEndUs: Long? = null
    private val lock = ReentrantLock()
    private var rate: Float = 0f
    private var anchorMediaUs: Long = 0L
    private var anchorMonoNs: Long = nowNs()

    fun currentRate(): Float = lock.withLock { rate }

    private var correctionUs = 0L

    private fun position(nowNs: Long): Long {
        if (rate == 0f) return anchorMediaUs
        val elapsedUs = (nowNs - anchorMonoNs) / 1_000L
        val advanced = if (rate == 1f) elapsedUs else (elapsedUs * rate.toDouble()).toLong()
        val free = anchorMediaUs + advanced + correctionUs * elapsedUs.coerceIn(0L, 100_000L) / 100_000L
        val end = audioEndUs ?: return free
        return minOf(free, maxOf(end, free - MAX_AUDIO_WAIT_US))
    }

    // Only bytes accepted by AudioTrack extend the horizon. On refill, resume
    // from the exposed position, never charge time spent waiting for PCM.
    internal fun audioWrittenThrough(endUs: Long) = lock.withLock {
        if (rate != 1f) return@withLock
        val now = nowNs()
        val current = position(now)
        if (audioEndUs?.let { current >= it } == true) {
            anchorMonoNs = now
            anchorMediaUs = current
            correctionUs = 0L
        }
        audioEndUs = maxOf(current, endUs)
    }

    // Only a live sink with a known write horizon can request scheduling priority.
    internal fun audioHeadroomUs(): Long? = lock.withLock {
        audioEndUs?.let { (it - position(nowNs())).coerceAtLeast(0L) }
    }

    internal fun detachAudio() = lock.withLock {
        val now = nowNs()
        anchorMediaUs = position(now)
        anchorMonoNs = now
        correctionUs = 0L
        audioEndUs = null
    }

    fun currentTimeUs(): Long = lock.withLock { position(nowNs()) }

    // Preserve continuity even when audio trails video. Rate commands remain authoritative.
    internal fun slew(deltaUs: Long) = lock.withLock {
        if (rate == 1f) {
            val now = nowNs()
            anchorMediaUs = position(now)
            anchorMonoNs = now
            correctionUs = deltaUs.coerceIn(-4_000L, 4_000L)
        }
    }

    // Re-anchor directly when the hardware audio head crosses a stream PTS discontinuity.
    internal fun snapTo(mediaTimeUs: Long, newAudioEndUs: Long? = null) = lock.withLock {
        if (rate == 1f) {
            val now = nowNs()
            anchorMediaUs = mediaTimeUs
            anchorMonoNs = now
            correctionUs = 0L
            audioEndUs = newAudioEndUs?.coerceAtLeast(mediaTimeUs)
        }
    }

    fun currentRational(): RationalTime = microsToRational(currentTimeUs())

    fun setRate(newRate: Float, mediaTimeUs: Long) {
        lock.withLock {
            correctionUs = 0L
            audioEndUs = null
            rate = newRate
            anchorMediaUs = mediaTimeUs
            anchorMonoNs = nowNs()
        }
    }

    fun reset() {
        setRate(0f, 0L)
    }
}
