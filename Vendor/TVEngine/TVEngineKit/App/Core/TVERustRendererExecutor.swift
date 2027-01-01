import AudioToolbox
import AVFoundation
import CoreMedia
import Foundation
import TVERustBuffer
import VideoToolbox

// Keep the existing HostFailure retry policy while exposing evidence from
// the failing renderer. Raw VideoToolbox statuses remain in the recorder.
enum TVERendererFailure: String, Error {
    case unsupported = "codec-unsupported"
    case decode = "decode-failed"
    case videoOutput = "surface-lost"
    case audioOutput = "player-error"

    static func videoDecode(_ status: OSStatus) -> Self {
        switch status {
        case kVTCouldNotFindVideoDecoderErr, kVTVideoDecoderUnsupportedDataFormatErr: return .unsupported
        default: return .decode
        }
    }
}

struct TVERustCodecCloseReceipt: Sendable {
    let finishStatus: OSStatus?
    let waitStatus: OSStatus?
    let codecIdle: Bool

    var result: TVERendererBackendCloseResult {
        let errors = [finishStatus, waitStatus].compactMap { $0 }.filter { $0 != noErr }
        // Backgrounding can invalidate the decoder before its final wait.
        // Accept that only after invalidation and the queued callbacks have drained.
        guard let code = errors.first(where: { $0 != kVTInvalidSessionErr || !codecIdle }) else {
            return .succeeded
        }
        return .failed(TVERendererBackendErrorSummary(
            domain: "VideoToolbox",
            code: Int(code),
            reason: "finish=\(finishStatus.map(String.init) ?? "not-called") wait=\(waitStatus.map(String.init) ?? "not-called")"
        ))
    }
}

/// Mechanical codec/output executor on the renderer serial queue.
/// At most one pending sample per track; Rust remains the sole accepted/credit authority.
final class TVERustRendererExecutor: @unchecked Sendable {
    final class Pending: @unchecked Sendable {
        let sample: CMSampleBuffer
        let info: TVERustMediaSampleContext
        let slot: TVEPlaybackIngressReservation
        init(sample: CMSampleBuffer, info: TVERustMediaSampleContext, slot: TVEPlaybackIngressReservation) {
            self.sample = sample
            self.info = info
            self.slot = slot
        }
    }

    private final class DecodeInput: @unchecked Sendable {
        let owner: TVERustRendererExecutor
        let info: TVERustMediaSampleContext
        let slot: TVEPlaybackIngressReservation
        let sourceFormat: CMFormatDescription?
        init(owner: TVERustRendererExecutor, info: TVERustMediaSampleContext, slot: TVEPlaybackIngressReservation) {
            self.sourceFormat = owner.formats[.video]
            self.owner = owner
            self.info = info
            self.slot = slot
        }
    }

    private static let maxDecodeInFlight = 24
    private static let maxPendingVideos = 24
    private static let bFrameReorderDepth = 8

    let binding: MediaRendererBinding
    private weak var host: TVERustMediaHost?
    private let queue: DispatchQueue
    private let videoLayer: AVSampleBufferDisplayLayer
    private let audioRenderer: AVSampleBufferAudioRenderer
    /// 0 = auto, 1 = stereo, 2 = left channel (L->L+R), 3 = right channel (R->L+R).
    var audioChannelMode: Int = 0 {
        didSet {
            if audioChannelMode == 0 && !autoStereoPcmFallback {
                dualMonoRouter?.reset()
            }
        }
    }
    /// Engaged automatically in Auto mode (0) if AVSampleBufferAudioRenderer rejects a
    /// multichannel/mid-stream channel-change compressed buffer, falling back to 2.0 PCM.
    private var autoStereoPcmFallback = false
    private var lastAudioChannelCount: UInt32 = 0
    private var dualMonoRouter: TVEDualMonoAudioRouter?
    private let report: @Sendable (MediaOutputFactKind, TVERustMediaSampleContext, CMSampleBuffer) -> Bool
    private var formats: [MediaKind: CMFormatDescription]
    private var configurationDigests: [MediaKind: Data]
    private var initializationDigests: [MediaKind: Data]
    private struct FormatChoice {
        let format: CMFormatDescription
        let compatibleBase: CMFormatDescription?
        let initDigest: Data
    }
    private var knownFormats: [MediaKind: [Data: FormatChoice]] = [:]
    private var decoder: VTDecompressionSession?
    private var decodeInFlight = 0
    private var consecutiveDecodeErrors = 0
    private var hasBFrames = false
    private var pendingVideos: [Pending] = []
    private var pendingAudio: Pending?
    private var closing = false
    private var finalVideoFlushed = false
    static let presentationTag = "com.tvengine.presentation" as CFString
    var observedRevision: UInt64 = 0

    var previewAudioFormats: [Data: CMFormatDescription] {
        knownFormats[.audio]?.mapValues { $0.format } ?? [:]
    }

