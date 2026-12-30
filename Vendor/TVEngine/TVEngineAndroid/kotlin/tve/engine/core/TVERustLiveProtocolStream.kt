package tve.engine.core

import tve.rust.v0.CoreException
import tve.rust.v0.clockNowNs
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.MulticastSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.URI
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean

internal interface TVERustLiveProtocolStream {
    val streamUrl: String
    fun readWindow(targetBytes: Int, deadlineNs: ULong): ByteArray
    fun cancel()
}

internal object TVERustLiveProtocolFactory {
    fun isSupported(url: String): Boolean {
        val lower = url.lowercase()
        return lower.startsWith("udp://") || lower.startsWith("rtp://") || lower.startsWith("rtmp://")
    }

    fun open(url: String, deadlineNs: ULong): TVERustLiveProtocolStream {
        val lower = url.lowercase()
        if (lower.startsWith("udp://") || lower.startsWith("rtp://")) {
            return TVERustUdpRtpStream(url, isRtp = lower.startsWith("rtp://"))
        }
        if (lower.startsWith("rtmp://")) {
            return TVERustRtmpStream(url, deadlineNs)
        }
        throw CoreException.Unsupported()
    }
}

internal class TVERustUdpRtpStream(
    override val streamUrl: String,
    private val isRtp: Boolean,
) : TVERustLiveProtocolStream {
    private val cancelled = AtomicBoolean(false)
    private val socket: MulticastSocket
    private var multicastGroup: InetAddress? = null
    private val residual = ByteArrayOutputStream()

    init {
        val uri = URI(streamUrl)
        val host = uri.host ?: throw CoreException.InvalidIdentity()
        val port = uri.port
        if (port <= 0 || port > 65535) throw CoreException.InvalidIdentity()
        val ms = MulticastSocket(null)
        ms.reuseAddress = true
        ms.receiveBufferSize = 2 * 1024 * 1024
        ms.soTimeout = 250
        ms.bind(InetSocketAddress(port))
        val addr = InetAddress.getByName(host)
        if (addr.isMulticastAddress) {
            @Suppress("DEPRECATION")
            ms.joinGroup(addr)
            multicastGroup = addr
        }
        socket = ms
    }

    override fun cancel() {
        if (cancelled.compareAndSet(false, true)) {
            runCatching {
                @Suppress("DEPRECATION")
                multicastGroup?.let { socket.leaveGroup(it) }
            }
            runCatching { socket.close() }
        }
    }

    override fun readWindow(targetBytes: Int, deadlineNs: ULong): ByteArray {
        val pktBuf = ByteArray(65536)
        val dp = DatagramPacket(pktBuf, pktBuf.size)
        while (residual.size() < targetBytes) {
            if (cancelled.get()) throw CoreException.Revoked()
            if (clockNowNs() >= deadlineNs) throw CoreException.Expired()
            try {
                dp.length = pktBuf.size
                socket.receive(dp)
                val count = dp.length
                if (count <= 0) continue
                appendStripped(pktBuf, count)
            } catch (_: SocketTimeoutException) {
                continue
            } catch (e: Exception) {
                if (cancelled.get()) throw CoreException.Revoked()
                throw CoreException.HostFailure()
            }
        }
        val all = residual.toByteArray()
        val out = all.copyOfRange(0, targetBytes)
        residual.reset()
        if (all.size > targetBytes) {
            residual.write(all, targetBytes, all.size - targetBytes)
        }
        return out
    }

    private fun appendStripped(packet: ByteArray, count: Int) {
        val (offset, length) = TVEDirectStreamInputStream.extractTsPayload(packet, count, isRtp) ?: return
        residual.write(packet, offset, length)
    }
}

