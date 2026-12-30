import Darwin
import Foundation
import Network
import VideoToolbox

/// Direct-protocol live transport for tvOS supporting:
/// - UDP / IGMP multicast & unicast MPEG-TS (`udp://`, `udp://@`, `igmp://`, IPv4/IPv6/hostname)
/// - RTP multicast & unicast MPEG-TS (`rtp://`, `rtp://@`, with auto-detection for raw TS vs RTP)
/// - RTSP & RTSPS (TLS) TCP interleaved (`rtsp://`, `rtsps://`)
/// - RTMP & RTMPS (TLS) live FLV streams (`rtmp://`, `rtmps://`), outputting standard FLV bytes
///   directly into TVEngine's native FLV demuxer.
final class TVEDirectStreamReader: @unchecked Sendable {
    enum Mode {
        case udp(rtp: Bool)
        case rtsp(tls: Bool)
        case rtmp(tls: Bool)
    }

    static func mode(for url: URL) -> Mode? {
        switch url.scheme?.lowercased() {
        case "udp", "igmp": return .udp(rtp: false)
        case "rtp": return .udp(rtp: true)
        case "rtsp": return .rtsp(tls: false)
        case "rtsps": return .rtsp(tls: true)
        case "rtmp": return .rtmp(tls: false)
        case "rtmps": return .rtmp(tls: true)
        default: return nil
        }
    }

    private let url: URL
    private let mode: Mode
    private let userAgent: String
    private let lock = NSLock()
    private var cancelled = false
    private var fd: Int32 = -1
    private var activeConnection: DirectStreamConnection?
    private var worker: Thread?

    init?(url: URL, userAgent: String? = nil) {
        let normalized = TVERequestHeaders.normalizeLiveURL(url)
        guard let mode = Self.mode(for: normalized) else { return nil }
        self.url = normalized
        self.mode = mode
        if let ua = userAgent?.trimmingCharacters(in: .whitespacesAndNewlines), !ua.isEmpty {
            self.userAgent = ua
        } else {
            self.userAgent = "TVEngine/1.0"
        }
    }

    func start(
        onData: @escaping @Sendable (Data) -> Void,
        onClosed: @escaping @Sendable (Error?) -> Void
    ) {
        let thread = Thread { [weak self] in
            guard let self else { return }
            let error: Error?
            switch self.mode {
            case .udp(let expectRtp):
                error = self.runUdpLoop(expectRtp: expectRtp, onData: onData)
            case .rtsp(let tls):
                error = self.runRtspLoop(initialTls: tls, onData: onData)
            case .rtmp(let tls):
                error = self.runRtmpLoop(tls: tls, onData: onData)
            }
            onClosed(error)
        }
        thread.name = "tve.direct.stream"
        thread.qualityOfService = .userInitiated
        lock.withLock { worker = thread }
        thread.start()
    }

    func cancel() {
        let (activeFd, conn) = lock.withLock { () -> (Int32, DirectStreamConnection?) in
            cancelled = true
            let currentFd = fd
            fd = -1
            let currentConn = activeConnection
            activeConnection = nil
            return (currentFd, currentConn)
        }
        if activeFd >= 0 {
            shutdown(activeFd, SHUT_RDWR)
            close(activeFd)
        }
        conn?.close()
    }

    private var isCancelled: Bool { lock.withLock { cancelled } }

    private func setSocket(_ newFd: Int32) -> Bool {
        lock.withLock {
            if cancelled { return false }
            fd = newFd
            return true
        }
    }

    private func clearSocket(_ expected: Int32) {
        let shouldClose = lock.withLock { () -> Bool in
            if fd == expected {
                fd = -1
                return true
            }
            return false
        }
        if shouldClose && expected >= 0 {
            close(expected)
        }
    }

    private func setConnection(_ conn: DirectStreamConnection?) -> Bool {
        lock.withLock {
            if cancelled { return false }
            activeConnection = conn
            return true
        }
    }

    private func clearConnection(_ conn: DirectStreamConnection) {
        lock.withLock {
            if activeConnection === conn { activeConnection = nil }
        }
        conn.close()
    }

    // MARK: - RTP Header Stripping & TS Auto-Detection

    static func datagram(_ bytes: [UInt8], count: Int, rtp: Bool) -> Data? {
        guard count > 0, count <= bytes.count else { return nil }
        return bytes.withUnsafeBufferPointer {
            extractTsPayload(from: UnsafeBufferPointer(rebasing: $0.prefix(count)), expectRtp: rtp)
        }
    }

    private static func extractTsPayload(from packet: UnsafeBufferPointer<UInt8>, expectRtp: Bool) -> Data? {
        let count = packet.count
        guard count > 0, let base = packet.baseAddress else { return nil }
        // A four-byte M2TS arrival timestamp can resemble an RTP header.
        func prefixedTS(_ start: Int, _ size: Int) -> Bool {
            guard size >= 192, base[start + 4] == 0x47, base[start + 7] & 0x30 != 0 else { return false }
            return (size % 192 == 0 && (size == 192 || base[start + 196] == 0x47))
                || (size % 208 == 0 && (size == 208 || base[start + 212] == 0x47))
        }
        if (base[0] == 0x47 && count >= 188) || prefixedTS(0, count) {
            return Data(bytes: base, count: count)
        }
        // RFC 3550 RTP header: V=2 (bits 0..1 == 2), at least 12 bytes.
        if count >= 12 && (base[0] >> 6) == 2 {
            let padding = (base[0] & 0x20) != 0
            let hasExt = (base[0] & 0x10) != 0
            let csrcCount = Int(base[0] & 0x0F)
            var offset = 12 + csrcCount * 4
            if offset > count { return nil }
            if hasExt {
                guard offset + 4 <= count else { return nil }
                let extWords = (Int(base[offset + 2]) << 8) | Int(base[offset + 3])
                offset += 4 + extWords * 4
            }
            if offset >= count { return nil }
            var end = count
            if padding {
                let padLen = Int(base[end - 1])
                if padLen == 0 || end - padLen < offset { return nil }
                end -= padLen
            }
            if end > offset {
                if expectRtp || base[offset] == 0x47 || prefixedTS(offset, end - offset) {
                    return Data(bytes: base + offset, count: end - offset)
                }
            }
        }
        if !expectRtp || base[0] == 0x47 {
            return Data(bytes: base, count: count)
        }
        return nil
    }

    // MARK: - UDP / RTP Multicast & Unicast (IPv4, IPv6, Hostname)

