import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// Writes a minimal app bundle: `<dir>/<name>.app/Contents/Info.plist`.
@discardableResult
func makeApp(in dir: String, name: String, bundleID: String?, version: String? = "1.0",
             displayName: String? = nil, binary: Bool = false) throws -> String {
    let app = (dir as NSString).appendingPathComponent("\(name).app")
    let contents = (app as NSString).appendingPathComponent("Contents")
    try FileManager.default.createDirectory(atPath: (contents as NSString).appendingPathComponent("MacOS"), withIntermediateDirectories: true)
    var plist: [String: Any] = ["CFBundleName": name]
    if let bundleID { plist["CFBundleIdentifier"] = bundleID }
    if let version { plist["CFBundleShortVersionString"] = version }
    if let displayName { plist["CFBundleDisplayName"] = displayName }
    let data = try PropertyListSerialization.data(fromPropertyList: plist, format: binary ? .binary : .xml, options: 0)
    try data.write(to: URL(fileURLWithPath: (contents as NSString).appendingPathComponent("Info.plist")))
    try Data("#!/bin/sh\n".utf8).write(to: URL(fileURLWithPath: (contents as NSString).appendingPathComponent("MacOS/\(name)")))
    return app
}

func writeScript(_ path: String, _ body: String) throws {
    try Data(("#!/bin/sh\n" + body).utf8).write(to: URL(fileURLWithPath: path))
    _ = chmod(path, 0o755)
}

/// A temporary tree standing in for a Mac: an applications folder, system and
/// user folders, and stand-ins for `installer` and `hdiutil` that log their
/// arguments. A "package" is a folder with `payload/*.app` (and `fail` to make
/// the installer fail); a "disk image" is a tar file the fake `hdiutil`
/// unpacks at the mount point and empties on detach.
final class FakeMac {
    let root: String
    let applications: String
    let system: String
    let user: String
    let work: String
    let tools: String
    let log: String

    init() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("dlapps-\(UUID().uuidString.prefix(8))").path
        applications = root + "/Applications"
        system = root + "/System/Applications"
        user = root + "/Users/me/Applications"
        work = root + "/work"
        tools = root + "/tools"
        log = root + "/tools.log"
        for dir in [applications, system, user, work, tools] {
            try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        }
        try writeScript(tools + "/installer", """
            echo "installer $*" >> '\(log)'
            pkg="$2"
            if [ "$1" != "-pkg" ] || [ "$3" != "-target" ] || [ "$4" != "/" ]; then echo "usage" >&2; exit 2; fi
            if [ -f "$pkg/fail" ]; then echo "installer: Error - $(cat "$pkg/fail")"; exit 1; fi
            for app in "$pkg"/payload/*.app; do [ -d "$app" ] && cp -R "$app" '\(applications)/'; done
            echo "installer: The install was successful."
            """)
        try writeScript(tools + "/hdiutil", """
            echo "hdiutil $*" >> '\(log)'
            verb="$1"; shift
            case "$verb" in
            attach)
              mp=""; img=""
              while [ $# -gt 0 ]; do
                case "$1" in -mountpoint) mp="$2"; shift ;; -*) ;; *) img="$1" ;; esac
                shift
              done
              [ -d "$mp" ] || { echo "hdiutil: attach failed - no mount point" >&2; exit 1; }
              tar -xf "$img" -C "$mp" 2>/dev/null || { echo "hdiutil: attach failed - image not recognized" >&2; exit 1; }
              ;;
            detach)
              for a in "$@"; do mp="$a"; done
              find "$mp" -mindepth 1 -delete
              ;;
            esac
            """)
    }

    var environment: AppEnvironment {
        let user = self.user
        return AppEnvironment(applicationsDir: applications, systemDirs: [applications, system], userDirs: { [user] },
                              hdiutil: tools + "/hdiutil", installer: tools + "/installer", workDir: work,
                              installerTimeout: 20, hdiutilTimeout: 20)
    }

    var toolLog: String { (try? String(contentsOfFile: log, encoding: .utf8)) ?? "" }

    /// A "package" folder whose payload holds the given apps.
    func makePackage(_ name: String, apps: [(String, String)], failure: String? = nil, in dir: String? = nil) throws -> String {
        let pkg = (dir ?? root) + "/\(name).pkg"
        try FileManager.default.createDirectory(atPath: pkg + "/payload", withIntermediateDirectories: true)
        for (app, id) in apps { try makeApp(in: pkg + "/payload", name: app, bundleID: id) }
        if let failure { try Data(failure.utf8).write(to: URL(fileURLWithPath: pkg + "/fail")) }
        return pkg
    }

    /// A "disk image": a tar of a staging folder filled by `fill`.
    func makeImage(_ name: String, fill: (String) throws -> Void) throws -> String {
        let staging = root + "/stage-\(name)"
        try FileManager.default.createDirectory(atPath: staging, withIntermediateDirectories: true)
        try fill(staging)
        let image = root + "/\(name).dmg"
        let outcome = try ExecRunner.run(ExecRequest(argv: ["tar", "-cf", image, "-C", staging, "."]), defaultCwd: root)
        XCTAssertEqual(outcome.exitCode, 0)
        try FileManager.default.removeItem(atPath: staging)
        return image
    }

    func remove() { try? FileManager.default.removeItem(atPath: root) }
}

