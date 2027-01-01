import SwiftUI
import TVEngineKit

struct LiveView: View {
    @State private var pendingShelf: URL?
    @State private var started = false
    @State private var coldStart = true
    @State private var attemptedStartupCue = false
    @AppStorage("translation.snapshotPlay") private var snapshotPlay = false
    @AppStorage("startupSound") private var startupSound = StartupCue.enabledByDefault
    @State private var revealingVideo = false
    @State private var showPlaybackSignal = false
    @State private var zapTransitionActive = false
    @State private var waitingForSignalFade = false
    @State private var showChannelEntry = false
    @State private var channelEntryProgramme: ChannelGuide.Row?
    @State private var channelEntryProgrammeID: String?
    @State private var playbackHUD = PlaybackHUDViewModel()
    @State private var hudHasRenderedOnce = false
    @State private var restoreMenu = false
    @State private var suspendedLiveID: String?
    @State private var pendingPanel: LivePanel?
    @State private var pendingStep: Int?
    private var loading: Bool { model.startup == .opening }
    @State var navigation = LiveNavigation()
    @AppStorage("navFrequent") private var navFrequent = false
    @AppStorage("navFavorites") private var navFavorites = false
    @AppStorage("channelMenuColumns") private var navColumns = "auto"

    private var watchedChannel: String? {
        guard navFrequent, navColumns != "1", model.channelNavigationEnabled,
              scenePhase == .active, model.status == .playing, model.playbackActivity == nil,
              let id = model.resumableLiveID else { return nil }
        return model.selection?.canonical_id ?? id
    }

    private func navigationDirectory() -> ChannelDirectory {
        var result = model.directory
        guard navColumns != "1", model.channelNavigationEnabled, navFrequent || navFavorites else { return result }
        let frequent = navFrequent ? (try? model.request(["kind": "frequentChannels"]).frequent_channels) ?? [] : []
        result.prependPersonal(frequent: navFrequent ? frequent : nil,
                               favorites: navFavorites ? model.personal.favorites : nil)
        return result
    }

    @State private var directorySnapshot: ChannelDirectory?
    @State private var openedOnRawChannel = false
    @State private var playbackMenuInput: UInt64 = 0
    let model: LibraryModel
    let launch: LaunchContext
    private var panel: LivePanel? { navigation.panel }
    private var playbackMenuIdle: PlaybackMenuIdle? {
        guard scenePhase == .active, navigation.needsSelection, let panel else { return nil }
        switch panel {
        case .status, .channelInfo, .enginePicker, .audioChannelPicker, .subtitlePicker, .translationPicker, .playbackSources, .channelGuide:
            return PlaybackMenuIdle(panel: panel, input: playbackMenuInput)
        default:
            return nil
        }
    }

    private struct PlaybackMenuIdle: Equatable {
        let panel: LivePanel
        let input: UInt64
        var duration: Duration { .seconds(panel == .status ? 10 : 20) }
    }

    @State var remembered: [ChannelDirectory.Mode: String] = [:]
    @AppStorage(InterfaceLanguage.key) private var language = InterfaceLanguage.system
    @AppStorage(InterfaceLanguage.regionKey) private var region = ""
    @AppStorage("onboarding.liveHintShown") private var liveHintShown = false
    @AppStorage("interfaceSize") private var interfaceSize = TVInterfaceSize.automatic
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var showWelcomeCard = false
    @State private var showLiveHint = false
    @State private var displayedSettingsPanel: LivePanel?
    @State private var animateSettingsDetailSwap = false
    @State private var showingImportPanel = false
    @State private var showingDiagnosticLogExport = false
    private struct FocusTrigger: Equatable {
        let panel: LivePanel?
        let active: Bool
    }
    @FocusState private var liveFocused: Bool
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var colorScheme
    #if DEBUG
    @State private var didStartVerification = false
    #endif

    private var activeSettingsRoot: LivePanel? { panel?.settingsRoot }

    private var showsSettingsSplit: Bool {
        panel == .settings || activeSettingsRoot != nil
    }

    private var holdZapTransition: Bool {
        if case .failed = model.status { return false }
        if model.status == .completed { return false }
        return zapTransitionActive && !showPlaybackSignal && model.selection != nil
    }

    private var briefPlaybackInterruption: Bool {
        guard model.status == .playing, !showPlaybackSignal, let activity = model.playbackActivity else { return false }
        return activity == .buffering || activity == .reconnecting || activity == .retrying
    }

    private var blursVideoStage: Bool {
        panel == nil && (model.playbackActivity == .captionDelay || briefPlaybackInterruption)
    }

    private var holdingCurrentChannelTranslation: Bool {
        model.playbackActivity == .captionDelay && !model.captionDelayFollowsChannelLoad && !showPlaybackSignal
    }

    private var needsSignal: Bool {
        if holdZapTransition { return false }
        if holdingCurrentChannelTranslation && !playbackHUD.isShowingLoading { return false }
        return model.status != .playing || showPlaybackSignal
    }

