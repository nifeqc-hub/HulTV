import CoreImage
import CryptoKit
import Foundation
import ImageIO

// Only a recognized, explicitly selected airing can contribute a frame.
// The airing expires, but its next episode should reuse the same programme artwork.
struct ProgrammeCapture {
    let target: String
    let stop: Int64?
    var remaining = 5
    var next = ContinuousClock.now
    var writing = false
}

enum PlaybackArtwork {
    static func jpeg(_ picture: CIImage, context: CIContext, maxWidth: CGFloat, byteLimit: Int) -> Data? {
        let rect = picture.extent
        guard !rect.isInfinite, rect.width >= 16, rect.height >= 9 else { return nil }
        let scale = min(1, max(maxWidth / rect.width, maxWidth * 9 / 16 / rect.height))
        let image = picture.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        let unit = floor(min(image.extent.width / 16, image.extent.height / 9))
        let crop = CGRect(x: floor(image.extent.midX - 8 * unit), y: floor(image.extent.midY - 4.5 * unit),
                          width: 16 * unit, height: 9 * unit)
        let frame = image.cropped(to: crop)
        let rgb = CGColorSpaceCreateDeviceRGB()
        // Reject a black startup frame without replacing an existing good poster.
        let average = frame.applyingFilter("CIAreaAverage", parameters: [kCIInputExtentKey: CIVector(cgRect: crop)])
        var pixel = [UInt8](repeating: 0, count: 4)
        context.render(average, toBitmap: &pixel, rowBytes: 4, bounds: average.extent, format: .RGBA8, colorSpace: rgb)
        guard pixel.prefix(3).contains(where: { $0 > 12 }) else { return nil }
        let quality = CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String)
        for compression in [0.78, 0.64, 0.50, 0.40] {
            if let data = context.jpegRepresentation(of: frame, colorSpace: rgb,
                                                     options: [quality: compression]),
               data.count <= byteLimit { return data }
        }
        return nil
    }
}

// Separate from the channel Top Shelf and backups. No EPG text or source URLs in paths.
actor ProgrammePosters {
    static let shared = ProgrammePosters()
    private let directory = URL.cachesDirectory.appending(path: "ProgrammePosters", directoryHint: .isDirectory)
    private lazy var context = CIContext(options: [.cacheIntermediates: false])

    private func url(_ id: String) -> URL {
        let key = SHA256.hash(data: Data(id.utf8)).map { String(format: "%02x", $0) }.joined()
        return directory.appending(path: key + ".jpg")
    }

    func image(for id: String) -> CGImage? {
        guard !Task.isCancelled, let data = try? Data(contentsOf: url(id)),
              let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
    }

    func save(_ picture: CIImage, for id: String) -> Bool {
        guard !id.isEmpty,
              let data = PlaybackArtwork.jpeg(picture, context: context, maxWidth: 960, byteLimit: 180 * 1024)
        else { return false }
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try data.write(to: url(id), options: .atomic)
            trim()
            return true
        } catch { return false }
    }

    private func trim() {
        let keys: Set<URLResourceKey> = [.contentModificationDateKey, .fileSizeKey]
        guard let files = try? FileManager.default.contentsOfDirectory(at: directory,
                    includingPropertiesForKeys: Array(keys)) else { return }
        let entries = files.filter { $0.pathExtension == "jpg" }.compactMap { file -> (URL, Date, Int)? in
            guard let values = try? file.resourceValues(forKeys: keys) else { return nil }
            return (file, values.contentModificationDate ?? .distantPast, values.fileSize ?? 0)
        }.sorted { $0.1 > $1.1 }
        var bytes = 0
        for (index, entry) in entries.enumerated() {
            bytes += entry.2
            if index >= 120 || bytes > 24 * 1024 * 1024 { try? FileManager.default.removeItem(at: entry.0) }
        }
    }
}
