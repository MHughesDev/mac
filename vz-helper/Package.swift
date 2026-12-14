// swift-tools-version:5.9
import PackageDescription

// vz-helper: runs one macOS guest with Apple's Virtualization.framework (Apple silicon, macOS 14 or later).
// Ported from the DeviceLab apple_vz helper (see README.md). Public APIs only.
let package = Package(
    name: "vz-helper",
    platforms: [.macOS(.v14)],
    targets: [
        .executableTarget(
            name: "vz-helper",
            path: "Sources/vz-helper"
        ),
    ]
)
