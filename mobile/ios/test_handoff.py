import json
from pathlib import Path
from hashlib import sha1
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import mac_handoff
import package
import run_apple


class HandoffTests(unittest.TestCase):
    def test_manual_export_requires_the_pinned_profile_and_certificate(self):
        team, name = "TESTTEAM12", "Operator Distribution"
        cert = b"fixture distribution certificate"
        identity = sha1(cert).hexdigest()
        settings, options = package.signing_options(team, identity, name)
        self.assertIn("CODE_SIGN_STYLE=Manual", settings)
        self.assertEqual(options["provisioningProfiles"], {package.BUNDLE: name})
        self.assertEqual(package.signing_options(team, "", "")[1]["signingStyle"], "automatic")
        for fingerprint, profile in [(identity, ""), ("", name), ("not a certificate", name),
                                     (identity, "Unexpected\nSetting")]:
            with self.assertRaises(SystemExit):
                package.signing_options(team, fingerprint, profile)
        record = {"Name": name, "DeveloperCertificates": [cert],
                  "Entitlements": {"application-identifier": team + "." + package.BUNDLE}}
        package.check_profile(record, cert, options, team)
        for changed in [{"Name": "Another profile"}, {"ProvisionedDevices": ["device"]},
                        {"ProvisionsAllDevices": True}, {"DeveloperCertificates": [b"other"]},
                        {"Entitlements": {"application-identifier": team + ".*"}}]:
            with self.assertRaises(SystemExit):
                package.check_profile({**record, **changed}, cert, options, team)
        with self.assertRaises(SystemExit):
            package.check_profile(record, cert, {**options, "signingCertificate": "0" * 40}, team)

    def test_selected_simulator_must_be_available_and_match_the_device_family(self):
        phone = dict(udid="phone", name="iPad test", isAvailable=True,
                     deviceTypeIdentifier="com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro")
        pad = dict(udid="pad", name="Office", isAvailable=True,
                   deviceTypeIdentifier="com.apple.CoreSimulator.SimDeviceType.iPad-mini-A17-Pro")
        devices = {"com.apple.CoreSimulator.SimRuntime.iOS-26-5":
                   [phone, dict(pad, udid="other"), pad, dict(pad, udid="gone", isAvailable=False)],
                   "com.apple.CoreSimulator.SimRuntime.iOS-16-4": [dict(pad, udid="old")]}
        def select(identifier):
            return dict(package.destinations(devices, {"OE_APPLE_IPAD_SIMULATOR": identifier}))
        self.assertEqual(select("pad")["iPad"], "platform=iOS Simulator,id=pad")
        for invalid in ("old", "phone", "gone", "absent", ""):
            with self.assertRaises(SystemExit):
                select(invalid)

    def test_serial_boot_never_shuts_down_an_unclaimed_device(self):
        dest = "platform=iOS Simulator,id=phone"
        env = {"OE_APPLE_SERIAL_BOOT": "1", "OE_APPLE_IPHONE_SIMULATOR": "phone"}
        with patch.object(package, "run") as command:
            with self.assertRaises(SystemExit), package.simulator("iPad", dest, env):
                self.fail("Unassigned device")
            command.assert_not_called()
            command.side_effect = RuntimeError("Already booted")
            with self.assertRaises(RuntimeError), package.simulator("iPhone", dest, env):
                self.fail("In use")
            command.assert_called_once_with("xcrun", "simctl", "boot", "phone")
        with patch.object(package, "run") as command:
            with self.assertRaisesRegex(RuntimeError, "Test failed"), package.simulator("iPhone", dest, env):
                raise RuntimeError("Test failed")
            self.assertEqual([c.args[2:] for c in command.call_args_list],
                             [("boot", "phone"), ("bootstatus", "phone"), ("shutdown", "phone")])

    def test_provisioning_requires_a_private_mac_local_team_key(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            key_id = "TESTKEY123"
            issuer = "62356f73-8746-4e3c-bc83-3c481bec0e33"
            self.assertEqual(package.provisioning(folder, "", ""), [])
            with self.assertRaises(SystemExit):
                package.provisioning(folder, key_id, "")
            key = folder / f"AuthKey_{key_id}.p8"
            key.write_text("synthetic-only")
            key.chmod(0o644)
            with self.assertRaises(SystemExit):
                package.provisioning(folder, key_id, issuer)
            key.chmod(0o600)
            flags = package.provisioning(folder, key_id, issuer)
            self.assertIn("-allowProvisioningUpdates", flags)
            self.assertIn(str(key), flags)
            self.assertNotIn("synthetic-only", " ".join(flags))
            linked = folder / "AuthKey_TESTKEY456.p8"
            linked.symlink_to(key)
            with self.assertRaises(SystemExit):
                package.provisioning(folder, "TESTKEY456", issuer)

    def test_archive_rejects_unlisted_and_traversal_entries(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / "capsule.pyz"
            files = {"mobile/ios/Sources/example.swift": b"example"}
            mac_handoff.write_archive(archive, "a" * 40, files)
            with ZipFile(archive, "a") as capsule:
                capsule.writestr("unlisted", b"private")
            with self.assertRaises(ValueError):
                run_apple.stage(archive, root / "stage")
            archive = root / "path.pyz"
            mac_handoff.write_archive(archive, "a" * 40, {"mobile/ios/../../../escape": b"bad"})
            with self.assertRaises(ValueError):
                run_apple.stage(archive, root / "stage")
            self.assertFalse((root / "escape").exists())

    def test_only_matching_unsigned_evidence_enables_the_signing_step(self):
        with TemporaryDirectory() as tmp:
            report = Path(tmp) / "evidence.json"
            source = {"revision": "a" * 40, "source_sha256": "b" * 64, "capsule_sha256": "c" * 64}
            required = len(package.REQUIRED_CASES)
            good = dict(source, status="tested", signed=False, submitted=False,
                        tests={"iPhone": required, "iPad": required})
            report.write_text(json.dumps(good))
            run_apple.require_evidence(report, source)
            for changed in [{"revision": "f" * 40}, {"capsule_sha256": "a" * 64}, {"tests": {"iPhone": required}},
                            {"tests": {"iPhone": required, "iPad": required - 1}},
                            {"status": "project-only"}, {"signed": True}]:
                report.write_text(json.dumps({**good, **changed}))
                with self.assertRaises(ValueError):
                    run_apple.require_evidence(report, source)

    def test_empty_or_skipped_xcode_results_do_not_count_as_success(self):
        cases = [dict(nodeIdentifier=identifier, nodeType="Test Case", result="Passed")
                 for identifier in sorted(package.REQUIRED_CASES)]
        tree = {"testNodes": [{"nodeType": "Test Plan", "children": cases}]}
        passed = dict(result="Passed", totalTestCount=len(cases), passedTests=len(cases), failedTests=0, skippedTests=0)
        self.assertEqual(package.test_counts(passed, tree), len(cases))
        for change in [dict(totalTestCount=0, passedTests=0), dict(skippedTests=1), dict(result="Failed")]:
            with self.assertRaises(SystemExit):
                package.test_counts({**passed, **change}, tree)
        ui = next(row for row in cases if row["nodeIdentifier"].startswith("OperatorUITests/"))
        for replacement in [dict(result="Skipped"), dict(nodeIdentifier="OtherTests/testUnrelated()"),
                            dict(nodeIdentifier=cases[0]["nodeIdentifier"])]:
            before = ui.copy()
            ui.update(replacement)
            with self.assertRaises(SystemExit):
                package.test_counts(passed, tree)
            ui.update(before)


if __name__ == "__main__":
    unittest.main()
