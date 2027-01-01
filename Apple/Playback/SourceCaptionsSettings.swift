import Foundation
import Network
import TVEngineKit

struct CaptionReadiness: Equatable, Sendable {
    enum State: Equatable, Sendable { case ready, checking, notReady }
    let state: State
    let labelKey: String
    let needsTranslationSetup: Bool
    let lanAsrEndpoint: String?
    let lanTranslationEndpoint: String?
}

extension SourceCaptions {
    var effectiveTarget: String {
        if target != "auto" { return target }
        let ui = InterfaceLanguage.current
        if ui != .system { return ui.rawValue }
        let tag = Bundle.main.preferredLocalizations.first ?? "en"
        return SpeechCaptions.options.first { tag.hasPrefix($0.language) }?.language
            ?? (tag.hasPrefix("zh") ? "zh-Hans" : "en")
    }

    var hasRememberedTranslationToRestore: Bool { pendingRestoreTranslate }
    var sourceKey: String { "captions.source." + channelID }
    var targetKey: String { "captions.target." + channelID }
    var modeKey: String { "captions.mode." + channelID }
    var subtitlesKey: String { "captions.subtitles." + channelID }
    var translateKey: String { "captions.translate." + channelID }
    var unusableTracksKey: String { "captions.unusableTracks." + channelID }
    var speechPreferredKey: String { "captions.speechPreferred." + channelID }
    var rememberedSpeechPreferred: Bool {
        !channelID.isEmpty && UserDefaults.standard.bool(forKey: speechPreferredKey)
    }

    func markSpeechPreferred(_ preferred: Bool) {
        guard !channelID.isEmpty else { return }
        if preferred {
            UserDefaults.standard.set(true, forKey: speechPreferredKey)
        } else {
            UserDefaults.standard.removeObject(forKey: speechPreferredKey)
        }
    }

    func loadPersistedUnusableTracks() {
        guard !channelID.isEmpty else {
            unusableEngineTracks.removeAll()
            return
        }
        let saved = UserDefaults.standard.array(forKey: unusableTracksKey) as? [Int] ?? []
        unusableEngineTracks = Set(saved)
    }

    func persistUnusableTrack(_ index: Int) {
        unusableEngineTracks.insert(index)
        guard !channelID.isEmpty else { return }
        UserDefaults.standard.set(Array(unusableEngineTracks).sorted(), forKey: unusableTracksKey)
        markSpeechPreferred(true)
    }

    func setChannel(_ id: String) {
        guard channelID != id else { return }
        turnOff()
        companionCache.removeAll()
        channelID = id
        pinnedTrack = nil
        loadPersistedUnusableTracks()
        detected = ""
        let defaults = UserDefaults.standard
        source = defaults.string(forKey: sourceKey) ?? "auto"
        target = defaults.string(forKey: targetKey) ?? defaults.string(forKey: "captions.target") ?? "auto"
        mode = (!id.isEmpty && defaults.object(forKey: modeKey) != nil)
            ? defaults.integer(forKey: modeKey)
            : defaults.integer(forKey: "captions.mode")
        let savedTranslation = defaults.bool(forKey: translateKey)
        let legacyKey = "captions.enabled." + id
        let legacySubtitles = defaults.object(forKey: legacyKey) as? Bool
        let explicitSubtitles = defaults.object(forKey: subtitlesKey) as? Bool
        let savedSubtitles = explicitSubtitles ?? (!savedTranslation && legacySubtitles == true)
        if !id.isEmpty, explicitSubtitles == nil, legacySubtitles != nil {
            defaults.set(savedSubtitles, forKey: subtitlesKey)
        }
        pendingRestoreTranslate = !id.isEmpty && translationFeatureEnabled && savedTranslation
        pendingRestoreEnabled = !id.isEmpty && subtitlesFeatureEnabled && savedSubtitles
        cancelRecovery()
    }

    func setLanguage(_ tag: String, translating: Bool) {
        if translating {
            target = tag
            companionCache.removeAll()
            UserDefaults.standard.set(tag, forKey: "captions.target")
            if !channelID.isEmpty {
                UserDefaults.standard.set(tag == "auto" ? nil : tag, forKey: targetKey)
            }
            needsSetup = false
            if translation.active { _ = startTranslation() }
        } else {
            source = tag
            pinnedTrack = nil
            if !channelID.isEmpty {
                UserDefaults.standard.set(tag == "auto" ? nil : tag, forKey: sourceKey)
            }
            if enabled { enable() }
        }
    }

    func setMode(_ value: Int, track: String? = nil) {
        mode = value
        pinnedTrack = track
        if !channelID.isEmpty {
            UserDefaults.standard.set(value, forKey: modeKey)
        } else {
            UserDefaults.standard.set(value, forKey: "captions.mode")
        }
        if enabled { enable() }
    }

    func setOcrRegion(_ value: Int) {
        ocrRegion = value
        UserDefaults.standard.set(value, forKey: "captions.ocr.region")
        if enabled && mode == 3 { enable() }
    }

