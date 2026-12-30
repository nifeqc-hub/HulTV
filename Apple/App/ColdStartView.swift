import AVFAudio
import SwiftUI
import UIKit

enum RetroSignalStyle {
    static let shadeOpacity = 0.14
}

/// Each launch cover can request the sound once. Prepare off the main actor
/// and leave the shared audio session and the live player's volume untouched.
actor StartupCue {
    #if DEBUG
    static let enabledByDefault = true
    #else
    static let enabledByDefault = false
    #endif

    func play(before deadline: ContinuousClock.Instant) async {
        guard !ProcessInfo.processInfo.arguments.contains("--qa-mute-output"),
              !Task.isCancelled, ContinuousClock.now < deadline,
              let data = NSDataAsset(name: "StartupSound")?.data,
              let player = try? AVAudioPlayer(data: data),
              player.prepareToPlay(),
              !Task.isCancelled, ContinuousClock.now < deadline,
              player.play() else { return }
        #if DEBUG && targetEnvironment(simulator)
        print("StartupCue started")
        #endif
        do {
            try await Task.sleep(for: .seconds(player.duration + 0.03))
        } catch {
            player.setVolume(0, fadeDuration: 0.06)
            // The view task is cancelled. Keep the player alive for the fade.
            Task {
                try? await Task.sleep(for: .milliseconds(70))
                player.stop()
            }
        }
    }
}

/// Core Animation owns the moving layers. The player stays at its final size underneath.
struct ColdStartView: UIViewRepresentable {
    let active: Bool
    let reduceMotion: Bool
    let revealingVideo: Bool
    let introFinished: () -> Void

    func makeUIView(context: Context) -> Scene { Scene(frame: .zero) }

    func updateUIView(_ view: Scene, context: Context) {
        view.configure(active: active, reduceMotion: reduceMotion, revealingVideo: revealingVideo,
                       introFinished: introFinished)
    }

    final class Scene: UIView {
        // Match the Retro artwork at its native height, extending the room to 16:9.
        private let stage = CALayer()
        private let room = CALayer()
        private let television = CALayer()
        private let family = CALayer()
        private let glass = CALayer()
        private let shade = CALayer()
        private lazy var signal = TubeSignal(screen: screen)
        private let screen = CGRect(x: 0, y: 0, width: 403, height: 403 * 9 / 16)
        private let duration = 1.8
        private var running = false

        override init(frame: CGRect) {
            super.init(frame: frame)
            isUserInteractionEnabled = false
            clipsToBounds = true
            stage.bounds = CGRect(x: 0, y: 0, width: 768 * 16 / 9, height: 768)
            layer.addSublayer(stage)
            room.frame = stage.bounds
            stage.addSublayer(room)
            makeRoom()
            television.bounds = screen
            stage.addSublayer(television)
            makeTelevision()
            stage.addSublayer(family)
            applyPose(animated: false)
        }

        required init?(coder: NSCoder) { fatalError() }

        override func layoutSubviews() {
            super.layoutSubviews()
            let scale = max(bounds.width / stage.bounds.width, bounds.height / stage.bounds.height)
            stage.position = CGPoint(x: bounds.midX, y: bounds.midY)
            stage.setAffineTransform(CGAffineTransform(scaleX: scale, y: scale))
        }

        func configure(active: Bool, reduceMotion: Bool, revealingVideo: Bool,
                       introFinished: @escaping () -> Void) {
            guard active else { return }
            if revealingVideo { signal.lock(); return }
            guard !running else { return }
            running = true
            if reduceMotion {
                Task { @MainActor in introFinished() }
                return
            }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            CATransaction.setCompletionBlock(introFinished)
            applyPose(animated: true)
            CATransaction.commit()
            signal.start()
        }

        private func makeRoom() {
            let wall = CAGradientLayer()
            wall.frame = room.bounds
            wall.startPoint = CGPoint(x: 0.1, y: 0)
            wall.endPoint = CGPoint(x: 0.9, y: 1)
            wall.colors = [color(0xf9fafc), color(0xe8edf4)]
            room.addSublayer(wall)

            // Only the sofa and people use pixels from the icon. Pre-crop, downscale,
            // and feather into a single alpha bitmap once so Core Animation never runs
            // nested offscreen mask passes during the zoom.
            guard let url = Bundle.main.url(forResource: "Background@1x", withExtension: "png"),
                  let icon = UIImage(contentsOfFile: url.path)?.cgImage,
                  let cutout = Self.featheredFamily(from: icon) else { return }
            family.bounds = CGRect(x: 0, y: 0, width: 720, height: 354)
            family.contents = cutout
        }