private func ids(_ values: [String]) -> JSONValue { .array(values.map { .string($0) }) }

final class AppBundleTests: XCTestCase {
    private var mac: FakeMac!

    override func setUpWithError() throws { mac = try FakeMac() }
    override func tearDown() { mac.remove() }

    func testReadsXMLAndBinaryInfoPlists() throws {
        let xml = try makeApp(in: mac.root, name: "Editor", bundleID: "com.example.editor", version: "2.1", displayName: "The Editor")
        XCTAssertEqual(AppBundle.read(xml), AppBundle(bundleID: "com.example.editor", name: "The Editor", version: "2.1", path: xml))
        let binary = try makeApp(in: mac.root, name: "Viewer", bundleID: "com.example.viewer", version: nil, binary: true)
        XCTAssertEqual(AppBundle.read(binary), AppBundle(bundleID: "com.example.viewer", name: "Viewer", version: nil, path: binary))
        let noID = try makeApp(in: mac.root, name: "Broken", bundleID: nil)
        XCTAssertNil(AppBundle.read(noID))
        XCTAssertNil(AppBundle.read(mac.root + "/missing.app"))
    }

    func testScanFindsBundlesInSubfoldersButNotInsideBundles() throws {
        try makeApp(in: mac.applications, name: "A", bundleID: "com.example.a")
        try makeApp(in: mac.applications + "/Utilities", name: "B", bundleID: "com.example.b")
        let outer = try makeApp(in: mac.applications, name: "Outer", bundleID: "com.example.outer")
        try makeApp(in: outer + "/Contents/Helpers", name: "Inner", bundleID: "com.example.inner")
        try makeApp(in: mac.applications + "/.hidden", name: "H", bundleID: "com.example.hidden")
        try FileManager.default.createDirectory(atPath: mac.applications + "/Not An App", withIntermediateDirectories: true)
        let found = AppBundle.scan(mac.applications).map(\.bundleID)
        XCTAssertEqual(found, ["com.example.a", "com.example.outer", "com.example.b"])
        XCTAssertEqual(AppBundle.scan(mac.root + "/nowhere"), [])
    }
}

final class AppInstallTests: XCTestCase {
    private var mac: FakeMac!
    private var installer: AppInstaller!

    override func setUpWithError() throws {
        mac = try FakeMac()
        installer = AppInstaller(environment: mac.environment)
    }

    override func tearDown() { mac.remove() }

    private func install(_ path: String) throws -> JSONValue {
        let capability = AppsCapability(installer: installer)
        return try XCTUnwrap(capability.methods["install_app"])(["path": .string(path)])
    }

    private func installError(_ params: [String: JSONValue]) -> ProtocolError? {
        do {
            _ = try installer.install(params: params)
            return nil
        } catch {
            return error as? ProtocolError
        }
    }

