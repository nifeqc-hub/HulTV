package tve.engine.android

import android.util.Log
import android.view.Surface
import tve.rust.v0.MediaCodec as RustCodec

/**
 * Optional LGPL v2.1 FFmpeg (libavcodec + libswresample + libswscale) software decoder fallback.
 * Loads libtve_ffmpeg_dec.so dynamically; when absent, TVEngine cleanly relies on Android
 * system software MediaCodec decoders (c2.android.* / OMX.google.*).
 */
internal object TVEFfmpegDecoder {
    const val CODEC_H264 = 1
    const val CODEC_HEVC = 2
    const val CODEC_MPEG2 = 3
    const val CODEC_VP9 = 4
    const val CODEC_AAC = 101
    const val CODEC_AC3 = 102
    const val CODEC_EAC3 = 103
    const val CODEC_MP2 = 104
    const val CODEC_MP3 = 105
    const val CODEC_OPUS = 106
    const val CODEC_DTS = 107

    val isAvailable: Boolean by lazy {
        try {
            // Load LGPL FFmpeg shared dependencies in topological order before the JNI bridge.
            for (lib in arrayOf("avutil", "swresample", "swscale", "avcodec", "tve_ffmpeg_dec")) {
                System.loadLibrary(lib)
            }
            Log.i("TVEngine", "LGPL FFmpeg software decoder loaded")
            true
        } catch (t: UnsatisfiedLinkError) {
            Log.i("TVEngine", "LGPL FFmpeg software decoder unavailable: ${t.message}")
            false
        }
    }

    fun audioCodecId(codec: RustCodec): Int = when (codec) {
        RustCodec.AAC -> CODEC_AAC
        RustCodec.AC3 -> CODEC_AC3
        RustCodec.EAC3 -> CODEC_EAC3
        RustCodec.MP2 -> CODEC_MP2
        RustCodec.MP3 -> CODEC_MP3
        RustCodec.OPUS -> CODEC_OPUS
        RustCodec.DTS -> CODEC_DTS
        else -> 0
    }

    fun videoCodecId(codec: RustCodec): Int = when (codec) {
        RustCodec.H264 -> CODEC_H264
        RustCodec.HEVC -> CODEC_HEVC
        RustCodec.MPEG2 -> CODEC_MPEG2
        RustCodec.VP9 -> CODEC_VP9
        else -> 0
    }

    fun openAudio(codec: RustCodec, sampleRate: Int, channels: Int, extradata: ByteArray?): AudioSession? {
        if (!isAvailable) return null
        val id = audioCodecId(codec)
        if (id == 0) return null
        val handle = nativeOpenAudio(id, sampleRate, channels, extradata)
        if (handle == 0L) return null
        Log.i("TVEngine", "ffmpeg-sw-audio opened codec=$codec sr=$sampleRate ch=$channels")
        return AudioSession(handle, sampleRate, channels)
    }

    fun openVideo(codec: RustCodec, width: Int, height: Int, extradata: ByteArray?): VideoSession? {
        if (!isAvailable) return null
        val id = videoCodecId(codec)
        if (id == 0) return null
        val handle = nativeOpenVideo(id, width, height, extradata)
        if (handle == 0L) return null
        Log.i("TVEngine", "ffmpeg-sw-video opened codec=$codec ${width}x${height}")
        return VideoSession(handle)
    }

    class AudioSession(
        private var handle: Long,
        val initialSampleRate: Int,
        val initialChannels: Int,
    ) {
        val sampleRate: Int get() = if (handle != 0L) nativeAudioSampleRate(handle).takeIf { it > 0 } ?: initialSampleRate else initialSampleRate
        val channels: Int get() = if (handle != 0L) nativeAudioChannels(handle).takeIf { it > 0 } ?: initialChannels else initialChannels

        fun decode(packet: ByteArray, size: Int): ByteArray? {
            if (handle == 0L || size <= 0) return null
            return nativeDecodeAudio(handle, packet, size)
        }

        fun flush() {
            if (handle != 0L) nativeFlushAudio(handle)
        }

        fun release() {
            val h = handle
            if (h != 0L) {
                handle = 0L
                nativeCloseAudio(h)
            }
        }
    }

    class VideoSession(private var handle: Long) {
        /** Decodes one compressed packet and renders decoded frame(s) directly to [surface]. Returns rendered frame count. */
        fun decodeToSurface(packet: ByteArray, size: Int, surface: Surface): Int {
            if (handle == 0L || size <= 0 || !surface.isValid) return 0
            return nativeDecodeVideoToSurface(handle, packet, size, surface)
        }

        fun flush() {
            if (handle != 0L) nativeFlushVideo(handle)
        }

        fun release() {
            val h = handle
            if (h != 0L) {
                handle = 0L
                nativeCloseVideo(h)
            }
        }
    }

    @JvmStatic private external fun nativeOpenAudio(codecId: Int, sampleRate: Int, channels: Int, extradata: ByteArray?): Long
    @JvmStatic private external fun nativeAudioSampleRate(handle: Long): Int
    @JvmStatic private external fun nativeAudioChannels(handle: Long): Int
    @JvmStatic private external fun nativeDecodeAudio(handle: Long, packet: ByteArray, size: Int): ByteArray?
    @JvmStatic private external fun nativeFlushAudio(handle: Long)
    @JvmStatic private external fun nativeCloseAudio(handle: Long)

    @JvmStatic private external fun nativeOpenVideo(codecId: Int, width: Int, height: Int, extradata: ByteArray?): Long
    @JvmStatic private external fun nativeDecodeVideoToSurface(handle: Long, packet: ByteArray, size: Int, surface: Surface): Int
    @JvmStatic private external fun nativeFlushVideo(handle: Long)
    @JvmStatic private external fun nativeCloseVideo(handle: Long)
}
