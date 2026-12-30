import TVEngineKit
import AVFoundation
import Foundation

// A single, user-started trace. Keep all file operations off playback queues.
final class CaptionDiagnostics: @unchecked Sendable {
    static let shared = CaptionDiagnostics()
    static let duration: Duration = .seconds(120)
    static let extendedDuration: Duration = .seconds(1_200)
    static let durationOptions = [2, 5, 10, 20]
    typealias Fields = [String: String]

    private let lock = NSLock()
    private let writer = DispatchQueue(label: "iptv.caption.diagnostics", qos: .utility)
    private var deadline: ContinuousClock.Instant?
    private var events: [Fields] = []
    private var lastAudio: (session: UInt64, revision: UInt64, uptime: UInt64)?
    private var limit = 1600
    private var discarded = 0

    var active: Bool { lock.withLock { deadline.map { $0 > .now } ?? false } }

    func start(_ fields: Fields, duration: Duration = CaptionDiagnostics.duration) {
        lock.withLock {
            deadline = .now + duration
            limit = 800 * max(2, min(20, Int(duration.components.seconds / 60)))
            lastAudio = nil
            events = []
            discarded = 0
            append("start", fields, DispatchTime.now().uptimeNanoseconds)
        }
    }

    func record(_ event: String, _ fields: @autoclosure () -> Fields) {
        let status: String? = lock.withLock {
            guard deadline.map({ $0 > .now }) == true else { return nil }
            let values = fields()
            append(event, values, DispatchTime.now().uptimeNanoseconds)
            switch event {
            case "translation_finished" where values["outcome"] != "returned":
                return "translation_\(values["outcome"] ?? "failed") ticket=\(values["ticket"] ?? "-")"
            case "translation_submission" where values["status"] != "queued":
                return "translation_\(values["status"] ?? "failed") ticket=\(values["ticket"] ?? "-")"
            case "translation_cancelled", "recognition_failed", "missed_display_window":
                return event
            default: return nil
            }
        }
        if let status { TVEFlightRecorder.shared.record("CAPTION_LIVE", status) }
    }

    // Read the core's per-request decisions before an empty frame can be
    // discarded by the UI. A normally completed subtitle is not a drop.
    func speechDrops(_ drops: [CoreReply.SpeechDrop], epoch: UInt64, revision: UInt64) {
        for drop in drops {
            record("speech_drop", [
                "stage": "timeline", "reason": drop.reason,
                "epoch": String(epoch), "revision": String(revision),
                "cue_id": String(drop.cue_id), "cue_revision": String(drop.cue_revision),
                "start_us": String(drop.start_us), "end_us": String(drop.end_us),
                "deadline_us": String(drop.deadline_us), "clock_us": drop.clock_us.map(String.init) ?? ""
            ])
        }
    }

    func overlay(_ fields: Fields) {
        let measurement: String? = lock.withLock {
            guard deadline.map({ $0 > .now }) == true else { return nil }
            let now = DispatchTime.now().uptimeNanoseconds
            append("overlay_changed", fields, now)
            guard let ticket = fields["translation_id"], fields["rows"] != "0",
                  let ticks = fields["clock_pts"].flatMap(Double.init),
                  let scale = fields["clock_scale"].flatMap(Double.init), scale > 0 else { return nil }
            let recent = events.suffix(512).reversed().filter {
                $0["ticket"] == ticket && $0["epoch"] == fields["epoch"] && $0["revision"] == fields["revision"]
            }
            guard let requested = recent.first(where: { $0["event"] == "translation_requested" }),
                  let onset = requested["speech_start_us"].flatMap(Double.init) else { return nil }
            let renderClockMs = ticks / scale * 1_000
            guard let clockMs = Int(exactly: renderClockMs.rounded()),
                  let skewMs = Int(exactly: (renderClockMs - onset / 1_000).rounded()) else { return nil }
            let replyAt = recent.first { $0["event"] == "translation_finished" }?["uptime_ns"].flatMap(UInt64.init)
            let replyToView = replyAt.flatMap { $0 <= now ? (now - $0) / 1_000_000 : nil }
            let replyText = replyToView.map(String.init) ?? "-"
            return "shown ticket=\(ticket) clock_ms=\(clockMs) offset_ms=\(skewMs) reply_to_view_ms=\(replyText)"
        }
        if let measurement { TVEFlightRecorder.shared.record("CAPTION_LIVE", measurement) }
    }

    func audio(_ packet: TVEAudioTapPacket, preview: Bool) -> UInt64? {
        lock.withLock {
            guard deadline.map({ $0 > .now }) == true else { return nil }
            let now = DispatchTime.now().uptimeNanoseconds
            if let lastAudio, lastAudio.session == packet.sessionID,
               lastAudio.revision == packet.sourceRevision,
               now - lastAudio.uptime < 500_000_000 { return now }
            lastAudio = (packet.sessionID, packet.sourceRevision, now)
            append("audio_input", [
                "epoch": String(packet.sessionID), "revision": String(packet.sourceRevision),
                "pts": String(packet.renderPTS.value), "scale": String(packet.renderPTS.timescale),
                "tap": preview ? "preview" : "render"
            ], now)
            return now
        }
    }

    private func append(_ event: String, _ fields: Fields, _ uptime: UInt64) {
        guard events.count < limit else { discarded += 1; return }
        var row = fields.mapValues { String($0.unicodeScalars.prefix(320)) }
        row["event"] = event
        row["uptime_ns"] = String(uptime)
        events.append(row)
    }