    func testInstallsAnAppBundleIntoApplications() throws {
        let source = try makeApp(in: mac.root + "/Downloads", name: "Editor", bundleID: "com.example.editor")
        XCTAssertEqual(try install(source), .object(["bundle_ids": ids(["com.example.editor"])]))
        XCTAssertEqual(AppBundle.read(mac.applications + "/Editor.app")?.bundleID, "com.example.editor")
        XCTAssertTrue(FileManager.default.fileExists(atPath: source), "the source is left in place")
        // A trailing slash (as shells complete folders) is the same bundle.
        XCTAssertEqual(try install(source + "/"), .object(["bundle_ids": ids(["com.example.editor"])]))
        // Nothing left behind but the app.
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.applications), ["Editor.app"])
    }

    func testReinstallReplacesTheOldVersion() throws {
        try makeApp(in: mac.applications, name: "Editor", bundleID: "com.example.editor", version: "1.0")
        try Data("old".utf8).write(to: URL(fileURLWithPath: mac.applications + "/Editor.app/Contents/stale"))
        let source = try makeApp(in: mac.root + "/new", name: "Editor", bundleID: "com.example.editor", version: "2.0")
        XCTAssertEqual(try install(source), .object(["bundle_ids": ids(["com.example.editor"])]))
        XCTAssertEqual(AppBundle.read(mac.applications + "/Editor.app")?.version, "2.0")
        XCTAssertFalse(FileManager.default.fileExists(atPath: mac.applications + "/Editor.app/Contents/stale"))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.applications), ["Editor.app"])
    }

    func testInstallingAnAppAlreadyInApplicationsIsANoOp() throws {
        let app = try makeApp(in: mac.applications, name: "Editor", bundleID: "com.example.editor")
        XCTAssertEqual(try install(app), .object(["bundle_ids": ids(["com.example.editor"])]))
        XCTAssertNotNil(AppBundle.read(app))
    }

    func testBadPathsAndTypes() throws {
        XCTAssertEqual(installError([:])?.code, .badParams)
        XCTAssertEqual(installError(["path": .int(3)])?.code, .badParams)
        XCTAssertEqual(installError(["path": .string("Editor.app")])?.code, .badParams, "relative path")
        let zip = mac.root + "/Editor.zip"
        try Data("zip".utf8).write(to: URL(fileURLWithPath: zip))
        XCTAssertEqual(installError(["path": .string(zip)])?.code, .badParams, "another file type")
        let missing = installError(["path": .string(mac.root + "/Missing.app")])
        XCTAssertEqual(missing?.code, .failed)
        XCTAssertTrue(missing?.message.contains("does not exist") ?? false)
        let notABundle = try makeApp(in: mac.root, name: "Broken", bundleID: nil)
        let broken = installError(["path": .string(notABundle)])
        XCTAssertEqual(broken?.code, .failed)
        XCTAssertTrue(broken?.message.contains("not an app bundle") ?? false)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.applications), [])
    }

    func testInstallsAPackageWithInstaller() throws {
        try makeApp(in: mac.applications, name: "Existing", bundleID: "com.example.existing")
        let pkg = try mac.makePackage("Suite", apps: [("Writer", "com.example.writer"), ("Sheets", "com.example.sheets")])
        let result = try install(pkg)
        XCTAssertEqual(result, .object(["bundle_ids": ids(["com.example.sheets", "com.example.writer"])]))
        XCTAssertTrue(mac.toolLog.contains("installer -pkg \(pkg) -target /"), mac.toolLog)
    }

    func testAPackageThatReinstallsAnAppReportsIt() throws {
        let pkg = try mac.makePackage("Writer", apps: [("Writer", "com.example.writer")])
        _ = try install(pkg)
        // Same app again, new version: changed, so reported again.
        try FileManager.default.removeItem(atPath: pkg)
        let pkg2 = try mac.makePackage("Writer", apps: [])
        try makeApp(in: pkg2 + "/payload", name: "Writer", bundleID: "com.example.writer", version: "9.0")
        XCTAssertEqual(try install(pkg2), .object(["bundle_ids": ids(["com.example.writer"])]))
    }

    func testAFailingPackageIsFailedWithTheInstallersReason() throws {
        let pkg = try mac.makePackage("Bad", apps: [], failure: "The package is damaged")
        let error = installError(["path": .string(pkg)])
        XCTAssertEqual(error?.code, .failed)
        XCTAssertTrue(error?.message.contains("The package is damaged") ?? false, error?.message ?? "")
    }

    func testInstallsTheAppsInADiskImageAndDetachesIt() throws {
        let image = try mac.makeImage("Editor") { dir in
            try makeApp(in: dir, name: "Editor", bundleID: "com.example.editor")
            try FileManager.default.createSymbolicLink(atPath: dir + "/Applications", withDestinationPath: "/Applications")
        }
        XCTAssertEqual(try install(image), .object(["bundle_ids": ids(["com.example.editor"])]))
        XCTAssertEqual(AppBundle.read(mac.applications + "/Editor.app")?.bundleID, "com.example.editor")
        let log = mac.toolLog
        XCTAssertTrue(log.contains("hdiutil attach -nobrowse -readonly"), log)
        XCTAssertTrue(log.contains("hdiutil detach"), log)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.work), [], "the mount point is removed")
    }

    func testInstallsThePackageInADiskImage() throws {
        let image = try mac.makeImage("Suite") { dir in
            _ = try self.mac.makePackage("Suite", apps: [("Writer", "com.example.writer")], in: dir)
        }
        XCTAssertEqual(try install(image), .object(["bundle_ids": ids(["com.example.writer"])]))
        XCTAssertTrue(mac.toolLog.contains("installer -pkg \(mac.work)/devicelab-dmg-"), mac.toolLog)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.work), [])
    }

    func testADiskImageWithNothingToInstallIsFailedAndStillDetached() throws {
        let image = try mac.makeImage("Empty") { dir in
            try Data("readme".utf8).write(to: URL(fileURLWithPath: dir + "/README.txt"))
        }
        let error = installError(["path": .string(image)])
        XCTAssertEqual(error?.code, .failed)
        XCTAssertTrue(error?.message.contains("no .app or .pkg") ?? false)
        XCTAssertTrue(mac.toolLog.contains("hdiutil detach"))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.work), [])
    }

    func testADiskImageThatWillNotMountIsFailed() throws {
        let image = mac.root + "/Corrupt.dmg"
        try Data("not an image".utf8).write(to: URL(fileURLWithPath: image))
        let error = installError(["path": .string(image)])
        XCTAssertEqual(error?.code, .failed)
        XCTAssertTrue(error?.message.contains("image not recognized") ?? false, error?.message ?? "")
        XCTAssertFalse(mac.toolLog.contains("detach"), "nothing was attached")
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: mac.work), [])
    }

    func testMissingToolsAreFailed() throws {
        var environment = mac.environment
        environment.installer = mac.root + "/no-such-installer"
        let pkg = try mac.makePackage("Writer", apps: [("Writer", "com.example.writer")])
        XCTAssertThrowsError(try AppInstaller(environment: environment).install(params: ["path": .string(pkg)])) { error in
            XCTAssertEqual((error as? ProtocolError)?.code, .failed)
        }
    }
}

