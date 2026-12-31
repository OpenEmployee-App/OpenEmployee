"""A provider account or another application's config must never reach resources."""
import json
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from xml.etree import ElementTree as ET

from firebase_client import APP, client_resources


class ClientTests(unittest.TestCase):
    def setUp(self):
        self.app = {
            "client_info": {
                "android_client_info": {"package_name": APP},
                "mobilesdk_app_id": "1:123456:android:0123456789abcdef",
            },
            "api_key": [{"current_key": "AIza" + "x" * 35}],
        }
        self.config = {
            "project_info": {"project_id": "example-company", "project_number": "123456"},
            "client": [self.app],
        }

    def resources(self, project="example-company"):
        return client_resources(json.dumps(self.config).encode(), project)

    def test_selects_one_app_and_omits_unrelated_client_and_oauth_fields(self):
        self.config["client"].insert(0, {
            "client_info": {"android_client_info": {"package_name": "other.app"}},
            "api_key": [{"current_key": "unrelated"}],
        })
        self.app["oauth_client"] = [{"client_id": "unrelated"}]
        xml = self.resources()
        self.assertNotIn(b"unrelated", xml)
        self.assertEqual({el.attrib["name"]: el.text for el in ET.fromstring(xml)}, {
            "google_app_id": "1:123456:android:0123456789abcdef",
            "gcm_defaultSenderId": "123456", "project_id": "example-company",
            "google_api_key": "AIza" + "x" * 35,
        })

    def test_mismatch_or_ambiguous_client_fails_closed(self):
        with self.assertRaises(ValueError):
            self.resources("other-project")
        self.config["client"].append(self.app)
        with self.assertRaises(ValueError):
            self.resources()
        self.config["client"].pop()
        self.app["client_info"]["mobilesdk_app_id"] = "1:234567:android:0123456789abcdef"
        with self.assertRaises(ValueError):
            self.resources()

    def test_cannot_smuggle_secrets_or_duplicate_keys(self):
        self.app["service"] = {"private_key": "synthetic-secret"}
        with self.assertRaises(ValueError):
            self.resources()
        del self.app["service"]
        raw = json.dumps(self.config).replace('"client":', '"client": [],"client":')
        with self.assertRaises(ValueError):
            client_resources(raw.encode(), "example-company")

    def test_cli_redacts_errors_and_refuses_to_overwrite_an_existing_export(self):
        with tempfile.TemporaryDirectory() as temp:
            config, out = Path(temp) / "input.json", Path(temp) / "android"
            def run():
                return subprocess.run(
                    [sys.executable, "-B", Path(__file__).with_name("firebase_client.py"), config,
                     "--project", "example-company", "--output", out], capture_output=True,
                )
            config.write_text('{"type":"service_account","private_key":"synthetic-secret"}')
            refusal = run()
            self.assertNotEqual(refusal.returncode, 0)
            self.assertNotIn(b"synthetic-secret", refusal.stderr + refusal.stdout)
            self.assertFalse(out.exists())
            config.write_text(json.dumps(self.config))
            self.assertEqual(run().returncode, 0)
            target = out / "values" / "openemployee_firebase.xml"
            self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o600)
            self.assertEqual(target.read_bytes(), self.resources())
            self.assertNotEqual(run().returncode, 0)


if __name__ == "__main__":
    unittest.main()
