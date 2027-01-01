import Foundation
import os
import Security
import TVEngineKit

enum SourceKind: String, CaseIterable, Identifiable, Codable {
    case m3u, xtream
    var id: Self { self }
    var title: String { self == .m3u ? "M3U Subscription" : "Xtream" }
}

enum LiveSourceCategory: String, CaseIterable, Identifiable, Sendable {
    case general, mediaServer, tuner, cloud
    var id: Self { self }
    var title: String {
        switch self {
        case .general: "General (2)"
        case .mediaServer: "Media Servers"
        case .tuner: "TV Tuners"
        case .cloud: "Public Cloud"
        }
    }
    var inputs: [LiveSourceInput] {
        switch self {
        case .general: [.m3u, .direct, .xtream]
        case .mediaServer: [.jellyfin, .emby, .channelsDVR, .plex]
        case .tuner: [.hdHomeRun, .tvheadend, .enigma2, .mirakurun, .nextPVR, .dvbViewer, .fritzBox]
        case .cloud: [.boxCast]
        }
    }
}

enum LiveSourceInput: String, CaseIterable, Identifiable, Codable, Sendable {
    case m3u, direct, jellyfin, emby, channelsDVR, plex, hdHomeRun, tvheadend, enigma2, mirakurun, nextPVR, dvbViewer, fritzBox, boxCast, xtream
    var id: Self { self }
    var category: LiveSourceCategory {
        switch self {
        case .m3u, .direct, .xtream: .general
        case .jellyfin, .emby, .channelsDVR, .plex: .mediaServer
        case .hdHomeRun, .tvheadend, .enigma2, .mirakurun, .nextPVR, .dvbViewer, .fritzBox: .tuner
        case .boxCast: .cloud
        }
    }
    var subscriptionKind: SourceKind { self == .xtream ? .xtream : .m3u }
    var needsLogin: Bool { self == .xtream || self == .tvheadend }
    var needsToken: Bool { self == .jellyfin || self == .emby || self == .plex }
    var title: String {
        switch self {
        case .m3u: "M3U"
        case .direct: "source.direct"
        case .jellyfin: "Jellyfin"
        case .emby: "Emby"
        case .channelsDVR: "Channels DVR"
        case .plex: "Plex Live TV"
        case .hdHomeRun: "HDHomeRun"
        case .tvheadend: "Tvheadend"
        case .enigma2: "Enigma2"
        case .mirakurun: "Mirakurun"
        case .nextPVR: "NextPVR"
        case .dvbViewer: "DVBViewer"
        case .fritzBox: "FRITZ!Box"
        case .boxCast: "BoxCast"
        case .xtream: "Xtream"
        }
    }
    var addressLabel: String {
        switch self {
        case .m3u: "source.m3uAddress"
        case .direct: "source.directAddress"
        case .jellyfin: "Jellyfin Server URL"
        case .emby: "Emby Server URL"
        case .channelsDVR: "Channels DVR URL"
        case .plex: "Plex Server URL"
        case .hdHomeRun: "source.tunerAddress"
        case .tvheadend: "source.tvheadendAddress"
        case .enigma2: "Enigma2 (OpenWebif) Address"
        case .mirakurun: "Mirakurun Server URL"
        case .nextPVR: "NextPVR Server URL"
        case .dvbViewer: "DVBViewer Server URL"
        case .fritzBox: "FRITZ!Box Router Address"
        case .boxCast: "source.boxCastChannel"
        case .xtream: "source.xtreamAddress"
        }
    }
    var tokenLabel: String {
        self == .plex ? "X-Plex-Token" : "API Key"
    }
}

enum LiveInputDownload {
    static func direct(_ credential: SourceCredential) throws -> SourceDownload {
        let url = try credential.directStreamURL
        let name = credential.liveChannelName ?? url.host() ?? url.lastPathComponent
        let text = try encode([["name": name, "url": url.absoluteString]])
        return SourceDownload(text: text, base: nil, etag: nil, modified: nil)
    }

    static func tuner(_ credential: SourceCredential, previous: Subscription?) async throws -> SourceDownload {
        let url = try tunerAddress(credential.address)
        guard var parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              ["", "/", "/lineup.json"].contains(parts.path), parts.query == nil, parts.fragment == nil else {
            throw IPTVError.invalidAddress
        }
        parts.path = "/lineup.json"
        guard let lineup = parts.url else { throw IPTVError.invalidAddress }
        let download = try await SourceDownload.fetch(lineup, previous: previous, restrictedOrigin: true,
                                                      userAgent: credential.playbackUserAgent)
        guard let body = download.text else { return download }
        let text = try tunerPlaylist(body, device: url)
        return SourceDownload(text: text, base: nil, etag: download.etag, modified: download.modified)
    }

    static func tunerAddress(_ address: String) throws -> URL {
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let url = address.contains("://") ? address : "http://" + address
        guard !address.isEmpty else { throw IPTVError.invalidAddress }
        return try SourceCredential(address: url, username: "", password: "").base
    }

    static func tunerPlaylist(_ body: String, device: URL) throws -> String {
        guard let lineup = try JSONSerialization.jsonObject(with: Data(body.utf8)) as? [[String: Any]],
              let host = device.host() else { throw IPTVError.core("invalidPlaylist") }
        var seen = Set<String>()
        let channels: [[String: String]] = lineup.compactMap { entry in
            if let drm = entry["DRM"], (drm as? NSNumber)?.intValue != 0 { return nil }
            if let tags = entry["Tags"] as? [String], tags.contains(where: { $0.lowercased() == "drm" }) { return nil }
            guard let number = entry["GuideNumber"] as? String, !number.trimmingCharacters(in: .whitespaces).isEmpty,
                  let name = entry["GuideName"] as? String, !name.trimmingCharacters(in: .whitespaces).isEmpty,
                  let address = entry["URL"] as? String, var stream = URLComponents(string: address),
                  TVELiveProtocol.supportedSchemes.contains(stream.scheme?.lowercased() ?? ""),
                  stream.host != nil, stream.user == nil, stream.password == nil, stream.fragment == nil,
                  !stream.path.isEmpty else { return nil }
            // The tuner can advertise its IP even when the user connects by mDNS.
            stream.host = host
            guard let address = stream.url, seen.insert(number).inserted else { return nil }
            return ["name": name, "tvg-id": number, "url": address.absoluteString]
        }
        guard !channels.isEmpty else { throw IPTVError.core("emptyTuner") }
        return try encode(channels)
    }

