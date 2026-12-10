// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "Camlock",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "Camlock", targets: ["Camlock"]),
    ],
    targets: [
        .target(name: "Camlock", path: "swift/Sources/Camlock"),
        .testTarget(
            name: "CamlockTests",
            dependencies: ["Camlock"],
            path: "swift/Tests/CamlockTests"
        ),
    ],
    swiftLanguageModes: [.v6]
)