    init(
        binding: MediaRendererBinding,
        host: TVERustMediaHost,
        queue: DispatchQueue,
        videoLayer: AVSampleBufferDisplayLayer,
        audioRenderer: AVSampleBufferAudioRenderer,
        initializations: [MediaInitialization],
        report: @escaping @Sendable (MediaOutputFactKind, TVERustMediaSampleContext, CMSampleBuffer) -> Bool
    ) throws {
        self.binding = binding
        self.host = host
        self.queue = queue
        self.videoLayer = videoLayer
        self.audioRenderer = audioRenderer
        self.report = report

        var formats: [MediaKind: CMFormatDescription] = [:]
        var configurations: [MediaKind: Data] = [:]
        var initializationsByKind: [MediaKind: Data] = [:]
        var known: [MediaKind: [Data: FormatChoice]] = [:]
        for initialization in initializations {
            let kind: MediaKind = initialization.kind == .video ? .video : .audio
            let choice = try Self.makeFormatDescription(for: initialization)
            guard formats[kind] == nil else { throw CoreError.InvalidIdentity }
            formats[kind] = choice.format
            configurations[kind] = initialization.configurationDigest
            initializationsByKind[kind] = initialization.digest
            var table = known[kind] ?? [:]
            table[initialization.configurationDigest] = choice
            known[kind] = table
        }
        guard formats[.video] != nil || formats[.audio] != nil else { throw CoreError.Unsupported }
        self.formats = formats
        self.configurationDigests = configurations
        self.initializationDigests = initializationsByKind
        self.knownFormats = known
    }

