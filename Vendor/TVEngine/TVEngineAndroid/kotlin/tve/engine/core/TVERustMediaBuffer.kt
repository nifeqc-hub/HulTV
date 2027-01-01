package tve.engine.core

import com.sun.jna.Library
import com.sun.jna.Memory
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.ptr.IntByReference
import com.sun.jna.ptr.LongByReference
import tve.rust.v0.ScopeKey

/**
 * Full narrow C resource ABI bridge for Kotlin/Android hosts.
 * Uses the same native library basename ("tve_owned_core") as the generated UniFFI loader.
 */
object TVERustMediaBuffer {
    private const val ABI_MAJOR = 1
    private const val SCOPE_KEY_BYTES = 64
    private const val VIEW_BYTES = 32
    private const val DESCRIPTOR_BYTES = 64L

    private class Descriptor {
        val memory = Memory(DESCRIPTOR_BYTES)
        var inUse = false
    }

    private val inputDescriptor = ThreadLocal<Descriptor>()

    private inline fun <T> withInputDescriptor(action: (Memory) -> T): T {
        val descriptor = inputDescriptor.get() ?: Descriptor().also(inputDescriptor::set)
        // Keep recursive calls independent. The cached block lives with the input worker.
        if (descriptor.inUse) return Memory(DESCRIPTOR_BYTES).use(action)
        descriptor.inUse = true
        try {
            return action(descriptor.memory)
        } finally {
            descriptor.inUse = false
        }
    }

    interface API : Library {
        fun tve_rust_split_startup_plan(abi: Int, scope: Long, request: Long, out: ByteArray, capacity: Long): Int
        fun tve_rust_ts_prefix_bytes(abi: Int, scope: Long, request: Long, total: Long, out: LongByReference): Int
        fun tve_rust_startup_ts_url(abi: Int, scope: Long, request: Long, out: ByteArray, capacity: Long): Int
        fun tve_rust_note_cached_ts_tail(abi: Int, scope: Long, total: Long): Int
        fun tve_rust_cached_ts_tail_deadline(abi: Int, scope: Long, request: Long, out: LongByReference): Int
        fun tve_rust_subtitle_source(abi: Int, scope: Long, out: ByteArray, capacity: Long): Int
        fun tve_rust_audio_tracks(abi: Int, scope: Long, out: ByteArray, capacity: Long): Int
        fun tve_rust_select_audio_track(abi: Int, scope: Long, index: Int): Int
        fun tve_rust_discard_decoded_video(abi: Int, scope: Long, token: Long): Int
        fun tve_rust_frame_source(abi: Int, scope: Long, token: Long, out: LongArray, length: Long): Int
        fun tve_rust_translation_preroll(abi: Int, scope: Long, deadline: Long): Int
        fun tve_rust_recognition_window(abi: Int, scope: Long, millis: Int): Int
        fun tve_rust_final_drain(abi: Int, scope: Long, out: LongByReference): Int
        fun tve_rust_abr_deadline(abi: Int, scope: Long, request: Long, out: LongByReference): Int
        fun tve_rust_abr_probe(abi: Int, scope: Long, request: Long, action: Int): Int
        fun tve_rust_ts_retry(abi: Int, scope: Long, request: Long, action: Int, out: LongByReference): Int
        fun tve_rust_playback_history(abi: Int, scope: Long, stable: Long, page: ByteArray, length: Long): Int
        fun tve_rust_resource_abi(out: IntByReference): Int
        fun tve_rust_clock_now_ns(out: LongByReference): Int
        fun tve_rust_buffer_create(abi: Int, scope: Long, capacity: Long, now: Long, out: LongByReference): Int
        fun tve_rust_buffer_append(abi: Int, buffer: Long, data: ByteArray, length: Long, now: Long): Int
        fun tve_rust_buffer_live_hint(abi: Int, buffer: Long, out: LongByReference): Int
        fun tve_rust_local_index(abi: Int, scope: Long, request: Long, fd: Int, target: Long, offset: LongByReference): Int
        fun tve_rust_local_seekable(abi: Int, scope: Long, anchor: LongByReference): Int
        fun tve_rust_media_duration_ms(abi: Int, scope: Long, outMs: LongByReference): Int
        fun tve_rust_media_seek_ms(abi: Int, scope: Long, targetMs: Long, outByteOffset: LongByReference): Int
        fun tve_rust_buffer_seal(abi: Int, buffer: Long, length: Long, now: Long): Int
        fun tve_rust_buffer_lease(abi: Int, buffer: Long, offset: Long, length: Long, now: Long, out: LongByReference): Int
        fun tve_rust_buffer_release(abi: Int, buffer: Long): Int
        fun tve_rust_lease_clone(abi: Int, lease: Long, now: Long, out: LongByReference): Int
        fun tve_rust_lease_view(abi: Int, lease: Long, view: Pointer): Int
        fun tve_rust_lease_release(abi: Int, lease: Long): Int
        fun tve_rust_host_lease_return(abi: Int, lease: Long, kind: Int): Int
        fun tve_rust_media_block_admit(
            abi: Int,
            scope: Long,
            key: Pointer,
            keySize: Int,
            token: Long,
            lease: Long,
            charge: Int,
            now: Long,
        ): Int
        fun tve_rust_media_block_finish(
            abi: Int,
            scope: Long,
            key: Pointer,
            keySize: Int,
            token: Long,
            lease: Long,
            charge: Int,
            status: Int,
        ): Int
    }

