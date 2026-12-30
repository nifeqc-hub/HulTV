import Foundation

// Dedicated semantic boundary models currently require ONNX Runtime
// (SaT 1L / LiveKit Turn Detector), which is available on Android TV.
// tvOS uses the built-in Phase 1 rule + dynamic time-budget engine until
// a native Core ML dedicated boundary model is packaged.
struct SemanticModelPack: Hashable, Identifiable, Sendable {
    static let allCases: [SemanticModelPack] = []

    let rawValue: String
    var id: String { rawValue }
    var displayName: String { "" }
    var minRamGB: Int { 4 }
    var installed: Bool { false }
}

enum SemanticModelStore {
    private static let selectedKey = "speech.semantic.pack"

    static var selected: SemanticModelPack? {
        get { nil }
        set {
            if newValue == nil {
                UserDefaults.standard.removeObject(forKey: selectedKey)
            }
        }
    }

    static func removeAll(except keep: SemanticModelPack? = nil) {
        let dir = URL.cachesDirectory.appendingPathComponent("semantic-models", isDirectory: true)
        try? FileManager.default.removeItem(at: dir)
        selected = nil
    }

    static func install(_ pack: SemanticModelPack, progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        progress(100)
    }
}

final class SemanticBoundaryClassifier: @unchecked Sendable {
    init?() { nil }
    func classify(previous: String?, current: String) -> String? { nil }
    func retire() {}
}
