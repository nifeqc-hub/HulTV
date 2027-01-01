import CryptoKit
import Foundation
import TVEngineKit

extension SourceCaptions {
    struct Timing {
        let hasAudio: Bool
        let subtitlesReady: Bool
    }

    func translationTiming() -> Timing? {
        guard translation.active, let engine, engine.liveCaptionPreroll,
              let binding, let speech else { return nil }
        let clock = engine.currentRenderClock()
        guard binding["session"] == engine.sessionGeneration, binding["epoch"] == clock.sessionID,
              binding["source_revision"] == clock.sourceRevision else { return nil }
        let audio = speech.audioRange()
        // With automatic delay the renderer confirms readiness at first output.
        return Timing(hasAudio: audio != nil, subtitlesReady: translation.prerollReadyAt != nil)
    }

    func cancelRecovery() {
        recovery?.cancel()
        recovery = nil
        pendingLanguage = nil
        cancelSpeechModelDownload()
    }

    func cancelSpeechModelDownload() {
        speechModelTask?.cancel()
        speechModelTask = nil
        speechModelDownloading = false
    }

    private func speechRoute(_ language: String) -> String? {
        guard let bridge else { return nil }
        let remote = RemoteAsrConfig.load()
        let remoteID = remote.provider == .dashscopeQwen ? "remote_dashscope_qwen_asr" : "remote_openai_audio"
        var ids = [String]()
        if remote.isReady { ids.append(remoteID) }
        if let pack = CoreMlAsrModelStore.selected { ids.append(pack.rawValue) }
        if let pack = GgufAsrModelStore.active { ids.append(pack.rawValue) }
        if SpeechModelStore.resolve() != nil { ids.append("whisper_" + SpeechModelStore.active.rawValue) }
        guard let preferred = ids.first else { return nil }
        let input: [String: Any] = [
            "action": "plan", "platform": "tvos", "ram_gb": OfflineTranslator.deviceRamGB,
            "local_nmt": translation.connection?.backend == .offline, "language": language,
            "remote_api_configured": remote.isReady, "remote_api_id": remoteID,
            "preferred_id": preferred, "available_ids": ids
        ]
        return try? bridge.call(["kind": "speechModels", "input": input]).speech_route
    }

    func speechModelReady(_ language: String) -> Bool {
        if speechRoute(language) != nil || SpeechModelStore.resolve() != nil { return true }
        guard speechModelTask == nil else { return false }
        translationStartupDeadline = nil
        speechModelDownloading = true
        speechModelTask = Task { [weak self] in
            let installed: Bool
            do {
                try await SpeechModelStore.ensureBase()
                installed = true
            } catch {
                installed = false
            }
            guard !Task.isCancelled, let self else { return }
            speechModelTask = nil
            speechModelDownloading = false
            guard enabled, captionWorkAllowed, engine != nil else { return }
            if installed {
                if translation.active && isLivePlayback() {
                    translationStartupDeadline = clockNowNs() + 5_000_000_000
                }
                enable()
            } else {
                let gated = engine?.requiresCaptionStartup == true
                if gated {
                    translation.failStartup("caption-start-recognition")
                }
                turnOff(restoreLive: !gated)
                speechModelDownloadFailed = true
                speechFailed = true
            }
        }
        return false
    }

    static let translationCacheKey = "captions.translationCacheMiB"
    static let translationCacheOptions = [500, 1_024, 2_048]

    var translationCacheBytes: UInt64 {
        let option = UserDefaults.standard.integer(forKey: Self.translationCacheKey)
        return UInt64(Self.translationCacheOptions.contains(option) ? option : 500) * 1_048_576
    }

    var speechDelayProfile: [String]? {
        guard let language = pendingLanguage ?? speechLanguage, let target = translation.target else { return nil }
        var profile = [language, target, translation.connection?.backend.id ?? "injected"]
        if !translation.origin.isEmpty {
            let server = translation.origin + "\n" + translation.model
            profile.append(Data(SHA256.hash(data: Data(server.utf8))).base64EncodedString())
        }
        return profile
    }

