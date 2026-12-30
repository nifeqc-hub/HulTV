import Foundation
import Darwin

protocol TVERustLiveProtocolStream: AnyObject {
    var streamURL: String { get }
    func readWindow(targetBytes: Int, deadlineNs: UInt64) throws -> Data
    func cancel()
}

enum TVERustLiveProtocolFactory {
    static func isSupported(_ urlString: String) -> Bool {
        let lower = urlString.lowercased()
        return lower.hasPrefix("udp://") || lower.hasPrefix("rtp://") || lower.hasPrefix("rtmp://")
    }

    static func open(urlString: String, deadlineNs: UInt64) throws -> TVERustLiveProtocolStream {
        let lower = urlString.lowercased()
        if lower.hasPrefix("udp://") || lower.hasPrefix("rtp://") {
            return try TVERustUdpRtpStream(urlString: urlString, isRtp: lower.hasPrefix("rtp://"))
        }
        if lower.hasPrefix("rtmp://") {
            return try TVERustRtmpStream(urlString: urlString, deadlineNs: deadlineNs)
        }
        throw CoreError.Unsupported
    }
}

// MARK: - UDP / RTP Live MPEG-TS Stream

final class TVERustUdpRtpStream: TVERustLiveProtocolStream {
    let streamURL: String
    private let isRtp: Bool
    private let lock = NSLock()
    private var fd: Int32 = -1
    private var cancelled = false
    private var residual = Data()

    init(urlString: String, isRtp: Bool) throws {
        self.streamURL = urlString
        self.isRtp = isRtp
        guard let url = URL(string: urlString),
              let host = url.host, !host.isEmpty,
              let portInt = url.port, portInt > 0 && portInt <= 65535 else {
            throw CoreError.InvalidIdentity
        }
        let sock = Darwin.socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
        guard sock >= 0 else { throw CoreError.HostFailure }
        var ok = false
        defer { if !ok { Darwin.close(sock) } }

        var one: Int32 = 1
        _ = setsockopt(sock, SOL_SOCKET, SO_REUSEADDR, &one, socklen_t(MemoryLayout<Int32>.size))
        _ = setsockopt(sock, SOL_SOCKET, SO_REUSEPORT, &one, socklen_t(MemoryLayout<Int32>.size))
        var rcvBuf: Int32 = 2 * 1024 * 1024
        _ = setsockopt(sock, SOL_SOCKET, SO_RCVBUF, &rcvBuf, socklen_t(MemoryLayout<Int32>.size))
        var tv = timeval(tv_sec: 0, tv_usec: 250_000)
        _ = setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = UInt16(portInt).bigEndian
        addr.sin_addr = in_addr(s_addr: INADDR_ANY)
        let bindResult = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(sock, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bindResult == 0 else { throw CoreError.HostFailure }

        var groupAddr = in_addr()
        if inet_pton(AF_INET, host, &groupAddr) == 1 {
            let firstOctet = UInt32(bigEndian: groupAddr.s_addr) >> 24
            if firstOctet >= 224 && firstOctet <= 239 {
                var mreq = ip_mreq(imr_multiaddr: groupAddr, imr_interface: in_addr(s_addr: INADDR_ANY))
                let joinResult = setsockopt(sock, IPPROTO_IP, IP_ADD_MEMBERSHIP, &mreq, socklen_t(MemoryLayout<ip_mreq>.size))
                guard joinResult == 0 else { throw CoreError.HostFailure }
            }
        }
        self.fd = sock
        ok = true
    }

    deinit { cancel() }

    func cancel() {
        let toClose: Int32 = lock.withLock {
            cancelled = true
            let current = fd
            fd = -1
            return current
        }
        if toClose >= 0 { Darwin.close(toClose) }
    }

    func readWindow(targetBytes: Int, deadlineNs: UInt64) throws -> Data {
        var packet = [UInt8](repeating: 0, count: 65536)
        while residual.count < targetBytes {
            if lock.withLock({ cancelled }) { throw CoreError.Revoked }
            if clockNowNs() >= deadlineNs { throw CoreError.Expired }
            let currentFd = lock.withLock { fd }
            guard currentFd >= 0 else { throw CoreError.Revoked }
            let n = packet.withUnsafeMutableBytes { buf in
                Darwin.recv(currentFd, buf.baseAddress, buf.count, 0)
            }
            if n < 0 {
                if errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR { continue }
                throw CoreError.HostFailure
            }
            if n == 0 { continue }
            let slice = stripRtpIfNeeded(packet, count: n)
            if !slice.isEmpty { residual.append(contentsOf: slice) }
        }
        let out = residual.prefix(targetBytes)
        residual.removeFirst(targetBytes)
        return Data(out)
    }

    private func stripRtpIfNeeded(_ packet: [UInt8], count: Int) -> ArraySlice<UInt8> {
        Array(TVEDirectStreamReader.datagram(packet, count: count, rtp: isRtp) ?? Data())[...]
    }
}

// MARK: - RTMP Live Stream (outputs standard FLV byte stream for OwnedCore flv::stream_window)

final class TVERustRtmpStream: TVERustLiveProtocolStream {
    let streamURL: String
    private let lock = NSLock()
    private var fd: Int32 = -1
    private var cancelled = false
    private var outBuffer = Data()
    private var inChunkSize = 128
    private var bytesReceived: UInt64 = 0
    private var lastAckSent: UInt64 = 0
    private var windowAckSize: UInt64 = 2_500_000
    private var chunks: [UInt32: ChunkState] = [:]

