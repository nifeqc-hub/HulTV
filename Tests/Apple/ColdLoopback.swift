// Compiled only into the disposable, separately signed cold-start test bundle.
import Foundation
import Darwin
import TVEngineKit

enum ColdLoopback {
    static let fixture = "#EXTM3U\n#EXTINF:-1,Cold Test\nhttp://127.0.0.1:18770/master.m3u8\n"
    static let master = Data("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=650000,RESOLUTION=448x252\nvideo.m3u8\n".utf8)
    static let child = Data(("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n" +
        "#EXT-X-KEY:METHOD=AES-128,URI=\"key\",IV=0x00000000000000000000000000000000\n" +
        (0..<12).map { "#EXTINF:6.0,\n\($0).ts\n" }.joined()).utf8)
    static let segment = try! Data(contentsOf: Bundle.main.url(forResource: "cold", withExtension: "bin")!)
    static let service: Void = {
        precondition(Bundle.main.bundleIdentifier == "local.beck.capacityd6")
        _ = segment.count
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        var yes: Int32 = 1
        precondition(setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, 4) == 0)
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = UInt16(18770).bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        let result = withUnsafePointer(to: &addr) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        precondition(result == 0 && listen(fd, 12) == 0)
        DispatchQueue.global(qos: .userInitiated).async {
            while true {
                let client = accept(fd, nil, nil)
                if client < 0 { if errno == EINTR { continue }; break }
                DispatchQueue.global(qos: .userInitiated).async { serve(client) }
            }
        }
    }()

    static func serve(_ fd: Int32) {
        defer { close(fd) }
        var yes: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, 4)
        var limit = timeval(tv_sec: 3, tv_usec: 0)
        _ = setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &limit, socklen_t(MemoryLayout<timeval>.size))
        var buffer = [UInt8](repeating: 0, count: 4096)
        var request = Data()
        while request.count < 8192 {
            let n = recv(fd, &buffer, buffer.count, 0)
            guard n > 0 else { return }
            request.append(contentsOf: buffer.prefix(n))
            if request.range(of: Data("\r\n\r\n".utf8)) != nil { break }
        }
        let fields = String(decoding: request, as: UTF8.self).split(separator: " ")
        guard fields.count >= 2, fields[0] == "GET" else { return }
        let body: Data
        let delay: UInt32
        let tag: String
        switch fields[1] {
        case "/master.m3u8": (body, delay, tag) = (master, 250, "master")
        case "/video.m3u8": (body, delay, tag) = (child, 250, "child")
        case "/key": (body, delay, tag) = (Data(count: 16), 160, "key")
        default:
            guard (0..<12).contains(where: { fields[1] == "/\($0).ts" }) else { return }
            (body, delay, tag) = (segment, 200, "media")
        }
        func writeAll(_ data: Data) -> Bool {
            data.withUnsafeBytes { raw in
                guard let base = raw.baseAddress else { return false }
                var sent = 0
                while sent < raw.count {
                    let n = send(fd, base.advanced(by: sent), raw.count - sent, 0)
                    if n <= 0 { return false }
                    sent += n
                }
                return true
            }
        }
        let start = DispatchTime.now().uptimeNanoseconds
        usleep(delay * 1000)
        let elapsed = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
        TVEFlightRecorder.shared.record("FIXTURE", "kind=\(tag) delayMS=\(elapsed)")
        let type = tag == "media" ? "video/mp2t" : (tag == "key" ? "application/octet-stream" : "application/vnd.apple.mpegurl")
        let head = "HTTP/1.1 200 OK\r\nContent-Length: \(body.count)\r\nContent-Type: \(type)\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        guard writeAll(Data(head.utf8)) else { return }
        if tag != "media" { _ = writeAll(body); return }
        guard writeAll(body.prefix(110000)) else { return }
        usleep(120000)
        guard writeAll(body.subdata(in: 110000..<300000)) else { return }
        usleep(120000)
        _ = writeAll(body.suffix(from: 300000))
    }
}
