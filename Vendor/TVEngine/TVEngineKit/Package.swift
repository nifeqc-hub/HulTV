// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "TVEngineKit",
    platforms: [.tvOS(.v18)],
    products: [.library(name: "TVEngineKit", targets: ["TVEngineKit"])],
    targets: [
        .binaryTarget(name: "TVERustCore", path: "Vendor/TVERustCore.xcframework"),
        .target(name: "TVERustBuffer", path: "App/Bridge", publicHeadersPath: "include"),
        .target(name: "TVEngineKit", dependencies: ["TVERustCore", "TVERustBuffer"], path: "App/Core")
    ],
    swiftLanguageModes: [.v5]
)
