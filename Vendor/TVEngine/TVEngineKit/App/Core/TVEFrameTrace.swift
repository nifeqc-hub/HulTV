#if DEBUG
import CoreMedia
import Foundation
import TVERustBuffer

/// Bounded development trace. All file operations stay off the renderer queue.
final class TVEFrameTrace: @unchecked Sendable {
    struct Input: Sendable {
        let token: UInt64
        let sourceStatus: Int32
        let source: [Int64]
        let mappedPTS: CMTime
        let mappedDTS: CMTime
        let uptimeNs: UInt64

        init(scope: UInt64, token: UInt64, mappedPTS: CMTime, mappedDTS: CMTime) {
            var fields = [Int64](repeating: 0, count: 9)
            sourceStatus = fields.withUnsafeMutableBufferPointer {
                tve_rust_optional_frame_source(1, scope, token, $0.baseAddress, 9)
            }
            source = fields
            self.token = token
            self.mappedPTS = mappedPTS
            self.mappedDTS = mappedDTS
            uptimeNs = DispatchTime.now().uptimeNanoseconds
        }
    }

    struct Decoded: Sendable {
        let input: Input
        let uptimeNs: UInt64
    }

    struct Frame: Sendable {
        let decoded: Decoded
        let session: UInt64
        let revision: UInt64
        let renderPTS: CMTime
        let enqueueNs: UInt64
        let wallTime: TimeInterval
        let clock: CMTime
        let rate: Float
        let pending: Int
        let inFlight: Int
        let minHold: Int

        var csv: String {
            let input = decoded.input
            let source = input.sourceStatus == 0
                ? input.source.prefix(5).map { String($0) }.joined(separator: ",")
                : ",,,,"
            return "\(wallTime),\(session),\(revision),\(input.token),\(input.sourceStatus),\(source),"
                + "\(input.mappedPTS.seconds),\(input.mappedDTS.seconds),\(renderPTS.seconds),\(input.uptimeNs),"
                + "\(decoded.uptimeNs),\(enqueueNs),\(clock.seconds),\(rate),\(pending),\(inFlight),\(minHold)\n"
        }
    }

    static let shared = TVEFrameTrace()
    static let enabled = ProcessInfo.processInfo.environment["IPTV_TVE_FRAME_TRACE"] == "1"
    private static let header = "unix_s,session,revision,token,source_status,msn,dsn,source_pts,source_dts,source_scale,mapped_pts_s,mapped_dts_s,render_pts_s,decode_submit_ns,decoded_ns,enqueue_ns,clock_s,rate,pending,inflight,min_hold\n"
    private let io = DispatchQueue(label: "TVEngine.frame.trace", qos: .utility)
    private let capacity = DispatchSemaphore(value: 512)
    private var batch = Data()
    private let maxBytes = 1_048_576
    private let process = ProcessInfo.processInfo.processIdentifier
    private let stopAt = DispatchTime.now() + .seconds(180)
    private lazy var directory: URL? = {
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else {
            return nil
        }
        let directory = caches.appendingPathComponent("IPTV", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            return directory
        } catch {
            return nil
        }
    }()
    private var handle: FileHandle?
    private var bytes = 0

    private init() {}

    var isCapturing: Bool { DispatchTime.now() < stopAt }

    func record(_ frame: Frame) {
        guard capacity.wait(timeout: .now()) == .success else { return }
        io.async { [self] in
            defer { capacity.signal() }
            if batch.isEmpty {
                io.asyncAfter(deadline: .now() + .seconds(1)) { [self] in flush() }
            }
            batch.append(contentsOf: frame.csv.utf8)
        }
    }

    private func flush() {
        defer { batch.removeAll(keepingCapacity: true) }
        guard !batch.isEmpty, let directory else { return }
        let live = directory.appendingPathComponent("tve-frames.csv")
        let previous = directory.appendingPathComponent("tve-frames.previous.csv")
        let fm = FileManager.default
        do {
            if handle == nil || bytes + batch.count > maxBytes {
                try handle?.close()
                handle = nil
                if fm.fileExists(atPath: live.path) {
                    if fm.fileExists(atPath: previous.path) {
                        try fm.removeItem(at: previous)
                    }
                    try fm.moveItem(at: live, to: previous)
                }
                let header = Data("# pid=\(process)\n\(Self.header)".utf8)
                try header.write(to: live, options: .atomic)
                let output = try FileHandle(forWritingTo: live)
                bytes = Int(try output.seekToEnd())
                handle = output
            }
            try handle?.write(contentsOf: batch)
            bytes += batch.count
        } catch {
            try? handle?.close()
            handle = nil
        }
    }
}
#endif
