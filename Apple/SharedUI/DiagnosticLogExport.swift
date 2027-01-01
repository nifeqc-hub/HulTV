import Darwin
import Foundation
import SwiftUI
import TVEngineKit
import UIKit

enum DiagnosticLogExporter {
    static let maxReportBytes = 512 * 1024

    struct Report: Sendable {
        let filename: String
        let text: String
        let hasCrash: Bool
        let lineCount: Int
        let previewTail: String
    }

    private static var logDir: URL? {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first?
            .appendingPathComponent("IPTV", isDirectory: true)
    }

    static func hasRecentCrash() -> Bool {
        guard let url = logDir?.appendingPathComponent("tve-live.log"),
              let data = try? Data(contentsOf: url),
              let text = String(data: data, encoding: .utf8) else { return false }
        return text.contains("[CRASH]")
    }

    static func buildReport(appVersion: String) -> Report {
        TVEFlightRecorder.shared.flush()

        let now = Date()
        let fileFormatter = DateFormatter()
        fileFormatter.locale = Locale(identifier: "en_US_POSIX")
        fileFormatter.dateFormat = "yyyyMMdd-HHmmss"
        let filename = "hultv-tvos-log-\(fileFormatter.string(from: now)).txt"

        let iso = ISO8601DateFormatter()
        let device = UIDevice.current
        let memMB = TVEFlightRecorder.currentMemoryMB()
        let screen = UIScreen.main
        let nativeSize = "\(Int(screen.nativeBounds.width))x\(Int(screen.nativeBounds.height))"
        let scale = String(format: "%.1fx", screen.scale)

        let incidentsRaw = readLog("tve-incidents.log")
        let liveRaw = readLog("tve-live.log")
        let hasCrash = liveRaw.contains("[CRASH]") || incidentsRaw.contains("[CRASH]")

        var sections: [String] = []
        sections.append("""
        === HulTV Diagnostic Log (tvOS) ===
        Time: \(iso.string(from: now))
        Version: \(appVersion)
        Device: \(device.model) (\(device.systemName) \(device.systemVersion))
        Display: \(nativeSize) @\(scale)
        Memory: \(memMB >= 0 ? "\(memMB) MB" : "unknown")
        CrashDetected: \(hasCrash ? "YES" : "NO")
        Sanitized: URLs with credentials/queries and API tokens are redacted.
        """)

        if !incidentsRaw.isEmpty {
            sections.append("=== INCIDENTS (tve-incidents.log) ===\n\(sanitize(incidentsRaw))")
        }
        if !liveRaw.isEmpty {
            sections.append("=== LIVE LOG (tve-live.log) ===\n\(sanitize(liveRaw))")
        }
        if incidentsRaw.isEmpty && liveRaw.isEmpty {
            sections.append("(No flight recorder entries recorded yet.)")
        }

        var full = sections.joined(separator: "\n\n")
        if full.utf8.count > maxReportBytes {
            let tail = String(full.suffix(maxReportBytes / 2))
            full = String(full.prefix(maxReportBytes / 4))
                + "\n\n... [truncated for size] ...\n\n"
                + tail
        }

        let lines = full.split(separator: "\n", omittingEmptySubsequences: false)
        let previewTail = lines.suffix(80).joined(separator: "\n")
        return Report(
            filename: filename,
            text: full,
            hasCrash: hasCrash,
            lineCount: lines.count,
            previewTail: previewTail
        )
    }

    private static func readLog(_ name: String) -> String {
        guard let url = logDir?.appendingPathComponent(name),
              let data = try? Data(contentsOf: url),
              let text = String(data: data, encoding: .utf8) else { return "" }
        return text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func sanitize(_ raw: String) -> String {
        var out = raw
        // Redact URLs with userinfo, path tokens, or query strings across all live protocols, keeping scheme + host.
        if let regex = try? NSRegularExpression(pattern: #"((?:https?|rtsps?|rtmps?|udp|rtp|igmp|srt)://)(?:[^/\s@]+@)?([^/\s:?#]+(?::\d+)?)([^\s"'<>]*)"#, options: [.caseInsensitive]) {
            let range = NSRange(out.startIndex..., in: out)
            out = regex.stringByReplacingMatches(in: out, options: [], range: range, withTemplate: "$1$2/<redacted>")
        }
        // Redact bearer tokens and common API key/password parameters.
        let patterns = [
            #"(?i)(Bearer\s+)[A-Za-z0-9._\-]{8,}"#,
            #"(?i)((?:api[_-]?key|token|password|passwd|secret|authorization)\s*[=:]\s*)([^\s,;\"'&]+)"#,
            #"\bsk-[A-Za-z0-9_\-]{12,}\b"#
        ]
        for (idx, pattern) in patterns.enumerated() {
            if let regex = try? NSRegularExpression(pattern: pattern) {
                let range = NSRange(out.startIndex..., in: out)
                let template = idx == 2 ? "<redacted-key>" : "$1<redacted>"
                out = regex.stringByReplacingMatches(in: out, options: [], range: range, withTemplate: template)
            }
        }
        return out
    }
}

final class DiagnosticLogServer: @unchecked Sendable {
    private let report: DiagnosticLogExporter.Report
    private let token: String
    private let lock = NSLock()
    private var serverFD: Int32 = -1
    private var running = false
    private(set) var url: String?

