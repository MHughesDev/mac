// `run`: one VM, its window, its input and its commands. Adapted from the DeviceLab apple_vz helper's VMHost; what
// changed is the control channel (JSON lines on stdin and stdout instead of a token-protected TCP socket) and that
// the VM is created by a `boot` command, so one helper process can halt it, replace its files (a snapshot restore)
// and boot it again, or boot it from a saved state.

import AppKit
import Foundation
import Virtualization

final class VMHost: NSObject, VZVirtualMachineDelegate {
    let bundle: VMBundle
    private var settings: RunSettings
    private var mac: String?
    private var vm: VZVirtualMachine?
    private var bootedConfiguration: VZVirtualMachineConfiguration?
    private var view: VZVirtualMachineView!
    private var window: NSWindow!
    private var capture: WindowCapture!
    private var relay: GuestRelay!
    private var lastError: String?
    private var modifierFlags: NSEvent.ModifierFlags = []
    private var leftDown = false
    private var lastPoint = NSPoint.zero

    init(bundle: VMBundle, settings: RunSettings) {
        self.bundle = bundle
        self.settings = settings
        self.mac = bundle.loadConfig().mac_address
    }

    /// Creates the window and the guest relay and checks what this VM can do. Runs on main. Returns the `ready`
    /// event's fields.
    func setUp(name: String, visible: Bool) throws -> [String: Any] {
        // Building the configuration validates it: a bundle that cannot run says so here, before `ready`.
        let configuration = try makeConfiguration(
            bundle: bundle, mac: mac, settings: settings, platform: bundle.loadPlatform()
        )
        var saveRestore = false
        do {
            try configuration.validateSaveRestoreSupport()
            saveRestore = true
        } catch {
            logLine("vz-helper: saving the VM's memory is not available for this VM: \(error.localizedDescription)")
        }
        view = VZVirtualMachineView()
        view.capturesSystemKeys = true
        view.automaticallyReconfiguresDisplay = false
        let size = windowSize()
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = name
        window.isReleasedWhenClosed = false
        window.contentView = view
        window.contentAspectRatio = size
        window.acceptsMouseMovedEvents = true
        window.center()
        if visible {
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
        } else {
            window.orderBack(nil)
        }
        window.makeFirstResponder(view)
        capture = WindowCapture(windowID: CGWindowID(window.windowNumber))
        relay = GuestRelay { [unowned self] in try self.connectGuest() }
        try relay.start()
        return ["version": helperVersion, "guest_port": Int(relay.port), "save_restore": saveRestore]
    }

    private func windowSize() -> NSSize {
        let scale = NSScreen.main?.backingScaleFactor ?? 2
        return NSSize(width: CGFloat(settings.width) / scale, height: CGFloat(settings.height) / scale)
    }

    // MARK: VM lifecycle (the request thread waits; the VM lives on main)

    func boot(restore: String?) throws -> Reply {
        try awaitMain { done in
            if let vm = self.vm, vm.state != .stopped, vm.state != .error {
                throw HelperFailure("the VM is already started", code: "busy")
            }
            self.lastError = nil
            self.leftDown = false
            self.modifierFlags = []
            let configuration = try makeConfiguration(
                bundle: self.bundle, mac: self.mac, settings: self.settings, platform: self.bundle.loadPlatform()
            )
            self.bootedConfiguration = configuration
            let machine = VZVirtualMachine(configuration: configuration)
            machine.delegate = self
            self.view.virtualMachine = machine
            self.vm = machine
            if let restore {
                machine.restoreMachineStateFrom(url: URL(fileURLWithPath: restore)) { error in
                    if let error {
                        done(HelperFailure("the saved state could not be restored: \(error.localizedDescription)"))
                        return
                    }
                    machine.resume { result in
                        if case let .failure(e) = result {
                            done(HelperFailure("the VM did not resume: \(e.localizedDescription)"))
                        } else {
                            done(nil)
                        }
                    }
                }
            } else {
                machine.start { result in
                    if case let .failure(e) = result {
                        done(HelperFailure("the VM did not start: \(e.localizedDescription)"))
                    } else {
                        done(nil)
                    }
                }
            }
        }
        return onMain {
            Reply([
                "cpus": Int(bootedConfiguration?.cpuCount ?? 0),
                "memory_mib": Int((bootedConfiguration?.memorySize ?? 0) / megabyte),
                "width": settings.width, "height": settings.height,
            ])
        }
    }

