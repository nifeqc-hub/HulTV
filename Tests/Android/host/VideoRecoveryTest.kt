package local.beck.iptv

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.net.URI
import java.util.ArrayDeque
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import tve.engine.android.TVEVideoPtsMatcher
import tve.engine.core.*
import tve.rust.v0.*

private class Frame(override val ptsUs: Long, override val durationUs: Long = 40_000) : TVEVideoPtsMatcher.Input

private fun checkVideoPts() {
    val matcher = TVEVideoPtsMatcher()
    val frames = ArrayDeque(listOf(Frame(0), Frame(80_000), Frame(40_000), Frame(120_000)))
    check(matcher.take(frames, 0, true)?.ptsUs == 0L)
    check(matcher.take(frames, 0, true) == null && matcher.duplicate)
    check(matcher.take(frames, 44_000, true)?.ptsUs == 40_000L && matcher.consecutiveMisses == 0)
    check(matcher.take(frames, 44_000, true) == null && matcher.duplicate)
    check(matcher.take(frames, 80_000, true)?.ptsUs == 80_000L)
    check(matcher.take(frames, 130_000, true) == null && frames.size == 1)
    check(matcher.take(frames, 120_000, true) != null && matcher.consecutiveMisses == 0)
    frames.add(Frame(160_000))
    frames.add(Frame(168_000))
    check(matcher.take(frames, 164_000, true) == null && frames.size == 2)
    check(matcher.take(frames, 168_000, true) != null)
    check(matcher.take(frames, 0, false) == null && matcher.consecutiveMisses == 0)
    check(matcher.take(frames, Long.MIN_VALUE, true) == null)
    matcher.retireStale(frames, 240_000) { error("too early") }
    var retired = 0
    matcher.retireStale(frames, 410_000) { check(it.ptsUs == 160_000L); retired++ }
    check(retired == 1 && frames.isEmpty())
    val fresh = TVEVideoPtsMatcher()
    frames.add(Frame(10_000, 16_667))
    repeat(TVEVideoPtsMatcher.MISS_LIMIT) {
        check(fresh.take(frames, 15_000, true) == null)
        check(fresh.consecutiveMisses == it + 1 && frames.size == 1)
    }
    check(!fresh.duplicate)
    val silent = TVEVideoPtsMatcher()
    val absorbed = ArrayDeque(listOf(Frame(0), Frame(600_000)))
    check(silent.take(absorbed, 600_000, true)?.ptsUs == 600_000L)
    var silentRetired = 0
    silent.retireStale(absorbed, 400_000) { error("too early for silent drop") }
    silent.retireStale(absorbed, 600_000) { check(it.ptsUs == 0L); silentRetired++ }
    check(silentRetired == 1 && absorbed.isEmpty())
    println("PASS video PTS exact, reordered, bounded drift, duplicate, ambiguous, isolated, persistent, stale and silently absorbed output")
}

// The real Rust parser must reach both track initializations. Simulate a
// persistent decoder fault there to verify that startup does not loop.
private class DecoderBoundary(
    private val ready: CountDownLatch,
    private val emitEarlyFrame: Boolean = false,
) : TVEMediaOutputBackend by NoVideo() {
    override var onStatsUpdate: ((ScopeKey, TVEPlaybackStats) -> Unit)? = null
    override fun configureRust(host: TVERustMediaHost, initializations: List<MediaInitialization>, completion: (Result<Unit>) -> Unit) {
        if (initializations.any { it.kind == MediaKind.VIDEO } && initializations.any { it.kind == MediaKind.AUDIO }) ready.countDown()
        if (emitEarlyFrame) {
            onStatsUpdate?.invoke(
                host.key,
                TVEPlaybackStats(
                    status = "playing",
                    currentTimeSeconds = 0.04,
                    rate = 1f,
                    videoFrames = 2L,
                    isReadyForDisplay = true,
                ),
            )
        }
        completion(Result.failure(TVERustMediaFailure.VideoPts()))
    }
}