    var lastSpeechDelay: UInt32? {
        let settings = UserDefaults.standard
        guard let profile = speechDelayProfile,
              settings.stringArray(forKey: "captions.lastLiveDelayProfile") == profile,
              let ms = settings.object(forKey: "captions.lastLiveDelayMs") as? Int,
              (1...10_000).contains(ms) else { return nil }
        return UInt32(ms)
    }

    func saveSpeechDelay(_ milliseconds: UInt32) {
        guard let profile = speechDelayProfile else { return }
        UserDefaults.standard.set(Int(milliseconds), forKey: "captions.lastLiveDelayMs")
        UserDefaults.standard.set(profile, forKey: "captions.lastLiveDelayProfile")
    }

    func speechArrival(at onset: Int64) -> UInt64? { speech?.arrival(at: onset) }

    func prepareStandaloneStartup() {
        guard pendingLanguage == nil else { return }
        if pendingRestoreTranslate && translationFeatureEnabled && !translation.active
            && (mode == 2 || (mode == 0 && rememberedSpeechPreferred))
            && (speechRoute(source) != nil || SpeechModelStore.resolve() != nil) {
            do {
                try authorizePreferredTranslation()
                pendingRestoreTranslate = false
                let wantStandalone = pendingRestoreEnabled
                pendingRestoreEnabled = false
                standaloneRequested = wantStandalone
                markPrearmedEnabled()
                let tag = source == "zh" ? "zh-Hans" : source
                pendingLanguage = SpeechCaptions.languages.contains(tag) ? tag : "auto"
                refreshTranslationStartupDeadline()
                TVEFlightRecorder.shared.record(
                    "TRANSLATION",
                    "prearm_startup lang=\(pendingLanguage ?? "auto") mode=\(mode)")
                return
            } catch {
                // Fall back to regular restoreSelection() after playback starts.
            }
        }
        guard pendingRestoreEnabled, !pendingRestoreTranslate,
              subtitlesFeatureEnabled, !translation.active, mode == 2,
              speechRoute(source) != nil || SpeechModelStore.resolve() != nil else { return }
        pendingLanguage = source
    }

    var wantsSpeechPreroll: Bool {
        ((translationFeatureEnabled && translation.active) ||
         (subtitlesFeatureEnabled && !translation.active && (pendingRestoreEnabled || enabled))) && pendingLanguage != nil
            && (speechRoute(pendingLanguage ?? "auto") != nil || SpeechModelStore.resolve() != nil)
    }

    var activeCoreMlPackForGate: CoreMlAsrPack? {
        guard wantsSpeechPreroll,
              !RemoteAsrConfig.load().isReady,
              let pack = CoreMlAsrModelStore.selected,
              pack.installed else { return nil }
        let lang = pendingLanguage ?? source
        guard speechRoute(lang) == pack.rawValue else { return nil }
        return pack
    }

    func refreshTranslationStartupDeadline() {
        if translation.active {
            translationStartupDeadline = clockNowNs() + 10_000_000_000
        }
    }

    // A new tap uses only the current attempt's clock and source revision.
    func resumeSpeech() {
        guard captionWorkAllowed, let language = pendingLanguage, let engine, recovery == nil else { return }
        recovery = Task { [weak self, weak engine] in
            for check in 0...150 {
                if check > 0 {
                    do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
                }
                guard !Task.isCancelled, let self, self.captionWorkAllowed, let engine, self.engine === engine,
                      self.pendingLanguage == language else { return }
                let clock = engine.currentRenderClock()
                let ready = engine.state == .playing && clock.isPlaying
                let preroll = engine.liveCaptionPreroll && engine.state == .preparing
                if (ready || preroll) && clock.renderTime.isNumeric && clock.sourceRevision != 0 {
                    self.recognize(language)
                    return
                }
            }
            if let self {
                let gated = self.engine?.requiresCaptionStartup == true
                if gated {
                    self.translation.failStartup("caption-start-recognition")
                }
                if self.enabled {
                    self.turnOff(restoreLive: !gated)
                } else {
                    self.cancelRecovery()
                }
                self.speechFailed = true
            }
        }
    }