internal class TVERustRtmpStream(
    override val streamUrl: String,
    deadlineNs: ULong,
) : TVERustLiveProtocolStream {
    private val cancelled = AtomicBoolean(false)
    private val socket: Socket
    private val input: InputStream
    private val output: OutputStream
    private val outBuffer = ByteArrayOutputStream()
    private var inChunkSize = 128
    private var bytesReceived = 0L
    private var lastAckSent = 0L
    private var windowAckSize = 2_500_000L
    private val chunks = HashMap<Int, ChunkState>()

    private class ChunkState {
        var timestamp: Long = 0L
        var timestampDelta: Long = 0L
        var messageLength: Int = 0
        var messageTypeId: Int = 0
        var messageStreamId: Int = 0
        var hasExtendedTs: Boolean = false
        val payload = ByteArrayOutputStream()
    }

    private data class RtmpMessage(
        val typeId: Int,
        val timestamp: Long,
        val streamId: Int,
        val payload: ByteArray,
    )

    init {
        val uri = URI(streamUrl)
        val host = uri.host ?: throw CoreException.InvalidIdentity()
        val port = if (uri.port > 0) uri.port else 1935
        val rawPath = (uri.path ?: "").trim('/')
        val slash = rawPath.indexOf('/')
        if (slash <= 0 || slash >= rawPath.length - 1) throw CoreException.InvalidIdentity()
        val app = rawPath.substring(0, slash)
        var streamKey = rawPath.substring(slash + 1)
        if (!uri.rawQuery.isNullOrEmpty()) streamKey += "?${uri.rawQuery}"
        val tcUrl = "rtmp://$host:$port/$app"

        val s = Socket()
        s.soTimeout = 250
        s.connect(InetSocketAddress(host, port), 4000)
        socket = s
        input = s.getInputStream()
        output = s.getOutputStream()

        var ok = false
        try {
            performHandshake(deadlineNs)
            sendConnect(app, tcUrl)
            sendWindowAckSize(2_500_000)

            var createdStream = false
            var playSent = false
            while (!playSent) {
                if (clockNowNs() >= deadlineNs) throw CoreException.Expired()
                val msg = readMessage(deadlineNs)
                if (msg.typeId == 20) {
                    val name = readFirstAmf0String(msg.payload)
                    val txId = readAmf0NumberAt(msg.payload, 1)
                    if (name == "_result" && txId == 1.0 && !createdStream) {
                        createdStream = true
                        sendCreateStream()
                    } else if (name == "_result" && txId == 2.0) {
                        val sid = (readAmf0NumberAt(msg.payload, 3) ?: 1.0).toInt().coerceAtLeast(1)
                        sendPlay(sid, streamKey)
                        playSent = true
                    } else if (name == "_error") {
                        throw CoreException.HostFailure()
                    }
                } else if (msg.typeId == 8 || msg.typeId == 9 || msg.typeId == 22) {
                    if (outBuffer.size() == 0) {
                        outBuffer.write(byteArrayOf(0x46, 0x4C, 0x56, 0x01, 0x05, 0, 0, 0, 9, 0, 0, 0, 0))
                    }
                    emitFlvFromRtmp(msg)
                    playSent = true
                }
            }
            if (outBuffer.size() == 0) {
                outBuffer.write(byteArrayOf(0x46, 0x4C, 0x56, 0x01, 0x05, 0, 0, 0, 9, 0, 0, 0, 0))
            }
            ok = true
        } finally {
            if (!ok) cancel()
        }
    }

    override fun cancel() {
        if (cancelled.compareAndSet(false, true)) {
            runCatching { socket.close() }
        }
    }

    override fun readWindow(targetBytes: Int, deadlineNs: ULong): ByteArray {
        while (outBuffer.size() < targetBytes) {
            if (cancelled.get()) throw CoreException.Revoked()
            if (clockNowNs() >= deadlineNs) throw CoreException.Expired()
            val msg = readMessage(deadlineNs)
            if (msg.typeId == 8 || msg.typeId == 9 || msg.typeId == 22) {
                emitFlvFromRtmp(msg)
            }
        }
        val all = outBuffer.toByteArray()
        val out = all.copyOfRange(0, targetBytes)
        outBuffer.reset()
        if (all.size > targetBytes) {
            outBuffer.write(all, targetBytes, all.size - targetBytes)
        }
        return out
    }

    private fun emitFlvFromRtmp(msg: RtmpMessage) {
        if (msg.typeId == 22) {
            var pos = 0
            val b = msg.payload
            while (pos + 11 <= b.size) {
                val tagType = b[pos].toInt() and 0xFF
                val sz = ((b[pos + 1].toInt() and 0xFF) shl 16) or
                    ((b[pos + 2].toInt() and 0xFF) shl 8) or (b[pos + 3].toInt() and 0xFF)
                val total = 11 + sz + 4
                if (pos + total > b.size) break
                if (tagType == 8 || tagType == 9) outBuffer.write(b, pos, total)
                pos += total
            }
            return
        }
        val sz = msg.payload.size
        if (sz <= 0 || sz > 0x00FF_FFFF) return
        val ts = msg.timestamp
        val hdr = byteArrayOf(
            msg.typeId.toByte(),
            ((sz ushr 16) and 0xFF).toByte(),
            ((sz ushr 8) and 0xFF).toByte(),
            (sz and 0xFF).toByte(),
            ((ts ushr 16) and 0xFF).toByte(),
            ((ts ushr 8) and 0xFF).toByte(),
            (ts and 0xFF).toByte(),
            ((ts ushr 24) and 0xFF).toByte(),
            0, 0, 0,
        )
        outBuffer.write(hdr)
        outBuffer.write(msg.payload)
        val prev = 11 + sz
        outBuffer.write(byteArrayOf(
            ((prev ushr 24) and 0xFF).toByte(),
            ((prev ushr 16) and 0xFF).toByte(),
            ((prev ushr 8) and 0xFF).toByte(),
            (prev and 0xFF).toByte(),
        ))
    }

    private fun readExact(count: Int, deadlineNs: ULong): ByteArray {
        val out = ByteArray(count)
        var got = 0
        while (got < count) {
            if (cancelled.get()) throw CoreException.Revoked()
            if (clockNowNs() >= deadlineNs) throw CoreException.Expired()
            try {
                val n = input.read(out, got, count - got)
                if (n < 0) throw CoreException.Extent()
                got += n
            } catch (_: SocketTimeoutException) {
                continue
            } catch (e: CoreException) {
                throw e
            } catch (_: Exception) {
                if (cancelled.get()) throw CoreException.Revoked()
                throw CoreException.HostFailure()
            }
        }
        bytesReceived += count.toLong()
        if (windowAckSize > 0L && bytesReceived - lastAckSent >= windowAckSize) {
            lastAckSent = bytesReceived
            runCatching { sendAck(bytesReceived.toInt()) }
        }
        return out
    }

    private fun performHandshake(deadlineNs: ULong) {
        val c0c1 = ByteArray(1537)
        c0c1[0] = 0x03
        output.write(c0c1)
        output.flush()
        val s0 = readExact(1, deadlineNs)
        if (s0[0].toInt() != 0x03) throw CoreException.Unsupported()
        val s1 = readExact(1536, deadlineNs)
        readExact(1536, deadlineNs) // S2
        output.write(s1) // C2
        output.flush()
    }

    private fun sendChunk(csid: Int, typeId: Int, streamId: Int, payload: ByteArray) {
        val pkt = ByteArrayOutputStream()
        pkt.write(csid and 0x3F)
        pkt.write(byteArrayOf(0, 0, 0))
        val len = payload.size
        pkt.write(byteArrayOf(((len ushr 16) and 0xFF).toByte(), ((len ushr 8) and 0xFF).toByte(), (len and 0xFF).toByte()))
        pkt.write(typeId)
        pkt.write(byteArrayOf(
            (streamId and 0xFF).toByte(),
            ((streamId ushr 8) and 0xFF).toByte(),
            ((streamId ushr 16) and 0xFF).toByte(),
            ((streamId ushr 24) and 0xFF).toByte(),
        ))
        var offset = 0
        while (offset < len) {
            val take = minOf(128, len - offset)
            if (offset > 0) pkt.write(0xC0 or (csid and 0x3F))
            pkt.write(payload, offset, take)
            offset += take
        }
        output.write(pkt.toByteArray())
        output.flush()
    }

    private fun sendWindowAckSize(size: Int) {
        sendChunk(2, 5, 0, ByteBuffer.allocate(4).putInt(size).array())
    }

    private fun sendAck(seq: Int) {
        sendChunk(2, 3, 0, ByteBuffer.allocate(4).putInt(seq).array())
    }

    private fun sendPingResponse(pingPayload: ByteArray) {
        val body = ByteArray(6)
        body[0] = 0; body[1] = 7
        System.arraycopy(pingPayload, 0, body, 2, 4)
        sendChunk(2, 4, 0, body)
    }

    private fun sendConnect(app: String, tcUrl: String) {
        val b = ByteArrayOutputStream()
        amf0String(b, "connect")
        amf0Number(b, 1.0)
        b.write(0x03)
        amf0PropString(b, "app", app)
        amf0PropString(b, "flashVer", "FMLE/3.0")
        amf0PropString(b, "tcUrl", tcUrl)
        amf0PropBool(b, "fpad", false)
        amf0PropNumber(b, "capabilities", 15.0)
        amf0PropNumber(b, "audioCodecs", 3191.0)
        amf0PropNumber(b, "videoCodecs", 252.0)
        amf0PropNumber(b, "videoFunction", 1.0)
        b.write(byteArrayOf(0, 0, 9))
        sendChunk(3, 20, 0, b.toByteArray())
    }

    private fun sendCreateStream() {
        val b = ByteArrayOutputStream()
        amf0String(b, "createStream")
        amf0Number(b, 2.0)
        b.write(0x05)
        sendChunk(3, 20, 0, b.toByteArray())
    }

    private fun sendPlay(streamId: Int, streamName: String) {
        val b = ByteArrayOutputStream()
        amf0String(b, "play")
        amf0Number(b, 0.0)
        b.write(0x05)
        amf0String(b, streamName)
        amf0Number(b, -2000.0)
        sendChunk(8, 20, streamId, b.toByteArray())
    }

    private fun readMessage(deadlineNs: ULong): RtmpMessage {
        while (true) {
            val b0 = readExact(1, deadlineNs)[0].toInt() and 0xFF
            val fmt = (b0 ushr 6) and 0x03
            var csid = b0 and 0x3F
            if (csid == 0) {
                csid = (readExact(1, deadlineNs)[0].toInt() and 0xFF) + 64
            } else if (csid == 1) {
                val ext = readExact(2, deadlineNs)
                csid = (ext[0].toInt() and 0xFF) + (ext[1].toInt() and 0xFF) * 256 + 64
            }
            val state = chunks.getOrPut(csid) { ChunkState() }
            when (fmt) {
                0 -> {
                    val h = readExact(11, deadlineNs)
                    val ts = ((h[0].toLong() and 0xFF) shl 16) or ((h[1].toLong() and 0xFF) shl 8) or (h[2].toLong() and 0xFF)
                    state.messageLength = ((h[3].toInt() and 0xFF) shl 16) or ((h[4].toInt() and 0xFF) shl 8) or (h[5].toInt() and 0xFF)
                    state.messageTypeId = h[6].toInt() and 0xFF
                    state.messageStreamId = (h[7].toInt() and 0xFF) or ((h[8].toInt() and 0xFF) shl 8) or
                        ((h[9].toInt() and 0xFF) shl 16) or ((h[10].toInt() and 0xFF) shl 24)
                    state.hasExtendedTs = (ts == 0x00FF_FFFFL)
                    state.timestamp = if (state.hasExtendedTs) readU32BE(readExact(4, deadlineNs)) else ts
                    state.timestampDelta = 0L
                    state.payload.reset()
                }
                1 -> {
                    val h = readExact(7, deadlineNs)
                    val delta = ((h[0].toLong() and 0xFF) shl 16) or ((h[1].toLong() and 0xFF) shl 8) or (h[2].toLong() and 0xFF)
                    state.messageLength = ((h[3].toInt() and 0xFF) shl 16) or ((h[4].toInt() and 0xFF) shl 8) or (h[5].toInt() and 0xFF)
                    state.messageTypeId = h[6].toInt() and 0xFF
                    state.hasExtendedTs = (delta == 0x00FF_FFFFL)
                    state.timestampDelta = if (state.hasExtendedTs) readU32BE(readExact(4, deadlineNs)) else delta
                    state.timestamp = (state.timestamp + state.timestampDelta) and 0xFFFF_FFFFL
                    state.payload.reset()
                }
                2 -> {
                    val h = readExact(3, deadlineNs)
                    val delta = ((h[0].toLong() and 0xFF) shl 16) or ((h[1].toLong() and 0xFF) shl 8) or (h[2].toLong() and 0xFF)
                    state.hasExtendedTs = (delta == 0x00FF_FFFFL)
                    state.timestampDelta = if (state.hasExtendedTs) readU32BE(readExact(4, deadlineNs)) else delta
                    state.timestamp = (state.timestamp + state.timestampDelta) and 0xFFFF_FFFFL
                    state.payload.reset()
                }
                else -> {
                    if (state.payload.size() == 0) {
                        if (state.hasExtendedTs) readExact(4, deadlineNs)
                        state.timestamp = (state.timestamp + state.timestampDelta) and 0xFFFF_FFFFL
                    } else if (state.hasExtendedTs) {
                        readExact(4, deadlineNs)
                    }
                }
            }
            if (state.messageLength < 0 || state.messageLength > 8 * 1024 * 1024) throw CoreException.Budget()
            val remaining = state.messageLength - state.payload.size()
            val toRead = minOf(inChunkSize, remaining.coerceAtLeast(0))
            if (toRead > 0) state.payload.write(readExact(toRead, deadlineNs))
            if (state.payload.size() < state.messageLength) continue
            val payload = state.payload.toByteArray()
            state.payload.reset()

            if (state.messageTypeId == 1 && payload.size >= 4) {
                val sz = (readU32BE(payload) and 0x7FFF_FFFFL).toInt()
                if (sz in 1..(16 * 1024 * 1024)) inChunkSize = sz
                continue
            }
            if (state.messageTypeId == 5 && payload.size >= 4) {
                windowAckSize = readU32BE(payload)
                continue
            }
            if (state.messageTypeId == 4 && payload.size >= 6) {
                val ev = ((payload[0].toInt() and 0xFF) shl 8) or (payload[1].toInt() and 0xFF)
                if (ev == 6) runCatching { sendPingResponse(payload.copyOfRange(2, 6)) }
                continue
            }
            return RtmpMessage(state.messageTypeId, state.timestamp, state.messageStreamId, payload)
        }
    }

    private fun readU32BE(d: ByteArray): Long =
        ((d[0].toLong() and 0xFF) shl 24) or ((d[1].toLong() and 0xFF) shl 16) or
            ((d[2].toLong() and 0xFF) shl 8) or (d[3].toLong() and 0xFF)

    companion object {
        private fun amf0String(out: ByteArrayOutputStream, s: String) {
            val b = s.toByteArray(Charsets.UTF_8)
            out.write(0x02)
            out.write((b.size ushr 8) and 0xFF)
            out.write(b.size and 0xFF)
            out.write(b)
        }

        private fun amf0Number(out: ByteArrayOutputStream, v: Double) {
            out.write(0x00)
            out.write(ByteBuffer.allocate(8).putDouble(v).array())
        }

        private fun amf0PropKey(out: ByteArrayOutputStream, k: String) {
            val b = k.toByteArray(Charsets.UTF_8)
            out.write((b.size ushr 8) and 0xFF)
            out.write(b.size and 0xFF)
            out.write(b)
        }

        private fun amf0PropString(out: ByteArrayOutputStream, k: String, v: String) {
            amf0PropKey(out, k); amf0String(out, v)
        }

        private fun amf0PropNumber(out: ByteArrayOutputStream, k: String, v: Double) {
            amf0PropKey(out, k); amf0Number(out, v)
        }

        private fun amf0PropBool(out: ByteArrayOutputStream, k: String, v: Boolean) {
            amf0PropKey(out, k); out.write(0x01); out.write(if (v) 1 else 0)
        }

        private fun readFirstAmf0String(data: ByteArray): String? {
            if (data.size < 3 || (data[0].toInt() and 0xFF) != 0x02) return null
            val len = ((data[1].toInt() and 0xFF) shl 8) or (data[2].toInt() and 0xFF)
            if (3 + len > data.size) return null
            return String(data, 3, len, Charsets.UTF_8)
        }

        private fun readAmf0NumberAt(data: ByteArray, index: Int): Double? {
            var pos = 0
            var cur = 0
            while (pos < data.size) {
                val t = data[pos++].toInt() and 0xFF
                when (t) {
                    0x00 -> {
                        if (pos + 8 > data.size) return null
                        val v = ByteBuffer.wrap(data, pos, 8).double
                        pos += 8
                        if (cur == index) return v
                    }
                    0x01 -> pos += 1
                    0x02 -> {
                        if (pos + 2 > data.size) return null
                        val len = ((data[pos].toInt() and 0xFF) shl 8) or (data[pos + 1].toInt() and 0xFF)
                        pos += 2 + len
                    }
                    0x05, 0x06 -> {}
                    0x03 -> {
                        while (pos + 3 <= data.size) {
                            val klen = ((data[pos].toInt() and 0xFF) shl 8) or (data[pos + 1].toInt() and 0xFF)
                            if (klen == 0 && (data[pos + 2].toInt() and 0xFF) == 0x09) { pos += 3; break }
                            pos += 2 + klen
                            if (pos >= data.size) return null
                            val vt = data[pos++].toInt() and 0xFF
                            when (vt) {
                                0x00 -> pos += 8
                                0x01 -> pos += 1
                                0x02 -> {
                                    if (pos + 2 > data.size) return null
                                    val vl = ((data[pos].toInt() and 0xFF) shl 8) or (data[pos + 1].toInt() and 0xFF)
                                    pos += 2 + vl
                                }
                                0x05, 0x06 -> {}
                                else -> return null
                            }
                        }
                    }
                    else -> return null
                }
                cur += 1
            }
            return null
        }
    }
}