    /// Powers the VM off at once and forgets it (the next `boot` makes a new one).
    func halt() throws {
        try awaitMain { done in
            guard let machine = self.vm, machine.state != .stopped else {
                done(nil)
                return
            }
            guard machine.canStop else {
                done(nil)
                return
            }
            machine.stop { error in
                if let error {
                    done(HelperFailure("the VM could not be stopped: \(error.localizedDescription)"))
                } else {
                    done(nil)
                }
            }
        }
    }

    func pause() throws {
        try awaitMain { done in
            guard let machine = self.vm, machine.state == .running, machine.canPause else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            machine.pause { result in
                if case let .failure(e) = result {
                    done(HelperFailure("the VM did not pause: \(e.localizedDescription)"))
                } else {
                    done(nil)
                }
            }
        }
    }

    func resume() throws {
        try awaitMain { done in
            guard let machine = self.vm, machine.state == .paused, machine.canResume else {
                throw HelperFailure("the VM is not paused", code: "busy")
            }
            machine.resume { result in
                if case let .failure(e) = result {
                    done(HelperFailure("the VM did not resume: \(e.localizedDescription)"))
                } else {
                    done(nil)
                }
            }
        }
    }

    func saveState(path: String) throws {
        try awaitMain { done in
            guard let machine = self.vm, machine.state == .paused else {
                throw HelperFailure("the VM must be paused to save its state", code: "busy")
            }
            machine.saveMachineStateTo(url: URL(fileURLWithPath: path)) { error in
                if let error {
                    done(HelperFailure("the VM's state could not be saved: \(error.localizedDescription)"))
                } else {
                    done(nil)
                }
            }
        }
    }

