# DeviceLab macOS guest agent

`devicelab-guest-agent` runs **inside** a macOS VM of the macOS Emulator (on QEMU or the Virtualization framework) and lets DeviceLab reach into the guest: a health check, copying files in and out, running commands as the logged-in user, installing, listing, launching and quitting apps, opening URLs, the clipboard, the display's resolution and the accessibility tree. It is the in-guest half of [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md): this repository owns only code that runs in the guest; everything on the host side (devices, lifecycle, the screen, admission, agent access, audit) is DeviceLab's.

Status: plan items MAC-4 (skeleton), MAC-5 (exec and files), MAC-6 (apps), MAC-7 (the accessibility tree) and MAC-8 (URL, clipboard, display). It serves `hello`, `health`, `exec`, `push_file`, `pull_file`, `install_app`, `list_apps`, `launch_app`, `terminate_app`, `open_url`, `clipboard_get`, `clipboard_set`, `set_display_size` and `ui_tree`. It has not yet run inside a real macOS VM.

## Protocol

The agent speaks **`devicelab-guest/1`**, specified by DeviceLab in [`docs/api/guest-protocol.md`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/guest-protocol.md). That document is the contract: a change to the protocol is made there first, never here.

In short: JSON lines over a stream. A request is `{"id": int, "method": str, "params": {}}`; the answer is `{"id": int, "result": ...}` or `{"id": int, "error": {"code": str, "message": str}}`, with codes `unauthorized`, `unknown_method`, `bad_params`, `unsupported`, `failed`, `timeout`.

How this agent applies it:

- **Handshake.** The first request on a connection must be `hello` with `{"protocol": "devicelab-guest/1", "token": "..."}`. It returns `{"protocol", "guest": {"name", "version"}, "os": {"family": "macos", "version"}, "capabilities": [...]}`. Authentication is per connection.
- **Fail closed.** Until `hello` succeeds, every other request gets `unauthorized`. A `hello` refused as `unauthorized` (missing or wrong token, or no token provisioned) is answered and then the connection is closed. The token is checked before `protocol`, so a wrong token with another protocol version is still `unauthorized`; with the right token, a `hello` for another protocol version gets `unsupported` (naming the version the agent speaks) and the connection stays open.
- **Capabilities gate methods**, never the macOS version. Each capability name is a method name; `hello` lists the methods this agent serves. A method the protocol defines but this agent does not serve gets `unsupported`; a name the protocol does not define gets `unknown_method`.
- Requests are answered in order, except `exec`, `install_app`, `launch_app`, `terminate_app` and `ui_tree`: each runs on its own thread and is answered when it finishes, so a long command, an install or a slow app holds up nothing (the protocol lets the guest answer out of order; the host matches by `id`). Everything else stays in order, which keeps pipelined `push_file` chunks in sequence.
- A line that is not JSON, or has no integer `id`, gets `bad_params` with `"id": null`. With an integer `id`, a missing or non-string `method` gets `unknown_method`, and `params` that is present but not an object (`null` included) gets `bad_params`. A line longer than 4 MiB is not answered: the connection is closed.
- A second `hello` on an authenticated connection gets `bad_params`.

