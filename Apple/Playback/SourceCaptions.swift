import TVEngineKit
import AVFoundation
import Observation
import SwiftUI

// AVPlayer delivers replacement text and explicit clears on the presentation clock.
private final class TextOutput: NSObject, AVPlayerItemLegibleOutputPushDelegate, @unchecked Sendable {
    let receive: @MainActor @Sendable (String) -> Void
    init(receive: @escaping @MainActor @Sendable (String) -> Void) { self.receive = receive }

    func legibleOutput(_ output: AVPlayerItemLegibleOutput, didOutputAttributedStrings strings: [NSAttributedString],
                       nativeSampleBuffers: [Any], forItemTime itemTime: CMTime) {
        let text = strings.map(\.string).joined(separator: "\n")
        MainActor.assumeIsolated { receive(text) }
    }

    func outputSequenceWasFlushed(_ output: AVPlayerItemOutput) {
        MainActor.assumeIsolated { receive("") }
    }
}

@MainActor @Observable
final class SourceCaptions {
    let style = CaptionStyle()
    @ObservationIgnored let translation = CaptionTranslation()
    private(set) var reservesTranslation = false
    @ObservationIgnored private var callback: UInt64 = 0

    init() {
        translation.clear = { [weak self] in self?.display(nil) }
        translation.repaint = { [weak self] in
            guard let self, self.binding != nil else { return }
            if let reader = self.engineSelection { reader.refresh() }
            else if let speech = self.speech { speech.refresh() }
            else if let screen = self.screen { screen.refresh() }
            else { self.repaintSnapshot() }
        }
    }

    @ObservationIgnored var shownTranslation: UInt64?
    @ObservationIgnored private var shownSpeechStart: Int64?
    struct PresentationCue: Equatable {
        let pts: Int64
        let translation: UInt64?
    }
    private(set) var presentationCue: PresentationCue?
    private var measuredCue: PresentationCue?
    private var presentationErrorUs: Int64?
    @ObservationIgnored private let presentationProbe = CaptionDisplayProbe()

    var displayedCaptionErrorUs: Int64? {
        guard presentationCue != nil, presentationCue == measuredCue else { return nil }
        return presentationErrorUs
    }

    func measurePresentation() {
        guard let cue = presentationCue, let engine, let binding else {
            presentationProbe.cancel()
            return
        }
        presentationProbe.measure { [weak self, weak engine] frameTime in
            guard let self, let engine, self.engine === engine, self.binding == binding,
                  self.presentationCue == cue else { return }
            let clock = engine.currentRenderClock()
            guard clock.isPlaying, clock.renderTime.isNumeric, binding["epoch"] == clock.sessionID,
                  binding["source_revision"] == clock.sourceRevision else { return }
            let sampledAt = Double(clock.hostUptimeNs) / 1_000_000_000
            let atFrame = clock.seconds - (sampledAt - frameTime) * Double(clock.rate)
            self.presentationErrorUs = Int64((atFrame * 1_000_000).rounded()) - cue.pts
            self.measuredCue = cue
            CaptionDiagnostics.shared.record("subtitle_presented", [
                "expected_us": String(cue.pts),
                "clock_error_us": String(self.presentationErrorUs ?? 0),
                "translation_id": cue.translation.map(String.init) ?? "",
                "epoch": String(clock.sessionID),
                "revision": String(clock.sourceRevision),
            ])
        }
    }

    func cancelPresentationMeasurement() {
        presentationProbe.cancel()
        measuredCue = nil
    }

    @ObservationIgnored var diagnosticTimer: Task<Void, Never>?
    @ObservationIgnored var diagnosticLaunchDuration: Duration? = {
        #if SPEECH_PAUSE_QA
        if SemanticPlaybackQA.active { return .seconds(52) }
        #endif
        let arguments = ProcessInfo.processInfo.arguments
        if arguments.contains("--capture-caption-translation-20m") { return CaptionDiagnostics.extendedDuration }
        if arguments.contains("--capture-caption-translation") { return CaptionDiagnostics.duration }
        return nil
    }()
    @ObservationIgnored var diagnosticTranslationRequested = true
    var diagnosticRunning = false

