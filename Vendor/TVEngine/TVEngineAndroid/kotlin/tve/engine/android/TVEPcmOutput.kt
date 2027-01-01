package tve.engine.android

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Build
import android.util.Log
import tve.engine.core.TVERustMediaFailure
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.roundToInt

/** Native PCM first. Convert only when the requested sink cannot be opened. */
internal class TVEPcmOutput private constructor(
    val track: AudioTrack,
    val inputMask: Int,
    val inputEncoding: Int,
    val outputFrameBytes: Int,
    private val mix: FloatArray?,
) {
    val outputMask = if (mix == null) inputMask else AudioFormat.CHANNEL_OUT_STEREO
    val outputEncoding = if (mix == null) inputEncoding else AudioFormat.ENCODING_PCM_16BIT
    private val channels = Integer.bitCount(inputMask)
    val inputFrameBytes = channels * if (inputEncoding == AudioFormat.ENCODING_PCM_FLOAT) 4 else 2
    private var scratch = ByteBuffer.allocate(0)

    // One outstanding buffer at a time. The renderer keeps it until the last short write.
    // channelMode: 0 = auto, 1 = stereo, 2 = left only (L->L+R), 3 = right only (R->L+R).
    fun copy(input: ByteBuffer, channelMode: Int = 0): ByteBuffer {
        val frames = input.remaining() / inputFrameBytes
        if (frames <= 0) {
            scratch.clear()
            scratch.flip()
            return scratch
        }
        val usableBytes = frames * inputFrameBytes
        if (usableBytes < input.remaining()) {
            input.limit(input.position() + usableBytes)
        }
        val size = Math.multiplyExact(frames, outputFrameBytes)
        if (scratch.capacity() < size) scratch = ByteBuffer.allocateDirect(size).order(ByteOrder.nativeOrder())
        scratch.clear()
        if (mix == null) {
            scratch.put(input)
        } else {
            input.order(ByteOrder.nativeOrder())
            repeat(frames) {
                var left = 0f
                var right = 0f
                for (c in 0 until channels) {
                    val sample = if (inputEncoding == AudioFormat.ENCODING_PCM_FLOAT)
                        input.float.let { if (it.isFinite()) it.coerceIn(-1f, 1f) else 0f }
                    else input.short / 32768f
                    left += sample * mix[2 * c]
                    right += sample * mix[2 * c + 1]
                }
                scratch.putShort((left.coerceIn(-1f, 1f) * 32767).roundToInt().toShort())
                scratch.putShort((right.coerceIn(-1f, 1f) * 32767).roundToInt().toShort())
            }
        }
        scratch.flip()
        if ((channelMode == 2 || channelMode == 3) && outputMask == AudioFormat.CHANNEL_OUT_STEREO) {
            scratch.order(ByteOrder.nativeOrder())
            if (outputEncoding == AudioFormat.ENCODING_PCM_16BIT) {
                for (i in 0 until frames) {
                    val off = i * 4
                    if (channelMode == 2) {
                        scratch.putShort(off + 2, scratch.getShort(off))
                    } else {
                        scratch.putShort(off, scratch.getShort(off + 2))
                    }
                }
            } else if (outputEncoding == AudioFormat.ENCODING_PCM_FLOAT) {
                for (i in 0 until frames) {
                    val off = i * 8
                    if (channelMode == 2) {
                        scratch.putFloat(off + 4, scratch.getFloat(off))
                    } else {
                        scratch.putFloat(off, scratch.getFloat(off + 4))
                    }
                }
            }
        }
        return scratch
    }

    // Pending PCM was already converted. Reopen the exact same output layout.
    fun reopen(rate: Int): TVEPcmOutput {
        val replacement = create(rate, outputMask, outputEncoding, outputFrameBytes)
            ?: throw TVERustMediaFailure.Platform("audio-reopen-failed")
        return TVEPcmOutput(replacement, inputMask, inputEncoding, outputFrameBytes, mix)
    }

    companion object {
        private fun stereoMatrix(mask: Int): FloatArray {
            val weights = FloatArray(Integer.bitCount(mask) * 2)
            var bits = mask
            var at = 0
            var sumL = 0f
            var sumR = 0f
            while (bits != 0) {
                val position = Integer.lowestOneBit(bits)
                bits = bits xor position
                val (l, r) = when (position) {
                    AudioFormat.CHANNEL_OUT_FRONT_LEFT -> 1f to 0f
                    AudioFormat.CHANNEL_OUT_FRONT_RIGHT -> 0f to 1f
                    AudioFormat.CHANNEL_OUT_BACK_LEFT, AudioFormat.CHANNEL_OUT_SIDE_LEFT,
                    AudioFormat.CHANNEL_OUT_FRONT_LEFT_OF_CENTER -> 0.7071f to 0f
                    AudioFormat.CHANNEL_OUT_BACK_RIGHT, AudioFormat.CHANNEL_OUT_SIDE_RIGHT,
                    AudioFormat.CHANNEL_OUT_FRONT_RIGHT_OF_CENTER -> 0f to 0.7071f
                    AudioFormat.CHANNEL_OUT_FRONT_CENTER -> 0.7071f to 0.7071f
                    AudioFormat.CHANNEL_OUT_LOW_FREQUENCY -> 0.25f to 0.25f
                    else -> 0.5f to 0.5f
                }
                weights[at++] = l
                weights[at++] = r
                sumL += abs(l)
                sumR += abs(r)
            }
            if (at == 2) return floatArrayOf(1f, 1f)
            val gain = 1f / maxOf(1f, sumL, sumR)
            for (i in weights.indices) weights[i] *= gain
            return weights
        }

        private fun create(rate: Int, mask: Int, encoding: Int, frame: Int): AudioTrack? {
            val min = AudioTrack.getMinBufferSize(rate, mask, encoding)
            if (min <= 0) return null
            // Keep >= 1s of sink capacity so STOPPED startup preroll does not deadlock
            // when MPEG-TS audio PTS leads video keyframe PTS by 200-800ms.
            val preferred = maxOf(min.toLong() * 2, rate.toLong() * frame)
            val fallback = maxOf(min.toLong() * 2, rate.toLong() * frame / 10)
            val candidates = if (preferred > fallback) longArrayOf(preferred, fallback) else longArrayOf(fallback)
            val attributes = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(encoding)
                .setSampleRate(rate)
                .setChannelMask(mask)
                .build()
            for (target in candidates) {
                val size = (target + frame - 1) / frame * frame
                if (size > 4 * 1024 * 1024) continue
                val track = runCatching {
                    if (Build.VERSION.SDK_INT >= 23) {
                        AudioTrack.Builder()
                            .setAudioAttributes(attributes)
                            .setAudioFormat(format)
                            .setBufferSizeInBytes(size.toInt())
                            .setTransferMode(AudioTrack.MODE_STREAM)
                            .build()
                    } else {
                        AudioTrack(attributes, format, size.toInt(), AudioTrack.MODE_STREAM, AudioManager.AUDIO_SESSION_ID_GENERATE)
                    }
                }.getOrNull() ?: continue
                if (track.state == AudioTrack.STATE_INITIALIZED) return track
                track.release()
            }
            return null
        }

        fun open(rate: Int, mask: Int, encoding: Int, forceStereo: Boolean = false): TVEPcmOutput {
            val frame = Integer.bitCount(mask) * if (encoding == AudioFormat.ENCODING_PCM_FLOAT) 4 else 2
            val allowNative = !forceStereo || mask == AudioFormat.CHANNEL_OUT_STEREO
            val native = if (allowNative) {
                try {
                    create(rate, mask, encoding, frame)
                } catch (_: IllegalArgumentException) { null }
                  catch (_: UnsupportedOperationException) { null }
                  catch (_: IllegalStateException) { null }
            } else null
            if (native != null) return TVEPcmOutput(native, mask, encoding, frame, null)
            if (mask == AudioFormat.CHANNEL_OUT_STEREO && encoding == AudioFormat.ENCODING_PCM_16BIT)
                throw TVERustMediaFailure.Platform("unsupported-pcm-layout")
            val matrix = stereoMatrix(mask)
            val stereo = create(rate, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT, 4)
                ?: throw TVERustMediaFailure.Platform("unsupported-pcm-stereo")
            Log.i("TVEngine", "PCM stereo fallback channels=${Integer.bitCount(mask)} rate=$rate forceStereo=$forceStereo")
            return TVEPcmOutput(stereo, mask, encoding, 4, matrix)
        }
    }
}