    private class DirectAPI : API {
        init {
            Native.register(DirectAPI::class.java, "tve_owned_core")
        }

        external override fun tve_rust_split_startup_plan(abi: Int, scope: Long, request: Long, out: ByteArray, capacity: Long): Int
        external override fun tve_rust_ts_prefix_bytes(abi: Int, scope: Long, request: Long, total: Long, out: LongByReference): Int
        external override fun tve_rust_startup_ts_url(abi: Int, scope: Long, request: Long, out: ByteArray, capacity: Long): Int
        external override fun tve_rust_note_cached_ts_tail(abi: Int, scope: Long, total: Long): Int
        external override fun tve_rust_cached_ts_tail_deadline(abi: Int, scope: Long, request: Long, out: LongByReference): Int
        external override fun tve_rust_subtitle_source(abi: Int, scope: Long, out: ByteArray, capacity: Long): Int
        external override fun tve_rust_audio_tracks(abi: Int, scope: Long, out: ByteArray, capacity: Long): Int
        external override fun tve_rust_select_audio_track(abi: Int, scope: Long, index: Int): Int
        external override fun tve_rust_discard_decoded_video(abi: Int, scope: Long, token: Long): Int
        external override fun tve_rust_frame_source(abi: Int, scope: Long, token: Long, out: LongArray, length: Long): Int
        external override fun tve_rust_translation_preroll(abi: Int, scope: Long, deadline: Long): Int
        external override fun tve_rust_recognition_window(abi: Int, scope: Long, millis: Int): Int
        external override fun tve_rust_final_drain(abi: Int, scope: Long, out: LongByReference): Int
        external override fun tve_rust_abr_deadline(abi: Int, scope: Long, request: Long, out: LongByReference): Int
        external override fun tve_rust_abr_probe(abi: Int, scope: Long, request: Long, action: Int): Int
        external override fun tve_rust_ts_retry(abi: Int, scope: Long, request: Long, action: Int, out: LongByReference): Int
        external override fun tve_rust_playback_history(abi: Int, scope: Long, stable: Long, page: ByteArray, length: Long): Int
        external override fun tve_rust_resource_abi(out: IntByReference): Int
        external override fun tve_rust_clock_now_ns(out: LongByReference): Int
        external override fun tve_rust_buffer_create(abi: Int, scope: Long, capacity: Long, now: Long, out: LongByReference): Int
        external override fun tve_rust_buffer_append(abi: Int, buffer: Long, data: ByteArray, length: Long, now: Long): Int
        external override fun tve_rust_buffer_live_hint(abi: Int, buffer: Long, out: LongByReference): Int
        external override fun tve_rust_local_index(abi: Int, scope: Long, request: Long, fd: Int, target: Long, offset: LongByReference): Int
        external override fun tve_rust_local_seekable(abi: Int, scope: Long, anchor: LongByReference): Int
        external override fun tve_rust_media_duration_ms(abi: Int, scope: Long, outMs: LongByReference): Int
        external override fun tve_rust_media_seek_ms(abi: Int, scope: Long, targetMs: Long, outByteOffset: LongByReference): Int
        external override fun tve_rust_buffer_seal(abi: Int, buffer: Long, length: Long, now: Long): Int
        external override fun tve_rust_buffer_lease(abi: Int, buffer: Long, offset: Long, length: Long, now: Long, out: LongByReference): Int
        external override fun tve_rust_buffer_release(abi: Int, buffer: Long): Int
        external override fun tve_rust_lease_clone(abi: Int, lease: Long, now: Long, out: LongByReference): Int
        external override fun tve_rust_lease_view(abi: Int, lease: Long, view: Pointer): Int
        external override fun tve_rust_lease_release(abi: Int, lease: Long): Int
        external override fun tve_rust_host_lease_return(abi: Int, lease: Long, kind: Int): Int
        external override fun tve_rust_media_block_admit(
            abi: Int,
            scope: Long,
            key: Pointer,
            keySize: Int,
            token: Long,
            lease: Long,
            charge: Int,
            now: Long,
        ): Int
        external override fun tve_rust_media_block_finish(
            abi: Int,
            scope: Long,
            key: Pointer,
            keySize: Int,
            token: Long,
            lease: Long,
            charge: Int,
            status: Int,
        ): Int
    }