    private var mayKeepSpeech: Bool {
        guard let end = speech?.displayedUntilUs, !rows.isEmpty, let engine, let binding,
              engine.sessionGeneration == binding["session"], engine.state == .playing else { return false }
        let clock = engine.currentRenderClock()
        return clock.isPlaying && clock.sessionID == binding["epoch"]
            && clock.sourceRevision == binding["source_revision"] && clock.seconds.isFinite
            && clock.seconds * 1_000_000 < Double(end)
    }

    func display(_ result: CoreReply?) {
        if let result, !translation.accept(result) { return }
        var updated = result?.rows ?? []
        var candidateTranslation = shownTranslation
        let translationID = result?.translation_id ?? result?.translation_native_id
        // The media clock may have advanced while the reply waited on the UI
        // queue. Apply the reading deadline only to a newly appearing row.
        if let id = translationID {
            if shownTranslation != id {
                let readable: Bool
                let limit = result?.translation_start_by
                if let limit, let engine {
                    let clock = engine.currentRenderClock()
                    readable = clock.isPlaying && clock.seconds.isFinite && clock.seconds * 1_000_000 <= Double(limit)
                } else if let nativeCueStartedAt {
                    // Native legible output delivers the cue start and the next change,
                    // but gives no end time. Limit how late we replace the author's text.
                    readable = nativeCueStartedAt.duration(to: .now) <= .milliseconds(800)
                } else {
                    readable = true
                }
                if readable {
                    candidateTranslation = id
                } else if !updated.isEmpty {
                    candidateTranslation = nil
                    let clockSec = engine?.currentRenderClock().seconds ?? .nan
                    let clockPlaying = engine?.currentRenderClock().isPlaying ?? false
                    let clockMs = clockSec.isFinite ? Int((clockSec * 1_000).rounded()) : -1
                    let limitMs = limit.map { Int($0 / 1_000) } ?? -1
                    TVEFlightRecorder.shared.record("CAPTION", "missed_window id=\(id) playing=\(clockPlaying) clock_ms=\(clockMs) limit_ms=\(limitMs)")
                    if CaptionDiagnostics.shared.active {
                        var fields = diagnosticFields(updated)
                        fields["translation_id"] = String(id)
                        fields["source_available"] = String(updated.count > 1 || result?.translation_original != nil)
                        fields["start_by_us"] = limit.map(String.init)
                        CaptionDiagnostics.shared.record("missed_display_window", fields)
                    }
                    updated.removeLast()
                    if let original = result?.translation_original, updated.isEmpty {
                        updated.append(original)
                    }
                }
            }
        } else { candidateTranslation = nil }
        if let onset = result?.speech_start_us, let engine, !updated.isEmpty {
            let clock = engine.currentRenderClock()
            let now = clock.seconds * 1_000_000
            let startBy = result?.speech_start_by_us ?? onset + 800_000
            let end = result?.speech_visible_until_us ?? .max
            if clock.isPlaying && now.isFinite && now >= Double(onset) && now < Double(end)
                && (shownSpeechStart == onset || now <= Double(startBy)) {
                shownSpeechStart = onset
            } else {
                if lastDroppedSpeechOnset != onset {
                    lastDroppedSpeechOnset = onset
                    let nowMs = now.isFinite ? Int((now / 1_000).rounded()) : -1
                    let endMs = end == .max ? -1 : Int(end / 1_000)
                    let reason = !clock.isPlaying ? "not_playing"
                        : !now.isFinite ? "nan_clock"
                        : now < Double(onset) ? "early"
                        : now >= Double(end) ? "expired_end"
                        : "late_start_by"
                    CaptionDiagnostics.shared.record("speech_drop", [
                        "stage": "renderer", "reason": reason,
                        "epoch": String(clock.sessionID), "revision": String(clock.sourceRevision),
                        "start_us": String(onset), "deadline_us": String(end),
                        "clock_us": Int64(exactly: now.rounded()).map(String.init) ?? "",
                        "start_by_us": String(startBy), "translation_id": translationID.map(String.init) ?? ""
                    ])
                    TVEFlightRecorder.shared.record("CAPTION", "speech_drop reason=\(reason) now_ms=\(nowMs) onset_ms=\(onset / 1_000) start_by_ms=\(startBy / 1_000) end_ms=\(endMs)")
                }
                updated.removeAll()
            }
        }
        if updated.isEmpty && result != nil && mayKeepSpeech { return }
        if updated.isEmpty || result?.speech_start_us == nil { shownSpeechStart = nil }
        shownTranslation = candidateTranslation
        speech?.displayedUntilUs = updated.isEmpty ? nil : result?.speech_natural_until_us
        let reserve = result?.reserved_rows == 2
        if reserve != reservesTranslation { reservesTranslation = reserve }
        let acceptedTranslation = translationID == shownTranslation ? shownTranslation : nil
        let cue = !updated.isEmpty && engine != nil
            ? result?.caption_presentation_us.map { PresentationCue(pts: $0, translation: acceptedTranslation) }
            : nil
        if presentationCue != cue {
            measuredCue = nil
            presentationCue = cue
        }
        if rows != updated {
            let wasEmpty = rows.isEmpty
            rows = updated
            if !updated.isEmpty && (wasEmpty || acceptedTranslation != lastLoggedTranslationID) {
                lastLoggedTranslationID = acceptedTranslation
                let clockMs = engine.map { $0.currentRenderClock().seconds.isFinite ? Int(($0.currentRenderClock().seconds * 1_000).rounded()) : -1 } ?? -1
                TVEFlightRecorder.shared.record("CAPTION", "commit rows=\(updated.count) tid=\(acceptedTranslation.map(String.init) ?? "-") onset_ms=\(result?.speech_start_us.map { String($0 / 1_000) } ?? "-") clock_ms=\(clockMs)")
            }
            if CaptionDiagnostics.shared.active {
                var fields = diagnosticFields(updated)
                fields["translation_id"] = acceptedTranslation.map(String.init)
                fields["start_by_us"] = result?.translation_start_by.map(String.init)
                CaptionDiagnostics.shared.record("subtitle_commit", fields)
            }
            #if DEBUG && targetEnvironment(simulator)
            trace("commit")
            #endif
        }
    }