    func finish() {
        let report: [Fields]? = lock.withLock {
            guard deadline != nil else { return nil }
            deadline = nil
            let result = events + [["event": "stop", "discarded": String(discarded),
                                    "uptime_ns": String(DispatchTime.now().uptimeNanoseconds)]]
            events = []
            return result
        }
        guard let report else { return }
        writer.async {
            do {
                let folder = URL.cachesDirectory.appending(path: "IPTV", directoryHint: .isDirectory)
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                let url = folder.appending(path: "caption-diagnostics.json")
                try JSONEncoder().encode(report).write(to: url, options: [.atomic])
                TVEFlightRecorder.shared.record("CAPTION_DIAGNOSTIC", "saved events=\(report.count)")
            } catch {
                TVEFlightRecorder.shared.record("CAPTION_DIAGNOSTIC", "save failed")
            }
        }
    }
}

extension SourceCaptions {
    func startDiagnostics(duration: Duration) {
        guard !diagnosticRunning, subtitlesFeatureEnabled || translationFeatureEnabled else { return }
        var fields = ["wall_unix_s": String(Date.now.timeIntervalSince1970),
                      "source": source, "target": effectiveTarget, "mode": String(mode),
                      "duration_s": String(duration.components.seconds)]
        #if NANO_CAPTION_QA
        if SemanticPlaybackQA.asrComparison && SemanticPlaybackQA.active {
            fields["recognizer"] = SemanticPlaybackQA.useNano ? "nano" : "whisper"
        }
        #endif
        CaptionDiagnostics.shared.start(fields, duration: duration)
        TVEFlightRecorder.shared.record("CAPTION_DIAGNOSTIC", "started duration=\(duration.components.seconds)s")
        diagnosticRunning = true
        bindDiagnosticTiming()
        diagnosticTimer = Task { [weak self] in
            do { try await Task.sleep(for: duration) } catch { return }
            self?.finishDiagnostics()
        }
    }

    func bindDiagnosticTiming() {
        guard diagnosticRunning else { return }
        engine?.onCaptionTiming = { sample in
            CaptionDiagnostics.shared.record(sample.video ? "video_enqueue" : "audio_enqueue", [
                "epoch": String(sample.sessionID), "revision": String(sample.sourceRevision),
                "source_pts": String(sample.sourcePTS), "source_scale": String(sample.sourceScale),
                "render_pts": String(sample.renderPTS.value), "render_scale": String(sample.renderPTS.timescale),
                "clock_pts": String(sample.clock.value), "clock_scale": String(sample.clock.timescale),
                "enqueue_ns": String(sample.uptimeNs)
            ])
        }
    }

    func finishDiagnostics() {
        engine?.onCaptionTiming = nil
        diagnosticTimer?.cancel()
        diagnosticTimer = nil
        diagnosticRunning = false
        CaptionDiagnostics.shared.finish()
    }

    func traceDiagnosticView(_ blocks: [[String]]) {
        guard CaptionDiagnostics.shared.active else { return }
        var fields = diagnosticFields(rows)
        let visible = blocks.filter { !$0.isEmpty }
        fields["rows"] = String(visible.count)
        fields["layout_lines"] = String(visible.reduce(0) { $0 + $1.count })
        fields["text"] = visible.flatMap { $0 }.joined(separator: "\n")
        if visible.count < blocks.count { fields["layout_hidden"] = String(blocks.count - visible.count) }
        if blocks.last?.isEmpty == false { fields["translation_id"] = shownTranslation.map(String.init) }
        fields["cue_pts_us"] = presentationCue.map { String($0.pts) }
        CaptionDiagnostics.shared.overlay(fields)
    }

    func diagnosticFields(_ lines: [CaptionLine]) -> CaptionDiagnostics.Fields {
        var fields = ["rows": String(lines.count), "text": lines.map(\.body).joined(separator: "\n")]
        if let clock = engine?.currentRenderClock(), clock.renderTime.isNumeric {
            fields["clock_pts"] = String(clock.renderTime.value)
            fields["clock_scale"] = String(clock.renderTime.timescale)
            fields["epoch"] = String(clock.sessionID)
            fields["revision"] = String(clock.sourceRevision)
            fields["playing"] = String(clock.isPlaying)
        } else if let clock = item?.currentTime(), clock.isNumeric {
            fields["clock_pts"] = String(clock.value)
            fields["clock_scale"] = String(clock.timescale)
        }
        return fields
    }

    func activateDiagnosticTranslationIfRequested() {
        guard let duration = diagnosticLaunchDuration else { return }
        if diagnosticTranslationRequested {
            diagnosticTranslationRequested = false
            #if SPEECH_PAUSE_QA
            if SemanticPlaybackQA.active {
                source = SemanticPlaybackQA.source
                target = SemanticPlaybackQA.target
                mode = 2
                translationFeatureEnabled = true
            }
            #endif
            if !translation.active && startTranslation() { return }
        }
        diagnosticLaunchDuration = nil
        startDiagnostics(duration: duration)
    }

    func captureDelayStartupIfRequested() {
        guard let duration = diagnosticLaunchDuration else { return }
        diagnosticLaunchDuration = nil
        startDiagnostics(duration: duration)
    }
}
