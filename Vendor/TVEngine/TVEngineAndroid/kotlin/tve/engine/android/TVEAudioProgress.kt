package tve.engine.android

import android.media.AudioTrack
import android.os.Build
import java.util.ArrayDeque
import kotlin.math.abs

/** Track frame positions across partial writes, unsigned head wrap and PTS jumps. */
internal class TVEAudioProgress(private val rate: Int) {
    private data class Anchor(val frame: Long, val pts: Long)
    private val anchors = ArrayDeque<Anchor>()
    private var submitted = 0L
    fun submittedDurationUs(): Long = submitted * 1_000_000L / rate
    private var played = 0L
    private var previous = 0L
    private var lastObservation: Long? = null
    private var driftUs = 0L
    private var observations = 0
    private data class PresentationSample(val timeNs: Long, val errorUs: Long)
    @Volatile private var presentationSample: PresentationSample? = null

    fun presentationErrorUs(nowNs: Long): Long? = presentationSample
        ?.takeIf { nowNs - it.timeNs in 0L..1_500_000_000L }
        ?.errorUs

    private fun time(frame: Long, anchor: Anchor) =
        anchor.pts + (frame - anchor.frame) * 1_000_000L / rate

    fun wrote(frames: Int, startPtsUs: Long?) {
        if (startPtsUs != null) {
            val last = anchors.peekLast()
            if (last == null || abs(time(submitted, last) - startPtsUs) > 20_000L) {
                if (anchors.size >= 64) anchors.removeFirst()
                anchors.addLast(Anchor(submitted, startPtsUs))
            }
        }
        submitted += frames
        if (frames > 0) zeroWriteSince = null
    }

    private var stalledSince: Long? = null
    private var skewSince: Long? = null
    private var lastGood: Long? = null
    private var zeroWriteSince: Long? = null
    var lastDriftUs: Long = 0L
        private set
    var lastHeadRaw: Long = 0L
        private set
    var lastHeadStep: Long = 0L
        private set
    var lastQueuedFrames: Long = 0L
        private set
    var lastPlayState: Int = 0
        private set
    var lastRestartReason: String? = null
        private set
    var discontinuous = false
        private set
    var needsRestart = false
        private set

    fun diagnosticSummary(): String =
        "driftUs=$lastDriftUs filteredDriftUs=$driftUs head=$lastHeadRaw step=$lastHeadStep" +
            " queuedFrames=$lastQueuedFrames playState=$lastPlayState" +
            (lastRestartReason?.let { " restartReason=$it" } ?: "")

    fun stable(now: Long): Boolean = !needsRestart && skewSince == null &&
        lastGood?.let { now - it in 0L..500_000_000L } == true &&
        zeroWriteSince?.let { now - it >= 500_000_000L } != true

    // Renderer queue only. Exclude pending writes and expire the previous
    // estimate on a missing/stale head, a pause or an invalid observation.
    fun bufferedUntilNs(now: Long): Long {
        val sample = lastGood ?: return 0L
        if (sample != lastObservation || now - sample !in 0L..200_000_000L ||
            needsRestart || discontinuous) return 0L
        return sample + (submitted - played) * 1_000_000_000L / rate
    }

    // Physical PCM duration currently queued in AudioTrack, unaffected by stream PTS jumps.
    fun queuedDurationUs(now: Long): Long? {
        val sample = lastGood ?: return null
        if (sample != lastObservation || now - sample !in 0L..250_000_000L ||
            needsRestart || discontinuous) return null
        val queuedUs = (submitted - played).coerceAtLeast(0L) * 1_000_000L / rate
        val elapsedUs = (now - sample) / 1_000L
        return (queuedUs - elapsedUs).coerceAtLeast(0L)
    }

    fun resetFilter() {
        driftUs = 0L
        observations = 0
        lastObservation = null
        stalledSince = null
        zeroWriteSince = null
        skewSince = null
        lastGood = null
        presentationSample = null
        lastRestartReason = null
        needsRestart = false
        discontinuous = false
    }