    func setOcrCompanion(_ value: Bool) {
        ocrCompanion = value
        UserDefaults.standard.set(value, forKey: "captions.ocr.companion")
        if value && enabled && mode != 3 {
            startCompanionOcr()
        } else if !value {
            stopCompanionOcr()
        }
    }

    func setOrder(_ value: Int) {
        order = value
        UserDefaults.standard.set(value, forKey: "captions.order")
        if translation.active {
            translation.setLayout(translationLayout)
            enable()
        }
    }

    func setFeatureEnabled(_ value: Bool, translating: Bool) {
        if translating {
            translationFeatureEnabled = value
            if !value { dismissSnapshotBubbles() }
            UserDefaults.standard.set(value, forKey: "captions.feature.translation")
        } else {
            subtitlesFeatureEnabled = value
            UserDefaults.standard.set(value, forKey: "captions.feature.subtitles")
        }
        if !value { stopFeature(translating: translating) }
    }

    func stopChannelFeature(translating: Bool) {
        if !channelID.isEmpty {
            UserDefaults.standard.set(false, forKey: translating ? translateKey : subtitlesKey)
        }
        stopFeature(translating: translating)
    }

    var canStopTranslation: Bool {
        translation.active || pendingRestoreTranslate || (engine.map { $0.liveAudioDelay != .off } ?? false)
    }

    func stopFeature(translating: Bool) {
        if translating {
            let wasActive = canStopTranslation
            pendingRestoreTranslate = false
            translationStartupDeadline = nil
            needsSetup = false
            guard wasActive else { return }
            TVEFlightRecorder.shared.record("TRANSLATION", "stop_feature mode=\(mode) tve=\(engine != nil) missingSource=\(missingSource)")
            let resumeSubtitles = subtitlesFeatureEnabled && (standaloneRequested || pendingRestoreEnabled)
            if diagnosticRunning { finishDiagnostics() }
            translation.disable()
            if resumeSubtitles, (engine?.liveAudioDelay ?? .off) == .off, engine != nil || item != nil {
                standaloneRequested = true
                pendingRestoreEnabled = false
                enable()
                return
            }
            let restarting = turnOff(restoreLive: true)
            if resumeSubtitles {
                standaloneRequested = true
                if restarting || (engine == nil && item == nil) { pendingRestoreEnabled = true }
                else { enable() }
            }
        } else {
            standaloneRequested = false
            pendingRestoreEnabled = false
            if !translation.active {
                if diagnosticRunning { finishDiagnostics() }
                let restoreTranslation = translationFeatureEnabled && pendingRestoreTranslate
                turnOff(restoreLive: false)
                pendingRestoreTranslate = restoreTranslation
            }
        }
    }

    func setupSaved() { needsSetup = false }

    func rememberTranslationForEngineSwitch() {
        guard translationFeatureEnabled else { return }
        pendingRestoreTranslate = true
        if !channelID.isEmpty {
            UserDefaults.standard.set(true, forKey: translateKey)
        }
    }

    var wantsAutoTranslationStartup: Bool {
        translationFeatureEnabled && (translation.active || pendingRestoreTranslate)
    }

    var wantsAutoSubtitlesStartup: Bool {
        subtitlesFeatureEnabled && (standaloneActive || pendingRestoreEnabled)
    }

    func evaluateReadiness(translating: Bool) -> CaptionReadiness {
        let hasStreamTracks = mode != 2 && mode != 3 && !trackLanguages.isEmpty
        var lanAsr: String? = nil
        var lanTranslation: String? = nil

        if !hasStreamTracks && mode != 3 {
            let remote = RemoteAsrConfig.load()
            if remote.enabled {
                if !remote.isReady {
                    return CaptionReadiness(
                        state: .notReady,
                        labelKey: "caption.readiness.remote_asr_unconfigured",
                        needsTranslationSetup: false,
                        lanAsrEndpoint: nil,
                        lanTranslationEndpoint: nil
                    )
                }
                if let host = URL(string: remote.endpoint)?.host, RemoteAsrConfig.isLanHost(host) {
                    lanAsr = remote.endpoint
                }
            } else {
                if speechModelDownloading {
                    return CaptionReadiness(
                        state: .checking,
                        labelKey: "caption.readiness.checking",
                        needsTranslationSetup: false,
                        lanAsrEndpoint: nil,
                        lanTranslationEndpoint: nil
                    )
                }
                let localAsrReady = (CoreMlAsrModelStore.selected?.installed == true)
                    || (GgufAsrModelStore.active?.installed == true)
                    || (SpeechModelStore.resolve() != nil)
                if !localAsrReady {
                    return CaptionReadiness(
                        state: .notReady,
                        labelKey: "caption.readiness.speech_missing",
                        needsTranslationSetup: false,
                        lanAsrEndpoint: nil,
                        lanTranslationEndpoint: nil
                    )
                }
            }
        }

        if translating {
            let backend = preferredTranslationBackend
            if backend == .offline {
                if !OfflineTranslator.ready {
                    return CaptionReadiness(
                        state: .notReady,
                        labelKey: "caption.readiness.translation_missing",
                        needsTranslationSetup: true,
                        lanAsrEndpoint: nil,
                        lanTranslationEndpoint: nil
                    )
                }
            } else if backend != .free {
                guard let config = try? translationConfiguration(backend, target: effectiveTarget) else {
                    return CaptionReadiness(
                        state: .notReady,
                        labelKey: "caption.readiness.translation_unconfigured",
                        needsTranslationSetup: true,
                        lanAsrEndpoint: nil,
                        lanTranslationEndpoint: nil
                    )
                }
                if !config.origin.isEmpty,
                   let host = URL(string: config.origin)?.host,
                   RemoteAsrConfig.isLanHost(host) {
                    lanTranslation = config.origin
                }
            }
        }

        if lanAsr != nil || lanTranslation != nil {
            return CaptionReadiness(
                state: .checking,
                labelKey: "caption.readiness.checking",
                needsTranslationSetup: false,
                lanAsrEndpoint: lanAsr,
                lanTranslationEndpoint: lanTranslation
            )
        }
        return CaptionReadiness(
            state: .ready,
            labelKey: translating ? "caption.readiness.translation_ready" : "caption.readiness.ready",
            needsTranslationSetup: false,
            lanAsrEndpoint: nil,
            lanTranslationEndpoint: nil
        )
    }