        private static func featheredFamily(from icon: CGImage) -> CGImage? {
            let cropRect = CGRect(
                x: CGFloat(icon.width) * 280.0 / 1280.0,
                y: CGFloat(icon.height) * 390.0 / 768.0,
                width: CGFloat(icon.width) * 720.0 / 1280.0,
                height: CGFloat(icon.height) * 354.0 / 768.0
            ).integral
            guard let cropped = icon.cropping(to: cropRect) else { return nil }
            let w = 360, h = 177
            let bytesPerRow = w * 4
            var pixels = [UInt8](repeating: 0, count: bytesPerRow * h)
            let colorSpace = CGColorSpaceCreateDeviceRGB()
            let bitmapInfo = CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue
            let drawn = pixels.withUnsafeMutableBytes { raw -> Bool in
                guard let ctx = CGContext(
                    data: raw.baseAddress, width: w, height: h,
                    bitsPerComponent: 8, bytesPerRow: bytesPerRow,
                    space: colorSpace, bitmapInfo: bitmapInfo
                ) else { return false }
                ctx.interpolationQuality = .medium
                ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: w, height: h))
                return true
            }
            guard drawn else { return nil }

            func smooth(_ value: Float) -> Float {
                let t = min(1, max(0, value))
                return t * t * (3 - 2 * t)
            }
            let xEdge = Float(w) * 0.065
            let yEdge = Float(h) * 0.10
            for y in 0..<h {
                let fy = smooth(Float(min(y, h - 1 - y)) / yEdge)
                let rowOffset = y * bytesPerRow
                for x in 0..<w {
                    let alpha = smooth(Float(min(x, w - 1 - x)) / xEdge) * fy
                    if alpha >= 0.999 { continue }
                    let idx = rowOffset + x * 4
                    pixels[idx] = UInt8(Float(pixels[idx]) * alpha)
                    pixels[idx + 1] = UInt8(Float(pixels[idx + 1]) * alpha)
                    pixels[idx + 2] = UInt8(Float(pixels[idx + 2]) * alpha)
                    pixels[idx + 3] = UInt8(Float(pixels[idx + 3]) * alpha)
                }
            }
            guard let provider = CGDataProvider(data: Data(pixels) as CFData) else { return nil }
            return CGImage(
                width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32,
                bytesPerRow: bytesPerRow, space: colorSpace,
                bitmapInfo: CGBitmapInfo(rawValue: bitmapInfo),
                provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent
            )
        }

        private func makeTelevision() {
            let light = CAGradientLayer()
            light.frame = CGRect(x: -60, y: screen.maxY, width: screen.width + 120, height: 205)
            light.colors = [UIColor.systemYellow.withAlphaComponent(0.17).cgColor, UIColor.clear.cgColor]
            let cone = CAShapeLayer()
            let path = UIBezierPath()
            path.move(to: CGPoint(x: 60, y: 0))
            path.addLine(to: CGPoint(x: light.bounds.width - 60, y: 0))
            path.addLine(to: CGPoint(x: light.bounds.width, y: light.bounds.height))
            path.addLine(to: CGPoint(x: 0, y: light.bounds.height))
            path.close()
            cone.path = path.cgPath
            light.mask = cone
            television.addSublayer(light)

            func trim(_ rect: CGRect, _ radius: CGFloat, _ colors: [Int]) {
                let part = CAGradientLayer()
                part.frame = rect
                part.cornerRadius = radius
                part.colors = colors.map(color)
                television.addSublayer(part)
            }
            trim(CGRect(x: screen.midX - 82, y: screen.maxY - 4, width: 164, height: 57), 7,
                 [0x293644, 0x475767, 0x293644])
            trim(screen.insetBy(dx: -13, dy: -13).offsetBy(dx: 0, dy: -10), 15,
                 [0x818c96, 0x526070, 0x384451])
            trim(screen.insetBy(dx: -13, dy: -14), 13, [0x495663, 0x344251, 0x4b5764])
            trim(screen.insetBy(dx: -3, dy: -3), 6, [0x19232f, 0x2c3945])

            let display = signal.layer
            television.addSublayer(display)
            shade.frame = screen
            shade.backgroundColor = UIColor.black.cgColor
            display.addSublayer(shade)
            let reflection = CAShapeLayer()
            let facet = UIBezierPath()
            facet.move(to: .zero)
            facet.addLine(to: CGPoint(x: screen.width * 0.86, y: 0))
            facet.addLine(to: CGPoint(x: 0, y: screen.height))
            facet.close()
            reflection.path = facet.cgPath
            reflection.fillColor = UIColor.white.withAlphaComponent(0.14).cgColor
            glass.frame = screen
            glass.addSublayer(reflection)
            display.addSublayer(glass)
        }

        private func color(_ rgb: Int) -> CGColor {
            UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                    blue: CGFloat(rgb & 255) / 255, alpha: 1).cgColor
        }

        private func applyPose(animated: Bool) {
            // Project the inclined 16:9 panel onto the icon's trapezoid. Level the camera
            // before the last part of the push, then carry the bezel just beyond all edges.
            func smooth(_ value: CGFloat) -> CGFloat {
                let t = min(1, max(0, value))
                return t * t * (3 - 2 * t)
            }
            let center = stage.bounds.midX
            let endScale = stage.bounds.width / screen.width
            let steps = animated ? 36 : 0
            let motion = (0...steps).map { i -> CGFloat in
                let t = max(0, (CGFloat(i) - 4) / 32)
                return t * t * t * (10 + t * (6 * t - 15))
            }
            func track(_ target: CALayer, _ key: String, _ sample: (CGFloat) -> Any) {
                let values = motion.map(sample)
                target.setValue(values.last, forKeyPath: key)
                guard animated else { return }
                let animation = CAKeyframeAnimation(keyPath: key)
                animation.values = values
                animation.duration = duration
                target.add(animation, forKey: key)
            }
            track(television, "transform") { progress in
                let angle = 0.63 * (1 - smooth(progress / 0.75))
                let scale = 1 + (endScale - 1) * progress
                // Flatten the projected plane at z=0. A 3D rotation here would put
                // half the tilted cabinet behind the wall during compositing.
                var matrix = CATransform3DIdentity
                matrix.m11 = scale
                matrix.m22 = cos(angle) * scale
                matrix.m24 = sin(angle) / 790
                return NSValue(caTransform3D: matrix)
            }
            track(television, "position") { p in NSValue(cgPoint: CGPoint(x: center, y: 195 + 189 * p)) }
            track(family, "position") { p in NSValue(cgPoint: CGPoint(x: center, y: 567 + 1690 * p)) }
            track(family, "transform.scale") { p in 1 + 3.8 * p }
            track(shade, "opacity") { p in RetroSignalStyle.shadeOpacity * Double(smooth(p)) }
            track(glass, "opacity") { p in 1 - smooth(p) }
            track(room, "opacity") { p in 1 - smooth((p - 0.96) / 0.04) }
            track(signal.layer, "cornerRadius") { p in 4 * (1 - smooth(p)) }
            track(signal.raster, "bounds.size.width") { p in
                screen.width + 14 * (1 - smooth((p - 0.65) / 0.35))
            }
            track(signal.effects, "opacity") { p in 1 - smooth((p - 0.65) / 0.35) }
        }
    }
}