    val api: API by lazy { DirectAPI() }

    private fun checked(status: Int) {
        if (status != 0) throw TVERustMediaFailure.Status(status)
    }

    fun major(): UInt {
        val out = IntByReference()
        checked(api.tve_rust_resource_abi(out))
        return out.value.toUInt()
    }

    fun nowNs(): ULong {
        val out = LongByReference()
        checked(api.tve_rust_clock_now_ns(out))
        return out.value.toULong()
    }

    fun create(scope: ULong, capacity: ULong, now: ULong): ULong {
        val out = LongByReference()
        checked(api.tve_rust_buffer_create(ABI_MAJOR, scope.toLong(), capacity.toLong(), now.toLong(), out))
        return out.value.toULong()
    }

    fun liveHint(buffer: ULong): Long {
        val out = LongByReference()
        checked(api.tve_rust_buffer_live_hint(ABI_MAJOR, buffer.toLong(), out))
        return out.value
    }

    fun mediaDurationMs(scope: ULong): ULong {
        val out = LongByReference()
        val status = api.tve_rust_media_duration_ms(ABI_MAJOR, scope.toLong(), out)
        return if (status == 0 && out.value > 0L) out.value.toULong() else 0uL
    }

    fun mediaSeekMs(scope: ULong, targetMs: ULong): ULong? {
        val out = LongByReference()
        val status = api.tve_rust_media_seek_ms(ABI_MAJOR, scope.toLong(), targetMs.toLong(), out)
        return if (status == 0) out.value.toULong() else null
    }

    fun tsPrefixBytes(scope: ULong, request: ULong, total: ULong): ULong {
        val out = LongByReference()
        val status = api.tve_rust_ts_prefix_bytes(ABI_MAJOR, scope.toLong(), request.toLong(), total.toLong(), out)
        return if (status == 0 && out.value > 0L) out.value.toULong() else 0uL
    }

    fun startupTsUrl(scope: ULong, request: ULong): String? {
        val buf = ByteArray(8193)
        val status = api.tve_rust_startup_ts_url(ABI_MAJOR, scope.toLong(), request.toLong(), buf, buf.size.toLong())
        if (status != 0) return null
        val end = buf.indexOf(0.toByte()).let { if (it < 0) buf.size else it }
        return if (end > 0) String(buf, 0, end, Charsets.UTF_8) else null
    }

    fun splitStartupPlan(scope: ULong, request: ULong): String? {
        val buf = ByteArray(32 * 1024)
        val status = api.tve_rust_split_startup_plan(ABI_MAJOR, scope.toLong(), request.toLong(), buf, buf.size.toLong())
        if (status != 0) return null
        val end = buf.indexOf(0.toByte()).let { if (it < 0) buf.size else it }
        return if (end > 0) String(buf, 0, end, Charsets.UTF_8) else null
    }

    fun noteCachedTsTail(scope: ULong, total: ULong) {
        api.tve_rust_note_cached_ts_tail(ABI_MAJOR, scope.toLong(), total.toLong())
    }

    fun cachedTsTailDeadline(scope: ULong, request: ULong): ULong? {
        val out = LongByReference()
        val status = api.tve_rust_cached_ts_tail_deadline(ABI_MAJOR, scope.toLong(), request.toLong(), out)
        return if (status == 0) out.value.toULong() else null
    }

    fun append(buffer: ULong, bytes: ByteArray, length: Int, now: ULong): Int {
        require(length in 0..bytes.size)
        if (length == 0) return 0
        // The synchronous ABI consumes exactly length bytes before the next read.
        return api.tve_rust_buffer_append(ABI_MAJOR, buffer.toLong(), bytes, length.toLong(), now.toLong())
    }

