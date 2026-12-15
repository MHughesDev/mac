// vz-helper: runs one macOS guest with Apple's Virtualization.framework on an Apple-silicon Mac.
// The command line and the JSON lines it speaks are documented in ../../README.md.
//
//   vz-helper --version
//   vz-helper probe
//   vz-helper latest-ipsw
//   vz-helper fetch   --url <url> --out <file>
//   vz-helper install --bundle <dir> --ipsw <file> [--cpus N --memory-mb M --disk-gb G --width W --height H --ppi P]
//   vz-helper machine-id --out <file>
//   vz-helper run     --bundle <dir> [--share <dir>] [--cpus N --memory-mb M --width W --height H --ppi P]
//                     [--window background|visible]

import Foundation

signal(SIGPIPE, SIG_IGN)
let arguments = CommandLine.arguments
switch arguments.count > 1 ? arguments[1] : "" {
case "--version":
    print(helperVersion)
    exit(0)
case "probe":
    runProbe()
case "latest-ipsw":
    runLatestIPSW()
case "fetch":
    runFetch()
case "install":
    runInstall()
case "machine-id":
    runMachineID()
case "run":
    runVM()
default:
    logLine("usage: vz-helper (--version | probe | latest-ipsw | fetch ... | install ... | machine-id ... | run ...)")
    exit(2)
}