// The test signal lives entirely inside the glass. All strips share one bitmap,
// so the compositor can simulate horizontal sync without a display-link callback.
@MainActor
private final class TubeSignal {
    let layer = CALayer()
    let effects = CALayer()
    let raster = CALayer()
    private let sweep = CAGradientLayer()
    private let grain = CALayer()
    private let tracking = CALayer()
    private let echo = CALayer()
    private var locked = false

    init(screen: CGRect) {
        layer.frame = screen
        layer.masksToBounds = true
        layer.cornerRadius = 4
        // Baked by scripts/retro-signal.swift. Mipmaps keep the scanlines from
        // flickering while the tilted screen is still small.
        let image = UIImage(resource: .retroSignal).cgImage
        let overscan = screen.insetBy(dx: -7, dy: 0)
        raster.frame = overscan
        raster.contents = image
        raster.minificationFilter = .trilinear
        layer.addSublayer(raster)
        effects.frame = screen
        layer.addSublayer(effects)

        for (strip, y, height) in [(tracking, 0.36, 0.047), (echo, 0.418, 0.008)] {
            strip.contents = image
            strip.minificationFilter = .trilinear
            strip.contentsRect = CGRect(x: 0, y: y, width: 1, height: height)
            strip.frame = CGRect(x: overscan.minX, y: screen.height * y, width: overscan.width,
                                 height: screen.height * height)
            strip.opacity = 0
            effects.addSublayer(strip)
        }

        grain.frame = screen.insetBy(dx: -15, dy: -10)
        grain.contents = Self.noise()
        grain.opacity = 0.105
        effects.addSublayer(grain)
        sweep.frame = CGRect(x: 0, y: -65, width: screen.width, height: 58)
        sweep.colors = [UIColor.clear.cgColor, UIColor.black.withAlphaComponent(0.08).cgColor,
                        UIColor.white.withAlphaComponent(0.12).cgColor, UIColor.clear.cgColor]
        sweep.locations = [0, 0.38, 0.53, 1]
        effects.addSublayer(sweep)
    }

