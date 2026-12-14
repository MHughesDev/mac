// swift-tools-version:5.9
// The DeviceLab macOS guest agent (DeviceLab ADR-0029, plan item MAC-4).
import PackageDescription

let package = Package(
    name: "devicelab-guest-agent",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "devicelab-guest-agent", targets: ["GuestAgentMain"]),
        .library(name: "DeviceLabGuestAgent", targets: ["DeviceLabGuestAgent"]),
    ],
    targets: [
        // Protocol, framing, sessions, capabilities and transports. Portable:
        // builds on macOS and on Linux (where only the Unix/TCP test transports exist).
        .target(name: "DeviceLabGuestAgent"),
        .executableTarget(
            name: "GuestAgentMain",
            dependencies: ["DeviceLabGuestAgent"],
            path: "Sources/devicelab-guest-agent"
        ),
        .testTarget(
            name: "DeviceLabGuestAgentTests",
            dependencies: ["DeviceLabGuestAgent"]
        ),
    ]
)
