// Run only in the isolated simulator app produced with --recovery.
#if targetEnvironment(simulator)
import Security
@main
struct RecoveryProbe: App {
    @State private var message = "Testing recovery"
    var body: some Scene {
        WindowGroup {
            Text(verbatim: message).task {
                do { message = try await verify() }
                catch { message = "FAIL \(error)" }
                try? message.write(to: URL.cachesDirectory.appending(path: "r1.txt"), atomically: true, encoding: .utf8)
            }
        }
    }

    @MainActor private func verify() async throws -> String {
        guard Bundle.main.bundleIdentifier == "local.beck.recoveryr1" else { throw IPTVError.core("wrongBundle") }
        let root = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        let service = "recovery." + UUID().uuidString
        let credential = try SourceKeychain.insert(SourceCredential(address: "https://fixture.invalid", username: "", password: ""))
        defer { SourceKeychain.delete(credential) }
        let path = root.appending(path: "original").path
        let core = try CoreBridge(path: path)
        let device = DeviceRecovery(path: path, service: service)
        let playlist = "#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",A\nhttps://example.invalid/a\n"
        let source: [String: Any] = ["slot": 1, "kind": "m3u", "credential_ref": credential,
            "name": "Test", "namespace": "test", "expected_revision": 0, "checked_at": 10, "body": playlist]
        let snapshot = try core.call(["kind": "commitSource", "update": source])
        guard let channel = snapshot.channels?.first else { throw IPTVError.core("noChannel") }
        _ = try core.call(["kind": "favorite", "id": channel.id, "enabled": true])
        let export: [String: Any] = ["kind": "createBackup", "created": 1, "compact": true]
        guard let legacy = try core.call(export).backup_document else { throw IPTVError.core("legacy") }
        for i in 1...3 {
            let rows: [[String: Any]] = (1...800).map { n in
                ["field": "channelId", "equals": UUID().uuidString,
                 "target": ["key": "x\(n)", "name": UUID().uuidString, "group": "Test"]]
            }
            let doc: [String: Any] = ["version": 1, "id": "test\(i)", "name": "Pack", "rules": rows]
            let text = String(decoding: try JSONSerialization.data(withJSONObject: doc), as: UTF8.self)
            let preview = try core.call(["kind": "previewRules", "text": text])
            guard let token = preview.preview?.token else { throw IPTVError.core("preview") }
            _ = try core.call(["kind": "installRules", "token": token])
        }
        guard let document = try core.call(export).backup_document, document.utf8.count > 262144,
              !document.contains(credential) else { throw IPTVError.core("export") }
        device.save(.catalog) {}
        // A failed checkpoint must preserve both the previous generation and its credential.
        DeviceRecovery(path: root.appending(path: "absent").path, service: service)
            .save(.catalog, retiring: [credential]) {}
        let restored = root.appending(path: "restored").path
        try DeviceRecovery(path: restored, service: service).prepare()
        let reopened = try CoreBridge(path: restored)
        guard try reopened.call(export).backup_document == document,
              try reopened.call(["kind": "subscription", "slot": 1]).subscription?.credential_ref == credential,
              try reopened.call(["kind": "snapshot"]).channels?.isEmpty == true else { throw IPTVError.core("relink") }
        var refresh = source
        refresh["expected_revision"] = 1
        let result = try reopened.call(["kind": "commitSource", "update": refresh])
        guard result.personal?.favorites == [channel.id] else { throw IPTVError.core("favorite") }
        _ = try reopened.call(["kind": "createGroup", "name": "Second"])
        DeviceRecovery(path: restored, service: service).save(.catalog) {}
        SourceKeychain.delete(credential)
        let missing = root.appending(path: "missing").path
        try DeviceRecovery(path: missing, service: service).prepare()
        let pending = try CoreBridge(path: missing)
        let after = try pending.call(["kind": "snapshot"])
        guard after.sources?.first?.needsCredentials == true, after.personal?.groups.first?.name == "Second"
        else { throw IPTVError.core("pending") }
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service, kSecAttrAccount as String: "catalog"]
        guard SecItemUpdate(query as CFDictionary, [kSecValueData as String: Data("broken".utf8)] as CFDictionary)
                == errSecSuccess else { throw IPTVError.core("corruptFixture") }
        let broken = root.appending(path: "broken").path
        var rejected = false
        do { try DeviceRecovery(path: broken, service: service).prepare() } catch { rejected = true }
        guard rejected, !FileManager.default.fileExists(atPath: broken) else { throw IPTVError.core("overwrite") }

        // Run in a fresh simulator container. Exercise actual startup and mutation dispatch.
        UserDefaults.standard.set(legacy, forKey: "tvosConfigMirror")
        let model = LibraryModel()
        await model.waitForStartup()
        guard model.sources.first?.needsCredentials == true,
              try model.request(export).backup_document == legacy else { throw IPTVError.core("startup") }
        _ = try model.request(["kind": "createGroup", "name": "Persist"])
        let repeatPath = root.appending(path: "repeat").path
        try DeviceRecovery(path: repeatPath).prepare()
        let again = try CoreBridge(path: repeatPath)
        guard try again.call(["kind": "snapshot"]).personal?.groups.first?.name == "Persist",
              UserDefaults.standard.string(forKey: "tvosConfigMirror") == nil else { throw IPTVError.core("dispatch") }
        return "PASS \(document.utf8.count) bytes, private credential, empty cache, favorite, second generation, missing key, failed save, corrupt manifest, startup, mutation"
    }
}
#endif
