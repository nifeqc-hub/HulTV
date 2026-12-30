package local.beck.iptv

import com.sun.net.httpserver.HttpServer
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.SocketTimeoutException
import java.net.URI
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPOutputStream
import tve.engine.core.*

internal fun checkLiveProtocols() {
    checkUrlValidationAndDiagnostics()
    checkUdpAndRtpDirectStreams()
    checkRtspFullProtocolSuite()
    checkRtmpFullProtocolSuite()
    checkHttpGzipAndCrossProtocolRedirect()
    checkStaleKeepAliveImmediateRetry()
    println("PASS live protocols: TVELiveProtocol, URL/SDP/redaction, UDP/RTP/IGMP, RTSP (redirect/405/MP2T+query/interleaved/457/Content-Length/timeout/mid-frame-stall/404), RTMP->FLV (handshake/ex.redirect/AMF0/aggregate/not-found), HTTP gzip, HTTP->RTSP redirect & stale keep-alive immediate retry")
}

private fun checkUrlValidationAndDiagnostics() {
    val validCases = mapOf(
        "http://example.invalid/live.m3u8" to "http://example.invalid/live.m3u8",
        "https://example.invalid/live.mpd" to "https://example.invalid/live.mpd",
        "udp://239.1.1.1:1234" to "udp://239.1.1.1:1234",
        "udp://@239.1.1.2:1234" to "udp://239.1.1.2:1234",
        "igmp://@239.1.1.3:1234" to "udp://239.1.1.3:1234",
        "igmp://239.1.1.4:1234" to "udp://239.1.1.4:1234",
        "rtp://@239.1.1.5:5000" to "rtp://239.1.1.5:5000",
        "rtsp://10.0.0.1:554/live/ch1" to "rtsp://10.0.0.1:554/live/ch1",
        "rtsps://live.example.invalid:322/ch1" to "rtsps://live.example.invalid:322/ch1",
        "rtmp://live.example.invalid/app/stream1?token=abc" to "rtmp://live.example.invalid/app/stream1?token=abc",
        "rtmps://live.example.invalid/app/stream2" to "rtmps://live.example.invalid/app/stream2",
    )
    for ((raw, expected) in validCases) {
        val uri = TVERequestHeaders.validateUrl(raw)
        check(uri.toString() == expected) { "validateUrl($raw) -> $uri != $expected" }
        val direct = LiveSources.checkedDirectStream(raw)
        check(direct.toString() == expected) { "checkedDirectStream($raw) -> $direct != $expected" }
    }
    check(TVERequestHeaders.canonicalCoreUrl(URI("rtsps://live.example.invalid:322/ch1")) == "rtsp://live.example.invalid:322/ch1")
    check(TVERequestHeaders.canonicalCoreUrl(URI("rtmp://live.example.invalid/app/s1")) == "http://live.example.invalid/app/s1")
    check(TVERequestHeaders.canonicalCoreUrl(URI("rtmps://live.example.invalid/app/s2")) == "https://live.example.invalid/app/s2")

    val invalidCases = listOf(
        "ftp://example.invalid/live.ts",
        "file:///tmp/a.ts",
        "http://user:pass@example.invalid/live.m3u8",
        "rtsp://admin:1234@10.0.0.1/live",
        "https://example.invalid/live.m3u8#frag",
        "not-a-url",
    )
    for (bad in invalidCases) {
        val failed = runCatching { TVERequestHeaders.validateUrl(bad) }.isFailure
        check(failed) { "expected validateUrl to reject $bad" }
        val directFailed = runCatching { LiveSources.checkedDirectStream(bad) }.isFailure
        check(directFailed) { "expected checkedDirectStream to reject $bad" }
    }

    check("scheme=udp " in TVEPlaybackDiagnostics.address("udp://239.1.1.1:1234"))
    check("scheme=rtp " in TVEPlaybackDiagnostics.address("rtp://239.1.1.1:1234"))
    check("scheme=rtsp " in TVEPlaybackDiagnostics.address("rtsp://10.0.0.1:554/live"))
    check("scheme=rtsps " in TVEPlaybackDiagnostics.address("rtsps://10.0.0.1:322/live"))
    check("scheme=rtmp " in TVEPlaybackDiagnostics.address("rtmp://10.0.0.1/app/s1") &&
        "format=flv " in TVEPlaybackDiagnostics.address("rtmp://10.0.0.1/app/s1"))
    check("format=dash " in TVEPlaybackDiagnostics.address("https://example.invalid/live.mpd"))
    check("format=flv " in TVEPlaybackDiagnostics.address("https://example.invalid/live.flv"))
    check(EngineSession.isDefinitiveSourceError("rtsp-401"))
    check(EngineSession.isDefinitiveSourceError("rtsp-404"))
    check(EngineSession.isDefinitiveSourceError("rtmp-not-found"))
    check(EngineSession.isDefinitiveSourceError("rtmp-rejected"))
    check(TVELiveProtocol.isNonRetryableStartupError("rtsp-404"))
    check(TVELiveProtocol.isNonRetryableStartupError("rtmp-not-found"))
    check(TVELiveProtocol.isNonRetryableStartupError("network-tls-handshake"))
    check(!TVELiveProtocol.isNonRetryableStartupError("network-timeout"))
    // Query-safe SDP a=control: resolution
    check(TVELiveProtocol.resolveSdpControlUrl("rtsp://10.0.0.1:554/live/ch1?token=abc", "trackID=0") ==
        "rtsp://10.0.0.1:554/live/ch1/trackID=0?token=abc")
    check(TVELiveProtocol.resolveSdpControlUrl("rtsp://10.0.0.1:554/live/ch1/?token=abc", "trackID=1?sig=xyz") ==
        "rtsp://10.0.0.1:554/live/ch1/trackID=1?sig=xyz")
    // Redaction covers rtp:// and igmp://
    check("secretHost" !in AppLogStore.sanitize("rtp://secretHost:5000/live?token=1 igmp://secretHost:1234"))
}

