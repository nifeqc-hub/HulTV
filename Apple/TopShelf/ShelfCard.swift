import Foundation

struct ShelfCard: Codable, Equatable, Sendable {
    let key: UUID
    let title: String
    let poster: UUID
    var frame: UUID?
    var verifiedNonAdult: Bool? = nil

    func promoted(in previous: [Self]) -> [Self] {
        [self] + previous.filter { $0.key != key }.prefix(7)
    }

    static var folder: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: "group.local.beck.iptvrebuild")?
            .appending(path: "Library/Caches/Recent", directoryHint: .isDirectory)
    }

    static func read(at folder: URL) -> [Self] {
        let url = folder.appending(path: "cards.json")
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= 32768,
              let data = try? Data(contentsOf: url), data.count == size,
              let cards = try? JSONDecoder().decode([Self].self, from: data),
              cards.count <= 8, Set(cards.map(\.key)).count == cards.count,
              cards.allSatisfy({ !$0.title.isEmpty && $0.title.count <= 100 })
        else { return [] }
        return cards
    }

    func image(in folder: URL) -> URL? {
        for id in [frame, poster].compactMap({ $0 }) {
            let url = folder.appending(path: id.uuidString + ".jpg")
            if FileManager.default.fileExists(atPath: url.path) { return url }
        }
        return nil
    }

    var action: URL { URL(string: "iptv-rebuild://channel/" + key.uuidString)! }

    static func key(for url: URL) -> UUID? {
        guard let key = UUID(uuidString: url.lastPathComponent),
              url.absoluteString == "iptv-rebuild://channel/" + key.uuidString else { return nil }
        return key
    }
}