    private struct ChunkState {
        var timestamp: UInt32 = 0
        var timestampDelta: UInt32 = 0
        var messageLength: Int = 0
        var messageTypeId: UInt8 = 0
        var messageStreamId: UInt32 = 0
        var hasExtendedTs: Bool = false
        var payload = Data()
    }

    init(urlString: String, deadlineNs: UInt64) throws {
        self.streamURL = urlString
        guard let url = URL(string: urlString),
              let host = url.host, !host.isEmpty else {
            throw CoreError.InvalidIdentity
        }
        let port = url.port ?? 1935
        let rawPath = url.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let parts = rawPath.split(separator: "/", maxSplits: 1, omittingEmptySubsequences: true)
        guard parts.count == 2 else { throw CoreError.InvalidIdentity }
        let app = String(parts[0])
        var streamKey = String(parts[1])
        if let q = url.query, !q.isEmpty { streamKey += "?" + q }
        let tcUrl = "rtmp://\(host):\(port)/\(app)"

        let sock = try Self.connectTCP(host: host, port: port)
        self.fd = sock
        var ok = false
        defer { if !ok { cancel() } }

        try performHandshake(deadlineNs: deadlineNs)
        try sendConnect(app: app, tcUrl: tcUrl)
        try sendWindowAckSize(2_500_000)

        // Wait for _result of connect, then createStream, then play.
        var createdStream = false
        var playSent = false
        while !playSent {
            if clockNowNs() >= deadlineNs { throw CoreError.Expired }
            let msg = try readMessage(deadlineNs: deadlineNs)
            if msg.typeId == 20 {
                let name = Self.readFirstAmf0String(msg.payload)
                let txId = Self.readAmf0NumberAt(msg.payload, index: 1)
                if name == "_result" && txId == 1.0 && !createdStream {
                    createdStream = true
                    try sendCreateStream()
                } else if name == "_result" && txId == 2.0 {
                    let sid = UInt32(max(1.0, Self.readAmf0NumberAt(msg.payload, index: 3) ?? 1.0))
                    try sendPlay(streamId: sid, streamName: streamKey)
                    playSent = true
                } else if name == "_error" {
                    throw CoreError.HostFailure
                }
            } else if msg.typeId == 8 || msg.typeId == 9 || msg.typeId == 22 {
                if outBuffer.isEmpty { outBuffer.append(contentsOf: [0x46, 0x4C, 0x56, 0x01, 0x05, 0, 0, 0, 9, 0, 0, 0, 0]) }
                emitFlvFromRtmp(msg)
                playSent = true
            }
        }
        if outBuffer.isEmpty {
            outBuffer.append(contentsOf: [0x46, 0x4C, 0x56, 0x01, 0x05, 0, 0, 0, 9, 0, 0, 0, 0])
        }
        ok = true
    }

    deinit { cancel() }

    func cancel() {
        let toClose: Int32 = lock.withLock {
            cancelled = true
            let current = fd
            fd = -1
            return current
        }
        if toClose >= 0 { Darwin.close(toClose) }
    }

