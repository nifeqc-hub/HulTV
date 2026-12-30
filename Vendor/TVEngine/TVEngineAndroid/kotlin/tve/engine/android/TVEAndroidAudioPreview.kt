package tve.engine.android

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaFormat
import tve.engine.core.rationalToMicros
import tve.engine.core.tvePlaybackLog
import tve.rust.v0.MediaAudioPreview
import tve.rust.v0.MediaInitialization
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

// Shared by the playback and speech decoders. MPEG audio and Dolby track
// fingerprints are not decoder extradata. ISO BMFF dOps is big-endian,
// whereas both Android and libavcodec expect a little-endian OpusHead.
internal object TVEAudioDecoderFormat {
    fun mime(format: MediaInitialization): String = when (format.codec) {
        tve.rust.v0.MediaCodec.MP2 -> "audio/mpeg-L2"
        tve.rust.v0.MediaCodec.MP3 -> MediaFormat.MIMETYPE_AUDIO_MPEG
        tve.rust.v0.MediaCodec.AC3 -> MediaFormat.MIMETYPE_AUDIO_AC3
        tve.rust.v0.MediaCodec.EAC3 -> MediaFormat.MIMETYPE_AUDIO_EAC3
        tve.rust.v0.MediaCodec.AAC -> MediaFormat.MIMETYPE_AUDIO_AAC
        tve.rust.v0.MediaCodec.OPUS -> MediaFormat.MIMETYPE_AUDIO_OPUS
        else -> throw tve.rust.v0.CoreException.Unsupported()
    }

    private fun config(format: MediaInitialization): ByteArray? {
        val data = format.configuration
        if (format.codec == tve.rust.v0.MediaCodec.AAC) return data.takeIf { it.isNotEmpty() }
        if (format.codec != tve.rust.v0.MediaCodec.OPUS || data.size < 11) return null
        if (data.copyOfRange(0, 8).contentEquals("OpusHead".toByteArray())) return data
        if (data[0].toInt() != 0) return null
        val src = ByteBuffer.wrap(data)
        val head = ByteBuffer.allocate(8 + data.size).order(java.nio.ByteOrder.LITTLE_ENDIAN)
        head.put("OpusHead".toByteArray()).put(1.toByte()).put(data[1])
        head.putShort(src.getShort(2)).putInt(src.getInt(4)).putShort(src.getShort(8))
        head.put(data, 10, data.size - 10)
        return head.array()
    }

    fun input(format: MediaInitialization): MediaFormat {
        val input = MediaFormat.createAudioFormat(mime(format), format.sampleRate.toInt(), format.channels.toInt())
        val data = config(format)
        if (data != null) input.setByteBuffer("csd-0", ByteBuffer.wrap(data))
        if (format.codec == tve.rust.v0.MediaCodec.OPUS && data != null && data.size >= 19) {
            val skip = ByteBuffer.wrap(data).order(java.nio.ByteOrder.LITTLE_ENDIAN).getShort(10).toInt() and 0xffff
            fun nanos(ns: Long) = ByteBuffer.allocate(8).order(java.nio.ByteOrder.nativeOrder()).putLong(0, ns)
            input.setByteBuffer("csd-1", nanos(skip * 1_000_000_000L / 48000))
            input.setByteBuffer("csd-2", nanos(80_000_000L))
        }
        input.setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
        return input
    }

    fun software(format: MediaInitialization) = TVEFfmpegDecoder.openAudio(
        format.codec, format.sampleRate.toInt(), format.channels.toInt(), config(format))
}

// The worker publishes progress before releasing busy. A failed batch
// retries one packet at a time, so one bad access unit cannot drop its peers.
internal class TVEPreviewProgress {
    var cursor = 0uL
        private set
    private var failures = 0
    private var retryAt = 0L
    private var retryToken = 0uL
    private var burst = 0
    val recovering: Boolean get() = failures != 0

    fun ready(now: Long): Boolean = failures == 0 || now - retryAt >= 0

    // Only advancing reads can request another batch. Twelve full reads cover
    // an eight-second AAC window at 48 kHz, then yield to the next host wake.
    fun completed(token: ULong, continuation: Boolean = false): Boolean {
        if (token <= cursor) return false
        cursor = token
        failures = 0
        retryToken = 0uL
        burst = if (continuation) burst + 1 else 1
        return burst < 12
    }