    static func channelList(_ text: String) throws {
        let hlsTags = ["#EXT-X-STREAM-INF:", "#EXT-X-TARGETDURATION:", "#EXT-X-I-FRAME-STREAM-INF:"]
        let hls = text.split(whereSeparator: \.isNewline).contains { line in
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            return hlsTags.contains { trimmed.hasPrefix($0) }
        }
        if hls { throw IPTVError.core("liveStreamUseDirect") }
    }

    static func encode(_ channels: [[String: String]]) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: channels, options: [.sortedKeys]), as: UTF8.self)
    }

    static func channelsDVR(_ credential: SourceCredential, previous: Subscription?) async throws -> SourceDownload {
        let base = try credential.base
        guard var parts = URLComponents(url: base, resolvingAgainstBaseURL: false),
              parts.user == nil, parts.password == nil else { throw IPTVError.invalidAddress }
        let rootPath = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        parts.path = "/" + [rootPath, "devices/ANY/channels.m3u"].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = [URLQueryItem(name: "format", value: "ts")]
        parts.fragment = nil
        guard let url = parts.url else { throw IPTVError.invalidAddress }
        let download = try await SourceDownload.fetch(url, previous: previous, restrictedOrigin: true,
                                                      userAgent: credential.playbackUserAgent)
        guard var text = download.text else { return download }
        try channelList(text)
        if !text.localizedCaseInsensitiveContains("url-tvg") && !text.localizedCaseInsensitiveContains("x-tvg-url") {
            var guideParts = parts
            guideParts.path = "/" + [rootPath, "devices/ANY/guide/xmltv"].filter { !$0.isEmpty }.joined(separator: "/")
            guideParts.queryItems = nil
            if let guideURL = guideParts.url?.absoluteString,
               let range = text.range(of: "#EXTM3U") {
                text.replaceSubrange(range, with: "#EXTM3U x-tvg-url=\"\(guideURL)\"")
            }
        }
        return SourceDownload(text: text, base: download.base, etag: download.etag, modified: download.modified)
    }

    /// Official Mirakurun REST API (Japanese ISDB-T/BS/CS open tuner standard).
    static func mirakurun(_ credential: SourceCredential) async throws -> SourceDownload {
        let base = try credential.base
        guard var parts = URLComponents(url: base, resolvingAgainstBaseURL: false),
              parts.user == nil, parts.password == nil else { throw IPTVError.invalidAddress }
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        parts.path = "/" + [root, "api/channels"].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = nil
        parts.fragment = nil
        guard let url = parts.url else { throw IPTVError.invalidAddress }
        let download = try await SourceDownload.fetch(url, restrictedOrigin: true, userAgent: credential.playbackUserAgent)
        guard let text = download.text,
              let list = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [[String: Any]] else {
            throw IPTVError.core("invalidPlaylist")
        }
        var rows: [[String: String]] = []
        for entry in list {
            let type = (entry["type"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let channel = (entry["channel"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let fallbackName = (entry["name"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? channel
            let group = type == "GR" ? "GR" : (type.isEmpty ? "Mirakurun" : type)
            if let services = entry["services"] as? [[String: Any]], !services.isEmpty {
                for svc in services {
                    guard let idNum = svc["id"] as? NSNumber else { continue }
                    let svcName = ((svc["name"] as? String) ?? fallbackName).trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !svcName.isEmpty else { continue }
                    var streamParts = parts
                    streamParts.path = "/" + [root, "api/services/\(idNum.int64Value)/stream"].filter { !$0.isEmpty }.joined(separator: "/")
                    guard let streamURL = streamParts.url?.absoluteString else { continue }
                    rows.append(["name": svcName, "group": group, "tvg-id": "\(idNum.int64Value)", "url": streamURL])
                }
            } else if !type.isEmpty, !channel.isEmpty, !fallbackName.isEmpty {
                var streamParts = parts
                streamParts.path = "/" + [root, "api/channels/\(type)/\(channel)/stream"].filter { !$0.isEmpty }.joined(separator: "/")
                guard let streamURL = streamParts.url?.absoluteString else { continue }
                rows.append(["name": fallbackName, "group": group, "tvg-id": "\(type)-\(channel)", "url": streamURL])
            }
        }
        guard !rows.isEmpty else { throw IPTVError.core("emptyTuner") }
        return SourceDownload(text: try encode(rows), base: nil, etag: nil, modified: nil)
    }

    /// Official NextPVR M3U + XMLTV endpoints.
    static func nextPVR(_ credential: SourceCredential, previous: Subscription?) async throws -> SourceDownload {
        let base = try credential.base
        guard var parts = URLComponents(url: base, resolvingAgainstBaseURL: false),
              parts.user == nil, parts.password == nil else { throw IPTVError.invalidAddress }
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        parts.path = "/" + [root, "channels"].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = nil
        parts.fragment = nil
        guard let url = parts.url else { throw IPTVError.invalidAddress }
        let download = try await SourceDownload.fetch(url, previous: previous, restrictedOrigin: true,
                                                      userAgent: credential.playbackUserAgent)
        guard var text = download.text else { return download }
        try channelList(text)
        if !text.localizedCaseInsensitiveContains("url-tvg") && !text.localizedCaseInsensitiveContains("x-tvg-url") {
            var guideParts = parts
            guideParts.path = "/" + [root, "service"].filter { !$0.isEmpty }.joined(separator: "/")
            guideParts.queryItems = [URLQueryItem(name: "method", value: "channel.xmltv")]
            if let guideURL = guideParts.url?.absoluteString, let range = text.range(of: "#EXTM3U") {
                text.replaceSubrange(range, with: "#EXTM3U x-tvg-url=\"\(guideURL)\"")
            }
        }
        return SourceDownload(text: text, base: download.base, etag: download.etag, modified: download.modified)
    }

    /// Official DVBViewer Media Server M3U + XMLTV endpoints.
    static func dvbViewer(_ credential: SourceCredential, previous: Subscription?) async throws -> SourceDownload {
        let base = try credential.base
        guard var parts = URLComponents(url: base, resolvingAgainstBaseURL: false),
              parts.user == nil, parts.password == nil else { throw IPTVError.invalidAddress }
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        parts.path = "/" + [root, "api/getchannelsm3u.html"].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = nil
        parts.fragment = nil
        guard let url = parts.url else { throw IPTVError.invalidAddress }
        let download = try await SourceDownload.fetch(url, previous: previous, restrictedOrigin: true,
                                                      userAgent: credential.playbackUserAgent)
        guard var text = download.text else { return download }
        try channelList(text)
        if !text.localizedCaseInsensitiveContains("url-tvg") && !text.localizedCaseInsensitiveContains("x-tvg-url") {
            var guideParts = parts
            guideParts.path = "/" + [root, "api/epg.html"].filter { !$0.isEmpty }.joined(separator: "/")
            guideParts.queryItems = [URLQueryItem(name: "lvl", value: "2")]
            if let guideURL = guideParts.url?.absoluteString, let range = text.range(of: "#EXTM3U") {
                text.replaceSubrange(range, with: "#EXTM3U x-tvg-url=\"\(guideURL)\"")
            }
        }
        return SourceDownload(text: text, base: download.base, etag: download.etag, modified: download.modified)
    }

    /// Official AVM FRITZ!Box DVB-C router playlists (HD + SD).
    static func fritzBox(_ credential: SourceCredential) async throws -> SourceDownload {
        let base = try tunerAddress(credential.address)
        guard let parts = URLComponents(url: base, resolvingAgainstBaseURL: false),
              parts.user == nil, parts.password == nil else { throw IPTVError.invalidAddress }
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        var mergedLines: [String] = ["#EXTM3U"]
        var foundAny = false
        for playlist in ["dvb/m3u/tvhd.m3u", "dvb/m3u/tvsd.m3u"] {
            var p = parts
            p.path = "/" + [root, playlist].filter { !$0.isEmpty }.joined(separator: "/")
            p.queryItems = nil
            p.fragment = nil
            guard let url = p.url,
                  let dl = try? await SourceDownload.fetch(url, restrictedOrigin: true, userAgent: credential.playbackUserAgent),
                  let body = dl.text, !body.isEmpty else { continue }
            foundAny = true
            for line in body.split(whereSeparator: \.isNewline) {
                let s = String(line)
                if s.hasPrefix("#EXTM3U") { continue }
                mergedLines.append(s)
            }
        }
        guard foundAny else { throw IPTVError.core("emptyTuner") }
        let merged = mergedLines.joined(separator: "\n")
        return SourceDownload(text: merged, base: base, etag: nil, modified: nil)
    }

    /// Official Enigma2 OpenWebif API (/api/getallservices with /web/getallservices XML fallback).
    static func enigma2(_ credential: SourceCredential) async throws -> SourceDownload {
        let base = try tunerAddress(credential.address)
        guard var parts = URLComponents(url: base, resolvingAgainstBaseURL: false),
              let host = base.host(), !host.isEmpty,
              parts.user == nil, parts.password == nil else { throw IPTVError.invalidAddress }
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let streamBase = "http://\(host):8001/"
        var rows: [[String: String]] = []

        // Try modern OpenWebif JSON endpoint first.
        parts.path = "/" + [root, "api/getallservices"].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = nil
        parts.fragment = nil
        if let apiURL = parts.url,
           let dl = try? await SourceDownload.fetch(apiURL, restrictedOrigin: true, userAgent: credential.playbackUserAgent),
           let text = dl.text,
           let json = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any],
           let bouquets = json["services"] as? [[String: Any]] {
            for bouquet in bouquets {
                let group = ((bouquet["servicename"] as? String) ?? "Enigma2").trimmingCharacters(in: .whitespacesAndNewlines)
                for svc in bouquet["subservices"] as? [[String: Any]] ?? [] {
                    let ref = ((svc["servicereference"] as? String) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                    let name = ((svc["servicename"] as? String) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                    if ref.isEmpty || name.isEmpty || ref.hasPrefix("1:64:") { continue }
                    rows.append(["name": name, "group": group.isEmpty ? "Enigma2" : group,
                                 "tvg-id": ref, "url": streamBase + ref])
                }
            }
        }

        // Fallback to classic OpenWebif XML endpoint.
        if rows.isEmpty {
            parts.path = "/" + [root, "web/getallservices"].filter { !$0.isEmpty }.joined(separator: "/")
            guard let xmlURL = parts.url else { throw IPTVError.invalidAddress }
            let dl = try await SourceDownload.fetch(xmlURL, restrictedOrigin: true, userAgent: credential.playbackUserAgent)
            guard let xml = dl.text, !xml.isEmpty else { throw IPTVError.core("emptyTuner") }
            let bouquetRegex = try NSRegularExpression(pattern: "<e2bouquet>(.*?)</e2bouquet>", options: [.dotMatchesLineSeparators])
            let serviceRegex = try NSRegularExpression(pattern: "<e2service>\\s*<e2servicereference>(.*?)</e2servicereference>\\s*<e2servicename>(.*?)</e2servicename>\\s*</e2service>", options: [.dotMatchesLineSeparators])
            let nameRegex = try NSRegularExpression(pattern: "<e2servicename>(.*?)</e2servicename>", options: [.dotMatchesLineSeparators])
            let nsXML = xml as NSString
            for bMatch in bouquetRegex.matches(in: xml, range: NSRange(location: 0, length: nsXML.length)) {
                let block = nsXML.substring(with: bMatch.range(at: 1))
                let nsBlock = block as NSString
                let group = nameRegex.firstMatch(in: block, range: NSRange(location: 0, length: nsBlock.length))
                    .map { nsBlock.substring(with: $0.range(at: 1)).trimmingCharacters(in: .whitespacesAndNewlines) } ?? "Enigma2"
                for sMatch in serviceRegex.matches(in: block, range: NSRange(location: 0, length: nsBlock.length)) {
                    let ref = nsBlock.substring(with: sMatch.range(at: 1)).trimmingCharacters(in: .whitespacesAndNewlines)
                    let name = nsBlock.substring(with: sMatch.range(at: 2)).trimmingCharacters(in: .whitespacesAndNewlines)
                    if ref.isEmpty || name.isEmpty || ref.hasPrefix("1:64:") { continue }
                    rows.append(["name": name, "group": group.isEmpty ? "Enigma2" : group,
                                 "tvg-id": ref, "url": streamBase + ref])
                }
            }
        }
        guard !rows.isEmpty else { throw IPTVError.core("emptyTuner") }
        return SourceDownload(text: try encode(rows), base: nil, etag: nil, modified: nil)
    }
}

/// Official Live TV adapter for Jellyfin and Emby servers using standard REST endpoints.
enum MediaServerLive {
    private struct ChannelResponse: Decodable {
        struct Item: Decodable {
            let Id: String?
            let Name: String?
            let ChannelNumber: String?
            let Number: String?
        }
        let Items: [Item]?
    }

    private struct PlaybackInfo: Decodable {
        struct Source: Decodable {
            let DirectStreamUrl: String?
            let TranscodingUrl: String?
        }
        let MediaSources: [Source]?
    }

    static func lineup(_ credential: SourceCredential) async throws -> SourceDownload {
        let base = try server(credential)
        let token = credential.password.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty else { throw IPTVError.core("invalidCredentials") }
        let url = endpoint(base, path: "LiveTv/Channels", query: [
            URLQueryItem(name: "api_key", value: token),
            URLQueryItem(name: "EnableUserData", value: "false")
        ])
        let download = try await SourceDownload.fetch(url, restrictedOrigin: true, userAgent: credential.playbackUserAgent)
        guard let text = download.text,
              let decoded = try? JSONDecoder().decode(ChannelResponse.self, from: Data(text.utf8)) else {
            throw IPTVError.core("invalidPlaylist")
        }
        let groupName = credential.liveInput == .emby ? "Emby Live TV" : "Jellyfin Live TV"
        var rows: [[String: String]] = []
        for item in decoded.Items ?? [] {
            guard let id = item.Id?.trimmingCharacters(in: .whitespacesAndNewlines), !id.isEmpty,
                  let name = item.Name?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty else { continue }
            let cleanURL = endpoint(base, path: "LiveTv/Channels/\(id)", query: []).absoluteString
            var row: [String: String] = ["name": name, "group": groupName, "tvg-id": id, "url": cleanURL]
            if let num = item.ChannelNumber ?? item.Number, !num.isEmpty { row["tvg-chno"] = num }
            rows.append(row)
        }
        guard !rows.isEmpty else { throw IPTVError.core("invalidPlaylist") }
        return SourceDownload(text: try LiveInputDownload.encode(rows), base: nil, etag: nil, modified: nil)
    }

    static func playableURL(_ address: String, credential: SourceCredential) async throws -> URL {
        let base = try server(credential)
        let token = credential.password.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty, let parsed = URL(string: address) else { throw IPTVError.core("invalidCredentials") }
        let id = parsed.lastPathComponent
        guard !id.isEmpty else { throw IPTVError.invalidAddress }

        let infoURL = endpoint(base, path: "Items/\(id)/PlaybackInfo", query: [
            URLQueryItem(name: "api_key", value: token)
        ])
        var request = URLRequest(url: infoURL)
        request.httpMethod = "POST"
        request.timeoutInterval = 8
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue(token, forHTTPHeaderField: "X-Emby-Token")
        request.setValue(SourceCredential.resolvedUserAgent(credential.playbackUserAgent), forHTTPHeaderField: "User-Agent")
        request.httpBody = Data("{}".utf8)
        let apiSession = Self.apiSession
        if let (data, response) = try? await apiSession.data(for: request),
           let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
           let info = try? JSONDecoder().decode(PlaybackInfo.self, from: data),
           let source = info.MediaSources?.first,
           let candidate = source.DirectStreamUrl ?? source.TranscodingUrl, !candidate.isEmpty,
           let resolved = URL(string: candidate, relativeTo: base)?.absoluteURL {
            return appendTokenIfMissing(resolved, name: "api_key", token: token)
        }
        return endpoint(base, path: "Videos/\(id)/master.m3u8", query: [
            URLQueryItem(name: "api_key", value: token),
            URLQueryItem(name: "MediaSourceId", value: id)
        ])
    }

    private static let apiSession: URLSession = {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 10
        cfg.timeoutIntervalForResource = 25
        return URLSession(configuration: cfg)
    }()

    private static func server(_ credential: SourceCredential) throws -> URL {
        let base = try credential.base
        guard base.query() == nil, base.fragment() == nil else { throw IPTVError.invalidAddress }
        return base
    }

    private static func endpoint(_ base: URL, path: String, query: [URLQueryItem]) -> URL {
        var parts = URLComponents(url: base, resolvingAgainstBaseURL: false) ?? URLComponents()
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let suffix = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        parts.path = "/" + [root, suffix].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = query.isEmpty ? nil : query
        parts.fragment = nil
        return parts.url ?? base
    }

    private static func appendTokenIfMissing(_ url: URL, name: String, token: String) -> URL {
        guard var parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return url }
        var items = parts.queryItems ?? []
        if !items.contains(where: { $0.name.caseInsensitiveCompare(name) == .orderedSame }) {
            items.append(URLQueryItem(name: name, value: token))
            parts.queryItems = items
        }
        return parts.url ?? url
    }
}

/// Official Live TV & DVR adapter for user-owned Plex Media Server instances.
enum PlexLive {
    static func lineup(_ credential: SourceCredential) async throws -> SourceDownload {
        let base = try credential.base
        let token = credential.password.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty else { throw IPTVError.core("invalidCredentials") }
        let dvrsJSON = try await fetchJSON(endpoint(base, path: "livetv/dvrs", query: [
            URLQueryItem(name: "X-Plex-Token", value: token)
        ]), credential: credential)
        guard let container = dvrsJSON["MediaContainer"] as? [String: Any],
              let dvrs = container["Dvr"] as? [[String: Any]], !dvrs.isEmpty else {
            throw IPTVError.core("invalidPlaylist")
        }

        var rows: [[String: String]] = []
        for dvr in dvrs {
            let dvrKey = "\(dvr["key"] ?? "")"
            guard !dvrKey.isEmpty else { continue }
            var channelItems: [[String: Any]] = []
            if let chJSON = try? await fetchJSON(endpoint(base, path: "livetv/dvrs/\(dvrKey)/channels", query: [
                URLQueryItem(name: "X-Plex-Token", value: token)
            ]), credential: credential),
               let chContainer = chJSON["MediaContainer"] as? [String: Any],
               let list = chContainer["Channel"] as? [[String: Any]] {
                channelItems = list
            }
            for ch in channelItems {
                let vcn = (ch["vcn"] as? String) ?? (ch["channelVcn"] as? String) ?? (ch["key"] as? String) ?? ""
                let title = (ch["title"] as? String) ?? (ch["callSign"] as? String) ?? vcn
                guard !vcn.isEmpty, !title.isEmpty else { continue }
                let tuneURL = endpoint(base, path: "livetv/dvrs/\(dvrKey)/tune", query: [
                    URLQueryItem(name: "channelIdentifier", value: vcn)
                ]).absoluteString
                rows.append([
                    "name": title,
                    "group": "Plex Live TV",
                    "tvg-id": vcn,
                    "tvg-chno": vcn,
                    "url": tuneURL
                ])
            }
        }
        guard !rows.isEmpty else { throw IPTVError.core("invalidPlaylist") }
        return SourceDownload(text: try LiveInputDownload.encode(rows), base: nil, etag: nil, modified: nil)
    }

    static func playableURL(_ address: String, credential: SourceCredential) async throws -> URL {
        let base = try credential.base
        let token = credential.password.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty, var parts = URLComponents(string: address) else { throw IPTVError.core("invalidCredentials") }
        var items = parts.queryItems ?? []
        items.append(URLQueryItem(name: "X-Plex-Token", value: token))
        parts.queryItems = items
        guard let tuneURL = parts.url else { throw IPTVError.invalidAddress }

        var request = URLRequest(url: tuneURL)
        request.httpMethod = "POST"
        request.timeoutInterval = 10
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue(token, forHTTPHeaderField: "X-Plex-Token")
        request.setValue(SourceCredential.resolvedUserAgent(credential.playbackUserAgent), forHTTPHeaderField: "User-Agent")
        let (data, response) = try await Self.apiSession.data(for: request)
        guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let container = json["MediaContainer"] as? [String: Any],
              let metadata = (container["Metadata"] as? [[String: Any]])?.first,
              let media = (metadata["Media"] as? [[String: Any]])?.first,
              let part = (media["Part"] as? [[String: Any]])?.first,
              let partKey = part["key"] as? String,
              let resolved = URL(string: partKey, relativeTo: base)?.absoluteURL else {
            throw IPTVError.invalidAddress
        }
        var streamParts = URLComponents(url: resolved, resolvingAgainstBaseURL: false) ?? URLComponents()
        var streamQuery = streamParts.queryItems ?? []
        if !streamQuery.contains(where: { $0.name == "X-Plex-Token" }) {
            streamQuery.append(URLQueryItem(name: "X-Plex-Token", value: token))
            streamParts.queryItems = streamQuery
        }
        return streamParts.url ?? resolved
    }

    private static let apiSession: URLSession = {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 10
        cfg.timeoutIntervalForResource = 25
        return URLSession(configuration: cfg)
    }()

    private static func fetchJSON(_ url: URL, credential: SourceCredential) async throws -> [String: Any] {
        var request = URLRequest(url: url)
        request.timeoutInterval = 10
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue(credential.password.trimmingCharacters(in: .whitespacesAndNewlines), forHTTPHeaderField: "X-Plex-Token")
        request.setValue(SourceCredential.resolvedUserAgent(credential.playbackUserAgent), forHTTPHeaderField: "User-Agent")
        let (data, response) = try await Self.apiSession.data(for: request)
        guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw IPTVError.core("invalidPlaylist")
        }
        return json
    }

    private static func endpoint(_ base: URL, path: String, query: [URLQueryItem]) -> URL {
        var parts = URLComponents(url: base, resolvingAgainstBaseURL: false) ?? URLComponents()
        let root = parts.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let suffix = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        parts.path = "/" + [root, suffix].filter { !$0.isEmpty }.joined(separator: "/")
        parts.queryItems = query.isEmpty ? nil : query
        parts.fragment = nil
        return parts.url ?? base
    }
}

enum BoxCastLive {
    private struct Broadcast: Decodable {
        let id: String
        let isPrivate: Bool?
        let isTicketed: Bool?
        let name: String?
        let description: String?
        let startsAt: String?
        let stopsAt: String?

        var isPublic: Bool { isPrivate != true && isTicketed != true }
    }

    struct ScheduledEvent: Sendable {
        let id: Int64
        let title: String
        let description: String
        let start: Int64
        let stop: Int64
    }

    private struct View: Decodable {
        let status: String
        let playlist: String?
    }

    private static let origin = URL(string: "https://api.boxcast.com")!

    private static var endpoint: URL {
        #if DEBUG && targetEnvironment(simulator)
        if let fixture = ProcessInfo.processInfo.environment["TVL_BOXCAST_TEST_ORIGIN"],
           let url = URL(string: fixture), url.scheme == "http", url.host() == "127.0.0.1",
           url.user() == nil, url.password() == nil, url.query() == nil, url.fragment() == nil {
            return url
        }
        #endif
        return origin
    }

    static func lineup(_ credential: SourceCredential) async throws -> SourceDownload {
        let channel = try channelID(credential.address)
        _ = try await broadcasts(channel)
        // A channel can be installed between events. Catalog identity stays stable as broadcasts change.
        let address = origin.appending(path: "channels").appending(path: channel)
        let text = try LiveInputDownload.encode([[
            "name": credential.liveChannelName ?? "BoxCast",
            "tvg-id": channel,
            "url": address.absoluteString
        ]])
        return SourceDownload(text: text, base: nil, etag: nil, modified: nil)
    }

    static func playableURL(_ address: String, credential: SourceCredential) async throws -> URL {
        let channel = try channelID(credential.address)
        guard URL(string: address) == origin.appending(path: "channels").appending(path: channel) else {
            throw IPTVError.core("boxCastChannel")
        }
        for item in try await broadcasts(channel) where item.isPublic {
            guard (try? channelID(item.id)) != nil else { continue }
            let url = endpoint.appending(path: "broadcasts").appending(path: item.id).appending(path: "view")
                .appending(queryItems: [URLQueryItem(name: "channel_id", value: channel)])
            let view: View = try await get(url)
            guard view.status == "live", let playlist = view.playlist, let stream = URL(string: playlist),
                  stream.host() != nil, stream.user() == nil, stream.password() == nil else { continue }
            if stream.scheme == "https" { return stream }
            #if DEBUG && targetEnvironment(simulator)
            if stream.scheme == "http", endpoint.scheme == "http", stream.host() == endpoint.host(),
               stream.port == endpoint.port { return stream }
            #endif
        }
        throw IPTVError.core("boxCastOffAir")
    }

    private actor ScheduleCache {
        private var recent: [String: (expires: ContinuousClock.Instant, events: [ScheduledEvent])] = [:]
        private var pending: [String: Task<[ScheduledEvent], Error>] = [:]

        func events(for channel: String) async throws -> [ScheduledEvent] {
            let now = ContinuousClock.now
            recent = recent.filter { $0.value.expires > now }
            if let cached = recent[channel] { return cached.events }
            if let request = pending[channel] { return try await request.value }
            let request = Task { try await fetchSchedule(channel) }
            pending[channel] = request
            defer { pending[channel] = nil }
            let events = try await request.value
            recent[channel] = (.now + .seconds(60), events)
            return events
        }
    }

    private static let schedules = ScheduleCache()

    static func schedule(_ credential: SourceCredential) async throws -> [ScheduledEvent] {
        try await schedules.events(for: channelID(credential.address))
    }

    private static func fetchSchedule(_ channel: String) async throws -> [ScheduledEvent] {
        async let current = broadcasts(channel)
        async let future = broadcasts(channel, timeframe: "future", sort: "starts_at")
        let items = try await current + future
        let precise = Date.ISO8601FormatStyle(includingFractionalSeconds: true)
        let standard = Date.ISO8601FormatStyle()
        func timestamp(_ value: String?) -> Int64? {
            guard let value, let date = (try? precise.parse(value)) ?? (try? standard.parse(value)) else { return nil }
            return Int64(date.timeIntervalSince1970)
        }
        var seen = Set<String>()
        return items.compactMap { item -> ScheduledEvent? in
            guard item.isPublic, let title = item.name?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !title.isEmpty, let start = timestamp(item.startsAt), let stop = timestamp(item.stopsAt),
                  start < stop, seen.insert(item.id).inserted else { return nil }
            var identity = Hasher()
            identity.combine(channel)
            identity.combine(item.id)
            return ScheduledEvent(id: Int64(identity.finalize()) & Int64.max, title: title,
                                  description: item.description ?? "", start: start, stop: stop)
        }.sorted { ($0.start, $0.id) < ($1.start, $1.id) }
    }

    private static func broadcasts(_ channel: String, timeframe: String = "current",
                                   sort: String = "-starts_at") async throws -> [Broadcast] {
        let url = endpoint.appending(path: "channels").appending(path: channel).appending(path: "broadcasts")
            .appending(queryItems: [
                URLQueryItem(name: "q", value: "timeframe:" + timeframe),
                URLQueryItem(name: "s", value: sort)
            ])
        return try await get(url)
    }

    private static func channelID(_ value: String) throws -> String {
        guard (1...128).contains(value.utf8.count),
              value.utf8.allSatisfy({ (48...57).contains($0) || (65...90).contains($0)
                  || (97...122).contains($0) || $0 == 45 || $0 == 95 }) else {
            throw IPTVError.core("boxCastChannel")
        }
        return value
    }

    private static func get<Value: Decodable>(_ url: URL) async throws -> Value {
        let data: SourceDownload
        do {
            data = try await SourceDownload.fetch(url, restrictedOrigin: true)
        } catch {
            try Task.checkCancellation()
            throw IPTVError.core("boxCastResponse")
        }
        guard let text = data.text else { throw IPTVError.core("boxCastResponse") }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        guard let value = try? decoder.decode(Value.self, from: Data(text.utf8)) else {
            throw IPTVError.core("boxCastResponse")
        }
        return value
    }
}

enum Tvheadend {
    private struct ChannelPage: Decodable {
        struct Entry: Decodable {
            let uuid: String
            let name: String
            let enabled: Bool
        }
        let entries: [Entry]
        let total: Int
    }

    static func lineup(_ credential: SourceCredential) async throws -> SourceDownload {
        let root = try server(credential)
        let endpoint = root.appending(path: "api/channel/grid")
        var channels: [[String: String]] = []
        var seen = Set<String>()
        var start = 0
        while true {
            let pageSize = 250
            let url = endpoint.appending(queryItems: [
                URLQueryItem(name: "start", value: String(start)),
                URLQueryItem(name: "limit", value: String(pageSize)),
                URLQueryItem(name: "sort", value: "number"),
                URLQueryItem(name: "dir", value: "asc")
            ])
            let download = try await fetch(url, credential: credential)
            guard let text = download.text,
                  let page = try? JSONDecoder().decode(ChannelPage.self, from: Data(text.utf8)),
                  (0...10_000).contains(page.total),
                  !page.entries.isEmpty || start >= page.total else {
                throw IPTVError.core("tvheadendResponse")
            }
            try Task.checkCancellation()
            for channel in page.entries where channel.enabled {
                let id = channel.uuid.lowercased()
                let name = channel.name.trimmingCharacters(in: .whitespacesAndNewlines)
                guard validID(id), !name.isEmpty, seen.insert(id).inserted else { continue }
                channels.append(["name": name, "tvg-id": id, "url": stream(root, id).absoluteString])
            }
            start += page.entries.count
            if start >= page.total { break }
        }
        guard !channels.isEmpty else { throw IPTVError.core("tvheadendEmpty") }
        return SourceDownload(text: try LiveInputDownload.encode(channels), base: nil, etag: nil, modified: nil)
    }

    static func playableURL(_ address: String, credential: SourceCredential) async throws -> URL {
        let root = try server(credential)
        guard let saved = URL(string: address), validID(saved.lastPathComponent),
              saved == stream(root, saved.lastPathComponent) else {
            throw IPTVError.core("tvheadendResponse")
        }
        let endpoint = root.appending(path: "playlist/ticket/m3u/channel").appending(path: saved.lastPathComponent)
        let download = try await fetch(endpoint, credential: credential)
        let entries = download.text?.split(whereSeparator: \.isNewline).compactMap { line -> URLComponents? in
            let value = line.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !value.isEmpty, !value.hasPrefix("#"),
                  let url = URL(string: value, relativeTo: download.base ?? endpoint)?.absoluteURL else { return nil }
            return URLComponents(url: url, resolvingAgainstBaseURL: false)
        }
        guard let entries, entries.count == 1, let line = entries.first,
              let tickets = line.queryItems?.filter({ $0.name == "ticket" }),
              tickets.count == 1, let ticket = tickets[0].value, !ticket.isEmpty else {
            throw IPTVError.core("tvheadendResponse")
        }
        let channelNumber = line.path.split(separator: "/").last.map(String.init) ?? ""
        let numericStream = root.appending(path: "stream/channelid").appending(path: channelNumber)
        let stream: URL
        if line.path == saved.path() || line.path == "/stream/channel/" + saved.lastPathComponent {
            stream = saved
        } else if !channelNumber.isEmpty, channelNumber.utf8.allSatisfy({ (48...57).contains($0) }),
                  line.path == numericStream.path() || line.path == "/stream/channelid/" + channelNumber {
            stream = numericStream
        } else {
            throw IPTVError.core("tvheadendResponse")
        }
        // Reverse proxies may change the URL advertised by the tuner. Keep the configured origin.
        let profile = line.queryItems?.first(where: { $0.name == "profile" })
        return stream.appending(queryItems: [tickets[0]] + (profile.map { [$0] } ?? []))
    }

    private static let apiSession: URLSession = {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 10
        cfg.timeoutIntervalForResource = 25
        return URLSession(configuration: cfg)
    }()

    private static func server(_ credential: SourceCredential) throws -> URL {
        guard let base = try? credential.base,
              base.query() == nil, base.fragment() == nil,
              !credential.username.isEmpty, !credential.password.isEmpty else {
            throw IPTVError.core("tvheadendAddress")
        }
        return base
    }

    private static func stream(_ root: URL, _ id: String) -> URL {
        root.appending(path: "stream/channel").appending(path: id)
    }

    private static func validID(_ id: String) -> Bool {
        id.utf8.count == 32 && id.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    private static func fetch(_ url: URL, credential: SourceCredential) async throws -> SourceDownload {
        let login = URLCredential(user: credential.username, password: credential.password, persistence: .none)
        return try await SourceDownload.fetch(url, restrictedOrigin: true, userAgent: credential.playbackUserAgent,
                                              login: login)
    }
}

struct SourceCredential: Codable, Sendable, Equatable {
    private static let defaultAgentStore = OSAllocatedUnfairLock(
        initialState: "MediaPlayer/1.0"
    )

    static var defaultUserAgent: String {
        defaultAgentStore.withLock { $0 }
    }

    static func setDefaultUserAgent(_ raw: String?) {
        guard let clean = sanitizeUserAgent(raw) else { return }
        defaultAgentStore.withLock { $0 = clean }
    }

    static func sanitizeUserAgent(_ raw: String?) -> String? {
        guard let raw else { return nil }
        let clean = String(raw.unicodeScalars.filter { (32...126).contains($0.value) }.prefix(256))
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return clean.isEmpty ? nil : clean
    }

    static func resolvedUserAgent(_ custom: String? = nil) -> String {
        if let custom = sanitizeUserAgent(custom) { return custom }
        if let global = sanitizeUserAgent(UserDefaults.standard.string(forKey: "playbackAgent")) { return global }
        return defaultUserAgent
    }

    let address: String
    let username: String
    let password: String
    var playbackUserAgent: String? = nil
    var guideSubscriptionID: String? = nil
    var liveInput: LiveSourceInput? = nil
    var liveChannelName: String? = nil

    /// Strict HTTP/HTTPS base URL for playlists, EPG, Xtream, tuners, and media server APIs.
    var base: URL {
        get throws {
            guard let raw = URL(string: address.trimmingCharacters(in: .whitespacesAndNewlines)),
                  let url = TVELiveProtocol.validateHTTPURL(raw) else {
                throw IPTVError.invalidAddress
            }
            return url
        }
    }

    /// Live stream URL accepting all supported live protocols (HTTP(S)/UDP/IGMP/RTP/RTSP(S)/RTMP(S)).
    var directStreamURL: URL {
        get throws {
            let normalized = TVELiveProtocol.normalizeLiveURLString(address)
            guard let raw = URL(string: normalized),
                  let url = TVELiveProtocol.validateLiveURL(raw) else {
                throw IPTVError.invalidAddress
            }
            return url
        }
    }

    func xtreamRequest(action: String? = nil) throws -> URL {
        let url = try base
        guard !username.isEmpty, !password.isEmpty,
              var parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              parts.user == nil, parts.password == nil else { throw IPTVError.core("invalidCredentials") }
        let parent = parts.path.hasSuffix("/player_api.php")
            ? String(parts.path.dropLast("/player_api.php".count))
            : parts.path.trimmingCharacters(in: .init(charactersIn: "/"))
        parts.path = "/" + [parent.trimmingCharacters(in: .init(charactersIn: "/")), "player_api.php"]
            .filter { !$0.isEmpty }.joined(separator: "/")
        parts.fragment = nil
        parts.queryItems = [
            URLQueryItem(name: "username", value: username),
            URLQueryItem(name: "password", value: password)
        ] + (action.map { [URLQueryItem(name: "action", value: $0)] } ?? [])
        // A literal plus is data in a credential, and panels often use form decoding.
        parts.percentEncodedQuery = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        guard let request = parts.url else { throw IPTVError.invalidAddress }
        return request
    }

    func streamURL(id: String) throws -> URL {
        let api = try xtreamRequest()
        guard let id = UInt64(id), id > 0,
              var parts = URLComponents(url: api, resolvingAgainstBaseURL: false) else {
            throw IPTVError.core("invalidXtream")
        }
        let segmentCharacters = CharacterSet.alphanumerics.union(.init(charactersIn: "-._~"))
        guard let user = username.addingPercentEncoding(withAllowedCharacters: segmentCharacters),
              let secret = password.addingPercentEncoding(withAllowedCharacters: segmentCharacters),
              ![".", ".."].contains(username), ![".", ".."].contains(password) else {
            throw IPTVError.core("invalidCredentials")
        }
        let parent = parts.percentEncodedPath.dropLast("/player_api.php".count)
        parts.percentEncodedPath = "\(parent)/live/\(user)/\(secret)/\(id).m3u8"
        parts.query = nil
        guard let url = parts.url else { throw IPTVError.invalidAddress }
        return url
    }
}

enum SourceKeychain {
    private static let service = "local.beck.iptvrebuild.sources"

    static func insert(_ credential: SourceCredential) throws -> String {
        let ref = UUID().uuidString
        var values = query(ref)
        values[kSecValueData as String] = try JSONEncoder().encode(credential)
        values[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        guard SecItemAdd(values as CFDictionary, nil) == errSecSuccess else {
            throw IPTVError.core("credentialUnavailable")
        }
        return ref
    }

    // A locked or unavailable Keychain must never be treated as a deleted item.
    static func missing(_ ref: String) throws -> Bool {
        switch SecItemCopyMatching(query(ref) as CFDictionary, nil) {
        case errSecSuccess: return false
        case errSecItemNotFound: return true
        default: throw IPTVError.core("credentialUnavailable")
        }
    }

    static func read(_ ref: String) throws -> SourceCredential {
        var values = query(ref)
        values[kSecReturnData as String] = true
        values[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        guard SecItemCopyMatching(values as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data else { throw IPTVError.core("credentialUnavailable") }
        return try JSONDecoder().decode(SourceCredential.self, from: data)
    }

    static func delete(_ ref: String) {
        SecItemDelete(query(ref) as CFDictionary)
    }

    private static func query(_ ref: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: ref]
    }
}

struct SourceDownload {
    static let ephemeralSession = makeSession()

    private static func makeSession(isolatedLogin: Bool = false) -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.httpCookieStorage = nil
        config.httpShouldSetCookies = false
        config.urlCache = nil
        if isolatedLogin { config.urlCredentialStorage = nil }
        return URLSession(configuration: config)
    }

    let text: String?
    let base: URL?
    let etag: String?
    let modified: String?

    static func fetch(_ url: URL, previous: Subscription? = nil, restrictedOrigin: Bool = false,
                      userAgent: String? = nil, login: URLCredential? = nil) async throws -> Self {
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20)
        request.setValue(SourceCredential.resolvedUserAgent(userAgent), forHTTPHeaderField: "User-Agent")
        if let previous {
            request.setValue(previous.etag, forHTTPHeaderField: "If-None-Match")
            request.setValue(previous.modified, forHTTPHeaderField: "If-Modified-Since")
        }
        let maxBytes: Int64 = 8 * 1024 * 1024
        let delegate = BoundedDownloadDelegate(origin: restrictedOrigin || login != nil ? url : nil,
                                               maxBytes: maxBytes, login: login)
        let session = login == nil ? ephemeralSession : makeSession(isolatedLogin: true)
        defer { if login != nil { session.finishTasksAndInvalidate() } }
        let (file, response): (URL, URLResponse)
        do {
            (file, response) = try await session.download(for: request, delegate: delegate)
        } catch {
            if delegate.exceededLimit { throw IPTVError.core("playlistTooLarge") }
            if login != nil, let error = error as? URLError,
               [.userCancelledAuthentication, .userAuthenticationRequired].contains(error.code) {
                throw IPTVError.core("tvheadendLogin")
            }
            throw error
        }
        defer { try? FileManager.default.removeItem(at: file) }
        guard let http = response as? HTTPURLResponse else { throw IPTVError.importDownload }
        if login != nil, [401, 403].contains(http.statusCode) { throw IPTVError.core("tvheadendLogin") }
        if http.statusCode == 304, previous?.etag != nil || previous?.modified != nil { return Self(text: nil, base: nil, etag: nil, modified: nil) }
        guard (200..<300).contains(http.statusCode) else { throw IPTVError.importDownload }
        let size = try file.resourceValues(forKeys: [.fileSizeKey]).fileSize
        guard let size, size <= Int(maxBytes) else { throw IPTVError.core("playlistTooLarge") }
        let data = try Data(contentsOf: file, options: .mappedIfSafe)
        guard let text = String(data: data, encoding: .utf8) else { throw IPTVError.core("invalidPlaylist") }
        return Self(text: text, base: http.url, etag: http.value(forHTTPHeaderField: "ETag"),
                    modified: http.value(forHTTPHeaderField: "Last-Modified"))
    }
}

final class BoundedDownloadDelegate: NSObject, URLSessionDownloadDelegate, @unchecked Sendable {
    let origin: URL?
    let maxBytes: Int64
    private let login: URLCredential?
    private let lock = NSLock()
    private var _exceeded = false

    var exceededLimit: Bool {
        lock.lock()
        defer { lock.unlock() }
        return _exceeded
    }

    init(origin: URL? = nil, maxBytes: Int64, login: URLCredential? = nil) {
        self.origin = origin
        self.maxBytes = maxBytes
        self.login = login
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping @Sendable (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        let space = challenge.protectionSpace
        guard let login, let origin, let scheme = origin.scheme?.lowercased(),
              [NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest].contains(space.authenticationMethod) else {
            completionHandler(.performDefaultHandling, nil)
            return
        }
        let defaultPort = scheme == "https" ? 443 : 80
        guard !space.isProxy(), space.protocol?.lowercased() == scheme,
              space.host.lowercased() == origin.host()?.lowercased(),
              space.port == (origin.port ?? defaultPort), challenge.previousFailureCount == 0 else {
            completionHandler(.rejectProtectionSpace, nil)
            return
        }
        completionHandler(.useCredential, login)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        guard let origin else {
            completionHandler(request)
            return
        }
        let target = request.url
        guard let target, let scheme = origin.scheme?.lowercased(),
              target.scheme?.lowercased() == scheme, target.host()?.lowercased() == origin.host()?.lowercased() else {
            completionHandler(nil)
            return
        }
        let defaultPort = scheme == "https" ? 443 : 80
        completionHandler((target.port ?? defaultPort) == (origin.port ?? defaultPort) ? request : nil)
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData bytesWritten: Int64,
                    totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64) {
        if totalBytesWritten > maxBytes || (totalBytesExpectedToWrite > 0 && totalBytesExpectedToWrite > maxBytes) {
            lock.lock()
            _exceeded = true
            lock.unlock()
            downloadTask.cancel()
        }
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {}
}

final class OriginRedirects: NSObject, URLSessionTaskDelegate {
    let origin: URL

    init(origin: URL) { self.origin = origin }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        let target = request.url
        guard let target, let scheme = origin.scheme?.lowercased(),
              target.scheme?.lowercased() == scheme, target.host()?.lowercased() == origin.host()?.lowercased() else {
            completionHandler(nil)
            return
        }
        let defaultPort = scheme == "https" ? 443 : 80
        completionHandler((target.port ?? defaultPort) == (origin.port ?? defaultPort) ? request : nil)
    }
}

struct GuideLinks: Decodable {
    let slot: Int
    let addresses: [String]

    // Only opaque Keychain references survive outside secure storage.
    private static func key(_ slot: Int) -> String { "guideCandidates.\(slot)" }

    static func hasSnapshot(slot: Int) -> Bool {
        guard let refs = UserDefaults.standard.stringArray(forKey: key(slot)) else { return false }
        return addresses(slot: slot).count == refs.count
    }

    static func clear(slot: Int) {
        let defaults = UserDefaults.standard
        let key = key(slot)
        let refs = defaults.stringArray(forKey: key) ?? []
        defaults.removeObject(forKey: key)
        for ref in refs { SourceKeychain.delete(ref) }
    }

    @discardableResult
    func replace() throws -> Bool {
        let defaults = UserDefaults.standard
        let key = Self.key(slot)
        if let previous = defaults.stringArray(forKey: key),
           previous.count == addresses.count, Self.addresses(slot: slot).map(\.absoluteString) == addresses {
            return false
        }
        Self.clear(slot: slot)
        var refs: [String] = []
        do {
            for address in addresses {
                refs.append(try SourceKeychain.insert(SourceCredential(address: address, username: "", password: "")))
            }
            defaults.set(refs, forKey: key)
            return true
        } catch {
            for ref in refs { SourceKeychain.delete(ref) }
            throw error
        }
    }

    static func addresses(slot: Int) -> [URL] {
        let refs = UserDefaults.standard.stringArray(forKey: key(slot)) ?? []
        return refs.compactMap { try? SourceKeychain.read($0).base }
    }
}

extension SourceCredential {
    func xtreamGuide() throws -> URL {
        guard var parts = URLComponents(url: try xtreamRequest(), resolvingAgainstBaseURL: false) else {
            throw IPTVError.invalidAddress
        }
        parts.percentEncodedPath = String(parts.percentEncodedPath.dropLast("player_api.php".count)) + "xmltv.php"
        guard let url = parts.url else { throw IPTVError.invalidAddress }
        return url
    }
}

struct GuideCandidate: Identifiable {
    let id: String
    let source: String
    let namespace: String
    let url: URL
    let subscriptionID: String?
}
