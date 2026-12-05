// swift-tools-version:5.9
// The Swift SDK (sdk/swift), served from the repository's root so SwiftPM and Xcode can add it by URL.
import PackageDescription

let package = Package(
    name: "Forkbase",
    platforms: [.iOS(.v15), .macOS(.v12), .tvOS(.v15), .watchOS(.v8)],
    products: [
        .library(name: "Forkbase", targets: ["Forkbase"]),
    ],
    targets: [
        .target(name: "Forkbase", path: "sdk/swift/Sources/Forkbase"),
        .testTarget(name: "ForkbaseTests", dependencies: ["Forkbase"], path: "sdk/swift/Tests/ForkbaseTests"),
    ]
)
