package tve.engine.android

import android.content.Context
import android.util.AtomicFile
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import tve.engine.core.TVERustMediaBuffer
import tve.engine.core.playbackQueue

/** Access only from the serial worker. No media session or Activity is retained. */
internal object TVEPlaybackHistory {
    private const val SIZE = 4096
    private var enabled = true
    private var generation = 0L

    @Synchronized
    fun setEnabled(value: Boolean) {
        if (enabled == value) return
        enabled = value
        generation++
    }

    @Synchronized
    fun session(context: Context): ((ULong, Long) -> Unit)? {
        if (!enabled) return null
        val ticket = generation
        return { scope, seconds -> update(context, ticket, scope, seconds) }
    }

    @Synchronized
    private fun allowed(ticket: Long) = enabled && ticket == generation
    private val worker = playbackQueue("TVEngine.android.history")

    private fun file(context: Context) = AtomicFile(File(context.cacheDir, "tve-adaptation-v1.bin"))

    private fun read(file: AtomicFile): ByteArray {
        val page = ByteArray(SIZE)
        try {
            file.openRead().use { input ->
                var at = 0
                while (at < SIZE) {
                    val n = input.read(page, at, SIZE - at)
                    if (n <= 0) return ByteArray(SIZE)
                    at += n
                }
                if (input.read() != -1) page.fill(0)
            }
        } catch (_: FileNotFoundException) {
            // A decoder can always start without cached hints.
        }
        return page
    }

    private fun update(context: Context, ticket: Long, scope: ULong, stableSeconds: Long) {
        if (!allowed(ticket)) return
        worker.execute {
            if (!allowed(ticket)) return@execute
            try {
                val cache = file(context)
                val page = read(cache)
                if (!allowed(ticket)) return@execute
                val original = if (stableSeconds == 0L) page.copyOf() else null
                val status = TVERustMediaBuffer.api.tve_rust_playback_history(
                    1, scope.toLong(), stableSeconds, page, SIZE.toLong(),
                )
                if (status != 0 || !allowed(ticket) || (original != null && original.contentEquals(page))) return@execute
                val stream = cache.startWrite()
                try {
                    stream.write(page)
                    if (allowed(ticket)) cache.finishWrite(stream) else cache.failWrite(stream)
                } catch (error: Exception) {
                    cache.failWrite(stream)
                    throw error
                }
            } catch (_: IOException) {
                // Cache eviction and write failures are independent of playback.
            } catch (_: RuntimeException) {
                // A restricted app environment may deny access to the cache directory.
            } catch (_: UnsatisfiedLinkError) {
                // Optional history symbol unavailable.
            }
        }
    }

    @Synchronized
    fun clear(context: Context) {
        generation++
        worker.execute {
            try {
                file(context).delete()
            } catch (_: RuntimeException) {
                // Best effort, like an OS cache purge.
            }
        }
    }
}
