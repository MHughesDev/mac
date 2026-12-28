// The VM bundle on disk and the Virtualization.framework configuration built from it. Adapted from the DeviceLab
// apple_vz helper (BundleConfig, VMBundle, makeConfiguration).

import Foundation
import Virtualization

/// config.json: what the helper itself keeps (the core passes cpus, memory and display on every `run`).
struct BundleConfig: Codable {
    var mac_address: String?
    var os_version: String?
    var build: String?
}

/// How a VM is started: the numbers the core passes on the command line.
struct RunSettings {
    var cpus: Int
    var memoryMB: Int
    var width: Int
    var height: Int
    var ppi: Int
    var share: URL?
    var userShare: URL? = nil
    var userShareWritable = false
}

struct VMBundle {
    let url: URL
    var disk: URL { url.appendingPathComponent("Disk.img") }
    var auxiliary: URL { url.appendingPathComponent("AuxiliaryStorage") }
    var hardwareModel: URL { url.appendingPathComponent("HardwareModel") }
    var machineIdentifier: URL { url.appendingPathComponent("MachineIdentifier") }
    var config: URL { url.appendingPathComponent("config.json") }

    func loadConfig() -> BundleConfig {
        guard let data = try? Data(contentsOf: config),
              let c = try? JSONDecoder().decode(BundleConfig.self, from: data)
        else {
            return BundleConfig()
        }
        return c
    }

    func saveConfig(_ c: BundleConfig) throws {
        try JSONEncoder().encode(c).write(to: config)
    }

    func loadPlatform() throws -> VZMacPlatformConfiguration {
        guard let model = VZMacHardwareModel(dataRepresentation: try Data(contentsOf: hardwareModel)) else {
            throw HelperFailure("the VM's hardware model file is damaged")
        }
        guard model.isSupported else {
            throw HelperFailure("this Mac cannot run the VM's hardware model (macOS on this Mac is too old)")
        }
        guard let identifier = VZMacMachineIdentifier(dataRepresentation: try Data(contentsOf: machineIdentifier)) else {
            throw HelperFailure("the VM's machine identifier file is damaged")
        }
        let platform = VZMacPlatformConfiguration()
        platform.hardwareModel = model
        platform.machineIdentifier = identifier
        platform.auxiliaryStorage = VZMacAuxiliaryStorage(contentsOf: auxiliary)
        return platform
    }
}

let guestAgentPort: UInt32 = 7070  // the macOS guest agent's vsock port (guest-protocol.md)
let guestShareName = "DeviceLab"  // the shared folder's name under /Volumes/My Shared Files in the guest

func makeConfiguration(
    bundle: VMBundle, mac: String?, settings: RunSettings, platform: VZMacPlatformConfiguration
) throws -> VZVirtualMachineConfiguration {
    let c = VZVirtualMachineConfiguration()
    c.platform = platform
    c.bootLoader = VZMacOSBootLoader()
    c.cpuCount = min(
        max(settings.cpus, VZVirtualMachineConfiguration.minimumAllowedCPUCount),
        VZVirtualMachineConfiguration.maximumAllowedCPUCount
    )
    var memory = UInt64(max(settings.memoryMB, 1)) * megabyte
    memory = min(
        max(memory, VZVirtualMachineConfiguration.minimumAllowedMemorySize),
        VZVirtualMachineConfiguration.maximumAllowedMemorySize
    )
    c.memorySize = memory - memory % megabyte

    let graphics = VZMacGraphicsDeviceConfiguration()
    graphics.displays = [
        VZMacGraphicsDisplayConfiguration(
            widthInPixels: settings.width, heightInPixels: settings.height, pixelsPerInch: settings.ppi
        ),
    ]
    c.graphicsDevices = [graphics]

    let disk = try VZDiskImageStorageDeviceAttachment(url: bundle.disk, readOnly: false)
    c.storageDevices = [VZVirtioBlockDeviceConfiguration(attachment: disk)]

    let network = VZVirtioNetworkDeviceConfiguration()
    network.attachment = VZNATNetworkDeviceAttachment()
    if let mac, let address = VZMACAddress(string: mac) {
        network.macAddress = address
    }
    c.networkDevices = [network]

    c.pointingDevices = [VZUSBScreenCoordinatePointingDeviceConfiguration()]
    c.keyboards = [VZUSBKeyboardConfiguration()]
    c.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
    // The guest agent's channel: vsock, no network path into the VM.
    c.socketDevices = [VZVirtioSocketDeviceConfiguration()]
    if let share = settings.share {
        let fs = VZVirtioFileSystemDeviceConfiguration(tag: VZVirtioFileSystemDeviceConfiguration.macOSGuestAutomountTag)
        // The provisioning directory always stays read-only, even for a writable user share.
        var directories = [guestShareName: VZSharedDirectory(url: share, readOnly: true)]
        if let userShare = settings.userShare {
            let values = try userShare.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
            guard values.isDirectory == true, values.isSymbolicLink != true else {
                throw HelperFailure("The selected shared folder is unavailable. Choose it again.")
            }
            directories["Shared"] = VZSharedDirectory(url: userShare, readOnly: !settings.userShareWritable)
        }
        fs.share = VZMultipleDirectoryShare(directories: directories)
        c.directorySharingDevices = [fs]
    }
    try c.validate()
    return c
}
