// devicelab-guest-session: the DeviceLab guest agent's session helper.
//
// A LaunchAgent loaded in the logged-in user's Aqua session. It connects to
// the root daemon (devicelab-guest-agent) over a local Unix socket and serves
// the methods that need that user's GUI session: `exec` (as the user),
// `launch_app` and `terminate_app`, `open_url`, `clipboard_get`,
// `clipboard_set`, `set_display_size`, the daemon's `running_apps` question
// and, with the Accessibility permission, `ui_tree`.
// It never listens on a port, never talks to the host and never sees the
// device token; the daemon authenticates every call it relays.

import DeviceLabGuestAgent
import Foundation
#if os(macOS)
import ApplicationServices
#endif

let usage = """
    usage: devicelab-guest-session [--connect PATH] [--log-file PATH] [--no-accessibility-prompt]
           devicelab-guest-session --version

      --connect   the daemon's session socket (default \(SessionHelperProtocol.defaultSocketPath))
      --log-file  append the log here instead of standard error (a leading ~
                  is the user's home)
      --no-accessibility-prompt
                  on macOS, do not ask for the Accessibility permission at
                  start (ui_tree stays unavailable until it is granted)

    """

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("devicelab-guest-session: \(message)\n".utf8))
    exit(2)
}

var socketPath = SessionHelperProtocol.defaultSocketPath
var logPath: String?
var accessibilityPrompt = true

var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let arg = args.removeFirst()
    switch arg {
    case "--version":
        print("devicelab-guest-session \(AgentInfo.version) (\(GuestProtocol.identifier))")
        exit(0)
    case "-h", "--help":
        print(usage, terminator: "")
        exit(0)
    case "--connect":
        guard !args.isEmpty else { fail("--connect needs a value") }
        socketPath = args.removeFirst()
    case "--log-file":
        guard !args.isEmpty else { fail("--log-file needs a value") }
        logPath = args.removeFirst()
    case "--no-accessibility-prompt":
        accessibilityPrompt = false
    default:
        fail("unknown argument \(arg)\n\(usage)")
    }
}

var logHandle = FileHandle.standardError
if let logPath {
    let path = (logPath as NSString).expandingTildeInPath
    let dir = (path as NSString).deletingLastPathComponent
    try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    if !FileManager.default.fileExists(atPath: path) {
        FileManager.default.createFile(atPath: path, contents: nil, attributes: [.posixPermissions: 0o600])
    }
    if let handle = FileHandle(forWritingAtPath: path) {
        handle.seekToEndOfFile()
        logHandle = handle
    }
}
let sink = logHandle
let logSink: LogSink = { message in
    let stamp = ISO8601DateFormatter().string(from: Date())
    sink.write(Data("\(stamp) \(message)\n".utf8))
}

logSink("devicelab-guest-session \(AgentInfo.version) starting as uid \(getuid()); daemon socket \(socketPath)")
#if os(macOS)
// ui_tree needs the Accessibility permission, which belongs to this binary.
// Without it, macOS shows its prompt once and lists the helper, switched off,
// in System Settings > Privacy & Security > Accessibility; a person (or an MDM
// profile) has to switch it on. The helper notices within seconds.
let trusted = accessibilityPrompt ? AXUITreeSource.promptForPermission() : AXIsProcessTrusted()
if trusted {
    logSink("Accessibility permission granted; ui_tree is available")
} else {
    logSink("Accessibility permission not granted; ui_tree is unavailable until it is"
        + (accessibilityPrompt ? " (asked macOS to prompt)" : ""))
}
let isMacOS = true
#else
_ = accessibilityPrompt // ui_tree is macOS-only
let isMacOS = false
#endif
let helper = SessionHelper(
    connect: { try SocketConnection.connectUnix(path: socketPath) },
    desktopOnMainQueue: isMacOS,
    log: logSink
)
#if os(macOS)
// NSRunningApplication and NSWorkspace.runningApplications update only while
// the main run loop runs, so the relay is served on another thread and the
// main thread runs the loop (a timer keeps it from returning at once). The
// desktop methods are sent to the main queue, which that loop serves.
helper.start()
let keepAlive = Timer(timeInterval: 3600, repeats: true) { _ in }
RunLoop.main.add(keepAlive, forMode: .common)
while true {
    _ = RunLoop.main.run(mode: .default, before: .distantFuture)
}
#else
helper.runForever()
#endif
