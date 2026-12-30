package tve.engine.core

import java.io.BufferedInputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.MulticastSocket
import java.net.NetworkInterface
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.URI

/**
 * Direct-protocol live InputStream supporting:
 * - UDP / IGMP multicast & unicast MPEG-TS (`udp://`, `udp://@`, `igmp://`)
 * - RTP multicast & unicast MPEG-TS (`rtp://`, `rtp://@`, with auto-detection for raw TS vs RTP)
 * - RTSP & RTSPS (TLS) TCP interleaved (`rtsp://`, `rtsps://`, with redirects, SDP MP2T selection,
 *   server-assigned interleaved channels, Range fallback, Content-Length draining, keep-alive)
 * - RTMP & RTMPS (TLS) live FLV streams (`rtmp://`, `rtmps://`, delegated to TVERtmpInputStream)
 */
internal class TVEDirectStreamInputStream private constructor(
    private val initialUri: URI,
    private val mode: Mode,
    private val userAgent: String,
) : InputStream() {

    enum class Mode { UDP, RTP, RTSP, RTSPS, RTMP }

    companion object {
        private const val MAX_RTSP_REDIRECTS = 5
        private const val MID_FRAME_TIMEOUT_MS = 4_000L

        fun isDirectScheme(uri: URI): Boolean = TVELiveProtocol.isDirectScheme(uri)

        fun open(uri: URI, timeoutMs: Int, userAgent: String? = null): InputStream {
            val normalizedUri = URI(TVERequestHeaders.normalizeLiveUrl(uri.toString()))
            val scheme = normalizedUri.scheme?.lowercase()
                ?: throw TVEDirectStreamException("direct-invalid-url")
            if (scheme == "rtmp" || scheme == "rtmps") {
                return TVERtmpInputStream.open(normalizedUri, timeoutMs, userAgent)
            }
            val mode = when (scheme) {
                "udp", "igmp" -> Mode.UDP
                "rtp" -> Mode.RTP
                "rtsp" -> Mode.RTSP
                "rtsps" -> Mode.RTSPS
                else -> throw TVEDirectStreamException("direct-unsupported-scheme")
            }
            val ua = userAgent?.takeIf { it.isNotBlank() } ?: "TVEngine/1.0"
            val stream = TVEDirectStreamInputStream(normalizedUri, mode, ua)
            try {
                when (mode) {
                    Mode.UDP, Mode.RTP -> stream.openUdp(timeoutMs)
                    Mode.RTSP, Mode.RTSPS -> stream.openRtsp(timeoutMs)
                    Mode.RTMP -> error("unreachable")
                }
            } catch (e: Throwable) {
                runCatching { stream.close() }
                throw e
            }
            return stream
        }

        /** Extracts MPEG-TS payload from a UDP/RTP/interleaved packet, auto-detecting raw TS vs RTP. */
        internal fun extractTsPayload(data: ByteArray, length: Int, expectRtp: Boolean): Pair<Int, Int>? {
            if (length <= 0 || length > data.size) return null
            // A four-byte M2TS arrival timestamp can resemble an RTP header.
            fun prefixedTS(start: Int, size: Int): Boolean {
                if (size < 192 || data[start + 4] != 0x47.toByte() || data[start + 7].toInt() and 0x30 == 0) return false
                return (size % 192 == 0 && (size == 192 || data[start + 196] == 0x47.toByte())) ||
                    (size % 208 == 0 && (size == 208 || data[start + 212] == 0x47.toByte()))
            }
            if ((data[0] == 0x47.toByte() && length >= 188) || prefixedTS(0, length)) {
                return Pair(0, length)
            }
            // RFC 3550 RTP header: Version == 2, at least 12 bytes
            if (length >= 12 && ((data[0].toInt() ushr 6) and 0x03) == 2) {
                val padding = (data[0].toInt() and 0x20) != 0
                val hasExt = (data[0].toInt() and 0x10) != 0
                val csrcCount = data[0].toInt() and 0x0F
                var offset = 12 + csrcCount * 4
                if (offset > length) return null
                if (hasExt) {
                    if (offset + 4 > length) return null
                    val extWords = ((data[offset + 2].toInt() and 0xFF) shl 8) or (data[offset + 3].toInt() and 0xFF)
                    offset += 4 + extWords * 4
                }
                if (offset >= length) return null
                var end = length
                if (padding) {
                    val padLen = data[end - 1].toInt() and 0xFF
                    if (padLen == 0 || end - padLen < offset) return null
                    end -= padLen
                }
                val payloadLen = end - offset
                if (payloadLen > 0) {
                    // When scheme is udp://, only strip RTP header if payload actually looks like MPEG-TS (0x47)
                    if (expectRtp || data[offset] == 0x47.toByte() || prefixedTS(offset, payloadLen)) {
                        return Pair(offset, payloadLen)
                    }
                }
            }
            // Fallback for non-RTP raw UDP payloads or mid-stream unaligned raw TS
            return if (!expectRtp || data[0] == 0x47.toByte()) Pair(0, length) else null
        }

        internal fun parseInterleavedRtpChannel(transportHeader: String?): Int {
            if (transportHeader.isNullOrBlank()) return 0
            for (part in transportHeader.split(';')) {
                val trimmed = part.trim()
                if (trimmed.lowercase().startsWith("interleaved=")) {
                    val spec = trimmed.substringAfter('=').trim()
                    val first = spec.substringBefore('-').trim().toIntOrNull()
                    if (first != null && first in 0..255) return first
                }
            }
            return 0
        }
    }

    @Volatile private var closed = false

    // UDP / RTP state
    private var udpSocket: MulticastSocket? = null
    private var udpMulticastGroup: InetSocketAddress? = null
    private val joinedInterfaces = ArrayList<NetworkInterface>()
    private var legacyJoinedAddr: InetAddress? = null
    private val udpPacketBuf = ByteArray(65536)

    // RTSP / RTSPS state
    private var rtspSocket: Socket? = null
    private var rtspIn: BufferedInputStream? = null
    private var rtspOut: OutputStream? = null
    private var rtspSession: String? = null
    private var rtspControlUrl: String = ""
    private var rtspBaseUrl: String = ""
    private var rtspCSeq = 1
    private var rtspRtpChannel = 0
    private var rtspKeepAliveIntervalMs = 25_000L
    private var rtspLastKeepAliveMs = 0L
    private var rtspUseOptionsKeepAlive = false
    private var rtspFrameBuf = ByteArray(65536)

    // Pending output buffer
    private var pendingBuf = ByteArray(0)
    private var pendingPos = 0
    private var pendingLen = 0

    // ---- UDP / RTP ----

    private fun openUdp(timeoutMs: Int) {
        val host = initialUri.host ?: throw TVEDirectStreamException("udp-invalid-url")
        val port = initialUri.port
        if (port <= 0 || port > 65535) throw TVEDirectStreamException("udp-invalid-port")

        val addr = InetAddress.getByName(host)
        val sock = MulticastSocket(null)
        try {
            sock.reuseAddress = true
            runCatching { sock.receiveBufferSize = 2 * 1024 * 1024 }
            sock.soTimeout = timeoutMs.coerceIn(500, 1500)
            if (addr.isMulticastAddress) {
                try {
                    sock.bind(InetSocketAddress(addr, port))
                } catch (_: Throwable) {
                    sock.bind(InetSocketAddress(port))
                }
            } else {
                sock.bind(InetSocketAddress(port))
            }
            if (addr.isMulticastAddress) {
                val group = InetSocketAddress(addr, port)
                udpMulticastGroup = group
                val isV6 = addr is Inet6Address
                var joinedAny = false
                runCatching {
                    val ifaces = NetworkInterface.getNetworkInterfaces()
                    while (ifaces != null && ifaces.hasMoreElements()) {
                        val iface = ifaces.nextElement()
                        if (!iface.isUp || iface.isLoopback || !iface.supportsMulticast()) continue
                        val hasMatchingFamily = iface.inetAddresses.toList().any {
                            if (isV6) it is Inet6Address else it is Inet4Address
                        }
                        if (!hasMatchingFamily) continue
                        try {
                            sock.joinGroup(group, iface)
                            joinedInterfaces.add(iface)
                            joinedAny = true
                        } catch (_: Throwable) {
                        }
                    }
                }
                if (!joinedAny) {
                    @Suppress("DEPRECATION")
                    sock.joinGroup(addr)
                    legacyJoinedAddr = addr
                }
            }
            udpSocket = sock
        } catch (e: Throwable) {
            runCatching { sock.close() }
            throw e
        }
    }

    // ---- RTSP / RTSPS ----

    private fun connectRtspSocket(uri: URI, timeoutMs: Int): Socket {
        val scheme = uri.scheme?.lowercase() ?: "rtsp"
        val isTls = scheme == "rtsps"
        val host = uri.host ?: throw TVEDirectStreamException("rtsp-invalid-url")
        val port = if (uri.port > 0) uri.port else if (isTls) 322 else 554
        return TVELiveProtocol.openTcpOrTlsSocket(host, port, isTls, timeoutMs)
    }

    private fun openRtsp(timeoutMs: Int) {
        var currentUri = initialUri
        for (hop in 0..MAX_RTSP_REDIRECTS) {
            closeRtspSocketOnly()
            rtspSession = null
            rtspCSeq = 1
            rtspUseOptionsKeepAlive = false

            val sock = connectRtspSocket(currentUri, timeoutMs)
            rtspSocket = sock
            rtspIn = BufferedInputStream(sock.getInputStream(), 65536)
            rtspOut = sock.getOutputStream()
            rtspBaseUrl = currentUri.toString()

            // 1. OPTIONS (non-fatal if server returns 405/501)
            val optResp = sendRtspRequest("OPTIONS", rtspBaseUrl, emptyMap())
            if (isRtspRedirect(optResp.status)) {
                currentUri = resolveRtspRedirect(currentUri, optResp.location, hop)
                continue
            }
            if (optResp.status in 401..404) {
                throw TVEDirectStreamException("rtsp-${optResp.status}")
            }

            // 2. DESCRIBE (optional for SAT>IP servers like FRITZ!Box that accept direct SETUP)
            val descResp = sendRtspRequest("DESCRIBE", rtspBaseUrl, mapOf("Accept" to "application/sdp"))
            if (isRtspRedirect(descResp.status)) {
                currentUri = resolveRtspRedirect(currentUri, descResp.location, hop)
                continue
            }
            if (descResp.status == 200) {
                val effectiveBase = (descResp.contentBase ?: descResp.contentLocation ?: rtspBaseUrl).trim()
                rtspControlUrl = parseSdpControl(descResp.body, effectiveBase) ?: rtspBaseUrl
            } else if (descResp.status == 405 || descResp.status == 501) {
                rtspControlUrl = rtspBaseUrl
            } else {
                throw TVEDirectStreamException("rtsp-${descResp.status}")
            }

            // 3. SETUP with TCP interleaved transport
            val setupResp = sendRtspRequest(
                "SETUP",
                rtspControlUrl,
                mapOf("Transport" to "RTP/AVP/TCP;unicast;interleaved=0-1"),
            )
            if (isRtspRedirect(setupResp.status)) {
                currentUri = resolveRtspRedirect(currentUri, setupResp.location, hop)
                continue
            }
            if (setupResp.status != 200) {
                throw TVEDirectStreamException("rtsp-${setupResp.status}")
            }
            rtspSession = setupResp.session
            rtspRtpChannel = parseInterleavedRtpChannel(setupResp.transport)
            rtspKeepAliveIntervalMs = (setupResp.timeoutSec.coerceIn(10, 60) * 500L)

            // 4. PLAY (retry without Range header if live server rejects npt=0.000- with 457/455)
            val playHeaders = HashMap<String, String>()
            rtspSession?.let { playHeaders["Session"] = it }
            playHeaders["Range"] = "npt=0.000-"
            var playResp = sendRtspRequest("PLAY", rtspBaseUrl, playHeaders)
            if (playResp.status == 457 || playResp.status == 455) {
                playHeaders.remove("Range")
                playResp = sendRtspRequest("PLAY", rtspBaseUrl, playHeaders)
            }
            if (isRtspRedirect(playResp.status)) {
                currentUri = resolveRtspRedirect(currentUri, playResp.location, hop)
                continue
            }
            if (playResp.status != 200) {
                throw TVEDirectStreamException("rtsp-${playResp.status}")
            }
            rtspLastKeepAliveMs = System.currentTimeMillis()
            sock.soTimeout = 1000
            return
        }
        throw TVEDirectStreamException("rtsp-redirect-loop")
    }

    private fun isRtspRedirect(status: Int): Boolean =
        status == 301 || status == 302 || status == 303 || status == 307 || status == 308

    private fun resolveRtspRedirect(base: URI, location: String?, hop: Int): URI {
        if (hop >= MAX_RTSP_REDIRECTS || location.isNullOrBlank()) {
            throw TVEDirectStreamException("rtsp-redirect")
        }
        val next = TVEPlaybackHttp.redirect(base, location)
        val scheme = next.scheme?.lowercase()
        if ((scheme != "rtsp" && scheme != "rtsps") || next.host.isNullOrEmpty() || next.rawUserInfo != null) {
            throw TVEDirectStreamException("rtsp-redirect")
        }
        return next
    }

    // ---- InputStream read() ----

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
        val got = when (mode) {
            Mode.UDP, Mode.RTP -> refillUdp()
            Mode.RTSP, Mode.RTSPS -> refillRtsp()
            Mode.RTMP -> false
        }
        if (!got) return -1
        val n = minOf(len, pendingLen - pendingPos)
        System.arraycopy(pendingBuf, pendingPos, b, off, n)
        pendingPos += n
        return n
    }

    private fun refillUdp(): Boolean {
        val sock = udpSocket ?: return false
        val pkt = DatagramPacket(udpPacketBuf, udpPacketBuf.size)
        while (!closed) {
            try {
                sock.receive(pkt)
            } catch (timeout: SocketTimeoutException) {
                throw timeout
            } catch (_: IOException) {
                return false
            }
            val length = pkt.length
            if (length <= 0) continue
            if (setExtractedTs(udpPacketBuf, length, expectRtp = (mode == Mode.RTP))) {
                return true
            }
        }
        return false
    }

    private fun refillRtsp(): Boolean {
        val inp = rtspIn ?: return false
        while (!closed) {
            val nowMs = System.currentTimeMillis()
            if (nowMs - rtspLastKeepAliveMs >= rtspKeepAliveIntervalMs && rtspSession != null) {
                rtspLastKeepAliveMs = nowMs
                runCatching {
                    val method = if (rtspUseOptionsKeepAlive) "OPTIONS" else "GET_PARAMETER"
                    sendRtspRequestNoWait(method, rtspBaseUrl, mapOf("Session" to rtspSession!!))
                }
            }
            val first = try {
                inp.read()
            } catch (timeout: SocketTimeoutException) {
                throw timeout
            } catch (_: IOException) {
                return false
            }
            if (first < 0) return false
            if (first == 0x24) { // '$' RTSP interleaved frame
                val frameDeadline = System.nanoTime() + MID_FRAME_TIMEOUT_MS * 1_000_000L
                val ch = readExactByte(inp, frameDeadline)
                val hi = readExactByte(inp, frameDeadline)
                val lo = readExactByte(inp, frameDeadline)
                val frameLen = (hi shl 8) or lo
                if (frameLen > rtspFrameBuf.size) {
                    rtspFrameBuf = ByteArray(frameLen)
                }
                if (frameLen > 0) {
                    readFully(inp, rtspFrameBuf, frameLen, frameDeadline)
                }
                if (ch == rtspRtpChannel && frameLen > 0 && setExtractedTs(rtspFrameBuf, frameLen, expectRtp = true)) {
                    return true
                }
            } else {
                // Inline RTSP response (keep-alive reply) or server request (ANNOUNCE/SET_PARAMETER)
                val frameDeadline = System.nanoTime() + MID_FRAME_TIMEOUT_MS * 1_000_000L
                val status = drainRtspMessage(inp, first, frameDeadline)
                if (status == 451 || status == 501 || status == 405) {
                    rtspUseOptionsKeepAlive = true
                }
            }
        }
        return false
    }

    private fun setExtractedTs(data: ByteArray, length: Int, expectRtp: Boolean): Boolean {
        val extracted = extractTsPayload(data, length, expectRtp) ?: return false
        val (offset, payloadLen) = extracted
        if (pendingBuf.size < payloadLen) pendingBuf = ByteArray(payloadLen)
        System.arraycopy(data, offset, pendingBuf, 0, payloadLen)
        pendingPos = 0
        pendingLen = payloadLen
        return true
    }

    // ---- RTSP Protocol Helpers ----

    private data class RtspResponse(
        val status: Int,
        val session: String?,
        val timeoutSec: Int,
        val contentBase: String?,
        val contentLocation: String?,
        val location: String?,
        val transport: String?,
        val body: String,
    )

    private fun sendRtspRequestNoWait(method: String, url: String, headers: Map<String, String>) {
        val out = rtspOut ?: throw IOException("rtsp-closed")
        val sb = StringBuilder(256)
        sb.append(method).append(' ').append(url).append(" RTSP/1.0\r\n")
        sb.append("CSeq: ").append(rtspCSeq++).append("\r\n")
        sb.append("User-Agent: ").append(userAgent).append("\r\n")
        for ((k, v) in headers) {
            sb.append(k).append(": ").append(v).append("\r\n")
        }
        sb.append("\r\n")
        out.write(sb.toString().toByteArray(Charsets.UTF_8))
        out.flush()
    }

    private fun sendRtspRequest(method: String, url: String, headers: Map<String, String>): RtspResponse {
        sendRtspRequestNoWait(method, url, headers)
        val inp = rtspIn ?: throw IOException("rtsp-closed")
        // Skip any interleaved packets that may arrive before the RTSP response line
        val headerBuf = ByteArray(16384)
        var pos = 0
        while (true) {
            val b = inp.read()
            if (b < 0) throw EOFException("rtsp-eof")
            if (pos == 0 && b == 0x24) {
                readExactByte(inp) // ch
                val len = (readExactByte(inp) shl 8) or readExactByte(inp)
                if (len > 0) skipFully(inp, len)
                continue
            }
            if (pos >= headerBuf.size) throw TVEDirectStreamException("rtsp-header-overflow")
            headerBuf[pos++] = b.toByte()
            if (pos >= 4 &&
                headerBuf[pos - 4] == 13.toByte() && headerBuf[pos - 3] == 10.toByte() &&
                headerBuf[pos - 2] == 13.toByte() && headerBuf[pos - 1] == 10.toByte()
            ) {
                break
            }
        }
        val text = String(headerBuf, 0, pos, Charsets.UTF_8)
        val lines = text.split("\r\n")
        val parts = lines.firstOrNull()?.split(" ") ?: throw TVEDirectStreamException("rtsp-bad-status")
        val status = parts.getOrNull(1)?.toIntOrNull() ?: throw TVEDirectStreamException("rtsp-bad-status")
        var contentLength = 0
        var session: String? = null
        var timeoutSec = 60
        var contentBase: String? = null
        var contentLocation: String? = null
        var location: String? = null
        var transport: String? = null
        for (i in 1 until lines.size) {
            val line = lines[i]
            val colon = line.indexOf(':')
            if (colon <= 0) continue
            val key = line.substring(0, colon).trim().lowercase()
            val value = line.substring(colon + 1).trim()
            when (key) {
                "content-length" -> contentLength = value.toIntOrNull() ?: 0
                "content-base" -> contentBase = value
                "content-location" -> contentLocation = value
                "location" -> location = value
                "transport" -> transport = value
                "session" -> {
                    val segs = value.split(';')
                    session = segs.firstOrNull()?.trim()
                    for (s in segs.drop(1)) {
                        val t = s.trim().lowercase()
                        if (t.startsWith("timeout=")) {
                            t.substringAfter("timeout=").toIntOrNull()?.takeIf { it > 0 }?.let { timeoutSec = it }
                        }
                    }
                }
            }
        }
        val body = if (contentLength in 1..65536) {
            val bodyBytes = ByteArray(contentLength)
            readFully(inp, bodyBytes, contentLength)
            String(bodyBytes, Charsets.UTF_8)
        } else ""
        return RtspResponse(status, session, timeoutSec, contentBase, contentLocation, location, transport, body)
    }

    /** Drains an inline RTSP response or server request (headers + optional Content-Length body). Returns parsed status if response. */
    private fun drainRtspMessage(inp: InputStream, firstByte: Int, midFrameDeadlineNs: Long? = null): Int? {
        val header = ByteArray(4096)
        header[0] = firstByte.toByte()
        var total = 1
        while (total < header.size && !closed) {
            val b = readExactByte(inp, midFrameDeadlineNs)
            header[total++] = b.toByte()
            if (total >= 4 &&
                header[total - 4] == 13.toByte() && header[total - 3] == 10.toByte() &&
                header[total - 2] == 13.toByte() && header[total - 1] == 10.toByte()
            ) {
                break
            }
        }
        val text = String(header, 0, total, Charsets.UTF_8)
        val lines = text.split("\r\n")
        val firstLine = lines.firstOrNull().orEmpty()
        val status = if (firstLine.startsWith("RTSP/")) {
            firstLine.split(" ").getOrNull(1)?.toIntOrNull()
        } else null
        var contentLength = 0
        for (i in 1 until lines.size) {
            val colon = lines[i].indexOf(':')
            if (colon <= 0) continue
            if (lines[i].substring(0, colon).trim().equals("content-length", ignoreCase = true)) {
                contentLength = lines[i].substring(colon + 1).trim().toIntOrNull() ?: 0
            }
        }
        if (contentLength in 1..65536) {
            skipFully(inp, contentLength, midFrameDeadlineNs)
        }
        return status
    }

    private fun readExactByte(inp: InputStream, midFrameDeadlineNs: Long? = null): Int {
        while (true) {
            if (closed) throw IOException("rtsp-closed")
            try {
                val b = inp.read()
                if (b < 0) throw EOFException("rtsp-eof")
                return b
            } catch (timeout: SocketTimeoutException) {
                if (midFrameDeadlineNs == null) throw timeout
                if (System.nanoTime() >= midFrameDeadlineNs) {
                    close()
                    throw TVEDirectStreamException("rtsp-stalled")
                }
            }
        }
    }

    private fun readFully(inp: InputStream, buf: ByteArray, count: Int, midFrameDeadlineNs: Long? = null) {
        var offset = 0
        while (offset < count) {
            if (closed) throw IOException("rtsp-closed")
            try {
                val n = inp.read(buf, offset, count - offset)
                if (n < 0) throw EOFException("rtsp-eof")
                offset += n
            } catch (timeout: SocketTimeoutException) {
                if (midFrameDeadlineNs == null) throw timeout
                if (System.nanoTime() >= midFrameDeadlineNs) {
                    close()
                    throw TVEDirectStreamException("rtsp-stalled")
                }
            }
        }
    }

    private fun skipFully(inp: InputStream, count: Int, midFrameDeadlineNs: Long? = null) {
        var remaining = count
        val scratch = ByteArray(minOf(count, 4096))
        while (remaining > 0) {
            if (closed) throw IOException("rtsp-closed")
            try {
                val n = inp.read(scratch, 0, minOf(remaining, scratch.size))
                if (n < 0) throw EOFException("rtsp-eof")
                remaining -= n
            } catch (timeout: SocketTimeoutException) {
                if (midFrameDeadlineNs == null) throw timeout
                if (System.nanoTime() >= midFrameDeadlineNs) {
                    close()
                    throw TVEDirectStreamException("rtsp-stalled")
                }
            }
        }
    }

    private fun parseSdpControl(sdp: String, baseUrl: String): String? {
        var inMedia = false
        var currentMediaIsMp2t = false
        var currentMediaControl: String? = null
        var mp2tControl: String? = null
        var firstMediaControl: String? = null
        var sessionFallback: String? = null

        fun commitMediaSection() {
            val ctrl = currentMediaControl ?: return
            if (currentMediaIsMp2t && mp2tControl == null) mp2tControl = ctrl
            if (firstMediaControl == null) firstMediaControl = ctrl
        }

        for (rawLine in sdp.split('\n')) {
            val line = rawLine.trim()
            if (line.startsWith("m=")) {
                commitMediaSection()
                inMedia = true
                currentMediaControl = null
                // RFC 3551 payload type 33 = MP2T
                val tokens = line.substring(2).trim().split(Regex("\\s+"))
                currentMediaIsMp2t = tokens.drop(3).any { it == "33" }
            } else if (inMedia && line.startsWith("a=rtpmap:", ignoreCase = true)) {
                if (line.contains("MP2T", ignoreCase = true)) {
                    currentMediaIsMp2t = true
                }
            } else if (line.startsWith("a=control:")) {
                val resolved = TVELiveProtocol.resolveSdpControlUrl(baseUrl, line.substring("a=control:".length)) ?: continue
                if (inMedia) {
                    currentMediaControl = resolved
                } else {
                    sessionFallback = resolved
                }
            }
        }
        commitMediaSection()
        return mp2tControl ?: firstMediaControl ?: sessionFallback
    }

    private fun closeRtspSocketOnly() {
        val sess = rtspSession
        val rSock = rtspSocket
        if (sess != null && rSock != null && !rSock.isClosed) {
            runCatching { sendRtspRequestNoWait("TEARDOWN", rtspBaseUrl, mapOf("Session" to sess)) }
        }
        runCatching { rSock?.close() }
        rtspSocket = null
        rtspIn = null
        rtspOut = null
    }

    override fun close() {
        if (closed) return
        closed = true
        closeRtspSocketOnly()
        val uSock = udpSocket
        if (uSock != null) {
            val group = udpMulticastGroup
            if (group != null) {
                for (iface in joinedInterfaces) {
                    runCatching { uSock.leaveGroup(group, iface) }
                }
            }
            joinedInterfaces.clear()
            legacyJoinedAddr?.let { addr ->
                @Suppress("DEPRECATION")
                runCatching { uSock.leaveGroup(addr) }
            }
            legacyJoinedAddr = null
            runCatching { uSock.close() }
        }
        udpSocket = null
    }
}