| Method | Capability | Result |
|---|---|---|
| `hello` | (always served) | the handshake above |
| `health` | `health` | `{"ok": bool, "uptime_s": int, "session_helper": bool, "message"?: str, "unavailable"?: {method: reason}}` (`uptime_s`, `session_helper` and `unavailable` are extra fields hosts may ignore; `message` says which methods wait for the helper when it is not connected, or why a connected helper cannot serve one, such as `ui_tree` without the Accessibility permission. `ok` is false only in that last case; with no helper connected it stays true) |
| `push_file`, `pull_file` | `push_file`, `pull_file` (always) | see [Files](#files) |
| `exec` | `exec`, while the session helper is connected | see [exec](#exec) |
| `install_app`, `list_apps` | `install_app`, `list_apps` (always) | see [Apps](#apps) |
| `launch_app`, `terminate_app` | `launch_app`, `terminate_app`, while the session helper is connected (macOS only) | see [Apps](#apps) |
| `open_url` | `open_url`, while the session helper is connected | `{}`; see [open_url](#open_url) |
| `clipboard_get`, `clipboard_set` | the same names, while the session helper is connected | `{"text": "…"}` or `{"text": null}`; `{}`; see [Clipboard](#clipboard) |
| `set_display_size` | `set_display_size`, while the session helper is connected | `{"width", "height"}`, the mode set; see [set_display_size](#set_display_size) |
| `ui_tree` | `ui_tree`, while the session helper is connected **and** has the Accessibility permission | see [ui_tree](#ui_tree) |

## Two processes: the daemon and the session helper

A root LaunchDaemon has no GUI session, and commands should run as the person using the Mac, not as root. So the agent is two processes:

| Process | Runs as | launchd job | Talks to |
|---|---|---|---|
| `devicelab-guest-agent` (the **daemon**) | root, from boot | LaunchDaemon `dev.devicelab.guest-agent` | the host over vsock port 7070 (VZ) or an outbound connection the agent opens (QEMU, see Transport); the helper over a Unix socket. Serves `hello`, `health`, `push_file`, `pull_file`, `install_app`, `list_apps` itself |
| `devicelab-guest-session` (the **session helper**) | the logged-in user, in their Aqua session | LaunchAgent `dev.devicelab.guest-session` (`LimitLoadToSessionType` Aqua) | the daemon only. Serves `exec`, `launch_app`, `terminate_app`, `open_url`, `clipboard_get`, `clipboard_set`, `set_display_size` and, with the Accessibility permission, `ui_tree` |

This is the split the protocol's "macOS guest internals" section records: the daemon serves what needs no user session (`health`, `push_file`, `pull_file`, `install_app`, `list_apps`), and the helper what needs the user's GUI session (`exec`, `launch_app`, `terminate_app`, `open_url`, the clipboard, `ui_tree`). One difference: that section puts `set_display_size` in the daemon, but this agent serves it from the helper, because changing the display mode goes through the WindowServer, which Apple does not support from a LaunchDaemon. So it is advertised only while a user is logged in. The section is non-normative (the host only reads `hello`'s capabilities), so the contract is unchanged.

- **The daemon is the only endpoint the host sees** and owns authentication: the token, `hello` and capabilities. The helper never listens on a port, never talks to the host and never sees the token.
- **The relay.** The daemon listens on `/var/run/devicelab/session.sock`. The helper connects to it (and reconnects every 2 s when the daemon is not there), sends `register` with the methods it serves (and, under `unavailable`, the ones it could serve but cannot now, with the reason), and then answers the calls the daemon forwards. The daemon relays `exec`, `launch_app`, `terminate_app`, `open_url`, `clipboard_get`, `clipboard_set`, `set_display_size` and `ui_tree`. When what the helper can serve changes (it checks every 2 s; today only the Accessibility permission can change it), it disconnects and registers again, so the daemon re-reads its set. The daemon also asks the helper one question of its own, `running_apps` (which apps run in the user session, for `list_apps`); it is internal to the relay, never advertised, and a host that calls it gets `unknown_method`. The internal framing reuses the protocol's JSON-lines codec, with the relay's own request ids and the host connection's id (`session`).
- **Only the console user.** The socket's directory is created by the daemon, owned by root, mode `0755`; the socket is `0666`, and access control is the peer's uid, read from the kernel (`getpeereid`, `SO_PEERCRED` on Linux): the daemon accepts a helper only if its uid owns `/dev/console` (the user logged in at the screen) and is not root, and drops a connected helper on the next call once its user is no longer at the console (fast user switching). Other users' helpers are refused and retry every 10 s. If two helpers of the console user connect, the newer one replaces the older.
- **Capabilities follow the helper.** The set belongs to the connection: `hello` lists the relayed methods only while a helper that serves them is connected. At the login window, or before the helper starts, they are left out, and calling one gets `unsupported` with a message saying the user session's helper is not connected. A helper that dies mid-call fails that call with `failed`.
- **Stale connections are closed.** When the helper connects or disconnects (or is dropped at a user switch), the daemon closes every host connection whose `hello` advertised a different set, so the host reconnects and reads the new one (the protocol allows this). A connection with a call running or a `push_file` half done is closed right after it becomes idle (after the answer that finishes the call or the upload), so no work is cut off. `health`'s extra `session_helper` field shows the helper's state too.

## exec

`exec` follows the protocol: `argv` (no shell; `argv[0]` looked up on the helper's `PATH`), `cwd` (default: the user's home), `env` (merged over the helper's environment), `stdin_b64` (written, then stdin is closed; empty by default), `timeout_s` (default 60) and `max_output` (default 1 MiB, per stream). The result has `exit_code` (128 + n after signal n), `stdout` / `stderr` as text when they are valid UTF-8, else `stdout_b64` / `stderr_b64`, and `truncated` when output was cut.

- Commands run **as the console user** (the helper's user), in that user's GUI session, never as root. Something that needs root has to ask for it the way that user would (for example `sudo -n` with a sudoers rule set up in the image).
- The helper's `PATH` comes from its LaunchAgent: `/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin`.
- Each program gets its own process group. On a timeout the whole group gets `SIGKILL` and the answer is `timeout` (the partial output is dropped, as the protocol says). A program that exits while a child it left running still holds stdout open is answered 1 s after it exits, with the output so far.
- A program that cannot start (not found, not executable, `cwd` missing) is `failed`.
- The whole answer must fit in one 4 MiB message. If a large `max_output` (or output that JSON escapes heavily) would not fit, both streams are cut further and `truncated` is set. When a cut splits a UTF-8 character, the partial character is dropped so text stays text.

## Apps

`install_app` and `list_apps` are served by the **root daemon**, with or without a logged-in user; `launch_app` and `terminate_app` need the user's GUI session and go through the **session helper**, like `exec`.

**`install_app`** `{"path"}` installs from a file already in the guest (sent with `push_file` first). `path` must be absolute; its extension picks the installer, and any other is `bad_params`. A path that does not exist is `failed`. Installs run one at a time. The result is `{"bundle_ids": [...]}`.

- **`.app`**: copied to `/Applications/<name>.app` (the only place the protocol names). The copy is made next to the target (`.<name>.devicelab-install-<random>`) and renamed into place; an app already there under that name is moved aside first and deleted after, and put back if the rename fails. The source is left where it was. A `.app` without `Contents/Info.plist` and a `CFBundleIdentifier` is `failed`. The copy is made by the root daemon and its ownership is not adjusted; the user can run the app, and may need an admin password to delete it.
- **`.pkg`** (also `.mpkg`): `installer -pkg <path> -target /`, as root, for up to 9 minutes (the host waits 10). A non-zero exit is `failed` with the last lines of `installer`'s output. A package does not say which apps it holds without unpacking it, so `bundle_ids` lists the apps in `/Applications` (two folders deep) that are new or changed afterwards; it is empty for a package that installs no app.
- **`.dmg`**: `hdiutil attach -nobrowse -readonly -noautoopen -noverify -mountpoint /private/var/tmp/devicelab-dmg-<random>` (answering `Y` to a license agreement), then every `.app` at the image's top level is copied as above; with none, its first `.pkg` goes through `installer`; with neither, `failed`. The image is always detached afterwards (`hdiutil detach`, then `-force`) and the empty mount point removed.

**`list_apps`** returns `{"apps": [{"bundle_id", "name", "version"?, "path", "running"}]}`: every app bundle in `/Applications`, `/System/Applications` and the console user's `~/Applications` (and their subfolders two levels down, such as `Utilities`, never inside a bundle), read from each `Info.plist` (`name` is `CFBundleDisplayName`, else `CFBundleName`, else the folder name; `version` is `CFBundleShortVersionString`, else `CFBundleVersion`). `running` comes from the helper (`running_apps`, the user-visible apps NSWorkspace reports, matched by path); apps that run from anywhere else are added with `running: true`. With no helper connected (nobody logged in), every app is `running: false`.

**`launch_app`** `{"bundle_id", "args"?}` opens the app with NSWorkspace (`openApplication`, which activates it), as the console user, and returns `{"pid"}`. An app that is already running is brought to the front and keeps its process (LaunchServices ignores `args` then). No app with that bundle id is `failed`; one that does not finish launching within 60 s, or that LaunchServices cannot open, is `failed` with its reason.

**`terminate_app`** `{"bundle_id"}` quits every running instance: first `NSRunningApplication.terminate()` (the Quit Apple event, as from the app's menu, so the app may save), then after 7 s `forceTerminate()`, waiting up to 3 s more (the whole call fits the host's default 15 s timeout). It returns `{"terminated": true}`, or `false` when the app was not running (an unknown bundle id is simply not running). An app that is still there after the forced quit is `failed`. An app that asks to save changes before quitting is force-quit after the 7 s, so unsaved changes are lost.

The NSWorkspace code is compiled on macOS only (`WorkspaceAppController`, `Sources/DeviceLabGuestAgent/AppControl.swift`); the helper's `main` keeps the main run loop running, since NSWorkspace updates its list of running apps only on it. The desktop methods are sent to the main queue, which that loop serves. On Linux the helper has no app controller (nor desktop) and offers only `exec`, so the tests give it stand-ins.

## open_url

`open_url` opens `url` with its default handler (`NSWorkspace.open`), as the console user, in their session. Result `{}`.

- `url` must be an absolute URL with a scheme (RFC 3986: a letter, then letters, digits, `+`, `-` or `.`, then `:`), without spaces or control characters; otherwise `bad_params`. The protocol names no allowed schemes ("the default handler"), so any well-formed scheme is accepted: `https:`, `http:`, `mailto:`, `file:`, an app's own scheme.
- A URL no app opens (no handler for its scheme), or one macOS refuses, is `failed`.

## Clipboard

`clipboard_get` and `clipboard_set` use the general pasteboard (`NSPasteboard.general`) of the console user's session, text only (`public.utf8-plain-text`).

- `clipboard_get` returns `{"text": "…"}`, or `{"text": null}` when the clipboard holds no text (empty, or only an image or files). Text whose answer would not fit in one 4 MiB message is `failed`.
- `clipboard_set` takes `{"text": "…"}` (required, a string; `""` is allowed), clears the clipboard and puts the text on it. Result `{}`. A missing or non-string `text` is `bad_params`.

## set_display_size

`set_display_size` sets the main display's mode (CoreGraphics `CGConfigureDisplayWithDisplayMode`) to the one nearest `width` x `height` pixels, and returns the mode actually set, in pixels: `{"width", "height"}`. It changes the resolution **inside** the guest, among the modes the VM's virtual display offers; resizing the virtual display itself is a host-side change (DeviceLab's VZ helper), not this method.

- `width` and `height` are integers from 1 to 16384; otherwise `bad_params`.
- Nearest means: least pixel distance from the asked size, then the asked scale, then the current refresh rate. The optional `dpi` picks the scale: 144 or more asks for a HiDPI (Retina, 2x) mode, less for a 1x mode; without it the current scale is kept. Only modes usable for the desktop count.
- The mode is set permanently (it stays for that user after logout and reboot). A display with no settable mode, or a configuration CoreGraphics refuses, is `failed`.
- Served by the helper, so only while a user is logged in (see [the two processes](#two-processes-the-daemon-and-the-session-helper)).

## ui_tree

`ui_tree` returns DeviceLab's unified UI tree, exactly the shape the protocol's [`ui_tree`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/guest-protocol.md) section gives: `root`, `screen` (`w`, `h` in pixels), `nodes`, and when known `app` (the bundle id) and `title` (the focused window's title). The helper reads it with AXUIElement, as the logged-in user.

- **What is read.** The frontmost app (the AX API's `AXFocusedApplication`, falling back to `NSWorkspace`), or, with the optional `bundle_id` parameter, the running app with that bundle id (`failed` when none runs). The root is a `desktop` node the size of the screen; its children are the app's windows (`AXWindows`), then its menu bar. Below them, children are read breadth first.
- **Parameters.** `max_nodes` (default 2500, at most 20000; anything above is lowered, a non-positive or non-integer value is `bad_params`) counts every node, the root included. `bundle_id` (a non-empty string) is an additive, optional parameter; hosts that do not send it get the frontmost app.
- **Caps.** At most `max_nodes` nodes, 40 levels below a window, 500 children per element, 8 s of reading and 1 s per AX call (an app that does not answer costs seconds, not the host's whole 15 s), names and values cut to 4096 characters, and the whole result kept 64 KiB under the protocol's 4 MiB message limit. Nodes are taken breadth first, so a cut tree still shows the windows and their upper levels, and a cut tree is still valid (every child id names a node). When anything was cut the result carries the extra field `truncated: true` (the protocol lets results carry fields it does not list; hosts may ignore it).
- **Roles.** `AXButton` → `button`, `AXStaticText` → `statictext`, `AXTextField` / `AXTextArea` → `textbox`, `AXCheckBox` → `checkbox` (subrole `AXSwitch` → `switch`, `AXToggle` → `togglebutton`), `AXRadioButton` → `radiobutton` (subrole `AXTabButton` → `tab`), `AXLink` → `link`, `AXMenuItem` / `AXMenuBarItem` → `menuitem`, `AXMenuBar` → `menubar`, `AXWindow` → `window`, `AXComboBox` → `combobox`, `AXSlider` → `slider`, `AXImage` → `image`, `AXHeading` → `heading`, `AXToolbar` → `toolbar`, `AXTabGroup` → `tablist`, `AXCell` → `cell`, `AXWebArea` → `document`. Any other role keeps its AX name, lower case, without the `AX` prefix (`AXSplitGroup` → `splitgroup`, `AXPopUpButton` → `popupbutton`), as the protocol says.
- **Fields.** `name` is `AXTitle`, else `AXDescription` (for `statictext`, its text). `value` is `AXValue` when it is text or a number; checkboxes, radio buttons and switches report their state as `checked` (`true`, `false` or `"mixed"`) instead. `focused` (the app's focused element; for windows, its focused window), `enabled` (`AXEnabled`, default true), and `selected` / `expanded` when the element has `AXSelected` / `AXExpanded`.
- **Bounds** are `[x, y, w, h]` in pixels of the screen, origin top left: `AXPosition` and `AXSize` (points, from the top left of the main display) times the main display's backing scale factor, read from its current display mode (pixel width over point width). Edges are rounded, so adjacent elements stay adjacent; an element without a position or size has `bounds: null`. Only the main display is read (a DeviceLab VM has one).
- **Secure fields.** A password field (`AXSecureTextField`, which AppKit reports as the subrole of an `AXTextField`) is a `textbox` with `secure: true`, `value: null`, no children and `filled` (from `AXNumberOfCharacters`). The reader never asks for its value, and the mapping drops one regardless.
- **Without the permission** `ui_tree` is not in `hello`'s capabilities, a call gets `unsupported` with a message naming the missing Accessibility permission, and `health` returns `ok: false` with the reason in `message` (and the extra `unavailable` map), as the protocol's `health` describes: a missing permission is a configuration problem someone can fix. The other methods keep working. (A missing helper, with nobody logged in, is normal at the login window and keeps `ok: true`.)

The reader (`AXReader.swift`) is compiled only on macOS and only copies AX attributes into a plain snapshot; mapping that snapshot to the unified tree (`UITree.swift`: roles, pixels, secure fields, caps) is platform-independent and tested on Linux with golden files.

### The Accessibility permission

macOS keeps the Accessibility permission in TCC (System Settings > Privacy & Security > Accessibility), per binary. It belongs to the session helper, `/usr/local/libexec/devicelab/devicelab-guest-session`, since that is the process that reads the tree.

What DeviceLab's install does today, honestly: **it cannot grant it by itself.** TCC does not let an installer, a root daemon or a script switch on Accessibility for a binary. When the helper starts without the permission it asks macOS once (`AXIsProcessTrustedWithOptions` with the prompt option; `--no-accessibility-prompt` turns that off), which shows the system prompt and adds the helper, switched off, to the Accessibility list. Then either:

- **a person clicks**: in the VM, open System Settings > Privacy & Security > Accessibility and switch on `devicelab-guest-session` (an administrator's password is asked). The helper notices within 2 s, registers again, and `ui_tree` appears in the next `hello` (the daemon closes host connections that advertised the old set, so the host reconnects); or
- **an MDM profile** grants it: a Privacy Preferences Policy Control payload (`com.apple.TCC.configuration-profile-policy`, service `Accessibility`, `Allowed` true, identifier the helper's path or signing identifier and its code requirement). macOS honours it only when it comes from an MDM server the Mac is enrolled in (user-approved or automated enrollment); a profile installed by hand does not grant Accessibility.

Writing TCC's database directly needs System Integrity Protection off and is not supported; this agent does not do it.

The grant is tied to the binary's code identity. An unsigned or ad-hoc-signed helper is identified by its hash, so every new release needs the permission granted again; a helper signed with a Developer ID (`CODESIGN_IDENTITY` in `build-pkg.sh`) keeps it across upgrades signed by the same team. A golden VM image with the permission already granted carries it to every clone, as long as the helper binary stays the same.

## Files

`push_file` and `pull_file` are served by the **root daemon**, with or without a logged-in user.

- `path` must be absolute (otherwise `bad_params`). The protocol does not confine paths to a directory, and the daemon is root, so any path can be read or written; the host holding the device token is trusted with the guest. Parent directories must exist.
- `push_file` writes each upload to a hidden temporary file next to `path` (`.<name>.devicelab-upload-<random>`, created exclusively, mode `0600`) and on the final chunk sets `mode` (default `0644`), syncs it and renames it over `path`. A failed or abandoned upload never leaves anything at `path`. `offset` `0` starts the file and discards an unfinished upload to the same path; any other `offset` must be where the previous chunk of that upload ended, on the same host connection, or it is `bad_params`. A chunk over 1 MiB is `bad_params`.
- **Ownership:** when the target's directory belongs to a user other than root (a home folder, `~/Downloads`), the finished file is given to that directory's owner and group, so the user can use and change it. Elsewhere it stays root's.
- An unfinished upload is deleted when its host connection ends (nothing carries over between connections but a finished `push_file`).
- `pull_file` reads regular files only and sends at most 1 MiB per call (fewer when `length` is smaller or the file ends), with the file's `size` and `eof`.

## Transport

The agent speaks `devicelab-guest/1` (JSON lines, the `hello` with the token, the same methods) over either of two transports. Both can run at once, each is configured on its own, and the session, framing and auth never know which one carries them.

| Transport | Who opens the TCP/stream connection | For |
|---|---|---|
| **vsock listener** | the host: it connects to **vsock port 7070** (`AF_VSOCK`, any CID) through the VM's `VZVirtioSocketDevice` | the Virtualization framework backend (VZ) |
| **dial-out** | the agent: it connects **out** over the guest's normal network to an address QEMU forwards to the emulator | the QEMU backend, whose macOS guest has no vsock or virtio-serial driver |

The abstraction is `Listener` / `Connection` (`Sources/DeviceLabGuestAgent/Transport.swift`), so tests and Linux builds use a Unix socket or loopback TCP: `--listen unix:/tmp/agent.sock` or `--listen tcp:7070` (127.0.0.1 only). vsock is compiled only on macOS.

### vsock listener (VZ)

On by default: `--listen vsock:7070`. Nothing to configure. `--listen none` turns it off (a dial-out-only agent). If it cannot start (no vsock in the guest) and dial-out is enabled, the agent logs that and serves over dial-out alone; with dial-out off that is still a startup failure. Any number of host connections may be open at once, each with its own authentication.

### Dial-out (QEMU)

Under QEMU the host reaches the guest the other way round. QEMU's user-mode network has a `guestfwd` rule, e.g. `guestfwd=tcp:10.0.2.100:7070-tcp:127.0.0.1:<port>`, that forwards a connection the guest opens to `10.0.2.100:7070` to the emulator listening on the host's loopback. The emulator accepts it and bridges it to DeviceLab. The agent:

1. reads the dial-out file (below), and connects to the `ADDRESS:PORT` in it (5 s connect timeout, TCP keepalive on);
2. **says nothing**, and waits for the host's `hello`. It never sends its token and never speaks first. Authentication is exactly as over vsock: until a valid `hello` (right protocol, token equal to the one in `guest-token`), every call is `unauthorized`, and a bad token is refused and the connection closed. Dialling out changes who opens the connection, not who must authenticate: whatever answers at that address is a stranger until it presents the token;
3. serves the protocol on that connection until it ends: the host hangs up, the network drops, a `hello` is refused, or the 4 MiB line limit is hit;
4. then dials again, after a delay (below).

**One dial-out connection at a time.** While one is up the agent does not dial another. The host cannot "connect a second time": it replaces the connection by closing the old one and accepting the agent's next. (The vsock listener, if also on, is independent: its connections and the dial-out connection serve side by side, each with its own `hello`.) Nothing carries over between connections (an unfinished `push_file` is dropped), so the new connection starts unauthenticated.

**Reconnect and backoff.** A failed attempt (the host or the guest network is not there yet, `guestfwd` accepts and then drops because the emulator is not listening) or a dropped connection waits **1 s, 2 s, 4 s, 8 s, then 15 s** between attempts, plus or minus 20% jitter, so the agent never spins and costs at most a connect every 15 s while the host is away. A connection that lasted 30 s or more starts the schedule over at 1 s. A missing or invalid dial-out file is not an error: the agent looks again every 15 s, so DeviceLab may write it after the agent starts. The delays are in `DialBackoff`; the tests drive the loop with a manual clock rather than sleeping.

**What the agent logs** (`/Library/Logs/DeviceLab/guest-agent.log`), to tell the usual situations apart:

| Log line | Meaning |
|---|---|
| `dial-out is not configured` | no `guest-dialout` file (normal on a VZ guest); looked at again every 15 s |
| `dial-out configuration is invalid: ...` | the file is not exactly one `IPv4:PORT` line |
| `dial-out: cannot connect to ...: connect: Connection refused` or `timed out` | the guest network or the emulator's forward is not up yet; retried per the backoff |
| `dial-out: connected to ...` then `connection ... ended` at once | `guestfwd` is up but the emulator is not accepting yet, or it refused the `hello`; retried per the backoff |

**The dial-out file**, `/Library/Application Support/DeviceLab/guest-dialout`, next to `guest-token`, which the emulator writes onto the first-boot config drive and the installer or first-boot script copies into place:

```
# written by DeviceLab
10.0.2.100:7070
```

Exactly one `ADDRESS:PORT` line; `ADDRESS` is a dotted-quad IPv4 address (never a name, so DNS can't redirect the agent), `PORT` 1 to 65535; blank lines and `#` comments are ignored. It is read before every attempt, so changing or removing it needs no restart. The token is the same `guest-token` file as ever.

| Flag | Meaning |
|---|---|
| `--dial-file PATH` | read `ADDRESS:PORT` from PATH (default `/Library/Application Support/DeviceLab/guest-dialout`); `none` disables dial-out |
| `--dial ADDRESS:PORT` | dial this address, ignoring the file (manual runs and tests) |

**Manual fallback.** If the file was not provisioned (no config drive, or the first-boot script did not run), write it by hand in the guest and the running agent picks it up within 15 s:

```sh
sudo sh -c 'echo 10.0.2.100:7070 > "/Library/Application Support/DeviceLab/guest-dialout"'
```

(the address and port are those of the emulator's `guestfwd` rule; the default is `10.0.2.100:7070`), or run the agent once by hand: `sudo /usr/local/libexec/devicelab/devicelab-guest-agent --dial 10.0.2.100:7070`. The token still has to be in `guest-token` (see below). To check from the host that the guest reaches it, run `nc 10.0.2.100 7070` in the guest: a connection that opens and then waits is the forward working; one closed at once means the emulator is not listening yet.

## Token

DeviceLab provisions a per-device token into the guest at

```
/Library/Application Support/DeviceLab/guest-token
```

owned by root, mode `0600` (the directory is `0700`; the installer creates it if it is missing, but never the token: see [The token is DeviceLab's](#the-token-is-devicelabs)). The agent reads it on every `hello`, so DeviceLab can write or rotate it without restarting the agent. Surrounding whitespace is ignored. If the file is missing, empty, or readable or writable by group or others, every `hello` is refused. The agent never logs or echoes a token, presented or expected.

## Install layout

The `.pkg` installs:

| Path | What |
|---|---|
| `/usr/local/libexec/devicelab/devicelab-guest-agent` | the daemon |
| `/usr/local/libexec/devicelab/devicelab-guest-session` | the session helper |
| `/Library/LaunchDaemons/dev.devicelab.guest-agent.plist` | launchd job `dev.devicelab.guest-agent` (runs as root, `RunAtLoad`, `KeepAlive`) |
| `/Library/LaunchAgents/dev.devicelab.guest-session.plist` | launchd job `dev.devicelab.guest-session` in each user's Aqua session (`RunAtLoad`, `KeepAlive`) |
| `/var/run/devicelab/session.sock` | the relay socket (created by the daemon at start; `/var/run` is cleared at boot) |
| `/Library/Application Support/DeviceLab/guest-dialout` | (not installed by the package) the dial-out address, written by DeviceLab on a QEMU guest |
| `/Library/Logs/DeviceLab/guest-agent.log` | the daemon's stdout and stderr |
| `~/Library/Logs/DeviceLab/guest-session.log` | the helper's log, per user |

`preinstall` boots out a running daemon and the console user's helper; `postinstall` creates the token directory (never the token) and the log directory, bootstraps the daemon and, when a user is logged in at the console, bootstraps the helper in their GUI session (`launchctl bootstrap gui/<uid>`). Otherwise the helper starts at the next login. To remove it by hand:

```sh
launchctl bootout gui/$(id -u)/dev.devicelab.guest-session
sudo launchctl bootout system/dev.devicelab.guest-agent
sudo rm /Library/LaunchAgents/dev.devicelab.guest-session.plist /Library/LaunchDaemons/dev.devicelab.guest-agent.plist \
  /usr/local/libexec/devicelab/devicelab-guest-agent /usr/local/libexec/devicelab/devicelab-guest-session
sudo pkgutil --forget dev.devicelab.guest-agent
```

## Releases

The version is `agent/VERSION` (MAJOR.MINOR.PATCH). The agent reports the same number in `hello` (`guest.version`) from `AgentInfo.version` in `Sources/DeviceLabGuestAgent/Health.swift`; `VersionTests` (Swift) and `packaging/tests` (Python) fail when the two differ, so bump both together.

The package is built, checked and published in the macOS Emulator's release (the root `README.md`, "Releases"; `.github/workflows/release.yml`), as a file of the GitHub release `v<app version>`:

- `devicelab-guest-agent-<agent version>-macos-universal.pkg`

Its checksum is its line in the release's `SHA256SUMS` (`<sha256>  <file name>`). The agent has its own version (`agent/VERSION`), so the package name changes only when the agent does; the URL is `https://github.com/MHughesDev/mac/releases/download/v<app version>/devicelab-guest-agent-<agent version>-macos-universal.pkg`. DeviceLab does not pin or install the package: the emulator's installers carry it (in an `agent` folder beside `qemu`: next to the program on Windows, `/usr/lib/macOS Emulator/agent/` on Linux, `Contents/Resources/agent/` in the macOS app), and the emulator installs it into the guest it creates. It looks for it in this order: `MACOS_EMULATOR_AGENT_PKG`, the copy its installation carries (the app points the variable there at startup), then `<data dir>/cache/agent/*.pkg`. A new agent version reaches users with the next emulator release. Assets are never replaced once published: a fix is a new version.

### Cutting a release

1. Bump `agent/VERSION` and `AgentInfo.version` in a PR when the agent changed, and merge it.
2. Release the app (root `README.md`, "Cutting a release"). The workflow's `agent` job (macOS 15) runs `swift test` and the package checker's tests, builds the package with `packaging/build-pkg.sh`, checks it with `packaging/verify-pkg.py` and `shasum -c`, unpacks it and runs the packaged daemon (`--version`, then `hello` over loopback TCP with a test token and with a wrong one). The same steps, without publishing, run on every pull request that touches the agent, the app or `packaging/`.

### Building by hand

On a Mac with Xcode or a Swift toolchain:

```sh
agent/packaging/build-pkg.sh            # the version in agent/VERSION
python3 agent/packaging/verify-pkg.py agent/out/devicelab-guest-agent-$(cat agent/VERSION)-macos-universal.pkg
```

It builds release **universal** (arm64 + x86_64) binaries of the daemon and the helper with `swift build --arch arm64 --arch x86_64`, and fails unless `lipo -archs` shows both slices (the arm64 slice serves Apple-silicon VZ guests, the x86_64 slice macOS guests under QEMU) and writes to `agent/out/`:

- `devicelab-guest-agent-<version>-macos-universal.pkg`
- `devicelab-guest-agent-<version>-macos-universal.pkg.sha256`

`verify-pkg.py` reads the product archive itself (xar and cpio, standard library only), so it also runs on Linux, for example on a downloaded release. It checks the name, the `.sha256`, the archive's checksums, the component's identifier (`dev.devicelab.guest-agent`), version and install location, that the payload is exactly the install layout (universal (arm64 + x86_64) Mach-O executables with mode 0755, the two plists byte for byte as in `packaging/`, all owned by root), that the scripts are byte for byte `packaging/scripts/`, and that nothing is installed under `/Library/Application Support/DeviceLab`. Its tests (`python3 -m unittest discover -s agent/packaging/tests`) build fixture archives and run in the `agent` CI job.

### The token is DeviceLab's

The package never creates, writes or replaces `/Library/Application Support/DeviceLab/guest-token`: DeviceLab provisions it (today the person copies it from the VM's shared folder, before or after installing the package). `postinstall` only creates the folder if it is missing and sets its owner and mode (root, `0700`), and, if the token is already there, its owner and mode (root, `0600`), never its contents. `verify-pkg.py` refuses a payload with anything in that folder, and a test checks that the scripts do nothing else with it.

### Signing

The package is unsigned for now. macOS installs an unsigned package with `sudo installer -pkg` (DeviceLab's instructions); opening it in Finder asks for confirmation. An unsigned helper also loses the Accessibility permission at every upgrade (see [The Accessibility permission](#the-accessibility-permission)).

Signing is opt-in and needs the maintainer's Apple Developer ID; no secret lives in this repository. `build-pkg.sh` signs when these are set: `CODESIGN_IDENTITY` (Developer ID Application, signs both binaries with the hardened runtime), `INSTALLER_IDENTITY` (Developer ID Installer, signs the package), `NOTARY_PROFILE` (a `notarytool` keychain profile; notarizes and staples) and optionally `KEYCHAIN` (the keychain holding them). The release workflow sets them, never on pull requests, when these repository secrets exist:

| Secret | What |
|---|---|
| `MACOS_SIGNING_P12` | base64 of a `.p12` holding the Developer ID Application and Developer ID Installer identities with their keys |
| `MACOS_SIGNING_P12_PASSWORD` | its password |
| `MACOS_CODESIGN_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)` |
| `MACOS_INSTALLER_IDENTITY` | e.g. `Developer ID Installer: Name (TEAMID)` |
| `APPLE_NOTARY_APPLE_ID`, `APPLE_NOTARY_TEAM_ID`, `APPLE_NOTARY_PASSWORD` | optional: notarize with an Apple ID and an app-specific password |

The signing path has not run yet; the first signed release should be checked with `pkgutil --check-signature` and `spctl -a -vv -t install` in a VM.

## Build and test

```sh
cd agent
swift build
swift test
```

The tests drive the real session and socket transport with a fake host over a Unix socket and loopback TCP: framing, `hello` and authentication failures, per-connection auth, unknown methods, unadvertised capabilities and `health`, and a closed listener that never accepts on a descriptor number the system has reused. The relay tests run the real daemon (server and hub) and a real session helper over Unix sockets: capabilities with and without the helper, stale connections closed when the helper comes or goes (and not while an upload is half done), a helper of another uid refused (also when the refusal comes before the helper has written its `register`), a helper dropped when its user leaves the console, a helper dying mid-call, `exec` through the relay (success, non-zero exit, timeout, binary output) answered out of order, pipelined `push_file` chunks, and an abandoned upload cleaned up when its host connection ends, and `ui_tree` through the relay with a fixture source (advertised only when the source is available, `unsupported` and `health` naming the missing Accessibility permission otherwise, capabilities refreshed when the permission is granted or revoked, not held up by a long `exec`). The desktop tests run `open_url`, the clipboard and `set_display_size` through the same daemon and helper with a fake desktop (AppKit and CoreGraphics exist only on macOS): advertised only with a helper that serves them, `unsupported` without one, bad params, a URL that fails to open, an empty clipboard, text too large for one message, and the nearest-mode choice. The app tests install real bundles into a temporary tree, with shell-script stand-ins for `installer` and `hdiutil` (a `.app`, a replaced older version, a `.pkg`, a failing `.pkg`, a `.dmg` holding an app or a package, an empty or unmountable `.dmg`, bad paths and types), list apps with running ones merged in, quit real processes gracefully and by force, and run `launch_app` / `terminate_app` / `list_apps` through the relay with a stand-in for NSWorkspace (capabilities with and without the helper, unknown bundle ids, bad parameters, the internal `running_apps` refused to the host). `exec` and file transfer also have their own tests (process-group kill on timeout, stdin, truncation, chunk and size limits, atomic rename, ownership in user directories). The `ui_tree` mapping has golden-file tests: `Tests/DeviceLabGuestAgentTests/Fixtures/uitree/<name>.snapshot.json` holds a call's `params` and a fake AX snapshot, `<name>.expected.json` the exact unified tree (roles, pixel bounds at scale 1 and 2, secure fields, checked and mixed states, the node cap, no frontmost app); after an intended change, regenerate them with `UPDATE_GOLDEN=1 swift test --filter UITreeTests` and review the diff. They need no Mac: the library builds on Linux with a Swift 5.9+ toolchain (the CI job `agent` runs them in the `swift:6.0` container). Only the vsock listener, `WorkspaceAppController` (`AppControl.swift`: NSWorkspace launch and quit), the real `installer` and `hdiutil`, and `MacDesktop` (`Sources/DeviceLabGuestAgent/MacDesktop.swift`: `NSWorkspace`, `NSPasteboard`, CoreGraphics display modes) and the AX reader (`AXReader.swift`, with the Accessibility permission prompt) are macOS-only and are not exercised by tests; checking them needs a DeviceLab macOS VM.

Run locally against a token file, with the helper running as you (`--session-allow-uid` replaces the console-user check; for development only):

```sh
printf 'dev-token' > /tmp/guest-token && chmod 600 /tmp/guest-token
swift run devicelab-guest-agent --listen tcp:7070 --token-file /tmp/guest-token \
  --session-socket /tmp/dl-session.sock --session-allow-uid "$(id -u)" &
swift run devicelab-guest-session --connect /tmp/dl-session.sock &
printf '%s\n' '{"id":1,"method":"hello","params":{"protocol":"devicelab-guest/1","token":"dev-token"}}' \
  '{"id":2,"method":"exec","params":{"argv":["sw_vers"]}}' \
  '{"id":3,"method":"clipboard_set","params":{"text":"hello"}}' \
  '{"id":4,"method":"clipboard_get","params":{}}' | nc 127.0.0.1 7070
```

## Adding a capability

Plan items MAC-6 (apps), MAC-7 (the accessibility tree) and MAC-8 (URL, clipboard, display) are in; each added its capabilities this way. A method the root daemon can serve itself implements `Capability` (a name plus its methods) and is registered in `AgentServer.defaultRegistry()`. A method that needs the user's GUI session goes to the helper: add it to `SessionHelperProtocol.relayedMethods` (`Relay.swift`) and to `SessionHelper.currentOffer()` and its dispatch (`Helper.swift`) (a question only the daemon asks, like `running_apps`, goes in `SessionHelperProtocol.internalMethods` instead); macOS-only calls go behind a protocol with a Linux test double, as `DesktopServices` (`Desktop.swift`) does for the desktop methods and `UITreeSource` (`UITree.swift`) for `ui_tree`; long-running ones also go in `CapabilityRegistry.concurrentMethods`. Advertise it only when the agent can really serve it (for example, `ui_tree` only with the Accessibility permission granted), and take the method names from the protocol document. `ProtocolMethods.all` in `Capabilities.swift` lists every method the protocol defines; extend it when DeviceLab adds one.

Methods such as `ui_tree`, `open_url` and the clipboard need the logged-in user's GUI session, which a root launchd daemon does not have; they go through the session helper like `exec`. The Accessibility permission for `ui_tree` belongs to the helper binary (see [The Accessibility permission](#the-accessibility-permission)).

## Conformance vectors

The agent passes DeviceLab's shared guest conformance vectors (DeviceLab `docs/api/guest-protocol-conformance/`). `conformance/v1/` is a pinned copy of the vector files and their schemas: `conformance/DEVICELAB_SHA` is the DeviceLab commit, `conformance/SHA256SUMS` lists every file. `Tests/DeviceLabGuestAgentTests/ConformanceTests.swift` (with `Conformance.swift`, the format's runner) plays every `vsock-lines` and `both` vector against the real `AgentServer` over a Unix socket standing in for vsock, in two profiles: without the session helper, and with a real `SessionHelper` connected to the hub (with the test doubles for AX, apps and AppKit). It plays them over each transport: the Unix socket listener, and dial-out (a loopback TCP listener standing in for the emulator, which the agent dials; each vector is a fresh connection, so the agent redials between vectors, on a clock that does not wait), with the same expected skips. `DialOutTests.swift` covers the dial-out loop itself: connect, wait for `hello`, reconnect after a drop, a refused wrong token, one connection at a time, both transports at once, the backoff schedule and its reset (on a manual clock, no sleeps), the config file. It skips, and prints, only the `http` vectors and those whose `requires` the profile does not meet (the iOS methods, and the methods the helper does or does not list).

DeviceLab is private, so the copy is refreshed with an authenticated `gh api` (`GH_TOKEN` with read access): change `DEVICELAB_SHA`, run `agent/scripts/fetch-conformance.sh`, run `swift test --package-path agent`, commit. CI never fetches: it runs `agent/scripts/fetch-conformance.sh --verify`, which checks the committed files against `SHA256SUMS` offline.