private fun makeTsPacket(pid: Int, payloadByte: Byte): ByteArray {
    val pkt = ByteArray(188)
    pkt[0] = 0x47
    pkt[1] = ((pid ushr 8) and 0x1F).toByte()
    pkt[2] = (pid and 0xFF).toByte()
    pkt[3] = 0x10
    for (i in 4 until 188) pkt[i] = payloadByte
    return pkt
}

private fun wrapRtp(payload: ByteArray, withExtension: Boolean = false, padBytes: Int = 0): ByteArray {
    val out = ByteArrayOutputStream()
    var b0 = 0x80 // V=2
    if (withExtension) b0 = b0 or 0x10
    if (padBytes > 0) b0 = b0 or 0x20
    out.write(b0)
    out.write(33) // PT=33 (MP2T)
    out.write(0); out.write(1) // seq
    out.write(0); out.write(0); out.write(0); out.write(1) // ts
    out.write(0); out.write(0); out.write(0); out.write(1) // ssrc
    if (withExtension) {
        out.write(0xBE); out.write(0xDE) // profile
        out.write(0x00); out.write(0x01) // 1 32-bit extension word
        out.write(1); out.write(2); out.write(3); out.write(4)
    }
    out.write(payload)
    if (padBytes > 0) {
        repeat(padBytes - 1) { out.write(0) }
        out.write(padBytes)
    }
    return out.toByteArray()
}

private fun checkUdpAndRtpDirectStreams() {
    // 1. Unit check RTP extraction (raw TS, RTP with ext + padding, UDP auto-detecting RTP-wrapped TS)
    val ts = makeTsPacket(0x100, 0x5A)
    val rtpExtPad = wrapRtp(ts, withExtension = true, padBytes = 4)
    val extractedRtp = TVEDirectStreamInputStream.extractTsPayload(rtpExtPad, rtpExtPad.size, expectRtp = true)
    check(extractedRtp != null && extractedRtp.second == 188 && rtpExtPad[extractedRtp.first] == 0x47.toByte())
    val extractedUdpAuto = TVEDirectStreamInputStream.extractTsPayload(rtpExtPad, rtpExtPad.size, expectRtp = false)
    check(extractedUdpAuto != null && extractedUdpAuto.second == 188 && rtpExtPad[extractedUdpAuto.first] == 0x47.toByte())
    val extractedRawUnderRtp = TVEDirectStreamInputStream.extractTsPayload(ts, ts.size, expectRtp = true)
    check(extractedRawUnderRtp != null && extractedRawUnderRtp.first == 0 && extractedRawUnderRtp.second == 188)

    // 2. Live loopback UDP unicast + @ notation + dead-stream timeout
    val probeSock = DatagramSocket(0)
    val port = probeSock.localPort
    probeSock.close()

    val stream = TVEDirectStreamInputStream.open(URI("udp://@127.0.0.1:$port"), timeoutMs = 600)
    try {
        val sender = DatagramSocket()
        try {
            val payload = wrapRtp(ts)
            sender.send(DatagramPacket(payload, payload.size, InetAddress.getByName("127.0.0.1"), port))
        } finally {
            sender.close()
        }
        val buf = ByteArray(188)
        var got = 0
        while (got < 188) {
            val n = stream.read(buf, got, 188 - got)
            check(n > 0)
            got += n
        }
        check(buf.contentEquals(ts)) { "UDP/RTP payload mismatch" }

        // Next read with no sender must propagate SocketTimeoutException instead of hanging.
        val timedOut = try {
            stream.read(buf, 0, buf.size)
            false
        } catch (_: SocketTimeoutException) {
            true
        }
        check(timedOut) { "UDP stream did not propagate SocketTimeoutException on idle" }
    } finally {
        stream.close()
    }
}

