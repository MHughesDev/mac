# DeviceLab macOS guest agent

`devicelab-guest-agent` runs **inside** a DeviceLab macOS VM (the `apple_vz` engine) and lets DeviceLab reach into the guest: today only a health check, later exec and files, apps, the accessibility tree, URLs, the clipboard and the display. It is the in-guest half of [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md): this repository owns only code that runs in the guest; everything on the host side (devices, lifecycle, the screen, admission, agent access, audit) is DeviceLab's.

Status: skeleton (plan item MAC-4). It serves `hello` and `health` and advertises one capability, `health`. It has not yet run inside a real macOS VM.

## Protocol

The agent speaks **`devicelab-guest/1`**, specified by DeviceLab in [`docs/api/guest-protocol.md`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/guest-protocol.md). That document is the contract: a change to the protocol is made there first, never here.

In short: JSON lines over a stream. A request is `{"id": int, "method": str, "params": {}}`; the answer is `{"id": int, "result": ...}` or `{"id": int, "error": {"code": str, "message": str}}`, with codes `unauthorized`, `unknown_method`, `bad_params`, `unsupported`, `failed`, `timeout`.

How this agent applies it:

- **Handshake.** The first request on a connection must be `hello` with `{"protocol": "devicelab-guest/1", "token": "..."}`. It returns `{"protocol", "guest": {"name", "version"}, "os": {"family": "macos", "version"}, "capabilities": [...]}`. Authentication is per connection.
- **Fail closed.** Until `hello` succeeds, every other request gets `unauthorized`. A `hello` refused as `unauthorized` (wrong token, or no token provisioned) is answered and then the connection is closed. A `hello` for another protocol version gets `unsupported` (naming the version the agent speaks) and the connection stays open.
- **Capabilities gate methods**, never the macOS version. Each capability name is a method name; `hello` lists the methods this agent serves. A method the protocol defines but this agent does not serve gets `unsupported`; a name the protocol does not define gets `unknown_method`.
- Requests are answered in order, one at a time per connection (the protocol allows that; MAC-5 may answer long `exec` calls out of order).
- A line that is not JSON, or has no integer `id`, gets `bad_params` with `"id": null`. Lines longer than 4 MiB get `bad_params` and the connection is closed.
- A second `hello` on an authenticated connection gets `bad_params`.

| Method | Capability | Result |
|---|---|---|
| `hello` | (always served) | the handshake above |
| `health` | `health` | `{"ok": true, "uptime_s": int}` (`uptime_s` is an extra field hosts may ignore) |

## Transport

Inside the VM the agent listens on **vsock port 7070** (`AF_VSOCK`, any CID). DeviceLab's VM configuration has a `VZVirtioSocketDevice`, and its host-side client connects to that port (plan item DL-8).

The transport is abstracted (`Listener` / `Connection` in `Sources/DeviceLabGuestAgent/Transport.swift`), so tests and Linux builds use a Unix socket or loopback TCP instead: `--listen unix:/tmp/agent.sock` or `--listen tcp:7070` (127.0.0.1 only). vsock is compiled only on macOS.

## Token

DeviceLab provisions a per-device token into the guest at

```
/Library/Application Support/DeviceLab/guest-token
```

owned by root, mode `0600` (the directory is `0700`, created by the installer). The agent reads it on every `hello`, so DeviceLab can write or rotate it without restarting the agent. Surrounding whitespace is ignored. If the file is missing, empty, or readable or writable by group or others, every `hello` is refused. The agent never logs or echoes a token, presented or expected.

## Install layout

The `.pkg` installs:

| Path | What |
|---|---|
| `/usr/local/libexec/devicelab/devicelab-guest-agent` | the daemon |
| `/Library/LaunchDaemons/dev.devicelab.guest-agent.plist` | launchd job `dev.devicelab.guest-agent` (runs as root, `RunAtLoad`, `KeepAlive`) |
| `/Library/Logs/DeviceLab/guest-agent.log` | stdout and stderr |

`preinstall` boots out a running agent; `postinstall` creates the token and log directories and bootstraps the daemon. To remove it by hand:

```sh
sudo launchctl bootout system/dev.devicelab.guest-agent
sudo rm /Library/LaunchDaemons/dev.devicelab.guest-agent.plist /usr/local/libexec/devicelab/devicelab-guest-agent
sudo pkgutil --forget dev.devicelab.guest-agent
```

## Releases

On a Mac with Xcode or a Swift toolchain:

```sh
VERSION=0.1.0 agent/packaging/build-pkg.sh
```

It builds a release arm64 binary (DeviceLab macOS VMs run on Apple silicon only) and writes to `agent/out/`:

- `devicelab-guest-agent-<version>-macos-arm64.pkg`
- `devicelab-guest-agent-<version>-macos-arm64.pkg.sha256`

`VERSION` must match `AgentInfo.version` in `Sources/DeviceLabGuestAgent/Health.swift`. Signing is optional and comes from the build machine's keychain, never from this repository: `CODESIGN_IDENTITY` (Developer ID Application, signs the binary with the hardened runtime), `INSTALLER_IDENTITY` (Developer ID Installer, signs the package) and `NOTARY_PROFILE` (a `notarytool` keychain profile; notarizes and staples). Unset, the package is unsigned, which is fine for testing in a VM.

A release is a GitHub release tagged `agent-v<version>` with both files attached. DeviceLab pins the `.pkg` by URL and **sha256** in `apps/api/app/engines/apple_vz/components.json` (ADR-0029 decision 5); a new agent version reaches users only when DeviceLab bumps that pin.

## Build and test

```sh
cd agent
swift build
swift test
```

The tests drive the real session and socket transport with a fake host over a Unix socket and loopback TCP: framing, `hello` and authentication failures, per-connection auth, unknown methods, unadvertised capabilities and `health`. They need no Mac: the library builds on Linux with a Swift 5.9+ toolchain (the CI job `agent` runs them in the `swift:6.0` container). Only the vsock listener is macOS-only and is not exercised by tests; checking it needs a DeviceLab macOS VM.

Run locally against a token file:

```sh
printf 'dev-token' > /tmp/guest-token && chmod 600 /tmp/guest-token
swift run devicelab-guest-agent --listen tcp:7070 --token-file /tmp/guest-token
printf '%s\n' '{"id":1,"method":"hello","params":{"protocol":"devicelab-guest/1","token":"dev-token"}}' '{"id":2,"method":"health"}' | nc 127.0.0.1 7070
```

## Adding a capability

Later plan items each add one capability: MAC-5 (exec and files), MAC-6 (apps), MAC-7 (the accessibility tree), MAC-8 (URL, clipboard, display). Implement `Capability` (a name plus its methods) and register it in `AgentServer.defaultRegistry()`. Advertise it only when the agent can really serve it (for example, `ui_tree` only with the Accessibility permission granted), and take the method names from the protocol document. `ProtocolMethods.all` in `Capabilities.swift` lists every method the protocol defines; extend it when DeviceLab adds one.

Methods such as `ui_tree`, `open_url` and the clipboard need the logged-in user's GUI session, which a root launchd daemon does not have. How the agent reaches it (a per-user LaunchAgent helper, for instance) is a decision for MAC-7 and MAC-8; `exec` runs commands as the macOS user the agent was installed for (MAC-5).
