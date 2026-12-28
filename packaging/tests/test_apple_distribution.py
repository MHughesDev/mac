"""Exercise release policy and signature checks without private signing material or macOS."""
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import apple_distribution as gate


class DistributionTests(unittest.TestCase):
    def credentials(self, *groups):
        return {key: "configured" for group in groups for key in group}

    def test_unsigned_development(self):
        self.assertEqual(gate.distribution_mode({}), "development")
        with self.assertRaises(gate.VerificationError):
            gate.distribution_mode({}, True)

    def test_signing_only(self):
        env = self.credentials(gate.SIGN)
        self.assertEqual(gate.distribution_mode(env), "signed")
        with self.assertRaises(gate.VerificationError):
            gate.distribution_mode(env, True)

    def test_production(self):
        self.assertEqual(gate.distribution_mode(self.credentials(gate.SIGN, gate.NOTARY), True), "notarized")

    def test_partial_and_orphan_notary_credentials(self):
        for env in ({"MACOS_SIGNING_P12": "configured"},
                    {"APPLE_NOTARY_APPLE_ID": "configured"},
                    self.credentials(gate.NOTARY),
                    {**self.credentials(gate.SIGN), "APPLE_NOTARY_TEAM_ID": "configured"}):
            with self.subTest(env=tuple(env)), self.assertRaises(gate.VerificationError):
                gate.distribution_mode(env)

    def test_agent_requires_installer_identity_and_ticket(self):
        with patch.object(gate, "checked", return_value="Status: signed\n    1. Developer ID Installer: Test (TEAM123)\n") as call:
            gate.verify_pkg(Path("agent.pkg"), "notarized", "TEAM123")
            call.assert_called_with("xcrun", "stapler", "validate", "agent.pkg")
        with patch.object(gate, "checked", return_value="Status: no signature"), self.assertRaises(gate.VerificationError):
            gate.verify_pkg(Path("agent.pkg"), "signed")
        with patch.object(gate, "checked", return_value="Developer ID Installer: Test (OTHER)"), self.assertRaises(gate.VerificationError):
            gate.verify_pkg(Path("agent.pkg"), "notarized", "TEAM123")

    def test_app_and_embedded_execs_are_all_verified(self):
        with tempfile.TemporaryDirectory() as root:
            app = Path(root) / "macOS Emulator.app"
            binaries = app / "Contents" / "MacOS"
            binaries.mkdir(parents=True)
            for name in ("macos-emulator", "macos-emulator-app", "vz-helper"):
                (binaries / name).touch()
            details = "Authority=Developer ID Application: Test (TEAM123)\nTeamIdentifier=TEAM123\n"
            with patch.object(gate, "checked", return_value=details) as call:
                gate.verify_app(app, "notarized", "TEAM123")
                for name in ("macos-emulator", "macos-emulator-app", "vz-helper"):
                    call.assert_any_call("codesign", "--verify", "--strict", str(binaries / name))
                call.assert_called_with("xcrun", "stapler", "validate", str(app))
            with patch.object(gate, "checked", return_value="Signature=adhoc\n"), self.assertRaises(gate.VerificationError):
                gate.verify_app(app, "signed")
            with patch.object(gate, "checked", return_value=details), self.assertRaises(gate.VerificationError):
                gate.verify_app(app, "notarized", "WRONG")
            def no_ticket(*args):
                if args[0] == "xcrun":
                    raise gate.VerificationError("stapler failure")
                return details
            with patch.object(gate, "checked", side_effect=no_ticket), self.assertRaises(gate.VerificationError):
                gate.verify_app(app, "notarized", "TEAM123")
            (binaries / "macos-emulator").unlink()
            with patch.object(gate, "checked", return_value=details), self.assertRaises(gate.VerificationError):
                gate.verify_app(app, "signed")

    def test_wrong_embedded_team(self):
        with tempfile.TemporaryDirectory() as root:
            app = Path(root) / "app"
            binaries = app / "Contents" / "MacOS"
            binaries.mkdir(parents=True)
            for name in ("macos-emulator", "macos-emulator-app"):
                (binaries / name).touch()
            def checked(*args):
                team = "OTHER" if args[-1].endswith("/macos-emulator") else "TEAM123"
                return f"Authority=Developer ID Application: Test ({team})\nTeamIdentifier={team}\n"
            with patch.object(gate, "checked", side_effect=checked), self.assertRaises(gate.VerificationError):
                gate.verify_app(app, "signed")


if __name__ == "__main__":
    unittest.main()