    private func repaintSnapshot() {
        guard binding != nil, selected != nil else { return }
        sequence += 1
        if !processing { submitLatest() }
    }

    @ObservationIgnored weak var engine: TVEnginePlayer?
    @ObservationIgnored var speech: SpeechCaptions?
    @ObservationIgnored var screen: ScreenCaptions?
    @ObservationIgnored var companion: ScreenCaptions?
    @ObservationIgnored var companionID: UInt64 = 0
    @ObservationIgnored var companionCache: [String: String] = [:]
    @ObservationIgnored private var lastDroppedSpeechOnset: Int64?
    @ObservationIgnored private var lastLoggedTranslationID: UInt64?
    @ObservationIgnored var companionTask: Task<Void, Never>?
    @ObservationIgnored var snapshotTask: Task<Void, Never>?
    @ObservationIgnored var snapshotDismissTask: Task<Void, Never>?
    @ObservationIgnored var pendingLanguage: String?
    var companionHeadline = ""
    var snapshotBubbles: [ScreenTextBox] = []
    var snapshotTranslating = false
    var snapshotNotice: LocalizedStringKey?
    var hasSnapshotBubbles: Bool { !snapshotBubbles.isEmpty || snapshotTranslating || snapshotNotice != nil }

    @ObservationIgnored var recovery: Task<Void, Never>?
    #if DEBUG && targetEnvironment(simulator)
    @ObservationIgnored var traceRows: ((String, Int, Int64) -> Void)?
    func trace(_ phase: String) {
        guard let traceRows, let clock = engine?.currentRenderClock(), clock.seconds.isFinite else { return }
        traceRows(phase, rows.count, Int64(clock.seconds * 1_000_000))
    }
    var speechAttempt: UInt64 { attempt }
    var speechLag: Int64? { speech?.lag }
    var speechMetrics: String { speech?.metrics ?? "off" }
    #endif
    var speechLanguage: String?
    var speechFailed = false
    var speechModelDownloading = false
    var speechModelDownloadFailed = false
    @ObservationIgnored var speechModelTask: Task<Void, Never>?
    @ObservationIgnored private var engineSelection: EngineCaptions?
    @ObservationIgnored var unusableEngineTracks: Set<Int> = []
    @ObservationIgnored private var descriptor: (raw: String, session: UInt64, revision: UInt64, epoch: UInt64)?
    @ObservationIgnored private var agent = ""
    @ObservationIgnored weak var bridge: CoreBridge?
    @ObservationIgnored weak var item: AVPlayerItem?
    @ObservationIgnored var attempt: UInt64 = 0
    @ObservationIgnored private var group: AVMediaSelectionGroup?
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private var output: AVPlayerItemLegibleOutput?
    @ObservationIgnored private var sink: TextOutput?
    @ObservationIgnored var generation: UInt64 = 0
    @ObservationIgnored private var sequence: UInt64 = 0
    @ObservationIgnored private var processing = false
    @ObservationIgnored private var lastText = ""
    @ObservationIgnored private var nativeCueStartedAt: ContinuousClock.Instant?
    @ObservationIgnored var binding: [String: UInt64]?
    @ObservationIgnored let worker = DispatchQueue(label: "iptv.subtitle.source", qos: .userInitiated)
    private(set) var names: [String] = []
    var selected: Int?
    var custom = false
    private(set) var rows: [CaptionLine] = []
    var top = UserDefaults.standard.bool(forKey: "subtitleTop") {
        didSet { UserDefaults.standard.set(top, forKey: "subtitleTop") }
    }

