import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

// Apps, the daemon's half (plan item MAC-6): `install_app` and `list_apps`
// (DeviceLab `guest-protocol.md`). Both need no user session, so the root
// daemon serves them itself. `launch_app` and `terminate_app` need the
// user's GUI session and are relayed to the session helper (`AppControl.swift`).
//
// Everything here is portable: bundles are read from their `Info.plist`, and
// the macOS tools (`hdiutil`, `installer`) are run as programs whose paths are
// configurable, so the Linux tests drive the same code with stand-in scripts.

/// One app bundle, as `list_apps` reports it.
public struct AppBundle: Equatable, Sendable {
    public var bundleID: String
    public var name: String
    public var version: String?
    public var path: String

    public init(bundleID: String, name: String, version: String?, path: String) {
        self.bundleID = bundleID
        self.name = name
        self.version = version
        self.path = path
    }

    /// Reads `<path>/Contents/Info.plist` (XML or binary). Nil when `path` is
    /// not an app bundle with a `CFBundleIdentifier`.
    public static func read(_ path: String) -> AppBundle? {
        let plistPath = (path as NSString).appendingPathComponent("Contents/Info.plist")
        guard let data = FileManager.default.contents(atPath: plistPath),
              let plist = try? PropertyListSerialization.propertyList(from: data, options: [], format: nil) as? [String: Any],
              let bundleID = plist["CFBundleIdentifier"] as? String, !bundleID.isEmpty
        else { return nil }
        func text(_ key: String) -> String? {
            guard let value = plist[key] as? String, !value.isEmpty else { return nil }
            return value
        }
        let fallbackName = ((path as NSString).lastPathComponent as NSString).deletingPathExtension
        return AppBundle(
            bundleID: bundleID,
            name: text("CFBundleDisplayName") ?? text("CFBundleName") ?? fallbackName,
            version: text("CFBundleShortVersionString") ?? text("CFBundleVersion"),
            path: path
        )
    }

    /// The app bundles in `directory` and, `depth` levels down, in its
    /// subfolders (`/Applications/Utilities`). Never looks inside a bundle.
    public static func scan(_ directory: String, depth: Int = 2) -> [AppBundle] {
        let fm = FileManager.default
        guard let names = try? fm.contentsOfDirectory(atPath: directory) else { return [] }
        var found: [AppBundle] = []
        for name in names.sorted() where !name.hasPrefix(".") {
            let path = (directory as NSString).appendingPathComponent(name)
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: path, isDirectory: &isDir), isDir.boolValue else { continue }
            if (name as NSString).pathExtension.lowercased() == "app" {
                if let bundle = read(path) { found.append(bundle) }
            } else if depth > 0, !isSymlink(path) {
                found += scan(path, depth: depth - 1)
            }
        }
        return found
    }

    static func isSymlink(_ path: String) -> Bool {
        var st = stat()
        return lstat(path, &st) == 0 && (st.st_mode & S_IFMT) == S_IFLNK
    }
}

/// A running app, as the session helper reports it (`running_apps`, an
/// internal relay method) and `list_apps` merges in.
public struct RunningApp: Equatable, Sendable {
    public var bundleID: String
    public var name: String
    public var path: String?
    public var pid: Int32

    public init(bundleID: String, name: String, path: String?, pid: Int32) {
        self.bundleID = bundleID
        self.name = name
        self.path = path
        self.pid = pid
    }

    public var json: JSONValue {
        var o: [String: JSONValue] = ["bundle_id": .string(bundleID), "name": .string(name), "pid": .int(Int(pid))]
        if let path { o["path"] = .string(path) }
        return .object(o)
    }

    public init?(json: JSONValue) {
        guard let bundleID = json["bundle_id"]?.stringValue, let pid = json["pid"]?.intValue else { return nil }
        self.init(bundleID: bundleID, name: json["name"]?.stringValue ?? bundleID,
                  path: json["path"]?.stringValue, pid: Int32(truncatingIfNeeded: pid))
    }
}

/// Where apps live and which tools install them. The defaults are macOS's;
/// tests point them at a temporary tree and stand-in scripts.
public struct AppEnvironment: Sendable {
    /// Where `install_app` copies a `.app` (the protocol says `/Applications`).
    public var applicationsDir: String
    /// The system-wide folders `list_apps` reads.
    public var systemDirs: [String]
    /// The console user's folders `list_apps` reads (`~/Applications`); asked
    /// on every call because the console user changes.
    public var userDirs: @Sendable () -> [String]
    public var hdiutil: String
    public var installer: String
    /// Where disk images are mounted while installing.
    public var workDir: String
    /// How long `installer` may run (the host gives `install_app` 10 min).
    public var installerTimeout: Double
    public var hdiutilTimeout: Double