    func start() {
        let scan = CABasicAnimation(keyPath: "position.y")
        scan.fromValue = -sweep.bounds.height / 2
        scan.toValue = layer.bounds.height + sweep.bounds.height / 2
        scan.duration = 2.6
        scan.repeatCount = .infinity
        sweep.add(scan, forKey: "scan")

        let snow = CAKeyframeAnimation(keyPath: "position")
        snow.values = (0..<43).map { _ in
            NSValue(cgPoint: CGPoint(x: layer.bounds.midX + .random(in: -14...14),
                                     y: layer.bounds.midY + .random(in: -9...9)))
        }
        snow.calculationMode = .discrete
        snow.duration = 2.15
        snow.repeatCount = .infinity
        grain.add(snow, forKey: "snow")

        let settle = CAKeyframeAnimation(keyPath: "transform.translation.x")
        settle.values = [0, -3.5, 2, -1.2, 0.45, 0]
        settle.duration = 0.27
        raster.add(settle, forKey: "settle")
        syncPulse(amplitude: 6, duration: 0.46)

        // Brief, local drift between sweeps, leaving the rest of the screen steady.
        let drift = CAKeyframeAnimation(keyPath: "transform.translation.x")
        drift.values = [0, 0, 0.85, -0.35, 0, 0]
        drift.keyTimes = [0, 0.58, 0.594, 0.61, 0.63, 1]
        drift.duration = 4.3
        drift.repeatCount = .infinity
        echo.add(drift, forKey: "drift")
        let flicker = CAKeyframeAnimation(keyPath: "opacity")
        flicker.values = [0, 0, 0.8, 0.6, 0, 0]
        flicker.keyTimes = drift.keyTimes
        flicker.duration = drift.duration
        flicker.repeatCount = .infinity
        echo.add(flicker, forKey: "flicker")
    }

    func lock() {
        guard !locked else { return }
        locked = true
        echo.removeAnimation(forKey: "drift")
        echo.removeAnimation(forKey: "flicker")
        syncPulse(amplitude: 1.7, duration: 0.115)
    }

    private func syncPulse(amplitude: CGFloat, duration: Double) {
        for (strip, amount) in [(tracking, amplitude), (echo, -amplitude * 0.7)] {
            let shift = CAKeyframeAnimation(keyPath: "transform.translation.x")
            shift.values = [0, amount, -amount * 0.55, amount * 0.3, 0]
            shift.keyTimes = [0, 0.16, 0.37, 0.63, 1]
            shift.duration = duration
            strip.add(shift, forKey: "sync")
            let visibility = CABasicAnimation(keyPath: "opacity")
            visibility.fromValue = 1
            visibility.toValue = 0
            visibility.duration = duration
            strip.add(visibility, forKey: "syncStrength")
        }
    }

    private static func noise() -> CGImage? {
        let w = 256, h = 144
        let count = w * h
        var bytes = Data(count: count)
        bytes.withUnsafeMutableBytes { (buffer: UnsafeMutableRawBufferPointer) in
            let ptr = buffer.bindMemory(to: UInt64.self)
            var state: UInt64 = 0x9E3779B97F4A7C15
            for i in 0..<ptr.count {
                state ^= state >> 12
                state ^= state << 25
                state ^= state >> 27
                ptr[i] = state &* 0x2545F4914F6CDD1D
            }
        }
        guard let data = CGDataProvider(data: bytes as CFData) else { return nil }
        return CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 8, bytesPerRow: w,
                       space: CGColorSpaceCreateDeviceGray(), bitmapInfo: [], provider: data,
                       decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}