    private(set) var enabled = false
    var subtitlesFeatureEnabled = UserDefaults.standard.bool(forKey: "captions.feature.subtitles")
    var translationFeatureEnabled = UserDefaults.standard.bool(forKey: "captions.feature.translation")
    var standaloneRequested = false
    var standaloneActive: Bool { subtitlesFeatureEnabled && standaloneRequested && enabled }
    var captionWorkAllowed: Bool {
        subtitlesFeatureEnabled || (translationFeatureEnabled && translation.active)
    }
    var translationLayout: CaptionTranslation.Layout {
        order != 0 ? .bilingual : .translatedOnly
    }
    var detected = ""
    var missingSource = false
    var needsTVEngineForSpeech: Bool {
        missingSource && engine == nil && item != nil && (mode == 0 || mode == 2)
    }
    var systemPlayerLacksSpeechTranslation: Bool {
        engine == nil && item != nil && (mode == 2 || (mode == 0 && (missingSource || trackLanguages.isEmpty)))
    }
    var needsSetup = false
    var channelID = ""
    private var trackLanguages: [String] = []
    private var audioLanguage: String?
    private var planPending = false
    var pinnedTrack: String?
    var source = "auto"
    var target = UserDefaults.standard.string(forKey: "captions.target") ?? "auto"
    var mode = UserDefaults.standard.integer(forKey: "captions.mode")
    var ocrRegion = UserDefaults.standard.integer(forKey: "captions.ocr.region")
    var ocrCompanion = UserDefaults.standard.bool(forKey: "captions.ocr.companion")
    var order = UserDefaults.standard.integer(forKey: "captions.order")
    var pendingRestoreEnabled = false
    var pendingRestoreTranslate = false

    @discardableResult
    func turnOff(restoreLive: Bool = false) -> Bool {
        clearInPlaceTranslationHold()
        if enabled || translation.active {
            TVEFlightRecorder.shared.record("CAPTION", "turn_off restoreLive=\(restoreLive) translating=\(translation.active) mode=\(mode) tve=\(engine != nil)")
        }
        lastDroppedSpeechOnset = nil
        lastLoggedTranslationID = nil
        cancelSpeechModelDownload()
        let player = engine
        let shouldRestoreLive = restoreLive && isLivePlayback() && (player.map { $0.liveAudioDelay != .off } ?? false)
        pendingRestoreEnabled = false
        pendingRestoreTranslate = false
        standaloneRequested = false
        pendingLanguage = nil
        player?.endInPlaceTranslationPreroll()
        player?.liveAudioDelay = .off
        player?.onCaptionTiming = nil
        loading?.cancel()
        loading = nil
        translationStartupDeadline = nil
        enabled = false
        planPending = false
        missingSource = false
        needsSetup = false
        detected = ""
        translation.disable()
        if engine == nil && (item == nil || group == nil) {
            stopOutput()
            selected = nil
        }
        else { choose(nil, custom: false) }
        let restarting = shouldRestoreLive && restartWithoutCaptionDelay?(attempt) == true
        if !restarting {
            player?.releaseTranslationPreroll()
        }
        return restarting
    }

