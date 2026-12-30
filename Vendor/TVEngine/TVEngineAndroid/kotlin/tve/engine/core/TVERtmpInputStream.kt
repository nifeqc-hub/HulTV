package tve.engine.core

import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.URI

/**
 * Pure-Kotlin RTMP 1.0 / RTMPS (TLS) live playback client.
 * Performs C0/C1/C2 handshake, AMF0 connect/createStream/play, and emits a standard
 * FLV byte stream (header + audio/video tags) directly into TVEngine's native FLV demuxer.
 */
internal class TVERtmpInputStream private constructor(
    private val socket: Socket,
    private val input: CountingInputStream,
    private val output: OutputStream,
) : InputStream() {

    private class CountingInputStream(private val delegate: InputStream) : InputStream() {
        var totalRead: Long = 0L
        override fun read(): Int {
            val b = delegate.read()
            if (b >= 0) totalRead++
            return b
        }
        override fun read(b: ByteArray, off: Int, len: Int): Int {
            val n = delegate.read(b, off, len)
            if (n > 0) totalRead += n
            return n
        }
    }

    private data class ChunkState(
        var timestamp: Long = 0L,
        var timestampDelta: Long = 0L,
        var messageLength: Int = 0,
        var messageTypeId: Int = 0,
        var messageStreamId: Int = 0,
        var extendedTimestamp: Boolean = false,
        var buffer: ByteArray = ByteArray(0),
        var offset: Int = 0,
    )

    private data class RtmpMessage(
        val typeId: Int,
        val timestamp: Long,
        val streamId: Int,
        val payload: ByteArray,
    )

    private val chunkStates = HashMap<Int, ChunkState>()
    private var inChunkSize = 128
    private var outChunkSize = 4096
    private var windowAckSize = 2_500_000L
    private var lastAckSent = 0L
    private var mediaStreamId = 1

    private var flvHeaderEmitted = false
    private var playStarted = false
    private var pendingBuf = ByteArray(0)
    private var pendingPos = 0
    private var pendingLen = 0
    @Volatile private var closed = false

    companion object {
        private const val HANDSHAKE_SIZE = 1536
        private const val MAX_MESSAGE_BYTES = 8 * 1024 * 1024
        private const val MAX_RTMP_REDIRECTS = 3
        private const val MID_FRAME_TIMEOUT_MS = 4_000L
        private const val STANDARD_FLASH_VER = "FMLE/3.0 (compatible; TVEngine)"
        private val FLV_HEADER = byteArrayOf(
            0x46, 0x4C, 0x56, 0x01, // "FLV", version 1
            0x05,                   // flags: audio + video
            0x00, 0x00, 0x00, 0x09, // data offset = 9
            0x00, 0x00, 0x00, 0x00, // PreviousTagSize0 = 0
        )

        private class RedirectSignal(val target: URI) : RuntimeException()

        fun open(uri: URI, timeoutMs: Int, userAgent: String? = null): TVERtmpInputStream {
            var currentUri = uri
            for (hop in 0..MAX_RTMP_REDIRECTS) {
                val scheme = currentUri.scheme?.lowercase() ?: throw TVEDirectStreamException("rtmp-invalid-url")
                if (scheme != "rtmp" && scheme != "rtmps") throw TVEDirectStreamException("rtmp-invalid-url")
                val isTls = scheme == "rtmps"
                val host = currentUri.host ?: throw TVEDirectStreamException("rtmp-invalid-url")
                val port = if (currentUri.port > 0) currentUri.port else if (isTls) 443 else 1935
                val (app, tcUrl, streamName) = parseRtmpPath(currentUri, scheme, host, port)

                val sock = TVELiveProtocol.openTcpOrTlsSocket(host, port, isTls, timeoutMs)
                val stream = TVERtmpInputStream(
                    socket = sock,
                    input = CountingInputStream(BufferedInputStream(sock.getInputStream(), 65536)),
                    output = sock.getOutputStream(),
                )
                try {
                    stream.performHandshake()
                    stream.performPlaySequence(app, tcUrl, streamName, timeoutMs)
                    sock.soTimeout = 1000
                    return stream
                } catch (redirect: RedirectSignal) {
                    runCatching { stream.close() }
                    if (hop >= MAX_RTMP_REDIRECTS) throw TVEDirectStreamException("rtmp-rejected")
                    currentUri = redirect.target
                } catch (e: Throwable) {
                    runCatching { stream.close() }
                    throw e
                }
            }
            throw TVEDirectStreamException("rtmp-rejected")
        }

        internal fun parseRtmpPath(uri: URI, scheme: String, host: String, port: Int): Triple<String, String, String> {
            val rawPath = uri.rawPath.orEmpty().trimStart('/')
            val query = uri.rawQuery?.takeIf { it.isNotEmpty() }
            val segments = rawPath.split('/').filter { it.isNotEmpty() }
            if (segments.isEmpty()) throw TVEDirectStreamException("rtmp-invalid-url")
            val app: String
            val playPath: String
            if (segments.size == 1) {
                app = ""
                playPath = segments[0]
            } else {
                app = segments[0]
                playPath = segments.drop(1).joinToString("/")
            }
            val defaultPort = if (scheme == "rtmps") 443 else 1935
            val authority = if (port == defaultPort) host else "$host:$port"
            val tcUrl = if (app.isEmpty()) "$scheme://$authority" else "$scheme://$authority/$app"
            val streamName = if (query != null) "$playPath?$query" else playPath
            return Triple(app, tcUrl, streamName)
        }
    }

    override fun read(): Int {
        val one = ByteArray(1)
        val n = read(one, 0, 1)
        return if (n < 0) -1 else (one[0].toInt() and 0xFF)
    }

    override fun read(b: ByteArray, off: Int, len: Int): Int {
        if (len <= 0) return 0
        if (closed) return -1
        if (pendingPos < pendingLen) {
            val n = minOf(len, pendingLen - pendingPos)
            System.arraycopy(pendingBuf, pendingPos, b, off, n)
            pendingPos += n
            return n
        }
        if (!refillMedia()) return -1
        val n = minOf(len, pendingLen - pendingPos)
        System.arraycopy(pendingBuf, pendingPos, b, off, n)
        pendingPos += n
        return n
    }

    private fun performHandshake() {
        val c0c1 = ByteArray(1 + HANDSHAKE_SIZE)
        c0c1[0] = 0x03
        // Bytes 1..4 timestamp=0, 5..8 zero=0, 9..1536 pseudo-random payload
        for (i in 9 until c0c1.size) {
            c0c1[i] = ((i * 31 + 17) and 0xFF).toByte()
        }
        output.write(c0c1)
        output.flush()

        val s0 = readExactByte()
        if (s0 != 0x03) throw TVEDirectStreamException("rtmp-handshake")
        val s1 = ByteArray(HANDSHAKE_SIZE)
        readFully(s1)
        val s2 = ByteArray(HANDSHAKE_SIZE)
        readFully(s2)

        // C2 echoes S1 timestamp (0..3), time2=0 (4..7), and S1 random bytes (8..1535).
        val c2 = ByteArray(HANDSHAKE_SIZE)
        System.arraycopy(s1, 0, c2, 0, 4)
        System.arraycopy(s1, 8, c2, 8, HANDSHAKE_SIZE - 8)
        output.write(c2)
        output.flush()
    }

    private fun performPlaySequence(app: String, tcUrl: String, streamName: String, timeoutMs: Int) {
        val handshakeDeadlineNs = System.nanoTime() + timeoutMs.toLong().coerceAtLeast(1000L) * 1_000_000L
        // Advertise a larger outgoing chunk size (4096) for clean command framing.
        sendControlMessage(1, int32Bytes(outChunkSize))

        val connectBody = ByteArrayOutputStream(256)
        writeAmfString(connectBody, "connect")
        writeAmfNumber(connectBody, 1.0)
        connectBody.write(0x03) // Object start
        writeAmfPropString(connectBody, "app", app)
        writeAmfPropString(connectBody, "type", "nonprivate")
        writeAmfPropString(connectBody, "flashVer", STANDARD_FLASH_VER)
        writeAmfPropString(connectBody, "tcUrl", tcUrl)
        writeAmfPropBoolean(connectBody, "fpad", false)
        writeAmfPropNumber(connectBody, "capabilities", 239.0)
        writeAmfPropNumber(connectBody, "audioCodecs", 3191.0)
        writeAmfPropNumber(connectBody, "videoCodecs", 252.0)
        writeAmfPropNumber(connectBody, "videoFunction", 1.0)
        writeAmfPropNumber(connectBody, "objectEncoding", 0.0)
        // Enhanced RTMP video and audio capabilities
        writeAmfPropName(connectBody, "fourCcList")
        connectBody.write(0x0A) // Strict array
        val codecs = mutableListOf("hvc1", "avc1", "mp4a", ".mp3", "Opus", "ac-3", "ec-3")
        val types = runCatching {
            android.media.MediaCodecList(android.media.MediaCodecList.REGULAR_CODECS).codecInfos
                .filterNot { it.isEncoder }.flatMap { it.supportedTypes.asList() }.toSet()
        }.getOrDefault(emptySet())
        if ("video/av01" in types) codecs.add("av01")
        if ("video/x-vnd.on2.vp9" in types) codecs.add("vp09")
        writeInt32(connectBody, codecs.size)
        codecs.forEach { writeAmfString(connectBody, it) }
        connectBody.write(byteArrayOf(0x00, 0x00, 0x09)) // Object end
        sendRtmpMessage(csid = 3, typeId = 20, streamId = 0, payload = connectBody.toByteArray())

        var connected = false
        var createSent = false
        var playSent = false
        var controlIterations = 0
        while (!closed && controlIterations < 256) {
            if (System.nanoTime() >= handshakeDeadlineNs) throw SocketTimeoutException("rtmp-handshake-timeout")
            controlIterations++
            val msg = readMessage(allowBoundaryTimeout = false) ?: throw TVEDirectStreamException("rtmp-eof")
            if (handleProtocolMessage(msg)) continue
            when (msg.typeId) {
                20, 17 -> {
                    val values = decodeAmf0Command(msg.payload, isAmf3 = msg.typeId == 17)
                    val cmd = values.getOrNull(0) as? String ?: continue
                    val txId = (values.getOrNull(1) as? Double) ?: 0.0
                    when (cmd) {
                        "_result" -> {
                            if (!connected && txId == 1.0) {
                                connected = true
                                sendControlMessage(5, int32Bytes(windowAckSize.toInt()))
                                if (!createSent) {
                                    createSent = true
                                    val createBody = ByteArrayOutputStream(64)
                                    writeAmfString(createBody, "createStream")
                                    writeAmfNumber(createBody, 2.0)
                                    createBody.write(0x05) // Null
                                    sendRtmpMessage(csid = 3, typeId = 20, streamId = 0, payload = createBody.toByteArray())
                                }
                            } else if (connected && !playSent && txId == 2.0) {
                                mediaStreamId = (values.getOrNull(3) as? Double)?.toInt()?.takeIf { it > 0 } ?: 1
                                // User Control: SetBufferLength (event=3, streamId, bufferMs=3000)
                                val bufCtrl = ByteArrayOutputStream(10)
                                bufCtrl.write(0x00); bufCtrl.write(0x03)
                                writeInt32(bufCtrl, mediaStreamId)
                                writeInt32(bufCtrl, 3000)
                                sendControlMessage(4, bufCtrl.toByteArray())

                                val playBody = ByteArrayOutputStream(128)
                                writeAmfString(playBody, "play")
                                writeAmfNumber(playBody, 3.0)
                                playBody.write(0x05) // Null
                                writeAmfString(playBody, streamName)
                                writeAmfNumber(playBody, -2000.0) // Live or recorded
                                sendRtmpMessage(csid = 8, typeId = 20, streamId = mediaStreamId, payload = playBody.toByteArray())
                                playSent = true
                            }
                        }
                        "_error" -> {
                            maybeThrowRtmpRedirect(values.getOrNull(3))
                            throw TVEDirectStreamException("rtmp-rejected")
                        }
                        "onStatus" -> {
                            maybeThrowRtmpRedirect(values.getOrNull(3))
                            checkOnStatus(values.getOrNull(3))
                            if (playStarted) return
                        }
                        "_checkbw" -> {
                            if (txId > 0.0) {
                                val reply = ByteArrayOutputStream(32)
                                writeAmfString(reply, "_result")
                                writeAmfNumber(reply, txId)
                                reply.write(0x05)
                                sendRtmpMessage(csid = 3, typeId = 20, streamId = 0, payload = reply.toByteArray())
                            }
                        }
                    }
                }
                8, 9, 22 -> {
                    // Some servers start pushing media before/without an explicit NetStream.Play.Start.
                    enqueueMediaMessage(msg)
                    if (pendingPos < pendingLen) {
                        playStarted = true
                        return
                    }
                }
            }
        }
        if (!playStarted) throw TVEDirectStreamException("rtmp-handshake")
    }

    private fun maybeThrowRtmpRedirect(infoObj: Any?) {
        val map = infoObj as? Map<*, *> ?: return
        val ex = map["ex"] as? Map<*, *> ?: return
        val redirectUrl = (ex["redirect"] as? String)?.trim() ?: return
        val parsed = runCatching { TVELiveProtocol.validateUrl(redirectUrl) }.getOrNull() ?: return
        val scheme = parsed.scheme?.lowercase()
        if (scheme == "rtmp" || scheme == "rtmps") {
            throw RedirectSignal(parsed)
        }
    }

    private fun checkOnStatus(infoObj: Any?) {
        val map = infoObj as? Map<*, *> ?: return
        val code = map["code"] as? String ?: return
        when (code) {
            "NetStream.Play.StreamNotFound" -> throw TVEDirectStreamException("rtmp-not-found")
            "NetStream.Play.Failed",
            "NetStream.Failed",
            "NetConnection.Connect.Rejected",
            "NetConnection.Connect.Failed",
            "NetStream.Play.Unauthorized" -> throw TVEDirectStreamException("rtmp-rejected")
            "NetStream.Play.Start",
            "NetStream.Play.Reset" -> playStarted = true
        }
    }

    private fun refillMedia(): Boolean {
        while (!closed) {
            val msg = readMessage() ?: return false
            if (handleProtocolMessage(msg)) continue
            when (msg.typeId) {
                8, 9, 22 -> {
                    enqueueMediaMessage(msg)
                    if (pendingPos < pendingLen) return true
                }
                20, 17 -> {
                    val values = decodeAmf0Command(msg.payload, isAmf3 = msg.typeId == 17)
                    val cmd = values.getOrNull(0) as? String ?: continue
                    if (cmd == "onStatus") {
                        val map = values.getOrNull(3) as? Map<*, *>
                        val code = map?.get("code") as? String
                        if (code == "NetStream.Play.Stop" || code == "NetStream.Play.UnpublishNotify") {
                            return false
                        }
                        checkOnStatus(map)
                    }
                }
            }
        }
        return false
    }

    private fun handleProtocolMessage(msg: RtmpMessage): Boolean {
        maybeSendAck()
        return when (msg.typeId) {
            1 -> { // Set Chunk Size
                if (msg.payload.size >= 4) {
                    val size = readBeInt32(msg.payload, 0) and 0x7FFFFFFF
                    if (size in 1..16_777_216) inChunkSize = size
                }
                true
            }
            2 -> { // Abort Message
                if (msg.payload.size >= 4) {
                    val abortedCsid = readBeInt32(msg.payload, 0)
                    chunkStates[abortedCsid]?.let { it.offset = 0; it.buffer = ByteArray(0) }
                }
                true
            }
            3 -> true // Acknowledgement
            4 -> { // User Control Message
                if (msg.payload.size >= 2) {
                    val eventType = ((msg.payload[0].toInt() and 0xFF) shl 8) or (msg.payload[1].toInt() and 0xFF)
                    if (eventType == 6 && msg.payload.size >= 6) {
                        // PingRequest -> reply PingResponse (event 7) with same 4-byte timestamp
                        val pong = ByteArray(6)
                        pong[0] = 0x00; pong[1] = 0x07
                        System.arraycopy(msg.payload, 2, pong, 2, 4)
                        runCatching { sendControlMessage(4, pong) }
                    }
                }
                true
            }
            5 -> { // Window Acknowledgement Size
                if (msg.payload.size >= 4) {
                    val win = readBeInt32(msg.payload, 0).toLong() and 0xFFFFFFFFL
                    if (win > 0L) windowAckSize = win
                }
                true
            }
            6 -> { // Set Peer Bandwidth
                if (msg.payload.size >= 4) {
                    val win = readBeInt32(msg.payload, 0).toLong() and 0xFFFFFFFFL
                    if (win > 0L) {
                        windowAckSize = win
                        runCatching { sendControlMessage(5, int32Bytes(win.toInt())) }
                    }
                }
                true
            }
            else -> false
        }
    }

    private fun maybeSendAck() {
        val ackThreshold = (windowAckSize / 2L).coerceAtLeast(65_536L)
        if (input.totalRead - lastAckSent >= ackThreshold) {
            lastAckSent = input.totalRead
            runCatching { sendControlMessage(3, int32Bytes((input.totalRead and 0xFFFFFFFFL).toInt())) }
        }
    }

    private fun enqueueMediaMessage(msg: RtmpMessage) {
        val out = ByteArrayOutputStream(msg.payload.size + 64)
        if (!flvHeaderEmitted) {
            out.write(FLV_HEADER)
            flvHeaderEmitted = true
        }
        when (msg.typeId) {
            8, 9 -> {
                if (msg.payload.isNotEmpty()) {
                    writeFlvTag(out, msg.typeId, msg.timestamp, msg.payload, 0, msg.payload.size)
                }
            }
            22 -> {
                // Aggregate message: sequence of embedded FLV tags + 4-byte BackPointer
                val data = msg.payload
                var pos = 0
                var firstSubTs: Long? = null
                while (pos + 11 <= data.size) {
                    val subType = data[pos].toInt() and 0xFF
                    val subLen = ((data[pos + 1].toInt() and 0xFF) shl 16) or
                        ((data[pos + 2].toInt() and 0xFF) shl 8) or
                        (data[pos + 3].toInt() and 0xFF)
                    val subTsLower = ((data[pos + 4].toInt() and 0xFF) shl 16) or
                        ((data[pos + 5].toInt() and 0xFF) shl 8) or
                        (data[pos + 6].toInt() and 0xFF)
                    val subTsExt = data[pos + 7].toInt() and 0xFF
                    val subTs = ((subTsExt.toLong() shl 24) or subTsLower.toLong()) and 0xFFFFFFFFL
                    val bodyStart = pos + 11
                    val bodyEnd = bodyStart + subLen
                    if (bodyEnd > data.size) break
                    if (firstSubTs == null) firstSubTs = subTs
                    val adjustedTs = (msg.timestamp + (subTs - firstSubTs)).coerceAtLeast(0L)
                    if ((subType == 8 || subType == 9) && subLen > 0) {
                        writeFlvTag(out, subType, adjustedTs, data, bodyStart, subLen)
                    }
                    pos = bodyEnd + 4 // Skip BackPointer
                }
            }
        }
        val bytes = out.toByteArray()
        if (bytes.isNotEmpty()) {
            pendingBuf = bytes
            pendingPos = 0
            pendingLen = bytes.size
        }
    }

    private fun writeFlvTag(out: ByteArrayOutputStream, tagType: Int, timestamp: Long, data: ByteArray, off: Int, len: Int) {
        val ts = timestamp and 0xFFFFFFFFL
        out.write(tagType and 0x1F)
        out.write((len ushr 16) and 0xFF)
        out.write((len ushr 8) and 0xFF)
        out.write(len and 0xFF)
        out.write(((ts ushr 16) and 0xFFL).toInt())
        out.write(((ts ushr 8) and 0xFFL).toInt())
        out.write((ts and 0xFFL).toInt())
        out.write(((ts ushr 24) and 0xFFL).toInt())
        out.write(0); out.write(0); out.write(0) // StreamID = 0
        out.write(data, off, len)
        writeInt32(out, 11 + len)
    }

    private fun readMessage(allowBoundaryTimeout: Boolean = true): RtmpMessage? {
        while (!closed) {
            val first = try {
                input.read()
            } catch (timeout: SocketTimeoutException) {
                if (allowBoundaryTimeout) throw timeout
                throw timeout
            }
            if (first < 0) return null
            // Once the first byte of a chunk is consumed, never unwind SocketTimeoutException
            // mid-chunk (which would corrupt framing on the next transport read).
            val chunkDeadlineNs = if (allowBoundaryTimeout) {
                System.nanoTime() + MID_FRAME_TIMEOUT_MS * 1_000_000L
            } else null
            val fmt = (first ushr 6) and 0x03
            val csid = when (val low = first and 0x3F) {
                0 -> 64 + readExactByte(chunkDeadlineNs)
                1 -> 64 + readExactByte(chunkDeadlineNs) + (readExactByte(chunkDeadlineNs) shl 8)
                else -> low
            }
            val state = chunkStates.getOrPut(csid) { ChunkState() }
            when (fmt) {
                0 -> {
                    val ts = readBeUint24(chunkDeadlineNs)
                    val msgLen = readBeUint24(chunkDeadlineNs)
                    val typeId = readExactByte(chunkDeadlineNs)
                    val streamId = readLeInt32(chunkDeadlineNs)
                    val fullTs = if (ts == 0xFFFFFF) {
                        state.extendedTimestamp = true
                        readBeUint32(chunkDeadlineNs)
                    } else {
                        state.extendedTimestamp = false
                        ts.toLong()
                    }
                    state.timestamp = fullTs
                    state.timestampDelta = 0L
                    state.messageLength = msgLen
                    state.messageTypeId = typeId
                    state.messageStreamId = streamId
                    state.offset = 0
                }
                1 -> {
                    val delta = readBeUint24(chunkDeadlineNs)
                    val msgLen = readBeUint24(chunkDeadlineNs)
                    val typeId = readExactByte(chunkDeadlineNs)
                    val fullDelta = if (delta == 0xFFFFFF) {
                        state.extendedTimestamp = true
                        readBeUint32(chunkDeadlineNs)
                    } else {
                        state.extendedTimestamp = false
                        delta.toLong()
                    }
                    state.timestampDelta = fullDelta
                    state.timestamp = (state.timestamp + fullDelta) and 0xFFFFFFFFL
                    state.messageLength = msgLen
                    state.messageTypeId = typeId
                    state.offset = 0
                }
                2 -> {
                    val delta = readBeUint24(chunkDeadlineNs)
                    val fullDelta = if (delta == 0xFFFFFF) {
                        state.extendedTimestamp = true
                        readBeUint32(chunkDeadlineNs)
                    } else {
                        state.extendedTimestamp = false
                        delta.toLong()
                    }
                    state.timestampDelta = fullDelta
                    state.timestamp = (state.timestamp + fullDelta) and 0xFFFFFFFFL
                    state.offset = 0
                }
                3 -> {
                    if (state.offset == 0) {
                        if (state.extendedTimestamp) {
                            val ext = readBeUint32(chunkDeadlineNs)
                            if (state.timestampDelta != 0L) {
                                state.timestampDelta = ext
                                state.timestamp = (state.timestamp + ext) and 0xFFFFFFFFL
                            } else {
                                state.timestamp = ext
                            }
                        } else if (state.timestampDelta != 0L) {
                            state.timestamp = (state.timestamp + state.timestampDelta) and 0xFFFFFFFFL
                        }
                    } else if (state.extendedTimestamp) {
                        // Continuation chunk repeats the extended timestamp when present.
                        readBeUint32(chunkDeadlineNs)
                    }
                }
            }
            if (state.messageLength < 0 || state.messageLength > MAX_MESSAGE_BYTES) {
                throw TVEDirectStreamException("rtmp-protocol")
            }
            if (state.offset == 0) {
                state.buffer = ByteArray(state.messageLength)
            }
            val remaining = state.messageLength - state.offset
            val toRead = minOf(remaining, inChunkSize)
            if (toRead > 0) {
                readFully(state.buffer, state.offset, toRead, chunkDeadlineNs)
                state.offset += toRead
            }
            if (state.offset >= state.messageLength) {
                val done = RtmpMessage(
                    typeId = state.messageTypeId,
                    timestamp = state.timestamp,
                    streamId = state.messageStreamId,
                    payload = state.buffer,
                )
                state.offset = 0
                state.buffer = ByteArray(0)
                return done
            }
        }
        return null
    }

    private fun sendControlMessage(typeId: Int, payload: ByteArray) {
        sendRtmpMessage(csid = 2, typeId = typeId, streamId = 0, payload = payload)
    }

    private fun sendRtmpMessage(csid: Int, typeId: Int, streamId: Int, payload: ByteArray) {
        val out = ByteArrayOutputStream(payload.size + 32)
        // Format 0 header (11 bytes)
        out.write(csid and 0x3F)
        out.write(0); out.write(0); out.write(0) // timestamp = 0
        out.write((payload.size ushr 16) and 0xFF)
        out.write((payload.size ushr 8) and 0xFF)
        out.write(payload.size and 0xFF)
        out.write(typeId and 0xFF)
        // Stream ID little-endian
        out.write(streamId and 0xFF)
        out.write((streamId ushr 8) and 0xFF)
        out.write((streamId ushr 16) and 0xFF)
        out.write((streamId ushr 24) and 0xFF)

        var off = 0
        while (off < payload.size) {
            if (off > 0) {
                out.write(0xC0 or (csid and 0x3F)) // Format 3 continuation chunk
            }
            val chunk = minOf(outChunkSize, payload.size - off)
            out.write(payload, off, chunk)
            off += chunk
        }
        output.write(out.toByteArray())
        output.flush()
    }

    // ---- AMF0 Encoder & Decoder ----

    private fun writeAmfString(out: ByteArrayOutputStream, s: String) {
        val bytes = s.toByteArray(Charsets.UTF_8)
        out.write(0x02)
        out.write((bytes.size ushr 8) and 0xFF)
        out.write(bytes.size and 0xFF)
        out.write(bytes)
    }

    private fun writeAmfPropName(out: ByteArrayOutputStream, name: String) {
        val bytes = name.toByteArray(Charsets.UTF_8)
        out.write((bytes.size ushr 8) and 0xFF)
        out.write(bytes.size and 0xFF)
        out.write(bytes)
    }

    private fun writeAmfNumber(out: ByteArrayOutputStream, v: Double) {
        out.write(0x00)
        val bits = java.lang.Double.doubleToRawLongBits(v)
        for (shift in 56 downTo 0 step 8) {
            out.write(((bits ushr shift) and 0xFFL).toInt())
        }
    }

    private fun writeAmfPropString(out: ByteArrayOutputStream, key: String, value: String) {
        writeAmfPropName(out, key)
        writeAmfString(out, value)
    }

    private fun writeAmfPropNumber(out: ByteArrayOutputStream, key: String, value: Double) {
        writeAmfPropName(out, key)
        writeAmfNumber(out, value)
    }

    private fun writeAmfPropBoolean(out: ByteArrayOutputStream, key: String, value: Boolean) {
        writeAmfPropName(out, key)
        out.write(0x01)
        out.write(if (value) 1 else 0)
    }

    private fun decodeAmf0Command(payload: ByteArray, isAmf3: Boolean): List<Any?> {
        val pos = intArrayOf(if (isAmf3 && payload.isNotEmpty() && payload[0].toInt() == 0) 1 else 0)
        val result = ArrayList<Any?>(4)
        while (pos[0] < payload.size && result.size < 16) {
            result.add(readAmf0Value(payload, pos, 0))
        }
        return result
    }

    private fun readAmf0Value(data: ByteArray, pos: IntArray, depth: Int): Any? {
        if (pos[0] >= data.size || depth > 8) return null
        return when (data[pos[0]++].toInt() and 0xFF) {
            0x00 -> { // Number
                if (pos[0] + 8 > data.size) { pos[0] = data.size; return null }
                var bits = 0L
                for (i in 0 until 8) {
                    bits = (bits shl 8) or (data[pos[0]++].toLong() and 0xFFL)
                }
                java.lang.Double.longBitsToDouble(bits)
            }
            0x01 -> { // Boolean
                if (pos[0] >= data.size) return null
                data[pos[0]++].toInt() != 0
            }
            0x02 -> readAmf0ShortString(data, pos)
            0x03 -> readAmf0Object(data, pos, depth + 1)
            0x05, 0x06 -> null // Null / Undefined
            0x08 -> { // ECMA Array
                if (pos[0] + 4 > data.size) { pos[0] = data.size; return null }
                pos[0] += 4
                readAmf0Object(data, pos, depth + 1)
            }
            0x0A -> { // Strict Array
                if (pos[0] + 4 > data.size) { pos[0] = data.size; return null }
                val count = readBeInt32(data, pos[0]).coerceIn(0, 1024)
                pos[0] += 4
                val list = ArrayList<Any?>(count)
                for (i in 0 until count) {
                    if (pos[0] >= data.size) break
                    list.add(readAmf0Value(data, pos, depth + 1))
                }
                list
            }
            0x0B -> { // Date (8-byte double + 2-byte timezone)
                pos[0] = minOf(data.size, pos[0] + 10)
                null
            }
            0x0C -> { // Long String
                if (pos[0] + 4 > data.size) { pos[0] = data.size; return null }
                val len = readBeInt32(data, pos[0]).coerceAtLeast(0)
                pos[0] += 4
                val end = minOf(data.size, pos[0] + len)
                val s = String(data, pos[0], end - pos[0], Charsets.UTF_8)
                pos[0] = end
                s
            }
            else -> {
                pos[0] = data.size
                null
            }
        }
    }

    private fun readAmf0ShortString(data: ByteArray, pos: IntArray): String {
        if (pos[0] + 2 > data.size) { pos[0] = data.size; return "" }
        val len = ((data[pos[0]].toInt() and 0xFF) shl 8) or (data[pos[0] + 1].toInt() and 0xFF)
        pos[0] += 2
        val end = minOf(data.size, pos[0] + len)
        val s = String(data, pos[0], end - pos[0], Charsets.UTF_8)
        pos[0] = end
        return s
    }

    private fun readAmf0Object(data: ByteArray, pos: IntArray, depth: Int): Map<String, Any?> {
        val map = LinkedHashMap<String, Any?>()
        while (pos[0] + 3 <= data.size) {
            if (data[pos[0]].toInt() == 0 && data[pos[0] + 1].toInt() == 0 && data[pos[0] + 2].toInt() == 9) {
                pos[0] += 3
                break
            }
            val key = readAmf0ShortString(data, pos)
            if (pos[0] >= data.size) break
            val value = readAmf0Value(data, pos, depth + 1)
            map[key] = value
        }
        return map
    }

    // ---- Low-level Binary I/O ----

    private fun readExactByte(midFrameDeadlineNs: Long? = null): Int {
        while (true) {
            if (closed) throw IOException("rtmp-closed")
            try {
                val b = input.read()
                if (b < 0) throw EOFException("rtmp-eof")
                return b
            } catch (timeout: SocketTimeoutException) {
                if (midFrameDeadlineNs == null) throw timeout
                if (System.nanoTime() >= midFrameDeadlineNs) {
                    close()
                    throw TVEDirectStreamException("rtmp-stalled")
                }
            }
        }
    }

    private fun readFully(buf: ByteArray, off: Int = 0, len: Int = buf.size, midFrameDeadlineNs: Long? = null) {
        var pos = off
        val end = off + len
        while (pos < end) {
            if (closed) throw IOException("rtmp-closed")
            try {
                val n = input.read(buf, pos, end - pos)
                if (n < 0) throw EOFException("rtmp-eof")
                pos += n
            } catch (timeout: SocketTimeoutException) {
                if (midFrameDeadlineNs == null) throw timeout
                if (System.nanoTime() >= midFrameDeadlineNs) {
                    close()
                    throw TVEDirectStreamException("rtmp-stalled")
                }
            }
        }
    }

    private fun readBeUint24(midFrameDeadlineNs: Long? = null): Int =
        (readExactByte(midFrameDeadlineNs) shl 16) or
            (readExactByte(midFrameDeadlineNs) shl 8) or
            readExactByte(midFrameDeadlineNs)

    private fun readBeUint32(midFrameDeadlineNs: Long? = null): Long =
        ((readExactByte(midFrameDeadlineNs).toLong() and 0xFFL) shl 24) or
            ((readExactByte(midFrameDeadlineNs).toLong() and 0xFFL) shl 16) or
            ((readExactByte(midFrameDeadlineNs).toLong() and 0xFFL) shl 8) or
            (readExactByte(midFrameDeadlineNs).toLong() and 0xFFL)

    private fun readLeInt32(midFrameDeadlineNs: Long? = null): Int =
        readExactByte(midFrameDeadlineNs) or
            (readExactByte(midFrameDeadlineNs) shl 8) or
            (readExactByte(midFrameDeadlineNs) shl 16) or
            (readExactByte(midFrameDeadlineNs) shl 24)

    private fun readBeInt32(buf: ByteArray, off: Int): Int =
        ((buf[off].toInt() and 0xFF) shl 24) or
            ((buf[off + 1].toInt() and 0xFF) shl 16) or
            ((buf[off + 2].toInt() and 0xFF) shl 8) or
            (buf[off + 3].toInt() and 0xFF)

    private fun int32Bytes(v: Int): ByteArray = byteArrayOf(
        ((v ushr 24) and 0xFF).toByte(),
        ((v ushr 16) and 0xFF).toByte(),
        ((v ushr 8) and 0xFF).toByte(),
        (v and 0xFF).toByte(),
    )

    private fun writeInt32(out: ByteArrayOutputStream, v: Int) {
        out.write((v ushr 24) and 0xFF)
        out.write((v ushr 16) and 0xFF)
        out.write((v ushr 8) and 0xFF)
        out.write(v and 0xFF)
    }

    override fun close() {
        if (closed) return
        closed = true
        runCatching { socket.close() }
    }
}