    public init(applicationsDir: String = "/Applications",
                systemDirs: [String] = ["/Applications", "/System/Applications"],
                userDirs: @escaping @Sendable () -> [String] = AppEnvironment.consoleUserApplications,
                hdiutil: String = "/usr/bin/hdiutil",
                installer: String = "/usr/sbin/installer",
                workDir: String = "/private/var/tmp",
                installerTimeout: Double = 540,
                hdiutilTimeout: Double = 120) {
        self.applicationsDir = applicationsDir
        self.systemDirs = systemDirs
        self.userDirs = userDirs
        self.hdiutil = hdiutil
        self.installer = installer
        self.workDir = workDir
        self.installerTimeout = installerTimeout
        self.hdiutilTimeout = hdiutilTimeout
    }

    /// `~/Applications` of the user logged in at the console; none at the
    /// login window.
    public static let consoleUserApplications: @Sendable () -> [String] = {
        guard let uid = ConsoleUser.uid(), let pw = getpwuid(uid_t(uid)), let dir = pw.pointee.pw_dir else { return [] }
        return [(String(cString: dir) as NSString).appendingPathComponent("Applications")]
    }
}

/// Installs apps from files already in the guest (put there with `push_file`).
public final class AppInstaller: @unchecked Sendable {
    public let environment: AppEnvironment
    /// One install at a time: two installs of the same app would race.
    private let lock = NSLock()

    public init(environment: AppEnvironment = AppEnvironment()) {
        self.environment = environment
    }

    enum Kind { case app, pkg, dmg }

    /// `install_app`: returns the bundle ids installed.
    public func install(params: [String: JSONValue]) throws -> [String] {
        guard let raw = params["path"]?.stringValue, !raw.isEmpty else {
            throw ProtocolError(.badParams, "path must be a non-empty string")
        }
        guard raw.hasPrefix("/") else {
            throw ProtocolError(.badParams, "path must be absolute")
        }
        let path = Self.trimmingTrailingSlashes(raw)
        let kind: Kind
        switch (path as NSString).pathExtension.lowercased() {
        case "app": kind = .app
        case "pkg", "mpkg": kind = .pkg
        case "dmg": kind = .dmg
        default:
            throw ProtocolError(.badParams, "install_app takes a .app bundle, a .pkg or a .dmg, not \(path)")
        }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir) else {
            throw ProtocolError(.failed, "\(path) does not exist")
        }

