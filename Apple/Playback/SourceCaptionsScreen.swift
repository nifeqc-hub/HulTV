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
            let src = srcLang == "auto" ? "und" : srcLang
            var results = [String?](repeating: nil, count: boxes.count)
            if service.backend == .offline || boxes.count <= 1 {
                for (index, box) in boxes.enumerated() {
                    guard !Task.isCancelled else { return }
                    results[index] = try? await service.translate(box.text, src, tgtLang, context: [])
                }
            } else {
                let maxConcurrent = 3
                await withTaskGroup(of: (Int, String?).self) { group in
                    var next = 0
                    while next < min(maxConcurrent, boxes.count) {
                        let idx = next
                        let text = boxes[idx].text
                        group.addTask {
                            guard !Task.isCancelled else { return (idx, nil) }
                            let out = try? await service.translate(text, src, tgtLang, context: [])
                            return (idx, out)
                        }
                        next += 1
                    }
                    while let (idx, out) = await group.next() {
                        results[idx] = out
                        if !Task.isCancelled && next < boxes.count {
                            let nextIdx = next
                            let text = boxes[nextIdx].text
                            group.addTask {
                                guard !Task.isCancelled else { return (nextIdx, nil) }
                                let nextOut = try? await service.translate(text, src, tgtLang, context: [])
                                return (nextIdx, nextOut)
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
            self.snapshotBubbles = translated
            self.finishSnapshot(translated.isEmpty ? "No translation returned" : nil)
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