    func readWindow(targetBytes: Int, deadlineNs: UInt64) throws -> Data {
        while outBuffer.count < targetBytes {
            if lock.withLock({ cancelled }) { throw CoreError.Revoked }
            if clockNowNs() >= deadlineNs { throw CoreError.Expired }
            let msg = try readMessage(deadlineNs: deadlineNs)
            if msg.typeId == 8 || msg.typeId == 9 || msg.typeId == 22 {
                emitFlvFromRtmp(msg)
            }
        }
        let out = outBuffer.prefix(targetBytes)
        outBuffer.removeFirst(targetBytes)
        return Data(out)
    }

    private struct RtmpMessage {
        let typeId: UInt8
        let timestamp: UInt32
        let streamId: UInt32
        let payload: Data
    }

    private func emitFlvFromRtmp(_ msg: RtmpMessage) {
        if msg.typeId == 22 {
            var pos = 0
            let bytes = [UInt8](msg.payload)
            while pos + 11 <= bytes.count {
                let tagType = bytes[pos]
                let dataSize = (Int(bytes[pos + 1]) << 16) | (Int(bytes[pos + 2]) << 8) | Int(bytes[pos + 3])
                let total = 11 + dataSize + 4
                guard pos + total <= bytes.count else { break }
                if tagType == 8 || tagType == 9 {
                    outBuffer.append(contentsOf: bytes[pos..<(pos + total)])
                }
                pos += total
            }
            return
        }
        let sz = msg.payload.count
        guard sz > 0 && sz <= 0x00FF_FFFF else { return }
        let ts = msg.timestamp
        var hdr = [UInt8](repeating: 0, count: 11)
        hdr[0] = msg.typeId
        hdr[1] = UInt8((sz >> 16) & 0xFF)
        hdr[2] = UInt8((sz >> 8) & 0xFF)
        hdr[3] = UInt8(sz & 0xFF)
        hdr[4] = UInt8((ts >> 16) & 0xFF)
        hdr[5] = UInt8((ts >> 8) & 0xFF)
        hdr[6] = UInt8(ts & 0xFF)
        hdr[7] = UInt8((ts >> 24) & 0xFF)
        outBuffer.append(contentsOf: hdr)
        outBuffer.append(msg.payload)
        var prev = UInt32(11 + sz).bigEndian
        withUnsafeBytes(of: &prev) { outBuffer.append(contentsOf: $0) }
    }

    private static func connectTCP(host: String, port: Int) throws -> Int32 {
        var hints = addrinfo()
        hints.ai_socktype = SOCK_STREAM
        hints.ai_family = AF_UNSPEC
        var res: UnsafeMutablePointer<addrinfo>?
        guard getaddrinfo(host, String(port), &hints, &res) == 0, let first = res else {
            throw CoreError.HostFailure
        }
        defer { freeaddrinfo(res) }
        var cur: UnsafeMutablePointer<addrinfo>? = first
        while let info = cur {
            let sock = Darwin.socket(info.pointee.ai_family, info.pointee.ai_socktype, info.pointee.ai_protocol)
            if sock >= 0 {
                var tv = timeval(tv_sec: 0, tv_usec: 250_000)
                _ = setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
                var sendTv = timeval(tv_sec: 3, tv_usec: 0)
                _ = setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, &sendTv, socklen_t(MemoryLayout<timeval>.size))
                if Darwin.connect(sock, info.pointee.ai_addr, info.pointee.ai_addrlen) == 0 {
                    return sock
                }
                Darwin.close(sock)
            }
            cur = info.pointee.ai_next
        }
        throw CoreError.HostFailure
    }

    private func writeAll(_ data: Data) throws {
        let currentFd = lock.withLock { fd }
        guard currentFd >= 0 else { throw CoreError.Revoked }
        try data.withUnsafeBytes { raw in
            var sent = 0
            while sent < raw.count {
                if lock.withLock({ cancelled }) { throw CoreError.Revoked }
                let n = Darwin.send(currentFd, raw.baseAddress!.advanced(by: sent), raw.count - sent, 0)
                if n < 0 {
                    if errno == EINTR { continue }
                    throw CoreError.HostFailure
                }
                if n == 0 { throw CoreError.HostFailure }
                sent += n
            }
        }
    }

