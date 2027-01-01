import SwiftUI

// MARK: - Unified Bottom-Left Playback HUD (No-Chrome + Dual Soft Shadow)

enum HUDLaunchMode: Equatable {
    case coldStart
    case channelSwitch
    case translation
    case channelThenTranslation
    case coldStartThenTranslation

    var isTranslation: Bool { self == .translation || completedChannelSteps > 0 }
    var completedChannelSteps: Int {
        switch self {
        case .coldStartThenTranslation: Self.coldStart.totalSteps
        case .channelThenTranslation: Self.channelSwitch.totalSteps
        default: 0
        }
    }

    var totalSteps: Int {
        switch self {
        case .coldStart: 3
        case .channelSwitch: 2
        case .translation: 2
        case .channelThenTranslation, .coldStartThenTranslation: completedChannelSteps + Self.translation.totalSteps
        }
    }
}

enum HUDLoadStage: Equatable {
    case preparingCatalog
    case preparingSpeechModel
    case connecting
    case decoding
    case buffering
    case preparingCache
    case waitingForSubtitles
    case preparingDelay
    case waitingForPicture

    func stepIndex(for mode: HUDLaunchMode) -> Int {
        if self == .preparingSpeechModel { return 1 }
        if mode.isTranslation {
            return mode.completedChannelSteps + (self == .preparingCache ? 1 : 2)
        }
        return switch (mode, self) {
        case (.coldStart, .preparingCatalog): 1
        case (.coldStart, .connecting):       2
        case (.coldStart, .decoding), (.coldStart, .buffering): 3
        case (.channelSwitch, .connecting):   1
        case (.channelSwitch, .decoding), (.channelSwitch, .buffering): 2
        default: 1
        }
    }

    var localizedTitle: String {
        let key: String
        switch self {
        case .preparingCatalog: key = "Loading"
        case .preparingSpeechModel: key = "playback.preparing_speech_model"
        case .connecting:       key = PlaybackSession.Activity.opening.rawValue
        case .decoding:         key = PlaybackSession.Activity.decoding.rawValue
        case .buffering:        key = PlaybackSession.Activity.buffering.rawValue
        case .preparingCache:       key = "playback.prepareCache"
        case .waitingForSubtitles:  key = "playback.waitForSubtitles"
        case .preparingDelay:       key = "Prepare delayed playback"
        case .waitingForPicture:   key = "Wait for audio and video"
        }
        return NSLocalizedString(key, bundle: InterfaceLanguage.bundle, comment: "")
    }
}

struct HUDProgramInfo: Equatable {
    let title: String
}

enum HUDPhase: Equatable {
    case hidden
    case loading(
        mode: HUDLaunchMode,
        stage: HUDLoadStage,
        elapsed: Double,
        engineName: String,
        retryHint: String?,
        isSlow: Bool,
        offline: Bool,
        program: HUDProgramInfo?
    )
    case showingProgram(HUDProgramInfo)
    case notice(String)
    case failed(
        mode: HUDLaunchMode,
        stage: HUDLoadStage,
        title: String,
        detail: String
    )
}

@MainActor
@Observable
final class PlaybackHUDViewModel {
    private(set) var phase: HUDPhase = .hidden

    private let antiFlickerMs: UInt64 = 180
    private let translationGraceMs: UInt64 = 10_000

    var isShowingLoading: Bool {
        if case .loading = phase { return true }
        return false
    }
    private let slowThresholdMs: UInt64 = 2_800
    private let programStay: Duration = .seconds(3)
    private var programDeadline: ContinuousClock.Instant?

    private var mode: HUDLaunchMode = .channelSwitch
    private var stage: HUDLoadStage = .connecting
    private var engineName: String = "TVEngine"
    private var program: HUDProgramInfo?
    private var retryHint: String?
    private var isSlow = false
    private var offline = false
    private var isProgressVisible = false
    private var sessionActive = false
    private var startTime: TimeInterval = 0

    @ObservationIgnored private var showDelayTask: Task<Void, Never>?
    @ObservationIgnored private var elapsedTask: Task<Void, Never>?
    @ObservationIgnored private var slowTask: Task<Void, Never>?
    @ObservationIgnored private var transitionTask: Task<Void, Never>?
    @ObservationIgnored private var translationPollTask: Task<Void, Never>?

    func setOffline(_ disconnected: Bool) {
        guard offline != disconnected else { return }
        offline = disconnected
        if case .loading = phase { publishLoading() }
    }

