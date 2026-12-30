#if DEBUG
import Foundation
import OSLog

enum GuideTiming {
    private static let logger = Logger(subsystem: "local.beck.iptvrebuild", category: "GuideTiming")

    static func run(path: String, owners: [(Int, String)], independent: Set<Int>) {
        guard path != ":memory:", FileManager.default.fileExists(atPath: path + ".guide.sqlite") else {
            failure("missingGuideDatabase")
            return
        }
        do {
            // This handle has its own in-memory indexes and SQLite TEMP ownership
            // table. Measurements never replace the foreground guide's state.
            let bridge = try CoreBridge(path: path)
            _ = try bridge.call(["kind": "guideOwners", "owners": owners.map { [$0.0, $0.1] as [Any] }])
            let request: [String: Any] = ["kind": "guideReport", "now": Int64(Date.now.timeIntervalSince1970)]
            let clock = ContinuousClock()
            func sample() throws -> (GuideReport, Int64) {
                let start = clock.now
                guard let report = try bridge.call(request).guide_report else {
                    throw IPTVError.core("guideUnavailable")
                }
                let time = start.duration(to: clock.now).components
                return (report, time.seconds * 1_000_000 + time.attoseconds / 1_000_000_000_000)
            }
            let (first, firstTime) = try sample()
            var repeated: [Int64] = []
            for _ in 0..<4 {
                let (report, elapsed) = try sample()
                guard report.version == first.version else { return failure("guideChanged") }
                repeated.append(elapsed)
            }
            record([
                "status": "finished", "operation": "guideReport",
                "first_us": firstTime, "repeated_us": repeated,
                "feeds": first.feeds.count,
                "independent": first.feeds.filter { independent.contains($0.id) }.count,
                "channels": first.total, "live": first.live
            ])
        } catch {
            failure("report")
        }
    }

    static func failure(_ stage: String) {
        record(["status": "failed", "stage": stage])
    }

    private static func record(_ fields: [String: Any]) {
        do {
            let url = URL.cachesDirectory.appending(path: "GuideTimingResult.json")
            try JSONSerialization.data(withJSONObject: fields).write(to: url, options: .atomic)
        } catch {
            logger.error("Could not write the guide timing result")
        }
    }
}
#endif