    private static func makeFormatDescription(for initialization: MediaInitialization) throws -> FormatChoice {
        var compatibleBase: CMFormatDescription?
        let kind: MediaKind = initialization.kind == .video ? .video : .audio
        let format: CMFormatDescription? = initialization.configuration.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            guard let address = bytes.baseAddress,
                  let count = Int32(exactly: bytes.count), count > 0 else { return nil }
            if kind == .video {
                let base: CMFormatDescription?
                switch initialization.codec {
                case .h264:
                    base = tve_owned_copy_avc_format(address, count)
                case .hevc:
                    base = tve_owned_copy_hevc_format(address, count)
                case .av1:
                    guard let w = Int32(exactly: initialization.width),
                          let h = Int32(exactly: initialization.height) else { return nil }
                    base = tve_owned_copy_av1_format(address, count, w, h)
                case .vp9:
                    guard let w = Int32(exactly: initialization.width),
                          let h = Int32(exactly: initialization.height) else { return nil }
                    base = tve_owned_copy_vp9_format(address, count, w, h)
                case .mpeg2:
                    guard let w = Int32(exactly: initialization.width),
                          let h = Int32(exactly: initialization.height) else { return nil }
                    base = tve_owned_copy_mpeg2_format(w, h)?.takeRetainedValue()
                default:
                    return nil
                }
                guard let base, let color = initialization.colorInfo else { return base }
                let mdcv = color.masteringDisplay ?? Data()
                let clli = color.contentLightLevel ?? Data()
                let colored: CMFormatDescription = mdcv.withUnsafeBytes { mRaw in
                    clli.withUnsafeBytes { cRaw in
                        let mPtr = mdcv.isEmpty ? nil : mRaw.bindMemory(to: UInt8.self).baseAddress
                        let cPtr = clli.isEmpty ? nil : cRaw.bindMemory(to: UInt8.self).baseAddress
                        return tve_owned_copy_video_format_with_color(
                            base,
                            color.primaries,
                            color.transfer,
                            color.matrix,
                            color.fullRange,
                            mPtr,
                            Int32(mdcv.count),
                            cPtr,
                            Int32(clli.count)
                        ) ?? base
                    }
                }
                guard color.dynamicRange == .dolbyVision else { return colored }
                guard initialization.codec == .hevc, let config = color.dolbyVisionConfig,
                      (5...64).contains(config.count), let profile = color.dolbyVisionProfile,
                      config[2] >> 1 == profile, config[3] & 7 == 5 else { return nil }
                let compatible = profile == 8 && [1, 2, 4].contains(config[4] >> 4)
                let native: CMFormatDescription? = config.withUnsafeBytes { raw in
                    guard let ptr = raw.bindMemory(to: UInt8.self).baseAddress else { return nil }
                    return tve_owned_copy_dolby_format(colored, ptr, Int32(config.count))
                }
                if let native {
                    if compatible { compatibleBase = colored }
                    return native
                }
                return compatible ? colored : nil
            }
            guard let sampleRate = Int32(exactly: initialization.sampleRate),
                  let channels = Int32(exactly: initialization.channels) else { return nil }
            switch initialization.codec {
            case .mp2:
                return tve_owned_copy_mp2_format(sampleRate, channels)
            case .mp3:
                return tve_owned_copy_mp3_format(sampleRate, channels)
            case .ac3:
                return tve_owned_copy_ac3_format(sampleRate, channels)
            case .eac3:
                return tve_owned_copy_eac3_format(sampleRate, channels)
            case .opus:
                return tve_owned_copy_opus_format(sampleRate, channels)
            case .flac:
                return tve_owned_copy_flac_format(address, count, sampleRate, channels)
            case .pcm:
                return tve_owned_copy_pcm_format(address, count, sampleRate, channels)
            case .dts:
                return nil
            default:
                return tve_owned_copy_aac_format(address, count, sampleRate, channels)
            }
        }
        guard let format else { throw TVERustMediaFailure.platform("native-format-create") }
        return FormatChoice(format: format, compatibleBase: compatibleBase, initDigest: initialization.digest)
    }

    // VideoToolbox callbacks post back to this queue. Yield between checks
    // so old output can reach the renderer before acknowledging a new format.
    func transition(to items: [MediaInitialization],
                    completion: @escaping @Sendable (Result<Void, Error>) -> Void) {
        do {
            try registerFormats(items)
            let video = items.first(where: { $0.kind == .video })
            let changed = video?.configurationDigest != configurationDigests[.video]
                || video?.digest != initializationDigests[.video]
            if changed { try finishDelayedVideo() }
            awaitHandoff(replaceVideo: changed, until: .now() + .seconds(4), completion: completion)
        } catch { completion(.failure(error)) }
    }

    private func finishDelayedVideo() throws {
        guard let decoder else { return }
        let status = VTDecompressionSessionFinishDelayedFrames(decoder)
        if status != noErr { throw TVERustMediaFailure.status(status) }
    }

    func flushFinalVideoIfNeeded() throws {
        guard !closing, !finalVideoFlushed, decodeInFlight > 0, let host else { return }
        var mask: UInt64 = 0
        guard tve_rust_final_drain(1, host.scopeHandle, &mask) == 0, mask & 1 != 0 else { return }
        try finishDelayedVideo()
        finalVideoFlushed = true
    }

    private func awaitHandoff(replaceVideo: Bool, until deadline: DispatchTime,
                              completion: @escaping @Sendable (Result<Void, Error>) -> Void) {
        guard !closing, host?.isCancelled == false else {
            completion(.failure(CoreError.Revoked))
            return
        }
        if !pendingVideos.isEmpty { drainVideo() }
        if pendingAudio != nil { drainAudio() }
        if pendingAudio == nil && (!replaceVideo || (decodeInFlight == 0 && pendingVideos.isEmpty)) {
            if replaceVideo, let decoder {
                VTDecompressionSessionInvalidate(decoder)
                self.decoder = nil
                hasBFrames = false
            }
            completion(.success(()))
        } else if DispatchTime.now() >= deadline {
            completion(.failure(CoreError.Expired))
        } else {
            queue.asyncAfter(deadline: .now() + .milliseconds(10)) { [self] in
                awaitHandoff(replaceVideo: replaceVideo, until: deadline, completion: completion)
            }
        }
    }

    func registerFormats(_ initializations: [MediaInitialization]) throws {
        dispatchPrecondition(condition: .onQueue(queue))
        // Only the current and incoming descriptions can be referenced across
        // the ingress barrier. In-flight samples retain their own source format.
        var next: [MediaKind: [Data: FormatChoice]] = [:]
        for initialization in initializations {
            let kind: MediaKind = initialization.kind == .video ? .video : .audio
            guard next[kind] == nil else { throw CoreError.InvalidIdentity }
            var table: [Data: FormatChoice] = [:]
            if let key = configurationDigests[kind], let active = knownFormats[kind]?[key],
               active.initDigest == initializationDigests[kind] {
                table[key] = active
            }
            let key = initialization.configurationDigest
            if let cached = knownFormats[kind]?[key], cached.initDigest == initialization.digest {
                table[key] = cached
            } else {
                table[key] = try Self.makeFormatDescription(for: initialization)
            }
            next[kind] = table
        }
        guard !next.isEmpty else { throw CoreError.InvalidState }
        knownFormats = next
#if DEBUG
        TVEFlightRecorder.shared.record("DECODER", "format-cache entries=\(next.values.reduce(0) { $0 + $1.count })")
#endif
    }

    func pendingMediaFacts() throws -> (MediaPendingSample?, MediaPendingSample?, UInt32) {
        dispatchPrecondition(condition: .onQueue(queue))
        func fact(_ pending: Pending?) throws -> MediaPendingSample? {
            guard let pending else { return nil }
            return MediaPendingSample(
                token: pending.info.packet.token,
                pts: try tveRustRational(pending.sample.presentationTimeStamp),
                duration: try tveRustRational(pending.sample.duration)
            )
        }
        guard let count = UInt32(exactly: decodeInFlight) else { throw CoreError.Overflow }
        return (try fact(pendingVideos.first), try fact(pendingAudio), count)
    }

    private var dataActive: Bool {
        guard !closing, let host, !host.isCancelled, let scope = host.currentScope() else { return false }
        let snapshot = scope.snapshot()
        if snapshot.revoked {
            host.fail(snapshot.firstError ?? CoreError.Revoked)
            return false
        }
        return true
    }

    var available: [MediaKind] {
        guard dataActive else { return [] }
        var result: [MediaKind] = []
        if pendingVideos.count < Self.maxPendingVideos, decodeInFlight < Self.maxDecodeInFlight,
           videoLayer.sampleBufferRenderer.isReadyForMoreMediaData {
            result.append(.video)
        }
        if pendingAudio == nil, audioRenderer.isReadyForMoreMediaData {
            result.append(.audio)
        }
        return result
    }

    func enqueue(packet: MediaPacket, timing: MediaRenderTiming, kind: MediaKind, slot: TVEPlaybackIngressReservation) {
        guard !closing, host?.isCancelled == false, timing.binding == binding,
              timing.token == packet.token, packet.binding.unit.source == binding.key.source,
              packet.binding.unit.generation == binding.key.sourceGeneration else {
            host?.reject(packet: packet)
            slot.cancel()
            return
        }
        if packet.binding.unit.configDigest != configurationDigests[kind] ||
           packet.binding.unit.initDigest != initializationDigests[kind],
           let cached = knownFormats[kind]?[packet.binding.unit.configDigest],
           cached.initDigest == packet.binding.unit.initDigest {
            TVEFlightRecorder.shared.record("DECODER", "hot-swap kind=\(kind) rev=\(packet.binding.unit.playlistRevision) pts=\(timing.pts.ticks)/\(timing.pts.scale)")
            if kind == .video, let oldDecoder = decoder {
                guard decodeInFlight == 0, pendingVideos.isEmpty else {
                    host?.reject(packet: packet)
                    slot.cancel()
                    host?.fail(CoreError.InvalidState)
                    return
                }
                VTDecompressionSessionInvalidate(oldDecoder)
                decoder = nil
                hasBFrames = false
            }
            formats[kind] = cached.format
            configurationDigests[kind] = packet.binding.unit.configDigest
            initializationDigests[kind] = cached.initDigest
            knownFormats[kind] = [packet.binding.unit.configDigest: cached]
            if kind == .audio {
                dualMonoRouter?.reset()
                if let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(cached.format)?.pointee {
                    if lastAudioChannelCount != 0 && asbd.mChannelsPerFrame != lastAudioChannelCount {
                        // Mid-stream channel layout switch (e.g. 2.0 <-> 5.1 commercial break):
                        // normalize via 2.0 stereo PCM so AVSampleBufferAudioRenderer never stalls or fails.
                        autoStereoPcmFallback = true
                        TVEFlightRecorder.shared.record("DECODER", "audio-channel-change \(lastAudioChannelCount)ch->\(asbd.mChannelsPerFrame)ch -> auto-stereo-pcm")
                    }
                    lastAudioChannelCount = asbd.mChannelsPerFrame
                }
            }
        }
        guard let host, !host.isCancelled, let configurationDigest = configurationDigests[kind],
              let initializationDigest = initializationDigests[kind],
              packet.binding.unit.configDigest == configurationDigest,
              packet.binding.unit.initDigest == initializationDigest,
              let scope = host.currentScope(),
              let format = formats[kind],
              (kind == .video
                ? pendingVideos.count < Self.maxPendingVideos && decodeInFlight < Self.maxDecodeInFlight
                : pendingAudio == nil) else {
            host?.reject(packet: packet)
            slot.cancel()
            return
        }
        // Choose the exact sample description before the host transfers ownership.
        var selectedFormat = format
        if kind == .video && decoder == nil {
            do {
                let cached = knownFormats[.video]?[configurationDigest]
                let base = cached?.initDigest == initializationDigest ? cached?.compatibleBase : nil
                selectedFormat = try openDecoder(primary: format, compatibleBase: base)
                formats[.video] = selectedFormat
            } catch {
                host.reject(packet: packet)
                slot.cancel()
                if !host.isCancelled { host.fail(error) }
                return
            }
        }
        do {
            let sample = try host.makeSample(packet: packet, timing: timing, kind: kind, format: selectedFormat)
            try scope.acceptMediaPacket(key: binding.key, token: packet.token, nowNs: clockNowNs())
            guard slot.transfer(to: kind) else { throw CoreError.HostFailure }
            let info = TVERustMediaSampleContext(packet: packet, timing: timing, kind: kind)
            if kind == .video {
                if timing.pts != timing.dts { hasBFrames = true }
                try decode(sample: sample, info: info, slot: slot)
            } else {
                pendingAudio = Pending(sample: sample, info: info, slot: slot)
                drainAudio()
            }
        } catch {
            slot.cancel()
            slot.releaseTransferred()
            host.fail(error)
        }
    }

    private func openDecoder(primary: CMFormatDescription, compatibleBase: CMFormatDescription?) throws -> CMFormatDescription {
        var callback = VTDecompressionOutputCallbackRecord(decompressionOutputCallback: {
            _, refcon, status, _, image, pts, duration in
            guard let refcon else { return }
            let input = Unmanaged<DecodeInput>.fromOpaque(refcon).takeRetainedValue()
            let executor = input.owner
            executor.queue.async { [executor, input] in
                executor.decoded(input: input, status: status, image: image, pts: pts, duration: duration)
            }
        }, decompressionOutputRefCon: nil)

        var failure: OSStatus = -1
        for format in [primary, compatibleBase].compactMap({ $0 }) {
            let codec = CMFormatDescriptionGetMediaSubType(format)
            let supported = VTIsHardwareDecodeSupported(codec)
            var specifications: [CFDictionary?] = [nil]
            #if targetEnvironment(simulator)
            var attributes: [CFString: Any] = [kCVPixelBufferIOSurfacePropertiesKey: [:] as NSDictionary]
            if codec == kCMVideoCodecType_H264 {
                attributes[kCVPixelBufferPixelFormatTypeKey] = Int(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
            }
            let imageBufferAttributes: CFDictionary? = attributes as CFDictionary
            #else
            let imageBufferAttributes: CFDictionary? = nil
            if #available(tvOS 17.0, *), supported {
                let required = [kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: true] as CFDictionary
                specifications.insert(required, at: 0)
            }
            #endif
            for spec in specifications {
                guard dataActive else { throw CoreError.Revoked }
                var session: VTDecompressionSession?
                let status = VTDecompressionSessionCreate(
                    allocator: kCFAllocatorDefault, formatDescription: format,
                    decoderSpecification: spec, imageBufferAttributes: imageBufferAttributes,
                    outputCallback: &callback, decompressionSessionOut: &session
                )
                let mode = spec == nil ? "system" : "hardware"
                guard status == noErr, let session else {
                    if let session { VTDecompressionSessionInvalidate(session) }
                    failure = status == noErr ? -1 : status
                    TVEFlightRecorder.shared.record("DECODER", "create failed codec=\(codec) mode=\(mode) status=\(failure)")
                    continue
                }
                guard dataActive else {
                    VTDecompressionSessionInvalidate(session)
                    throw CoreError.Revoked
                }
                _ = VTSessionSetProperty(session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
                var hardware = "unknown"
                if #available(tvOS 17.0, *) {
                    var value: CFTypeRef?
                    if VTSessionCopyProperty(session, key: kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
                                             allocator: kCFAllocatorDefault, valueOut: &value) == noErr,
                       let flag = value as? Bool {
                        hardware = String(flag)
                    }
                }
                TVEFlightRecorder.shared.record("DECODER", "codec=\(codec) mode=\(mode) hardware=\(hardware) base=\(format !== primary)")
                decoder = session
                return format
            }
        }
        throw TVERendererFailure.videoDecode(failure)
    }

    private func decode(sample: CMSampleBuffer, info: TVERustMediaSampleContext, slot: TVEPlaybackIngressReservation) throws {
        guard let decoder else { throw CoreError.HostFailure }
        let input = Unmanaged.passRetained(DecodeInput(owner: self, info: info, slot: slot)).toOpaque()
        decodeInFlight += 1
        var flags: VTDecodeInfoFlags = []
        let status = VTDecompressionSessionDecodeFrame(
            decoder,
            sampleBuffer: sample,
            flags: [._EnableAsynchronousDecompression],
            frameRefcon: input,
            infoFlagsOut: &flags
        )
        if status != noErr {
            Unmanaged<DecodeInput>.fromOpaque(input).release()
            decodeInFlight -= 1
            TVEFlightRecorder.shared.record("DECODER", "VTDecodeFrame failed status=\(status) pts=\(info.timing.pts.ticks)/\(info.timing.pts.scale)")
            throw TVERendererFailure.videoDecode(status)
        }
    }

    // Retain the source format with each input: a callback can arrive after a format change.
    private static func fillColorAttachments(_ image: CVImageBuffer, from source: CMFormatDescription) {
        func fill(_ key: CFString, _ ext: CFString) {
            guard !CVBufferHasAttachment(image, key),
                  let value = CMFormatDescriptionGetExtension(source, extensionKey: ext) else { return }
            CVBufferSetAttachment(image, key, value, .shouldPropagate)
        }
        fill(kCVImageBufferColorPrimariesKey, kCMFormatDescriptionExtension_ColorPrimaries)
        fill(kCVImageBufferYCbCrMatrixKey, kCMFormatDescriptionExtension_YCbCrMatrix)
        fill(kCVImageBufferTransferFunctionKey, kCMFormatDescriptionExtension_TransferFunction)
        guard let transfer = CVBufferCopyAttachment(image, kCVImageBufferTransferFunctionKey, nil),
              CFEqual(transfer, kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ) else { return }
        fill(kCVImageBufferMasteringDisplayColorVolumeKey, kCMFormatDescriptionExtension_MasteringDisplayColorVolume)
        fill(kCVImageBufferContentLightLevelInfoKey, kCMFormatDescriptionExtension_ContentLightLevelInfo)
    }

    private func decoded(input: DecodeInput, status: OSStatus, image: CVImageBuffer?, pts: CMTime, duration: CMTime) {
        decodeInFlight -= 1
        guard !closing, host?.isCancelled == false else {
            input.slot.releaseTransferred()
            return
        }
        do {
            guard status == noErr, let image else {
                if status == kVTVideoDecoderBadDataErr, consecutiveDecodeErrors < 8,
                   let host, tve_rust_optional_discard_decoded_video(1, host.scopeHandle, input.info.packet.token) == 0 {
                    consecutiveDecodeErrors += 1
                    TVEFlightRecorder.shared.record("DECODER", "VT bad-data skipped status=\(status) streak=\(consecutiveDecodeErrors) pts=\(String(format: "%.3f", CMTimeGetSeconds(pts)))s")
                    input.slot.releaseTransferred()
                    host.wake()
                    return
                }
                TVEFlightRecorder.shared.record("DECODER", "VT callback failed status=\(status) imageNil=\(image == nil) pts=\(String(format: "%.3f", CMTimeGetSeconds(pts)))s")
                throw TVERendererFailure.videoDecode(status)
            }
            consecutiveDecodeErrors = 0
            let unit = input.info.packet.binding.unit
            if unit.playlistRevision > observedRevision {
                let marker = [NSNumber(value: binding.rendererGeneration),
                              NSNumber(value: unit.playlistRevision),
                              NSNumber(value: input.info.packet.token),
                              NSNumber(value: pts.value), NSNumber(value: pts.timescale)]
                CVBufferSetAttachment(image, Self.presentationTag, marker as CFArray, .shouldPropagate)
            } else {
                CVBufferRemoveAttachment(image, Self.presentationTag)
            }
            if let source = input.sourceFormat { Self.fillColorAttachments(image, from: source) }
            var format: CMVideoFormatDescription?
            let madeFormat = CMVideoFormatDescriptionCreateForImageBuffer(
                allocator: kCFAllocatorDefault,
                imageBuffer: image,
                formatDescriptionOut: &format
            )
            guard madeFormat == 0, let format else { throw TVERustMediaFailure.status(madeFormat) }
            var timing = CMSampleTimingInfo(
                duration: try tveDecodedTime(duration, expected: input.info.timing.duration, duration: true),
                presentationTimeStamp: try tveDecodedTime(pts, expected: input.info.timing.pts, duration: false),
                decodeTimeStamp: .invalid
            )
            var output: CMSampleBuffer?
            let madeSample = CMSampleBufferCreateReadyWithImageBuffer(
                allocator: kCFAllocatorDefault,
                imageBuffer: image,
                formatDescription: format,
                sampleTiming: &timing,
                sampleBufferOut: &output
            )
            guard madeSample == 0, let output else { throw TVERustMediaFailure.status(madeSample) }
            guard report(.videoDecoded, input.info, output) else {
                input.slot.releaseTransferred()
                return
            }
            let entry = Pending(sample: output, info: input.info, slot: input.slot)
            if let idx = pendingVideos.firstIndex(where: { CMTimeCompare(entry.sample.presentationTimeStamp, $0.sample.presentationTimeStamp) < 0 }) {
                pendingVideos.insert(entry, at: idx)
            } else {
                pendingVideos.append(entry)
            }
            drainVideo()
        } catch {
            input.slot.releaseTransferred()
            host?.fail(error)
        }
    }

    func drainVideo() {
        defer { if pendingVideos.count < Self.maxPendingVideos, decodeInFlight < Self.maxDecodeInFlight, !closing { host?.wake() } }
        let renderer = videoLayer.sampleBufferRenderer
        let minHold = (hasBFrames && decodeInFlight > 0) ? Self.bFrameReorderDepth : 1
        while dataActive, pendingVideos.count >= minHold, renderer.isReadyForMoreMediaData {
            let pending = pendingVideos.removeFirst()
            if renderer.status == .failed || renderer.requiresFlushToResumeDecoding {
                TVEFlightRecorder.shared.record("DECODER", "videoLayer failed pre-enqueue status=\(renderer.status.rawValue) flush=\(renderer.requiresFlushToResumeDecoding) err=\(renderer.error.map { tveDiagnosticError($0) } ?? "nil")")
                pending.slot.releaseTransferred()
                host?.fail(TVERendererFailure.videoOutput)
                return
            }
            renderer.enqueue(pending.sample)
            if renderer.status == .failed || renderer.requiresFlushToResumeDecoding {
                TVEFlightRecorder.shared.record("DECODER", "videoLayer failed post-enqueue status=\(renderer.status.rawValue) flush=\(renderer.requiresFlushToResumeDecoding) err=\(renderer.error.map { tveDiagnosticError($0) } ?? "nil") pts=\(String(format: "%.3f", CMTimeGetSeconds(pending.sample.presentationTimeStamp)))s")
                pending.slot.releaseTransferred()
                host?.fail(TVERendererFailure.videoOutput)
                return
            } else {
                _ = report(.videoBackendAccepted, pending.info, pending.sample)
            }
            pending.slot.releaseTransferred()
        }
    }

    func drainAudio() {
        defer { if pendingAudio == nil, !closing { host?.wake() } }
        guard dataActive, let pending = pendingAudio, audioRenderer.isReadyForMoreMediaData else { return }
        guard audioRenderer.status != .failed else {
            TVEFlightRecorder.shared.record("DECODER", "audioRenderer failed pre-enqueue err=\(audioRenderer.error.map { tveDiagnosticError($0) } ?? "nil")")
            host?.fail(TVERendererFailure.audioOutput)
            return
        }
        do { try Self.validateAudioOutput(sample: pending.sample, expected: pending.info.timing) }
        catch {
            TVEFlightRecorder.shared.record("DECODER", "validateAudioOutput failed err=\(tveDiagnosticError(error))")
            host?.fail(error)
            return
        }
        if let fmt = CMSampleBufferGetFormatDescription(pending.sample),
           let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fmt)?.pointee {
            if lastAudioChannelCount == 0 {
                lastAudioChannelCount = asbd.mChannelsPerFrame
            } else if asbd.mChannelsPerFrame != lastAudioChannelCount {
                autoStereoPcmFallback = true
                dualMonoRouter?.reset()
                TVEFlightRecorder.shared.record("DECODER", "audio-channel-change \(lastAudioChannelCount)ch->\(asbd.mChannelsPerFrame)ch -> auto-stereo-pcm")
                lastAudioChannelCount = asbd.mChannelsPerFrame
            }
        }
        let needsPcmRouting: Bool = {
            if audioChannelMode == 2 || audioChannelMode == 3 { return true }
            if audioChannelMode == 1 || autoStereoPcmFallback {
                guard let fmt = CMSampleBufferGetFormatDescription(pending.sample),
                      let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fmt)?.pointee else { return false }
                return autoStereoPcmFallback || asbd.mChannelsPerFrame != 2
            }
            return false
        }()
        let effectiveMode = (audioChannelMode == 2 || audioChannelMode == 3) ? audioChannelMode : 1
        let sampleToEnqueue: CMSampleBuffer
        if needsPcmRouting {
            let router = dualMonoRouter ?? TVEDualMonoAudioRouter()
            dualMonoRouter = router
            sampleToEnqueue = router.process(sample: pending.sample, mode: effectiveMode) ?? pending.sample
        } else {
            sampleToEnqueue = pending.sample
        }
        audioRenderer.enqueue(sampleToEnqueue)
        if audioRenderer.status == .failed {
            if !needsPcmRouting && !autoStereoPcmFallback {
                // Auto-recover from multichannel / format-rejection audio failure by flushing
                // and switching to 16-bit 2.0 stereo PCM downmix via AudioToolbox.
                TVEFlightRecorder.shared.record("DECODER", "audioRenderer failed post-enqueue err=\(audioRenderer.error.map { tveDiagnosticError($0) } ?? "nil") -> auto-stereo-pcm-fallback")
                audioRenderer.flush()
                autoStereoPcmFallback = true
                let router = dualMonoRouter ?? TVEDualMonoAudioRouter()
                dualMonoRouter = router
                if let fallbackSample = router.process(sample: pending.sample, mode: 1) {
                    audioRenderer.enqueue(fallbackSample)
                }
            }
            if audioRenderer.status == .failed {
                TVEFlightRecorder.shared.record("DECODER", "audioRenderer failed post-enqueue err=\(audioRenderer.error.map { tveDiagnosticError($0) } ?? "nil")")
                host?.fail(TVERendererFailure.audioOutput)
            } else {
                _ = report(.audioBackendAccepted, pending.info, pending.sample)
            }
        } else {
            _ = report(.audioBackendAccepted, pending.info, pending.sample)
        }
        pending.slot.releaseTransferred()
        pendingAudio = nil
        host?.wake()
    }

    static func validateAudioOutput(sample: CMSampleBuffer, expected: MediaRenderTiming) throws {
        for key in [kCMSampleBufferAttachmentKey_TrimDurationAtStart, kCMSampleBufferAttachmentKey_TrimDurationAtEnd] {
            if let value = CMGetAttachment(sample, key: key, attachmentModeOut: nil) {
                guard CFGetTypeID(value) == CFDictionaryGetTypeID() else { throw CoreError.InvalidTime }
                let trim = CMTimeMakeFromDictionary(value as! CFDictionary)
                _ = try tveRustRational(trim)
                guard CMTimeCompare(trim, .zero) == 0 else { throw CoreError.Unsupported }
            }
        }
        let pts = try tveRustRational(CMSampleBufferGetOutputPresentationTimeStamp(sample))
        let duration = try tveRustRational(CMSampleBufferGetOutputDuration(sample))
        guard pts == expected.pts, duration == expected.duration else { throw CoreError.InvalidTime }
    }

    func close(_ completion: @escaping @Sendable (TVERustCodecCloseReceipt) -> Void) {
        closing = true
        dualMonoRouter?.reset()
        dualMonoRouter = nil
        knownFormats.removeAll()
        pendingAudio?.slot.releaseTransferred()
        pendingAudio = nil
        for pending in pendingVideos {
            pending.slot.releaseTransferred()
        }
        pendingVideos.removeAll()
        var finishStatus: OSStatus?
        var waitStatus: OSStatus?
        if let decoder {
            finishStatus = VTDecompressionSessionFinishDelayedFrames(decoder)
            waitStatus = VTDecompressionSessionWaitForAsynchronousFrames(decoder)
            VTDecompressionSessionInvalidate(decoder)
            self.decoder = nil
        }
        let finalFinishStatus = finishStatus
        let finalWaitStatus = waitStatus
        queue.async { [self] in
            let receipt = TVERustCodecCloseReceipt(
                finishStatus: finalFinishStatus, waitStatus: finalWaitStatus, codecIdle: physicallyIdle
            )
            if receipt.result == .succeeded,
               finalFinishStatus == kVTInvalidSessionErr || finalWaitStatus == kVTInvalidSessionErr {
                TVEFlightRecorder.shared.record("DECODER", "already-invalid session retired after callbacks drained")
            }
            completion(receipt)
        }
    }

    var physicallyIdle: Bool {
        decoder == nil && decodeInFlight == 0 && pendingVideos.isEmpty && pendingAudio == nil
    }
}

