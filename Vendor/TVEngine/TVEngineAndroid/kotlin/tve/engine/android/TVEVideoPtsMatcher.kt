package tve.engine.android

import java.util.ArrayDeque

/** Renderer-queue only. Codec output can be reordered. Never infer a token from FIFO order. */
internal class TVEVideoPtsMatcher {
    interface Input {
        val ptsUs: Long
        val durationUs: Long
    }

    var consecutiveMisses = 0
        private set
    var nearestUs: Long? = null
        private set
    var duplicate = false
        private set
    private var hasOutput = false
    private var lastOutput = 0L
    private var lastInput = 0L
    private var sweepRemaining = 0
    private var reports = 0

    fun shouldReport(): Boolean = consecutiveMisses >= MISS_LIMIT || reports++ < 8

    // Saturate bad vendor timestamps instead of wrapping to an apparent match.
    private fun distance(a: Long, b: Long): Long {
        val d = if (a > b) a - b else b - a
        return if (d < 0) Long.MAX_VALUE else d
    }

    fun <T : Input> take(queue: ArrayDeque<T>, outputUs: Long, hasData: Boolean): T? {
        val head = queue.peekFirst()
        duplicate = false
        if (head != null && head.ptsUs == outputUs) return accept(queue.removeFirst(), outputUs)
        var nearest: T? = null
        var delta = Long.MAX_VALUE
        var ambiguous = false
        for (item in queue) {
            if (item.ptsUs == outputUs) {
                nearest = item
                delta = 0
                ambiguous = false
                break
            }
            val d = distance(item.ptsUs, outputUs)
            if (d < delta) {
                nearest = item
                delta = d
                ambiguous = false
            } else if (d == delta) ambiguous = true
        }
        duplicate = hasOutput && delta != 0L && (lastOutput == outputUs || lastInput == outputUs)
        if (nearest != null && !duplicate && !ambiguous) {
            // A small timestamp rewrite is safe only for a unique candidate,
            // well inside one frame. A real following frame must never be consumed.
            val tolerance = (nearest.durationUs / 4).coerceIn(1_000L, 8_000L)
            if (delta <= tolerance) {
                queue.remove(nearest)
                return accept(nearest, outputUs)
            }
        }
        nearestUs = nearest?.ptsUs
        if (hasData) {
            consecutiveMisses++
            if (!duplicate) sweepRemaining = 16
        }
        return null
    }

    private fun <T : Input> accept(item: T, outputUs: Long): T {
        consecutiveMisses = 0
        hasOutput = true
        lastOutput = outputUs
        lastInput = item.ptsUs
        return item
    }

    // An unmatched output or silently absorbed input (e.g. interlaced field pair
    // merged into one frame) may leave an orphaned token behind. Only retire stale
    // tokens after later matched frames have advanced past the reorder window.
    inline fun <T : Input> retireStale(queue: ArrayDeque<T>, acceptedUs: Long, discard: (T) -> Unit) {
        if (queue.isEmpty()) return
        val activeSweep = sweepRemaining > 0
        if (activeSweep) {
            sweepRemaining--
        } else {
            val head = queue.peekFirst() ?: return
            val silentLimit = maxOf(500_000L, head.durationUs * 12)
            if (head.ptsUs >= acceptedUs || distance(acceptedUs, head.ptsUs) < silentLimit) return
        }
        val it = queue.iterator()
        while (it.hasNext()) {
            val sample = it.next()
            val minGap = if (activeSweep) maxOf(150_000L, sample.durationUs * 6)
                else maxOf(500_000L, sample.durationUs * 12)
            if (sample.ptsUs >= acceptedUs || distance(acceptedUs, sample.ptsUs) < minGap) continue
            it.remove()
            discard(sample)
        }
    }

    companion object {
        const val MISS_LIMIT = 4
    }
}