final class ListAppsTests: XCTestCase {
    private var mac: FakeMac!

    override func setUpWithError() throws { mac = try FakeMac() }
    override func tearDown() { mac.remove() }

    private func apps(_ running: [RunningApp] = []) -> [JSONValue] {
        guard case .array(let items)? = AppsCapability.listApps(environment: mac.environment, running: running)["apps"] else {
            XCTFail("no apps array")
            return []
        }
        return items
    }

    func testListsSystemAndUserApps() throws {
        let editor = try makeApp(in: mac.applications, name: "Editor", bundleID: "com.example.editor", version: "2.1")
        let terminal = try makeApp(in: mac.system + "/Utilities", name: "Terminal", bundleID: "com.apple.Terminal", version: nil)
        let mine = try makeApp(in: mac.user, name: "Mine", bundleID: "com.example.mine")
        XCTAssertEqual(apps(), [
            .object(["bundle_id": .string("com.example.editor"), "name": .string("Editor"), "version": .string("2.1"),
                     "path": .string(editor), "running": .bool(false)]),
            .object(["bundle_id": .string("com.apple.Terminal"), "name": .string("Terminal"),
                     "path": .string(terminal), "running": .bool(false)]),
            .object(["bundle_id": .string("com.example.mine"), "name": .string("Mine"), "version": .string("1.0"),
                     "path": .string(mine), "running": .bool(false)]),
        ])
    }

