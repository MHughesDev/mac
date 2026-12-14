// swift-tools-version:5.9
// The DeviceLab macOS guest agent (DeviceLab ADR-0029, plan items MAC-4, MAC-5, MAC-7, MAC-8):
// the root daemon (`devicelab-guest-agent`, the vsock endpoint) and the per-user
// session helper (`devicelab-guest-session`, a LaunchAgent in the GUI session).
import PackageDescription

let package = Package(
    name: "devicelab-guest-agent",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "devicelab-guest-agent", targets: ["GuestAgentMain"]),
        .executable(name: "devicelab-guest-session", targets: ["GuestSessionMain"]),
        .library(name: "DeviceLabGuestAgent", targets: ["DeviceLabGuestAgent"]),
    ],
    targets: [
        // Protocol, framing, sessions, capabilities, transports, the helper
        // relay, exec, file transfer, the desktop methods (URL, clipboard,
        // display; their AppKit/CoreGraphics part is macOS-only) and the
        // ui_tree mapping (its AX reader is macOS-only). Portable: builds on
        // macOS and on Linux (where only the Unix/TCP test transports exist).
        .target(name: "DeviceLabGuestAgent"),
        .executableTarget(
            name: "GuestAgentMain",
            dependencies: ["DeviceLabGuestAgent"],
            path: "Sources/devicelab-guest-agent"
        ),
        .executableTarget(
            name: "GuestSessionMain",
            dependencies: ["DeviceLabGuestAgent"],
            path: "Sources/devicelab-guest-session"
        ),
        .testTarget(
            name: "DeviceLabGuestAgentTests",
            dependencies: ["DeviceLabGuestAgent"],
            // Golden files for ui_tree, read from the source tree (#filePath).
            exclude: ["Fixtures"]
        ),
    ]
)
