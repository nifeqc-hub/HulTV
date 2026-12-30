import Foundation

// Only this pinned catalog can supply model files to the native translator.
enum TranslationModelPacks {
    struct File: Decodable {
        let name: String
        let size: Int
        let sha256: String
    }

    struct Pack: Decodable {
        let repo: String
        let revision: String
        let files: [File]
        var size: Int { files.reduce(0) { $0 + $1.size } }
    }

    static let opusStarter = ["ja_en", "en_zh"]
    static let m2m = "m2m100"
    private static let catalog: [String: Pack] = {
        guard let url = Bundle.main.url(forResource: "TranslationModels", withExtension: "json"),
              let data = try? Data(contentsOf: url),
              let packs = try? JSONDecoder().decode([String: Pack].self, from: data) else { return [:] }
        return packs
    }()

    private final class Downloads: @unchecked Sendable {
        let lock = NSLock()
        private var pending: Set<String> = []
        private var invalidated: Set<String> = []
        func invalidate(_ key: String) { if pending.contains(key) { invalidated.insert(key) } }
        func canPublish(_ key: String) -> Bool { !invalidated.contains(key) }
        func begin(_ key: String) -> Bool { lock.withLock { pending.insert(key).inserted } }
        func end(_ key: String) {
            lock.withLock {
                pending.remove(key)
                invalidated.remove(key)
            }
        }
    }
    private static let downloads = Downloads()

    final class DownloadOwner: @unchecked Sendable {
        private let lock = NSLock()
        private var tasks: [String: Task<Void, Never>] = [:]
        private var retired = false
        var isRetired: Bool { lock.withLock { retired } }

        func start(_ key: String, operation: @escaping @Sendable () async -> Void) {
            lock.withLock {
                guard !retired, tasks[key] == nil else { return }
                tasks[key] = Task.detached(priority: .utility) { [weak self] in
                    if !Task.isCancelled { await operation() }
                    self?.finished(key)
                }
            }
        }

        private func finished(_ key: String) {
            lock.withLock { tasks[key] = nil }
        }

        func retire() {
            lock.withLock {
                retired = true
                tasks.values.forEach { $0.cancel() }
                tasks.removeAll()
            }
        }
    }

    static let root = URL.cachesDirectory.appending(path: "translation-model-packs", directoryHint: .isDirectory)
    static func contains(_ key: String) -> Bool { catalog[key] != nil }
    static func directory(_ key: String) -> URL { root.appending(path: key, directoryHint: .isDirectory) }
    static func ready(_ key: String) -> Bool {
        guard let pack = catalog[key] else { return false }
        let folder = directory(key)
        return pack.files.allSatisfy {
            (try? folder.appending(path: $0.name).resourceValues(forKeys: [.fileSizeKey]).fileSize) == $0.size
        }
    }

    static func remove(_ keys: [String]) throws {
        try downloads.lock.withLock {
            let fm = FileManager.default
            for key in keys {
                downloads.invalidate(key)
                let folder = directory(key)
                if fm.fileExists(atPath: folder.path) { try fm.removeItem(at: folder) }
            }
        }
    }

    static var opusKeys: [String] { catalog.keys.filter { $0 != m2m } }

    static func install(_ keys: [String], progress: @escaping @Sendable (Int) -> Void) async throws {
        let missing = keys.filter { !ready($0) }
        let total = missing.reduce(0) { $0 + (catalog[$1]?.size ?? 0) }
        var done = 0
        for key in missing {
            guard let pack = catalog[key] else { throw URLError(.unsupportedURL) }
            while !downloads.begin(key) { try await Task.sleep(for: .milliseconds(100)) }
            defer { downloads.end(key) }
            let prior = done
            try await installPack(key, pack) { percent in
                progress(min(99, (prior * 100 + pack.size * percent) / total))
            }
            done += pack.size
        }
        try Task.checkCancellation()
        guard keys.allSatisfy(ready) else { throw CocoaError(.fileReadNoSuchFile) }
        progress(100)
    }

    static func prepare(_ keys: [String], owner: DownloadOwner) -> Bool {
        let missing = keys.filter { !ready($0) }
        for key in missing {
            guard let pack = catalog[key] else { continue }
            owner.start(key) {
                guard downloads.begin(key) else { return }
                defer { downloads.end(key) }
                try? await installPack(key, pack, progress: { _ in })
            }
        }
        return missing.isEmpty
    }

    private static func installPack(_ key: String, _ pack: Pack, progress: @escaping @Sendable (Int) -> Void) async throws {
        try Task.checkCancellation()
        guard !ready(key) else { return }
        let fm = FileManager.default
        let staging = root.appending(path: ".\(key)-\(UUID().uuidString)", directoryHint: .isDirectory)
        try fm.createDirectory(at: staging, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: staging) }
        var done = 0
        for file in pack.files {
            let path = "https://huggingface.co/\(pack.repo)/resolve/\(pack.revision)/\(file.name)"
            guard let url = URL(string: path) else { throw URLError(.badURL) }
            let prior = done
            let verified = try await OfflineTranslator.downloadVerifiedFile(
                from: url, size: file.size, sha256: file.sha256
            ) { percent in
                progress(min(99, (prior * 100 + file.size * percent) / pack.size))
            }
            defer { try? fm.removeItem(at: verified) }
            try fm.moveItem(at: verified, to: staging.appending(path: file.name))
            done += file.size
        }
        try Task.checkCancellation()
        try downloads.lock.withLock {
            guard downloads.canPublish(key) else { throw CancellationError() }
            let destination = directory(key)
            if fm.fileExists(atPath: destination.path) { try fm.removeItem(at: destination) }
            try fm.moveItem(at: staging, to: destination)
        }
    }
}