    nonisolated static func probeLanAsr(_ rawUrl: String, timeoutMs: Int = 1200) async -> String? {
        guard await probeLanTcp(rawUrl, timeoutMs: timeoutMs) else {
            return "caption.readiness.remote_asr_unreachable"
        }
        guard let base = URL(string: rawUrl),
              var components = URLComponents(url: base, resolvingAgainstBaseURL: false) else { return nil }
        components.path = "/health"
        components.query = nil
        guard let healthUrl = components.url else { return nil }
        var req = URLRequest(url: healthUrl)
        req.timeoutInterval = Double(timeoutMs) / 1000.0
        req.httpMethod = "GET"
        do {
            let (data, response) = try await URLSession.shared.data(for: req)
            guard let http = response as? HTTPURLResponse else {
                return "caption.readiness.remote_asr_unreachable"
            }
            if http.statusCode == 401 || http.statusCode == 403 {
                return "caption.error.remote_asr_auth"
            }
            if http.statusCode >= 500 {
                return "caption.readiness.remote_asr_unreachable"
            }
            if http.statusCode == 404,
               let body = String(data: data.prefix(256), encoding: .utf8),
               body.lowercased().contains("translation") {
                return "caption.error.remote_asr_endpoint"
            }
        } catch {
            return "caption.readiness.remote_asr_unreachable"
        }
        return nil
    }

    nonisolated static func probeLanTranslation(_ rawUrl: String, timeoutMs: Int = 1200) async -> Bool {
        guard await probeLanTcp(rawUrl, timeoutMs: timeoutMs) else { return false }
        guard let base = URL(string: rawUrl),
              var components = URLComponents(url: base, resolvingAgainstBaseURL: false) else { return true }
        components.path = "/health"
        components.query = nil
        guard let healthUrl = components.url else { return true }
        var req = URLRequest(url: healthUrl)
        req.timeoutInterval = Double(timeoutMs) / 1000.0
        req.httpMethod = "GET"
        do {
            let (_, response) = try await URLSession.shared.data(for: req)
            guard let http = response as? HTTPURLResponse else { return false }
            return http.statusCode < 500
        } catch {
            return false
        }
    }

    nonisolated static func probeLanTcp(_ rawUrl: String, timeoutMs: Int = 1200) async -> Bool {
        guard let url = URL(string: rawUrl), let host = url.host, !host.isEmpty else { return false }
        let rawPort = url.port ?? (url.scheme?.lowercased() == "https" ? 443 : 80)
        guard let port = NWEndpoint.Port(rawValue: UInt16(rawPort)) else { return false }
        final class ProbeState: @unchecked Sendable {
            let lock = NSLock()
            var settled = false
            func trySettle() -> Bool {
                lock.lock()
                defer { lock.unlock() }
                guard !settled else { return false }
                settled = true
                return true
            }
        }
        let connection = NWConnection(host: NWEndpoint.Host(host), port: port, using: .tcp)
        let state = ProbeState()
        return await withCheckedContinuation { continuation in
            let queue = DispatchQueue(label: "iptv.lan.probe")
            let finish: @Sendable (Bool) -> Void = { ok in
                guard state.trySettle() else { return }
                connection.stateUpdateHandler = nil
                connection.cancel()
                continuation.resume(returning: ok)
            }
            connection.stateUpdateHandler = { connState in
                switch connState {
                case .ready:
                    finish(true)
                case .failed, .cancelled:
                    finish(false)
                default:
                    break
                }
            }
            connection.start(queue: queue)
            queue.asyncAfter(deadline: .now() + .milliseconds(timeoutMs)) {
                finish(false)
            }
        }
    }
}