    var restartForCaptionDelay: ((UInt64) -> Bool)?
    var restartWithoutCaptionDelay: ((UInt64) -> Bool)?
    var isLivePlayback: () -> Bool = { false }
    var measuredRecognition: ((UInt32) -> Void)?

    @ObservationIgnored var translationStartupDeadline: UInt64?
    private(set) var inPlaceTranslationHolding = false
    @ObservationIgnored private var inPlaceHoldTask: Task<Void, Never>?

    func clearInPlaceTranslationHold() {
        inPlaceHoldTask?.cancel()
        inPlaceHoldTask = nil
        if inPlaceTranslationHolding { inPlaceTranslationHolding = false }
    }

    func takeTranslationStartupDeadline() -> UInt64 {
        defer { translationStartupDeadline = nil }
        let cap = clockNowNs() + (translation.active ? 5_000_000_000 : 750_000_000)
        return min(cap, translationStartupDeadline ?? cap)
    }

    @discardableResult
    func startTranslation() -> Bool {
        guard translationFeatureEnabled else { return false }
        #if SPEECH_PAUSE_QA
        if SemanticPlaybackQA.active {
            TVEFlightRecorder.shared.record("TRANSLATION", "enable_ns=\(DispatchTime.now().uptimeNanoseconds)")
        }
        #endif
        if engine == nil && item != nil && (mode == 2 || (mode == 0 && trackLanguages.isEmpty)) {
            missingSource = true
            speechFailed = false
            TVEFlightRecorder.shared.record("TRANSLATION", "blocked reason=avplayer_no_text_track mode=\(mode) tracks=\(trackLanguages.count)")
            stopFeature(translating: true)
            return false
        }
        missingSource = false
        speechFailed = false
        do {
            try authorizePreferredTranslation()
            TVEFlightRecorder.shared.record("TRANSLATION", "activated mode=\(mode) tve=\(engine != nil) tracks=\(trackLanguages.count) target=\(translation.target ?? "none")")
            #if SPEECH_PAUSE_QA
            let remember = !SemanticPlaybackQA.active
            #else
            let remember = true
            #endif
            if remember && !channelID.isEmpty {
                UserDefaults.standard.set(true, forKey: translateKey)
            }
            return enable()
        } catch {
            translationStartupDeadline = nil
            TVEFlightRecorder.shared.record("TRANSLATION", "activation_failed err=\(error.localizedDescription)")
            stopFeature(translating: true)
            needsSetup = true
            return false
        }
    }

    func restoreSelection() {
        if !translationFeatureEnabled { pendingRestoreTranslate = false }
        if !subtitlesFeatureEnabled { pendingRestoreEnabled = false }
        if pendingRestoreTranslate || pendingRestoreEnabled {
            let wantTranslate = pendingRestoreTranslate
            let wantEnabled = pendingRestoreEnabled
            pendingRestoreTranslate = false
            pendingRestoreEnabled = false
            standaloneRequested = wantEnabled
            if wantTranslate {
                startTranslation()
                if !translation.active && standaloneRequested {
                    let setupRequired = needsSetup
                    enable()
                    needsSetup = setupRequired
                }
                return
            }
            if wantEnabled {
                enable()
                return
            }
        }
        if enabled && binding == nil && (pendingLanguage == nil || engine == nil) { enable() }
        else { resumeSpeech() }
    }

    @discardableResult
    func enableSubtitles() -> Bool {
        guard subtitlesFeatureEnabled else { return false }
        standaloneRequested = true
        if !channelID.isEmpty {
            UserDefaults.standard.set(true, forKey: subtitlesKey)
        }
        return translation.active ? true : enable()
    }