private fun readRtspRequestBlock(inp: InputStream): Pair<String, Map<String, String>> {
    val buf = ByteArrayOutputStream()
    var last4 = 0
    while (true) {
        val b = inp.read()
        if (b < 0) return "" to emptyMap()
        buf.write(b)
        last4 = ((last4 shl 8) or (b and 0xFF))
        if (last4 == 0x0D0A0D0A) break
    }
    val lines = buf.toString(Charsets.UTF_8).split("\r\n")
    val headers = HashMap<String, String>()
    for (line in lines.drop(1)) {
        val idx = line.indexOf(':')
        if (idx > 0) headers[line.substring(0, idx).trim().lowercase()] = line.substring(idx + 1).trim()
    }
    return lines.first() to headers
}

private fun checkRtspFullProtocolSuite() {
    val ts = makeTsPacket(0x101, 0x3C)
    val rtpTs = wrapRtp(ts)

    // Server B: target of RTSP 302 redirect.
    // Exercises: OPTIONS 405 non-fatal, DESCRIBE with multi-track SDP (audio + MP2T PT 33),
    // SETUP with non-default interleaved=2-3, PLAY 457 Range rejection + retry without Range,
    // inline ANNOUNCE with Content-Length body before interleaved '$' media, and idle timeout!
    val serverB = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
    val portB = serverB.localPort
    val serverBReady = CountDownLatch(1)
    val threadB = Thread {
        serverBReady.countDown()
        try {
            serverB.accept().use { sock ->
                val inp = BufferedInputStream(sock.getInputStream())
                val out = sock.getOutputStream()
                var sawUserAgent = false
                var sawMp2tControl = false
                var playCount = 0
                while (true) {
                    val (reqLine, hdrs) = readRtspRequestBlock(inp)
                    if (reqLine.isEmpty()) break
                    val parts = reqLine.split(" ")
                    val method = parts[0]
                    val target = parts[1]
                    val cseq = hdrs["cseq"] ?: "1"
                    if (hdrs["user-agent"] == "CustomLiveUA/2.0") sawUserAgent = true
                    when (method) {
                        "OPTIONS" -> {
                            out.write("RTSP/1.0 405 Method Not Allowed\r\nCSeq: $cseq\r\n\r\n".toByteArray())
                            out.flush()
                        }
                        "DESCRIBE" -> {
                            val sdp = "v=0\r\nm=audio 0 RTP/AVP 97\r\na=control:trackAudio\r\nm=video 0 RTP/AVP 33\r\na=control:trackMp2t\r\n"
                            val resp = "RTSP/1.0 200 OK\r\nCSeq: $cseq\r\nContent-Base: rtsp://127.0.0.1:$portB/live?tok=9\r\nContent-Length: ${sdp.length}\r\n\r\n$sdp"
                            out.write(resp.toByteArray())
                            out.flush()
                        }
                        "SETUP" -> {
                            if (target.endsWith("/live/trackMp2t?tok=9")) sawMp2tControl = true
                            val resp = "RTSP/1.0 200 OK\r\nCSeq: $cseq\r\nSession: SESS42;timeout=30\r\nTransport: RTP/AVP/TCP;unicast;interleaved=2-3\r\n\r\n"
                            out.write(resp.toByteArray())
                            out.flush()
                        }
                        "PLAY" -> {
                            playCount++
                            if (hdrs.containsKey("range")) {
                                out.write("RTSP/1.0 457 Invalid Range\r\nCSeq: $cseq\r\n\r\n".toByteArray())
                                out.flush()
                            } else {
                                out.write("RTSP/1.0 200 OK\r\nCSeq: $cseq\r\nSession: SESS42\r\n\r\n".toByteArray())
                                // Send an inline server ANNOUNCE with Content-Length body to verify framing stays aligned
                                val body = "v=0\r\ns=inline\r\n"
                                out.write("ANNOUNCE rtsp://127.0.0.1:$portB/live RTSP/1.0\r\nCSeq: 99\r\nContent-Length: ${body.length}\r\n\r\n$body".toByteArray())
                                // Send interleaved frame on server-assigned channel 2
                                out.write(byteArrayOf(0x24, 2, ((rtpTs.size ushr 8) and 0xFF).toByte(), (rtpTs.size and 0xFF).toByte()))
                                out.write(rtpTs)
                                out.flush()
                                check(sawUserAgent && sawMp2tControl && playCount == 2)
                                // Stay silent after first frame so client timeout test fires
                                Thread.sleep(2500)
                                break
                            }
                        }
                        "TEARDOWN" -> {
                            out.write("RTSP/1.0 200 OK\r\nCSeq: $cseq\r\n\r\n".toByteArray())
                            out.flush()
                            break
                        }
                    }
                }
            }
        } catch (_: Throwable) {
        }
    }
    threadB.isDaemon = true
    threadB.start()
    serverBReady.await(2, TimeUnit.SECONDS)

    // Server A: redirects DESCRIBE to Server B, and returns 404 on /missing
    val serverA = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
    val portA = serverA.localPort
    val threadA = Thread {
        try {
            repeat(2) {
                serverA.accept().use { sock ->
                    val inp = BufferedInputStream(sock.getInputStream())
                    val out = sock.getOutputStream()
                    val (reqLine, hdrs) = readRtspRequestBlock(inp)
                    val cseq = hdrs["cseq"] ?: "1"
                    if (reqLine.contains("/missing")) {
                        out.write("RTSP/1.0 404 Not Found\r\nCSeq: $cseq\r\n\r\n".toByteArray())
                    } else {
                        out.write("RTSP/1.0 302 Found\r\nCSeq: $cseq\r\nLocation: rtsp://127.0.0.1:$portB/live\r\n\r\n".toByteArray())
                    }
                    out.flush()
                }
            }
        } catch (_: Throwable) {
        }
    }
    threadA.isDaemon = true
    threadA.start()

    try {
        val stream = TVEDirectStreamInputStream.open(URI("rtsp://127.0.0.1:$portA/entry"), timeoutMs = 3000, userAgent = "CustomLiveUA/2.0")
        try {
            val received = ByteArray(188)
            var got = 0
            while (got < 188) {
                val n = stream.read(received, got, 188 - got)
                check(n > 0)
                got += n
            }
            check(received.contentEquals(ts)) { "RTSP redirected TS payload mismatch" }

            val timedOut = try {
                stream.read(received, 0, received.size)
                false
            } catch (_: SocketTimeoutException) {
                true
            }
            check(timedOut) { "RTSP stream did not propagate SocketTimeoutException on stall" }
        } finally {
            stream.close()
        }

        // RTSP 404 should emit structured TVEDirectStreamException("rtsp-404")
        val err = runCatching {
            TVEDirectStreamInputStream.open(URI("rtsp://127.0.0.1:$portA/missing"), timeoutMs = 2000)
        }.exceptionOrNull()
        check(err is TVEDirectStreamException && err.code == "rtsp-404") { "unexpected RTSP 404 error: $err" }

        // RTSP mid-frame stall must throw non-retryable TVEDirectStreamException("rtsp-stalled"), never raw SocketTimeoutException
        val stallServer = ServerSocket(0, 4, InetAddress.getByName("127.0.0.1"))
        val stallPort = stallServer.localPort
        val stallThread = Thread {
            try {
                stallServer.accept().use { sock ->
                    val inp = BufferedInputStream(sock.getInputStream())
                    val out = sock.getOutputStream()
                    while (true) {
                        val (reqLine, hdrs) = readRtspRequestBlock(inp)
                        if (reqLine.isEmpty()) break
                        val method = reqLine.split(" ")[0]
                        val cseq = hdrs["cseq"] ?: "1"
                        when (method) {
                            "OPTIONS" -> { out.write("RTSP/1.0 200 OK\r\nCSeq: $cseq\r\n\r\n".toByteArray()); out.flush() }
                            "DESCRIBE" -> { out.write("RTSP/1.0 501 Not Implemented\r\nCSeq: $cseq\r\n\r\n".toByteArray()); out.flush() }
                            "SETUP" -> { out.write("RTSP/1.0 200 OK\r\nCSeq: $cseq\r\nSession: S9\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n".toByteArray()); out.flush() }
                            "PLAY" -> {
                                out.write("RTSP/1.0 200 OK\r\nCSeq: $cseq\r\nSession: S9\r\n\r\n".toByteArray())
                                // Send partial interleaved frame header + only 10 of 200 bytes, then stall
                                out.write(byteArrayOf(0x24, 0, 0, 200.toByte()))
                                out.write(ByteArray(10))
                                out.flush()
                                Thread.sleep(5500)
                                break
                            }
                            else -> break
                        }
                    }
                }
            } catch (_: Throwable) {}
        }
        stallThread.isDaemon = true
        stallThread.start()
        try {
            val s = TVEDirectStreamInputStream.open(URI("rtsp://127.0.0.1:$stallPort/stall"), timeoutMs = 2000)
            try {
                val stallErr = runCatching { s.read(ByteArray(188)) }.exceptionOrNull()
                check(stallErr is TVEDirectStreamException && stallErr.code == "rtsp-stalled") {
                    "expected rtsp-stalled on mid-frame timeout, got $stallErr"
                }
            } finally {
                s.close()
            }
        } finally {
            runCatching { stallServer.close() }
        }
    } finally {
        runCatching { serverA.close() }
        runCatching { serverB.close() }
    }
}