        lock.lock()
        defer { lock.unlock() }
        switch kind {
        case .app:
            return [try copyApp(path)]
        case .pkg:
            return try runInstaller(path)
        case .dmg:
            guard !isDir.boolValue else { throw ProtocolError(.failed, "\(path) is a folder, not a disk image") }
            return try installFromImage(path)
        }
    }

    /// Copies a bundle into the applications folder, replacing an app of the
    /// same name. The copy is made next to the target and renamed into place,
    /// so a failed copy never leaves half an app.
    func copyApp(_ source: String) throws -> String {
        guard let bundle = AppBundle.read(source) else {
            throw ProtocolError(.failed, "\(source) is not an app bundle (no Contents/Info.plist with a CFBundleIdentifier)")
        }
        let fm = FileManager.default
        let dir = environment.applicationsDir
        let name = (source as NSString).lastPathComponent
        let target = (dir as NSString).appendingPathComponent(name)
        if Self.samePath(source, target) { return bundle.bundleID }

        let tag = Self.randomTag()
        let staging = (dir as NSString).appendingPathComponent(".\(name).devicelab-install-\(tag)")
        let old = (dir as NSString).appendingPathComponent(".\(name).devicelab-old-\(tag)")
        do {
            try fm.copyItem(atPath: source, toPath: staging)
        } catch {
            try? fm.removeItem(atPath: staging)
            throw ProtocolError(.failed, "cannot copy \(name) to \(dir): \(Self.describe(error))")
        }
        let hadOld = fm.fileExists(atPath: target) || AppBundle.isSymlink(target)
        do {
            if hadOld { try fm.moveItem(atPath: target, toPath: old) }
        } catch {
            try? fm.removeItem(atPath: staging)
            throw ProtocolError(.failed, "cannot replace \(target): \(Self.describe(error))")
        }
        do {
            try fm.moveItem(atPath: staging, toPath: target)
        } catch {
            if hadOld { try? fm.moveItem(atPath: old, toPath: target) }
            try? fm.removeItem(atPath: staging)
            throw ProtocolError(.failed, "cannot move \(name) into \(dir): \(Self.describe(error))")
        }
        if hadOld { try? fm.removeItem(atPath: old) }
        return bundle.bundleID
    }

    /// Runs `installer -pkg <path> -target /`. A package does not say which
    /// apps it holds without unpacking it, so the result is the apps that are
    /// new or changed in the applications folder afterwards.
    func runInstaller(_ path: String) throws -> [String] {
        let before = snapshot()
        let outcome = try ExecRunner.run(
            ExecRequest(argv: [environment.installer, "-pkg", path, "-target", "/"],
                        timeout: environment.installerTimeout),
            defaultCwd: "/")
        guard outcome.exitCode == 0 else {
            throw ProtocolError(.failed, "installer failed (exit \(outcome.exitCode)): \(Self.reason(outcome))")
        }
        let after = snapshot()
        var ids: [String] = []
        for (path, entry) in after.sorted(by: { $0.key < $1.key }) where before[path] != entry {
            if !ids.contains(entry.bundleID) { ids.append(entry.bundleID) }
        }
        return ids
    }

    struct SnapshotEntry: Equatable {
        var bundleID: String
        var version: String?
        var modified: Date?
    }

    private func snapshot() -> [String: SnapshotEntry] {
        var entries: [String: SnapshotEntry] = [:]
        for bundle in AppBundle.scan(environment.applicationsDir) {
            let plist = (bundle.path as NSString).appendingPathComponent("Contents/Info.plist")
            let modified = (try? FileManager.default.attributesOfItem(atPath: plist))?[.modificationDate] as? Date
            entries[bundle.path] = SnapshotEntry(bundleID: bundle.bundleID, version: bundle.version, modified: modified)
        }
        return entries
    }

    /// Mounts the image read-only, installs the `.app` bundles at its top
    /// level (or, with none, its first `.pkg`) and unmounts it.
    func installFromImage(_ path: String) throws -> [String] {
        let fm = FileManager.default
        let mountPoint = (environment.workDir as NSString).appendingPathComponent("devicelab-dmg-\(Self.randomTag())")
        do {
            try fm.createDirectory(atPath: mountPoint, withIntermediateDirectories: false)
        } catch {
            throw ProtocolError(.failed, "cannot create a mount point in \(environment.workDir): \(Self.describe(error))")
        }
        var attached = false
        defer {
            if attached { detach(mountPoint) }
            _ = rmdir(mountPoint) // never recursive: if detach failed, the image's files stay untouched
        }
        // "Y" answers a license agreement some images show before mounting
        // (hdiutil may not read it: a closed pipe must not kill the agent).
        ignoreSIGPIPE()
        let attach = try ExecRunner.run(
            ExecRequest(argv: [environment.hdiutil, "attach", "-nobrowse", "-readonly", "-noautoopen", "-noverify",
                               "-mountpoint", mountPoint, path],
                        stdin: Array("Y\n".utf8), timeout: environment.hdiutilTimeout),
            defaultCwd: "/")
        guard attach.exitCode == 0 else {
            throw ProtocolError(.failed, "hdiutil could not mount \(path) (exit \(attach.exitCode)): \(Self.reason(attach))")
        }
        attached = true

        let names = ((try? fm.contentsOfDirectory(atPath: mountPoint)) ?? []).filter { !$0.hasPrefix(".") }.sorted()
        let apps = names.filter { ($0 as NSString).pathExtension.lowercased() == "app" }
        if !apps.isEmpty {
            return try apps.map { try copyApp((mountPoint as NSString).appendingPathComponent($0)) }
        }
        if let pkg = names.first(where: { ["pkg", "mpkg"].contains(($0 as NSString).pathExtension.lowercased()) }) {
            return try runInstaller((mountPoint as NSString).appendingPathComponent(pkg))
        }
        throw ProtocolError(.failed, "\(path) holds no .app or .pkg at its top level")
    }

    private func detach(_ mountPoint: String) {
        for argv in [[environment.hdiutil, "detach", mountPoint], [environment.hdiutil, "detach", "-force", mountPoint]] {
            if let outcome = try? ExecRunner.run(ExecRequest(argv: argv, timeout: environment.hdiutilTimeout), defaultCwd: "/"),
               outcome.exitCode == 0 {
                return
            }
        }
    }

    // MARK: helpers

    static func trimmingTrailingSlashes(_ path: String) -> String {
        var p = path
        while p.count > 1 && p.hasSuffix("/") { p.removeLast() }
        return p
    }

    static func samePath(_ a: String, _ b: String) -> Bool {
        URL(fileURLWithPath: a).resolvingSymlinksInPath().standardizedFileURL.path
            == URL(fileURLWithPath: b).resolvingSymlinksInPath().standardizedFileURL.path
    }

    static func randomTag() -> String {
        String(UUID().uuidString.prefix(8)).lowercased()
    }

    static func describe(_ error: Error) -> String {
        (error as NSError).localizedDescription
    }

    /// The tool's own words: its last few lines of output, trimmed.
    static func reason(_ outcome: ExecOutcome) -> String {
        let text = String(decoding: outcome.stderr + outcome.stdout, as: UTF8.self)
        let lines = text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        let tail = lines.suffix(5).joined(separator: " / ")
        if tail.isEmpty { return "no output" }
        return tail.count > 1000 ? String(tail.prefix(1000)) + "…" : tail
    }
}