    private func runUdpLoop(expectRtp: Bool, onData: @Sendable (Data) -> Void) -> Error? {
        guard let host = url.host, !host.isEmpty,
              let port = url.port, (1...65535).contains(port) else {
            return CoreError.InvalidIdentity
        }

        var hints = addrinfo()
        hints.ai_family = AF_UNSPEC
        hints.ai_socktype = SOCK_DGRAM
        hints.ai_protocol = IPPROTO_UDP
        var res: UnsafeMutablePointer<addrinfo>?
        guard getaddrinfo(host, String(port), &hints, &res) == 0, let first = res else {
            return CoreError.HostFailure
        }
        defer { freeaddrinfo(res) }

        let family = first.pointee.ai_family
        guard family == AF_INET || family == AF_INET6 else { return CoreError.InvalidIdentity }
        let sock = socket(family, SOCK_DGRAM, IPPROTO_UDP)
        guard sock >= 0 else { return CoreError.HostFailure }
        guard setSocket(sock) else { close(sock); return nil }

        var yes: Int32 = 1
        setsockopt(sock, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        setsockopt(sock, SOL_SOCKET, SO_REUSEPORT, &yes, socklen_t(MemoryLayout<Int32>.size))
        var rcvBuf: Int32 = 2 * 1024 * 1024
        setsockopt(sock, SOL_SOCKET, SO_RCVBUF, &rcvBuf, socklen_t(MemoryLayout<Int32>.size))
        var tv = timeval(tv_sec: 0, tv_usec: 250_000)
        setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var joinedV4: [ip_mreq] = []
        var joinedV6: [ipv6_mreq] = []

        if family == AF_INET {
            let targetV4 = first.pointee.ai_addr.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                $0.pointee.sin_addr
            }
            let hostOrderIP = UInt32(bigEndian: targetV4.s_addr)
            let isMulticast = (hostOrderIP & 0xF000_0000) == 0xE000_0000

            var bindAddr = sockaddr_in()
            bindAddr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            bindAddr.sin_family = sa_family_t(AF_INET)
            bindAddr.sin_port = UInt16(port).bigEndian
            // Try binding the multicast group IP first so the kernel isolates same-port channels.
            bindAddr.sin_addr = isMulticast ? targetV4 : in_addr(s_addr: INADDR_ANY.bigEndian)
            var bindOk = withUnsafePointer(to: &bindAddr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    bind(sock, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
                }
            }
            if bindOk != 0 && isMulticast {
                bindAddr.sin_addr = in_addr(s_addr: INADDR_ANY.bigEndian)
                bindOk = withUnsafePointer(to: &bindAddr) { ptr in
                    ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        bind(sock, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
                    }
                }
            }
            guard bindOk == 0 else { clearSocket(sock); return CoreError.HostFailure }

            if isMulticast {
                // Join all active multicast-capable non-loopback IPv4 interfaces, with fallback to INADDR_ANY.
                var ifaddrsPtr: UnsafeMutablePointer<ifaddrs>?
                if getifaddrs(&ifaddrsPtr) == 0, let head = ifaddrsPtr {
                    defer { freeifaddrs(head) }
                    var cursor: UnsafeMutablePointer<ifaddrs>? = head
                    while let ifa = cursor {
                        let flags = Int32(ifa.pointee.ifa_flags)
                        if (flags & IFF_UP) != 0, (flags & IFF_LOOPBACK) == 0, (flags & IFF_MULTICAST) != 0,
                           let sa = ifa.pointee.ifa_addr, sa.pointee.sa_family == sa_family_t(AF_INET) {
                            let ifaceAddr = sa.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { $0.pointee.sin_addr }
                            var mreq = ip_mreq(imr_multiaddr: targetV4, imr_interface: ifaceAddr)
                            if setsockopt(sock, IPPROTO_IP, IP_ADD_MEMBERSHIP, &mreq, socklen_t(MemoryLayout<ip_mreq>.size)) == 0 {
                                joinedV4.append(mreq)
                            }
                        }
                        cursor = ifa.pointee.ifa_next
                    }
                }
                if joinedV4.isEmpty {
                    var mreq = ip_mreq(imr_multiaddr: targetV4, imr_interface: in_addr(s_addr: INADDR_ANY.bigEndian))
                    guard setsockopt(sock, IPPROTO_IP, IP_ADD_MEMBERSHIP, &mreq, socklen_t(MemoryLayout<ip_mreq>.size)) == 0 else {
                        clearSocket(sock)
                        return CoreError.HostFailure
                    }
                    joinedV4.append(mreq)
                }
            }
        } else {
            let targetV6 = first.pointee.ai_addr.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
                $0.pointee.sin6_addr
            }
            let isMulticastV6 = withUnsafeBytes(of: targetV6) { $0[0] == 0xFF }

            var bindAddr6 = sockaddr_in6()
            bindAddr6.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
            bindAddr6.sin6_family = sa_family_t(AF_INET6)
            bindAddr6.sin6_port = UInt16(port).bigEndian
            bindAddr6.sin6_addr = isMulticastV6 ? targetV6 : in6addr_any
            var bindOk = withUnsafePointer(to: &bindAddr6) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    bind(sock, $0, socklen_t(MemoryLayout<sockaddr_in6>.size))
                }
            }
            if bindOk != 0 && isMulticastV6 {
                bindAddr6.sin6_addr = in6addr_any
                bindOk = withUnsafePointer(to: &bindAddr6) { ptr in
                    ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        bind(sock, $0, socklen_t(MemoryLayout<sockaddr_in6>.size))
                    }
                }
            }
            guard bindOk == 0 else { clearSocket(sock); return CoreError.HostFailure }

            if isMulticastV6 {
                var seenIdx = Set<UInt32>()
                var ifaddrsPtr: UnsafeMutablePointer<ifaddrs>?
                if getifaddrs(&ifaddrsPtr) == 0, let head = ifaddrsPtr {
                    defer { freeifaddrs(head) }
                    var cursor: UnsafeMutablePointer<ifaddrs>? = head
                    while let ifa = cursor {
                        let flags = Int32(ifa.pointee.ifa_flags)
                        if (flags & IFF_UP) != 0, (flags & IFF_LOOPBACK) == 0, (flags & IFF_MULTICAST) != 0,
                           let sa = ifa.pointee.ifa_addr, sa.pointee.sa_family == sa_family_t(AF_INET6),
                           let name = ifa.pointee.ifa_name {
                            let idx = if_nametoindex(name)
                            if idx > 0 && seenIdx.insert(idx).inserted {
                                var mreq = ipv6_mreq(ipv6mr_multiaddr: targetV6, ipv6mr_interface: idx)
                                if setsockopt(sock, IPPROTO_IPV6, IPV6_JOIN_GROUP, &mreq, socklen_t(MemoryLayout<ipv6_mreq>.size)) == 0 {
                                    joinedV6.append(mreq)
                                }
                            }
                        }
                        cursor = ifa.pointee.ifa_next
                    }
                }
                if joinedV6.isEmpty {
                    var mreq = ipv6_mreq(ipv6mr_multiaddr: targetV6, ipv6mr_interface: 0)
                    guard setsockopt(sock, IPPROTO_IPV6, IPV6_JOIN_GROUP, &mreq, socklen_t(MemoryLayout<ipv6_mreq>.size)) == 0 else {
                        clearSocket(sock)
                        return CoreError.HostFailure
                    }
                    joinedV6.append(mreq)
                }
            }
        }

        defer {
            for var mreq in joinedV4 {
                _ = setsockopt(sock, IPPROTO_IP, IP_DROP_MEMBERSHIP, &mreq, socklen_t(MemoryLayout<ip_mreq>.size))
            }
            for var mreq in joinedV6 {
                _ = setsockopt(sock, IPPROTO_IPV6, IPV6_LEAVE_GROUP, &mreq, socklen_t(MemoryLayout<ipv6_mreq>.size))
            }
            clearSocket(sock)
        }

        var buffer = [UInt8](repeating: 0, count: 65_536)
        while !isCancelled {
            let received = buffer.withUnsafeMutableBufferPointer { buf in
                recv(sock, buf.baseAddress, buf.count, 0)
            }
            if received > 0 {
                let payload = buffer.withUnsafeBufferPointer { buf in
                    Self.extractTsPayload(from: UnsafeBufferPointer(start: buf.baseAddress, count: received), expectRtp: expectRtp)
                }
                if let payload, !payload.isEmpty {
                    onData(payload)
                }
            } else if received < 0 {
                let err = errno
                if err == EAGAIN || err == EWOULDBLOCK || err == EINTR { continue }
                return isCancelled ? nil : CoreError.HostFailure
            } else {
                break
            }
        }
        return nil
    }

    // MARK: - RTSP & RTSPS (TCP/TLS Interleaved)

    private static let maxRtspRedirects = 5

    private struct RtspResponse {
        let status: Int
        let session: String?
        let timeoutSec: Int
        let contentBase: String?
        let contentLocation: String?
        let location: String?
        let transport: String?
        let body: String
    }

    private func runRtspLoop(initialTls: Bool, onData: @Sendable (Data) -> Void) -> Error? {
        var currentURL = url
        var currentTls = initialTls

        for hop in 0...Self.maxRtspRedirects {
            guard !isCancelled else { return nil }
            guard let host = currentURL.host, !host.isEmpty else { return CoreError.InvalidIdentity }
            let port = currentURL.port ?? (currentTls ? 322 : 554)
            guard (1...65535).contains(port) else { return CoreError.InvalidIdentity }

            let conn = DirectStreamConnection(host: host, port: UInt16(port), tls: currentTls)
            guard setConnection(conn) else { conn.close(); return nil }
            if let connectErr = conn.connect(timeoutSec: 5.0) {
                clearConnection(conn)
                return isCancelled ? nil : connectErr
            }

            var cseq = 1
            var sessionID: String?
            let baseURL = currentURL.absoluteString
            var streamControlURL = baseURL
            var rtpChannel: UInt8 = 0
            var useOptionsKeepAlive = false

            func closeAttempt() {
                if let sessionID {
                    _ = sendRtspRequest(conn, method: "TEARDOWN", target: baseURL, cseq: &cseq, session: sessionID, extra: [])
                }
                clearConnection(conn)
            }

            // 1. OPTIONS (non-fatal if server returns 405/501)
            guard sendRtspRequest(conn, method: "OPTIONS", target: baseURL, cseq: &cseq, session: nil, extra: []),
                  let optResp = readRtspResponse(conn) else {
                closeAttempt()
                return isCancelled ? nil : CoreError.HostFailure
            }
            if isRtspRedirect(optResp.status) {
                closeAttempt()
                guard let next = resolveRtspRedirect(base: currentURL, location: optResp.location, hop: hop) else {
                    return TVERustMediaFailure.protocolCode("rtsp-redirect")
                }
                currentURL = next
                currentTls = next.scheme?.lowercased() == "rtsps"
                continue
            }
            if (401...404).contains(optResp.status) {
                closeAttempt()
                return TVERustMediaFailure.protocolCode("rtsp-\(optResp.status)")
            }

            // 2. DESCRIBE (SAT>IP servers like FRITZ!Box may return 405/501 and accept direct SETUP)
            guard sendRtspRequest(conn, method: "DESCRIBE", target: baseURL, cseq: &cseq, session: nil,
                                  extra: ["Accept: application/sdp"]),
                  let descResp = readRtspResponse(conn) else {
                closeAttempt()
                return isCancelled ? nil : CoreError.HostFailure
            }
            if isRtspRedirect(descResp.status) {
                closeAttempt()
                guard let next = resolveRtspRedirect(base: currentURL, location: descResp.location, hop: hop) else {
                    return TVERustMediaFailure.protocolCode("rtsp-redirect")
                }
                currentURL = next
                currentTls = next.scheme?.lowercased() == "rtsps"
                continue
            }
            if descResp.status == 200 {
                let effectiveBase = (descResp.contentBase ?? descResp.contentLocation ?? baseURL)
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                if let control = parseSdpControl(descResp.body, baseURL: effectiveBase) {
                    streamControlURL = control
                }
            } else if descResp.status != 405 && descResp.status != 501 {
                closeAttempt()
                return TVERustMediaFailure.protocolCode("rtsp-\(descResp.status)")
            }

            // 3. SETUP (TCP interleaved)
            guard sendRtspRequest(conn, method: "SETUP", target: streamControlURL, cseq: &cseq, session: nil,
                                  extra: ["Transport: RTP/AVP/TCP;unicast;interleaved=0-1"]),
                  let setupResp = readRtspResponse(conn) else {
                closeAttempt()
                return isCancelled ? nil : CoreError.HostFailure
            }
            if isRtspRedirect(setupResp.status) {
                closeAttempt()
                guard let next = resolveRtspRedirect(base: currentURL, location: setupResp.location, hop: hop) else {
                    return TVERustMediaFailure.protocolCode("rtsp-redirect")
                }
                currentURL = next
                currentTls = next.scheme?.lowercased() == "rtsps"
                continue
            }
            guard setupResp.status == 200 else {
                closeAttempt()
                return TVERustMediaFailure.protocolCode("rtsp-\(setupResp.status)")
            }
            sessionID = setupResp.session
            rtpChannel = parseInterleavedRtpChannel(setupResp.transport)
            let keepAliveInterval = max(10.0, Double(min(60, setupResp.timeoutSec)) * 0.5)

            // 4. PLAY (retry without Range if live server returns 457/455)
            guard sendRtspRequest(conn, method: "PLAY", target: baseURL, cseq: &cseq, session: sessionID,
                                  extra: ["Range: npt=0.000-"]),
                  var playResp = readRtspResponse(conn) else {
                closeAttempt()
                return isCancelled ? nil : CoreError.HostFailure
            }
            if playResp.status == 457 || playResp.status == 455 {
                guard sendRtspRequest(conn, method: "PLAY", target: baseURL, cseq: &cseq, session: sessionID, extra: []),
                      let retryResp = readRtspResponse(conn) else {
                    closeAttempt()
                    return isCancelled ? nil : CoreError.HostFailure
                }
                playResp = retryResp
            }
            if isRtspRedirect(playResp.status) {
                closeAttempt()
                guard let next = resolveRtspRedirect(base: currentURL, location: playResp.location, hop: hop) else {
                    return TVERustMediaFailure.protocolCode("rtsp-redirect")
                }
                currentURL = next
                currentTls = next.scheme?.lowercased() == "rtsps"
                continue
            }
            guard playResp.status == 200 else {
                closeAttempt()
                return TVERustMediaFailure.protocolCode("rtsp-\(playResp.status)")
            }

            defer { closeAttempt() }

            var lastKeepAlive = Date()
            while !isCancelled {
                if let sess = sessionID, Date().timeIntervalSince(lastKeepAlive) >= keepAliveInterval {
                    let method = useOptionsKeepAlive ? "OPTIONS" : "GET_PARAMETER"
                    _ = sendRtspRequest(conn, method: method, target: baseURL, cseq: &cseq, session: sess, extra: [])
                    lastKeepAlive = Date()
                }
                guard let lead = conn.readByte(timeoutSec: 1.0) else {
                    if conn.lastTimedOut { continue }
                    return isCancelled ? nil : CoreError.HostFailure
                }
                if lead == 0x24 { // '$' interleaved RTP/RTCP frame
                    guard let hdr = conn.readExact(count: 3, timeoutSec: 4.0) else {
                        if isCancelled { return nil }
                        return conn.lastTimedOut ? TVERustMediaFailure.protocolCode("rtsp-stalled") : CoreError.HostFailure
                    }
                    let channel = hdr[0]
                    let length = (Int(hdr[1]) << 8) | Int(hdr[2])
                    if length == 0 { continue }
                    guard let frame = conn.readExact(count: length, timeoutSec: 4.0) else {
                        if isCancelled { return nil }
                        return conn.lastTimedOut ? TVERustMediaFailure.protocolCode("rtsp-stalled") : CoreError.HostFailure
                    }
                    if channel == rtpChannel {
                        let payload = frame.withUnsafeBytes { raw -> Data? in
                            let typed = raw.bindMemory(to: UInt8.self)
                            return Self.extractTsPayload(from: typed, expectRtp: true)
                        }
                        if let payload, !payload.isEmpty {
                            onData(payload)
                        }
                    }
                } else {
                    let status = drainRtspMessage(conn, firstByte: lead)
                    if status == 451 || status == 501 || status == 405 {
                        useOptionsKeepAlive = true
                    }
                }
            }
            return nil
        }
        return TVERustMediaFailure.protocolCode("rtsp-redirect")
    }

    private func isRtspRedirect(_ status: Int) -> Bool {
        status == 301 || status == 302 || status == 303 || status == 307 || status == 308
    }

    private func resolveRtspRedirect(base: URL, location: String?, hop: Int) -> URL? {
        guard hop < Self.maxRtspRedirects,
              let raw = location?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return nil
        }
        let resolved = URL(string: raw, relativeTo: base)?.absoluteURL
        guard let next = resolved,
              let scheme = next.scheme?.lowercased(),
              (scheme == "rtsp" || scheme == "rtsps"),
              next.host != nil, next.user == nil, next.password == nil else {
            return nil
        }
        return next
    }

    private func parseInterleavedRtpChannel(_ transport: String?) -> UInt8 {
        guard let transport else { return 0 }
        for part in transport.split(separator: ";") {
            let trimmed = part.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.lowercased().hasPrefix("interleaved=") {
                let spec = trimmed.dropFirst("interleaved=".count)
                let first = spec.split(separator: "-").first.map(String.init) ?? ""
                if let ch = UInt8(first.trimmingCharacters(in: .whitespaces)) {
                    return ch
                }
            }
        }
        return 0
    }

    private func sendRtspRequest(
        _ conn: DirectStreamConnection, method: String, target: String, cseq: inout Int,
        session: String?, extra: [String]
    ) -> Bool {
        var lines = ["\(method) \(target) RTSP/1.0", "CSeq: \(cseq)", "User-Agent: \(userAgent)"]
        if let session { lines.append("Session: \(session)") }
        lines.append(contentsOf: extra)
        let raw = lines.joined(separator: "\r\n") + "\r\n\r\n"
        cseq += 1
        return conn.writeAll(Data(raw.utf8), timeoutSec: 4.0)
    }

    private func readRtspResponse(_ conn: DirectStreamConnection) -> RtspResponse? {
        var headerBytes = Data()
        while headerBytes.count < 16_384 && !isCancelled {
            guard let byte = conn.readByte(timeoutSec: 5.0) else { return nil }
            if headerBytes.isEmpty && byte == 0x24 {
                // Skip interleaved media arriving ahead of RTSP response
                guard let hdr = conn.readExact(count: 3, timeoutSec: 4.0) else { return nil }
                let len = (Int(hdr[1]) << 8) | Int(hdr[2])
                if len > 0, conn.readExact(count: len, timeoutSec: 4.0) == nil { return nil }
                continue
            }
            headerBytes.append(byte)
            if headerBytes.count >= 4 {
                let tail = headerBytes.suffix(4)
                if tail.elementsEqual([0x0D, 0x0A, 0x0D, 0x0A]) { break }
            }
        }
        guard let text = String(data: headerBytes, encoding: .utf8) else { return nil }
        let lines = text.components(separatedBy: "\r\n")
        guard let first = lines.first else { return nil }
        let parts = first.split(separator: " ")
        guard parts.count >= 2, let status = Int(parts[1]) else { return nil }

        var contentLength = 0
        var session: String?
        var timeoutSec = 60
        var contentBase: String?
        var contentLocation: String?
        var location: String?
        var transport: String?
        for line in lines.dropFirst() {
            guard let colon = line.firstIndex(of: ":") else { continue }
            let key = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
            let val = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            switch key {
            case "content-length": contentLength = Int(val) ?? 0
            case "content-base": contentBase = val
            case "content-location": contentLocation = val
            case "location": location = val
            case "transport": transport = val
            case "session":
                let segs = val.split(separator: ";")
                session = segs.first.map { $0.trimmingCharacters(in: .whitespaces) }
                for seg in segs.dropFirst() {
                    let t = seg.trimmingCharacters(in: .whitespaces).lowercased()
                    if t.hasPrefix("timeout="), let sec = Int(t.dropFirst("timeout=".count)), sec > 0 {
                        timeoutSec = sec
                    }
                }
            default: break
            }
        }
        var body = ""
        if contentLength > 0 && contentLength <= 65_536 {
            if let bodyData = conn.readExact(count: contentLength, timeoutSec: 5.0) {
                body = String(decoding: bodyData, as: UTF8.self)
            }
        }
        return RtspResponse(
            status: status, session: session, timeoutSec: timeoutSec,
            contentBase: contentBase, contentLocation: contentLocation,
            location: location, transport: transport, body: body
        )
    }

    private func drainRtspMessage(_ conn: DirectStreamConnection, firstByte: UInt8) -> Int? {
        var headerBytes = Data([firstByte])
        while headerBytes.count < 4096 && !isCancelled {
            guard let byte = conn.readByte(timeoutSec: 2.0) else { return nil }
            headerBytes.append(byte)
            if headerBytes.count >= 4 {
                let tail = headerBytes.suffix(4)
                if tail.elementsEqual([0x0D, 0x0A, 0x0D, 0x0A]) { break }
            }
        }
        let text = String(decoding: headerBytes, as: UTF8.self)
        let lines = text.components(separatedBy: "\r\n")
        let first = lines.first ?? ""
        let status: Int? = first.hasPrefix("RTSP/") ? first.split(separator: " ").dropFirst().first.flatMap { Int($0) } : nil
        var contentLength = 0
        for line in lines.dropFirst() {
            guard let colon = line.firstIndex(of: ":") else { continue }
            if line[..<colon].trimmingCharacters(in: .whitespaces).lowercased() == "content-length" {
                contentLength = Int(line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)) ?? 0
            }
        }
        if contentLength > 0 && contentLength <= 65_536 {
            _ = conn.readExact(count: contentLength, timeoutSec: 2.0)
        }
        return status
    }

    private func parseSdpControl(_ sdp: String, baseURL: String) -> String? {
        var inMedia = false
        var currentMediaIsMp2t = false
        var currentMediaControl: String?
        var mp2tControl: String?
        var firstMediaControl: String?
        var sessionFallback: String?

        func commitSection() {
            guard let ctrl = currentMediaControl else { return }
            if currentMediaIsMp2t && mp2tControl == nil { mp2tControl = ctrl }
            if firstMediaControl == nil { firstMediaControl = ctrl }
        }

        for raw in sdp.components(separatedBy: .newlines) {
            let line = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if line.hasPrefix("m=") {
                commitSection()
                inMedia = true
                currentMediaControl = nil
                let tokens = line.dropFirst(2).split(whereSeparator: \.isWhitespace)
                currentMediaIsMp2t = tokens.dropFirst(3).contains { $0 == "33" }
            } else if inMedia && line.lowercased().hasPrefix("a=rtpmap:") {
                if line.lowercased().contains("mp2t") { currentMediaIsMp2t = true }
            } else if line.hasPrefix("a=control:") {
                let value = String(line.dropFirst("a=control:".count))
                guard let resolved = TVELiveProtocol.resolveSdpControlURL(baseURL: baseURL, controlValue: value) else { continue }
                if inMedia { currentMediaControl = resolved }
                else { sessionFallback = resolved }
            }
        }
        commitSection()
        return mp2tControl ?? firstMediaControl ?? sessionFallback
    }

    // MARK: - RTMP & RTMPS -> FLV Live Stream

    private struct RtmpChunkState {
        var timestamp: UInt64 = 0
        var timestampDelta: UInt64 = 0
        var messageLength: Int = 0
        var messageTypeId: UInt8 = 0
        var messageStreamId: UInt32 = 0
        var extendedTimestamp: Bool = false
        var buffer = Data()
    }

    private struct RtmpMessage {
        let typeId: UInt8
        let timestamp: UInt64
        let streamId: UInt32
        let payload: Data
    }

    private static let flvHeader = Data([
        0x46, 0x4C, 0x56, 0x01, // "FLV", v1
        0x05,                   // audio + video
        0x00, 0x00, 0x00, 0x09, // header len = 9
        0x00, 0x00, 0x00, 0x00, // PreviousTagSize0 = 0
    ])

    private static let maxRtmpRedirects = 3
    private static let standardRtmpFlashVer = "FMLE/3.0 (compatible; TVEngine)"

    private func runRtmpLoop(tls: Bool, onData: @Sendable (Data) -> Void) -> Error? {
        var currentURL = url
        var currentTls = tls
        for hop in 0...Self.maxRtmpRedirects {
            if isCancelled { return nil }
            switch runRtmpSession(targetURL: currentURL, tls: currentTls, onData: onData) {
            case .finished(let err):
                return err
            case .redirect(let nextURL):
                if hop >= Self.maxRtmpRedirects {
                    return TVERustMediaFailure.protocolCode("rtmp-rejected")
                }
                currentURL = nextURL
                currentTls = nextURL.scheme?.lowercased() == "rtmps"
            }
        }
        return TVERustMediaFailure.protocolCode("rtmp-rejected")
    }

    private enum RtmpSessionOutcome {
        case finished(Error?)
        case redirect(URL)
    }

    private func runRtmpSession(targetURL: URL, tls: Bool, onData: @Sendable (Data) -> Void) -> RtmpSessionOutcome {
        guard let host = targetURL.host, !host.isEmpty else { return .finished(CoreError.InvalidIdentity) }
        let scheme = tls ? "rtmps" : "rtmp"
        let defaultPort = tls ? 443 : 1935
        let port = targetURL.port ?? defaultPort
        guard (1...65535).contains(port) else { return .finished(CoreError.InvalidIdentity) }

        let segments = targetURL.path.split(separator: "/").map(String.init)
        guard !segments.isEmpty else { return .finished(CoreError.InvalidIdentity) }
        let app = segments.count == 1 ? "" : segments[0]
        let playPath = segments.count == 1 ? segments[0] : segments.dropFirst().joined(separator: "/")
        let authority = port == defaultPort ? host : "\(host):\(port)"
        let tcUrl = app.isEmpty ? "\(scheme)://\(authority)" : "\(scheme)://\(authority)/\(app)"
        let streamName = (targetURL.query.map { $0.isEmpty ? playPath : "\(playPath)?\($0)" }) ?? playPath

        let conn = DirectStreamConnection(host: host, port: UInt16(port), tls: tls)
        guard setConnection(conn) else { conn.close(); return .finished(nil) }
        defer { clearConnection(conn) }

        if let connectErr = conn.connect(timeoutSec: 5.0) {
            return .finished(isCancelled ? nil : connectErr)
        }

        // 1. RTMP Simple Handshake (C0 + C1 -> S0 + S1 + S2 -> C2)
        var c0c1 = Data(count: 1 + 1536)
        c0c1[0] = 0x03
        for i in 9..<c0c1.count { c0c1[i] = UInt8((i * 31 + 17) & 0xFF) }
        guard conn.writeAll(c0c1, timeoutSec: 5.0) else { return .finished(isCancelled ? nil : CoreError.HostFailure) }
        guard let s0 = conn.readByte(timeoutSec: 5.0), s0 == 0x03 else {
            return .finished(isCancelled ? nil : TVERustMediaFailure.protocolCode("rtmp-handshake"))
        }
        guard let s1 = conn.readExact(count: 1536, timeoutSec: 5.0),
              conn.readExact(count: 1536, timeoutSec: 5.0) != nil else {
            return .finished(isCancelled ? nil : TVERustMediaFailure.protocolCode("rtmp-handshake"))
        }
        var c2 = Data(count: 1536)
        c2.replaceSubrange(0..<4, with: s1.prefix(4))
        c2.replaceSubrange(8..<1536, with: s1.dropFirst(8))
        guard conn.writeAll(c2, timeoutSec: 5.0) else { return .finished(isCancelled ? nil : CoreError.HostFailure) }

        var chunkStates: [Int: RtmpChunkState] = [:]
        var inChunkSize = 128
        let outChunkSize = 4096
        var windowAckSize: UInt64 = 2_500_000
        var lastAckSent: UInt64 = 0
        var flvHeaderSent = false

        func writeBe32(_ v: UInt32) -> Data {
            Data([UInt8((v >> 24) & 0xFF), UInt8((v >> 16) & 0xFF), UInt8((v >> 8) & 0xFF), UInt8(v & 0xFF)])
        }

        func sendRtmpMessage(csid: UInt8, typeId: UInt8, streamId: UInt32, payload: Data) -> Bool {
            var packet = Data()
            packet.reserveCapacity(payload.count + 32)
            packet.append(csid & 0x3F)
            packet.append(contentsOf: [0, 0, 0])
            packet.append(UInt8((payload.count >> 16) & 0xFF))
            packet.append(UInt8((payload.count >> 8) & 0xFF))
            packet.append(UInt8(payload.count & 0xFF))
            packet.append(typeId)
            packet.append(UInt8(streamId & 0xFF))
            packet.append(UInt8((streamId >> 8) & 0xFF))
            packet.append(UInt8((streamId >> 16) & 0xFF))
            packet.append(UInt8((streamId >> 24) & 0xFF))
            var offset = 0
            while offset < payload.count {
                if offset > 0 { packet.append(0xC0 | (csid & 0x3F)) }
                let n = min(outChunkSize, payload.count - offset)
                packet.append(payload[offset..<(offset + n)])
                offset += n
            }
            return conn.writeAll(packet, timeoutSec: 4.0)
        }

        func readRtmpMessage(timeoutSec: Double) -> RtmpMessage? {
            while !isCancelled {
                guard let first = conn.readByte(timeoutSec: timeoutSec) else {
                    if conn.lastTimedOut { continue }
                    return nil
                }
                let fmt = (first >> 6) & 0x03
                let low = Int(first & 0x3F)
                let csid: Int
                if low == 0 {
                    guard let b = conn.readByte(timeoutSec: 4.0) else { return nil }
                    csid = 64 + Int(b)
                } else if low == 1 {
                    guard let b = conn.readExact(count: 2, timeoutSec: 4.0) else { return nil }
                    csid = 64 + Int(b[0]) + (Int(b[1]) << 8)
                } else {
                    csid = low
                }

                var st = chunkStates[csid] ?? RtmpChunkState()
                switch fmt {
                case 0:
                    guard let h = conn.readExact(count: 11, timeoutSec: 4.0) else { return nil }
                    let ts = (UInt64(h[0]) << 16) | (UInt64(h[1]) << 8) | UInt64(h[2])
                    let len = (Int(h[3]) << 16) | (Int(h[4]) << 8) | Int(h[5])
                    let typeId = h[6]
                    let sid = UInt32(h[7]) | (UInt32(h[8]) << 8) | (UInt32(h[9]) << 16) | (UInt32(h[10]) << 24)
                    if ts == 0xFFFFFF {
                        guard let ext = conn.readExact(count: 4, timeoutSec: 4.0) else { return nil }
                        st.timestamp = (UInt64(ext[0]) << 24) | (UInt64(ext[1]) << 16) | (UInt64(ext[2]) << 8) | UInt64(ext[3])
                        st.extendedTimestamp = true
                    } else {
                        st.timestamp = ts
                        st.extendedTimestamp = false
                    }
                    st.timestampDelta = 0
                    st.messageLength = len
                    st.messageTypeId = typeId
                    st.messageStreamId = sid
                    st.buffer.removeAll(keepingCapacity: true)
                case 1:
                    guard let h = conn.readExact(count: 7, timeoutSec: 4.0) else { return nil }
                    let delta = (UInt64(h[0]) << 16) | (UInt64(h[1]) << 8) | UInt64(h[2])
                    let len = (Int(h[3]) << 16) | (Int(h[4]) << 8) | Int(h[5])
                    let typeId = h[6]
                    let fullDelta: UInt64
                    if delta == 0xFFFFFF {
                        guard let ext = conn.readExact(count: 4, timeoutSec: 4.0) else { return nil }
                        fullDelta = (UInt64(ext[0]) << 24) | (UInt64(ext[1]) << 16) | (UInt64(ext[2]) << 8) | UInt64(ext[3])
                        st.extendedTimestamp = true
                    } else {
                        fullDelta = delta
                        st.extendedTimestamp = false
                    }
                    st.timestampDelta = fullDelta
                    st.timestamp = (st.timestamp &+ fullDelta) & 0xFFFF_FFFF
                    st.messageLength = len
                    st.messageTypeId = typeId
                    st.buffer.removeAll(keepingCapacity: true)
                case 2:
                    guard let h = conn.readExact(count: 3, timeoutSec: 4.0) else { return nil }
                    let delta = (UInt64(h[0]) << 16) | (UInt64(h[1]) << 8) | UInt64(h[2])
                    let fullDelta: UInt64
                    if delta == 0xFFFFFF {
                        guard let ext = conn.readExact(count: 4, timeoutSec: 4.0) else { return nil }
                        fullDelta = (UInt64(ext[0]) << 24) | (UInt64(ext[1]) << 16) | (UInt64(ext[2]) << 8) | UInt64(ext[3])
                        st.extendedTimestamp = true
                    } else {
                        fullDelta = delta
                        st.extendedTimestamp = false
                    }
                    st.timestampDelta = fullDelta
                    st.timestamp = (st.timestamp &+ fullDelta) & 0xFFFF_FFFF
                    st.buffer.removeAll(keepingCapacity: true)
                default: // fmt == 3
                    if st.buffer.isEmpty {
                        if st.extendedTimestamp {
                            guard let ext = conn.readExact(count: 4, timeoutSec: 4.0) else { return nil }
                            let val = (UInt64(ext[0]) << 24) | (UInt64(ext[1]) << 16) | (UInt64(ext[2]) << 8) | UInt64(ext[3])
                            if st.timestampDelta != 0 {
                                st.timestampDelta = val
                                st.timestamp = (st.timestamp &+ val) & 0xFFFF_FFFF
                            } else {
                                st.timestamp = val
                            }
                        } else if st.timestampDelta != 0 {
                            st.timestamp = (st.timestamp &+ st.timestampDelta) & 0xFFFF_FFFF
                        }
                    } else if st.extendedTimestamp {
                        guard conn.readExact(count: 4, timeoutSec: 4.0) != nil else { return nil }
                    }
                }

                guard st.messageLength >= 0 && st.messageLength <= 8 * 1024 * 1024 else { return nil }
                let remaining = st.messageLength - st.buffer.count
                let toRead = min(remaining, inChunkSize)
                if toRead > 0 {
                    guard let chunk = conn.readExact(count: toRead, timeoutSec: 4.0) else { return nil }
                    st.buffer.append(chunk)
                }
                if st.buffer.count >= st.messageLength {
                    let msg = RtmpMessage(typeId: st.messageTypeId, timestamp: st.timestamp, streamId: st.messageStreamId, payload: st.buffer)
                    st.buffer = Data()
                    chunkStates[csid] = st
                    return msg
                }
                chunkStates[csid] = st
            }
            return nil
        }

        func handleControl(_ msg: RtmpMessage) -> Bool {
            let threshold = max(65_536, windowAckSize / 2)
            if conn.totalBytesRead &- lastAckSent >= threshold {
                lastAckSent = conn.totalBytesRead
                _ = sendRtmpMessage(csid: 2, typeId: 3, streamId: 0, payload: writeBe32(UInt32(truncatingIfNeeded: conn.totalBytesRead)))
            }
            switch msg.typeId {
            case 1 where msg.payload.count >= 4:
                let sz = (Int(msg.payload[0]) << 24) | (Int(msg.payload[1]) << 16) | (Int(msg.payload[2]) << 8) | Int(msg.payload[3])
                if (1...16_777_216).contains(sz & 0x7FFF_FFFF) { inChunkSize = sz & 0x7FFF_FFFF }
                return true
            case 2 where msg.payload.count >= 4:
                let aborted = (Int(msg.payload[0]) << 24) | (Int(msg.payload[1]) << 16) | (Int(msg.payload[2]) << 8) | Int(msg.payload[3])
                chunkStates[aborted]?.buffer.removeAll(keepingCapacity: true)
                return true
            case 3:
                return true
            case 4 where msg.payload.count >= 2:
                let event = (UInt16(msg.payload[0]) << 8) | UInt16(msg.payload[1])
                if event == 6 && msg.payload.count >= 6 {
                    var pong = Data([0x00, 0x07])
                    pong.append(msg.payload[2..<6])
                    _ = sendRtmpMessage(csid: 2, typeId: 4, streamId: 0, payload: pong)
                }
                return true
            case 5 where msg.payload.count >= 4:
                let win = (UInt64(msg.payload[0]) << 24) | (UInt64(msg.payload[1]) << 16) | (UInt64(msg.payload[2]) << 8) | UInt64(msg.payload[3])
                if win > 0 { windowAckSize = win }
                return true
            case 6 where msg.payload.count >= 4:
                let win = (UInt64(msg.payload[0]) << 24) | (UInt64(msg.payload[1]) << 16) | (UInt64(msg.payload[2]) << 8) | UInt64(msg.payload[3])
                if win > 0 {
                    windowAckSize = win
                    _ = sendRtmpMessage(csid: 2, typeId: 5, streamId: 0, payload: writeBe32(UInt32(truncatingIfNeeded: win)))
                }
                return true
            default:
                return false
            }
        }

        func appendFlvTag(to out: inout Data, typeId: UInt8, timestamp: UInt64, data: Data) {
            let len = data.count
            let ts = timestamp & 0xFFFF_FFFF
            out.append(typeId & 0x1F)
            out.append(UInt8((len >> 16) & 0xFF))
            out.append(UInt8((len >> 8) & 0xFF))
            out.append(UInt8(len & 0xFF))
            out.append(UInt8((ts >> 16) & 0xFF))
            out.append(UInt8((ts >> 8) & 0xFF))
            out.append(UInt8(ts & 0xFF))
            out.append(UInt8((ts >> 24) & 0xFF))
            out.append(contentsOf: [0, 0, 0])
            out.append(data)
            out.append(writeBe32(UInt32(11 + len)))
        }

        func emitMedia(_ msg: RtmpMessage) {
            var out = Data()
            out.reserveCapacity(msg.payload.count + 64)
            if !flvHeaderSent {
                out.append(Self.flvHeader)
                flvHeaderSent = true
            }
            if msg.typeId == 8 || msg.typeId == 9 {
                if !msg.payload.isEmpty {
                    appendFlvTag(to: &out, typeId: msg.typeId, timestamp: msg.timestamp, data: msg.payload)
                }
            } else if msg.typeId == 22 {
                let bytes = [UInt8](msg.payload)
                var pos = 0
                var firstSubTs: UInt64?
                while pos + 11 <= bytes.count {
                    let subType = bytes[pos]
                    let subLen = (Int(bytes[pos + 1]) << 16) | (Int(bytes[pos + 2]) << 8) | Int(bytes[pos + 3])
                    let subTsLower = (UInt64(bytes[pos + 4]) << 16) | (UInt64(bytes[pos + 5]) << 8) | UInt64(bytes[pos + 6])
                    let subTs = (UInt64(bytes[pos + 7]) << 24) | subTsLower
                    let bodyStart = pos + 11
                    let bodyEnd = bodyStart + subLen
                    if bodyEnd > bytes.count { break }
                    if firstSubTs == nil { firstSubTs = subTs }
                    let delta = subTs >= (firstSubTs ?? subTs) ? (subTs - (firstSubTs ?? subTs)) : 0
                    let adjusted = msg.timestamp &+ delta
                    if (subType == 8 || subType == 9) && subLen > 0 {
                        appendFlvTag(to: &out, typeId: subType, timestamp: adjusted, data: Data(bytes[bodyStart..<bodyEnd]))
                    }
                    pos = bodyEnd + 4
                }
            }
            if !out.isEmpty { onData(out) }
        }

        // 2. Send SetChunkSize(4096) + AMF0 connect
        guard sendRtmpMessage(csid: 2, typeId: 1, streamId: 0, payload: writeBe32(UInt32(outChunkSize))) else {
            return .finished(isCancelled ? nil : CoreError.HostFailure)
        }
        var connectBody = Data()
        amfWriteString(&connectBody, "connect")
        amfWriteNumber(&connectBody, 1.0)
        connectBody.append(0x03)
        amfWritePropString(&connectBody, "app", app)
        amfWritePropString(&connectBody, "type", "nonprivate")
        amfWritePropString(&connectBody, "flashVer", Self.standardRtmpFlashVer)
        amfWritePropString(&connectBody, "tcUrl", tcUrl)
        amfWritePropBool(&connectBody, "fpad", false)
        amfWritePropNumber(&connectBody, "capabilities", 239.0)
        amfWritePropNumber(&connectBody, "audioCodecs", 3191.0)
        amfWritePropNumber(&connectBody, "videoCodecs", 252.0)
        amfWritePropNumber(&connectBody, "videoFunction", 1.0)
        amfWritePropNumber(&connectBody, "objectEncoding", 0.0)
        amfWritePropName(&connectBody, "fourCcList")
        connectBody.append(0x0A)
        var codecs = ["hvc1", "avc1", "mp4a", ".mp3", "Opus", "ac-3", "ec-3"]
        if VTIsHardwareDecodeSupported(0x61763031) { codecs.append("av01") }
        if VTIsHardwareDecodeSupported(0x76703039) { codecs.append("vp09") }
        connectBody.append(writeBe32(UInt32(codecs.count)))
        for codec in codecs { amfWriteString(&connectBody, codec) }
        connectBody.append(contentsOf: [0x00, 0x00, 0x09])
        guard sendRtmpMessage(csid: 3, typeId: 20, streamId: 0, payload: connectBody) else {
            return .finished(isCancelled ? nil : CoreError.HostFailure)
        }

        func extractRtmpRedirect(_ obj: Any?) -> URL? {
            guard let info = obj as? [String: Any],
                  let ex = info["ex"] as? [String: Any],
                  let raw = ex["redirect"] as? String,
                  let candidate = URL(string: raw.trimmingCharacters(in: .whitespacesAndNewlines)),
                  let valid = TVELiveProtocol.validateLiveURL(candidate),
                  let s = valid.scheme?.lowercased(),
                  s == "rtmp" || s == "rtmps" else {
                return nil
            }
            return valid
        }

        var connected = false
        var createSent = false
        var playSent = false
        var mediaStreamId: UInt32 = 1

        while !isCancelled {
            guard let msg = readRtmpMessage(timeoutSec: 1.0) else {
                if isCancelled { return .finished(nil) }
                return .finished(conn.lastTimedOut ? TVERustMediaFailure.protocolCode("rtmp-stalled") : CoreError.HostFailure)
            }
            if handleControl(msg) { continue }
            switch msg.typeId {
            case 8, 9, 22:
                emitMedia(msg)
            case 20, 17:
                let values = amfDecodeCommand(msg.payload, isAmf3: msg.typeId == 17)
                guard let cmd = values.first as? String else { continue }
                let txId = (values.count > 1 ? values[1] as? Double : nil) ?? 0.0
                switch cmd {
                case "_result":
                    if !connected && txId == 1.0 {
                        connected = true
                        _ = sendRtmpMessage(csid: 2, typeId: 5, streamId: 0, payload: writeBe32(UInt32(windowAckSize)))
                        if !createSent {
                            createSent = true
                            var createBody = Data()
                            amfWriteString(&createBody, "createStream")
                            amfWriteNumber(&createBody, 2.0)
                            createBody.append(0x05)
                            guard sendRtmpMessage(csid: 3, typeId: 20, streamId: 0, payload: createBody) else {
                                return .finished(isCancelled ? nil : CoreError.HostFailure)
                            }
                        }
                    } else if connected && !playSent && txId == 2.0 {
                        if values.count > 3, let num = values[3] as? Double, num >= 1.0 {
                            mediaStreamId = UInt32(num)
                        }
                        var bufCtrl = Data([0x00, 0x03])
                        bufCtrl.append(writeBe32(mediaStreamId))
                        bufCtrl.append(writeBe32(3000))
                        _ = sendRtmpMessage(csid: 2, typeId: 4, streamId: 0, payload: bufCtrl)

                        var playBody = Data()
                        amfWriteString(&playBody, "play")
                        amfWriteNumber(&playBody, 3.0)
                        playBody.append(0x05)
                        amfWriteString(&playBody, streamName)
                        amfWriteNumber(&playBody, -2000.0)
                        guard sendRtmpMessage(csid: 8, typeId: 20, streamId: mediaStreamId, payload: playBody) else {
                            return .finished(isCancelled ? nil : CoreError.HostFailure)
                        }
                        playSent = true
                    }
                case "_error":
                    if values.count > 3, let next = extractRtmpRedirect(values[3]) {
                        return .redirect(next)
                    }
                    return .finished(TVERustMediaFailure.protocolCode("rtmp-rejected"))
                case "onStatus":
                    if values.count > 3, let next = extractRtmpRedirect(values[3]) {
                        return .redirect(next)
                    }
                    if values.count > 3, let info = values[3] as? [String: Any], let code = info["code"] as? String {
                        switch code {
                        case "NetStream.Play.StreamNotFound":
                            return .finished(TVERustMediaFailure.protocolCode("rtmp-not-found"))
                        case "NetStream.Play.Failed", "NetStream.Failed",
                             "NetConnection.Connect.Rejected", "NetConnection.Connect.Failed",
                             "NetStream.Play.Unauthorized":
                            return .finished(TVERustMediaFailure.protocolCode("rtmp-rejected"))
                        case "NetStream.Play.Stop", "NetStream.Play.UnpublishNotify":
                            return .finished(nil)
                        default:
                            break
                        }
                    }
                case "_checkbw":
                    if txId > 0 {
                        var reply = Data()
                        amfWriteString(&reply, "_result")
                        amfWriteNumber(&reply, txId)
                        reply.append(0x05)
                        _ = sendRtmpMessage(csid: 3, typeId: 20, streamId: 0, payload: reply)
                    }
                default:
                    break
                }
            default:
                break
            }
        }
        return .finished(nil)
    }

    // MARK: - AMF0 Helpers

    private func amfWriteString(_ out: inout Data, _ s: String) {
        let bytes = Data(s.utf8)
        out.append(0x02)
        out.append(UInt8((bytes.count >> 8) & 0xFF))
        out.append(UInt8(bytes.count & 0xFF))
        out.append(bytes)
    }

    private func amfWritePropName(_ out: inout Data, _ s: String) {
        let bytes = Data(s.utf8)
        out.append(UInt8((bytes.count >> 8) & 0xFF))
        out.append(UInt8(bytes.count & 0xFF))
        out.append(bytes)
    }

    private func amfWriteNumber(_ out: inout Data, _ v: Double) {
        out.append(0x00)
        var bits = v.bitPattern.bigEndian
        withUnsafeBytes(of: &bits) { out.append(contentsOf: $0) }
    }

    private func amfWritePropString(_ out: inout Data, _ k: String, _ v: String) {
        amfWritePropName(&out, k); amfWriteString(&out, v)
    }

    private func amfWritePropNumber(_ out: inout Data, _ k: String, _ v: Double) {
        amfWritePropName(&out, k); amfWriteNumber(&out, v)
    }

    private func amfWritePropBool(_ out: inout Data, _ k: String, _ v: Bool) {
        amfWritePropName(&out, k); out.append(0x01); out.append(v ? 1 : 0)
    }

    private func amfDecodeCommand(_ payload: Data, isAmf3: Bool) -> [Any?] {
        let bytes = [UInt8](payload)
        var pos = (isAmf3 && !bytes.isEmpty && bytes[0] == 0) ? 1 : 0
        var out: [Any?] = []
        while pos < bytes.count && out.count < 16 {
            out.append(amfReadValue(bytes, &pos, depth: 0))
        }
        return out
    }

    private func amfReadValue(_ data: [UInt8], _ pos: inout Int, depth: Int) -> Any? {
        guard pos < data.count && depth <= 8 else { return nil }
        let marker = data[pos]; pos += 1
        switch marker {
        case 0x00:
            guard pos + 8 <= data.count else { pos = data.count; return nil }
            var bits: UInt64 = 0
            for _ in 0..<8 { bits = (bits << 8) | UInt64(data[pos]); pos += 1 }
            return Double(bitPattern: bits)
        case 0x01:
            guard pos < data.count else { return nil }
            let v = data[pos] != 0; pos += 1
            return v
        case 0x02:
            return amfReadShortString(data, &pos)
        case 0x03:
            return amfReadObject(data, &pos, depth: depth + 1)
        case 0x05, 0x06:
            return nil
        case 0x08:
            guard pos + 4 <= data.count else { pos = data.count; return nil }
            pos += 4
            return amfReadObject(data, &pos, depth: depth + 1)
        case 0x0A:
            guard pos + 4 <= data.count else { pos = data.count; return nil }
            let count = min(1024, max(0, (Int(data[pos]) << 24) | (Int(data[pos + 1]) << 16) | (Int(data[pos + 2]) << 8) | Int(data[pos + 3])))
            pos += 4
            var arr: [Any?] = []
            for _ in 0..<count where pos < data.count {
                arr.append(amfReadValue(data, &pos, depth: depth + 1))
            }
            return arr
        case 0x0B:
            pos = min(data.count, pos + 10)
            return nil
        case 0x0C:
            guard pos + 4 <= data.count else { pos = data.count; return nil }
            let len = max(0, (Int(data[pos]) << 24) | (Int(data[pos + 1]) << 16) | (Int(data[pos + 2]) << 8) | Int(data[pos + 3]))
            pos += 4
            let end = min(data.count, pos + len)
            let s = String(decoding: data[pos..<end], as: UTF8.self)
            pos = end
            return s
        default:
            pos = data.count
            return nil
        }
    }

    private func amfReadShortString(_ data: [UInt8], _ pos: inout Int) -> String {
        guard pos + 2 <= data.count else { pos = data.count; return "" }
        let len = (Int(data[pos]) << 8) | Int(data[pos + 1])
        pos += 2
        let end = min(data.count, pos + len)
        let s = String(decoding: data[pos..<end], as: UTF8.self)
        pos = end
        return s
    }

    private func amfReadObject(_ data: [UInt8], _ pos: inout Int, depth: Int) -> [String: Any] {
        var map: [String: Any] = [:]
        while pos + 3 <= data.count {
            if data[pos] == 0 && data[pos + 1] == 0 && data[pos + 2] == 9 {
                pos += 3
                break
            }
            let key = amfReadShortString(data, &pos)
            guard pos < data.count else { break }
            if let value = amfReadValue(data, &pos, depth: depth + 1) {
                map[key] = value
            }
        }
        return map
    }
}

