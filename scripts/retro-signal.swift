// Regenerate the fixed part of the tvOS startup signal with:
// xcrun swift scripts/retro-signal.swift
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let file = URL(fileURLWithPath: "Apple/Assets.xcassets/RetroSignal.imageset/RetroSignal.png")
let width = 1280, height = 720
let rgb = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                    bytesPerRow: 0, space: rgb, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
let palette = [0xf7f6ed, 0xffdc31, 0x27e1ed, 0x38da78, 0xe952d9, 0xff4549, 0x3959e0]

// Slightly different delays for the three guns leave a fringe at each boundary.
// The outer 1.7% on each side provides overscan for horizontal sync movement.
var colors = [CGColor]()
var stops = [CGFloat]()
for i in 1..<palette.count {
    let edge = 0.017 + 0.966 * CGFloat(i) / CGFloat(palette.count)
    for offset: CGFloat in [-14, -7, -3, 0, 3, 7, 14] {
        func gun(_ shift: Int, delay: CGFloat) -> CGFloat {
            let a = CGFloat((palette[i - 1] >> shift) & 255)
            let b = CGFloat((palette[i] >> shift) & 255)
            let mix = 0.5 + 0.5 * tanh((offset - delay) / 4.5)
            return (a + (b - a) * mix) / 255
        }
        colors.append(CGColor(red: gun(16, delay: 2.5), green: gun(8, delay: 0),
                              blue: gun(0, delay: -2.5), alpha: 1))
        stops.append(edge + offset / CGFloat(width))
    }
}
let gradient = CGGradient(colorsSpace: rgb, colors: colors as CFArray, locations: stops)!

// A curved 240-line field with reproducible scanline timing and luminance variations.
var seed: UInt32 = 1991
func variation() -> CGFloat {
    seed = seed &* 1664525 &+ 1013904223
    return CGFloat(seed) / CGFloat(UInt32.max) - 0.5
}
for row in 0..<(height / 3) {
    let y = CGFloat(row * 3)
    let v = (y + 1.5) / CGFloat(height) * 2 - 1
    let bow = 19 * v * v
    let jitter = variation() * 1.5
    ctx.saveGState()
    ctx.clip(to: CGRect(x: 0, y: y, width: CGFloat(width), height: 3))
    ctx.drawLinearGradient(gradient, start: CGPoint(x: bow + jitter, y: y),
                           end: CGPoint(x: CGFloat(width) - bow + jitter, y: y),
                           options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
    ctx.setFillColor(gray: 0, alpha: 0.215 + variation() * 0.07)
    ctx.fill(CGRect(x: 0, y: y, width: CGFloat(width), height: 1))
    ctx.restoreGState()
}

let center = CGPoint(x: width / 2, y: height / 2)
ctx.translateBy(x: center.x, y: center.y)
ctx.scaleBy(x: center.x, y: center.y)
let tint = [CGColor(gray: 1, alpha: 0.09), CGColor(gray: 0, alpha: 0),
            CGColor(gray: 0, alpha: 0.12), CGColor(gray: 0, alpha: 0.48)]
let vignette = CGGradient(colorsSpace: rgb, colors: tint as CFArray, locations: [0, 0.44, 0.71, 1])!
ctx.drawRadialGradient(vignette, startCenter: .zero, startRadius: 0, endCenter: .zero,
                       endRadius: 1.41, options: [.drawsAfterEndLocation])

let output = CGImageDestinationCreateWithURL(file as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(output, ctx.makeImage()!, nil)
guard CGImageDestinationFinalize(output) else { fatalError("Could not write \(file.path)") }
