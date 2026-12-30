import Foundation

/// Unified live-streaming protocol policy, URL validation/normalization,
/// SDP control resolution, and definitive error classification shared
/// across TVEngineKit and the tvOS app.
public enum TVELiveProtocol {
    public static let supportedSchemes: Set<String> = [
        "http", "https", "udp", "rtp", "rtsp", "rtsps", "rtmp", "rtmps"
    ]

    public static let directSchemes: Set<String> = [
        "udp", "rtp", "rtsp", "rtsps", "rtmp", "rtmps", "igmp"
    ]

    private static let nonRetryableStartupCodes: Set<String> = [
        "rtsp-401", "rtsp-403", "rtsp-404", "rtsp-410",
        "rtmp-not-found", "rtmp-rejected",
        "http-401", "http-403", "http-404", "http-410", "http-451",
    ]

    public static func normalizeLiveURLString(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let range = trimmed.range(of: "://") else { return trimmed }
        let scheme = trimmed[..<range.lowerBound].lowercased()
        let rest = trimmed[range.upperBound...]
        if scheme == "igmp" {
            let stripped = rest.hasPrefix("@") ? rest.dropFirst() : rest
            return "udp://\(stripped)"
        }
        if (scheme == "udp" || scheme == "rtp") && rest.hasPrefix("@") {
            return "\(scheme)://\(rest.dropFirst())"
        }
        return trimmed
    }

    public static func normalizeLiveURL(_ url: URL) -> URL {
        let normalized = normalizeLiveURLString(url.absoluteString)
        return URL(string: normalized) ?? url
    }