    private func readExact(_ count: Int, deadlineNs: UInt64) throws -> Data {
        var out = Data(count: count)
        var got = 0
        try out.withUnsafeMutableBytes { raw in
            while got < count {
                if lock.withLock({ cancelled }) { throw CoreError.Revoked }
                if clockNowNs() >= deadlineNs { throw CoreError.Expired }
                let currentFd = lock.withLock { fd }
                guard currentFd >= 0 else { throw CoreError.Revoked }
                let n = Darwin.recv(currentFd, raw.baseAddress!.advanced(by: got), count - got, 0)
                if n < 0 {
                    if errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR { continue }
                    throw CoreError.HostFailure
                }
                if n == 0 { throw CoreError.Extent }
                got += n
            }
        }
        bytesReceived += UInt64(count)
        if windowAckSize > 0 && bytesReceived &- lastAckSent >= windowAckSize {
            lastAckSent = bytesReceived
            try? sendAck(UInt32(truncatingIfNeeded: bytesReceived))
        }
        return out
    }

    private func performHandshake(deadlineNs: UInt64) throws {
        var c0c1 = Data(count: 1537)
        c0c1[0] = 0x03
        try writeAll(c0c1)
        let s0 = try readExact(1, deadlineNs: deadlineNs)
        guard s0[0] == 0x03 else { throw CoreError.Unsupported }
        let s1 = try readExact(1536, deadlineNs: deadlineNs)
        _ = try readExact(1536, deadlineNs: deadlineNs) // S2
        try writeAll(s1) // C2
    }

    private func sendChunk(csid: UInt8, typeId: UInt8, streamId: UInt32, payload: Data) throws {
        var pkt = Data()
        pkt.append(csid & 0x3F) // fmt 0
        pkt.append(contentsOf: [0, 0, 0]) // timestamp
        let len = payload.count
        pkt.append(contentsOf: [UInt8((len >> 16) & 0xFF), UInt8((len >> 8) & 0xFF), UInt8(len & 0xFF)])
        pkt.append(typeId)
        var sidLE = streamId.littleEndian
        withUnsafeBytes(of: &sidLE) { pkt.append(contentsOf: $0) }
        var offset = 0
        while offset < len {
            let take = min(128, len - offset)
            if offset > 0 { pkt.append(0xC0 | (csid & 0x3F)) } // fmt 3 continuation
            pkt.append(payload[offset..<(offset + take)])
            offset += take
        }
        try writeAll(pkt)
    }

    private func sendWindowAckSize(_ size: UInt32) throws {
        var be = size.bigEndian
        let body = withUnsafeBytes(of: &be) { Data($0) }
        try sendChunk(csid: 2, typeId: 5, streamId: 0, payload: body)
    }

    private func sendAck(_ seq: UInt32) throws {
        var be = seq.bigEndian
        let body = withUnsafeBytes(of: &be) { Data($0) }
        try sendChunk(csid: 2, typeId: 3, streamId: 0, payload: body)
    }

    private func sendPingResponse(_ pingPayload: Data) throws {
        var body = Data([0x00, 0x07])
        body.append(pingPayload)
        try sendChunk(csid: 2, typeId: 4, streamId: 0, payload: body)
    }

    private func sendConnect(app: String, tcUrl: String) throws {
        var body = Data()
        Self.amf0String(&body, "connect")
        Self.amf0Number(&body, 1.0)
        body.append(0x03) // Object
        Self.amf0PropString(&body, "app", app)
        Self.amf0PropString(&body, "flashVer", "FMLE/3.0")
        Self.amf0PropString(&body, "tcUrl", tcUrl)
        Self.amf0PropBool(&body, "fpad", false)
        Self.amf0PropNumber(&body, "capabilities", 15.0)
        Self.amf0PropNumber(&body, "audioCodecs", 3191.0)
        Self.amf0PropNumber(&body, "videoCodecs", 252.0)
        Self.amf0PropNumber(&body, "videoFunction", 1.0)
        body.append(contentsOf: [0x00, 0x00, 0x09]) // Object End
        try sendChunk(csid: 3, typeId: 20, streamId: 0, payload: body)
    }