private fun writeAmfStr(out: ByteArrayOutputStream, s: String) {
    val b = s.toByteArray(Charsets.UTF_8)
    out.write(0x02); out.write((b.size ushr 8) and 0xFF); out.write(b.size and 0xFF); out.write(b)
}

private fun writeAmfNum(out: ByteArrayOutputStream, d: Double) {
    out.write(0x00)
    val bits = java.lang.Double.doubleToRawLongBits(d)
    for (shift in 56 downTo 0 step 8) out.write(((bits ushr shift) and 0xFFL).toInt())
}

private fun sendServerRtmpMsg(out: OutputStream, csid: Int, typeId: Int, ts: Int, streamId: Int, payload: ByteArray) {
    out.write(csid and 0x3F)
    out.write((ts ushr 16) and 0xFF); out.write((ts ushr 8) and 0xFF); out.write(ts and 0xFF)
    out.write((payload.size ushr 16) and 0xFF); out.write((payload.size ushr 8) and 0xFF); out.write(payload.size and 0xFF)
    out.write(typeId and 0xFF)
    out.write(streamId and 0xFF); out.write((streamId ushr 8) and 0xFF); out.write((streamId ushr 16) and 0xFF); out.write((streamId ushr 24) and 0xFF)
    var off = 0
    while (off < payload.size) {
        if (off > 0) out.write(0xC0 or (csid and 0x3F))
        val n = minOf(4096, payload.size - off)
        out.write(payload, off, n)
        off += n
    }
    out.flush()
}

