// Host-only C bridge for SpeechEnhancementHost.py.
@_cdecl("reviewCurrentWindow")
public func reviewCurrentWindow(_ samples: UnsafePointer<Float>, count: Int32, ms: Int32,
                                output: UnsafeMutablePointer<Float>) -> Int32 {
    AcousticEventMonitor.classify(samples, count: Int(count), timeoutMs: Int(ms), scores: output) ? 1 : 0
}