    private func sendCreateStream() throws {
        var body = Data()
        Self.amf0String(&body, "createStream")
        Self.amf0Number(&body, 2.0)
        body.append(0x05) // Null
        try sendChunk(csid: 3, typeId: 20, streamId: 0, payload: body)
    }

    private func sendPlay(streamId: UInt32, streamName: String) throws {
        var body = Data()
        Self.amf0String(&body, "play")
        Self.amf0Number(&body, 0.0)
        body.append(0x05) // Null
        Self.amf0String(&body, streamName)
        Self.amf0Number(&body, -2000.0)
        try sendChunk(csid: 8, typeId: 20, streamId: streamId, payload: body)
    }

    private func readMessage(deadlineNs: UInt64) throws -> RtmpMessage {
        while true {
            let b0 = try readExact(1, deadlineNs: deadlineNs)[0]
            let fmt = (b0 >> 6) & 0x03
            var csid = UInt32(b0 & 0x3F)
            if csid == 0 {
                csid = UInt32(try readExact(1, deadlineNs: deadlineNs)[0]) + 64
            } else if csid == 1 {
                let ext = try readExact(2, deadlineNs: deadlineNs)
                csid = UInt32(ext[0]) + UInt32(ext[1]) * 256 + 64
            }
            var state = chunks[csid] ?? ChunkState()
            switch fmt {
            case 0:
                let h = try readExact(11, deadlineNs: deadlineNs)
                let ts = (UInt32(h[0]) << 16) | (UInt32(h[1]) << 8) | UInt32(h[2])
                state.messageLength = (Int(h[3]) << 16) | (Int(h[4]) << 8) | Int(h[5])
                state.messageTypeId = h[6]
                state.messageStreamId = UInt32(h[7]) | (UInt32(h[8]) << 8) | (UInt32(h[9]) << 16) | (UInt32(h[10]) << 24)
                state.hasExtendedTs = (ts == 0x00FF_FFFF)
                state.timestamp = state.hasExtendedTs ? readUInt32BE(try readExact(4, deadlineNs: deadlineNs)) : ts
                state.timestampDelta = 0
                state.payload.removeAll(keepingCapacity: true)
            case 1:
                let h = try readExact(7, deadlineNs: deadlineNs)
                let delta = (UInt32(h[0]) << 16) | (UInt32(h[1]) << 8) | UInt32(h[2])
                state.messageLength = (Int(h[3]) << 16) | (Int(h[4]) << 8) | Int(h[5])
                state.messageTypeId = h[6]
                state.hasExtendedTs = (delta == 0x00FF_FFFF)
                state.timestampDelta = state.hasExtendedTs ? readUInt32BE(try readExact(4, deadlineNs: deadlineNs)) : delta
                state.timestamp &+= state.timestampDelta
                state.payload.removeAll(keepingCapacity: true)
            case 2:
                let h = try readExact(3, deadlineNs: deadlineNs)
                let delta = (UInt32(h[0]) << 16) | (UInt32(h[1]) << 8) | UInt32(h[2])
                state.hasExtendedTs = (delta == 0x00FF_FFFF)
                state.timestampDelta = state.hasExtendedTs ? readUInt32BE(try readExact(4, deadlineNs: deadlineNs)) : delta
                state.timestamp &+= state.timestampDelta
                state.payload.removeAll(keepingCapacity: true)
            default:
                if state.payload.isEmpty {
                    if state.hasExtendedTs {
                        _ = try readExact(4, deadlineNs: deadlineNs)
                    }
                    state.timestamp &+= state.timestampDelta
                } else if state.hasExtendedTs {
                    _ = try readExact(4, deadlineNs: deadlineNs)
                }
            }
            guard state.messageLength >= 0 && state.messageLength <= 8 * 1024 * 1024 else {
                throw CoreError.Budget
            }
            let remaining = state.messageLength - state.payload.count
            let toRead = min(inChunkSize, max(0, remaining))
            if toRead > 0 {
                state.payload.append(try readExact(toRead, deadlineNs: deadlineNs))
            }
            let complete = state.payload.count >= state.messageLength
            let msgPayload = complete ? state.payload : Data()
            if complete { state.payload = Data() }
            chunks[csid] = state
            if !complete { continue }

            // Handle RTMP protocol control messages inline.
            if state.messageTypeId == 1 && msgPayload.count >= 4 {
                let sz = Int(readUInt32BE(msgPayload) & 0x7FFF_FFFF)
                if sz > 0 && sz <= 16 * 1024 * 1024 { inChunkSize = sz }
                continue
            }
            if state.messageTypeId == 5 && msgPayload.count >= 4 {
                windowAckSize = UInt64(readUInt32BE(msgPayload))
                continue
            }
            if state.messageTypeId == 4 && msgPayload.count >= 6 {
                let ev = (UInt16(msgPayload[0]) << 8) | UInt16(msgPayload[1])
                if ev == 6 { try? sendPingResponse(msgPayload.subdata(in: 2..<6)) }
                continue
            }
            return RtmpMessage(typeId: state.messageTypeId, timestamp: state.timestamp, streamId: state.messageStreamId, payload: msgPayload)
        }
    }

