package tve.engine.android

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface
import tve.rust.v0.CoreException
import java.io.IOException

/** One codec inventory per configuration, never queried on the per-frame path. */
internal class TVEDecoderSelector(
    private val checkActive: () -> Unit,
    private val releaseFailed: (MediaCodec) -> Unit,
) {
    private val registry = cachedRegistry
    private val inventory = cachedInventory

    private var platformFailure: String? = null
    var lastOpenedHardware: Boolean = false
        private set

    fun exhausted(): Nothing {
        checkActive()
        platformFailure?.let { throw tve.engine.core.TVERustMediaFailure.Platform(it) }
        throw CoreException.Unsupported()
    }

    private data class Candidate(
        val name: String,
        val identity: String,
        val support: Int,
        val hardware: Boolean,
        val preferred: Boolean,
    )

    // Broken vendor capability reporting must not hide the remaining inventory.
    private fun <T> query(block: () -> T): T? = try {
        block()
    } catch (_: RuntimeException) {
        null
    }

    private fun candidates(mime: String, format: MediaFormat, preferSoftware: Boolean): List<Candidate> {
        val preferred = query { registry?.findDecoderForFormat(format) }
        val dolby = mime == MediaFormat.MIMETYPE_VIDEO_DOLBY_VISION
        val video = mime.startsWith("video/")
        val forceSoftware = decodeMode == DecodeMode.SOFTWARE_ONLY || preferSoftware
        val ranked = inventory.mapNotNull { info ->
            query {
                if (info.isEncoder || info.supportedTypes.none { it.equals(mime, true) }) return@query null
                val caps = info.getCapabilitiesForType(mime)
                if (video && (caps.isFeatureRequired(MediaCodecInfo.CodecCapabilities.FEATURE_SecurePlayback) ||
                        caps.isFeatureRequired(MediaCodecInfo.CodecCapabilities.FEATURE_TunneledPlayback))) {
                    return@query null
                }
                val matches = query { caps.isFormatSupported(format) }
                if (dolby && matches != true && info.name != preferred) return@query null
                val hardware = !isSoftwareCodec(info)
                val canonical = if (Build.VERSION.SDK_INT >= 29) info.canonicalName else info.name
                Candidate(info.name, canonical, when (matches) {
                    true -> 2
                    null -> 1
                    false -> 0
                }, hardware, info.name == preferred || canonical == preferred)
            }
        }.sortedWith(
            if (video && forceSoftware) {
                compareByDescending<Candidate> { !it.hardware }
                    .thenByDescending { it.support }
                    .thenByDescending { it.preferred }
            } else {
                compareByDescending<Candidate> { it.support }
                    .thenByDescending { video && it.hardware }
                    .thenByDescending { it.preferred }
            }
        ).distinctBy { it.identity }
        // In software-only mode, prefer software decoders exclusively when available.
        if (video && forceSoftware) {
            val sw = ranked.filter { !it.hardware }
            if (sw.isNotEmpty()) return sw.take(3)
        }
        // Preserve a system decoder for devices that underreport a profile or level.
        val usable = ranked.filter { it.support > 0 || it.preferred }
        if (usable.isEmpty()) return ranked.take(1)
        val first = usable.take(3).toMutableList()
        if (video && first.size == 3 && first.all { it.hardware }) {
            usable.firstOrNull { !it.hardware && it.support >= 1 }?.let { first[2] = it }
        }
        return first
    }

    fun open(
        mime: String,
        target: Surface?,
        profileHint: Int? = null,
        preferSoftware: Boolean = false,
        format: () -> MediaFormat,
    ): MediaCodec? {
        checkActive()
        val probe = format()
        if (profileHint != null) probe.setInteger(MediaFormat.KEY_PROFILE, profileHint)
        val options = candidates(mime, probe, preferSoftware)
        val dolby = mime == MediaFormat.MIMETYPE_VIDEO_DOLBY_VISION
        if (options.isEmpty() && dolby) return null
        val attempts: List<Candidate?> = if (options.isEmpty()) listOf(null) else options
        for (candidate in attempts) {
            checkActive()
            val request = format()
            var codec: MediaCodec? = null
            var accepted = false
            try {
                val current = if (candidate == null) MediaCodec.createDecoderByType(mime)
                    else MediaCodec.createByCodecName(candidate.name)
                codec = current
                checkActive()
                current.configure(request, target, null, 0)
                checkActive()
                current.start()
                checkActive()
                lastOpenedHardware = candidate?.hardware ?: false
                Log.i("TVEngine", "decoder mime=$mime name=${candidate?.name} hardware=$lastOpenedHardware preferSw=$preferSoftware")
                platformFailure = null
                accepted = true
                return current
            } catch (failure: Exception) {
                if (failure is CoreException || (failure !is IllegalStateException &&
                        failure !is IllegalArgumentException && failure !is IOException)) throw failure
                val reason = (failure as? MediaCodec.CodecException)?.diagnosticInfo ?: failure.javaClass.simpleName
                if (failure is MediaCodec.CodecException) {
                    if (failure.isTransient || failure.isRecoverable ||
                        failure.errorCode == MediaCodec.CodecException.ERROR_INSUFFICIENT_RESOURCE ||
                        failure.errorCode == MediaCodec.CodecException.ERROR_RECLAIMED) {
                        platformFailure = "decoder-resource-$reason"
                    }
                } else if (failure is IOException || failure is IllegalStateException) {
                    platformFailure = "decoder-open-$reason"
                }
                Log.w("TVEngine", "decoder rejected mime=$mime name=${candidate?.name} reason=$reason")
            } finally {
                if (!accepted) codec?.let(releaseFailed)
            }
        }
        checkActive()
        return null
    }

    enum class DecodeMode {
        AUTO,
        SOFTWARE_ONLY,
    }

    companion object {
        @Volatile
        var decodeMode: DecodeMode = DecodeMode.AUTO

        private val hardwareFallbackDeadline = java.util.concurrent.ConcurrentHashMap<String, Long>()
        private const val HARDWARE_FALLBACK_TTL_MS = 10 * 60 * 1000L

        fun markHardwareUnstable(mime: String) {
            hardwareFallbackDeadline[mime] = android.os.SystemClock.elapsedRealtime() + HARDWARE_FALLBACK_TTL_MS
        }

        fun shouldPreferSoftware(mime: String): Boolean {
            if (decodeMode == DecodeMode.SOFTWARE_ONLY) return true
            val until = hardwareFallbackDeadline[mime] ?: return false
            if (android.os.SystemClock.elapsedRealtime() > until) {
                hardwareFallbackDeadline.remove(mime)
                return false
            }
            return true
        }

        fun isSoftwareCodec(info: MediaCodecInfo): Boolean {
            if (Build.VERSION.SDK_INT >= 29) {
                if (!info.isHardwareAccelerated) return true
            }
            val lower = info.name.lowercase(java.util.Locale.ROOT)
            return lower.startsWith("c2.android.") ||
                lower.startsWith("omx.google.") ||
                lower.startsWith("c2.google.") ||
                lower.startsWith("omx.ffmpeg.")
        }

        private val cachedRegistry: MediaCodecList? by lazy {
            try { MediaCodecList(MediaCodecList.REGULAR_CODECS) } catch (_: RuntimeException) { null }
        }
        private val cachedInventory: Array<MediaCodecInfo> by lazy {
            try { cachedRegistry?.codecInfos } catch (_: RuntimeException) { null } ?: emptyArray()
        }

        // Use configuration records as selection hints only. CSD remains authoritative.
        fun profile(hevc: Boolean, configuration: ByteArray): Int? {
            val id = configuration.getOrNull(1)?.toInt()?.and(255) ?: return null
            return if (hevc) when (id and 31) {
                1 -> MediaCodecInfo.CodecProfileLevel.HEVCProfileMain
                2 -> MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10
                else -> null
            } else when (id) {
                66 -> MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
                77 -> MediaCodecInfo.CodecProfileLevel.AVCProfileMain
                100 -> MediaCodecInfo.CodecProfileLevel.AVCProfileHigh
                110 -> MediaCodecInfo.CodecProfileLevel.AVCProfileHigh10
                else -> null
            }
        }
    }
}
