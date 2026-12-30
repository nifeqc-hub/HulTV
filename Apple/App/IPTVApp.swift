import SwiftUI

#if SPEECH_PAUSE_QA
enum SemanticPlaybackQA {
    private static let environment = ProcessInfo.processInfo.environment
    static let source = environment["IPTV_SEMANTIC_LANGUAGE"] ?? ""
    static let target = source == "zh-Hans" ? "en" : "zh-Hans"
    static let baseline = environment["IPTV_SEMANTIC_BASELINE"] == "1"
    static let asrComparison = ProcessInfo.processInfo.arguments.contains("--verify-nano-captions")
    static var useNano: Bool { active && asrComparison && !baseline }
    static let playlist: String? = {
        guard ProcessInfo.processInfo.arguments.contains("--verify-semantic-boundaries"),
              ["zh-Hans", "ja", "en", "es"].contains(source),
              let address = environment["IPTV_SEMANTIC_FIXTURE"],
              let url = URL(string: address), url.scheme == "http", url.host != nil,
              !address.contains(where: \.isNewline) else { return nil }
        return "#EXTM3U\n#EXTINF:-1 tvg-id=\"qa.semantic.\(source)\",Semantic Fixture\n\(address)\n"
    }()
    static var active: Bool { playlist != nil }
}
#endif

// Scene connection precedes SwiftUI's URL delivery on a cold start.
@MainActor
final class LaunchContext: NSObject, UIApplicationDelegate {
    private(set) var external = false

    func application(_ application: UIApplication, configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        external = !options.urlContexts.isEmpty
        return UISceneConfiguration(name: nil, sessionRole: session.role)
    }
}

@main
struct IPTVApp: App {
    @UIApplicationDelegateAdaptor(LaunchContext.self) private var launch
    @AppStorage("appearanceMode") private var appearanceMode = "dark"
    @State private var model = LibraryModel()

    private var preferredScheme: ColorScheme? {
        switch appearanceMode {
        case "light": return .light
        case "system": return nil
        default: return .dark
        }
    }

    var body: some Scene {
        WindowGroup {
            content
                .preferredColorScheme(preferredScheme)
                .task { CoreMlAsrModelStore.warmupSelectedIfInstalled() }
        }
    }

    @ViewBuilder
    private var content: some View {
        #if SPEECH_PAUSE_QA
        if ProcessInfo.processInfo.arguments.contains("--verify-speech-pauses") {
            Color.black.ignoresSafeArea().task { await SpeechPauseVerification.run() }
        } else {
            LiveView(model: model, launch: launch)
        }
        #else
        LiveView(model: model, launch: launch)
        #endif
    }
}

private final class InterfaceLanguageBundleCache: @unchecked Sendable {
    private let lock = NSLock()
    private var storage: [String: Bundle] = [:]

    func bundle(for language: InterfaceLanguage) -> Bundle {
        guard language != .system else { return .main }
        let key = language.rawValue
        lock.lock()
        if let cached = storage[key] {
            lock.unlock()
            return cached
        }
        lock.unlock()
        let resolved = Bundle.main.url(forResource: key, withExtension: "lproj")
            .flatMap(Bundle.init(url:)) ?? .main
        lock.lock()
        storage[key] = resolved
        lock.unlock()
        return resolved
    }
}

// SwiftUI reads the environment. Foundation and UIKit need the matching
// resource bundle when composing strings outside the view hierarchy.
enum InterfaceLanguage: String, CaseIterable {
    case system, simplified = "zh-Hans", traditional = "zh-Hant", en, es, ko, de, fr, it, ja

    static let key = "interfaceLanguage"
    private static let bundleCache = InterfaceLanguageBundleCache()

    static var current: Self {
        Self(rawValue: UserDefaults.standard.string(forKey: key) ?? "") ?? .system
    }

    static var bundle: Bundle {
        bundleCache.bundle(for: current)
    }

    static let regionKey = "interfaceRegion"
    static let regions = ["", "CN", "HK", "MO", "TW", "JP", "KR", "US", "GB", "CA", "DE", "FR", "ES", "IT", "AU", "NZ"]

    static var presentationLocale: Locale {
        current.locale(region: UserDefaults.standard.string(forKey: regionKey) ?? "")
    }

    func locale(region: String) -> Locale {
        if self == .system && region.isEmpty { return .autoupdatingCurrent }
        let identifier = self == .system ? (Bundle.main.preferredLocalizations.first ?? "en") : rawValue
        var parts = Locale.Components(identifier: identifier)
        parts.region = region.isEmpty ? Locale.current.region : Locale.Region(region)
        return Locale(components: parts)
    }

    func regionName(_ region: String) -> String {
        guard !region.isEmpty else { return Self.system.name }
        return locale(region: "").localizedString(forRegionCode: region) ?? region
    }

    var name: String {
        switch self {
        case .system: String(localized: "System Default", bundle: Self.bundle)
        case .simplified: "简体中文"
        case .traditional: "繁體中文"
        case .en: "English"
        case .es: "Español"
        case .ko: "한국어"
        case .de: "Deutsch"
        case .fr: "Français"
        case .it: "Italiano"
        case .ja: "日本語"
        }
    }
}