    private var channelEntryHasPicture: Bool {
        model.status == .playing && model.playbackActivity == nil && !needsSignal && !coldStart
    }

    private struct ChannelEntryRequest: Equatable {
        let id: String
        let playing: Bool
    }

    private var isChannelDirectoryOpen: Bool {
        panel == .channels || panel == .raw
    }

    private var channelEntryRequest: ChannelEntryRequest? {
        guard showChannelEntry, panel == nil || isChannelDirectoryOpen, scenePhase == .active, let channel = model.selection else { return nil }
        return ChannelEntryRequest(id: channel.canonical_id ?? channel.id, playing: channelEntryHasPicture)
    }

    private struct PlaybackGuideRequest: Equatable {
        let channelID: String
        let catalogRevision: UInt64
        let guideRevision: Int
        let timeRevision: Int
    }

    @State private var guideTimeRevision = 0

    private var playbackGuideRequest: PlaybackGuideRequest? {
        guard scenePhase == .active, let channel = model.selection else { return nil }
        return PlaybackGuideRequest(channelID: channel.canonical_id ?? channel.id,
                                    catalogRevision: model.channelRevision,
                                    guideRevision: model.playbackGuideRevision, timeRevision: guideTimeRevision)
    }

    private var guideGroupRequest: GuideGroupInputs? {
        guard scenePhase == .active, showsSettingsSplit || model.status == .playing else { return nil }
        return model.guideGroupInput
    }