    func testMarksRunningAppsAndAddsThoseRunningFromElsewhere() throws {
        let editor = try makeApp(in: mac.applications, name: "Editor", bundleID: "com.example.editor")
        try makeApp(in: mac.applications, name: "Viewer", bundleID: "com.example.viewer")
        let elsewhere = try makeApp(in: mac.root + "/Downloads", name: "Tool", bundleID: "com.example.tool", version: "3.0")
        let list = apps([
            RunningApp(bundleID: "com.example.editor", name: "Editor", path: editor + "/", pid: 10),
            RunningApp(bundleID: "com.example.tool", name: "Tool", path: elsewhere, pid: 11),
            RunningApp(bundleID: "com.example.agent", name: "Agent", path: nil, pid: 12),
        ])
        XCTAssertEqual(list.map { $0["bundle_id"] }, ["com.example.editor", "com.example.viewer", "com.example.tool", "com.example.agent"].map { JSONValue.string($0) })
        XCTAssertEqual(list.map { $0["running"] }, [true, false, true, true].map { JSONValue.bool($0) })
        XCTAssertEqual(list[2]["version"], .string("3.0"))
        XCTAssertNil(list[3]["path"])
    }
}

/// An `AppController` standing in for NSWorkspace on Linux.
final class FakeAppController: AppController, @unchecked Sendable {
    private let lock = NSLock()
    private var installed: [String: String]
    private var running: [String: Int32] = [:]
    private var nextPID: Int32 = 4000
    private(set) var launches: [(String, [String])] = []

    init(installed: [String: String]) { self.installed = installed }

    func launch(bundleID: String, arguments: [String]) throws -> Int32? {
        lock.lock()
        defer { lock.unlock() }
        guard installed[bundleID] != nil else { throw ProtocolError(.failed, "no app with bundle id \(bundleID) is installed") }
        launches.append((bundleID, arguments))
        if let pid = running[bundleID] { return pid }
        nextPID += 1
        running[bundleID] = nextPID
        return nextPID
    }

    func terminate(bundleID: String) throws -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return running.removeValue(forKey: bundleID) != nil
    }

    func runningApps() -> [RunningApp] {
        lock.lock()
        defer { lock.unlock() }
        return running.sorted { $0.key < $1.key }.map { RunningApp(bundleID: $0.key, name: $0.key, path: installed[$0.key], pid: $0.value) }
    }
}

final class AppTerminatorTests: XCTestCase {
    private struct Child: TerminableApp {
        let process: Process
        var pid: Int32 { process.processIdentifier }
        func requestQuit() { _ = kill(pid, SIGTERM) }
        func forceQuit() { _ = kill(pid, SIGKILL) }
    }

    /// Starts `sh -c "<setup>: > <marker>; exec sleep 30"` and returns once
    /// the shell has run `setup` (a `trap`, say): a SIGTERM that arrives
    /// before the trap is installed kills the shell, which is not what a test
    /// of an app that ignores the quit means to check. (A fixed 0.1 s wait
    /// used to stand in for this, and lost the race on a busy machine.) The
    /// marker is a file, not a pipe on stdout: Foundation's `Process` on
    /// Linux then stops reporting `isRunning` correctly.
    private func spawn(_ setup: String) throws -> Process {
        let marker = FileManager.default.temporaryDirectory.appendingPathComponent("dlterm-\(UUID().uuidString.prefix(8))").path
        defer { _ = unlink(marker) }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", "\(setup): > '\(marker)'; exec sleep 30"]
        try p.run()
        let deadline = Date().addingTimeInterval(10)
        while !FileManager.default.fileExists(atPath: marker) && Date() < deadline {
            Thread.sleep(forTimeInterval: 0.01)
        }
        XCTAssertTrue(FileManager.default.fileExists(atPath: marker), "the shell did not start")
        return p
    }

    func testQuitsGracefullyFirst() throws {
        let p = try spawn("")
        let started = Date()
        try AppTerminator.terminate([Child(process: p)], graceful: 5, forced: 1, isAlive: { _ in p.isRunning })
        XCTAssertLessThan(Date().timeIntervalSince(started), 4)
        p.waitUntilExit()
        XCTAssertEqual(p.terminationReason, .uncaughtSignal)
        XCTAssertEqual(p.terminationStatus, SIGTERM)
    }

    func testForcesAnAppThatIgnoresTheQuit() throws {
        let p = try spawn("trap '' TERM; ")
        try AppTerminator.terminate([Child(process: p)], graceful: 0.4, forced: 3, isAlive: { _ in p.isRunning })
        p.waitUntilExit()
        XCTAssertEqual(p.terminationStatus, SIGKILL)
    }