    init(report: DiagnosticLogExporter.Report) {
        self.report = report
        self.token = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(10).lowercased()
    }

    func start() -> String? {
        guard let ip = Self.localIPv4() else { return nil }
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        var yes: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: INADDR_ANY)

        let bindOK = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
            }
        }
        guard bindOK, Darwin.listen(fd, 8) == 0 else {
            Darwin.close(fd)
            return nil
        }

        var bound = sockaddr_in()
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        _ = withUnsafeMutablePointer(to: &bound) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.getsockname(fd, $0, &len)
            }
        }
        let port = Int(UInt16(bigEndian: bound.sin_port))
        guard port > 0 else {
            Darwin.close(fd)
            return nil
        }

        lock.withLock {
            serverFD = fd
            running = true
        }
        let target = "http://\(ip):\(port)/\(token)"
        self.url = target

        DispatchQueue.global(qos: .utility).async { [weak self] in
            self?.acceptLoop(fd: fd)
        }
        return target
    }

    func stop() {
        let fd: Int32 = lock.withLock {
            running = false
            let current = serverFD
            serverFD = -1
            return current
        }
        if fd >= 0 {
            Darwin.shutdown(fd, SHUT_RDWR)
            Darwin.close(fd)
        }
    }

    deinit { stop() }

    private func acceptLoop(fd: Int32) {
        while lock.withLock({ running }) {
            var clientAddr = sockaddr_in()
            var clientLen = socklen_t(MemoryLayout<sockaddr_in>.size)
            let clientFD = withUnsafeMutablePointer(to: &clientAddr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    Darwin.accept(fd, $0, &clientLen)
                }
            }
            if clientFD < 0 { break }
            DispatchQueue.global(qos: .utility).async { [weak self] in
                self?.handleClient(clientFD)
            }
        }
    }

    private func handleClient(_ fd: Int32) {
        defer { Darwin.close(fd) }
        var noSigPipe: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe, socklen_t(MemoryLayout<Int32>.size))
        var tv = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var buffer = [UInt8](repeating: 0, count: 4096)
        let n = Darwin.recv(fd, &buffer, buffer.count, 0)
        guard n > 0, let request = String(bytes: buffer[0..<n], encoding: .utf8) else { return }
        let firstLine = request.split(separator: "\r\n", maxSplits: 1).first ?? ""
        let parts = firstLine.split(separator: " ")
        guard parts.count >= 2 else { return }
        let path = String(parts[1])

        if path == "/\(token)" || path == "/\(token)/" {
            let html = Self.buildHTML(report: report, token: token)
            sendResponse(fd: fd, status: "200 OK", contentType: "text/html; charset=utf-8",
                         disposition: nil, body: Data(html.utf8))
        } else if path == "/\(token)/download" {
            sendResponse(fd: fd, status: "200 OK", contentType: "text/plain; charset=utf-8",
                         disposition: "attachment; filename=\"\(report.filename)\"",
                         body: Data(report.text.utf8))
        } else {
            sendResponse(fd: fd, status: "404 Not Found", contentType: "text/plain; charset=utf-8",
                         disposition: nil, body: Data("Not Found".utf8))
        }
    }

    private func sendResponse(fd: Int32, status: String, contentType: String, disposition: String?, body: Data) {
        var header = "HTTP/1.1 \(status)\r\n"
        header += "Content-Type: \(contentType)\r\n"
        header += "Content-Length: \(body.count)\r\n"
        header += "Cache-Control: no-store\r\n"
        if let disposition { header += "Content-Disposition: \(disposition)\r\n" }
        header += "Connection: close\r\n\r\n"

        var payload = Data(header.utf8)
        payload.append(body)
        payload.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            var sent = 0
            while sent < payload.count {
                let written = Darwin.send(fd, base.advanced(by: sent), payload.count - sent, 0)
                if written <= 0 { break }
                sent += written
            }
        }
    }

    private static func localIPv4() -> String? {
        var addrs: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&addrs) == 0, let first = addrs else { return nil }
        defer { freeifaddrs(addrs) }
        var fallback: String?
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        while let current = cursor {
            defer { cursor = current.pointee.ifa_next }
            let flags = Int32(current.pointee.ifa_flags)
            guard (flags & IFF_UP) != 0, (flags & IFF_LOOPBACK) == 0,
                  let sa = current.pointee.ifa_addr, sa.pointee.sa_family == UInt8(AF_INET) else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(sa, socklen_t(sa.pointee.sa_len), &host, socklen_t(host.count),
                              nil, 0, NI_NUMERICHOST) == 0 else { continue }
            let ip = String(cString: host)
            let name = String(cString: current.pointee.ifa_name)
            if name == "en0" || name == "en1" { return ip }
            if fallback == nil { fallback = ip }
        }
        return fallback
    }

    private static func escapeHTML(_ text: String) -> String {
        text.replacingOccurrences(of: "&", with: "&amp;")
            .replacingOccurrences(of: "<", with: "&lt;")
            .replacingOccurrences(of: ">", with: "&gt;")
    }

    private static func buildHTML(report: DiagnosticLogExporter.Report, token: String) -> String {
        let bundle = InterfaceLanguage.bundle
        let l10n = { (key: String.LocalizationValue) in String(localized: key, bundle: bundle) }
        let escapedPreview = escapeHTML(report.previewTail)
        let titleText = l10n("diag.export_title")
        let subjectRaw = String(format: l10n("diag.mail_subject %@"), report.filename)
        let subject = subjectRaw.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? "HulTV-Log"
        let snippet = String(report.previewTail.suffix(1800))
        let bodyText = String(format: l10n("diag.mail_body %@"), snippet)
        let encodedBody = bodyText.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? ""
        let crashBadge = report.hasCrash
            ? "<span class=\"badge warn\">\(escapeHTML(l10n("diag.crash_detected")))</span>"
            : "<span class=\"badge ok\">\(escapeHTML(l10n("diag.runtime_log")))</span>"
        let lineCountText = escapeHTML(String(format: l10n("diag.line_count %lld"), Int64(report.lineCount)))
        let downloadLabel = escapeHTML(l10n("diag.web_download"))
        let emailLabel = escapeHTML(l10n("diag.web_email"))
        let copyLabel = escapeHTML(l10n("diag.web_copy"))
        let copiedLabel = l10n("diag.web_copied").replacingOccurrences(of: "'", with: "\\'")
        let copyFailedLabel = l10n("diag.web_copy_failed").replacingOccurrences(of: "'", with: "\\'")
        let privacyTip = escapeHTML(l10n("diag.privacy_note"))

        return """
        <!doctype html>
        <html>
        <head>
        <meta charset="utf-8">
        <meta name="viewport" content="width=device-width,initial-scale=1">
        <title>\(escapeHTML(titleText))</title>
        <style>
        body{font-family:-apple-system,BlinkMacSystemFont,"SF Pro Text",sans-serif;background:#f2f4f8;color:#1d1d1f;margin:0;padding:20px;}
        .card{max-width:680px;margin:0 auto;background:#fff;border-radius:18px;padding:22px;box-shadow:0 8px 24px rgba(0,0,0,.07);}
        h1{font-size:20px;margin:0 0 8px;}
        .meta{font-size:13px;color:#5e626a;margin-bottom:16px;display:flex;gap:8px;align-items:center;flex-wrap:wrap;}
        .badge{display:inline-block;padding:3px 10px;border-radius:999px;font-size:12px;font-weight:600;}
        .badge.ok{background:#e6f4ea;color:#137333;}
        .badge.warn{background:#fce8e6;color:#c5221f;}
        .actions{display:grid;grid-template-columns:1fr;gap:10px;margin-bottom:16px;}
        .btn{display:block;text-align:center;text-decoration:none;padding:13px 16px;border-radius:12px;font-weight:600;font-size:15px;border:none;cursor:pointer;}
        .btn.primary{background:#0071e3;color:#fff;}
        .btn.secondary{background:#eef1f6;color:#1d1d1f;}
        pre{background:#161618;color:#e5e5ea;padding:14px;border-radius:12px;font-size:11.5px;line-height:1.45;overflow:auto;max-height:360px;white-space:pre-wrap;word-break:break-all;}
        .tip{font-size:12.5px;color:#5e626a;margin-top:10px;line-height:1.5;}
        </style>
        </head>
        <body>
        <div class="card">
          <h1>\(escapeHTML(titleText))</h1>
          <div class="meta">\(crashBadge)<span>\(escapeHTML(report.filename))</span><span>\(lineCountText)</span></div>
          <div class="actions">
            <a class="btn primary" href="/\(token)/download">\(downloadLabel)</a>
            <a class="btn secondary" href="mailto:sybhzwh@gmail.com?subject=\(subject)&body=\(encodedBody)">\(emailLabel) (sybhzwh@gmail.com)</a>
            <button class="btn secondary" id="copyBtn" type="button">\(copyLabel)</button>
          </div>
          <pre id="preview">\(escapedPreview)</pre>
          <div class="tip">\(privacyTip)</div>
        </div>
        <script>
        document.getElementById('copyBtn').onclick = async () => {
          const text = document.getElementById('preview').innerText;
          try { await navigator.clipboard.writeText(text); document.getElementById('copyBtn').innerText = '\(copiedLabel)'; }
          catch (e) { alert('\(copyFailedLabel)'); }
        };
        </script>
        </body>
        </html>
        """
    }
}

