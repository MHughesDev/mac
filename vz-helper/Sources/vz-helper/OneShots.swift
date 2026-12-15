// The one-shot commands: probe, latest-ipsw, fetch, install, machine-id. Each prints JSON lines on stdout and exits.

import Foundation
import Virtualization

// MARK: - probe

func runProbe() -> Never {
    var arm64 = false
    #if arch(arm64)
    arm64 = true
    #endif
    let v = ProcessInfo.processInfo.operatingSystemVersion
    // Saving a running VM (VZVirtualMachine.saveMachineStateTo) exists from macOS 14. Whether one particular VM
    // can be saved is checked again, against its real configuration, when `run` starts (the `ready` event).
    emit([
        "version": helperVersion,
        "macos": "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)",
        "arm64": arm64,
        "virtualization": VZVirtualMachine.isSupported,
        "save_restore": arm64 && v.majorVersion >= 14,
    ])
    exit(0)
}

// MARK: - latest-ipsw

func runLatestIPSW() -> Never {
    VZMacOSRestoreImage.fetchLatestSupported { result in
        switch result {
        case let .success(image):
            let v = image.operatingSystemVersion
            emit([
                "url": image.url.absoluteString,
                "build": image.buildVersion,
                "os_version": "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)",
            ])
            exit(0)
        case let .failure(error):
            fail("could not ask Apple for the latest macOS restore image: \(error.localizedDescription)")
        }
    }
    dispatchMain()
}

// MARK: - fetch

var downloadObservation: NSKeyValueObservation?

func runFetch() -> Never {
    guard let urlText = argValue("--url"), let url = URL(string: urlText), let out = argValue("--out") else {
        fail("usage: vz-helper fetch --url <url> --out <file>")
    }
    var lastReported = -1.0
    let task = URLSession.shared.downloadTask(with: url) { location, response, error in
        if let error {
            fail("the download failed: \(error.localizedDescription)")
        }
        if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            fail("the download failed: HTTP \(http.statusCode)")
        }
        guard let location else {
            fail("the download returned no file")
        }
        do {
            let target = URL(fileURLWithPath: out)
            try? FileManager.default.removeItem(at: target)
            try FileManager.default.moveItem(at: location, to: target)
        } catch {
            fail("could not save the download to \(out): \(error.localizedDescription)")
        }
        emit(["progress": 1.0])
        emit(["done": true])
        exit(0)
    }
    downloadObservation = task.progress.observe(\.fractionCompleted, options: [.new]) { p, _ in
        let f = p.fractionCompleted
        if f - lastReported >= 0.005 {
            lastReported = f
            emit(["progress": f])
        }
    }
    task.resume()
    dispatchMain()
}

// MARK: - machine-id

/// Writes a fresh machine identifier to `--out`. A duplicated device gets one so that two copies of a Mac can run at
/// the same time (the identifier is the VM's identity; `install` writes the first one the same way).
func runMachineID() -> Never {
    guard let out = argValue("--out") else {
        fail("usage: vz-helper machine-id --out <file>")
    }
    do {
        try VZMacMachineIdentifier().dataRepresentation.write(to: URL(fileURLWithPath: out), options: .atomic)
    } catch {
        fail("could not write the machine identifier to \(out): \(error.localizedDescription)")
    }
    emit(["done": true])
    exit(0)
}

// MARK: - install

var activeInstaller: VZMacOSInstaller?
var progressObservation: NSKeyValueObservation?

func runInstall() -> Never {
    guard let bundlePath = argValue("--bundle"), let ipswPath = argValue("--ipsw") else {
        fail("usage: vz-helper install --bundle <dir> --ipsw <file> ...")
    }
    let bundle = VMBundle(url: URL(fileURLWithPath: bundlePath))
    let ipsw = URL(fileURLWithPath: ipswPath)
    VZMacOSRestoreImage.load(from: ipsw) { result in
        switch result {
        case let .failure(error):
            fail("could not read the macOS restore image: \(error.localizedDescription)")
        case let .success(image):
            let v = image.operatingSystemVersion
            emit([
                "os_version": "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)",
                "build": image.buildVersion,
            ])
            DispatchQueue.main.async {
                install(image: image, ipsw: ipsw, bundle: bundle)
            }
        }
    }
    dispatchMain()
}

func install(image: VZMacOSRestoreImage, ipsw: URL, bundle: VMBundle) {
    guard let requirements = image.mostFeaturefulSupportedConfiguration else {
        fail("this macOS version cannot run in a virtual machine on this Mac")
    }
    guard requirements.hardwareModel.isSupported else {
        fail("this Mac does not support the hardware model of this macOS version")
    }
    do {
        try FileManager.default.createDirectory(at: bundle.url, withIntermediateDirectories: true)
        try requirements.hardwareModel.dataRepresentation.write(to: bundle.hardwareModel)
        try VZMacMachineIdentifier().dataRepresentation.write(to: bundle.machineIdentifier)
        _ = try VZMacAuxiliaryStorage(
            creatingStorageAt: bundle.auxiliary, hardwareModel: requirements.hardwareModel, options: []
        )
        let diskGB = max(intArg("--disk-gb", 64), 32)
        try? FileManager.default.removeItem(at: bundle.disk)
        guard FileManager.default.createFile(atPath: bundle.disk.path, contents: nil) else {
            fail("could not create \(bundle.disk.path)")
        }
        let handle = try FileHandle(forWritingTo: bundle.disk)
        try handle.truncate(atOffset: UInt64(diskGB) * 1024 * megabyte)  // sparse
        try handle.close()

        let v = image.operatingSystemVersion
        let config = BundleConfig(
            mac_address: VZMACAddress.randomLocallyAdministered().string,
            os_version: "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)",
            build: image.buildVersion
        )
        try bundle.saveConfig(config)
        let settings = RunSettings(
            cpus: max(intArg("--cpus", 4), requirements.minimumSupportedCPUCount),
            memoryMB: max(intArg("--memory-mb", 8192), Int(requirements.minimumSupportedMemorySize / megabyte)),
            width: intArg("--width", 1440),
            height: intArg("--height", 900),
            ppi: intArg("--ppi", 110),
            share: nil
        )
        let vm = VZVirtualMachine(
            configuration: try makeConfiguration(
                bundle: bundle, mac: config.mac_address, settings: settings, platform: bundle.loadPlatform()
            )
        )
        let installer = VZMacOSInstaller(virtualMachine: vm, restoringFromImageAt: ipsw)
        activeInstaller = installer
        progressObservation = installer.progress.observe(\.fractionCompleted, options: [.initial, .new]) { p, _ in
            emit(["progress": p.fractionCompleted])
        }
        installer.install { result in
            switch result {
            case .success:
                emit(["done": true])
                exit(0)
            case let .failure(error):
                fail("macOS installation failed: \(error.localizedDescription)")
            }
        }
    } catch {
        fail("could not create the virtual machine: \(error)")
    }
}