    func recognize(_ language: String) {
        guard captionWorkAllowed else { return }
        guard let engine, let bridge, let track = SpeechCaptions.languages.firstIndex(of: language) else {
            let gated = self.engine?.requiresCaptionStartup == true
            if gated {
                translation.failStartup("caption-start-recognition")
            }
            if enabled {
                turnOff(restoreLive: !gated)
                speechFailed = true
            }
            return
        }
        guard speechModelReady(language) else { return }
        stopOutput()
        selected = nil
        generation += 1
        let clock = engine.currentRenderClock()
        let key = ["attempt": attempt, "session": engine.sessionGeneration,
                   "source_revision": clock.sourceRevision, "epoch": clock.sessionID,
                   "track": UInt64(track), "generation": generation]
        binding = key
        speechLanguage = language
        custom = true
        let reader = SpeechCaptions(engine, core: bridge, worker: worker, key: key, language: language, route: speechRoute(language),
                                    measure: translation.measuredSpeech != nil || measuredRecognition != nil)
        speech = reader
        reader.detected = { [weak self] tag in
            guard let self, self.binding == key else { return }
            self.detected = tag
        }
        reader.recognitionReady = { [weak self, weak engine] elapsed in
            guard let self, let engine, self.binding == key, engine.sessionGeneration == key["session"] else { return }
            let clock = engine.currentRenderClock()
            guard clock.sessionID == key["epoch"], clock.sourceRevision == key["source_revision"] else { return }
            self.measuredRecognition?(elapsed)
        }
        // The same buffered reader may enable translation during playback.
        let eager = engine.liveCaptionPreroll || (key["source_revision"] ?? 0) != 0
        translation.serviceTime = { [weak reader] generation, ms in reader?.recordCost(generation, ms) }
        translation.bind(key, core: bridge, worker: worker, eager: eager)
        reader.finalCue = { [weak self] result in
            guard let self, self.binding == key else { return }
            if !self.translation.active, let engine = self.engine, engine.state == .preparing,
               engine.sessionGeneration == key["session"], case .translation = engine.liveAudioDelay {
                engine.releaseTranslationPreroll(stabilizing: false)
            }
            self.translation.acceptEager(result)
        }
        reader.update = { [weak self] result in
            guard let self, self.binding == key else { return }
            self.display(result)
        }
        reader.invalidated = { [weak self, weak reader] failed in
            guard let self, self.binding == key else { return }
            let remoteErr = failed ? (reader?.remoteErrorKind ?? .none) : .none
            if failed, self.engine?.state == .preparing, self.engine?.requiresCaptionStartup == true {
                self.translation.failStartup("caption-start-recognition")
            }
            self.stopOutput()
            // Release any translation hold without reopening the live source.
            // An explicit user request to return to live still uses stopFeature.
            if failed && self.enabled { self.turnOff(restoreLive: false) }
            self.speechFailed = failed
            if failed, remoteErr != .none {
                let noticeKey: String? = switch remoteErr {
                case .auth: "caption.error.remote_asr_auth"
                case .quota: "caption.error.remote_asr_quota"
                case .endpoint: "caption.error.remote_asr_endpoint"
                case .disconnected: "caption.error.remote_asr_disconnected"
                case .none: nil
                }
                if let noticeKey { self.onRuntimeNotice?(noticeKey) }
            }
            if !failed {
                self.pendingLanguage = language
                self.speechLanguage = language
                self.resumeSpeech()
            }
        }
        if ocrCompanion { startCompanionOcr() }
    }
}