/// Decodes stereo/multichannel audio packets to 16-bit interleaved stereo PCM via AudioToolbox
/// only when dual-mono channel routing (Left-only or Right-only) is active.
private final class TVEDualMonoAudioRouter {
    private var converter: AudioConverterRef?
    private var inputASBD = AudioStreamBasicDescription()
    private var inputMagicCookie = Data()
    private var pcmFormatDesc: CMAudioFormatDescription?
    private var outputSampleRate: Float64 = 0

    deinit { reset() }

    func reset() {
        if let converter {
            AudioConverterDispose(converter)
            self.converter = nil
        }
        inputASBD = AudioStreamBasicDescription()
        inputMagicCookie = Data()
        pcmFormatDesc = nil
        outputSampleRate = 0
    }

    /// mode: 1 = stereo 2.0 downmix/upmix, 2 = left only (L->L+R), 3 = right only (R->L+R).
    func process(sample: CMSampleBuffer, mode: Int) -> CMSampleBuffer? {
        guard mode == 1 || mode == 2 || mode == 3,
              let formatDesc = CMSampleBufferGetFormatDescription(sample),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(formatDesc),
              let blockBuf = CMSampleBufferGetDataBuffer(sample) else { return nil }
        let srcASBD = asbdPtr.pointee
        guard srcASBD.mSampleRate >= 8000, srcASBD.mChannelsPerFrame >= 1 else { return nil }

        var cookieSize: Int = 0
        let cookiePtr = CMAudioFormatDescriptionGetMagicCookie(formatDesc, sizeOut: &cookieSize)
        let cookie = (cookiePtr != nil && cookieSize > 0) ? Data(bytes: cookiePtr!, count: cookieSize) : Data()

        if converter == nil
            || srcASBD.mFormatID != inputASBD.mFormatID
            || srcASBD.mSampleRate != inputASBD.mSampleRate
            || srcASBD.mChannelsPerFrame != inputASBD.mChannelsPerFrame
            || srcASBD.mFormatFlags != inputASBD.mFormatFlags
            || srcASBD.mBitsPerChannel != inputASBD.mBitsPerChannel
            || cookie != inputMagicCookie {
            reset()
            var inDesc = srcASBD
            var outDesc = AudioStreamBasicDescription(
                mSampleRate: srcASBD.mSampleRate,
                mFormatID: kAudioFormatLinearPCM,
                mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
                mBytesPerPacket: 4,
                mFramesPerPacket: 1,
                mBytesPerFrame: 4,
                mChannelsPerFrame: 2,
                mBitsPerChannel: 16,
                mReserved: 0
            )
            var conv: AudioConverterRef?
            guard AudioConverterNew(&inDesc, &outDesc, &conv) == noErr, let conv else { return nil }
            if !cookie.isEmpty {
                cookie.withUnsafeBytes { raw in
                    if let base = raw.baseAddress {
                        _ = AudioConverterSetProperty(conv, kAudioConverterDecompressionMagicCookie, UInt32(cookie.count), base)
                    }
                }
            }
            var pcmDesc: CMAudioFormatDescription?
            guard CMAudioFormatDescriptionCreate(
                allocator: kCFAllocatorDefault,
                asbd: &outDesc,
                layoutSize: 0,
                layout: nil,
                magicCookieSize: 0,
                magicCookie: nil,
                extensions: nil,
                formatDescriptionOut: &pcmDesc
            ) == noErr, let pcmDesc else {
                AudioConverterDispose(conv)
                return nil
            }
            converter = conv
            inputASBD = srcASBD
            inputMagicCookie = cookie
            pcmFormatDesc = pcmDesc
            outputSampleRate = srcASBD.mSampleRate
        }

        guard let converter, let pcmFormatDesc else { return nil }
        let totalLen = CMBlockBufferGetDataLength(blockBuf)
        guard totalLen > 0 else { return nil }
        var inBytes = Data(count: totalLen)
        let copyStatus = inBytes.withUnsafeMutableBytes { raw -> OSStatus in
            guard let base = raw.baseAddress else { return -1 }
            return CMBlockBufferCopyDataBytes(blockBuf, atOffset: 0, dataLength: totalLen, destination: base)
        }
        guard copyStatus == noErr else { return nil }

        let maxFrames: UInt32 = max(4096, srcASBD.mFramesPerPacket > 0 ? srcASBD.mFramesPerPacket * 2 : 4096)
        var outBytes = Data(count: Int(maxFrames) * 4)
        var outPackets: UInt32 = maxFrames

        final class InputState {
            let data: Data
            let isPCM: Bool
            let bytesPerPacket: UInt32
            var consumed = false
            var packetDesc = AudioStreamPacketDescription()
            init(data: Data, isPCM: Bool, bytesPerPacket: UInt32) {
                self.data = data
                self.isPCM = isPCM
                self.bytesPerPacket = bytesPerPacket
            }
        }
        let state = InputState(
            data: inBytes,
            isPCM: srcASBD.mFormatID == kAudioFormatLinearPCM,
            bytesPerPacket: srcASBD.mBytesPerPacket
        )
        let refCon = Unmanaged.passUnretained(state).toOpaque()
        let status = outBytes.withUnsafeMutableBytes { outRaw -> OSStatus in
            var abl = AudioBufferList(
                mNumberBuffers: 1,
                mBuffers: AudioBuffer(
                    mNumberChannels: 2,
                    mDataByteSize: UInt32(outRaw.count),
                    mData: outRaw.baseAddress
                )
            )
            return AudioConverterFillComplexBuffer(
                converter,
                { _, ioNumberDataPackets, ioData, outDataPacketDescription, inUserData in
                    guard let inUserData else { return -1 }
                    let st = Unmanaged<InputState>.fromOpaque(inUserData).takeUnretainedValue()
                    if st.consumed {
                        ioNumberDataPackets.pointee = 0
                        return noErr
                    }
                    st.consumed = true
                    let count = st.data.count
                    return st.data.withUnsafeBytes { raw in
                        ioData.pointee.mNumberBuffers = 1
                        ioData.pointee.mBuffers.mData = UnsafeMutableRawPointer(mutating: raw.baseAddress)
                        ioData.pointee.mBuffers.mDataByteSize = UInt32(count)
                        if st.isPCM && st.bytesPerPacket > 0 {
                            ioNumberDataPackets.pointee = UInt32(count) / st.bytesPerPacket
                        } else {
                            ioNumberDataPackets.pointee = 1
                            if let descPtr = outDataPacketDescription {
                                st.packetDesc = AudioStreamPacketDescription(
                                    mStartOffset: 0,
                                    mVariableFramesInPacket: 0,
                                    mDataByteSize: UInt32(count)
                                )
                                descPtr.pointee = withUnsafeMutablePointer(to: &st.packetDesc) { $0 }
                            }
                        }
                        return noErr
                    }
                },
                refCon,
                &outPackets,
                &abl,
                nil
            )
        }
        guard (status == noErr || status == 1), outPackets > 0 else { return nil }
        let pcmByteCount = Int(outPackets) * 4
        if (mode == 2 || mode == 3) && srcASBD.mChannelsPerFrame >= 2 {
            outBytes.withUnsafeMutableBytes { raw in
                let samples = raw.bindMemory(to: Int16.self)
                let frames = Int(outPackets)
                for i in 0..<frames {
                    let l = i * 2
                    let r = l + 1
                    if mode == 2 {
                        samples[r] = samples[l]
                    } else {
                        samples[l] = samples[r]
                    }
                }
            }
        }

        var outBlock: CMBlockBuffer?
        guard CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: pcmByteCount,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: pcmByteCount,
            flags: 0,
            blockBufferOut: &outBlock
        ) == noErr, let outBlock else { return nil }

        let fillStatus = outBytes.withUnsafeBytes { raw -> OSStatus in
            guard let base = raw.baseAddress else { return -1 }
            return CMBlockBufferReplaceDataBytes(with: base, blockBuffer: outBlock, offsetIntoDestination: 0, dataLength: pcmByteCount)
        }
        guard fillStatus == noErr else { return nil }

        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: CMTimeScale(outputSampleRate)),
            presentationTimeStamp: CMSampleBufferGetPresentationTimeStamp(sample),
            decodeTimeStamp: .invalid
        )
        var sampleSize = 4
        var outSample: CMSampleBuffer?
        guard CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: outBlock,
            formatDescription: pcmFormatDesc,
            sampleCount: CMItemCount(outPackets),
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &outSample
        ) == noErr else { return nil }
        return outSample
    }
}
