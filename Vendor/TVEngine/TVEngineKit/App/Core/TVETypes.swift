import AVFoundation
import CoreMedia
import Foundation

enum MediaKind: Sendable, Hashable {
    case video
    case audio
}

struct TVERendererBackendErrorSummary: Sendable, Equatable {
    let domain: String
    let code: Int
    let reason: String
}

enum TVERendererBackendCloseResult: Sendable, Equatable {
    case succeeded
    case cancelled
    case failed(TVERendererBackendErrorSummary)
}

enum TVERendererBackendEnqueueResult: Sendable, Equatable {
    case acceptedSynchronously
    case pending(UInt64)
    case rejected
}

struct TVEPlaybackStats: Sendable, Equatable {
    var status: String = "idle"
    var currentTimeSeconds: Double = 0
    var rate: Float = 0
    var videoFrames: UInt64 = 0
    var submittedVideoFrames: UInt64 = 0
    var droppedVideoFrames: UInt64 = 0
    var audioSamples: UInt64 = 0
    var audioOnly = false
    var progressCount: UInt64 { audioOnly ? audioSamples : videoFrames }
    var outputReady: Bool { audioOnly ? audioSamples > 0 : isReadyForDisplay }
    var isReadyForDisplay: Bool = false
    var errorMessage: String? = nil
}

/// Synchronous, thread-safe snapshot of the player's monotonic render clock for subtitle alignment.
public struct TVERenderClockSnapshot: Sendable, Equatable {
    public let sessionID: UInt64
    public let sourceRevision: UInt64
    public let renderTime: CMTime
    public let seconds: Double
    public let rate: Float
    public let isPlaying: Bool
    public let hostUptimeNs: UInt64
    public let previewOrigin: CMTime?
    public let bufferedVideoEnd: CMTime?
    public let expectsVideo: Bool?

    public init(
        sessionID: UInt64,
        sourceRevision: UInt64,
        renderTime: CMTime,
        seconds: Double,
        rate: Float,
        isPlaying: Bool,
        hostUptimeNs: UInt64,
        previewOrigin: CMTime? = nil,
        bufferedVideoEnd: CMTime? = nil,
        expectsVideo: Bool? = nil
    ) {
        self.sessionID = sessionID
        self.sourceRevision = sourceRevision
        self.renderTime = renderTime
        self.seconds = seconds
        self.rate = rate
        self.isPlaying = isPlaying
        self.hostUptimeNs = hostUptimeNs
        self.previewOrigin = previewOrigin
        self.bufferedVideoEnd = bufferedVideoEnd
        self.expectsVideo = expectsVideo
    }
}

/// The clock is held before actuation. Media timestamps never include this delay.
public enum TVELiveAudioDelay: Sendable, Equatable {
    case off
    case fixed(milliseconds: UInt32)
    case calibration
    case translation(deadlineNs: UInt64)
}

/// Measurements are monotonic elapsed times, from speech arriving to a validated translation.
public struct TVELiveAudioCalibration: Sendable {
    public static let maximumWait: Duration = .seconds(10)
    public static let defaultDelay: UInt32 = 4_000

    private var samples: [UInt32] = []

    public init() {}

    /// Five samples may finish calibration early. Four suffice at the deadline.
    @discardableResult
    public mutating func record(milliseconds: UInt32) -> Bool {
        if (1...10_000).contains(milliseconds), samples.count < 5 {
            samples.append(milliseconds)
        }
        return samples.count == 5
    }

    public var hasEstimate: Bool { samples.count >= 4 }

    public func delay(previous: UInt32?) -> UInt32 {
        guard samples.count >= 4 else {
            return previous.map { min($0, 10_000) } ?? Self.defaultDelay
        }
        let sorted = samples.sorted()
        let slower = sorted[(sorted.count * 4 + 4) / 5 - 1]
        return padded(slower)
    }

    /// The first phrase of a reopened source can be as long as the slowest
    /// completed phrase on the previous session.
    public var recoveryDelay: UInt32? {
        guard hasEstimate, let slowest = samples.max() else { return nil }
        return padded(slowest)
    }