    func beginSession(
        mode: HUDLaunchMode,
        engineName: String,
        program: HUDProgramInfo? = nil,
        immediate: Bool = false
    ) {
        cancelAllTasks()
        programDeadline = nil
        self.mode = mode
        self.engineName = engineName
        self.program = program
        self.stage = Self.initialStage(for: mode)
        self.retryHint = nil
        self.isSlow = false
        self.sessionActive = true
        self.startTime = ProcessInfo.processInfo.systemUptime

        if immediate {
            self.isProgressVisible = true
            publishLoading()
            startElapsedLoop()
            restartSlowTimer()
            return
        }
        self.isProgressVisible = false
        phase = .hidden
        showDelayTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: (self?.antiFlickerMs ?? 180) * 1_000_000)
            guard !Task.isCancelled, let self, self.sessionActive else { return }
            self.isProgressVisible = true
            self.publishLoading()
            self.startElapsedLoop()
            self.restartSlowTimer()
        }
    }

    func prepareCatalogue(engineName: String) {
        guard !sessionActive else { return }
        if case .failed = phase { return }
        if case .notice = phase { return }
        beginSession(mode: .coldStart, engineName: engineName, immediate: true)
    }

    func beginChannel(mode next: HUDLaunchMode, engineName: String, program: HUDProgramInfo?) {
        if sessionActive && mode == .coldStart && stage == .preparingCatalog {
            self.program = program
            updateStage(.connecting, mode: next, engineName: engineName)
        } else {
            beginSession(mode: next, engineName: engineName, program: program)
        }
    }

    func enterSpeechModelWait(modelName: String?, engineName: String) {
        let label = (modelName?.isEmpty == false) ? modelName! : engineName
        let alreadyWaiting = sessionActive && stage == .preparingSpeechModel
        self.engineName = label
        if !alreadyWaiting {
            cancelAllTasks()
            programDeadline = nil
            mode = .translation
            stage = .preparingSpeechModel
            retryHint = nil
            isSlow = false
            sessionActive = true
            isProgressVisible = true
            startTime = ProcessInfo.processInfo.systemUptime
            startElapsedLoop()
        }
        publishLoading()
    }

    func enterTranslationMode(captions: SourceCaptions, engineName: String, followsChannelLoad: Bool) {
        let cold = mode == .coldStart || mode == .coldStartThenTranslation
        let nextMode: HUDLaunchMode = followsChannelLoad
            ? (cold ? .coldStartThenTranslation : .channelThenTranslation) : .translation
        let alreadyTranslating = sessionActive && mode == nextMode
        self.engineName = engineName
        if !alreadyTranslating {
            mode = nextMode
            let continuesChannelLoad = followsChannelLoad && programDeadline != nil
            programDeadline = nil
            transitionTask?.cancel()
            transitionTask = nil
            stage = .preparingCache
            retryHint = nil
            isSlow = false
            if !sessionActive && !continuesChannelLoad { startTime = ProcessInfo.processInfo.systemUptime }
            sessionActive = true
            if !followsChannelLoad && !isProgressVisible {
                // Current-channel translation: keep the frozen blurred frame without a loading screen
                // for up to 10 seconds so fast local/LAN speech translation appears seamlessly.
                showDelayTask?.cancel()
                phase = .hidden
                showDelayTask = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: (self?.translationGraceMs ?? 10_000) * 1_000_000)
                    guard !Task.isCancelled, let self, self.sessionActive else { return }
                    self.isProgressVisible = true
                    self.publishLoading()
                    self.startElapsedLoop()
                    self.restartSlowTimer()
                }
            } else {
                if !isProgressVisible {
                    showDelayTask?.cancel(); showDelayTask = nil
                    isProgressVisible = true
                    startElapsedLoop()
                }
                restartSlowTimer()
                publishLoading()
            }
        }
        if translationPollTask == nil { startTranslationPolling(captions: captions) }
    }

    func updateStage(_ stage: HUDLoadStage, mode: HUDLaunchMode, engineName: String) {
        updateProgress(stage, mode: mode, engineName: engineName, hint: nil)
    }

    func updateRetry(hint: String, mode: HUDLaunchMode, engineName: String) {
        updateProgress(.connecting, mode: mode, engineName: engineName, hint: hint)
    }

    private func updateProgress(_ next: HUDLoadStage, mode nextMode: HUDLaunchMode, engineName: String, hint: String?) {
        self.engineName = engineName
        if !sessionActive { beginSession(mode: nextMode, engineName: engineName, program: program) }
        if mode.isTranslation {
            translationPollTask?.cancel()
            translationPollTask = nil
            mode = nextMode
        }
        if next != stage || hint != retryHint {
            stage = next
            retryHint = hint
            isSlow = false
            if isProgressVisible { restartSlowTimer() }
        }
        if isProgressVisible { publishLoading() }
    }

    func updateProgram(_ newProgram: HUDProgramInfo?) {
        guard program != newProgram else { return }
        program = newProgram
        if case .loading = phase { publishLoading() }
        if let programDeadline, ContinuousClock.now < programDeadline {
            phase = newProgram.map(HUDPhase.showingProgram) ?? .hidden
        }
    }

    func onFirstFrameRendered() {
        guard sessionActive else { return }
        cancelAllTasks()
        sessionActive = false
        isProgressVisible = false

        let deadline = ContinuousClock.now + programStay
        programDeadline = deadline
        phase = program.map(HUDPhase.showingProgram) ?? .hidden
        transitionTask = Task { [weak self] in
            do { try await ContinuousClock().sleep(until: deadline, tolerance: .zero) } catch { return }
            guard let self, self.programDeadline == deadline, !Task.isCancelled else { return }
            self.programDeadline = nil
            self.phase = .hidden
        }
    }

    func showNotice(_ message: String) {
        dismiss()
        phase = .notice(message)
    }

    func onFailure(_ failure: PlaybackSession.Failure) {
        let attempts = failure.attempts
        if attempts == nil && (failure.reason == "playback_fail_ended" || failure.reason == "playback_fail_unknown") {
            showNotice(failure.message)
            return
        }
        cancelAllTasks()
        programDeadline = nil
        sessionActive = false
        isProgressVisible = true
        let title = attempts == nil
            ? NSLocalizedString("playback_failure_title", bundle: InterfaceLanguage.bundle, comment: "")
            : failure.message
        phase = .failed(mode: mode, stage: stage, title: title, detail: attempts ?? failure.message)
    }

    func dismiss() {
        cancelAllTasks()
        programDeadline = nil
        sessionActive = false
        isProgressVisible = false
        phase = .hidden
    }

    private static func initialStage(for mode: HUDLaunchMode) -> HUDLoadStage {
        switch mode {
        case .coldStart: .preparingCatalog
        case .channelSwitch: .connecting
        case .translation, .channelThenTranslation, .coldStartThenTranslation: .preparingCache
        }
    }

    private func startTranslationPolling(captions: SourceCaptions) {
        translationPollTask = Task { [weak self] in
            while !Task.isCancelled {
                if let self, self.sessionActive, self.mode.isTranslation {
                    if let timing = captions.translationTiming() {
                        let nextStage: HUDLoadStage = if !timing.hasAudio {
                            .preparingCache
                        } else if !timing.subtitlesReady {
                            .waitingForSubtitles
                        } else {
                            .waitingForPicture
                        }
                        if nextStage != self.stage {
                            self.stage = nextStage
                            if self.isProgressVisible { self.publishLoading() }
                        }
                    }
                } else {
                    return
                }
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            }
        }
    }

    private func publishLoading() {
        let elapsed = max(0, ProcessInfo.processInfo.systemUptime - startTime)
        phase = .loading(
            mode: mode,
            stage: stage,
            elapsed: elapsed,
            engineName: engineName,
            retryHint: retryHint,
            isSlow: isSlow,
            offline: offline,
            program: program
        )
    }

    private func startElapsedLoop() {
        elapsedTask?.cancel()
        elapsedTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 200_000_000)
                guard !Task.isCancelled, let self else { break }
                if case .loading = self.phase {
                    self.publishLoading()
                } else {
                    break
                }
            }
        }
    }

    private func restartSlowTimer() {
        slowTask?.cancel()
        slowTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: (self?.slowThresholdMs ?? 2_800) * 1_000_000)
            guard !Task.isCancelled, let self else { return }
            if case .loading = self.phase {
                self.isSlow = true
                self.publishLoading()
            }
        }
    }

    private func cancelAllTasks() {
        showDelayTask?.cancel(); showDelayTask = nil
        elapsedTask?.cancel(); elapsedTask = nil
        slowTask?.cancel(); slowTask = nil
        transitionTask?.cancel(); transitionTask = nil
        translationPollTask?.cancel(); translationPollTask = nil
    }
}

