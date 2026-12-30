@preconcurrency import AVFoundation
import SwiftUI

private func diagnosticText(_ key: String) -> String {
    let localized = InterfaceLanguage.bundle.localizedString(forKey: key, value: nil, table: nil)
    return localized == key ? Bundle.main.localizedString(forKey: key, value: nil, table: nil) : localized
}

private struct DiagnosticSample: Decodable, Sendable {
    struct Turn: Decodable, Sendable {
        let text: String
        let startMs: Int
        let endMs: Int
    }
    let audio: String
    let turns: [Turn]
    var reference: String { turns.map(\.text).joined(separator: "\n") }
    var url: URL {
        get throws {
            guard let url = Bundle.main.url(forResource: audio, withExtension: nil, subdirectory: "Diagnostics") else {
                throw DiagnosticIssue.sample
            }
            return url
        }
    }

    static func load(language: String, complex: Bool) throws -> Self {
        guard let url = Bundle.main.url(forResource: "Samples", withExtension: "json", subdirectory: "Diagnostics") else {
            throw DiagnosticIssue.sample
        }
        let cases = try JSONDecoder().decode([String: [String: Self]].self, from: Data(contentsOf: url))
        guard let sample = cases[language]?[complex ? "complex" : "simple"] else { throw DiagnosticIssue.sample }
        return sample
    }
}

private enum DiagnosticIssue: String, Error {
    case sample = "caption.diagnostic.sample_error"
    case model = "caption.diagnostic.speech_model"
    case recognition = "caption.diagnostic.recognition_error"
    case translation = "caption.diagnostic.translation_error"
}

private struct DiagnosticRecognition: Sendable {
    struct Cue: Sendable {
        let text: String
        let start: Int
        let end: Int
        let emitted: Int
    }
    var cues = [Cue]()
    var loadMs = 0
    var recognitionMs = 0
    var firstMs: Int?
    var language = ""
    var model = ""
    var text: String { cues.map(\.text).joined(separator: "\n") }

    func crossesGap(_ sample: DiagnosticSample) -> Bool {
        guard sample.turns.count == 2 else { return false }
        return cues.contains { $0.start < sample.turns[0].endMs && $0.end > sample.turns[1].startMs }
    }
}

private final class DiagnosticSpeechRun: @unchecked Sendable {
    private static let queue = DispatchQueue(label: "iptv.caption-diagnostics", qos: .userInitiated)
    private let lock = NSLock()
    private var handle: OpaquePointer?
    private var cancelled = false
    private let pauseCorroboration: Bool

    init(pauseCorroboration: Bool = true) {
        self.pauseCorroboration = pauseCorroboration
    }

    func cancel() {
        lock.withLock {
            cancelled = true
            if let handle { tv_speech_cancel(handle) }
        }
    }

