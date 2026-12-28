# Apple distribution acceptance

Development PRs still produce test installers without private credentials. A signed or
notarized distribution is a separate validation level, not proof of a real guest boot.

## Prepare a production rehearsal

Configure the existing repository Actions secrets (do not commit or paste their values):

- `MACOS_SIGNING_P12` and `MACOS_SIGNING_P12_PASSWORD`: a password-protected PKCS#12
  containing both Developer ID certificates and their private keys.
- `MACOS_CODESIGN_IDENTITY`: Developer ID Application identity.
- `MACOS_INSTALLER_IDENTITY`: Developer ID Installer identity.
- `APPLE_NOTARY_APPLE_ID`, `APPLE_NOTARY_TEAM_ID`, `APPLE_NOTARY_PASSWORD`:
  notarization account, team and app-specific password.

Run **Release → Run workflow** with **Require Developer ID signatures and notarization**
enabled. This dispatch produces artifacts but does not publish. Incomplete credential groups
fail in the version job before runners build installers. With complete configuration the
installed macOS apps and guest package must verify as Developer ID signed, match the notary
team, and carry valid stapled notarization tickets. The app check validates embedded
executables as well as the bundle.

After a successful rehearsal, set the repository Actions variable
`REQUIRE_APPLE_NOTARIZATION=true` to require the same acceptance on future tag releases.
This is deliberately opt-in; unsigned development artifacts retain their prior workflow.
If signing only is configured, the release verifies signatures but labels them as not
notarized. Release notes distinguish these modes.

On a Mac, the same checks can be run against the app from the mounted DMG and the package:

```sh
# Use your own expected Apple team ID, not a credential.
export APPLE_NOTARY_TEAM_ID=YOUR_TEAM_ID
python3 packaging/apple_distribution.py app "/Volumes/macOS Emulator/macOS Emulator.app" --mode notarized
python3 packaging/apple_distribution.py pkg path/to/devicelab-guest-agent.pkg --mode notarized
```

Also verify the downloaded SHA256SUMS. The signature checks do not exercise host
permissions, guest installation, mounted shares, input, or snapshot recovery. Complete
the physical Mac acceptance checks in [TESTING.md](../TESTING.md) before a public release.