/// Synchronous, cancellable TCP/TLS stream built on Network.framework (`NWConnection`).
/// Uses a single-pump NSCondition buffer so timeouts never drop or duplicate received bytes.
private final class DirectStreamConnection: @unchecked Sendable {
    private let connection: NWConnection
    private let queue = DispatchQueue(label: "tve.direct.nw")
    private let cond = NSCondition()
    private var closed = false
    private var eof = false
    private var receiveError: Error?
    private var receiveInFlight = false
    private var readBuf = Data()
    private var readPos = 0
    private(set) var lastTimedOut = false
    private var _totalBytesRead: UInt64 = 0

    var totalBytesRead: UInt64 {
        cond.lock()
        defer { cond.unlock() }
        return _totalBytesRead
    }

    init(host: String, port: UInt16, tls: Bool) {
        let params: NWParameters = tls ? .tls : .tcp
        if let tcp = params.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options {
            tcp.noDelay = true
        }
        let nwHost = NWEndpoint.Host(host)
        let nwPort = NWEndpoint.Port(rawValue: port)!
        self.connection = NWConnection(host: nwHost, port: nwPort, using: params)
    }

    func connect(timeoutSec: Double) -> Error? {
        let sem = DispatchSemaphore(value: 0)
        var resultErr: Error?
        var signaled = false
        let stateLock = NSLock()

        func finish(_ err: Error?) {
            let shouldSignal = stateLock.withLock { () -> Bool in
                guard !signaled else { return false }
                signaled = true
                resultErr = err
                return true
            }
            if shouldSignal { sem.signal() }
        }

        connection.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready:
                finish(nil)
            case .failed(let err):
                finish(err)
                self?.markTerminal(error: err)
            case .cancelled:
                finish(CoreError.Revoked)
                self?.markTerminal(error: CoreError.Revoked)
            default:
                break
            }
        }
        connection.start(queue: queue)
        let waitRes = sem.wait(timeout: .now() + timeoutSec)
        if waitRes == .timedOut {
            close()
            return CoreError.Expired
        }
        return resultErr
    }

    func writeAll(_ data: Data, timeoutSec: Double) -> Bool {
        cond.lock()
        let isDone = closed
        cond.unlock()
        guard !isDone else { return false }
        let sem = DispatchSemaphore(value: 0)
        var ok = false
        connection.send(content: data, completion: .contentProcessed { err in
            ok = (err == nil)
            sem.signal()
        })
        if sem.wait(timeout: .now() + timeoutSec) == .timedOut {
            return false
        }
        return ok
    }

    func readByte(timeoutSec: Double) -> UInt8? {
        guard let d = readExact(count: 1, timeoutSec: timeoutSec), d.count == 1 else { return nil }
        return d[0]
    }

    func readExact(count: Int, timeoutSec: Double) -> Data? {
        lastTimedOut = false
        guard count > 0 else { return Data() }
        var out = Data()
        out.reserveCapacity(count)
        let deadline = Date().addingTimeInterval(timeoutSec)

        cond.lock()
        defer { cond.unlock() }

        while out.count < count {
            let avail = readBuf.count - readPos
            if avail > 0 {
                let take = min(count - out.count, avail)
                out.append(readBuf[readPos..<(readPos + take)])
                readPos += take
                if readPos == readBuf.count {
                    readBuf.removeAll(keepingCapacity: true)
                    readPos = 0
                }
                continue
            }
            if closed || eof || receiveError != nil {
                return nil
            }
            if !receiveInFlight {
                receiveInFlight = true
                scheduleReceiveLocked()
            }
            if !cond.wait(until: deadline) {
                if readBuf.count - readPos == 0 {
                    lastTimedOut = true
                    return nil
                }
            }
        }
        return out
    }

    private func scheduleReceiveLocked() {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { [weak self] data, _, isComplete, err in
            guard let self else { return }
            self.cond.lock()
            self.receiveInFlight = false
            if let data, !data.isEmpty {
                self._totalBytesRead &+= UInt64(data.count)
                self.readBuf.append(data)
            }
            if let err {
                self.receiveError = err
            } else if isComplete {
                self.eof = true
            }
            self.cond.broadcast()
            self.cond.unlock()
        }
    }

    private func markTerminal(error: Error?) {
        cond.lock()
        if receiveError == nil { receiveError = error }
        eof = true
        cond.broadcast()
        cond.unlock()
    }

    func close() {
        cond.lock()
        let shouldCancel = !closed
        closed = true
        eof = true
        cond.broadcast()
        cond.unlock()
        if shouldCancel {
            connection.cancel()
        }
    }
}