    @discardableResult
    func enable() -> Bool {
        guard translation.active ? translationFeatureEnabled : subtitlesFeatureEnabled else { return false }
        enabled = true
        needsSetup = false
        missingSource = false
        speechModelDownloadFailed = false
        planPending = true
        if engine == nil && item == nil { turnOff(); missingSource = true; return false }
        discover()
        return loading == nil && applyPlan()
    }

    @discardableResult
    private func applyPlan() -> Bool {
        guard planPending, enabled, captionWorkAllowed else { return false }
        planPending = false
        if mode == 3 {
            recognizeScreen()
            return false
        }
        let speechOnly = mode == 2
        var input: [String: Any] = ["action": "captionPlan", "tracks": speechOnly ? [String]() : trackLanguages,
                                    "source": source, "bilingual": translationLayout == .bilingual]
        input["audio"] = audioLanguage
        input["target"] = translation.target
        let plan = try? bridge?.call(["kind": "translation", "input": input])
        let language = plan?.service_text ?? source
        let pinned = speechOnly ? nil : pinnedTrack.flatMap { names.firstIndex(of: $0) }
        if let index = pinned ?? plan?.caption_index,
           !(pinned == nil && mode == 0 && engine != nil && unusableEngineTracks.contains(index)) {
            let sameTimeline = engine == nil || (binding?["source_revision"] == descriptor?.revision &&
                                                 binding?["epoch"] == descriptor?.epoch)
            if selected != index || !custom || binding == nil || !sameTimeline { choose(index, custom: true) }
            if selected == index {
                cancelSpeechModelDownload()
                detected = trackLanguages.indices.contains(index) && pinned != nil ? trackLanguages[index] : language
                TVEFlightRecorder.shared.record("CAPTION", "plan route=track index=\(index) lang=\(detected) translating=\(translation.active)")
                if ocrCompanion { startCompanionOcr() }
                return false
            }
        }
        if engine != nil, mode != 1 {
            guard speechModelReady(language) else {
                TVEFlightRecorder.shared.record("CAPTION", "plan route=speech_model_pending lang=\(language)")
                return false
            }
            let tag = language == "zh" ? "zh-Hans" : language
            let recognition = SpeechCaptions.languages.contains(tag) ? tag : "auto"
            if translation.active && needsSpeechDelay() {
                // Automatic delay always prepares a new preview timeline. Only
                // a short, explicit manual delay may hold the current player.
                if !automaticSpeechDelay, manualSpeechDelay < 8_000,
                   let engine, engine.state == .playing {
                    let waitNs = UInt64(manualSpeechDelay) * 1_000_000
                    let deadline = clockNowNs() + waitNs
                    if engine.beginInPlaceTranslationHold(deadlineNs: deadline, minHoldNs: 0) {
                        TVEFlightRecorder.shared.record("TRANSLATION", "sync_hold_start lang=\(recognition) wait_ms=\(waitNs / 1_000_000) min_ms=0")
                        // Installing the new reader retires the old output and
                        // clears its hold. Arm the current hold only afterwards.
                        detected = recognition == "auto" ? "" : recognition
                        recognize(recognition)
                        inPlaceHoldTask?.cancel()
                        inPlaceTranslationHolding = true
                        inPlaceHoldTask = Task { [weak self] in
                            do { try await Task.sleep(for: .nanoseconds(waitNs)) } catch { return }
                            guard let self, !Task.isCancelled else { return }
                            self.clearInPlaceTranslationHold()
                        }
                        return true
                    }
                }
                let previous = pendingLanguage
                pendingLanguage = recognition
                if automaticSpeechDelay {
                    translationStartupDeadline = clockNowNs() + 5_000_000_000
                }
                if restartForCaptionDelay?(attempt) == true {
                    TVEFlightRecorder.shared.record("TRANSLATION", "sync_restart lang=\(recognition) auto=\(automaticSpeechDelay)")
                    return true
                }
                pendingLanguage = previous
                translationStartupDeadline = nil
            }
            if speech != nil && speechLanguage == recognition {
                if ocrCompanion { startCompanionOcr() }
                return false
            }
            detected = recognition == "auto" ? "" : recognition
            TVEFlightRecorder.shared.record("CAPTION", "plan route=speech lang=\(recognition) translating=\(translation.active)")
            recognize(recognition)
        } else {
            TVEFlightRecorder.shared.record("CAPTION", "plan route=missing_source mode=\(mode) tve=\(engine != nil) tracks=\(trackLanguages.count)")
            turnOff()
            missingSource = true
        }
        return false
    }