private fun readClientRtmpHeaderAndSkip(inp: InputStream, chunkSize: Int): Pair<Int, ByteArray> {
    val first = inp.read()
    check(first >= 0)
    val fmt = (first ushr 6) and 0x03
    check(fmt == 0)
    val h = ByteArray(11)
    var p = 0
    while (p < 11) { val n = inp.read(h, p, 11 - p); check(n > 0); p += n }
    val len = ((h[3].toInt() and 0xFF) shl 16) or ((h[4].toInt() and 0xFF) shl 8) or (h[5].toInt() and 0xFF)
    val typeId = h[6].toInt() and 0xFF
    val body = ByteArray(len)
    var off = 0
    while (off < len) {
        if (off > 0) {
            val cont = inp.read()
            check((cont and 0xC0) == 0xC0)
        }
        val toRead = minOf(chunkSize, len - off)
        var r = 0
        while (r < toRead) {
            val n = inp.read(body, off + r, toRead - r)
            check(n > 0)
            r += n
        }
        off += toRead
    }
    return typeId to body
}

private fun checkRtmpFullProtocolSuite() {
    val server = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
    val port = server.localPort
    val serverThread = Thread {
        try {
            repeat(3) { attempt ->
                server.accept().use { sock ->
                    val inp = BufferedInputStream(sock.getInputStream())
                    val out = sock.getOutputStream()
                    // Handshake: C0(1) + C1(1536)
                    val c0 = inp.read()
                    check(c0 == 0x03)
                    val c1 = ByteArray(1536)
                    var got = 0
                    while (got < 1536) { val n = inp.read(c1, got, 1536 - got); check(n > 0); got += n }
                    // S0 + S1 + S2
                    out.write(0x03)
                    out.write(ByteArray(1536) { (it and 0xFF).toByte() })
                    out.write(c1)
                    out.flush()
                    // Read C2
                    val c2 = ByteArray(1536)
                    got = 0
                    while (got < 1536) { val n = inp.read(c2, got, 1536 - got); check(n > 0); got += n }

                    // Client sends SetChunkSize(4096) + connect
                    val (t1, _) = readClientRtmpHeaderAndSkip(inp, 128)
                    check(t1 == 1)
                    val (t2, _) = readClientRtmpHeaderAndSkip(inp, 4096)
                    check(t2 == 20)

                    // Server sends SetChunkSize(4096)
                    sendServerRtmpMsg(out, 2, 1, 0, 0, byteArrayOf(0, 0, 0x10, 0))
                    if (attempt == 0) {
                        // First attempt tests RTMP ex.redirect -> redirects back to attempt 1 on same server!
                        val redir = ByteArrayOutputStream()
                        writeAmfStr(redir, "_error"); writeAmfNum(redir, 1.0); redir.write(0x05)
                        redir.write(0x03)
                        val kCode = "code".toByteArray(); redir.write(0); redir.write(kCode.size); redir.write(kCode)
                        writeAmfStr(redir, "NetConnection.Connect.Rejected")
                        val kEx = "ex".toByteArray(); redir.write(0); redir.write(kEx.size); redir.write(kEx)
                        redir.write(0x03)
                        val kRedir = "redirect".toByteArray(); redir.write(0); redir.write(kRedir.size); redir.write(kRedir)
                        writeAmfStr(redir, "rtmp://127.0.0.1:$port/live/edge?k=2")
                        redir.write(byteArrayOf(0, 0, 9))
                        redir.write(byteArrayOf(0, 0, 9))
                        sendServerRtmpMsg(out, 3, 20, 0, 0, redir.toByteArray())
                        return@use
                    }

                    val r1 = ByteArrayOutputStream()
                    writeAmfStr(r1, "_result"); writeAmfNum(r1, 1.0); r1.write(0x05); r1.write(0x05)
                    sendServerRtmpMsg(out, 3, 20, 0, 0, r1.toByteArray())

                    // Client sends WindowAckSize(5) + createStream(20)
                    val (t3, _) = readClientRtmpHeaderAndSkip(inp, 4096)
                    check(t3 == 5)
                    val (t4, _) = readClientRtmpHeaderAndSkip(inp, 4096)
                    check(t4 == 20)

                    val r2 = ByteArrayOutputStream()
                    writeAmfStr(r2, "_result"); writeAmfNum(r2, 2.0); r2.write(0x05); writeAmfNum(r2, 1.0)
                    sendServerRtmpMsg(out, 3, 20, 0, 0, r2.toByteArray())

                    // Client sends UserControl SetBufferLength(4) + play(20)
                    val (t5, _) = readClientRtmpHeaderAndSkip(inp, 4096)
                    check(t5 == 4)
                    val (t6, _) = readClientRtmpHeaderAndSkip(inp, 4096)
                    check(t6 == 20)

                    if (attempt == 2) {
                        // Third attempt tests StreamNotFound diagnostic code
                        val st = ByteArrayOutputStream()
                        writeAmfStr(st, "onStatus"); writeAmfNum(st, 0.0); st.write(0x05)
                        st.write(0x03)
                        val k = "code".toByteArray(); st.write(0); st.write(k.size); st.write(k)
                        writeAmfStr(st, "NetStream.Play.StreamNotFound")
                        st.write(byteArrayOf(0, 0, 9))
                        sendServerRtmpMsg(out, 5, 20, 0, 1, st.toByteArray())
                        return@use
                    }

                    // Send onStatus Play.Start + Video tag + Aggregate(Audio tag)
                    val startSt = ByteArrayOutputStream()
                    writeAmfStr(startSt, "onStatus"); writeAmfNum(startSt, 0.0); startSt.write(0x05)
                    startSt.write(0x03)
                    val k = "code".toByteArray(); startSt.write(0); startSt.write(k.size); startSt.write(k)
                    writeAmfStr(startSt, "NetStream.Play.Start")
                    startSt.write(byteArrayOf(0, 0, 9))
                    sendServerRtmpMsg(out, 5, 20, 0, 1, startSt.toByteArray())

                    val videoBody = byteArrayOf(0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x64, 0x00, 0x1F)
                    sendServerRtmpMsg(out, 6, 9, 100, 1, videoBody)

                    val audioBody = byteArrayOf(0xAF.toByte(), 0x00, 0x11, 0x90.toByte())
                    val agg = ByteArrayOutputStream()
                    agg.write(8)
                    agg.write(0); agg.write(0); agg.write(audioBody.size)
                    agg.write(0); agg.write(0); agg.write(120); agg.write(0)
                    agg.write(0); agg.write(0); agg.write(0)
                    agg.write(audioBody)
                    val backPtr = 11 + audioBody.size
                    agg.write(0); agg.write(0); agg.write(0); agg.write(backPtr)
                    sendServerRtmpMsg(out, 6, 22, 120, 1, agg.toByteArray())
                }
            }
        } catch (_: Throwable) {
        }
    }
    serverThread.isDaemon = true
    serverThread.start()

    try {
        val stream = TVEDirectStreamInputStream.open(URI("rtmp://127.0.0.1:$port/live/test?k=1"), timeoutMs = 3000)
        try {
            val all = ByteArrayOutputStream()
            val tmp = ByteArray(256)
            while (true) {
                val n = stream.read(tmp)
                if (n <= 0) break
                all.write(tmp, 0, n)
            }
            val flv = all.toByteArray()
            // Expect FLV header (13B) + video tag (11 + 9 + 4 = 24B) + audio tag from aggregate (11 + 4 + 4 = 19B) = 56B
            check(flv.size == 56) { "unexpected FLV byte count: ${flv.size}" }
            check(flv[0] == 'F'.code.toByte() && flv[1] == 'L'.code.toByte() && flv[2] == 'V'.code.toByte() && flv[3] == 1.toByte())
            check(flv[13] == 9.toByte()) // Video tag
            check(flv[13 + 11 + 9 + 4] == 8.toByte()) // Audio tag unpacked from Aggregate message
        } finally {
            stream.close()
        }

        val err = runCatching {
            TVEDirectStreamInputStream.open(URI("rtmp://127.0.0.1:$port/live/missing"), timeoutMs = 3000)
        }.exceptionOrNull()
        check(err is TVEDirectStreamException && err.code == "rtmp-not-found") { "unexpected RTMP error: $err" }
    } finally {
        runCatching { server.close() }
    }
}

