import Darwin
import Foundation

private var gCrashLogPath: UnsafeMutablePointer<CChar>?

private func tveCrashSignalHandler(_ sig: Int32) {
    if let path = gCrashLogPath {
        let fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0o644)
        if fd >= 0 {
            var header = "\n[CRASH] signal=\(sig)\n"
            header.withUTF8 { buf in
                if let base = buf.baseAddress {
                    _ = write(fd, base, buf.count)
                }
            }
            var frames = [UnsafeMutableRawPointer?](repeating: nil, count: 64)
            let count = frames.withUnsafeMutableBufferPointer { ptr in
                backtrace(ptr.baseAddress!, Int32(ptr.count))
            }
            frames.withUnsafeMutableBufferPointer { ptr in
                backtrace_symbols_fd(ptr.baseAddress!, count, fd)
            }
            close(fd)
        }
    }
    raise(sig)
}

// Never interpolate an error description, userInfo or failing URL in diagnostics.
func tveDiagnosticError(_ error: Error) -> String {
    if let renderer = error as? TVERendererFailure { return renderer.rawValue }
    if let core = error as? CoreError { return String(describing: core) }
    if let native = error as? TVERustMediaFailure {
        switch native {
        case .status(let code): return "native-\(code)"
        case .protocolCode(let code): return code
        case .platform: return "platform"
        }
    }
    let e = error as NSError
    return (e.domain == NSURLErrorDomain ? "network-" : "system-") + String(e.code)
}

/// Lightweight thread-safe flight recorder for live tvOS/iOS diagnostics.
/// Maintains an in-memory ring buffer and automatically persists pre+post snapshots
/// into `Library/Caches/IPTV/tve-incidents.log` on engine switches, format/resolution
/// switches, reconnects, and playback errors, alongside a rolling `tve-live.log`.
public final class TVEFlightRecorder: @unchecked Sendable {
    public static let shared = TVEFlightRecorder()

    private let queue = DispatchQueue(label: "TVEngine.flight.recorder", qos: .utility)
    private var ring: [String] = []
    private let maxRingEntries = 180
    private let preIncidentLines = 120
    private let maxLiveBytes = 256 * 1024
    private let maxIncidentBytes = 512 * 1024
    private let batchLimit = 16 * 1024
    private var liveBatch = Data()
    private var incidentBatch = Data()
    private var pendingFlush: DispatchWorkItem?
    private var postCaptureUntil: Date = .distantPast
    private let formatter: DateFormatter = {
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "HH:mm:ss.SSS"
        return df
    }()

