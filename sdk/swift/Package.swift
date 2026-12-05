// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "Forkbase",
    platforms: [.iOS(.v15), .macOS(.v12), .tvOS(.v15), .watchOS(.v8)],
    products: [
        .library(name: "Forkbase", targets: ["Forkbase"]),
    ],
    targets: [
        .target(name: "Forkbase"),
        // Swift Testing (Xcode 16 or a Swift 6 toolchain)
        .testTarget(name: "ForkbaseTests", dependencies: ["Forkbase"]),
    ]
)