    func testFailsWhenTheAppWillNotDie() {
        struct Stubborn: TerminableApp {
            var pid: Int32 { 999_999 }
            func requestQuit() {}
            func forceQuit() {}
        }
        XCTAssertThrowsError(try AppTerminator.terminate([Stubborn()], graceful: 0.1, forced: 0.1, isAlive: { _ in true })) { error in
            XCTAssertEqual((error as? ProtocolError)?.code, .failed)
        }
    }

    func testProcessExists() {
        XCTAssertTrue(AppTerminator.processExists(getpid()))
        XCTAssertFalse(AppTerminator.processExists(Int32.max - 1))
    }
}

private let token = "apps-token-0123456789"
private let daemonMethods = ["health", "pull_file", "push_file", "install_app", "list_apps"]

/// The app methods end to end: a fake host, the real daemon (server and hub),
/// and a real session helper with a stand-in `AppController`.
final class AppRelayTests: XCTestCase {
    private var mac: FakeMac!
    private var server: AgentServer?
    private var hub: SessionHelperHub?
    private var helper: SessionHelper?
    private var agentPath = ""
    private var hubPath = ""
    private var controller: FakeAppController!

    override func setUpWithError() throws {
        mac = try FakeMac()
        let editor = try makeApp(in: mac.applications, name: "Editor", bundleID: "com.example.editor")
        try makeApp(in: mac.applications, name: "Viewer", bundleID: "com.example.viewer")
        controller = FakeAppController(installed: ["com.example.editor": editor])
        let tag = UUID().uuidString.prefix(8)
        agentPath = "/tmp/dlaa-\(tag).sock"
        hubPath = "/tmp/dlah-\(tag).sock"
        let uid = getuid()
        let hub = SessionHelperHub(listener: try SocketListener.unix(path: hubPath, mode: 0o666), policy: { $0 == uid })
        hub.start()
        self.hub = hub
        let server = AgentServer(listener: try SocketListener.unix(path: agentPath),
                                 registry: AgentServer.defaultRegistry(relay: hub, apps: AppInstaller(environment: mac.environment)),
                                 tokens: StaticTokenSource(token))
        hub.onChange = { [server] in server.capabilitiesChanged() }
        server.start()
        self.server = server
    }

    override func tearDown() {
        helper?.stop()
        server?.stop()
        hub?.stop()
        mac.remove()
    }

    private func host() throws -> FakeHost {
        let host = FakeHost(connection: try SocketConnection.connectUnix(path: agentPath))
        XCTAssertNotNil(try host.hello(token: token)["result"])
        return host
    }

    private func capabilities() throws -> JSONValue? {
        let h = FakeHost(connection: try SocketConnection.connectUnix(path: agentPath))
        return try h.hello(token: token)["result"]?["capabilities"]
    }