/// `install_app` and `list_apps`, served by the root daemon.
public struct AppsCapability: Capability {
    public let name = "apps"
    private let installer: AppInstaller
    private let relay: SessionRelay?

    /// With a `relay`, `list_apps` asks the session helper which apps are
    /// running; without one (or with no helper connected) every app is
    /// reported as not running, since no GUI session runs apps then.
    public init(installer: AppInstaller = AppInstaller(), relay: SessionRelay? = nil) {
        self.installer = installer
        self.relay = relay
    }

    public var methods: [String: MethodHandler] {
        let installer = self.installer
        return [
            "install_app": { params in
                let ids = try installer.install(params: params)
                return .object(["bundle_ids": .array(ids.map { .string($0) })])
            },
        ]
    }

    public var contextMethods: [String: ContextMethodHandler] {
        let installer = self.installer
        let relay = self.relay
        return [
            "list_apps": { _, context in
                Self.listApps(environment: installer.environment, running: Self.running(relay, session: context.connectionID))
            },
        ]
    }

    static func running(_ relay: SessionRelay?, session: Int) -> [RunningApp] {
        guard let relay, relay.availableMethods.contains(SessionHelperProtocol.runningAppsMethod),
              let result = try? relay.call(method: SessionHelperProtocol.runningAppsMethod, params: [:], session: session, timeout: 10),
              case .array(let items)? = result["apps"]
        else { return [] }
        return items.compactMap(RunningApp.init(json:))
    }

    /// The installed apps (system folders, then the console user's), each
    /// path once, with `running` set from `running`; then running apps that
    /// live elsewhere.
    public static func listApps(environment: AppEnvironment, running: [RunningApp]) -> JSONValue {
        var seen = Set<String>()
        var bundles: [AppBundle] = []
        for dir in environment.systemDirs + environment.userDirs() {
            for bundle in AppBundle.scan(dir) where !seen.contains(normalized(bundle.path)) {
                seen.insert(normalized(bundle.path))
                bundles.append(bundle)
            }
        }
        // A running app is matched to an installed bundle by its path, or by
        // its bundle id when the helper could not tell the path.
        let runningPaths = Set(running.compactMap { $0.path.map(normalized) })
        let runningWithoutPath = Set(running.filter { $0.path == nil }.map(\.bundleID))
        var apps: [JSONValue] = bundles.map { bundle in
            let isRunning = runningPaths.contains(normalized(bundle.path)) || runningWithoutPath.contains(bundle.bundleID)
            var o: [String: JSONValue] = [
                "bundle_id": .string(bundle.bundleID), "name": .string(bundle.name),
                "path": .string(bundle.path), "running": .bool(isRunning),
            ]
            if let version = bundle.version { o["version"] = .string(version) }
            return .object(o)
        }
        let installedIDs = Set(bundles.map(\.bundleID))
        var added = Set<String>()
        for app in running {
            if let path = app.path {
                let key = normalized(path)
                if seen.contains(key) || added.contains(key) { continue }
                added.insert(key)
            } else if installedIDs.contains(app.bundleID) || added.contains("id:" + app.bundleID) {
                continue
            } else {
                added.insert("id:" + app.bundleID)
            }
            var o: [String: JSONValue] = ["bundle_id": .string(app.bundleID), "name": .string(app.name), "running": .bool(true)]
            if let path = app.path {
                o["path"] = .string(path)
                if let version = AppBundle.read(path)?.version { o["version"] = .string(version) }
            }
            apps.append(.object(o))
        }
        return .object(["apps": .array(apps)])
    }

    private static func normalized(_ path: String) -> String {
        AppInstaller.trimmingTrailingSlashes(URL(fileURLWithPath: path).standardizedFileURL.path)
    }
}