    func recognize(_ sample: DiagnosticSample, language: String) async throws -> DiagnosticRecognition {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                Self.queue.async { [self] in
                    continuation.resume(with: Result { try scan(sample, language: language) })
                }
            }
        } onCancel: { self.cancel() }
    }

    private func scan(_ sample: DiagnosticSample, language: String) throws -> DiagnosticRecognition {
        guard let model = SpeechModelStore.resolve() else { throw DiagnosticIssue.model }
        try check()
        let file = try AVAudioFile(forReading: sample.url, commonFormat: .pcmFormatInt16, interleaved: true)
        let rate = 16_000
        guard file.processingFormat.sampleRate == Double(rate), file.processingFormat.channelCount == 1,
              let buffer = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: 320) else {
            throw DiagnosticIssue.sample
        }
        let loadStarted = DispatchTime.now().uptimeNanoseconds
        let code = language.hasPrefix("zh-") ? "zh" : language
        guard let speech = tv_speech_open_preset(model.path, code, 1, model.preset) else {
            throw DiagnosticIssue.recognition
        }
        tv_speech_set_pause_corroboration(speech, pauseCorroboration ? 1 : 0)
        defer {
            lock.withLock { handle = nil }
            tv_speech_close(speech)
        }
        lock.withLock {
            if cancelled { tv_speech_cancel(speech) }
            else { handle = speech }
        }
        try check()
        if let vad = Bundle.main.path(forResource: "silero-vad", ofType: "bin") {
            _ = tv_speech_load_vad_file(speech, vad)
        }
        attachSpeechClassifier(to: speech)
        var result = DiagnosticRecognition()
        result.loadMs = Self.elapsed(loadStarted)
        result.model = URL(fileURLWithPath: model.path).lastPathComponent == "tiny.bin"
            ? "Tiny" : SpeechModelStore.active.rawValue.capitalized
        let workStarted = DispatchTime.now().uptimeNanoseconds
        var position: Int64 = 0
        var span = [Int64](repeating: 0, count: 4)
        while file.framePosition < file.length {
            try check()
            try file.read(into: buffer, frameCount: 320)
            guard buffer.frameLength > 0, let input = buffer.int16ChannelData?[0] else { break }
            let pts = position * 1_000_000 / Int64(rate)
            position += Int64(buffer.frameLength)
            var pending = tv_speech_push(speech, input, Int32(buffer.frameLength), Int32(rate), 1, 0, pts, 0, &span)
            while let output = pending {
                try check()
                defer { pending = tv_speech_pop_ready(speech, &span) }
                guard span[3] == 1 else { continue }
                var text = String(cString: output).trimmingCharacters(in: .whitespacesAndNewlines)
                if language == "zh-Hant" {
                    text = text.applyingTransform(StringTransform("Simplified-Traditional"), reverse: false) ?? text
                } else if language == "zh-Hans" {
                    text = text.applyingTransform(StringTransform("Traditional-Simplified"), reverse: false) ?? text
                }
                guard !text.isEmpty else { continue }
                if result.firstMs == nil { result.firstMs = Self.elapsed(workStarted) }
                let onset = tv_speech_phrase_onset(speech)
                let start = onset > 0 ? max(span[0], min(onset, span[1] - 1)) : span[0]
                result.cues.append(.init(text: text, start: Int(start / 1000),
                                         end: Int(span[1] / 1000), emitted: Int(position * 1000 / Int64(rate))))
            }
        }
        result.recognitionMs = Self.elapsed(workStarted)
        result.language = language == "auto" ? String(cString: tv_speech_language(speech)) : language
        return result
    }

    private func check() throws {
        if lock.withLock({ cancelled }) { throw CancellationError() }
    }

    static func elapsed(_ start: UInt64) -> Int {
        Int((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
    }
}

#if SPEECH_PAUSE_QA
enum SpeechPauseVerification {
    private struct Fixture: Decodable {
        let name: String
        let onsetMs: Int
        let gapMs: Int
    }

    static func run() async {
        let folder = URL.cachesDirectory.appending(path: "IPTV/pause-validation-78")
        do {
            let report = try await Task.detached(priority: .userInitiated) {
                try acousticReport(folder)
            }.value
            try save(report, at: folder.appending(path: "acoustic-result.json"))
            var runs = [[String: Any]]()
            for language in ["zh-Hans", "ja", "en", "es"] {
                for candidate in [false, true] {
                    var row: [String: Any] = ["language": language, "candidate": candidate]
                    do {
                        let sample = try DiagnosticSample.load(language: language, complex: true)
                        let output = try await DiagnosticSpeechRun(pauseCorroboration: candidate)
                            .recognize(sample, language: language)
                        row["model"] = output.model
                        row["reference"] = sample.reference
                        row["crosses_gap"] = output.crossesGap(sample)
                        row["elapsed_ms"] = output.recognitionMs
                        row["cues"] = output.cues.map { [
                            "text": $0.text, "start_ms": $0.start, "end_ms": $0.end, "emitted_ms": $0.emitted
                        ] as [String: Any] }
                    } catch {
                        row["error"] = String(describing: type(of: error))
                    }
                    runs.append(row)
                    try save(runs, at: folder.appending(path: "recognition-result.json"))
                }
            }
        } catch {
            try? save(["error": String(describing: type(of: error))],
                      at: folder.appending(path: "error.json"))
        }
    }

    private static func acousticReport(_ folder: URL) throws -> Data {
        let input = try Data(contentsOf: folder.appending(path: "fixtures.json"))
        let fixtures = try JSONDecoder().decode([Fixture].self, from: input)
        guard let vad = Bundle.main.path(forResource: "silero-vad", ofType: "bin") else {
            throw DiagnosticIssue.model
        }
        let rows: [[String: Any]] = try fixtures.map { fixture in
            let pcm = try Data(contentsOf: folder.appending(path: fixture.name + ".pcm"))
            let samples = pcm.withUnsafeBytes { $0.bindMemory(to: Int16.self).map { Float($0) / 32_768 } }
            let versions: [[[Int]]] = try [0, 1].map { mode in
                let capacity: Int32 = 16
                var gaps = [TVSpeechPause](repeating: .init(), count: Int(capacity))
                let count = samples.withUnsafeBufferPointer {
                    tv_speech_probe_pauses($0.baseAddress, Int32($0.count), vad, Int32(mode), &gaps, capacity)
                }
                guard count >= 0 else { throw DiagnosticIssue.recognition }
                return gaps.prefix(Int(count)).map { [Int($0.start_ms), Int($0.end_ms), Int($0.evidence)] }
            }
            return ["name": fixture.name, "onset_ms": fixture.onsetMs, "gap_ms": fixture.gapMs,
                    "baseline": versions[0], "candidate": versions[1]]
        }
        return try JSONSerialization.data(withJSONObject: rows)
    }

    private static func save(_ report: Any, at url: URL) throws {
        let data = if let encoded = report as? Data { encoded }
                   else { try JSONSerialization.data(withJSONObject: report) }
        try data.write(to: url, options: .atomic)
    }
}
#endif

struct CaptionDiagnosticsView: View {
    let captions: SourceCaptions
    let close: () -> Void
    private enum Mode: String, CaseIterable {
        case speech = "caption.diagnostic.speech"
        case text = "caption.diagnostic.text"
        case pipeline = "caption.diagnostic.pipeline"
    }
    private enum Choice: String, Identifiable {
        case mode, source, recognition, target, difficulty, service
        var id: String { rawValue }
    }
    private enum FocusTarget: Hashable { case selector(Choice), run, summary }

    private struct Line: Identifiable {
        let id = UUID()
        let title: String
        let body: String
    }

    @Environment(\.scenePhase) private var phase
    @State private var mode = Mode.speech
    @State private var source = "en"
    @State private var recognition = "auto"
    @State private var target = "zh-Hans"
    @State private var complex = false
    @State private var backend = TranslationBackend.offline
    @State private var choice: Choice?
    @State private var results = [Line]()
    @State private var task: Task<Void, Never>?
    @State private var audition: AVAudioPlayer?
    @State private var issue: String?
    @State private var initialized = false
    @State private var outcome: String?
    @State private var elapsed: Int?
    @State private var expanded = false
    @FocusState private var focus: FocusTarget?
    @FocusState private var optionFocus: String?

    private var languages: [String] { SpeechCaptions.options.map(\.language) }
    private func name(_ id: String) -> String {
        if id == "auto" { return diagnosticText("caption.diagnostic.auto") }
        return SpeechCaptions.options.first { $0.language == id }?.title ?? id
    }
    private func serviceName(_ value: TranslationBackend) -> String {
        if value == .offline { return diagnosticText("caption.diagnostic.offline") }
        if value == .free { return diagnosticText("caption.diagnostic.free") }
        return value.name
    }
    private func title(_ value: Choice) -> String { diagnosticText("caption.diagnostic." + value.rawValue) }

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            TVPanelHeader(title: "caption.diagnostic.title", systemImage: "waveform")
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    VStack(alignment: .leading, spacing: 14) {
                        selector(.mode, diagnosticText(mode.rawValue))
                        selector(.source, name(source))
                        if mode != .text { selector(.recognition, name(recognition)) }
                        if mode != .speech {
                            selector(.target, name(target))
                            selector(.service, serviceName(backend))
                        }
                        selector(.difficulty, diagnosticText(complex ? "caption.diagnostic.complex" : "caption.diagnostic.simple"))
                    }
                    VStack(alignment: .leading, spacing: 14) {
                        if mode != .text {
                            Button { playSample() } label: { TVMenuRowLabel(title: "caption.diagnostic.listen") }
                                .buttonStyle(TVMenuRowButtonStyle(isSelected: false))
                                .disabled(task != nil)
                        }
                        Button {
                            if task == nil { run() } else { stop(); finish("cancelled") }
                        } label: {
                            TVMenuRowLabel(title: task == nil ? "caption.diagnostic.run" : "caption.diagnostic.cancel")
                        }
                        .buttonStyle(TVMenuRowButtonStyle(isSelected: false))
                        .focused($focus, equals: .run)
                    }
                    .padding(.top, 10)
                    if task != nil {
                        ProgressView("caption.diagnostic.running")
                            .font(AppTheme.Typography.rowDetail)
                            .padding(.top, 6)
                            .accessibilityAddTraits(.updatesFrequently)
                    }
                    if let outcome {
                        let status = diagnosticText("caption.diagnostic." + outcome)
                        let detail = elapsed.map { status + " · " + String($0) + " ms" } ?? status
                        if results.isEmpty {
                            Text(verbatim: detail)
                                .font(AppTheme.Typography.rowDetail)
                                .padding(.top, 6)
                        } else {
                            Button { expanded.toggle() } label: {
                                TVMenuRowLabel(title: expanded ? "caption.diagnostic.hide_details" : "caption.diagnostic.summary",
                                               value: detail, disclosure: !expanded)
                            }
                            .buttonStyle(TVMenuRowButtonStyle(isSelected: false))
                            .focused($focus, equals: .summary)
                            .padding(.top, 6)
                        }
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        if mode != .text {
                            Text("caption.diagnostic.fixture_note")
                                .font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(.secondary)
                                .lineSpacing(4)
                        }
                        if mode != .speech && backend != .offline {
                            Text("caption.diagnostic.cloud_note")
                                .font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(.secondary)
                                .lineSpacing(4)
                        }
                        if let issue {
                            Text(verbatim: issue)
                                .font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(.orange)
                                .lineSpacing(4)
                        }
                    }
                    .padding(.top, 10)
                    .padding(.horizontal, 6)
                    ForEach(expanded ? results : []) { line in
                        VStack(alignment: .leading, spacing: 6) {
                            Text(verbatim: line.title).font(AppTheme.Typography.sectionTitle)
                            Text(verbatim: line.body).font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
                        .focusable()
                        .accessibilityElement(children: .combine)
                    }
                }
                .padding(.horizontal, 18)
                .padding(.vertical, 14)
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .defaultFocus($focus, .selector(.mode))
        .sheet(item: $choice, onDismiss: {
            if let returnChoice {
                Task { @MainActor in
                    await Task.yield()
                    focus = .selector(returnChoice)
                }
            }
        }) { chosen in
            let entries = options(chosen)
            let selected = entries.first(where: \.selected)?.id ?? entries.first?.id
            VStack(alignment: .leading, spacing: 18) {
                TVPanelHeader(title: LocalizedStringKey(title(chosen)), systemImage: "waveform")
                ScrollViewReader { scroll in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 12) {
                            ForEach(entries) { item in
                                Button {
                                    select(item.id, for: chosen)
                                    choice = nil
                                } label: {
                                    TVMenuRowLabel(title: LocalizedStringKey(item.label), selected: item.selected,
                                                   showCheckmarkSlot: true)
                                }
                                .buttonStyle(TVMenuRowButtonStyle(isSelected: item.selected))
                                .focused($optionFocus, equals: item.id)
                                .id(item.id)
                            }
                        }
                        .padding(.horizontal, 16)
                    }
                    .task(id: chosen) {
                        guard let selected else { return }
                        scroll.scrollTo(selected, anchor: .center)
                        await Task.yield()
                        optionFocus = selected
                    }
                }
            }
            .padding(AppTheme.Layout.panelPadding)
            .onExitCommand { choice = nil }
        }
        .onAppear {
            if !initialized {
                initialized = true
                target = captions.effectiveTarget
                if target == source { source = "ja" }
                backend = captions.preferredTranslationBackend
            }
        }
        .onChange(of: phase) { if phase != .active { stop() } }
        .onDisappear(perform: stop)
        .onExitCommand(perform: close)
    }

    @State private var returnChoice: Choice?
    private func selector(_ item: Choice, _ value: String) -> some View {
        Button { returnChoice = item; choice = item } label: {
            TVMenuRowLabel(title: LocalizedStringKey(title(item)), value: value, disclosure: true)
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: false))
        .focused($focus, equals: .selector(item))
        .disabled(task != nil)
    }

    private struct Option: Identifiable {
        let id: String
        let label: String
        let selected: Bool
    }

    private func options(_ item: Choice) -> [Option] {
        let values: [(String, String, Bool)] = switch item {
        case .mode: Mode.allCases.map { ($0.rawValue, diagnosticText($0.rawValue), mode == $0) }
        case .source: languages.map { ($0, name($0), source == $0) }
        case .recognition: (["auto"] + languages).map { ($0, name($0), recognition == $0) }
        case .target: (languages.contains(target) ? languages : languages + [target]).map { ($0, name($0), target == $0) }
        case .difficulty: ["simple", "complex"].map {
            ($0, diagnosticText("caption.diagnostic." + $0), complex == ($0 == "complex"))
        }
        case .service: TranslationBackend.providers.map { ($0.id, serviceName($0), backend == $0) }
        }
        return values.map { Option(id: $0.0, label: $0.1, selected: $0.2) }
    }

    private func select(_ value: String, for item: Choice) {
        switch item {
        case .mode: mode = Mode(rawValue: value) ?? .speech
        case .source: source = value
        case .recognition: recognition = value
        case .target: target = value
        case .difficulty: complex = value == "complex"
        case .service: backend = TranslationBackend(rawValue: value) ?? .offline
        }
        audition?.stop()
        audition = nil
        resetResults()
    }

    private func playSample() {
        if audition?.isPlaying == true { audition?.stop(); audition = nil; return }
        do {
            let sample = try DiagnosticSample.load(language: source, complex: complex)
            audition = try AVAudioPlayer(contentsOf: sample.url)
            if audition?.play() != true { throw DiagnosticIssue.sample }
        } catch { issue = diagnosticText(DiagnosticIssue.sample.rawValue) }
    }

    private func stop() {
        task?.cancel()
        task = nil
        audition?.stop()
        audition = nil
    }

    private func add(_ key: String, _ text: String) {
        results.append(Line(title: diagnosticText("caption.diagnostic." + key), body: text))
    }

    private func resetResults() {
        results = []
        issue = nil
        outcome = nil
        elapsed = nil
        expanded = false
    }

    private func finish(_ status: String, since start: UInt64? = nil) {
        outcome = status
        elapsed = start.map(DiagnosticSpeechRun.elapsed)
        if focus == .run, !results.isEmpty {
            Task { @MainActor in
                await Task.yield()
                if focus == .run, outcome != nil { focus = .summary }
            }
        }
    }

    private func run() {
        audition?.stop()
        audition = nil
        resetResults()
        guard mode == .speech || source != target else {
            issue = diagnosticText("caption.diagnostic.same_language")
            finish("incomplete")
            return
        }
        let start = DispatchTime.now().uptimeNanoseconds
        task = Task {
            defer { if !Task.isCancelled { task = nil } }
            do {
                guard let sample = try? DiagnosticSample.load(language: source, complex: complex) else {
                    throw DiagnosticIssue.sample
                }
                add("reference", sample.reference)
                var transcript: DiagnosticRecognition?
                if mode != .text {
                    let output: DiagnosticRecognition
                    do {
                        output = try await DiagnosticSpeechRun().recognize(sample, language: recognition)
                    } catch is CancellationError { throw CancellationError() }
                      catch { throw (error as? DiagnosticIssue ?? .recognition) }
                    try Task.checkCancellation()
                    transcript = output
                    showRecognition(output, sample: sample)
                }
                if mode != .speech { try await translate(sample, transcript: transcript) }
                try Task.checkCancellation()
                finish("completed", since: start)
            } catch is CancellationError {
                return
            } catch {
                if !Task.isCancelled {
                    issue = diagnosticText((error as? DiagnosticIssue ?? .translation).rawValue)
                    finish("incomplete", since: start)
                }
            }
        }
    }

    private static func memoryLoadSummary() -> String {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        let kr = withUnsafeMutablePointer(to: &info) { ptr in
            ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        let totalGB = OfflineTranslator.deviceRamGB
        if kr == KERN_SUCCESS {
            let usedMB = Int(info.phys_footprint / (1024 * 1024))
            return "RAM \(usedMB)MB/\(totalGB)GB"
        }
        return "RAM \(totalGB)GB"
    }

    private func showRecognition(_ output: DiagnosticRecognition, sample: DiagnosticSample) {
        let empty = diagnosticText("caption.diagnostic.no_speech")
        add("transcript", output.text.isEmpty ? empty : output.text)
        let audioMs = max(1, sample.turns.last?.endMs ?? output.cues.last?.end ?? 0)
        let rtf = String(format: "RTF %.2fx", Double(output.recognitionMs) / Double(audioMs))
        add("recognition_timing", [output.model, name(output.language),
                           "\(diagnosticText("caption.diagnostic.model_load")) \(output.loadMs) ms",
                           "\(diagnosticText("caption.diagnostic.processing")) \(output.recognitionMs) ms",
                           rtf,
                           Self.memoryLoadSummary(),
                           output.firstMs.map { "\(diagnosticText("caption.diagnostic.first_text")) \($0) ms" }]
            .compactMap { $0 }.joined(separator: "  ·  "))
        let rows = output.cues.map { "\($0.start) – \($0.end) ms  ·  +\(max(0, $0.emitted - $0.end)) ms\n\($0.text)" }
        if !rows.isEmpty {
            let merged = output.crossesGap(sample) ? [diagnosticText("caption.diagnostic.gap_crossed")] : []
            add("timeline", (merged + rows).joined(separator: "\n"))
        }
    }

    private func translate(_ sample: DiagnosticSample, transcript: DiagnosticRecognition?) async throws {
        guard let core = captions.bridge else { throw DiagnosticIssue.translation }
        let config = try translationConfiguration(backend, target: target)
        let service = try TranslationService(core: core, origin: config.origin, model: config.model,
                                             backend: backend, vault: config.vault)
        let engineName = backend == .offline ? OfflineTranslator.activeTier?.title ?? serviceName(backend)
            : serviceName(backend)
        defer { service.retire() }
        try await withTaskCancellationHandler {
            try await showTranslation(sample.turns.map(\.text), source: source, key: "reference_translation",
                                      service: service, engineName: engineName)
            if let transcript, !transcript.cues.isEmpty {
                try await showTranslation(transcript.cues.map(\.text),
                                          source: transcript.language.isEmpty ? source : transcript.language,
                                          key: "speech_translation", service: service, engineName: engineName)
            }
        } onCancel: { service.retire() }
    }

    private func showTranslation(_ inputs: [String], source: String, key: String,
                                 service: TranslationService, engineName: String) async throws {
        let began = DispatchTime.now().uptimeNanoseconds
        var lines = [String]()
        for input in inputs {
            let start = DispatchTime.now().uptimeNanoseconds
            let value = try await translateLine(input, source: source, service: service)
            lines.append("\(DiagnosticSpeechRun.elapsed(start)) ms  ·  \(value)")
        }
        let totalMs = DiagnosticSpeechRun.elapsed(began)
        let avgMs = inputs.isEmpty ? 0 : totalMs / inputs.count
        add(key, (["\(engineName)  ·  \(totalMs) ms  ·  avg \(avgMs) ms  ·  \(Self.memoryLoadSummary())"] + lines).joined(separator: "\n"))
    }

    private func translateLine(_ input: String, source: String, service: TranslationService) async throws -> String {
        let value: String
        do {
            let output = try await service.translate(input, source, target)
            try Task.checkCancellation()
            guard !output.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { throw DiagnosticIssue.translation }
            value = output
        } catch {
            try Task.checkCancellation()
            switch error {
            case TranslationService.ServiceError.authenticationRejected:
                value = String(localized: "The service rejected authentication. Check the key and account permissions.", bundle: InterfaceLanguage.bundle)
            case let problem as URLError where problem.code == .unsupportedURL:
                value = diagnosticText("caption.diagnostic.unsupported")
            case let problem as URLError where backend == .offline && problem.code == .resourceUnavailable:
                value = diagnosticText("caption.diagnostic.pairs_pending")
            default:
                value = diagnosticText(DiagnosticIssue.translation.rawValue)
            }
        }
        return value
    }
}