    fun observe(track: AudioTrack, clock: TVEAndroidMediaClock, writeBlocked: Boolean): Boolean {
        if (clock.currentRate() != 1f) {
            resetFilter()
            return false
        }
        val now = System.nanoTime()
        if (!writeBlocked) zeroWriteSince = null
        val intervalNs = if (anchors.size > 1) 20_000_000L else 100_000_000L
        if (lastObservation?.let { now - it < intervalNs } == true) return false
        lastObservation = now
        if (writeBlocked) {
            val since = zeroWriteSince ?: now
            zeroWriteSince = since
            if (now - since >= 1_500_000_000L) {
                lastRestartReason = "write-blocked"
                needsRestart = true
            }
        }
        if (submitted == played || anchors.isEmpty()) {
            stalledSince = null
            return false
        }
        val raw = track.playbackHeadPosition.toLong() and 0xffffffffL
        val step = (raw - previous) and 0xffffffffL
        val queuedFrames = submitted - played
        lastHeadRaw = raw
        lastHeadStep = step
        lastQueuedFrames = queuedFrames
        lastPlayState = track.playState
        // A drained streaming track can wait for a full refill, including
        // after an underrun at a nonzero head. Count only queued frames.
        // A blocked write, invalid head or full buffer retains its deadline.
        val bufferFrames = if (Build.VERSION.SDK_INT >= 23) track.bufferSizeInFrames else rate / 5
        if (step == 0L && !writeBlocked && queuedFrames < bufferFrames &&
            track.playState == AudioTrack.PLAYSTATE_PLAYING) {
            stalledSince = null
            return false
        }
        // A transient stale head is harmless. A persistent reset needs a new sink.
        if (track.playState != AudioTrack.PLAYSTATE_PLAYING || step == 0L || step > queuedFrames) {
            val since = stalledSince ?: now
            stalledSince = since
            if (now - since >= 1_500_000_000L) {
                lastRestartReason = when {
                    track.playState != AudioTrack.PLAYSTATE_PLAYING -> "playState-${track.playState}"
                    step == 0L -> "head-stalled"
                    else -> "head-jump"
                }
                needsRestart = true
            }
            return false
        }
        stalledSince = null
        played += step
        previous = raw
        var anchorChanged = false
        while (anchors.size > 1) {
            val first = anchors.removeFirst()
            if (anchors.first.frame > played) {
                anchors.addFirst(first)
                break
            }
            driftUs = 0L
            observations = 0
            anchorChanged = true
        }
        val anchor = anchors.first
        if (played < anchor.frame) return false
        val audioPtsUs = time(played, anchor)
        val delta = audioPtsUs - clock.currentTimeUs()
        lastDriftUs = delta
        if (anchorChanged && abs(delta) in 200_001L..29_999_999L) {
            val remainingUs = (submitted - played).coerceAtLeast(0L) * 1_000_000L / rate
            clock.snapTo(audioPtsUs, audioPtsUs + remainingUs)
            skewSince = null
            lastGood = now
            driftUs = 0L
            observations = 0
            presentationSample = PresentationSample(now, 0L)
            return true
        }
        if (presentationSample?.let { now - it.timeNs >= 1_000_000_000L } != false) {
            // At the hardware playback head: elapsed media time minus the PTS of the frame played.
            presentationSample = PresentationSample(now, -delta)
        }
        if (delta !in -1_000_000L..1_000_000L) {
            val since = skewSince ?: now
            skewSince = since
            observations = 0
            if (now - since >= 1_500_000_000L) discontinuous = true
            return false
        }
        skewSince = null
        lastGood = now
        driftUs = if (observations == 0) delta else (3 * driftUs + delta) / 4
        observations = minOf(3, observations + 1)
        if (observations >= 3 && abs(driftUs) > 20_000L) {
            clock.slew((driftUs / 4).coerceIn(-4_000L, 4_000L))
        }
        return false
    }
}
