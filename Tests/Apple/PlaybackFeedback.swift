// Host-only probe. Compile with Vendor/TVEngine/TVEngineKit/App/Core/TVELiveProtocol.swift.
import Foundation

@main
enum PlaybackFeedback {
    static func main() throws {
        let diagnostics = [
            "http-404": "http-404", "http-410": "http-410", "http-429": "http-429",
            "rtsp-403": "rtsp-403", "rtmp-rejected": "rtmp-rejected",
            "network--1001": "network-timeout", "network--1003": "network-dns",
            "network--1004": "network-connect", "network--1005": "network-interrupted-io",
            "network--1009": "network-offline", "network--1202": "network-tls-handshake",
            "network--1011": "network-protocol", "network-protocol": "network-protocol",
            "network--1013": "authorization-required", "network--1100": "unknown",
            "network--1102": "unknown", "Expired": "Expired", "native-8": "native-8",
            "InvalidState": "InvalidState", "Extent": "Extent", "Unsupported": "Unsupported",
            "physical-return-incomplete": "release-failed", "display-timeout": "display-timeout",
            "codec-unsupported": "codec-unsupported", "decode-failed": "decode-failed",
            "surface-lost": "surface-lost", "player-error": "player-error",
            "http-4040": "unknown", "http-404?key=secret": "unknown",
            "https://example.invalid/a.m3u8": "unknown", "arbitrary-token": "unknown"
        ]
        for (raw, expected) in diagnostics {
            precondition(TVELiveProtocol.playbackFailureCode(raw) == expected, raw)
        }
        precondition(TVELiveProtocol.playbackFailureCode(nil) == "unknown")
        precondition(TVELiveProtocol.isDefinitiveSourceError("http-403"))
        precondition(TVELiveProtocol.isDefinitiveSourceError("network-offline"))
        precondition(!TVELiveProtocol.isDefinitiveSourceError("status=403"))
        precondition(!TVELiveProtocol.isDefinitiveSourceError("Unsupported"))

        let file = URL(fileURLWithPath: "Apple/Localizable.xcstrings")
        let catalog = try JSONSerialization.jsonObject(with: Data(contentsOf: file)) as! [String: Any]
        let strings = catalog["strings"] as! [String: [String: Any]]
        let attempts = strings["playback_attempt_counts %1$d %2$d"]!["localizations"] as! [String: [String: Any]]
        precondition(attempts.count == 9)
        for (language, entry) in attempts {
            let unit = entry["stringUnit"] as! [String: String]
            let rendered = String(format: unit["value"]!, locale: Locale(identifier: language), 7, 2)
            precondition(!rendered.contains("%") && rendered.contains("7") && rendered.contains("2"), language)
        }
        print("PASS \(diagnostics.count) TVE diagnostic cases and \(attempts.count) localized playback summaries")
    }
}