    private func readUInt32BE(_ d: Data) -> UInt32 {
        (UInt32(d[0]) << 24) | (UInt32(d[1]) << 16) | (UInt32(d[2]) << 8) | UInt32(d[3])
    }

    private static func amf0String(_ out: inout Data, _ s: String) {
        let utf8 = Array(s.utf8)
        out.append(0x02)
        out.append(UInt8((utf8.count >> 8) & 0xFF))
        out.append(UInt8(utf8.count & 0xFF))
        out.append(contentsOf: utf8)
    }

    private static func amf0Number(_ out: inout Data, _ v: Double) {
        out.append(0x00)
        var bits = v.bitPattern.bigEndian
        withUnsafeBytes(of: &bits) { out.append(contentsOf: $0) }
    }

    private static func amf0PropKey(_ out: inout Data, _ k: String) {
        let utf8 = Array(k.utf8)
        out.append(UInt8((utf8.count >> 8) & 0xFF))
        out.append(UInt8(utf8.count & 0xFF))
        out.append(contentsOf: utf8)
    }

    private static func amf0PropString(_ out: inout Data, _ k: String, _ v: String) {
        amf0PropKey(&out, k); amf0String(&out, v)
    }

    private static func amf0PropNumber(_ out: inout Data, _ k: String, _ v: Double) {
        amf0PropKey(&out, k); amf0Number(&out, v)
    }

    private static func amf0PropBool(_ out: inout Data, _ k: String, _ v: Bool) {
        amf0PropKey(&out, k); out.append(0x01); out.append(v ? 1 : 0)
    }

    private static func readFirstAmf0String(_ data: Data) -> String? {
        guard data.count >= 3, data[0] == 0x02 else { return nil }
        let len = (Int(data[1]) << 8) | Int(data[2])
        guard 3 + len <= data.count else { return nil }
        return String(bytes: data[3..<(3 + len)], encoding: .utf8)
    }

    private static func readAmf0NumberAt(_ data: Data, index: Int) -> Double? {
        var pos = 0
        var cur = 0
        while pos < data.count {
            let t = data[pos]; pos += 1
            switch t {
            case 0x00:
                guard pos + 8 <= data.count else { return nil }
                var bits: UInt64 = 0
                for i in 0..<8 { bits = (bits << 8) | UInt64(data[pos + i]) }
                pos += 8
                if cur == index { return Double(bitPattern: bits) }
            case 0x01:
                pos += 1
            case 0x02:
                guard pos + 2 <= data.count else { return nil }
                let len = (Int(data[pos]) << 8) | Int(data[pos + 1])
                pos += 2 + len
            case 0x05, 0x06:
                break
            case 0x03:
                while pos + 3 <= data.count {
                    let klen = (Int(data[pos]) << 8) | Int(data[pos + 1])
                    if klen == 0 && data[pos + 2] == 0x09 { pos += 3; break }
                    pos += 2 + klen
                    guard pos < data.count else { return nil }
                    let vt = data[pos]; pos += 1
                    if vt == 0x00 { pos += 8 }
                    else if vt == 0x01 { pos += 1 }
                    else if vt == 0x02 && pos + 2 <= data.count {
                        let vl = (Int(data[pos]) << 8) | Int(data[pos + 1]); pos += 2 + vl
                    } else if vt == 0x05 || vt == 0x06 {
                    } else { return nil }
                }
            default:
                return nil
            }
            cur += 1
        }
        return nil
    }
}
