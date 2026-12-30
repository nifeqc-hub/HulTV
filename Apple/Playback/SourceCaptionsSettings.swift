import Foundation
import TVEngineKit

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

    func setChannel(_ id: String) {
        guard channelID != id else { return }
        turnOff()
        companionCache.removeAll()
        channelID = id
        pinnedTrack = nil
        unusableEngineTracks.removeAll()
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
}