    /// Powers off and leaves, after the `state` event the core waits for.
    func finish(_ code: Int32) {
        emit(["event": "state", "state": "stopped"])
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
            exit(code)
        }
    }

    /// stdin closed: the core is gone, so the VM goes with it.
    func shutDownNow() {
        let done = DispatchSemaphore(value: 0)
        DispatchQueue.main.async {
            if let machine = self.vm, machine.canStop {
                machine.stop { _ in done.signal() }
            } else {
                done.signal()
            }
        }
        _ = done.wait(timeout: .now() + 10)
        exit(0)
    }

    // VZVirtualMachineDelegate
    func guestDidStop(_ virtualMachine: VZVirtualMachine) {
        logLine("vz-helper: the guest shut down")
        finish(0)
    }

    func virtualMachine(_ virtualMachine: VZVirtualMachine, didStopWithError error: Error) {
        lastError = error.localizedDescription
        logLine("vz-helper: the VM stopped with an error: \(error.localizedDescription)")
        finish(1)
    }

    var stateName: String {
        guard let vm else {
            return "stopped"
        }
        switch vm.state {
        case .stopped: return "stopped"
        case .running: return "running"
        case .paused: return "paused"
        case .error: return "error"
        case .starting: return "starting"
        case .stopping: return "stopping"
        default: return "running"  // pausing, resuming, saving, restoring
        }
    }

    // MARK: input (synthesised NSEvents handed to the VZVirtualMachineView)

    private func windowPoint(_ x: Double, _ y: Double) -> NSPoint {
        let b = view.bounds
        let px = min(max(x / Double(settings.width), 0), 1) * b.width
        let py = (1 - min(max(y / Double(settings.height), 0), 1)) * b.height
        return view.convert(NSPoint(x: px, y: py), to: nil)
    }

    private func mouse(_ type: NSEvent.EventType, at point: NSPoint, clicks: Int) throws {
        let pressed = type == .leftMouseDown || type == .leftMouseDragged || type == .rightMouseDown
        guard let event = NSEvent.mouseEvent(
            with: type, location: point, modifierFlags: modifierFlags,
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: clicks, pressure: pressed ? 1 : 0
        ) else {
            throw HelperFailure("could not create a mouse event")
        }
        switch type {
        case .leftMouseDown: view.mouseDown(with: event)
        case .leftMouseUp: view.mouseUp(with: event)
        case .rightMouseDown: view.rightMouseDown(with: event)
        case .rightMouseUp: view.rightMouseUp(with: event)
        case .leftMouseDragged: view.mouseDragged(with: event)
        default: view.mouseMoved(with: event)
        }
    }

    func pointer(_ args: [String: Any]) throws {
        let action = args.string("action") ?? "move"
        let right = args.string("button") == "right"
        let clicks = max(1, args.int("clicks") ?? 1)
        try onMain {
            guard vm?.state == .running else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            if let x = args.double("x"), let y = args.double("y") {
                lastPoint = windowPoint(x, y)
            }
            switch action {
            case "move":
                try mouse(leftDown ? .leftMouseDragged : .mouseMoved, at: lastPoint, clicks: 0)
            case "down":
                if !right {
                    leftDown = true
                }
                try mouse(right ? .rightMouseDown : .leftMouseDown, at: lastPoint, clicks: clicks)
            case "up":
                if !right {
                    leftDown = false
                }
                try mouse(right ? .rightMouseUp : .leftMouseUp, at: lastPoint, clicks: clicks)
            default:
                throw HelperFailure("unknown pointer action \(action)", code: "bad_request")
            }
        }
    }

    func scroll(_ args: [String: Any]) throws {
        let dx = Int32(args.int("dx") ?? 0)
        let dy = Int32(args.int("dy") ?? 0)
        try onMain {
            guard vm?.state == .running else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            if let x = args.double("x"), let y = args.double("y") {
                lastPoint = windowPoint(x, y)
                try mouse(.mouseMoved, at: lastPoint, clicks: 0)
            }
            guard let cg = CGEvent(
                scrollWheelEvent2Source: nil, units: .line, wheelCount: 2, wheel1: -dy, wheel2: -dx, wheel3: 0
            ), let event = NSEvent(cgEvent: cg) else {
                throw HelperFailure("could not create a scroll event")
            }
            view.scrollWheel(with: event)
        }
    }

    private static let modifierKeys: [UInt16: NSEvent.ModifierFlags] = [
        0x37: .command, 0x36: .command, 0x38: .shift, 0x3C: .shift, 0x3A: .option, 0x3D: .option,
        0x3B: .control, 0x3E: .control, 0x39: .capsLock, 0x3F: .function,
    ]

    /// The key code the core sends for "no key, only these characters" (a character the US layout has no key for).
    static let charsOnly: UInt16 = 0xFFFF

    func key(code: UInt16, down: Bool, chars: String) throws {
        try onMain {
            guard vm?.state == .running else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            let time = ProcessInfo.processInfo.systemUptime
            if let flag = VMHost.modifierKeys[code] {
                if down {
                    modifierFlags.insert(flag)
                } else {
                    modifierFlags.remove(flag)
                }
                guard let event = NSEvent.keyEvent(
                    with: .flagsChanged, location: .zero, modifierFlags: modifierFlags, timestamp: time,
                    windowNumber: window.windowNumber, context: nil, characters: "", charactersIgnoringModifiers: "",
                    isARepeat: false, keyCode: code
                ) else {
                    throw HelperFailure("could not create a modifier key event")
                }
                view.flagsChanged(with: event)
                return
            }
            if code == VMHost.charsOnly {
                // DRIFT: the guest's USB keyboard takes key codes, not characters. A character with no key is handed
                // to the view as an event that carries only the character; the view usually has no key to send for
                // it, so it does not reach the guest. Best effort, logged so it is not silent.
                if down {
                    logLine("vz-helper: no key for \(chars.debugDescription); posting it as characters only")
                }
            }
            guard let event = NSEvent.keyEvent(
                with: down ? .keyDown : .keyUp, location: .zero, modifierFlags: modifierFlags, timestamp: time,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code
            ) else {
                throw HelperFailure("could not create a key event")
            }
            if down {
                view.keyDown(with: event)
            } else {
                view.keyUp(with: event)
            }
        }
    }

    // MARK: display size

    static let minDisplay = (width: 640, height: 480)
    static let maxDisplay = (width: 8192, height: 8192)

    /// Resizes the running guest's display (VZGraphicsDisplay.reconfigure, macOS 14). The pixels per inch stay as
    /// created; the window keeps its on-screen scale.
    func resizeDisplay(width: Int, height: Int) throws {
        guard (VMHost.minDisplay.width...VMHost.maxDisplay.width).contains(width),
              (VMHost.minDisplay.height...VMHost.maxDisplay.height).contains(height)
        else {
            throw HelperFailure("unsupported display size \(width)x\(height)", code: "bad_request")
        }
        try onMain {
            guard let machine = vm, machine.state == .running else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            guard let display = machine.graphicsDevices.first?.displays.first else {
                throw HelperFailure("the VM has no display", code: "bad_request")
            }
            try display.reconfigure(sizeInPixels: CGSize(width: width, height: height))
            settings.width = width
            settings.height = height
            let size = windowSize()
            window.contentAspectRatio = size
            window.setContentSize(size)
        }
    }

    // MARK: guest agent

    /// Connects to the guest agent's vsock port. Called on a relay thread; the VM and its socket device are touched
    /// only on main (the VM's queue, where the completion handler also runs).
    func connectGuest() throws -> GuestBridge {
        let box = ResultBox<(VZVirtioSocketConnection, Int32)>()
        let done = DispatchSemaphore(value: 0)
        let pending = PendingGuestConnect()
        try onMain {
            guard let machine = vm, machine.state == .running else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            guard let device = machine.socketDevices.first as? VZVirtioSocketDevice else {
                throw HelperFailure("the VM has no virtio socket device", code: "guest_unavailable")
            }
            device.connect(toPort: guestAgentPort) { result in
                switch result {
                case let .success(connection):
                    if pending.abandoned {
                        connection.close()
                        return
                    }
                    box.set(.success((connection, connection.fileDescriptor)))
                case let .failure(error):
                    box.set(.failure(error))
                }
                done.signal()
            }
        }
        if done.wait(timeout: .now() + 5) == .timedOut {
            onMain {
                pending.abandoned = true
                if case let .success((connection, _))? = box.get() {
                    connection.close()  // arrived between the timeout and here
                }
            }
            throw HelperFailure("the guest agent did not answer on vsock port \(guestAgentPort)", code: "timeout")
        }
        switch box.get() {
        case let .success((connection, fd))?:
            return GuestBridge(connection: connection, guestFD: fd)
        case let .failure(error)?:
            throw HelperFailure(
                "the guest agent does not answer on vsock port \(guestAgentPort): \(error.localizedDescription)",
                code: "guest_unavailable",
                hint: "Install the guest agent in the VM (INSTALL.txt in the VM's shared folder)."
            )
        case nil:
            throw HelperFailure("the vsock connect returned nothing", code: "guest_unavailable")
        }
    }

    // MARK: commands

    func handle(_ cmd: String, _ args: [String: Any]) throws -> Reply {
        switch cmd {
        case "boot":
            return try boot(restore: args.string("restore"))
        case "halt":
            try halt()
            return Reply()
        case "pause":
            try pause()
            return Reply()
        case "resume":
            try resume()
            return Reply()
        case "save_state":
            guard let path = args.string("path") else {
                throw HelperFailure("save_state needs path", code: "bad_request")
            }
            try saveState(path: path)
            return Reply()
        case "state":
            return onMain { Reply(["state": stateName, "error": lastError ?? ""]) }
        case "frame":
            guard onMain({ vm?.state == .running || vm?.state == .paused }) else {
                throw HelperFailure("the VM is not running", code: "busy")
            }
            let size = onMain { (width: settings.width, height: settings.height) }
            let image = try capture.capture(width: size.width, height: size.height)
            let scaled = downscaled(image, maxWidth: args.int("max_width") ?? 0)
            guard let data = encodeImage(scaled, format: "jpeg", quality: args.double("quality") ?? 0.7) else {
                throw HelperFailure("could not encode the frame", code: "capture_failed")
            }
            return Reply(["width": scaled.width, "height": scaled.height, "format": "jpeg"], payload: data)
        case "pointer":
            try pointer(args)
            return Reply()
        case "scroll":
            try scroll(args)
            return Reply()
        case "key":
            guard let code = args.int("keycode") else {
                throw HelperFailure("key needs keycode", code: "bad_request")
            }
            try key(code: UInt16(truncatingIfNeeded: code), down: args.bool("down") ?? true, chars: args.string("chars") ?? "")
            return Reply()
        case "keys":
            guard let strokes = args["strokes"] as? [[Any]] else {
                throw HelperFailure("keys needs strokes", code: "bad_request")
            }
            let delay = UInt32(max(0, args.int("delay_ms") ?? 8)) * 1000
            for stroke in strokes {
                guard stroke.count >= 2, let code = (stroke[0] as? NSNumber)?.uint16Value,
                      let down = (stroke[1] as? NSNumber)?.boolValue
                else {
                    throw HelperFailure("bad stroke \(stroke)", code: "bad_request")
                }
                try key(code: code, down: down, chars: stroke.count > 2 ? (stroke[2] as? String ?? "") : "")
                if delay > 0 {
                    usleep(delay)
                }
            }
            return Reply()
        case "display":
            guard let width = args.int("width"), let height = args.int("height") else {
                throw HelperFailure("display needs width and height", code: "bad_request")
            }
            try resizeDisplay(width: width, height: height)
            return onMain { Reply(["width": settings.width, "height": settings.height]) }
        case "stop":
            let force = args.bool("force") ?? false
            try onMain {
                guard let machine = vm, machine.state != .stopped, machine.state != .error else {
                    finish(0)
                    return
                }
                if force {
                    machine.stop { error in
                        if let error {
                            logLine("vz-helper: stop failed: \(error.localizedDescription)")
                        }
                        self.finish(0)
                    }
                } else {
                    guard machine.canRequestStop else {
                        throw HelperFailure("the VM cannot be asked to shut down right now", code: "busy")
                    }
                    try machine.requestStop()
                }
            }
            return Reply()
        case "show":
            onMain {
                NSApp.activate(ignoringOtherApps: true)
                window.makeKeyAndOrderFront(nil)
            }
            return Reply()
        case "quit":
            DispatchQueue.global().async { self.shutDownNow() }
            return Reply()
        default:
            throw HelperFailure("unknown command \(cmd)", code: "unknown_command")
        }
    }
}