struct DiagnosticLogExportSheet: View {
    let appVersion: String
    let close: () -> Void

    @Environment(\.scenePhase) private var phase
    @Environment(\.tvInterfaceViewport) private var viewport
    @State private var server: DiagnosticLogServer?
    @State private var url: String?
    @State private var qrImage: UIImage?
    @State private var report: DiagnosticLogExporter.Report?
    @State private var failed = false
    @FocusState private var closeFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            HStack(alignment: .center, spacing: 16) {
                TVPanelHeader(title: "diag.export_title", systemImage: "doc.text.magnifyingglass")
                Spacer(minLength: 12)
                if let report {
                    Text(report.hasCrash
                         ? String(localized: "diag.crash_detected", bundle: InterfaceLanguage.bundle)
                         : String(format: String(localized: "diag.line_count %lld", bundle: InterfaceLanguage.bundle), Int64(report.lineCount)))
                        .font(AppTheme.Typography.pillTitle)
                        .foregroundStyle(report.hasCrash ? Color.orange : AppTheme.secondaryText)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 8)
                        .background(AppTheme.subtleFill, in: Capsule())
                }
            }

            HStack(alignment: .center, spacing: 36) {
                VStack(spacing: 12) {
                    if let qrImage {
                        Image(uiImage: qrImage)
                            .interpolation(.none)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 220, height: 220)
                            .padding(16)
                            .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    } else {
                        RoundedRectangle(cornerRadius: 20, style: .continuous)
                            .fill(AppTheme.subtleFill)
                            .frame(width: 252, height: 252)
                            .overlay {
                                if failed {
                                    Image(systemName: "wifi.exclamationmark")
                                        .font(.system(size: 44))
                                        .foregroundStyle(AppTheme.secondaryText)
                                } else {
                                    ProgressView()
                                }
                            }
                    }
                }
                .frame(width: 256)

                VStack(alignment: .leading, spacing: 16) {
                    if let url {
                        Text(String(localized: "diag.scan_hint_tvos", bundle: InterfaceLanguage.bundle))
                            .font(AppTheme.Typography.rowTitle)
                            .foregroundStyle(AppTheme.primaryText)
                            .fixedSize(horizontal: false, vertical: true)

                        Text(verbatim: url)
                            .font(.system(size: 22, weight: .semibold, design: .monospaced))
                            .foregroundStyle(AppTheme.primaryText)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 10)
                            .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))

                        Text(String(localized: "diag.privacy_note", bundle: InterfaceLanguage.bundle))
                            .font(AppTheme.Typography.rowDetail)
                            .foregroundStyle(AppTheme.secondaryText)
                            .fixedSize(horizontal: false, vertical: true)
                    } else if failed {
                        TVNoticeBanner(message: "diag.server_failed", systemImage: "exclamationmark.triangle")
                    } else {
                        Text(String(localized: "diag.collecting", bundle: InterfaceLanguage.bundle))
                            .font(AppTheme.Typography.rowTitle)
                            .foregroundStyle(AppTheme.secondaryText)
                    }

                    HStack(spacing: 16) {
                        Button(String(localized: "common.close", bundle: InterfaceLanguage.bundle)) { close() }
                            .buttonStyle(TVPillButtonStyle())
                            .focused($closeFocused)
                    }
                    .padding(.top, 8)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(36)
        .frame(width: AppTheme.Layout.modalWidth(1080, in: viewport.width), alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .tvFrostedPanel(cornerRadius: 32)
        .task {
            let built = await Task.detached(priority: .utility) {
                DiagnosticLogExporter.buildReport(appVersion: appVersion)
            }.value
            guard !Task.isCancelled else { return }
            report = built
            let srv = DiagnosticLogServer(report: built)
            if let started = srv.start() {
                server = srv
                url = started
                qrImage = SourceTransferSheet.makeQRCode(from: started)
            } else {
                failed = true
            }
            await Task.yield()
            closeFocused = true
        }
        .onDisappear {
            server?.stop()
            server = nil
        }
        .onChange(of: phase) { _, next in
            if next != .active { close() }
        }
        .onExitCommand(perform: close)
    }
}
