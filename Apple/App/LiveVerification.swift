import SwiftUI

extension LiveView {
    #if DEBUG && targetEnvironment(simulator)
    // Only run against the dedicated in-memory fixture, never a user catalogue.
    func measureDirectory() async {
        let output = URL.temporaryDirectory.appending(path: "directory-timing.txt")
        var samples = [Int]()
        do {
            for slot in 1...2 {
                var text = "#EXTM3U\n"
                for i in 0..<1000 {
                    text += "#EXTINF:-1 tvg-id=\"\(i)\" group-title=\"Sports Network\",Channel \(i)\nhttp://127.0.0.1:18767/\(slot)/\(i).m3u8\n"
                }
                model.apply(try model.request(["kind": "import", "slot": slot, "name": "Source \(slot)",
                                               "namespace": "bench", "text": text]))
            }
            guard model.channels.count == 1000, model.rawChannels.count == 2000,
                  let first = model.channels.first else { throw IPTVError.core("fixture") }
            var stages = [[String: Int]]()
            defer { DirectoryTiming.target = nil }
            for index in 0..<23 {
                navigation.live()
                remembered.removeAll()
                try await Task.sleep(for: .milliseconds(180))
                let target = index < 20 ? first : model.channels[[999, 500, 0][index - 20]]
                if index >= 20 { remembered[.regular] = target.id }
                DirectoryTiming.target = target.id
                DirectoryTiming.marks = [:]
                let start = DispatchTime.now().uptimeNanoseconds
                DirectoryTiming.start = start
                openPanel(.channels)
                while DirectoryTiming.marks["focus"] == nil || remembered[.regular] != target.id {
                    try await Task.sleep(for: .milliseconds(2))
                    if DispatchTime.now().uptimeNanoseconds - start > 2_000_000_000 { throw IPTVError.core("focus") }
                }
                if index < 20 { samples.append(Int((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)) }
                stages.append(DirectoryTiming.marks)
                DirectoryTiming.target = nil
            }
            let result = "open to first channel focus ms \(samples) P95 \(samples.sorted()[18])"
            try JSONEncoder().encode(stages).write(to: output.deletingLastPathComponent().appending(path: "directory-stages.json"))
            try result.write(to: output, atomically: true, encoding: .utf8)
        } catch {
            try? "FAIL \(error) \(samples)".write(to: output, atomically: true, encoding: .utf8)
        }
    }
    #endif

    #if DEBUG
    func runPlaybackVerification() async {
        let arguments = ProcessInfo.processInfo.arguments
        guard let index = arguments.firstIndex(of: "--verify-playback"), arguments.count >= index + 3 else { return }
        let first = await model.importSource(slot: 1, name: "A", namespace: "fixture", address: arguments[index + 1])
        let second = await model.importSource(slot: 2, name: "B", namespace: "fixture", address: arguments[index + 2])
        let channel = model.channels.first { $0.name == "Fixture News" && $0.line_count == 2 }
        let expectsExhaustion = arguments.contains("--expect-exhausted")
        let expectsPrimaryOutput = arguments.contains("--expect-primary-output")
        let expectsPrimaryOnly = arguments.contains("--expect-primary-only")
        if first, second, let channel {
            model.select(channel)
            returnToLive()
            let deadline = ContinuousClock.now + .seconds(30)
            while !Task.isCancelled, ContinuousClock.now < deadline {
                let expectedSource = expectsPrimaryOnly ? "A" : "B"
                if model.status == .playing, model.activeSource == expectedSource { break }
                if case .failed = model.status { break }
                try? await Task.sleep(for: .milliseconds(150))
            }
        }
        let trace = model.playbackTrace
        let result: Bool
        if expectsExhaustion {
            if case let .failed(failure) = model.status {
                result = failure.lineCount > 1 && failure.reason != "playback_fail_release"
                    && trace.contains { $0.contains(" start ") && $0.hasSuffix(" B") }
            } else {
                result = false
            }
        } else if expectsPrimaryOnly {
            result = model.activeSource == "A" && model.status == .playing
                && !trace.contains { $0.contains(" start 2 B") }
        } else {
            result = model.activeSource == "B" && model.status == .playing
                && (!expectsPrimaryOutput || trace.contains { $0.contains(" playing 1 ") })
        }
        model.stop()
        let stopped = model.media.player.currentItem == nil && model.status == .idle
        let pass = first && second && channel != nil && result && stopped
        let report = (pass ? "PASS" : "FAIL")
            + "\nimports: \(first), \(second); merged: \(channel != nil); stopped: \(stopped)\n"
            + (model.importError ?? "") + "\n" + model.playbackTrace.joined(separator: "\n")
        if let support = try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true) {
            do {
                try report.write(to: support.appending(path: "p1-playback-result.txt"), atomically: true, encoding: .utf8)
            } catch {
                print("Unable to write playback verification result")
            }
        }
    }
    #endif
}