    func attach(_ item: AVPlayerItem, attempt: UInt64) {
        self.attempt = attempt
        self.item = item
    }

    func attach(_ engine: TVEnginePlayer, attempt: UInt64, agent: String) {
        self.engine = engine
        bindDiagnosticTiming()
        self.attempt = attempt
        self.agent = agent
    }

    func discover() {
        guard captionWorkAllowed else { return }
        if let engine {
            guard let raw = engine.subtitleSource(),
                  let result = try? bridge?.call(["kind": "subtitleOptions", "source": raw]),
                  let revision = result.caption_revision, let epoch = result.caption_epoch else {
                if engineSelection == nil { names = []; trackLanguages = []; descriptor = nil }
                return
            }
            descriptor = (raw, engine.sessionGeneration, revision, epoch)
            names = result.caption_names ?? []
            trackLanguages = result.caption_languages ?? []
            return
        }
        guard let item, loading == nil else { return }
        loading = Task { [weak self, weak item] in
            guard let item else { return }
            let group = try? await item.asset.loadMediaSelectionGroup(for: .legible)
            let audio = try? await item.asset.loadMediaSelectionGroup(for: .audible)
            guard !Task.isCancelled, let self, self.captionWorkAllowed, self.item === item else { return }
            self.loading = nil
            self.group = group
            self.audioLanguage = audio.flatMap { item.currentMediaSelection.selectedMediaOption(in: $0)?.extendedLanguageTag }
            self.trackLanguages = group?.options.map { $0.extendedLanguageTag ?? "und" } ?? []
            self.names = group?.options.map { $0.displayName } ?? []
            if let group, let active = item.currentMediaSelection.selectedMediaOption(in: group) {
                self.selected = group.options.firstIndex(of: active)
            } else { self.selected = nil }
            self.applyPlan()
        }
    }

    func choose(_ index: Int?, custom useText: Bool) {
        if index != nil && !captionWorkAllowed { return }
        if let engine {
            stopOutput()
            selected = nil
            guard let index, names.indices.contains(index), let descriptor, let bridge,
                  descriptor.session == engine.sessionGeneration,
                  descriptor.revision == engine.currentRenderClock().sourceRevision else { return }
            generation += 1
            selected = index
            custom = true
            let key = ["attempt": attempt, "session": descriptor.session, "source_revision": descriptor.revision,
                       "epoch": descriptor.epoch, "track": UInt64(index), "generation": generation]
            binding = key
            let reader = EngineCaptions(engine, core: bridge, worker: worker, key: key,
                                        source: descriptor.raw, agent: agent)
            engineSelection = reader
            translation.bind(key, core: bridge, worker: worker)
            reader.update = { [weak self] result in
                guard let self, self.binding == key else { return }
                self.display(result)
            }
            reader.invalidated = { [weak self] in
                guard let self, self.binding == key else { return }
                self.stopOutput()
                self.selected = nil
                self.names = []
                if self.enabled { self.turnOff(restoreLive: true); self.missingSource = true }
                self.descriptor = nil
            }
            reader.trackUnusable = { [weak self] reason in
                guard let self, self.binding == key else { return }
                TVEFlightRecorder.shared.record("CAPTION", "track_unusable index=\(index) reason=\(reason) mode=\(self.mode) pinned=\(self.pinnedTrack != nil)")
                self.unusableEngineTracks.insert(index)
                self.stopOutput()
                self.selected = nil
                if self.mode == 0 && self.pinnedTrack == nil && self.enabled && self.captionWorkAllowed {
                    self.planPending = true
                    _ = self.applyPlan()
                } else if self.enabled {
                    self.turnOff(restoreLive: true)
                    self.missingSource = true
                }
            }
            reader.poll()
            return
        }
        guard let item, let group else { return }
        if let index, !group.options.indices.contains(index) { return }
        stopOutput()
        selected = index
        let option = index.map { group.options[$0] }
        if let index, useText, let bridge {
            generation += 1
            let token = generation
            let key = ["attempt": attempt, "session": attempt, "source_revision": 0, "epoch": 0,
                       "track": UInt64(index), "generation": generation]
            binding = key
            custom = true
            worker.async {
                _ = try? bridge.call(["kind": "subtitles", "input": ["binding": key, "action": "bind"]])
            }
            translation.bind(key, core: bridge, worker: worker)
            let sink = TextOutput { [weak self] text in
                guard let self, self.generation == token, self.custom else { return }
                self.receive(text)
            }
            let output = AVPlayerItemLegibleOutput()
            output.suppressesPlayerRendering = true
            output.advanceIntervalForDelegateInvocation = 0
            output.setDelegate(sink, queue: .main)
            self.output = output
            self.sink = sink
            item.add(output)
        }
        item.select(option, in: group)
    }