func runVM() -> Never {
    guard let bundlePath = argValue("--bundle") else {
        fail("usage: vz-helper run --bundle <dir> [--share <dir>] [--user-share <dir> --user-share-mode ro|rw] [--cpus N] [--memory-mb M] [--width W --height H --ppi P]")
    }
    let bundle = VMBundle(url: URL(fileURLWithPath: bundlePath))
    var settings = RunSettings(
        cpus: intArg("--cpus", 4),
        memoryMB: intArg("--memory-mb", 8192),
        width: intArg("--width", 1440),
        height: intArg("--height", 900),
        ppi: intArg("--ppi", 110),
        share: argValue("--share").map { URL(fileURLWithPath: $0, isDirectory: true) }
    )
    let mode = argValue("--user-share-mode")
    if let path = argValue("--user-share") {
        guard settings.share != nil, mode == "ro" || mode == "rw", path.hasPrefix("/") else {
            fail("a user share requires a provisioning directory, an absolute path and an explicit mode")
        }
        settings.userShare = URL(fileURLWithPath: path, isDirectory: true)
        settings.userShareWritable = mode == "rw"
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let host = VMHost(bundle: bundle, settings: settings)
    var ready: [String: Any] = [:]
    do {
        ready = try host.setUp(name: argValue("--name") ?? "macOS (vz-helper)", visible: argValue("--window") == "visible")
    } catch {
        fail("cannot set up the VM: \(error)")
    }
    if settings.userShare != nil { ready["user_share_mode"] = settings.userShareWritable ? "rw" : "ro" }
    ready["event"] = "ready"
    emit(ready)
    let server = StdioServer { cmd, args in try host.handle(cmd, args) }
    let reader = Thread {
        server.serve()
        // stdin closed: the core went away.
        host.shutDownNow()
    }
    reader.name = "vz-requests"
    reader.start()
    app.run()
    exit(0)
}
