import UIKit
import TVServices
import CoreImage
import TVEngineKit

// The extension only receives random identifiers. Channel IDs stay in the app.
@MainActor
final class RecentShelf {
    private struct History: Codable {
        let cards: [ShelfCard]
        let ids: [String: String]
    }

    private let storage = "recentShelfHistory"
    private var ids: [String: String]
    private var cards: [ShelfCard]
    private let folder: URL?
    private let enabled: Bool
    private let writer = ShelfWriter()
    private var publication: Task<Void, Never>?

    nonisolated init() {
        #if SPEECH_PAUSE_QA
        if SemanticPlaybackQA.active {
            folder = nil
            enabled = false
            cards = []
            ids = [:]
            return
        }
        #endif
        #if DEBUG && targetEnvironment(simulator)
        if ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] != nil {
            folder = nil
            enabled = false
            cards = []
            ids = [:]
            return
        }
        #endif
        folder = ShelfCard.folder
        enabled = true
        let defaults = UserDefaults.standard
        if let data = defaults.data(forKey: storage), let history = try? JSONDecoder().decode(History.self, from: data) {
            cards = history.cards
            ids = history.ids
        } else {
            cards = folder.map(ShelfCard.read) ?? []
            ids = defaults.dictionary(forKey: "recentChannelKeys") as? [String: String] ?? [:]
        }
    }

    func channel(for url: URL) -> String? {
        guard let key = ShelfCard.key(for: url), cards.contains(where: { $0.key == key && $0.verifiedNonAdult == true }) else { return nil }
        return ids[key.uuidString]
    }

    func screenshot(for channelIDs: [String]) -> URL? {
        guard let folder else { return nil }
        let wanted = Set(channelIDs)
        for card in cards {
            guard card.verifiedNonAdult == true, let frame = card.frame,
                  let id = ids[card.key.uuidString],
                  wanted.contains(id) else { continue }
            let url = folder.appending(path: frame.uuidString + ".jpg")
            if FileManager.default.fileExists(atPath: url.path) { return url }
        }
        return nil
    }

    func reconcile(_ channelForID: (String) -> Channel?) {
        guard enabled else { return }
        let valid = cards.compactMap { card -> ShelfCard? in
            guard let id = ids[card.key.uuidString] else { return nil }
            var verified = card
            guard let channel = channelForID(id) else {
                verified.verifiedNonAdult = false
                return verified
            }
            guard channel.adult == false else { return nil }
            let title = String(channel.displayName.prefix(100))
            if !title.isEmpty, title != card.title {
                verified = ShelfCard(key: card.key, title: title, poster: UUID(), frame: card.frame)
            }
            verified.verifiedNonAdult = true
            return verified
        }
        if valid != cards {
            cards = valid
            persist()
            publish()
        } else if publication == nil {
            persist()
            if let folder, ShelfCard.read(at: folder) != cards
                || cards.contains(where: { $0.verifiedNonAdult == true && $0.image(in: folder) == nil }) {
                publish()
            }
        }
    }

    func record(_ channel: Channel) -> Bool {
        guard enabled, channel.adult == false else { return false }
        let title = String(channel.displayName.prefix(100))
        guard !title.isEmpty else { return false }
        let old = cards.first { ids[$0.key.uuidString] == channel.id }
        let key = old?.key ?? UUID()
        ids[key.uuidString] = channel.id
        let recent = ShelfCard(key: key, title: title,
                               poster: old.flatMap { $0.title == title ? $0.poster : nil } ?? UUID(),
                               frame: old?.frame, verifiedNonAdult: true)
        let updated = recent.promoted(in: cards)
        if updated != cards {
            cards = updated
            persist()
            publish()
        }
        return folder != nil
    }

    func updateScreenshot(_ picture: CIImage, for channel: Channel) async -> Bool {
        guard channel.adult == false, let folder,
              let key = cards.first(where: { $0.verifiedNonAdult == true && ids[$0.key.uuidString] == channel.id })?.key
        else { return false }
        let previous = publication
        let capture = Task { [weak self, writer] in
            await previous?.value
            let frame = UUID()
            guard let self, cards.contains(where: { $0.key == key && $0.verifiedNonAdult == true }),
                  await writer.writeScreenshot(picture, frame: frame, folder: folder),
                  let index = cards.firstIndex(where: { $0.key == key && $0.verifiedNonAdult == true })
            else { return false }
            cards[index].frame = frame
            persist()
            await publishSnapshot(in: folder)
            return true
        }
        publication = Task { _ = await capture.value }
        return await capture.value
    }

    private func persist() {
        let keys = Set(cards.map { $0.key.uuidString })
        ids = ids.filter { keys.contains($0.key) }
        if let data = try? JSONEncoder().encode(History(cards: cards, ids: ids)) {
            UserDefaults.standard.set(data, forKey: storage)
        }
    }

    private func publish() {
        guard let folder else {
            TVEFlightRecorder.shared.record("SHELF", "publish=skipped groupAvailable=false")
            return
        }
        let previous = publication
        publication = Task { [weak self] in
            await previous?.value
            await self?.publishSnapshot(in: folder)
        }
    }

    private func publishSnapshot(in folder: URL) async {
        let snapshot = cards
        let saved = await writer.write(snapshot, folder: folder)
        TVEFlightRecorder.shared.record("SHELF", "publish=\(saved) cards=\(snapshot.count)")
        if saved { TVTopShelfContentProvider.topShelfContentDidChange() }
    }
}

private actor ShelfWriter {
    private lazy var context = CIContext(options: [.cacheIntermediates: false])

    func writeScreenshot(_ picture: CIImage, frame: UUID, folder: URL) -> Bool {
        guard let data = PlaybackArtwork.jpeg(picture, context: context, maxWidth: 640, byteLimit: 110 * 1024)
        else { return false }
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: folder.appending(path: frame.uuidString + ".jpg"), options: .atomic)
            return true
        } catch { return false }
    }

    func write(_ cards: [ShelfCard], folder: URL) -> Bool {
        let files = FileManager.default
        do {
            try files.createDirectory(at: folder, withIntermediateDirectories: true)
            let size = CGSize(width: 640, height: 360)
            for card in cards {
                let poster = folder.appending(path: card.poster.uuidString + ".jpg")
                if files.fileExists(atPath: poster.path) { continue }
                let format = UIGraphicsImageRendererFormat()
                format.scale = 1
                format.opaque = true
                let data = UIGraphicsImageRenderer(size: size, format: format).jpegData(withCompressionQuality: 0.85) { ctx in
                    UIColor(red: 0.07, green: 0.14, blue: 0.21, alpha: 1).setFill()
                    ctx.fill(CGRect(origin: .zero, size: size))
                    let style = NSMutableParagraphStyle()
                    style.lineBreakMode = .byTruncatingTail
                    card.title.draw(in: CGRect(x: 38, y: 248, width: 564, height: 68),
                                    withAttributes: [.font: UIFont.systemFont(ofSize: 44, weight: .semibold),
                                                     .foregroundColor: UIColor.white, .paragraphStyle: style])
                }
                try data.write(to: poster, options: .atomic)
            }
            let data = try JSONEncoder().encode(cards)
            guard data.count <= 32768 else { return false }
            try data.write(to: folder.appending(path: "cards.json"), options: .atomic)
            let keep = Set(cards.flatMap { [$0.poster, $0.frame].compactMap { $0?.uuidString } })
            for url in try files.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)
                where url.pathExtension == "jpg" && !keep.contains(url.deletingPathExtension().lastPathComponent) {
                try? files.removeItem(at: url)
            }
            return true
        } catch { return false }
    }
}
