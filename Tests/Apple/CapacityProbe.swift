// Isolated test app entry point. Never link into the normal application.
@main
struct CapacityProbe: App {
    @State private var status = "正在测试模拟频道和节目…"

    var body: some Scene {
        WindowGroup {
            Text(verbatim: status)
                .task {
                    let result = await Self.measure()
                    status = result
                    print(result)
                    try? result.write(to: URL.cachesDirectory.appending(path: "capacity.txt"),
                                      atomically: true, encoding: .utf8)
                }
        }
    }

    @MainActor static func measure() async -> String {
        let source = Bundle.main.bundleURL.appending(path: "fixture")
        let root = URL.temporaryDirectory.appending(path: UUID().uuidString)
        let path = root.appending(path: "test.sqlite").path
        let start = DispatchTime.now().uptimeNanoseconds
        var index = 0
        var times = [UInt64]()
        var directory = ChannelDirectory()
        do {
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: root) }
            let data = try Data(contentsOf: source.appending(path: "cases.json"))
            let cases = try JSONSerialization.jsonObject(with: data) as! [[String: Any]]
            let core = try CoreBridge(path: path)
            for step in cases {
                index += 1
                await Task.yield()
                try autoreleasepool {
                    var request = step["request"] as! [String: Any]
                    let expected = step["expected"] as? String
                    let kind = request["kind"] as? String
                    let begin = DispatchTime.now().uptimeNanoseconds
                    do {
                        if let file = request["file"] as? String {
                            let validation = request["validation"] as! [String: Any]
                            let update = GuideImport(id: 1, name: "Test", namespace: "test", credential_ref: "unused",
                                expected_revision: request["expected_revision"] as! UInt64, replacement_version: nil,
                                file: source.appending(path: file).path,
                                validation: GuideValidation(checked: validation["checked"] as! Int64, etag: nil, modified: nil))
                            let feed = try CoreBridge.importGuide(path: path, update: update)
                            guard expected == "revision \(feed.revision)" else { throw IPTVError.core("unexpected revision") }
                            return
                        }
                        if let file = request.removeValue(forKey: "playlist") as? String {
                            request["text"] = try String(contentsOf: source.appending(path: file), encoding: .utf8)
                        }
                        let reply = try core.call(request)
                        if let channels = reply.channels, let raw = reply.raw_channels, let sections = reply.directory {
                            directory = ChannelDirectory(sections, channels: channels, raw: raw)
                            let count = expected == "directory 1" ? 1 : 2
                            guard channels.count == 6000, raw.count == count * 6000,
                                  directory.locations.count == channels.count + raw.count,
                                  channels.allSatisfy({ $0.line_count == count }) else { throw IPTVError.core("directory") }
                        } else if let page = reply.guide_page, let wanted = step["expected"] as? [Any] {
                            guard page.offset == (request["offset"] as? Int ?? 0), page.total == wanted[0] as! Int, page.truncated == wanted[1] as! Bool,
                                  page.reference == wanted[2] as! Int64, page.programmes.count == 50,
                                  page.programmes.allSatisfy({ $0.live && $0.title.hasPrefix("节目 \(page.reference) ") })
                            else { throw IPTVError.core("airings") }
                            if kind == "advanceProgrammes" { times.append(DispatchTime.now().uptimeNanoseconds - begin) }
                        } else if expected != "close" && expected != "trim" { throw IPTVError.core("missing result") }
                    } catch IPTVError.core(let error) where expected == error { return }
                }
            }
            var usage = rusage()
            getrusage(RUSAGE_SELF, &usage)
            let elapsed = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
            guard times.count == 71, directory.locations.count == 18000 else { return "FAIL incomplete" }
            return "PASS \(index) steps, \(elapsed) ms, tick p95 \(times.sorted()[67]/1000) us, peak RSS \(usage.ru_maxrss) bytes"
        } catch { return "FAIL step \(index) \(error)" }
    }
}