private fun tsPadding(packets: Int) = ByteArray(188 * packets) { i ->
    when (i % 188) { 0 -> 0x47; 1 -> 0x1f; 3 -> 0x10; else -> -1 }
}

// Collect exactly what TVEngine would feed to the codecs. No decoder or display timing is simulated.
private data class CodecInput(val pts: RationalTime, val dts: RationalTime, val duration: RationalTime, val payload: List<Byte>)

private class TsInputProbe : TVEMediaOutputBackend by NoVideo() {
    val tracks = mapOf(MediaKind.VIDEO to mutableListOf<CodecInput>(), MediaKind.AUDIO to mutableListOf())
    val firstPair = CountDownLatch(2)
    var pairNs = 0L
    val finished = CountDownLatch(1)
    private var sequence = 0uL

    override fun configureRust(host: TVERustMediaHost, initializations: List<MediaInitialization>, completion: (Result<Unit>) -> Unit) {
        completion(runCatching {
            check(initializations.map { it.kind }.toSet() == tracks.keys)
            val scope = checkNotNull(host.currentScope())
            scope.bindMediaRenderer(MediaRendererBinding(host.key, 1uL, host.axis, 1uL), clockNowNs())
            scope.mediaIngressSupply(host.key, 1uL, 64u, 64u, clockNowNs())
        })
    }

    override fun withRustCapacity(completion: (List<MediaKind>) -> Unit) = completion(tracks.keys.toList())

    override fun requestRustInput(kind: MediaKind, host: TVERustMediaHost) {
        val samples = tracks.getValue(kind)
        val scope = checkNotNull(host.currentScope())
        while (true) {
            val (packet, timing) = host.reserveInput(kind) ?: break
            val bytes = host.copySamplePayload(packet)
            check(bytes.isNotEmpty())
            samples += CodecInput(timing.pts, timing.dts, timing.duration, bytes.toList())
            // Release the real Rust queue slots, without claiming a device has decoded the data.
            fun acknowledge(fact: MediaOutputFactKind) {
                val output = MediaOutputFact(timing.binding, ++sequence, packet.token, fact, timing.pts, timing.duration)
                scope.recordMediaOutput(output, clockNowNs())
            }
            if (kind == MediaKind.VIDEO) {
                acknowledge(MediaOutputFactKind.VIDEO_DECODED)
                acknowledge(MediaOutputFactKind.VIDEO_BACKEND_ACCEPTED)
            } else acknowledge(MediaOutputFactKind.AUDIO_BACKEND_ACCEPTED)
            if (samples.size == 1) {
                pairNs = System.nanoTime()
                firstPair.countDown()
                host.wake()
                break
            }
        }
        // diagnostics.sh generates 3 s of 25 fps H.264 and 48 kHz AAC (1024 samples per packet).
        if (tracks.getValue(MediaKind.VIDEO).size >= 75 && tracks.getValue(MediaKind.AUDIO).size >= 140 &&
            scope.mediaSnapshot().queued == 0u) finished.countDown()
        host.notifyEnqueueHandled()
    }
}

private fun checkSlowTs(small: ByteArray) {
    val reference = checkDelayedTs(small, 188 * 4000, expectEarly = false)
    val expanded = checkDelayedTs(small, 188 * 1800, expectEarly = true)
    for ((kind, packets) in reference) {
        val actual = expanded.getValue(kind)
        check(actual == packets) {
            "$kind mismatch at ${packets.indices.firstOrNull { packets[it] != actual.getOrNull(it) }}; expected=${packets.size} actual=${actual.size}"
        }
    }
    println("PASS TS expanded and full replay codec inputs match in order, timing and payload")
}