    private func startHelper(apps: AppController?, desktop: DesktopServices? = nil) throws {
        let path = hubPath
        let helper = SessionHelper(connect: { try SocketConnection.connectUnix(path: path) }, execCwd: mac.root,
                                   apps: apps, desktop: desktop, uiTree: nil)
        helper.start(retry: 0.05, refusedRetry: 0.05)
        self.helper = helper
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5), "helper did not connect")
    }

    func testWithoutTheHelperLaunchAndTerminateAreUnsupported() throws {
        XCTAssertEqual(try capabilities(), ids(daemonMethods))
        let h = try host()
        for method in ["launch_app", "terminate_app"] {
            let reply = try h.call(method, ["bundle_id": .string("com.example.editor")])
            XCTAssertEqual(reply["error"]?["code"], .string("unsupported"), method)
            XCTAssertTrue(reply["error"]?["message"]?.stringValue?.contains("not connected") ?? false)
        }
        // list_apps and install_app need no user session.
        let list = try h.call("list_apps")["result"]?["apps"]
        XCTAssertEqual(list?.arrayCount, 2)
        let source = try makeApp(in: mac.root + "/Downloads", name: "Tool", bundleID: "com.example.tool")
        XCTAssertEqual(try h.call("install_app", ["path": .string(source)])["result"], .object(["bundle_ids": ids(["com.example.tool"])]))
        XCTAssertEqual(try h.call("list_apps")["result"]?["apps"]?.arrayCount, 3)
    }

    func testAHelperWithoutAppControlOffersOnlyExec() throws {
        try startHelper(apps: nil)
        XCTAssertEqual(try capabilities(), ids(daemonMethods + ["exec"]))
        let reply = try host().call("launch_app", ["bundle_id": .string("com.example.editor")])
        XCTAssertEqual(reply["error"]?["code"], .string("unsupported"))
    }

    func testHelperAddsLaunchAndTerminate() throws {
        try startHelper(apps: controller)
        XCTAssertEqual(try capabilities(), ids(daemonMethods + ["exec", "launch_app", "terminate_app"]))
        helper?.stop()
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(connected: false, timeout: 5))
        XCTAssertEqual(try capabilities(), ids(daemonMethods))
    }

    func testAHelperWithAppsAndDesktopOffersBoth() throws {
        try startHelper(apps: controller, desktop: FakeDesktop())
        XCTAssertEqual(try capabilities(), ids(daemonMethods + ["exec", "launch_app", "terminate_app"] + Desktop.allMethods))
        let h = try host()
        XCTAssertNotNil(try h.call("launch_app", ["bundle_id": .string("com.example.editor")])["result"]?["pid"])
        XCTAssertEqual(try h.call("clipboard_set", ["text": .string("hi")])["result"], .object([:]))
        XCTAssertEqual(try h.call("clipboard_get")["result"], .object(["text": .string("hi")]))
    }

    func testLaunchListAndTerminate() throws {
        try startHelper(apps: controller)
        let h = try host()
        let launched = try h.call("launch_app", ["bundle_id": .string("com.example.editor"), "args": .array([.string("--fresh")])])
        let pid = try XCTUnwrap(launched["result"]?["pid"]?.intValue)
        XCTAssertEqual(controller.launches.last?.1, ["--fresh"])

        let list = try XCTUnwrap(h.call("list_apps")["result"]?["apps"])
        guard case .array(let items) = list else { return XCTFail("no apps") }
        let running = items.filter { $0["running"] == .bool(true) }.map { $0["bundle_id"] }
        XCTAssertEqual(running, [.string("com.example.editor")])

        // Launching again brings the same instance to the front.
        XCTAssertEqual(try h.call("launch_app", ["bundle_id": .string("com.example.editor")])["result"]?["pid"], .int(pid))

        XCTAssertEqual(try h.call("terminate_app", ["bundle_id": .string("com.example.editor")])["result"], .object(["terminated": .bool(true)]))
        XCTAssertEqual(try h.call("terminate_app", ["bundle_id": .string("com.example.editor")])["result"], .object(["terminated": .bool(false)]))
        XCTAssertEqual(try h.call("terminate_app", ["bundle_id": .string("com.example.unknown")])["result"], .object(["terminated": .bool(false)]))
    }

    func testLaunchErrors() throws {
        try startHelper(apps: controller)
        let h = try host()
        let unknown = try h.call("launch_app", ["bundle_id": .string("com.example.unknown")])
        XCTAssertEqual(unknown["error"]?["code"], .string("failed"))
        XCTAssertTrue(unknown["error"]?["message"]?.stringValue?.contains("com.example.unknown") ?? false)
        XCTAssertEqual(try h.call("launch_app")["error"]?["code"], .string("bad_params"))
        XCTAssertEqual(try h.call("launch_app", ["bundle_id": .string("")])["error"]?["code"], .string("bad_params"))
        XCTAssertEqual(try h.call("launch_app", ["bundle_id": .string("com.example.editor"), "args": .string("-x")])["error"]?["code"], .string("bad_params"))
        XCTAssertEqual(try h.call("launch_app", ["bundle_id": .string("com.example.editor"), "args": .array([.int(1)])])["error"]?["code"], .string("bad_params"))
        XCTAssertEqual(try h.call("terminate_app", ["bundle_id": .int(1)])["error"]?["code"], .string("bad_params"))
    }

    func testTheInternalRunningAppsQuestionIsNotAProtocolMethod() throws {
        try startHelper(apps: controller)
        let reply = try host().call("running_apps")
        XCTAssertEqual(reply["error"]?["code"], .string("unknown_method"))
    }
}

extension JSONValue {
    var arrayCount: Int? {
        if case .array(let a) = self { return a.count }
        return nil
    }
}