    private func receive(_ text: String) {
        guard binding != nil else { return }
        callback += 1
        lastText = text.utf8.count <= 4096 ? text : ""
        nativeCueStartedAt = lastText.isEmpty ? nil : .now
        CaptionDiagnostics.shared.record("source_track_cue", [
            "callback": String(callback), "text": lastText
        ])
        translation.cancel()
        display(nil)
        repaintSnapshot()
    }

    private func submitLatest() {
        guard engineSelection == nil, speech == nil, let binding, let bridge, let index = selected, let group,
              group.options.indices.contains(index) else { return }
        processing = true
        let number = sequence
        let origin = callback
        let language = group.options[index].extendedLanguageTag ?? "und"
        let bounded = lastText
        worker.async { [weak self] in
            let input: [String: Any] = ["action": "snapshot", "binding": binding, "sequence": number, "callback": origin,
                "primary": ["language": language, "text": bounded]]
            let result = try? bridge.call(["kind": "subtitles", "input": input])
            Task { @MainActor in
                guard let self else { return }
                self.processing = false
                guard self.sequence == number else { self.submitLatest(); return }
                guard self.binding == binding else { return }
                self.display(result)
            }
        }
    }

    func suspend() {
        if diagnosticRunning { finishDiagnostics() }
        planPending = false
        if pendingLanguage != nil || speech != nil || screen != nil || engineSelection != nil { stopOutput(); selected = nil }
        else if custom { receive("") }
    }

    func stopOutput() {
        shownTranslation = nil
        shownSpeechStart = nil
        presentationCue = nil
        measuredCue = nil
        presentationProbe.cancel()
        translation.unbind()
        reservesTranslation = false
        cancelRecovery()
        speech?.stop()
        speech = nil
        screen?.stop()
        screen = nil
        stopCompanionOcr()
        dismissSnapshotBubbles()
        speechLanguage = nil
        speechFailed = false
        speechModelDownloadFailed = false
        engineSelection?.stop()
        engineSelection = nil
        if let output {
            output.setDelegate(nil, queue: nil)
            item?.remove(output)
        }
        if let binding, let bridge {
            worker.async {
                _ = try? bridge.call(["kind": "subtitles", "input": ["binding": binding, "action": "close"]])
            }
        }
        binding = nil
        custom = false
        sink = nil
        output = nil
        lastText = ""
        nativeCueStartedAt = nil
        rows = []
    }

    func detach(recovering: Bool = false) {
        clearInPlaceTranslationHold()
        let language = recovering ? pendingLanguage ?? speechLanguage : nil
        if !recovering { unusableEngineTracks.removeAll() }
        planPending = false
        trackLanguages = []
        audioLanguage = nil
        detected = ""
        loading?.cancel()
        loading = nil
        stopOutput()
        pendingLanguage = language
        selected = nil
        names = []
        group = nil
        item = nil
        engine?.onCaptionTiming = nil
        engine = nil
        agent = ""
        descriptor = nil
    }
}