private fun checkHttpGzipAndCrossProtocolRedirect() {
    val rtsp404Server = ServerSocket(0, 4, InetAddress.getByName("127.0.0.1"))
    val rtspPort = rtsp404Server.localPort
    val rtspThread = Thread {
        try {
            rtsp404Server.accept().use { sock ->
                val inp = BufferedInputStream(sock.getInputStream())
                val out = sock.getOutputStream()
                val (_, hdrs) = readRtspRequestBlock(inp)
                val cseq = hdrs["cseq"] ?: "1"
                out.write("RTSP/1.0 404 Not Found\r\nCSeq: $cseq\r\n\r\n".toByteArray())
                out.flush()
            }
        } catch (_: Throwable) {}
    }
    rtspThread.isDaemon = true
    rtspThread.start()

    val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    val port = server.address.port
    server.createContext("/") { ex ->
        ex.use {
            when (it.requestURI.path) {
                "/gzip.m3u8" -> {
                    val plain = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\n/child404.m3u8\n".toByteArray()
                    val gz = ByteArrayOutputStream().also { baos ->
                        GZIPOutputStream(baos).use { g -> g.write(plain) }
                    }.toByteArray()
                    it.responseHeaders.add("Content-Type", "application/vnd.apple.mpegurl")
                    it.responseHeaders.add("Content-Encoding", "gzip")
                    it.sendResponseHeaders(200, gz.size.toLong())
                    it.responseBody.write(gz)
                }
                "/to-rtsp" -> {
                    it.responseHeaders.add("Location", "rtsp://127.0.0.1:$rtspPort/live")
                    it.sendResponseHeaders(302, -1)
                }
                else -> it.sendResponseHeaders(404, -1)
            }
        }
    }
    try {
        server.start()
        val done = CountDownLatch(1)
        val controller = TVEPlayerController(rendererFactory = { NoVideo() }, onStateChanged = {
            if (it is TVEPlayerController.State.Failed) done.countDown()
        })
        try {
            controller.play(URI("http://127.0.0.1:$port/gzip.m3u8"), TVERequestHeaders(userAgent = "TestUA"))
            check(done.await(8, TimeUnit.SECONDS)) { "gzip playlist did not resolve child" }
            // Decompressing gzip.m3u8 allows OwnedCore to parse child404.m3u8 and fail with http-404 (not Unsupported!).
            val msg = (controller.state as TVEPlayerController.State.Failed).message
            check(msg == "http-404") { "expected http-404 after parsing gzipped master, got $msg" }
        } finally {
            controller.stop()
        }

        // HTTP 302 -> rtsp:// cross-protocol redirect hands off to TVEDirectStreamInputStream and preserves rtsp-404
        val doneRtsp = CountDownLatch(1)
        val rtspController = TVEPlayerController(rendererFactory = { NoVideo() }, onStateChanged = {
            if (it is TVEPlayerController.State.Failed) doneRtsp.countDown()
        })
        try {
            rtspController.play(URI("http://127.0.0.1:$port/to-rtsp"), TVERequestHeaders(userAgent = "TestUA"))
            check(doneRtsp.await(8, TimeUnit.SECONDS)) { "HTTP->RTSP redirect did not terminate" }
            val msg = (rtspController.state as TVEPlayerController.State.Failed).message
            check(msg == "rtsp-404") { "expected rtsp-404 after HTTP->RTSP redirect, got $msg" }
            check(rtspController.generation == 1L) { "expected non-retryable rtsp-404 without reconnect" }
        } finally {
            rtspController.stop()
        }
    } finally {
        server.stop(0)
        runCatching { rtsp404Server.close() }
    }
}