// MARK: - Dual Soft Shadow (No-Chrome Core)

private struct DualSoftShadowModifier: ViewModifier {
    func body(content: Content) -> some View {
        content
            .shadow(color: .black.opacity(0.88), radius: 1.5, x: 0, y: 1)
            .shadow(color: .black.opacity(0.55), radius: 10, x: 0, y: 2)
    }
}

extension View {
    func dualSoftShadow() -> some View {
        modifier(DualSoftShadowModifier())
    }
}

// MARK: - Top-Right Channel Badge (Frameless)

struct TopRightChannelBadge: View {
    let channelName: String

    var body: some View {
        let title = channelName.replacingOccurrences(of: #"(?i)^ch\s*[0-9]+\s*[·•:：–—-]\s*"#,
                                                     with: "", options: .regularExpression)
        Text(verbatim: title.isEmpty ? channelName : title)
            .font(.system(size: 54, weight: .bold))
            .foregroundStyle(.white)
            .lineLimit(1)
            .truncationMode(.tail)
            .dualSoftShadow()
        .frame(maxWidth: 780, alignment: .trailing)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

// MARK: - Bottom-Left Seamless Handoff HUD

struct BottomLeftHUDView: View {
    let viewModel: PlaybackHUDViewModel
    var alignRight: Bool = false
    var onSkipSpeechModelWait: (() -> Void)? = nil
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private let barTotalWidth: CGFloat = 640
    private let barHeight: CGFloat = 8
    private let segmentGap: CGFloat = 8
    private let amberColor = Color(red: 251 / 255, green: 191 / 255, blue: 36 / 255)

    private var isWaitingForSpeechModel: Bool {
        if case let .loading(_, stage, _, _, _, _, _, _) = viewModel.phase {
            return stage == .preparingSpeechModel
        }
        return false
    }

    private var phaseKey: Int {
        switch viewModel.phase {
        case .hidden: 0
        case .loading: 1
        case .showingProgram: 2
        case .failed: 3
        case .notice: 4
        }
    }

    var body: some View {
        VStack {
            Spacer()
            HStack {
                if alignRight { Spacer() }
                content
                    .frame(width: barTotalWidth, alignment: alignRight ? .trailing : .leading)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: phaseKey)
                if !alignRight { Spacer() }
            }
        }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: alignRight)
        .allowsHitTesting(isWaitingForSpeechModel && onSkipSpeechModelWait != nil)
        .accessibilityElement(children: isWaitingForSpeechModel ? .contain : .combine)
        .accessibilityIdentifier("playback.signal")
    }