// Preserve the 4.85 MB / 11.45 s envelope and 296,288-byte first probe. Move the
// same PAT/PMT + H.264/AAC either beyond both probes or into just the second.
// Hold back the remaining media so the decoder inputs cannot come from EOF.
private fun checkDelayedTs(small: ByteArray, firstOffset: Int, expectEarly: Boolean): Map<MediaKind, List<CodecInput>> {
    val split = (small.size / 2 / 188) * 188
    val media = tsPadding(25_815)
    small.copyInto(media, firstOffset, 0, split)
    small.copyInto(media, media.size - (small.size - split), split)
    val playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:12\n#EXTINF:11.45,\nstream.ts\n#EXT-X-ENDLIST\n".toByteArray()
    val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    val hits = AtomicInteger()
    val trace = java.util.concurrent.CopyOnWriteArrayList<String>()
    val before = TVEAndroidLog.sink
    val probe = TsInputProbe()
    val started = AtomicLong()
    val release = AtomicLong()
    val controller = TVEPlayerController(rendererFactory = { probe }, onStateChanged = {
        if (it is TVEPlayerController.State.Failed) probe.finished.countDown()
    })
    server.createContext("/test.m3u8") { x ->
        x.use { it.sendResponseHeaders(200, playlist.size.toLong()); it.responseBody.write(playlist) }
    }
    server.createContext("/stream.ts") { x ->
        x.use {
            hits.incrementAndGet()
            started.set(System.nanoTime())
            it.sendResponseHeaders(200, media.size.toLong())
            var offset = 188 * 3200
            it.responseBody.write(media, 0, 296_288)
            it.responseBody.flush()
            Thread.sleep(100)
            it.responseBody.write(media, 296_288, offset - 296_288)
            // Keep the transfer active during the observation window.
            while (offset < 188 * 4000 && !probe.firstPair.await(100, TimeUnit.MILLISECONDS)) {
                it.responseBody.write(media, offset, 188 * 50)
                it.responseBody.flush()
                offset += 188 * 50
            }
            release.set(System.nanoTime())
            it.responseBody.write(media, offset, media.size - offset)
        }
    }
    try {
        TVEAndroidLog.sink = { trace.add(it) }
        server.start()
        controller.play(URI("http://127.0.0.1:${server.address.port}/test.m3u8"))
        check(probe.finished.await(20, TimeUnit.SECONDS)) { "$trace ${probe.tracks.mapValues { it.value.size }}" }
        check(hits.get() == 1 && controller.generation == 1L) { trace }
        check(trace.any { "prefixBytes=296288 totalBytes=4853220" in it }) { trace }
        check(probe.tracks.getValue(MediaKind.VIDEO).size == 75 && probe.tracks.getValue(MediaKind.AUDIO).size >= 140) { trace }
        val expanded = trace.filter { it.startsWith("hls-prefix-expand ") }
        check(expanded.size == 1 && "reused=true prefixBytes=592576 " in expanded.single()) { trace }
        val full = trace.filter { it.startsWith("hls-full ") }
        check(if (expectEarly) full.isEmpty() else full.size == 1 && "reused=true" in full.single()) { trace }
        check(probe.firstPair.count == 0L && (probe.pairNs < release.get()) == expectEarly) { trace }
        val pairMs = (probe.pairNs - started.get()) / 1_000_000L
        println("PASS TS A/V before tail=$expectEarly inputMs=$pairMs GETs=${hits.get()} inputs=${probe.tracks.mapValues { it.value.size }}")
        return probe.tracks
    } finally {
        controller.stop()
        server.stop(0)
        TVEAndroidLog.sink = before
    }
}

