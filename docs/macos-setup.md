# Getting macOS onto a device (MAC-E3)

This is what happens between "create a device" and "a Mac desktop you can use", step by step, for a person. The code
is `core/src/macos/` and the QEMU backend (`core/src/backend/qemu/`). It applies to the QEMU backend: Windows, Linux
and Intel Macs. (Apple-silicon Macs use the Virtualization framework, MAC-E7.)

> **Licence.** Apple's macOS licence allows macOS to run only on Apple-branded hardware. Running it under QEMU on a
> PC breaks that licence, and that is your responsibility. This repository ships no macOS and no OSK key; you
> download macOS from Apple and enter the key yourself. See [NOTICE](../NOTICE) for the third-party licences.

## What you need

| | |
| --- | --- |
| QEMU 8 or newer | `qemu-system-x86_64` and `qemu-img`. **On Windows, QEMU 7.1 or newer**: QMP (QEMU's control channel) runs on a Unix-domain socket on every host, and Windows QEMU supports that from 7.1. An older QEMU on Windows is refused with an error; there is no TCP fallback, because a loopback port is open to every program on the machine. |
| UEFI firmware (OVMF) | See the README's QEMU section. |
| Hardware acceleration | KVM on Linux, WHPX on Windows, HVF on an Intel Mac. Without it macOS runs emulated (TCG), too slowly to finish an install in reasonable time. |
| **Linux only: `kvm.ignore_msrs=1`** | macOS reads model-specific registers KVM does not emulate; without this setting the guest stops at boot. Run `echo 1 \| sudo tee /sys/module/kvm/parameters/ignore_msrs` (until the next reboot) and put `options kvm ignore_msrs=1` in `/etc/modprobe.d/kvm.conf` to keep it. A running device's notes say so when it is off. |
| The OSK key | Apple's 64-character SMC key. See [the OSK key](#the-osk-key). |
| Disk space | About 15 GiB for the recovery image and its converted copy (kept in the cache), plus the device's disk (80 GiB, sparse). |
| Network | The emulator downloads OpenCore from GitHub and the recovery image from Apple, and the macOS installer downloads macOS itself inside the guest. |

## The steps

### 1. The OSK key

macOS refuses to run unless the SMC (the Mac's system management controller) answers a challenge with Apple's OSK
key. QEMU's `isa-applesmc` device holds it. The key is Apple's property, so this project does not contain it, not
even in tests; it is not in the repository, the cache, the device folder or any log.

The emulator asks for it **once**, at first setup (`Emulator::set_osk`; the window's first-run screen in MAC-E5).
It is checked **by format only** (64 printable ASCII characters, no comma) and then stored in your operating
system's keychain (Windows Credential Manager, macOS Keychain, the Secret Service on Linux) through the `keyring`
crate. The error for a malformed key never repeats it. You obtain the key yourself, for example from your own Mac.

Starting a device without a stored key fails with "the OSK key has not been entered yet" **before** anything
changes: the device stays `stopped`.

The only place the key leaves the keychain is QEMU's command line (`-device isa-applesmc,osk=...`), the only way
QEMU accepts it. Other users on the same computer can see a process's command line, as with any program that takes a
secret this way.

### 2. Download macOS from Apple (on your request)

Choose a version: 10.15 (Catalina), 11 (Big Sur), 12 (Monterey), 13 (Ventura), 14 (Sonoma), 15 (Sequoia) or 26
(Tahoe), the last release for Intel. The emulator asks Apple's recovery server (`osrecovery.apple.com`) for the
newest macOS that version's board can install, the same way a Mac's firmware does for Internet Recovery, and
downloads two files:

- `BaseSystem.chunklist`: the signed list of the hash of every 1 MiB chunk of the image. It is checked against
  **Apple's public key** (RSA-2048, SHA-256). A chunklist that is unsigned or whose signature fails is refused.
- `BaseSystem.dmg`: the recovery image (about 1 GB). Every chunk is checked against the chunklist; one bad chunk
  rejects the image and deletes it.

Progress is reported as `download` (bytes done and total) then `verify`, then `provision` while the image is
converted to qcow2. An interrupted download **resumes** where it stopped (a `.part` file and a `Range` request),
unless Apple published a new build in between, in which case it starts again. Everything goes to the cache
(`<data dir>/cache/recovery/<version>/`) and is reused by every device of that version.

Download ahead with `Emulator::download_recovery("15")`, or let creating a device do it.

### 3. Create the device

Creating a device (spec image `recovery`, version `26` by default) builds, in the device's folder:

| File | What |
| --- | --- |
| `disk.qcow2` | the system disk (blank, 80 GiB, sparse) |
| `efi-vars.qcow2` | the UEFI variables |
| `smbios.json` | the device's Mac identity ([below](#the-mac-identity)) |
| `opencore.qcow2` | the OpenCore disk |
| `installer.qcow2` | an overlay on the cached recovery image: the installer |
| `provision.qcow2` | the guest agent and the device's token ([below](#the-guest-agent)) |

The device is `stopped` and its **setup** is `required`.

### 4. First start: the installer

Starting a device whose setup is `required` boots OpenCore, which boots the recovery image; setup becomes
`in_progress`. **You** drive the installer on the device's screen (the window, or a VNC client on the endpoint the
running device reports):

1. In the installer's menu, open **Disk Utility**, choose the 80 GiB QEMU disk (show all devices), and **Erase** it as
   **APFS**, GUID Partition Map.
2. Close Disk Utility and choose **Reinstall macOS**. The installer downloads macOS inside the guest (this is the
   long part: tens of minutes with acceleration).
3. **Before the first restart**, open **Utilities > Terminal** and run the one command that installs the guest agent
   by itself ([below](#the-guest-agent)). Skipping it is fine; use the manual fallback later.
4. The machine restarts several times. OpenCore's picker (5 seconds) boots the installed system. Finish **Setup
   Assistant** and reach the desktop.

### 5. Setup is detected, and the baseline is taken

The emulator cannot see inside the guest, so it combines three signals (`core/src/macos/setup.rs`):

| Signal | Meaning |
| --- | --- |
| The system disk's allocated size reaches 8 GiB | the installer has copied macOS. A **hint only** (a half-finished install passes it too); the window can show install progress from it |
| **The guest agent answers** with the device's token | the installed system booted and was provisioned. Authoritative and automatic. Needs the guest bridge (MAC-E4); until then no probe is installed |
| You confirm (`Emulator::complete_setup`) | always available; for the manual path or when the agent is not reachable |

Setup is **finished** when the agent answers *and* the install hint holds, or when you confirm. Then the emulator:

1. shuts the device down (power button, then `quit`, then a kill);
2. takes the **`clean` snapshot** of the disk and UEFI variables. That snapshot is the setup baseline of
   `devicelab-emu/1`: `reset` returns to it;
3. deletes `installer.qcow2` and `provision.qcow2` (the token goes with the latter);
4. sets setup to `done`.

`reset` before setup is done gives a blank disk and the installer again, and setup goes back to `required`
(`in_progress` if the device keeps running).

**Automation goal, and what is left.** The goal is no person between "create" and a provisioned desktop. Done: the
download, the installer disk, OpenCore, the identity, the agent staging script and the detection above. Left: driving
the installer's screens (language, Disk Utility, the install target, Setup Assistant) and typing the staging command
through the VNC screen, a framebuffer check for Setup Assistant versus the desktop as a fourth signal, and the agent
probe over the guest bridge (MAC-E4). Until then the person drives the installer, which is what the protocol's
`interactive` image setup means.

## The Mac identity

Each device gets its own model, serial number, board serial (MLB), ROM and UUID, generated when the device is
created and kept in `smbios.json`. OpenCore writes them into the SMBIOS tables and NVRAM, and QEMU is given the same
values (`-smbios`).

- **Model**: `MacPro7,1` by default. `iMac20,1` and `MacBookPro16,1` also run macOS 26; `iMacPro1,1` is offered for
  macOS 14 and 15 only, and the emulator refuses it with macOS 26 (the guest checks its model). The chosen model is
  what goes into OpenCore's `PlatformInfo` and QEMU's `-smbios`, with the model's own board id. The 2019 Mac Pro is on Apple's macOS 26 list, is the Mac
  OpenCorePkg's own tooling treats as the "recent Mac" (so Apple's recovery server answers its board with macOS 26),
  and is a headless workstation with no battery or built-in display, which suits a VM.
- **Never real Apple serials.** Serials are random values in the public *format* (12 characters: plant, year letter,
  week letter, 3 of sequence, 4 of configuration; MLB: 17 characters), dated **before the model existed**, so no real
  unit can have one. They are not looked up anywhere and a random value could in principle equal a real one; they
  are not for signing in to anything.
- **ROM** is the device's network card address, as on real Macs.

## The guest agent

The agent (`agent/`) is installed in the guest so DeviceLab can drive it. The emulator cannot write to the guest's
disk, so it attaches a small **provisioning disk** (`DEVICELAB`, FAT32 as qcow2) holding the agent's `.pkg`, the
device's token (from the device record; never logged), and scripts:

- **Auto-install path.** In the installer's Terminal, before the first restart:
  `sh /Volumes/DEVICELAB/stage-for-first-boot.sh`. It copies the package, the token and a launch daemon onto the new
  system; at the first boot the daemon installs the package, puts the token at
  `/Library/Application Support/DeviceLab/guest-token` (root, mode 0600) and removes itself.
- **Manual fallback.** After macOS has started, double-click `install-agent.command` on the `DEVICELAB` volume, or run
  `sudo sh /Volumes/DEVICELAB/install-agent.sh`.

**How the agent reaches DeviceLab.** A macOS guest under QEMU has no vsock or virtio-serial driver, so the agent dials
out over the guest's normal network to `10.0.2.100:7070`. QEMU's user-mode network answers for that address
(`guestfwd`) and relays the connection to a loopback port the emulator serves. The address is on the provisioning disk
as `guest-dialout` (one line, `ADDRESS:PORT`); both scripts copy it next to `guest-token` in
`/Library/Application Support/DeviceLab/`. It is not a secret. Nothing is reachable from outside the computer: the
relay port is on 127.0.0.1.

The emulator takes the package from `MACOS_EMULATOR_AGENT_PKG`, else from `<data dir>/cache/agent/*.pkg`. Without
one the disk carries the token and scripts only, and says so in its `README.txt`. The agent's release package is
universal (`devicelab-guest-agent-<version>-macos-universal.pkg`, with a `.sha256` beside it), so the same file runs in
an x86_64 guest under QEMU. Put it in `<data dir>/cache/agent/` (or point `MACOS_EMULATOR_AGENT_PKG` at it); the
emulator copies it to the disk as `DeviceLabGuestAgent.pkg`. It does not download the agent yet (see "Not verified
here").

## Headless mode

`macos-emulator --headless` cannot ask for the OSK key (`devicelab-emu/1` has no field for it). It reads the key from
the environment variable `MACOS_EMULATOR_OSK` of its own process, keeps it in memory, and never logs or stores it.
`MACOS_EMULATOR_ASSETS_MANIFEST` (a JSON file shaped like `core/data/assets.json`), `MACOS_EMULATOR_RECOVERY_URL` and
`MACOS_EMULATOR_RECOVERY_KEY_N` (a hex RSA modulus that chunklists are checked against instead of Apple's) point the
downloads at a mirror or a test server; they are for tests and mirrors, and the pinned sha256 values still apply.

## The machine

| | |
| --- | --- |
| Boot | UEFI (OVMF) starts OpenCore (SATA port 0, read-only), which starts macOS (port 1). The installer is port 2 and the provisioning disk port 3, only until setup is done |
| Chipset, CPU | q35; `Haswell-noTSX,vendor=GenuineIntel`, **no `invtsc`** |
| Disk, NIC, input, display | AHCI; vmxnet3 on QEMU's user-mode network; USB keyboard and tablet; VGA |
| SMC | `isa-applesmc` with the OSK key |
| Drives | every writable drive is qcow2, so `savevm` works |

**Why no `invtsc`.** An invariant TSC makes QEMU refuse to snapshot or migrate the VM (`savevm` fails with "State
blocked by non-migratable CPU device (invtsc flag)"), and the emulator needs snapshots. macOS reads the TSC and bus
frequencies from OpenCore (`ProvideCurrentCpuInfo`), so it does not need to see `invtsc`. Only if real hardware shows
clock drift: add `invtsc`, `vmware-cpuid-freq` and a **measured** `tsc-frequency` together (an explicit
`tsc-frequency` keeps `savevm` working). Never `invtsc` alone.

**OpenCore.** The release (1.0.8) and the kexts (Lilu 1.7.2, RestrictEvents 1.1.6) are pinned by URL and SHA-256 in
`core/data/assets.json`, downloaded on first use into the cache, and never committed. The `config.plist` is the
release's own `Docs/Sample.plist` with the edits listed in `core/src/macos/opencore.rs`; the `real_assets` test
checks the result with the release's own `ocvalidate`. `MACOS_EMULATOR_OC_KEXTS=0` leaves the kexts out.

## Troubleshooting

| Symptom | Likely cause |
| --- | --- |
| "the OSK key has not been entered yet" | Enter it once (`set_osk`); it lives in the keychain |
| "QEMU 7.0.0 is too old on Windows" | Install QEMU 7.1 or newer from qemu.org |
| Stops right after the Apple logo (Linux) | `kvm.ignore_msrs` is off (see the table above) |
| "QEMU could not read the recovery image" | Your QEMU's DMG reader cannot open this image; convert it with `dmg2img` and give the device the result as a disk image |
| The download stops | Run it again; it resumes |
| "chunk N of the image does not match its signed hash" | A corrupt download; it was deleted. Run it again |
| `reset` goes back to the installer | Setup was not done yet, so there is no baseline |

## Not verified here

CI runs the logic against fake servers and a fake QEMU, and the OpenCore build against the real pinned release with
its own validator. Real macOS installs are **not** exercised in CI: no hosted runner has the OSK key, Apple's server
or the time. The roadmap's real-hardware checks (macOS 15 or 26 installed end to end on Linux; the same under WHPX on
Windows, recording the findings and the speed) are still to be done by a person on real hardware.