    public static func validateLiveURL(_ url: URL) -> URL? {
        let normalized = normalizeLiveURL(url)
        if normalized.isFileURL {
            guard normalized.host?.isEmpty != false, normalized.query == nil, normalized.fragment == nil,
                  let cache = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else { return nil }
            let root = cache.resolvingSymlinksInPath().appendingPathComponent("TVEMedia").path + "/"
            let file = normalized.standardizedFileURL.resolvingSymlinksInPath()
            guard file.path.hasPrefix(root), (try? file.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true else { return nil }
            return file
        }
        guard let scheme = normalized.scheme?.lowercased(),
              supportedSchemes.contains(scheme),
              let host = normalized.host, !host.isEmpty,
              normalized.user == nil, normalized.password == nil,
              normalized.fragment == nil else {
            return nil
        }
        return normalized
    }

    public static func validateHTTPURL(_ url: URL) -> URL? {
        guard let scheme = url.scheme?.lowercased(),
              (scheme == "http" || scheme == "https"),
              let host = url.host, !host.isEmpty,
              url.user == nil, url.password == nil,
              url.fragment == nil else {
            return nil
        }
        return url
    }

    /// Maps schemes handled by native transport onto OwnedCore-compatible canonical URLs.
    public static func canonicalCoreURL(_ url: URL) -> String {
        let raw = normalizeLiveURL(url).absoluteString
        guard let range = raw.range(of: "://") else { return raw }
        let scheme = raw[..<range.lowerBound].lowercased()
        let rest = raw[range.upperBound...]
        switch scheme {
        case "rtsps": return "rtsp://\(rest)"
        case "rtmp": return "http://\(rest)"
        case "rtmps": return "https://\(rest)"
        default: return raw
        }
    }

    public static func isDirectScheme(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        return directSchemes.contains(scheme)
    }

    public static func isNonRetryableStartupError(_ code: String?) -> Bool {
        guard let code else { return false }
        return nonRetryableStartupCodes.contains(code)
    }

    // Caption delay recovery must not reopen a request already rejected upstream.
    // Rust makes the routing decision when the failure reaches the application.
    public static func isDefinitiveSourceError(_ code: String?) -> Bool {
        guard let code else { return false }
        return isResponseFailure(code) || nonRetryableStartupCodes.contains(code) ||
            ["network-dns", "network-no-route", "network-connect", "network-tls-handshake",
             "network-offline", "authorization-required", "access-denied", "release-failed",
             "INVALID_URL", "UNSUPPORTED_REQUEST_HEADERS"].contains(code)
    }

    private static func isResponseFailure(_ code: String) -> Bool {
        guard code.hasPrefix("http-") || code.hasPrefix("rtsp-"), code.utf8.count == 8,
              let status = Int(code.suffix(3)) else { return false }
        return (400...599).contains(status)
    }

    /// Preserve transport evidence without inferring HTTP status from a local error.
    public static func urlFailureCode(_ code: Int) -> String? {
        switch code {
        case NSURLErrorTimedOut: return "network-timeout"
        case NSURLErrorCannotFindHost, NSURLErrorDNSLookupFailed: return "network-dns"
        case NSURLErrorCannotConnectToHost: return "network-connect"
        case NSURLErrorNotConnectedToInternet, NSURLErrorDataNotAllowed,
             NSURLErrorInternationalRoamingOff, NSURLErrorCallIsActive:
            return "network-offline"
        case NSURLErrorNetworkConnectionLost, NSURLErrorCannotLoadFromNetwork:
            return "network-interrupted-io"
        case NSURLErrorSecureConnectionFailed, NSURLErrorServerCertificateUntrusted,
             NSURLErrorServerCertificateHasBadDate, NSURLErrorServerCertificateNotYetValid,
             NSURLErrorServerCertificateHasUnknownRoot, NSURLErrorClientCertificateRejected,
             NSURLErrorClientCertificateRequired, NSURLErrorAppTransportSecurityRequiresSecureConnection:
            return "network-tls-handshake"
        case NSURLErrorUserAuthenticationRequired: return "authorization-required"
        case NSURLErrorBadURL, NSURLErrorUnsupportedURL: return "INVALID_URL"
        case NSURLErrorBadServerResponse, NSURLErrorCannotParseResponse,
             NSURLErrorZeroByteResource, NSURLErrorCannotDecodeRawData,
             NSURLErrorCannotDecodeContentData, NSURLErrorHTTPTooManyRedirects,
             NSURLErrorRedirectToNonExistentLocation:
            return "network-protocol"
        default: return nil
        }
    }

    /// Only machine codes from the active host may cross the playback bridge.
    public static func playbackFailureCode(_ diagnostic: String?) -> String {
        guard let code = diagnostic else { return "unknown" }
        if code.hasPrefix("network-"), let value = Int(code.dropFirst("network-".count)) {
            return urlFailureCode(value) ?? "unknown"
        }
        if isResponseFailure(code) { return code }
        if code.hasPrefix("native-"), let value = Int32(code.dropFirst("native-".count)) {
            return "native-\(value)"
        }
        switch code {
        case "physical-return-incomplete": return "release-failed"
        case "start-refused": return "player-error"
        case "INVALID_URL", "UNSUPPORTED_REQUEST_HEADERS", "release-failed", "display-timeout",
             "authorization-required", "access-denied", "InvalidIdentity",
             "rtsp-redirect", "rtsp-stalled", "rtmp-handshake", "rtmp-rejected", "rtmp-not-found",
             "rtmp-stalled", "udp-timeout", "InvalidState", "Expired", "Extent", "Budget",
             "Unsupported", "HostFailure", "InvalidTime", "unmatched-video-pts", "surface-lost",
             "player-error", "codec-unsupported", "decode-failed",
             "network-io", "network-no-route", "network-offline", "network-tls-handshake",
             "network-protocol", "network-eof", "network-socket", "network-ssl",
             "network-dns", "network-connect", "network-timeout", "network-interrupted-io":
            return code
        default: return "unknown"
        }
    }

    /// Resolves an SDP `a=control:` URI against an RTSP base URL without corrupting `?query`.
    static func resolveSdpControlURL(baseURL: String, controlValue: String) -> String? {
        let value = controlValue.trimmingCharacters(in: .whitespacesAndNewlines)
        if value.isEmpty || value == "*" { return nil }
        let lower = value.lowercased()
        if lower.hasPrefix("rtsp://") || lower.hasPrefix("rtsps://") { return value }
        let cleanBase = baseURL.trimmingCharacters(in: .whitespacesAndNewlines)
            .split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? baseURL
        let parts = cleanBase.split(separator: "?", maxSplits: 1, omittingEmptySubsequences: false)
        let baseWithoutQuery = String(parts[0])
        let baseQuery = parts.count > 1 ? String(parts[1]) : nil
        let withSlash = baseWithoutQuery.hasSuffix("/") ? baseWithoutQuery : baseWithoutQuery + "/"
        guard let base = URL(string: withSlash),
              let resolved = URL(string: value, relativeTo: base)?.absoluteURL else {
            return nil
        }
        if resolved.query == nil, let baseQuery, !baseQuery.isEmpty {
            return "\(resolved.absoluteString)?\(baseQuery)"
        }
        return resolved.absoluteString
    }
}
