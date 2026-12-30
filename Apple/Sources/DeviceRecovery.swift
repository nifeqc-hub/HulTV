import CryptoKit
import Foundation
import Security
import os

// Only opaque references and configuration belong in the device checkpoint.
// The public, portable backup remains a separate credential-free format.
final class DeviceRecovery: Sendable {
    enum Domain: String, Sendable { case catalog, guide }
    private static let writer = DispatchQueue(label: "iptv.device.configuration", qos: .utility)
    private let queued = OSAllocatedUnfairLock(initialState: Set<Domain>())
    private static let legacyKey = "tvosConfigMirror"
    private let path: String
    private let service: String
    private static let failure = IPTVError.core("recoveryUnavailable")

    init(path: String, service: String = "local.beck.iptvrebuild.recovery.v1") {
        self.path = path
        self.service = service
    }

    private func file(_ domain: Domain) -> String {
        domain == .catalog ? path : path + ".guide.sqlite"
    }

    private struct Manifest: Codable {
        let generation: UUID
        let count: Int
        let digest: Data
        func key(_ index: Int) -> String { "\(generation.uuidString).\(index)" }
    }

    private func query(_ key: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
         kSecAttrAccount as String: key]
    }

    private func get(_ key: String) throws -> Data? {
        var request = query(key)
        request[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data else { throw Self.failure }
        return data
    }

    private func put(_ key: String, _ data: Data, replacing: Bool = false) throws {
        var request = query(key)
        let status: OSStatus
        if replacing {
            status = SecItemUpdate(request as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        } else {
            request[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            request[kSecValueData as String] = data
            status = SecItemAdd(request as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw Self.failure }
    }

    private func manifest(_ domain: Domain) throws -> Manifest? {
        guard let data = try get(domain.rawValue) else { return nil }
        let value = try JSONDecoder().decode(Manifest.self, from: data)
        guard value.count > 0, value.digest.count == SHA256.byteCount else { throw Self.failure }
        return value
    }

    private func load(_ value: Manifest) throws -> Data {
        var compressed = Data()
        for i in 0..<value.count {
            guard let part = try get(value.key(i)) else { throw Self.failure }
            compressed.append(part)
        }
        guard SHA256.hash(data: compressed).elementsEqual(value.digest) else { throw Self.failure }
        return compressed
    }

    private func discard(_ value: Manifest, count: Int) {
        for i in 0..<count { SecItemDelete(query(value.key(i)) as CFDictionary) }
    }

    // Publish one small pointer only after all chunks have been read back and verified.
    private func store(_ document: Data, in domain: Domain) throws {
        let old = try manifest(domain)
        let bytes = try (document as NSData).compressed(using: .zlib) as Data
        let digest = Data(SHA256.hash(data: bytes))
        if let old, old.digest == digest, (try? load(old)) != nil { return }
        let size = 32 * 1024
        let next = Manifest(generation: UUID(), count: (bytes.count + size - 1) / size, digest: digest)
        var written = 0
        do {
            for i in 0..<next.count {
                try put(next.key(i), bytes.subdata(in: (i * size)..<min((i + 1) * size, bytes.count)))
                written += 1
            }
            _ = try load(next)
            try put(domain.rawValue, JSONEncoder().encode(next), replacing: old != nil)
        } catch {
            discard(next, count: written)
            throw error
        }
        if let old { discard(old, count: old.count) }
    }

    // Run before iptv_open. A failed restore must leave the destination absent for retry.
    func prepare() throws {
        try Self.writer.sync {
            let files = FileManager.default
            for domain in [Domain.catalog, .guide] {
                let destination = file(domain)
                guard !files.fileExists(atPath: destination) else { continue }
                let document: String
                let legacy: Bool
                if let current = try manifest(domain) {
                    let bytes = try (load(current) as NSData).decompressed(using: .zlib)
                    guard let text = String(data: bytes as Data, encoding: .utf8) else { throw Self.failure }
                    document = text
                    legacy = false
                } else if domain == .catalog, let text = UserDefaults.standard.string(forKey: Self.legacyKey) {
                    document = text
                    legacy = true
                } else { continue }
                let temp = URL(fileURLWithPath: destination).deletingLastPathComponent()
                    .appending(path: UUID().uuidString, directoryHint: .isDirectory)
                try files.createDirectory(at: temp, withIntermediateDirectories: false)
                defer { try? files.removeItem(at: temp) }
                let staged = temp.appending(path: "restored.sqlite")
                guard iptv_device_restore(staged.path, domain == .guide, document, legacy, { ref in
                    guard let ref, let missing = try? SourceKeychain.missing(String(cString: ref)) else { return -1 }
                    return missing ? 0 : 1
                }) else { throw Self.failure }
                // A purged main file can leave obsolete SQLite sidecars behind.
                for suffix in ["-wal", "-shm", "-journal"] where files.fileExists(atPath: destination + suffix) {
                    try files.removeItem(atPath: destination + suffix)
                }
                try files.moveItem(atPath: staged.path, toPath: destination)
            }
        }
    }

    func save(_ domain: Domain, retiring: Set<String> = [], failed: @escaping @MainActor @Sendable () -> Void) {
        // A queued read will observe all changes committed before it starts.
        // A change during the read must schedule a follow-up. Never skip retirement.
        if retiring.isEmpty && !queued.withLock({ $0.insert(domain).inserted }) { return }
        Self.writer.async {
            if retiring.isEmpty { _ = self.queued.withLock { $0.remove(domain) } }
            do {
                guard let value = iptv_device_config(self.file(domain), domain == .guide) else { throw Self.failure }
                defer { iptv_free_reply(value) }
                try self.store(Data(bytes: value, count: strlen(value)), in: domain)
                if domain == .catalog { UserDefaults.standard.removeObject(forKey: Self.legacyKey) }
                for ref in retiring { SourceKeychain.delete(ref) }
            } catch {
                Task { @MainActor in failed() }
            }
        }
    }

    func hasGuide() -> Bool { FileManager.default.fileExists(atPath: file(.guide)) }
}