    private lazy var logDir: URL? = {
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else {
            return nil
        }
        let dir = caches.appendingPathComponent("IPTV", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }()

    private var liveURL: URL? { logDir?.appendingPathComponent("tve-live.log") }
    private var incidentsURL: URL? { logDir?.appendingPathComponent("tve-incidents.log") }

    private init() {
        installCrashTrap()
    }

    public static func currentMemoryMB() -> Int {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        let kr = withUnsafeMutablePointer(to: &info) { ptr in
            ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        guard kr == KERN_SUCCESS else { return -1 }
        return Int(info.phys_footprint / 1_048_576)
    }

    private func installCrashTrap() {
        guard gCrashLogPath == nil, let path = liveURL?.path else { return }
        gCrashLogPath = strdup(path)
        NSSetUncaughtExceptionHandler { ex in
            if let p = gCrashLogPath {
                let fd = open(p, O_WRONLY | O_CREAT | O_APPEND, 0o644)
                if fd >= 0 {
                    let msg = "\n[CRASH] NSException name=\(ex.name.rawValue) reason=\(ex.reason ?? "nil")\n" + ex.callStackSymbols.prefix(32).joined(separator: "\n") + "\n"
                    msg.utf8CString.withUnsafeBufferPointer { buf in
                        if let base = buf.baseAddress, buf.count > 1 {
                            _ = write(fd, base, buf.count - 1)
                        }
                    }
                    close(fd)
                }
            }
        }
        var action = sigaction()
        action.__sigaction_u.__sa_handler = tveCrashSignalHandler
        action.sa_flags = SA_RESETHAND
        sigemptyset(&action.sa_mask)
        for sig in [SIGABRT, SIGSEGV, SIGBUS, SIGILL, SIGTRAP, SIGFPE] {
            sigaction(sig, &action, nil)
        }
    }

    // Guard the public recorder boundary before writing to either ring or file.
    private static func safe(_ text: String) -> String {
        guard text.utf8.count <= 1024, !text.contains("/"), !text.contains("\\"),
              !text.contains("?"), !text.contains("@"), !text.contains("%"),
              !text.contains("\n"), !text.contains("\r") else { return "[redacted]" }
        let lower = text.lowercased()
        if ["authorization", "bearer ", "cookie", "referer", "token=", "password=", "url=", "host="]
            .contains(where: { lower.contains($0) }) { return "[redacted]" }
        return text
    }

    public func record(_ category: String, _ message: String) {
        let now = Date()
        let category = Self.safe(category), message = Self.safe(message)
        queue.async { [self] in
            let line = "[\(formatter.string(from: now))] [\(category)] \(message)"
            ring.append(line)
            if ring.count > maxRingEntries {
                ring.removeFirst(ring.count - maxRingEntries)
            }
            liveBatch.append(contentsOf: (line + "\n").utf8)
            if now <= postCaptureUntil {
                incidentBatch.append(contentsOf: ("  + " + line + "\n").utf8)
            }
            scheduleFlush()
        }
    }

    public func flush() {
        queue.async { [self] in flushOnQueue() }
    }

    public func flushBeforeSuspension() {
        queue.sync { flushOnQueue() }
    }

    private func scheduleFlush() {
        if liveBatch.count + incidentBatch.count >= batchLimit {
            flushOnQueue()
        } else if pendingFlush == nil {
            let flush = DispatchWorkItem { [weak self] in self?.flushOnQueue() }
            pendingFlush = flush
            queue.asyncAfter(deadline: .now() + .milliseconds(350), execute: flush)
        }
    }

    private func flushOnQueue() {
        pendingFlush?.cancel()
        pendingFlush = nil
        if !liveBatch.isEmpty {
            append(liveBatch, to: liveURL, maxBytes: maxLiveBytes)
            liveBatch.removeAll(keepingCapacity: true)
        }
        if !incidentBatch.isEmpty {
            append(incidentBatch, to: incidentsURL, maxBytes: maxIncidentBytes)
            incidentBatch.removeAll(keepingCapacity: true)
        }
    }

    /// Captures the last `preIncidentLines` entries before this event and keeps
    /// appending follow-up entries for `postSeconds` seconds into `tve-incidents.log`.
    public func triggerIncident(_ tag: String, detail: String, postSeconds: TimeInterval = 5.0) {
        let now = Date()
        let tag = Self.safe(tag), detail = Self.safe(detail)
        queue.async { [self] in
            flushOnQueue()
            let ts = formatter.string(from: now)
            let header = "\n=== INCIDENT [\(tag)] \(ts) \(detail) ===\n"
            let pre = ring.suffix(preIncidentLines).joined(separator: "\n")
            let block = header + (pre.isEmpty ? "" : pre + "\n") + ">>> [\(ts)] [\(tag)] \(detail)\n"
            append(Data(block.utf8), to: incidentsURL, maxBytes: maxIncidentBytes)
            let until = now.addingTimeInterval(postSeconds)
            if until > postCaptureUntil {
                postCaptureUntil = until
            }
            let summaryLine = "[\(ts)] [INCIDENT:\(tag)] \(detail)"
            ring.append(summaryLine)
            if ring.count > maxRingEntries {
                ring.removeFirst(ring.count - maxRingEntries)
            }
            append(Data((summaryLine + "\n").utf8), to: liveURL, maxBytes: maxLiveBytes)
        }
    }

    private func append(_ data: Data, to url: URL?, maxBytes: Int) {
        guard let url else { return }
        let fm = FileManager.default
        if !fm.fileExists(atPath: url.path) {
            try? data.write(to: url, options: .atomic)
            return
        }
        if let attrs = try? fm.attributesOfItem(atPath: url.path),
           let size = attrs[.size] as? Int,
           size + data.count > maxBytes,
           let existing = try? Data(contentsOf: url) {
            let keep = max(0, maxBytes / 2)
            let tail = existing.count > keep ? existing.suffix(keep) : existing
            var trimmed = Data()
            trimmed.append(tail)
            trimmed.append(data)
            try? trimmed.write(to: url, options: .atomic)
            return
        }
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        }
    }
}