    private func padded(_ sample: UInt32) -> UInt32 {
        let rounded = ((sample + 350 + 249) / 250) * 250
        return min(10_000, max(1_000, rounded))
    }
}

/// Read-only compressed audio access unit tapped ahead of presentation with exact render PTS.
/// Decoupled from Rust's buffer lease so downstream ASR/translation never blocks playback.
public struct TVECaptionTimingSample: Sendable {
    public let video: Bool
    public let sessionID: UInt64
    public let sourceRevision: UInt64
    public let sourcePTS: Int64
    public let sourceScale: UInt32
    public let renderPTS: CMTime
    public let clock: CMTime
    public let uptimeNs: UInt64
}

public struct TVEAudioTapPacket: @unchecked Sendable {
    public let sessionID: UInt64
    public let sourceRevision: UInt64
    public let renderPTS: CMTime
    public let duration: CMTime
    public let ptsSeconds: Double
    public let durationSeconds: Double
    public let sampleRate: UInt32
    public let channels: UInt32
    public let codecFourCC: FourCharCode
    public let formatDescription: CMFormatDescription
    public let data: Data
}

/// Simple, thread-safe ingress slot reservation tracker for backpressure and clean Stop accounting.
final class TVEIngressSlotPool: @unchecked Sendable {
    let videoCapacity: Int
    let audioCapacity: Int
    private let lock = NSLock()
    private var videoUsed = 0
    private var audioUsed = 0
    private var onAvailable: (@Sendable () -> Void)?

    init(videoCapacity: Int = 64, audioCapacity: Int = 64) {
        self.videoCapacity = videoCapacity
        self.audioCapacity = audioCapacity
    }

    func setAvailabilityCallback(_ callback: (@Sendable () -> Void)?) {
        lock.withLock { onAvailable = callback }
    }

    func reserve(for kind: MediaKind) -> TVEPlaybackIngressReservation? {
        lock.withLock {
            switch kind {
            case .video:
                guard videoUsed < videoCapacity else { return nil }
                videoUsed += 1
            case .audio:
                guard audioUsed < audioCapacity else { return nil }
                audioUsed += 1
            }
            return TVEPlaybackIngressReservation(pool: self, kind: kind)
        }
    }

    fileprivate func release(kind: MediaKind) {
        let callback: (@Sendable () -> Void)? = lock.withLock {
            switch kind {
            case .video: videoUsed = max(0, videoUsed - 1)
            case .audio: audioUsed = max(0, audioUsed - 1)
            }
            return onAvailable
        }
        callback?()
    }

    var counts: (video: Int, audio: Int, total: Int) {
        lock.withLock { (videoUsed, audioUsed, videoUsed + audioUsed) }
    }
}

final class TVEPlaybackIngressReservation: @unchecked Sendable {
    private let pool: TVEIngressSlotPool
    private let kind: MediaKind
    private let lock = NSLock()
    private enum State { case reserved, transferred, released }
    private var state: State = .reserved

    init(pool: TVEIngressSlotPool, kind: MediaKind) {
        self.pool = pool
        self.kind = kind
    }

    func transfer(to targetKind: MediaKind) -> Bool {
        lock.withLock {
            guard state == .reserved, targetKind == kind else { return false }
            state = .transferred
            return true
        }
    }

    func cancel() {
        let shouldRelease = lock.withLock { () -> Bool in
            guard state == .reserved else { return false }
            state = .released
            return true
        }
        if shouldRelease { pool.release(kind: kind) }
    }

    func releaseTransferred() {
        let shouldRelease = lock.withLock { () -> Bool in
            guard state == .transferred else { return false }
            state = .released
            return true
        }
        if shouldRelease { pool.release(kind: kind) }
    }

    deinit {
        let shouldRelease = lock.withLock { () -> Bool in
            guard state != .released else { return false }
            state = .released
            return true
        }
        if shouldRelease { pool.release(kind: kind) }
    }
}