    @ViewBuilder
    private var content: some View {
        switch viewModel.phase {
        case .hidden:
            EmptyView()

        case let .loading(mode, stage, elapsed, engineName, retryHint, isSlow, offline, program):
            let currentStep = stage.stepIndex(for: mode)
            let totalSteps = mode.totalSteps
            let primaryTitle = stage == .preparingSpeechModel
                ? stage.localizedTitle
                : (retryHint ?? program?.title ?? stage.localizedTitle)
            let elapsedStr = String(format: "%.1fs", locale: InterfaceLanguage.presentationLocale, elapsed)
            let progress = "\(currentStep)/\(totalSteps) · \(elapsedStr)"
            let secondary: String = {
                if stage == .preparingSpeechModel {
                    return "\(engineName) \u{00B7} \(elapsedStr)"
                }
                if offline {
                    return NSLocalizedString("The device is offline", bundle: InterfaceLanguage.bundle, comment: "") + " · \(elapsedStr)"
                }
                if retryHint != nil {
                    return "\(engineName) · \(elapsedStr)"
                }
                if isSlow && stage == .connecting {
                    return NSLocalizedString("Still waiting for the live source", bundle: InterfaceLanguage.bundle, comment: "") + " · \(progress)"
                }
                if program != nil { return "\(stage.localizedTitle) · \(progress)" }
                return "\(engineName) · \(progress)"
            }()

            VStack(alignment: alignRight ? .trailing : .leading, spacing: 12) {
                Text(verbatim: primaryTitle)
                    .font(.system(size: 52, weight: .bold))
                    .foregroundStyle(.white)
                    .multilineTextAlignment(alignRight ? .trailing : .leading)
                    .lineLimit(retryHint == nil ? 1 : 2)
                    .minimumScaleFactor(retryHint == nil ? 1 : 0.74)
                    .truncationMode(.tail)
                    .dualSoftShadow()

                HStack(spacing: 14) {
                    ThinSpinnerArc()
                        .frame(width: 28, height: 28)
                        .dualSoftShadow()

                    Text(verbatim: secondary)
                        .font(.system(size: 34, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(.white)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .dualSoftShadow()
                }

                SegmentedTaskBar(
                    totalSteps: totalSteps,
                    activeStep: currentStep,
                    activeColor: .white,
                    gap: segmentGap,
                    height: barHeight
                )
                .padding(.top, 4)

                if stage == .preparingSpeechModel, let onSkip = onSkipSpeechModelWait {
                    Text(verbatim: NSLocalizedString("playback.skip_model_wait_hint",
                                                     bundle: InterfaceLanguage.bundle, comment: ""))
                        .font(.system(size: 24, weight: .regular))
                        .foregroundStyle(.white.opacity(0.82))
                        .lineLimit(2)
                        .dualSoftShadow()
                        .padding(.top, 6)

                    Button(action: onSkip) {
                        Text(verbatim: NSLocalizedString("playback.skip_model_wait",
                                                         bundle: InterfaceLanguage.bundle, comment: ""))
                            .font(.system(size: 28, weight: .semibold))
                            .padding(.horizontal, 26)
                            .padding(.vertical, 14)
                    }
                    .buttonStyle(.borderedProminent)
                    .padding(.top, 6)
                }
            }
            .transition(.opacity)

        case let .showingProgram(info):
            Text(verbatim: info.title)
                .font(.system(size: 52, weight: .bold))
                .foregroundStyle(.white)
                .lineLimit(1)
                .truncationMode(.tail)
                .dualSoftShadow()
                .transition(.opacity)

        case let .notice(message):
            Text(verbatim: message)
                .font(.system(size: 52, weight: .bold))
                .foregroundStyle(.white)
                .lineLimit(2)
                .minimumScaleFactor(0.75)
                .dualSoftShadow()
                .transition(.opacity)

        case let .failed(mode, stage, title, detail):
            let currentStep = stage.stepIndex(for: mode)
            VStack(alignment: alignRight ? .trailing : .leading, spacing: 12) {
                Text(verbatim: title)
                    .font(.system(size: 52, weight: .bold))
                    .foregroundStyle(.white)
                    .multilineTextAlignment(alignRight ? .trailing : .leading)
                    .lineLimit(2)
                    .minimumScaleFactor(0.7)
                    .truncationMode(.tail)
                    .dualSoftShadow()

                Text(verbatim: detail)
                    .font(.system(size: 34, weight: .medium))
                    .foregroundStyle(amberColor)
                    .multilineTextAlignment(alignRight ? .trailing : .leading)
                    .lineLimit(2)
                    .minimumScaleFactor(0.75)
                    .truncationMode(.tail)
                    .dualSoftShadow()

                SegmentedTaskBar(
                    totalSteps: mode.totalSteps,
                    activeStep: currentStep,
                    activeColor: amberColor,
                    gap: segmentGap,
                    height: barHeight
                )
                .padding(.top, 4)
            }
            .transition(.opacity)
        }
    }
}

private struct ThinSpinnerArc: View {
    @State private var isSpinning = false

    var body: some View {
        Circle()
            .trim(from: 0, to: 0.72)
            .stroke(.white, style: StrokeStyle(lineWidth: 2.8, lineCap: .round))
            .rotationEffect(.degrees(isSpinning ? 360 : 0))
            .onAppear {
                withAnimation(.linear(duration: 0.85).repeatForever(autoreverses: false)) {
                    isSpinning = true
                }
            }
            .onDisappear { isSpinning = false }
    }
}

private struct SegmentedTaskBar: View {
    let totalSteps: Int
    let activeStep: Int
    let activeColor: Color
    let gap: CGFloat
    let height: CGFloat

    var body: some View {
        HStack(spacing: gap) {
            ForEach(1...totalSteps, id: \.self) { index in
                RoundedRectangle(cornerRadius: height / 2, style: .continuous)
                    .fill(index < activeStep ? .white
                          : index == activeStep ? activeColor.opacity(0.65) : .white.opacity(0.3))
                    .dualSoftShadow()
                .frame(height: height)
            }
        }
    }
}