    private var liveStage: some View {
        ZStack(alignment: .leading) {
            Group {
                if model.activeEngine == .tvEngine {
                    EngineSurface(media: model.media)
                } else {
                    PlayerSurface(player: model.media.player)
                }
            }
            .modifier(ConditionalVideoBlurModifier(active: blursVideoStage))
            .disabled(true)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .ignoresSafeArea()

            if holdZapTransition || blursVideoStage {
                Color.black.opacity(blursVideoStage ? 0.18 : 0.20)
                    .ignoresSafeArea()
                    .allowsHitTesting(false)
                    .transition(.opacity)
            }
            if needsSignal { LiveSignalBackground() }
            CaptionOverlay(captions: model.media.captions, lifted: panel != nil)

            if panel == nil {
                LiveRemote(active: scenePhase == .active && panel == nil) { destination in
                    guard panel == nil, scenePhase == .active else { return }
                    openWhenReady(destination)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .focused($liveFocused)
                .onPlayPauseCommand(perform: snapshotPlay && model.media.captions.translationFeatureEnabled
                    && scenePhase == .active && model.selection != nil && !showChannelEntry ? {
                    let captions = model.media.captions
                    if captions.hasSnapshotBubbles { captions.dismissSnapshotBubbles() }
                    else { captions.translateCurrentScreen() }
                } : nil)
                .onExitCommand(perform: model.playbackActivity == .preparingSpeechModel ? {
                    model.skipSpeechModelWait()
                } : (model.media.captions.hasSnapshotBubbles ? {
                    model.media.captions.dismissSnapshotBubbles()
                } : nil))
                .onMoveCommand { direction in
                    if showChannelEntry { hideChannelEntry() }
                    model.schedule.input()
                    switch direction {
                    case .left:
                        if model.channelNavigationEnabled { openWhenReady(.channels) }
                    case .right: openWhenReady(.programmes)
                    case .up: stepWhenReady(-1)
                    case .down: stepWhenReady(1)
                    default: break
                    }
                    if showLiveHint { showLiveHint = false }
                }
                if coldStart && !launch.external {
                    ColdStartView(active: scenePhase == .active, reduceMotion: reduceMotion,
                                  revealingVideo: revealingVideo) {
                        if !revealingVideo { coldStart = false }
                    }
                        .ignoresSafeArea()
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                        .opacity(revealingVideo ? 0 : 1)
                        .task(id: scenePhase == .active && !revealingVideo && startupSound) {
                            guard scenePhase == .active, !revealingVideo, startupSound,
                                  !attemptedStartupCue, model.status != .playing else { return }
                            attemptedStartupCue = true
                            // Allow the first audio route to warm up during the slow
                            // opening of the zoom, but never play a late switch click.
                            await StartupCue().play(before: .now + .milliseconds(400))
                        }
                }
            }

            interfaceLayer
                .modifier(TVInterfaceScale(scale: interfaceSize.resolvedScale(for: dynamicTypeSize)))
        }
    }

    private var interfaceLayer: some View {
        ZStack(alignment: .leading) {
            Group {
                if panel == nil && (!coldStart || launch.external) {
                    if showWelcomeCard && model.sources.isEmpty && model.selection == nil {
                        WelcomeOnboardingCard(
                            onScanImport: {
                                showWelcomeCard = false
                                openPanel(.settings)
                                openPanel(.channelSettings)
                                openPanel(.sources)
                                showingImportPanel = true
                            },
                            onAddSource: {
                                showWelcomeCard = false
                                showingImportPanel = false
                                openPanel(.settings)
                                openPanel(.channelSettings)
                                openPanel(.sources)
                            },
                            onExit: {
                                showWelcomeCard = false
                                openPanel(.settings)
                            }
                        )
                        .transition(.opacity.combined(with: .scale(scale: 0.96)))
                    } else if needsSignal && !loading && model.playbackActivity == nil, case .idle = model.status {
                        ambientStatus
                            .tvScreenAligned()
                            .transition(.opacity)
                    }
                    if showLiveHint {
                        LiveHintBanner(isPresented: $showLiveHint)
                            .tvScreenAligned()
                    }
                }
            }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.16), value: coldStart)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.18), value: showChannelEntry)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: showWelcomeCard)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.25), value: showLiveHint)
            .onChange(of: model.status) { _, next in
                if case .playing = next, !liveHintShown {
                    liveHintShown = true
                    showLiveHint = true
                }
            }

            if showsMenuBackdrop {
                AppTheme.menuScrim(for: colorScheme)
                    .ignoresSafeArea()
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                    .transition(.opacity)
            }

            if (panel == nil || isChannelDirectoryOpen) && (!coldStart || launch.external) {
                if let channel = model.selection,
                   (showChannelEntry || needsSignal || model.playbackActivity == .captionDelay) {
                    TopRightChannelBadge(channelName: channel.displayName)
                        .tvScreenAligned()
                        .transition(.opacity)
                }
                if !(showWelcomeCard && model.sources.isEmpty && model.selection == nil) {
                    BottomLeftHUDView(viewModel: playbackHUD,
                                      alignRight: isChannelDirectoryOpen,
                                      onSkipSpeechModelWait: isChannelDirectoryOpen ? nil : { model.skipSpeechModelWait() })
                        .tvScreenAligned()
                }
            }

            overlay
                .disabled(showingImportPanel || showingDiagnosticLogExport)

            LiveImportTransferOverlay(
                model: model,
                showingImportPanel: $showingImportPanel,
                showingDiagnosticLogExport: $showingDiagnosticLogExport
            )

            if let bannerKey = model.speechModelNoticeKey ?? model.notice, !bannerKey.isEmpty {
                VStack {
                    Text(verbatim: NSLocalizedString(bannerKey, bundle: InterfaceLanguage.bundle, comment: ""))
                        .font(.system(size: 24, weight: .semibold))
                        .foregroundStyle(.white.opacity(0.96))
                        .shadow(color: .black.opacity(0.45), radius: 2, y: 1)
                        .lineLimit(2)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 28)
                        .padding(.vertical, 13)
                        .background(.ultraThinMaterial, in: Capsule())
                        .background(Color.black.opacity(0.32), in: Capsule())
                        .overlay(Capsule().strokeBorder(Color.white.opacity(0.26), lineWidth: 1))
                        .shadow(color: .black.opacity(0.35), radius: 8, y: 3)
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .tvScreenAligned()
                .allowsHitTesting(false)
                .transition(.opacity)
            }
        }
    }

    private var showsMenuBackdrop: Bool {
        false
    }

    private var foregroundStage: some View {
        liveStage
        .environment(\.locale, language.locale(region: region))
        .background(AppTheme.stageBackground(for: colorScheme))
        .background {
            if playbackMenuIdle != nil || showChannelEntry {
                PlaybackMenuInput {
                    if playbackMenuIdle != nil { playbackMenuInput &+= 1 }
                    if showChannelEntry { hideChannelEntry() }
                }
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
        }
        .task(id: playbackMenuIdle) {
            guard let idle = playbackMenuIdle else { return }
            do { try await Task.sleep(for: idle.duration) } catch { return }
            guard !Task.isCancelled, playbackMenuIdle == idle else { return }
            returnToLive()
        }
        .onChange(of: model.selection?.id) { oldID, newID in
            if oldID != nil && newID != nil && oldID != newID && model.status == .playing && panel == nil {
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.12)) {
                    zapTransitionActive = true
                }
            } else if newID == nil {
                zapTransitionActive = false
            }
        }
        .task(id: model.playbackActivity != nil) {
            guard let activity = model.playbackActivity else {
                waitingForSignalFade = false
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.12)) {
                    zapTransitionActive = false
                }
                withAnimation(reduceMotion ? nil : AppTheme.Motion.panel) { showPlaybackSignal = false }
                return
            }
            // Keep the full-screen loading page for cold start, channel switch,
            // or prolonged (>2.5s) interruptions. Brief mid-playback buffering or
            // reconnect blurs the last frame with the bottom-left progress HUD.
            let isBriefMidPlayback = model.status == .playing
                && (activity == .buffering || activity == .reconnecting || activity == .retrying)
            let delayMs = activity == .preparingSpeechModel ? 0 : (isBriefMidPlayback ? 2_500 : 320)
            if activity == .preparingSpeechModel && coldStart { coldStart = false }
            if delayMs > 0 {
                do { try await Task.sleep(for: .milliseconds(delayMs)) } catch { return }
            }
            waitingForSignalFade = !reduceMotion && !needsSignal
            withAnimation(reduceMotion ? nil : AppTheme.Motion.panel, completionCriteria: .removed) {
                zapTransitionActive = false
                showPlaybackSignal = true
            } completion: {
                waitingForSignalFade = false
            }
        }
        .onChange(of: language) {
            let captions = model.media.captions
            if captions.target == "auto" && captions.translation.active { captions.startTranslation() }
        }
        .modifier(playbackHUDSyncModifier)
        .onOpenURL { url in
            guard ShelfCard.key(for: url) != nil else { return }
            TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=topShelf event=received active=\(scenePhase == .active) directoryReady=\(model.startup == .ready)")
            coldStart = false
            suspendedLiveID = nil
            started = true
            pendingPanel = nil
            pendingStep = nil
            model.cancelPreview()
            pendingShelf = url
            if scenePhase == .active { openShelf() }
        }
        .task(id: scenePhase) {
            guard scenePhase == .active else { return }
            await Task.yield()
            guard !Task.isCancelled else { return }
            await model.waitForStartup()
            guard !Task.isCancelled, scenePhase == .active else { return }
            #if SPEECH_PAUSE_QA
            if SemanticPlaybackQA.active {
                if !started, let channel = model.channels.first {
                    #if NANO_CAPTION_QA
                    if SemanticPlaybackQA.useNano { await NanoCaptionAssets.prewarm() }
                    guard !Task.isCancelled, scenePhase == .active else { return }
                    #endif
                    started = true
                    model.select(channel)
                }
                return
            }
            #endif
            // Resume through the startup projection before the full scan can take the core lock.
            defer { if scenePhase == .active { model.prepareFullCatalog() } }
            openShelf()
            let restoring = restoreMenu
            restoreMenu = false
            let liveID = suspendedLiveID
            suspendedLiveID = nil
            let destination = pendingPanel
            pendingPanel = nil
            let blocked = (destination == .channels && !model.channelNavigationEnabled)
                || (destination == .programmes && !model.programmeRulesSettings.enabled)
            if blocked && model.selection == nil { started = false }
            if let destination, !blocked {
                if destination == .status && model.selection == nil {
                    let resumed = pendingShelf == nil && model.resumeLastChannel()
                    if resumed { openPanel(.status) }
                    else if pendingShelf == nil { await openStartupChannelSelection() }
                } else {
                    openPanel(destination)
                }
            } else if let offset = pendingStep {
                pendingStep = nil
                model.adjacent(offset)
            } else if restoring && model.selection == nil {
                let resumed = pendingShelf == nil && liveID != nil
                    && (model.resumeLive(id: liveID) || model.resumeLastChannel())
                TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=foreground remembered=\(liveID != nil) started=\(resumed)")
                if !resumed && pendingShelf == nil && panel == nil { await openStartupChannelSelection() }
            }
            guard !Task.isCancelled, scenePhase == .active else { return }
            if restoring {
                TVEFlightRecorder.shared.record("APP", "foreground panel=\(String(describing: panel)) selected=\(model.selection != nil)")
            }
            model.schedule.setActive(model.startup == .ready, model: model)
            guard !started, panel == nil else { return }
            #if DEBUG && targetEnvironment(simulator)
            if ProcessInfo.processInfo.arguments.contains("--verify-foreground"),
               ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] != nil,
               let channel = model.channels.first {
                started = true
                model.select(channel)
                if ProcessInfo.processInfo.arguments.contains("--show-settings") { openPanel(.settings) }
                if ProcessInfo.processInfo.arguments.contains("--show-channels") { openPanel(.channels) }
                return
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-captions"),
               ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] == "" {
                started = true
                Task { await model.verifySourceCaptions() }
                return
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-text-translation") {
                started = true
                Task { await model.verifyAppleTextTranslation() }
                return
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-engines"),
               ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] == "" {
                started = true
                // One simulator run spans transient scene changes during launch.
                // Do not tie its fixture download to task(id: scenePhase).
                Task { await model.verifyEngines() }
                return
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-directory"),
               ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] == "" {
                started = true
                await measureDirectory()
                return
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-watch") {
                started = true
                Task { await model.verifyWatch() }
                return
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-decisions") {
                try? CoreBridge.replayDecisions()
                return
            }
            #endif
            started = true
            #if DEBUG
            let arguments = ProcessInfo.processInfo.arguments
            if let index = arguments.firstIndex(of: "--verify-qa-channel"),
               arguments.indices.contains(index + 1), !arguments[index + 1].isEmpty {
                let name = arguments[index + 1]
                await model.waitForFullCatalog()
                guard !Task.isCancelled, scenePhase == .active else { return }
                let query = name.lowercased()
                let exactChannel = model.channels.first { $0.adult == false && $0.name.lowercased() == query }
                let channel = exactChannel ?? model.channels.first {
                    $0.adult == false && $0.name.lowercased().hasPrefix(query)
                }
                TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=qa_channel matched=\(channel != nil)")
                if let channel {
                    model.select(channel)
                    return
                }
            }
            if ProcessInfo.processInfo.arguments.contains(where: { ["--verify-rule-feeds", "--verify-playback", "--verify-p2", "--verify-live-inputs", "--verify-live-providers", "--verify-p3", "--verify-guide-refresh", "--exercise-app-review"].contains($0) }) { return }
            #endif
            if launch.external || pendingShelf != nil || model.selection != nil { return }
            let resumed = model.resumeLastChannel()
            TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=cold started=\(resumed)")
            if !resumed { await openStartupChannelSelection() }
        }
    }

    var body: some View {
        foregroundStage
        .onChange(of: model.startup, initial: true) {
            attemptResume()
        }
        .onChange(of: model.selection?.id, initial: true) { _, id in
            channelEntryProgramme = nil
            channelEntryProgrammeID = nil
            showChannelEntry = id != nil
        }
        .onChange(of: channelEntryHasPicture) { hadPicture, hasPicture in
            if hadPicture && !hasPicture && model.selection != nil && panel == nil {
                showChannelEntry = true
            }
        }
        .task(id: watchedChannel) {
            guard let id = watchedChannel else { return }
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(180)) } catch { return }
                guard !Task.isCancelled, watchedChannel == id else { return }
                _ = try? await model.requestAsync(["kind": "recordChannelWatch", "id": id])
            }
        }
        .task(id: channelEntryRequest) { await watchChannelEntry() }
        .task(id: playbackGuideRequest) {
            guard let request = playbackGuideRequest else { return }
            await model.watchPlaybackGuide(request.channelID)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.significantTimeChangeNotification)) { _ in
            guideTimeRevision &+= 1
        }
        .task(id: guideGroupRequest) {
            guard let input = guideGroupRequest else { return }
            await model.prepareGuideGroups(input)
        }
        .onChange(of: model.status, initial: true) { _, status in
            guard coldStart else { return }
            switch status {
            case .playing:
                // Keep the cover above the video until the dissolve has actually finished.
                withAnimation(.easeInOut(duration: 0.19), completionCriteria: .removed) {
                    revealingVideo = true
                } completion: {
                    coldStart = false
                }
            default: break
            }
        }
        .onChange(of: scenePhase, initial: true) { _, phase in
            if phase == .background { coldStart = false }
            if phase != .active { model.media.captions.dismissSnapshotBubbles() }
            updateScene(phase)
        }
        .onChange(of: scenePhase == .active && model.selection != nil, initial: true) { _, keepAwake in
            UIApplication.shared.isIdleTimerDisabled = keepAwake
        }
        .onChange(of: panel) { _, destination in
            if destination != .channels && destination != .raw { directorySnapshot = nil }
            if destination != nil {
                coldStart = false
                if showChannelEntry { hideChannelEntry() }
            }
            model.schedule.setBrowsing(destination?.browsing == true)
        }
        .task(id: FocusTrigger(panel: panel, active: scenePhase == .active)) { await restoreFocus() }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            coldStart = false
            rememberLiveForForeground()
            model.suspendViewing()
            TVEFlightRecorder.shared.flush()
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)) { _ in
            model.trimPreviews()
        }
        #if DEBUG
        .onChange(of: scenePhase, initial: true) { _, phase in
            if phase == .active, !didStartVerification {
                didStartVerification = true
                Task {
                    await model.waitForStartup()
                    let args = ProcessInfo.processInfo.arguments
                    if args.contains("--verify-rule-feeds") {
                        await model.verifyRuleFeeds()
                    } else if let index = args.firstIndex(of: "--verify-guide-refresh"), args.indices.contains(index + 1) {
                        await model.verifyGuideRefresh(base: args[index + 1])
                    } else if let index = args.firstIndex(of: "--verify-live-inputs"), args.indices.contains(index + 2) {
                        #if targetEnvironment(simulator)
                        await model.verifyLiveInputs(base: args[index + 1], publicStream: args[index + 2])
                        #endif
                    } else if let index = args.firstIndex(of: "--verify-live-providers"), args.indices.contains(index + 1) {
                        #if targetEnvironment(simulator)
                        await model.verifyLiveProviders(base: args[index + 1])
                        #endif
                    } else if let index = args.firstIndex(of: "--exercise-app-review"), args.indices.contains(index + 1) {
                        #if targetEnvironment(simulator)
                        await model.exerciseAppReviewSample(base: args[index + 1])
                        #endif
                    } else if let index = args.firstIndex(of: "--verify-p2"), args.indices.contains(index + 1) {
                        await model.verifyP2(base: args[index + 1])
                    } else if let index = args.firstIndex(of: "--verify-p3"), args.indices.contains(index + 1) {
                        await model.verifyP3(base: args[index + 1])
                    } else {
                        await runPlaybackVerification()
                    }
                }
            }
        }
        #endif
    }

    private func openWhenReady(_ destination: LivePanel) {
        if destination == .programmes {
            guard model.programmeRulesSettings.enabled else { return }
            model.readProgrammeRulesSettings()
            guard model.programmeRulesSettings.enabled else { return }
        }
        coldStart = false
        guard loading else {
            if destination == .status && model.selection == nil {
                started = true
                if model.resumeLastChannel() { navigateTo(.status) }
                else { openChannelSelection() }
                return
            }
            navigateTo(destination)
            return
        }
        started = true
        pendingShelf = nil
        pendingStep = nil
        pendingPanel = destination
    }

    private func stepWhenReady(_ offset: Int) {
        coldStart = false
        guard loading else { model.adjacent(offset); return }
        started = true
        pendingShelf = nil
        pendingPanel = nil
        pendingStep = offset
    }

    private func attemptResume() {
        guard model.startup == .ready, scenePhase == .inactive, !started, panel == nil,
              !launch.external, pendingShelf == nil, model.selection == nil else { return }
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains(where: { $0.hasPrefix("--verify-") }) { return }
        #endif
        started = model.previewLastChannel {
            // A preview expiring on the system screen leaves startup eligible to resume.
            started = false
        }
    }

    private func openShelf() {
        guard model.startup == .ready, let url = pendingShelf else { return }
        if !model.hasFullCatalog {
            Task {
                await model.waitForFullCatalog()
                guard scenePhase == .active, pendingShelf == url else { return }
                finishOpenShelf(url)
            }
            return
        }
        finishOpenShelf(url)
    }

    private func finishOpenShelf(_ url: URL) {
        pendingShelf = nil
        if model.openRecent(url) { returnToLive() }
        else if model.selection == nil && panel == nil { openChannelSelection() }
    }

    private func updateScene(_ phase: ScenePhase) {
        if phase == .active { openShelf() }
        else { liveFocused = false }
        model.setPlaybackActive(phase == .active)
        if phase == .inactive { attemptResume() }
        model.schedule.setActive(phase == .active && model.startup == .ready, model: model)
        if phase == .background {
            model.media.captions.suspendForBackground()
            rememberLiveForForeground()
            TVEFlightRecorder.shared.record("APP", "background resumeLive=\(suspendedLiveID != nil)")
            if (navigation.needsSelection && !showsSettingsSplit) || navigation.hasProgrammePage {
                returnToLive()
            }
            pendingShelf = nil
            pendingPanel = nil
            pendingStep = nil
            model.suspendViewing()
            TVEFlightRecorder.shared.flushBeforeSuspension()
        }
    }

    private func rememberLiveForForeground() {
        // Keep the first captured ID if both background and disappearance run.
        if !restoreMenu || model.selection != nil {
            suspendedLiveID = model.resumableLiveID
        }
        restoreMenu = started
    }

    private func restoreFocus() async {
        let showingWelcome = showWelcomeCard && model.sources.isEmpty && model.selection == nil
        guard scenePhase == .active, panel == nil, !showingWelcome else { return }
        await Task.yield()
        let stillShowingWelcome = showWelcomeCard && model.sources.isEmpty && model.selection == nil
        guard !Task.isCancelled, scenePhase == .active, panel == nil, !stillShowingWelcome else { return }
        liveFocused = true
    }

    @ViewBuilder private var overlay: some View {
        if showsSettingsSplit {
            LiveSettingsSplitView(
                model: model,
                panel: panel,
                returningFrom: navigation.returningFrom,
                displayedSettingsPanel: $displayedSettingsPanel,
                animateSettingsDetailSwap: animateSettingsDetailSwap,
                showingImportPanel: $showingImportPanel,
                showingDiagnosticLogExport: $showingDiagnosticLogExport,
                navigateTo: navigateTo,
                back: back,
                choose: choose,
                onClearDirectoryCache: {
                    directorySnapshot = nil
                    remembered.removeAll()
                },
                rawDirectory: {
                    channelDirectory(sourceOnly: true, embedded: true)
                }
            )
            .tvScreenAligned()
            .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(x: -24)))
        } else {
            switch panel {
            case .channels:
                channelDirectory()
                    .tvScreenAligned()
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(x: -24)))
            case .status, .channelInfo, .enginePicker, .audioChannelPicker, .subtitlePicker, .translationPicker,
                 .playbackTranslationSettings, .playbackSources, .channelGuide:
                PlaybackStatusOverlay(
                    model: model,
                    panel: panel ?? .status,
                    back: back,
                    initialFocus: navigation.returningFrom,
                    open: { navigateTo($0) },
                    returnToLive: returnToLive
                )
                .tvScreenAligned()
            case .statusGroups:
                StatusGroupsPanel(model: model, back: back)
                    .tvScreenAligned()
            case .search:
                LibrarySearchView(model: model, select: choose, didPlay: returnToLive).onExitCommand { back() }
            case .programmes:
                ProgrammeGuideView(model: model, didSelect: returnToLive, close: back)
                    .tvScreenAligned()
            case .programmeCorrection:
                ProgrammeCorrectionView(model: model) { back() }
                    .onExitCommand { back() }
            case .guideBinding:
                if let channel = model.selection {
                    GuideBindingView(model: model, channel: channel).onExitCommand { back() }
                } else {
                    LiveGuideBindingFallback(back: back)
                }
            default:
                EmptyView()
            }
        }
    }

    private func channelDirectory(sourceOnly: Bool = false, embedded: Bool = false) -> some View {
        let directory = directorySnapshot ?? model.directory
        let playingRaw = model.selection?.id.hasPrefix("raw:") == true
        let selected = model.selection.flatMap { channel -> String? in
            if directory.locations[channel.id] != nil { return channel.id }
            return (sourceOnly || playingRaw) ? nil : channel.canonical_id
        }
        let playingMode = selected.flatMap { directory.locations[$0]?.region.mode }
        let useSources = sourceOnly
            || (playingMode == nil && directory.modes.contains(.source) && !model.hasClassifiedChannels)
        return ChannelMenu(directory: directory, selected: selected, sourceOnly: useSources, embedded: embedded,
                           remembered: $remembered, input: model.schedule.input,
                           select: { channel in
                               if embedded { choose(channel) }
                               else { model.select(channel) }
                           }, close: back,
                           onMoveChannel: { mode, channelId, region, provider, order in
                               model.moveNavChannel(mode: mode, channelId: channelId, targetRegion: region, targetProvider: provider, targetOrder: order)
                               directorySnapshot = navigationDirectory()
                           },
                           onMoveProvider: { mode, sourceRegion, provider, targetRegion, order in
                               model.moveNavProvider(mode: mode, sourceRegion: sourceRegion, provider: provider, targetRegion: targetRegion, targetOrder: order)
                               directorySnapshot = navigationDirectory()
                           })
            .id(navigation.directoryPresentation)
    }

    @ViewBuilder private var ambientStatus: some View {
        if model.channels.isEmpty { LivePlaybackBadge(title: "playback.idle.addSource") }
    }

    private var playbackHUDSyncModifier: some ViewModifier {
        PlaybackHUDSyncModifier(
            loading: loading,
            selectionID: model.selection?.id,
            activity: model.playbackActivity,
            engine: model.playbackEngineDescription,
            status: model.status,
            programmeKey: channelEntryProgramme.map { "\($0.id)-\($0.start)" },
            panelOpen: panel != nil && !isChannelDirectoryOpen,
            onOffline: { playbackHUD.setOffline($0) },
            onSelectionChange: {
                let mode: HUDLaunchMode = hudHasRenderedOnce ? .channelSwitch : .coldStart
                let engine = model.playbackEngineDescription ?? "TVEngine"
                if model.selection != nil {
                    playbackHUD.beginChannel(mode: mode, engineName: engine, program: currentHUDProgram)
                }
                syncPlaybackHUD()
            },
            onProgramChange: { playbackHUD.updateProgram(currentHUDProgram) },
            onPanelChange: { open in
                if open { playbackHUD.dismiss() }
                else { syncPlaybackHUD() }
            },
            onSync: { syncPlaybackHUD() }
        )
    }

    private var currentHUDProgram: HUDProgramInfo? {
        guard let channel = model.selection,
              channelEntryProgrammeID == (channel.canonical_id ?? channel.id),
              let row = channelEntryProgramme else { return nil }
        guard !row.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return HUDProgramInfo(title: row.title)
    }

    private func syncPlaybackHUD() {
        guard panel == nil || isChannelDirectoryOpen else { return }
        let engine = model.playbackEngineDescription ?? "TVEngine"
        let program = currentHUDProgram
        playbackHUD.updateProgram(program)

        if loading && model.selection == nil {
            playbackHUD.prepareCatalogue(engineName: engine)
            return
        }
        if model.status == .completed {
            playbackHUD.showNotice(NSLocalizedString("playback_fail_ended", bundle: InterfaceLanguage.bundle, comment: ""))
            return
        }
        if case let .failed(failure) = model.status {
            playbackHUD.onFailure(failure)
            return
        }
        if let activity = model.playbackActivity {
            let mode: HUDLaunchMode = hudHasRenderedOnce ? .channelSwitch : .coldStart
            switch activity {
            case .preparingSpeechModel:
                playbackHUD.enterSpeechModelWait(
                    modelName: SpeechModelWarmupState.shared.loadingDisplayName
                        ?? CoreMlAsrModelStore.selected?.displayName,
                    engineName: engine
                )
            case .captionDelay:
                playbackHUD.enterTranslationMode(captions: model.media.captions, engineName: engine,
                                                 followsChannelLoad: model.captionDelayFollowsChannelLoad)
            case .opening:
                playbackHUD.updateStage(.connecting, mode: mode, engineName: engine)
            case .refreshing, .retrying, .reconnecting, .switchingEngine, .switchingSource:
                let hint = NSLocalizedString(activity.rawValue, bundle: InterfaceLanguage.bundle, comment: "")
                playbackHUD.updateRetry(hint: hint, mode: mode, engineName: engine)
            case .decoding:
                playbackHUD.updateStage(.decoding, mode: mode, engineName: engine)
            case .buffering:
                playbackHUD.updateStage(.buffering, mode: mode, engineName: engine)
            }
            return
        }
        if model.status == .playing {
            hudHasRenderedOnce = true
            playbackHUD.onFirstFrameRendered()
        } else if model.status == .idle {
            playbackHUD.dismiss()
        }
    }

    private func hideChannelEntry() {
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) { showChannelEntry = false }
    }

    private func readChannelEntry(_ request: ChannelEntryRequest) async {
        while !Task.isCancelled, channelEntryRequest == request {
            let date = model.media.programmeReference(playing: request.playing)
            let now = Int64(date.timeIntervalSince1970)
            let reply = try? await model.requestAsync(["kind": "channelGuide", "id": request.id,
                                                       "now": now, "compact": true])
            guard !Task.isCancelled, channelEntryRequest == request else { return }
            let guide = reply?.channel_guide
            channelEntryProgrammeID = request.id
            channelEntryProgramme = guide?.rows.first(where: { $0.id == guide?.current })
            guard let next = guide?.wake_at, next > now else { return }
            do { try await Task.sleep(for: .seconds(next - now)) } catch { return }
        }
    }

    private func watchChannelEntry() async {
        guard let request = channelEntryRequest else { return }
        async let read: Void = readChannelEntry(request)
        if request.playing {
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
            guard !Task.isCancelled, channelEntryRequest == request else { return }
            hideChannelEntry()
        }
        await read
    }

    private func choose(_ channel: Channel) {
        model.select(channel)
        returnToLive()
    }

    func openPanel(_ destination: LivePanel) {
        if destination == .channels && !model.channelNavigationEnabled {
            if model.selection == nil, navigation.panel == nil { openEmptyLibrary() }
            return
        }
        let previousPresentation = navigation.directoryPresentation
        navigation.open(destination)
        if navigation.directoryPresentation != previousPresentation {
            let playingRaw = destination == .channels && model.selection?.id.hasPrefix("raw:") == true
            openedOnRawChannel = playingRaw
            directorySnapshot = (destination == .raw || playingRaw) ? model.originalDirectory() : navigationDirectory()
        }
    }

    private func openStartupChannelSelection() async {
        await model.waitForFullCatalog()
        guard !Task.isCancelled, scenePhase == .active, panel == nil, model.selection == nil,
              pendingShelf == nil else { return }
        openChannelSelection()
    }

    private func openChannelSelection() {
        if model.channels.isEmpty || !model.channelNavigationEnabled { openEmptyLibrary() }
        else { openPanel(.channels) }
    }

    private func openEmptyLibrary() {
        if model.sources.isEmpty {
            showWelcomeCard = true
            return
        }
        openPanel(.settings)
    }

    private func navigateTo(_ destination: LivePanel) {
        let crossesRoot = panel == .settings
        let destinationIsDetail = destination.isSettingsDetail
        animateSettingsDetailSwap = !crossesRoot && destinationIsDetail
        withAnimation(settingsNavigationAnimation(crossesRoot: crossesRoot)) {
            if destinationIsDetail {
                displayedSettingsPanel = destination
            }
            openPanel(destination)
        }
    }

    private func back() {
        if panel == .channels || panel == .raw { directorySnapshot = nil }
        let crossesRoot = panel == .settings || (panel != nil && panel == activeSettingsRoot)
        animateSettingsDetailSwap = !crossesRoot && activeSettingsRoot != nil
        withAnimation(settingsNavigationAnimation(crossesRoot: crossesRoot)) {
            navigation.back()
            if let next = navigation.panel, next.isSettingsDetail {
                displayedSettingsPanel = next
            }
        }
    }

    private func settingsNavigationAnimation(crossesRoot: Bool) -> Animation {
        if reduceMotion { return .easeOut(duration: 0.14) }
        return crossesRoot ? .spring(response: 0.28, dampingFraction: 0.92) : AppTheme.Motion.hierarchy
    }

    func returnToLive() {
        directorySnapshot = nil
        animateSettingsDetailSwap = false
        showingDiagnosticLogExport = false
        withAnimation(reduceMotion ? .easeOut(duration: 0.14) : AppTheme.Motion.panel) {
            navigation.live()
        }
    }
}

private struct ConditionalVideoBlurModifier: ViewModifier {
    let active: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        if active {
            content.blur(radius: 16)
        } else {
            content
        }
    }
}