    fun seal(buffer: ULong, length: ULong, now: ULong): Int =
        api.tve_rust_buffer_seal(ABI_MAJOR, buffer.toLong(), length.toLong(), now.toLong())

    fun releaseBuffer(buffer: ULong): Int =
        api.tve_rust_buffer_release(ABI_MAJOR, buffer.toLong())

    fun hostLeaseReturn(lease: ULong, kind: Int): Int =
        api.tve_rust_host_lease_return(ABI_MAJOR, lease.toLong(), kind)

    /**
     * Copies the full encoded AU payload from a Rust lease into a JVM ByteArray (ready to feed
     * into MediaCodec input ByteBuffer), then immediately returns the host lease via `kind=1`
     * and records `media_block_admit`/`media_block_finish` accounting so Rust physical accounting
     * stays exact on every path.
     */
    fun copyPayloadAndReleaseLease(
        scopeHandle: ULong,
        key: ScopeKey,
        token: ULong,
        lease: ULong,
        nowNs: ULong,
        onAdmitted: () -> Unit,
    ): ByteArray = copyPayloadIntoAndReleaseLease(
        scopeHandle, key, token, lease, nowNs, onAdmitted,
    ) { ByteArray(it) }.first

    /**
     * Zero-allocation variant that reads directly into a caller-provided reusable buffer.
     * Returns (buffer, byteLength).
     */
    fun copyPayloadIntoAndReleaseLease(
        scopeHandle: ULong,
        key: ScopeKey,
        token: ULong,
        lease: ULong,
        nowNs: ULong,
        onAdmitted: () -> Unit,
        bufferProvider: (Int) -> ByteArray,
    ): Pair<ByteArray, Int> {
        // The view is a descriptor. Its payload is owned by the lease, not
        // the descriptor, so the same scratch space can then hold the key.
        var admitted = false
        try {
            withInputDescriptor { scratch ->
                scratch.setInt(0, ABI_MAJOR)
                scratch.setInt(4, VIEW_BYTES)
                checked(api.tve_rust_lease_view(ABI_MAJOR, lease.toLong(), scratch))
                val length = scratch.getLong(24)
                if (length !in 1L..Int.MAX_VALUE.toLong()) throw TVERustMediaFailure.Status(6)
                val data = scratch.getPointer(16) ?: throw TVERustMediaFailure.Status(6)
                val charge = 144 // Rust's native context charge, independent of payload size.
                writeScopeKey(scratch, key)
                checked(api.tve_rust_media_block_admit(
                    ABI_MAJOR, scopeHandle.toLong(), scratch, SCOPE_KEY_BYTES,
                    token.toLong(), lease.toLong(), charge, nowNs.toLong(),
                ))
                admitted = true
                var copied: ByteArray? = null
                val lenInt = length.toInt()
                var stepFailure: Throwable? = null
                try {
                    val dest = bufferProvider(lenInt)
                    data.read(0L, dest, 0, lenInt)
                    copied = dest
                    onAdmitted()
                } catch (error: Throwable) {
                    stepFailure = error
                }
                val returnStatus = hostLeaseReturn(lease, if (stepFailure == null) 1 else 2)
                val finishStatus = api.tve_rust_media_block_finish(
                    ABI_MAJOR, scopeHandle.toLong(), scratch, SCOPE_KEY_BYTES,
                    token.toLong(), lease.toLong(), charge, returnStatus,
                )
                if (stepFailure != null) throw stepFailure
                checked(if (finishStatus != 0) finishStatus else returnStatus)
                return copied!! to lenInt
            }
        } catch (error: Throwable) {
            // Before admission there is no block to finish. Release even if
            // allocation, reading the view or validating its extent failed.
            if (!admitted) {
                try {
                    checked(hostLeaseReturn(lease, 2))
                } catch (cleanup: Throwable) {
                    error.addSuppressed(cleanup)
                }
            }
            throw error
        }
    }

    private fun writeScopeKey(mem: Memory, key: ScopeKey) {
        mem.setLong(0, key.source.hi.toLong())
        mem.setLong(8, key.source.lo.toLong())
        mem.setLong(16, key.sourceGeneration.toLong())
        mem.setLong(24, key.request.hi.toLong())
        mem.setLong(32, key.request.lo.toLong())
        mem.setLong(40, key.hostGeneration.toLong())
        mem.setLong(48, key.clockDomain.hi.toLong())
        mem.setLong(56, key.clockDomain.lo.toLong())
    }
}