    fun failed(first: ULong, now: Long) {
        if (retryToken == first) {
            cursor = first
            retryToken = 0uL
        } else {
            retryToken = first
        }
        failures = minOf(5, failures + 1)
        retryAt = now + (125_000_000L shl (failures - 1))
    }
}

// Preview has its own decoder and never writes to AudioTrack.

internal class TVEAndroidAudioPreview(
    private val format: MediaInitialization,
    private val session: Long,
    private val revision: Long,
    private val receive: (TVEAudioPcmFrame) -> Unit,
) {
    companion object {
        private val worker = ThreadPoolExecutor(0, 1, 5L, TimeUnit.SECONDS, LinkedBlockingQueue()) { task ->
            Thread({
                runCatching { android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND) }
                task.run()
            }, "TVE.speech-preview")
        }
    }

    private val stopped = AtomicBoolean()
    private val busy = AtomicBoolean()
    private var codec: MediaCodec? = null
    private var software: TVEFfmpegDecoder.AudioSession? = null
    private var platformOnly = false
    private var lastPts = Long.MIN_VALUE
    private var batches = 0L
    private var lastCompletionNs = 0L
    private val progress = TVEPreviewProgress()
    val cursor: ULong get() = progress.cursor
    val available: Boolean get() = !stopped.get() && !busy.get() && progress.ready(System.nanoTime())

    fun submit(packets: List<MediaAudioPreview>, readStartedNs: Long, continuation: Boolean,
               onAdvance: (ULong) -> Unit): Boolean {
        if (packets.isEmpty() || !available || packets.first().token <= cursor ||
            !busy.compareAndSet(false, true)) return false
        val batch = if (progress.recovering) packets.take(1) else packets
        val submittedNs = System.nanoTime()
        worker.execute {
            val startedNs = System.nanoTime()
            var resume = false
            try {
                if (!stopped.get()) {
                    decode(batch)
                    if (!stopped.get()) resume = progress.completed(batch.last().token, continuation)
                }
            } catch (_: LinkageError) {
                progress.failed(batch.first().token, System.nanoTime())
                release()
            } catch (_: Exception) {
                progress.failed(batch.first().token, System.nanoTime())
                release()
            } finally {
                busy.set(false)
            }
            if (stopped.get()) return@execute
            val finishedNs = System.nanoTime()
            val previousNs = lastCompletionNs
            lastCompletionNs = finishedNs
            if (resume) onAdvance(batch.last().token)
            batches++
            if (batches <= 12 || batches % 32 == 0L || progress.recovering || finishedNs - startedNs >= 250_000_000L) {
                val gapUs = if (previousNs == 0L) 0L else maxOf(0L, readStartedNs - previousNs) / 1000
                val backend = if (platformOnly) "platform" else "ffmpeg"
                tvePlaybackLog("preview-batch session=$session revision=$revision batch=$batches backend=$backend" +
                    " packets=${batch.size} continuation=$continuation retry=${progress.recovering} gapUs=$gapUs" +
                    " readUs=${(submittedNs - readStartedNs) / 1000} queueUs=${(startedNs - submittedNs) / 1000}" +
                    " decodeUs=${(finishedNs - startedNs) / 1000} ptsUs=$lastPts")
            }
        }
        return true
    }

    fun close() {
        if (stopped.compareAndSet(false, true)) worker.execute(::release)
    }

    private fun release() {
        runCatching { software?.release() }
        software = null
        val old = codec
        codec = null
        if (old != null) runCatching { old.release() }
    }

    private fun open(): MediaCodec {
        val input = TVEAudioDecoderFormat.input(format)
        val decoder = MediaCodec.createDecoderByType(TVEAudioDecoderFormat.mime(format))
        codec = decoder
        decoder.configure(input, null, null, 0)
        decoder.start()
        return decoder
    }

    private fun decode(packets: List<MediaAudioPreview>) {
        // Keep preview independent of the playback codec, including for AAC.
        // If the optional library is absent or cannot produce synchronous
        // PCM, switch once and replay only the unpublished tail on MediaCodec.
        if (platformOnly) return decodePlatform(packets)
        for (packet in packets) {
            if (stopped.get()) return
            val pts = rationalToMicros(packet.pts)
            if (pts <= lastPts) continue
            val frame = try {
                if (software == null) software = TVEAudioDecoderFormat.software(format)
                software?.let { softwareFrame(it, packet, pts) }
            } catch (_: LinkageError) {
                tvePlaybackLog("preview-fallback reason=linkage")
                null
            } catch (_: Exception) {
                tvePlaybackLog("preview-fallback reason=decode")
                null
            }
            if (frame == null) {
                release()
                platformOnly = true
                if (!stopped.get()) decodePlatform(packets)
                return
            }
            if (stopped.get()) return
            receive(frame)
            lastPts = pts
        }
    }

    private fun softwareFrame(decoder: TVEFfmpegDecoder.AudioSession, packet: MediaAudioPreview,
                              pts: Long): TVEAudioPcmFrame? {
        val pcm = decoder.decode(packet.payload, packet.payload.size) ?: return null
        val rate = decoder.sampleRate
        val channels = decoder.channels
        if (rate !in 8000..192000 || channels !in 1..8 || pcm.size % (2 * channels) != 0) return null
        val frames = pcm.size / (2 * channels)
        if (frames !in 1..rate / 4) return null
        return TVEAudioPcmFrame(sessionId = session, sourceRevision = revision,
            renderPtsUs = pts, durationUs = frames * 1_000_000L / rate, sampleRate = rate,
            channels = channels, encoding = AudioFormat.ENCODING_PCM_16BIT,
            channelMask = 0, frameCount = frames, pcm = pcm)
    }

    private fun decodePlatform(packets: List<MediaAudioPreview>) {
        val decoder = codec ?: open()
        val info = MediaCodec.BufferInfo()
        val deadline = System.nanoTime() + 500_000_000L
        for (packet in packets) {
            val pts = rationalToMicros(packet.pts)
            if (pts <= lastPts) continue
            while (!stopped.get()) {
                check(System.nanoTime() - deadline < 0)
                val slot = decoder.dequeueInputBuffer(5000)
                if (slot >= 0) {
                    val input = checkNotNull(decoder.getInputBuffer(slot))
                    input.clear()
                    input.put(packet.payload)
                    decoder.queueInputBuffer(slot, 0, packet.payload.size, pts, 0)
                    break
                }
                drain(decoder, info, 0, deadline)
            }
            drain(decoder, info, 0, deadline)
        }
        if (rationalToMicros(packets.last().pts) > lastPts) drain(decoder, info, 8000, deadline)
    }

    private fun drain(decoder: MediaCodec, info: MediaCodec.BufferInfo, timeoutUs: Long, deadline: Long) {
        var wait = timeoutUs
        while (!stopped.get()) {
            check(System.nanoTime() - deadline < 0)
            val slot = decoder.dequeueOutputBuffer(info, wait)
            wait = 0
            if (slot == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) continue
            if (slot < 0) return
            try {
                if (info.size !in 1..128 * 1024 || info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) continue
                if (info.presentationTimeUs <= lastPts) continue
                val output = decoder.outputFormat
                val rate = output.getInteger(MediaFormat.KEY_SAMPLE_RATE)
                val channels = output.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                val encoding = if (output.containsKey(MediaFormat.KEY_PCM_ENCODING))
                    output.getInteger(MediaFormat.KEY_PCM_ENCODING) else AudioFormat.ENCODING_PCM_16BIT
                val width = when (encoding) {
                    AudioFormat.ENCODING_PCM_16BIT -> 2
                    AudioFormat.ENCODING_PCM_FLOAT -> 4
                    else -> continue
                }
                if (rate <= 0 || channels !in 1..8 || info.size % (width * channels) != 0) continue
                val buffer = checkNotNull(decoder.getOutputBuffer(slot)).duplicate()
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                val pcm = ByteArray(info.size)
                buffer.get(pcm)
                val frames = pcm.size / (width * channels)
                lastPts = info.presentationTimeUs
                receive(TVEAudioPcmFrame(session, revision, info.presentationTimeUs,
                    frames * 1_000_000L / rate, rate, channels, encoding, 0, frames, pcm))
            } finally {
                decoder.releaseOutputBuffer(slot, false)
            }
        }
    }
}