fun checkVideoRecovery(work: java.io.File) {
    checkVideoPts()
    val file = work.resolve("sample.ts")
    if (!file.exists()) { println("SKIP TS loopback: ffmpeg unavailable"); return }
    val small = file.readBytes()
    // Valid null TS packets delay the PAT/PMT beyond any startup prefix.
    val padding = tsPadding(2560)
    val padded = padding + small
    check(small.size < 256 * 1024 && small.size % 188 == 0)
    for (mode in listOf("small", "ready", "replay", "slow-replay", "jitter-replay", "direct", "incomplete")) {
        val hits = AtomicInteger()
        val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        val segmentServer = if (mode == "direct") HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0) else server
        val segment = "http://127.0.0.1:${segmentServer.address.port}/stream.ts"
        val media = when (mode) {
            "small" -> small
            "ready" -> small + padding
            else -> padded
        }
        val playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-MEDIA-SEQUENCE:10\n#EXTINF:3.0,\n$segment\n#EXT-X-ENDLIST\n".toByteArray()
        val trace = java.util.concurrent.CopyOnWriteArrayList<String>()
        val before = TVEAndroidLog.sink
        TVEAndroidLog.sink = { trace.add(it) }
        server.createContext("/test.m3u8") { x ->
            x.use { it.sendResponseHeaders(200, playlist.size.toLong()); it.responseBody.write(playlist) }
        }
        segmentServer.createContext("/stream.ts") { x ->
            x.use {
                val n = hits.incrementAndGet()
                it.sendResponseHeaders(200, media.size.toLong())
                if (mode == "slow-replay") {
                    // Stream past the old 500ms cap while continuously making progress (~750ms total).
                    it.responseBody.write(media, 0, padding.size)
                    it.responseBody.flush()
                    var offset = padding.size
                    val step = maxOf(1, (media.size - offset) / 8)
                    while (offset < media.size) {
                        Thread.sleep(95)
                        val chunk = minOf(step, media.size - offset)
                        it.responseBody.write(media, offset, chunk)
                        it.responseBody.flush()
                        offset += chunk
                    }
                } else if (mode == "jitter-replay") {
                    // Simulate a high-RTT CDN pause (~800ms > old 500ms stall cap) mid-segment;
                    // whole-segment reuse must stay attached instead of issuing a second GET.
                    it.responseBody.write(media, 0, padding.size)
                    it.responseBody.flush()
                    Thread.sleep(800)
                    it.responseBody.write(media, padding.size, media.size - padding.size)
                    it.responseBody.flush()
                } else {
                    it.responseBody.write(media, 0, if (mode == "incomplete" && n == 1) padding.size else media.size)
                }
            }
        }
        val ready = CountDownLatch(1)
        val done = CountDownLatch(1)
        val controller = TVEPlayerController(rendererFactory = { DecoderBoundary(ready, emitEarlyFrame = (mode == "small")) }, onStateChanged = {
            if (it is TVEPlayerController.State.Failed) done.countDown()
        })
        try {
            server.start()
            if (segmentServer !== server) segmentServer.start()
            controller.play(URI("http://127.0.0.1:${server.address.port}/test.m3u8"))
            check(done.await(10, TimeUnit.SECONDS) && ready.count == 0L) { "$mode $trace" }
            check(controller.generation == 1L && trace.any { it.startsWith("reconnect-skip ") }) { trace }
            if (mode != "small") {
                check(trace.count { it.startsWith("hls-prefix ") || it.startsWith("hls-prefix-spec ") } == 1) { trace }
                check(trace.count { it.startsWith("hls-prefix-expand ") } <= 1) { trace }
                if (mode == "ready") check(trace.none { it.startsWith("hls-full ") }) { trace }
                else check(trace.any { it.startsWith("hls-full ") && it.endsWith("reused=${mode == "replay" || mode == "slow-replay" || mode == "jitter-replay"}") }) { trace }
            }
            check(hits.get() == if (mode == "direct" || mode == "incomplete") 2 else 1) { trace }
            println("PASS TS $mode tracks ready, GETs=${hits.get()}, no redundant startup retry")
        } finally {
            controller.stop()
            server.stop(0)
            if (segmentServer !== server) segmentServer.stop(0)
            TVEAndroidLog.sink = before
        }
    }
    checkSlowTs(small)
}