private fun checkStaleKeepAliveImmediateRetry() {
    val server = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
    val port = server.localPort
    val accepted = java.util.concurrent.atomic.AtomicInteger(0)
    val sawCloseHeader = java.util.concurrent.atomic.AtomicBoolean(false)
    val serverThread = Thread {
        try {
            repeat(4) {
                server.accept().use { sock ->
                    accepted.incrementAndGet()
                    val inp = BufferedInputStream(sock.getInputStream())
                    val (_, hdrs) = readRtspRequestBlock(inp)
                    if (hdrs["connection"]?.equals("close", ignoreCase = true) != true) {
                        // Simulate a stale keep-alive socket closing before response headers
                        // (including across any JDK-internal keep-alive retry) until the
                        // transport explicitly retries with Connection: close.
                        return@use
                    }
                    sawCloseHeader.set(true)
                    val out = sock.getOutputStream()
                    out.write("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".toByteArray())
                    out.flush()
                    return@Thread
                }
            }
        } catch (_: Throwable) {
        }
    }
    serverThread.isDaemon = true
    serverThread.start()

    val trace = java.util.concurrent.CopyOnWriteArrayList<String>()
    val before = TVEAndroidLog.sink
    TVEAndroidLog.sink = { trace.add(it) }
    val done = CountDownLatch(1)
    val controller = TVEPlayerController(rendererFactory = { NoVideo() }, onStateChanged = {
        if (it is TVEPlayerController.State.Failed) done.countDown()
    })
    try {
        controller.play(URI("http://127.0.0.1:$port/stale.m3u8"), TVERequestHeaders(userAgent = "TestUA"))
        check(done.await(8, TimeUnit.SECONDS)) { "stale keep-alive retry did not finish: $trace" }
        val msg = (controller.state as TVEPlayerController.State.Failed).message
        check(msg == "http-404") { "expected immediate retry to reach http-404, got $msg ($trace)" }
        check(controller.generation == 1L) { "expected in-request retry without session reconnect, gen=${controller.generation} ($trace)" }
        check(accepted.get() >= 2 && sawCloseHeader.get()) { "expected stale keep-alive retry with Connection: close, hits=${accepted.get()} close=${sawCloseHeader.get()}" }
        check(trace.any { "retry=stale-keepalive" in it }) { "expected retry=stale-keepalive log in $trace" }
    } finally {
        controller.stop()
        runCatching { server.close() }
        TVEAndroidLog.sink = before
    }
}
