import SwiftUI
import TVEngineKit

extension SourceCaptions {
    func finishSnapshot(_ notice: LocalizedStringKey? = nil) {
        snapshotTranslating = false
        snapshotNotice = notice
        snapshotDismissTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(notice == nil ? 8 : 3))
            guard !Task.isCancelled else { return }
            self?.dismissSnapshotBubbles()
        }
    }

    func recognizeScreen() {
        guard let bridge, engine != nil || item != nil else {
            turnOff()
            missingSource = true
            return
        }
        stopOutput()
        selected = nil
        generation += 1
        let clock = engine?.currentRenderClock()
        let key: [String: UInt64] = [
            "attempt": attempt,
            "session": clock?.sessionID ?? attempt,
            "source_revision": clock?.sourceRevision ?? 0,
            "epoch": 0,
            "track": 3,
            "generation": generation,
        ]
        binding = key
        custom = true
        detected = source == "auto" ? "" : source
        let reader = ScreenCaptions(engine: engine, item: item, core: bridge, worker: worker,
                                    key: key, language: source, region: ocrRegion)
        screen = reader
        translation.bind(key, core: bridge, worker: worker)
        reader.update = { [weak self] result in
            guard let self, self.binding == key else { return }
            self.display(result)
        }
    }

    func startCompanionOcr() {
        stopCompanionOcr()
        guard ocrCompanion, mode != 3, let bridge, let key = binding, engine != nil || item != nil else { return }
        companionID += 1
        let reader = ScreenCaptions(engine: engine, item: item, core: bridge, worker: worker,
                                    key: key, language: source, region: 1, companionID: companionID)
        companion = reader
        reader.companionUpdate = { [weak self, weak reader] text, lang in
            guard let self, let reader, self.companion === reader, self.binding == key else { return }
            self.handleCompanionText(text, language: lang ?? "und")
        }
    }

    func stopCompanionOcr() {
        companion?.stop()
        companion = nil
        companionTask?.cancel()
        companionTask = nil
        companionCache.removeAll()
        companionHeadline = ""
    }

    private func handleCompanionText(_ text: String?, language: String) {
        companionTask?.cancel()
        guard let text, !text.isEmpty else {
            companionHeadline = ""
            return
        }
        companionHeadline = text
        let targetLang = effectiveTarget
        guard translation.active, language != "und", let service = translation.connection,
              language.prefix(2) != targetLang.prefix(2) else { return }
        let cacheKey = language + "\0" + targetLang + "\0" + text
        if let cached = companionCache[cacheKey] {
            companionHeadline = cached
            return
        }
        companionTask = Task { @MainActor [weak self] in
            guard !Task.isCancelled,
                  let translated = try? await service.translate(text, language, targetLang, context: []),
                  !translated.isEmpty, !Task.isCancelled, let self,
                  self.translation.connection === service, self.effectiveTarget == targetLang else { return }
            if self.companionCache.count >= 24 { self.companionCache.removeAll() }
            self.companionCache[cacheKey] = translated
            self.companionHeadline = translated
        }
    }

    func dismissSnapshotBubbles() {
        snapshotTask?.cancel()
        snapshotTask = nil
        snapshotDismissTask?.cancel()
        snapshotDismissTask = nil
        snapshotTranslating = false
        snapshotNotice = nil
        snapshotBubbles = []
    }

    func translateCurrentScreen() {
        dismissSnapshotBubbles()
        guard translationFeatureEnabled else { return }
        guard engine != nil || item != nil else { return finishSnapshot("Frame unavailable") }
        snapshotTranslating = true
        let eng = engine
        let itm = item
        let srcLang = source
        let tgtLang = effectiveTarget
        let activeService = translation.connection
        let snapshotDeadline = ContinuousClock.now + .seconds(30)
        snapshotTask = Task { @MainActor [weak self] in
            guard let self else { return }
            let boxes = await ScreenCaptions.captureFullScreen(engine: eng, item: itm, language: srcLang)
            guard !Task.isCancelled else { return }
            if boxes.isEmpty {
                self.finishSnapshot("No text detected")
                return
            }
            let service: TranslationService?
            if let activeService {
                service = activeService
            } else {
                service = try? self.buildPreferredTranslationService()
            }
            guard let service else {
                self.finishSnapshot("Configure translation first")
                self.needsSetup = true
                return
            }
            defer {
                if activeService == nil { service.retire() }
            }
            let sameLanguage = srcLang != "auto" && srcLang.prefix(2).lowercased() == tgtLang.prefix(2).lowercased()
            let src = (srcLang == "auto" || sameLanguage) ? "und" : srcLang
            var results = [String?](repeating: nil, count: boxes.count)
            var timedOut = false
            var firstError: String?
            if service.backend == .offline || boxes.count <= 1 {
                for (index, box) in boxes.enumerated() {
                    guard !Task.isCancelled else { return }
                    if ContinuousClock.now >= snapshotDeadline {
                        timedOut = true
                        break
                    }
                    let clean = box.text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
                    guard !clean.isEmpty else { continue }
                    do {
                        results[index] = try await service.translate(clean, src, tgtLang, context: [])
                    } catch {
                        if firstError == nil { firstError = String(describing: error) }
                    }
                }
            } else {
                let maxConcurrent = 3
                await withTaskGroup(of: (Int, String?, String?).self) { group in
                    var next = 0
                    while next < min(maxConcurrent, boxes.count) {
                        let idx = next
                        let clean = boxes[idx].text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
                        group.addTask {
                            guard !Task.isCancelled, !clean.isEmpty else { return (idx, nil, nil) }
                            do {
                                let out = try await service.translate(clean, src, tgtLang, context: [])
                                return (idx, out, nil)
                            } catch {
                                return (idx, nil, String(describing: error))
                            }
                        }
                        next += 1
                    }
                    while let (idx, out, err) = await group.next() {
                        results[idx] = out
                        if firstError == nil, let err { firstError = err }
                        if ContinuousClock.now >= snapshotDeadline {
                            timedOut = true
                            group.cancelAll()
                            break
                        }
                        if !Task.isCancelled && next < boxes.count {
                            let nextIdx = next
                            let clean = boxes[nextIdx].text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
                            group.addTask {
                                guard !Task.isCancelled, !clean.isEmpty else { return (nextIdx, nil, nil) }
                                do {
                                    let nextOut = try await service.translate(clean, src, tgtLang, context: [])
                                    return (nextIdx, nextOut, nil)
                                } catch {
                                    return (nextIdx, nil, String(describing: error))
                                }
                            }
                            next += 1
                        }
                    }
                }
            }
            guard !Task.isCancelled else { return }
            var translated: [ScreenTextBox] = []
            for (index, box) in boxes.enumerated() {
                guard let output = results[index],
                      let label = box.translated(output),
                      !translated.contains(where: { label.duplicates($0) }) else { continue }
                translated.append(label)
            }
            TVEFlightRecorder.shared.record(
                "CAPTION",
                "snapshot boxes=\(boxes.count) translated=\(translated.count) backend=\(service.backend.rawValue) src=\(src) tgt=\(tgtLang) timedOut=\(timedOut) err=\(firstError ?? "none")"
            )
            self.snapshotBubbles = translated
            if translated.isEmpty {
                self.finishSnapshot("No translation returned")
            } else {
                self.finishSnapshot(nil)
            }
        }
    }

    private func buildPreferredTranslationService() throws -> TranslationService? {
        guard let bridge else { return nil }
        let backend = preferredTranslationBackend
        let config = try translationConfiguration(backend, target: effectiveTarget)
        let service = try TranslationService(core: bridge, origin: config.origin, model: config.model,
                                             backend: backend, vault: config.vault)
        service.prepareOffline()
        return service
    }
}
