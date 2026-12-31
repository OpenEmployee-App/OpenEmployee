"""Exercise the offline manifest without a Docker engine or third-party credentials."""
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import Mock, patch
from urllib import error

import accept_offline
import offline


class Startup(unittest.TestCase):
    def test_acceptance_prefers_only_the_exact_loopback_binding(self):
        ports = {"8080/tcp": [{"HostIp": "127.0.0.1", "HostPort": "31541"}]}
        api = {"Id": "api", "NetworkSettings": {"Ports": ports}}
        network = {"NetworkID": "private", "IPAddress": "172.29.8.3", "EndpointID": "endpoint"}
        bridge = {"Internal": True, "Id": "private", "Driver": "bridge", "Containers": {
            "api": {"IPv4Address": "172.29.8.3/24", "EndpointID": "endpoint"},
        }}
        def url():
            return accept_offline.api_url(api, network, bridge, "31541")
        self.assertEqual(url(), "http://127.0.0.1:31541")
        for binding in ({"HostIp": "0.0.0.0", "HostPort": "31541"},
                        {"HostIp": "127.0.0.1", "HostPort": "2"}):
            ports["8080/tcp"] = [binding]
            with self.assertRaisesRegex(ValueError, "Unexpected API port"):
                url()
        ports["8080/tcp"] = None
        self.assertEqual(url(), "http://172.29.8.3:8080")
        ports.clear()
        self.assertEqual(url(), "http://172.29.8.3:8080")
        for address in ("127.0.0.1", "169.254.2.3", "0.0.0.0", "8.8.8.8", "bad-ip"):
            member = {"IPv4Address": address + "/24", "EndpointID": "endpoint"}
            with self.subTest(address=address), self.assertRaises(ValueError):
                accept_offline.api_url(api, {**network, "IPAddress": address},
                                       {**bridge, "Containers": {"api": member}}, "31541")
        for change in ({"Internal": False}, {"Id": "other"}, {"Driver": "host"},
                       {"Containers": {"api": {"IPv4Address": "172.29.8.4/24", "EndpointID": "endpoint"}}},
                       {"Containers": {}}, {"Containers": {
                           "api": {"IPv4Address": "172.29.8.3/24", "EndpointID": "stale"}}}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                accept_offline.api_url(api, network, {**bridge, **change}, "31541")

    def test_cold_database_must_reach_health_in_the_original_container(self):
        compose = Mock(side_effect=["", "database-id", "", "database-id"])
        with patch.object(accept_offline.subprocess, "check_output",
                          side_effect=["running 0 starting", "running 0 unhealthy",
                                       "running 0 healthy", "running 0 healthy"]) as inspect, \
                patch.object(accept_offline.time, "sleep"):
            accept_offline.start_company(compose)
        self.assertEqual([c.args[0][-1] for c in inspect.call_args_list], ["database-id"] * 4)
        self.assertEqual(compose.call_args_list[0].args[-1], "db")
        self.assertIn("--wait", compose.call_args_list[2].args)

    def test_failed_or_restarted_database_never_launches_dependents(self):
        for state in ("running 1 healthy", "exited 0 unhealthy", "running 0", "paused 0 healthy"):
            compose = Mock(side_effect=["", "database-id"])
            with self.subTest(state=state), patch.object(accept_offline.subprocess, "check_output",
                                                        return_value=state):
                with self.assertRaisesRegex(ValueError, "Database stopped"):
                    accept_offline.start_company(compose)
                self.assertEqual(compose.call_count, 2)
        with patch.object(accept_offline, "wait_database"):
            with self.assertRaisesRegex(ValueError, "replaced"):
                accept_offline.start_company(Mock(side_effect=["", "db1", "", "db2"]))

    def test_database_wait_has_a_deadline_even_when_inspection_is_slow(self):
        with patch.object(accept_offline.time, "monotonic", side_effect=[0, 899, 901, 901, 901]), \
                patch.object(accept_offline.subprocess, "check_output", return_value="running 0 healthy") as read:
            with self.assertRaises(TimeoutError):
                accept_offline.wait_database("cold")
            self.assertEqual(read.call_args.kwargs["timeout"], 1)

    def test_stalled_inspection_cannot_hide_a_restart_or_reset_the_deadline(self):
        stalled = accept_offline.subprocess.TimeoutExpired("inspect", 30)
        for state, expected_error in [("running 1 healthy", ValueError), (stalled, TimeoutError)]:
            with self.subTest(state=state), patch.object(accept_offline, "time") as clock, \
                    patch.object(accept_offline.subprocess, "check_output", side_effect=[stalled, state]) as read:
                clock.monotonic.side_effect = [0, 0, 30, 36]
                with self.assertRaisesRegex(expected_error, "restarted|inspection timed out"):
                    accept_offline.wait_database("cold", timeout=36)
                self.assertEqual([call.kwargs["timeout"] for call in read.call_args_list], [30, 6])
                self.assertEqual([call.args[0][-1] for call in read.call_args_list], ["cold", "cold"])

    def test_reusing_loaded_images_still_requires_both_verified_archives(self):
        images = {"runtime": "sha256:" + "a" * 64, "database": "sha256:" + "b" * 64}
        with patch.object(accept_offline, "verify", return_value=images) as verified, \
                patch.object(accept_offline, "archive_ids", side_effect=lambda _, pin: {pin}) as archive, \
                patch.object(accept_offline, "image_id", return_value=images["runtime"]), \
                patch.object(accept_offline, "load") as load:
            with self.assertRaisesRegex(ValueError, "differs"):
                accept_offline.checked_images(Path("fixture"), "pin", True)
            verified.assert_called_once_with(Path("fixture"), "pin")
            self.assertEqual(archive.call_count, 2)
            load.assert_not_called()

    def test_transient_timeout_after_connect_and_not_ready_can_recover(self):
        client = Mock()
        client.open.side_effect = [TimeoutError(), error.URLError(ConnectionRefusedError()),
                                   error.HTTPError("", 503, "", {}, None),
                                   io.BytesIO(b'{"ready": false}'), io.BytesIO(b'{"ready": true}')]
        with patch.object(accept_offline.time, "sleep"):
            accept_offline.wait_ready(client, "http://fixture")
        self.assertEqual(client.open.call_count, 5)

    def test_unexpected_status_and_malformed_readiness_do_not_retry(self):
        for result, exception in [(error.HTTPError("", 403, "", {}, None), error.HTTPError),
                                  (io.BytesIO(b"not json"), json.JSONDecodeError),
                                  (io.BytesIO(b'{"ready": "false"}'), ValueError)]:
            client = Mock()
            client.open.side_effect = [result]
            with self.assertRaises(exception):
                accept_offline.wait_ready(client, "http://fixture")
            self.assertEqual(client.open.call_count, 1)

    def test_last_attempt_uses_remaining_budget_and_stops_at_deadline(self):
        client = Mock()
        client.open.side_effect = TimeoutError()
        with patch.object(accept_offline, "time") as clock:
            clock.monotonic.side_effect = [0, 119.5, 120, 120]
            with self.assertRaises(TimeoutError):
                accept_offline.wait_ready(client, "http://fixture")
        client.open.assert_called_once_with("http://fixture/readyz", timeout=0.5)

    def test_slow_volume_progress_does_not_waive_readiness_or_extend_the_deadline(self):
        client, progress = Mock(), Mock()
        client.open.side_effect = [ConnectionRefusedError(), io.BytesIO(b'{"ready": true}')]
        with patch.object(accept_offline, "time") as clock:
            clock.monotonic.side_effect = [0, 1, 891, 892, 899, 901, 901, 901]
            with self.assertRaisesRegex(TimeoutError, "900 seconds"):
                accept_offline.wait_ready(client, "http://fixture", timeout=900, progress=progress)
        progress.assert_called_once_with(9)
        self.assertEqual(client.open.call_count, 2)

    def test_progress_reports_a_count_or_unknown_without_repeating_diagnostics(self):
        with patch.object(accept_offline.subprocess, "check_output",
                          side_effect=["37\n", "private error", accept_offline.subprocess.TimeoutExpired("probe", 1)]), \
                patch("builtins.print") as emit:
            for _ in range(3):
                accept_offline.migration_progress(["compose"], {}, 1)
        self.assertEqual([call.args[-1] for call in emit.call_args_list], ["37", "unknown", "unknown"])


class PausedRestore(unittest.TestCase):
    def setUp(self):
        self.original = {
            "seats": [{"id": "worker", "principal_id": "first", "role_digest": "original"},
                      {"id": "standby", "principal_id": "second", "role_digest": "original"}],
            "tasks": [{"id": "invoice", "seat_id": "worker", "state": "running", "outstanding": None}],
            "promises": [{"id": "promise", "seat_id": "worker", "task_id": "invoice", "state": "planned"}],
            "paused": False, "leased": True, "dispatching": False,
        }
        self.recovered = dict(self.original, paused=True, leased=False,
                              tasks=[dict(self.original["tasks"][0], state="queued")])

    def test_pause_requires_the_original_roster_and_no_outstanding_lease(self):
        accept_offline.check_restored_work(self.original, self.recovered)
        worker, standby = self.original["seats"]
        for change in ({"seats": [worker]}, {"seats": [worker, dict(standby, principal_id="other")]},
                       {"seats": [dict(worker, role_digest="replacement"), standby]},
                       {"paused": False}, {"leased": True}):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "Restored worker"):
                accept_offline.check_restored_work(self.original, dict(self.recovered, **change))

    def test_paused_roster_cannot_hide_lost_work_or_an_unlinked_promise(self):
        task, = self.recovered["tasks"]
        promise, = self.original["promises"]
        for change in ({"tasks": []}, {"tasks": [dict(task, seat_id="standby")]},
                       {"tasks": [dict(task, state="closed")]}, {"promises": []},
                       {"promises": [dict(promise, task_id=None)]},
                       {"promises": [dict(promise, seat_id="standby")]},
                       {"promises": [dict(promise, state="fulfilled")]}):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "Restored task|commitment"):
                accept_offline.check_restored_work(self.original, dict(self.recovered, **change))

    def test_possible_write_must_keep_its_attempt_and_wait_for_reconciliation(self):
        task = dict(self.original["tasks"][0], outstanding=["attempt"])
        before = dict(self.original, tasks=[task], dispatching=True)
        held = dict(task, state="needs_reconciliation")
        after = dict(self.recovered, tasks=[held])
        accept_offline.check_restored_work(before, after)
        for change in ({"tasks": [dict(task, state="queued")]}, {"dispatching": True},
                       {"tasks": [dict(held, outstanding=None)]}):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "Restored task"):
                accept_offline.check_restored_work(before, dict(after, **change))


class OfflineInventory(unittest.TestCase):
    def bundle(self, version, terms):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        folder = Path(tmp.name)
        names = offline.members(terms, version)
        for name in names:
            path = folder / name
            path.parent.mkdir(parents=True, exist_ok=True)
            if name in offline.examples(version):
                path.write_bytes((offline.ROOT.parent / "fixtures" / name).read_bytes())
            elif name == "database-migrations.json":
                offline.write_json(path, offline.source_migrations())
            else:
                path.write_text(name)
        data = {
            "version": version,
            "images": {kind: "sha256:" + "a" * 64 for kind in offline.IMAGES},
            "files": {name: offline.digest(folder / name) for name in names},
        }
        if version != 1 or terms != offline.LEGACY_CORE:
            data["licenses"] = terms
        if version >= 3:
            data["database_profile"] = "pgvector"
        manifest = folder / "manifest.json"
        offline.write_json(manifest, data)
        offline.verify(folder, offline.digest(manifest))
        return folder, manifest, data

    def test_legacy_bundles_and_current_examples(self):
        for terms in (offline.LEGACY_CORE, offline.LEGACY_OFFICIAL):
            self.bundle(1, terms)
            folder, _, _ = self.bundle(2, terms)
            self.assertFalse((folder / "postgres-vector.sql").exists())
            folder, _, _ = self.bundle(3, terms)
            self.assertFalse((folder / "github-delivery.md").exists())
            folder, _, _ = self.bundle(4, terms)
            self.assertTrue((folder / "github-delivery.md").exists())
            self.assertTrue((folder / "crates/app/src/execute/github.graphql").exists())
            self.assertFalse((folder / "team-rounds.md").exists())
            folder, _, _ = self.bundle(5, terms)
            self.assertTrue((folder / "team-rounds.md").exists())
            self.assertTrue((folder / "schemas/team-rounds-v1.json").exists())
            self.assertFalse((folder / "activity.md").exists())
            self.assertFalse((folder / "notion.md").exists())
            folder, _, _ = self.bundle(6, terms)
            self.assertTrue((folder / "activity.md").exists())
            self.assertTrue((folder / "notion.md").exists())
            self.assertFalse((folder / "chat-apps.md").exists())
            folder, _, _ = self.bundle(7, terms)
            self.assertFalse((folder / "webex-setup.md").exists())
            for guide in ("chat-apps", "slack-app-setup", "teams-app-setup", "google-chat-setup"):
                self.assertTrue((folder / (guide + ".md")).exists())
            folder, _, _ = self.bundle(8, terms)
            self.assertTrue((folder / "webex-setup.md").exists())
            for guide in ("zoom-chat-setup.md", "mattermost-intake.md"):
                self.assertFalse((folder / guide).exists())
            folder, _, _ = self.bundle(9, terms)
            for guide in ("zoom-chat-setup.md", "mattermost-intake.md"):
                self.assertTrue((folder / guide).exists())
            self.assertFalse((folder / "line-works-setup.md").exists())
            folder, _, _ = self.bundle(10, terms)
            self.assertTrue((folder / "line-works-setup.md").exists())
            setup = ("zoho-cliq-setup.md", "rocket-chat-setup.md")
            for guide in setup:
                self.assertFalse((folder / guide).exists())
            folder, _, _ = self.bundle(11, terms)
            for guide in setup:
                self.assertTrue((folder / guide).exists())
            services = ("matrix-setup.md", "discord-setup.md")
            for guide in services:
                self.assertFalse((folder / guide).exists())
            folder, _, _ = self.bundle(12, terms)
            for guide in services:
                self.assertTrue((folder / guide).exists())
            self.assertFalse((folder / "passkey-notices.txt").exists())
            folder, _, _ = self.bundle(13, terms)
            self.assertFalse((folder / "database-migrations.json").exists())
            folder, _, _ = self.bundle(14, terms)
            self.assertTrue((folder / "database-migrations.json").is_file())
            additions = {"delegation.md", "schemas/peer-delegation-v1.json"}
            self.assertTrue(additions.isdisjoint(offline.members(terms, 14)))
            self.assertEqual(offline.members(terms, 14) | additions, offline.members(terms, 15))
            folder, _, _ = self.bundle(15, terms)
            self.assertFalse((folder / "LICENSE-MIT").exists())
            self.assertEqual((folder / "ENTERPRISE-LICENSE").exists(), terms == offline.LEGACY_OFFICIAL)
            for name in ("passkey-notices.txt", "dm-sans-license.txt"):
                self.assertTrue((folder / name).is_file())
            self.assertEqual(len(list((folder / "roles").glob("*.json"))), 18)
            self.assertEqual(len(list((folder / "onboarding/unfamiliar").glob("*.json"))), 6)
            for role in (folder / "roles").glob("*.json"):
                suite, scope = [json.loads((folder / key / role.name).read_text())
                                for key in ("replay", "qualification/reference")]
                self.assertEqual(suite["role"], role.stem)
                self.assertEqual(suite["role_digest"], scope["role_digest"])

    def test_community_grant_is_versioned_and_cannot_replace_the_mit_notice(self):
        for current, legacy in ((offline.CORE_TERMS, offline.LEGACY_CORE),
                                (offline.OFFICIAL_TERMS, offline.LEGACY_OFFICIAL)):
            folder, manifest, data = self.bundle(16, current)
            self.assertEqual(offline.members(legacy, 15) | {"LICENSE-MIT"}, offline.members(current, 16))
            with self.assertRaisesRegex(ValueError, "Unknown runtime license"):
                offline.members(current, 15)
            data["licenses"] = legacy
            offline.write_json(manifest, data)
            with self.assertRaisesRegex(ValueError, "Unknown runtime license"):
                offline.verify(folder, offline.digest(manifest))
            data["licenses"] = current
            offline.write_json(manifest, data)
            (folder / "LICENSE-MIT").unlink()
            with self.assertRaisesRegex(ValueError, "damaged file: LICENSE-MIT"):
                offline.verify(folder, offline.digest(manifest))

    def test_v17_requires_the_operator_guide_without_changing_v16(self):
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                previous = offline.members(terms, 16)
                self.assertNotIn("tool-modules.md", previous)
                self.assertEqual(previous | {"tool-modules.md"}, offline.members(terms, 17))
                folder, manifest, data = self.bundle(17, terms)
                del data["files"]["tool-modules.md"]
                (folder / "tool-modules.md").unlink()
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(folder, offline.digest(manifest))

    def test_v18_requires_recovery_guide_without_rewriting_v17(self):
        guide = "model-recovery.md"
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                prior, manifest, data = self.bundle(17, terms)
                self.assertNotIn(guide, data["files"])
                self.assertEqual(set(data["files"]) | {guide}, offline.members(terms, 18))
                # A trusted older bundle keeps its own schema cutoff. Loading
                # must not need the newer checkout or append its migrations.
                inventory = prior / "database-migrations.json"
                rows = [r for r in offline.source_migrations() if r["version"] <= 130]
                self.assertEqual(rows[-1]["version"], 130)
                offline.write_json(inventory, rows)
                data["files"][inventory.name] = offline.digest(inventory)
                offline.write_json(manifest, data)
                with patch.object(offline, "source_migrations", side_effect=AssertionError):
                    offline.verify(prior, offline.digest(manifest))
                data["version"] = 18
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(prior, offline.digest(manifest))

                folder, manifest, data = self.bundle(18, terms)
                self.assertEqual("ENTERPRISE-LICENSE" in data["files"], terms == offline.OFFICIAL_TERMS)
                self.assertTrue({"LICENSE", "LICENSE-MIT", "passkey-notices.txt", "dm-sans-license.txt",
                                 "database-migrations.json", "tool-modules.md"} <= data["files"].keys())
                (folder / guide).write_text("outdated recovery procedure")
                with self.assertRaisesRegex(ValueError, "damaged file: model-recovery.md"):
                    offline.verify(folder, offline.digest(manifest))
                data["version"] = 17
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(folder, offline.digest(manifest))

    def test_guide_additions_preserve_the_previous_bundle_contract(self):
        for version, guide in (
            (19, "usage-failures.md"), (20, "meetings.md"), (21, "tracker-identity.md"), (22, "issue-creation.md"),
            (32, "jira-dc-issue-creation.md"),
            (33, "linear-issue-comment.md"),
            (34, "jira-cloud-issue-comment.md"),
            (35, "jira-dc-issue-comment.md"),
        ):
            self.check_added_guide(version, guide)

    def test_v23_adds_only_the_portal_and_ledger_examples(self):
        extra = {
            "fixtures/portal/choice.html", "fixtures/portal/choice-changed.html",
            "roles/ledger-charges.wat",
        }
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                prior, manifest, data = self.bundle(22, terms)
                self.assertTrue(extra.isdisjoint(data["files"]))
                self.assertEqual(set(data["files"]) | extra, offline.members(terms, 23))
                data["version"] = 23
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(prior, offline.digest(manifest))
                folder, manifest, _ = self.bundle(23, terms)
                for name in extra:
                    path = folder / name
                    original = path.read_bytes()
                    path.write_bytes(b"changed")
                    with self.assertRaisesRegex(ValueError, "damaged file: " + re.escape(name)):
                        offline.verify(folder, offline.digest(manifest))
                    path.write_bytes(original)

    def test_v24_keeps_routing_discovery_and_intake_guides_together(self):
        guides = {"issue-import.md", "team-routing.md", "procedure-discovery.md"}
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                prior, manifest, data = self.bundle(23, terms)
                offline.verify(prior, offline.digest(manifest))
                self.assertTrue(guides.isdisjoint(data["files"]))
                self.assertEqual(set(data["files"]) | guides, offline.members(terms, 24))
                data["version"] = 24
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(prior, offline.digest(manifest))
                current, manifest, _ = self.bundle(24, terms)
                for name in sorted(guides):
                    guide = current / name
                    original = guide.read_bytes()
                    guide.write_bytes(b"incomplete")
                    with self.assertRaisesRegex(ValueError, "damaged file: " + re.escape(name)):
                        offline.verify(current, offline.digest(manifest))
                    guide.write_bytes(original)
                offline.verify(current, offline.digest(manifest))

    def test_v25_ships_the_reviewed_mcp_lookup_without_relabeling_v24(self):
        name = "fixtures/mcp/order-lookup.json"
        with tempfile.TemporaryDirectory() as scratch:
            stage = Path(scratch)
            offline.resources(stage)
            self.assertEqual((stage / name).read_bytes(), (offline.ROOT.parent / name).read_bytes())
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                prior, manifest, data = self.bundle(24, terms)
                self.assertNotIn(name, data["files"])
                self.assertEqual(set(data["files"]) | {name}, offline.members(terms, 25))
                data["version"] = 25
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(prior, offline.digest(manifest))
                current, manifest, _ = self.bundle(25, terms)
                (current / name).write_text("{}")
                with self.assertRaisesRegex(ValueError, "damaged file: " + re.escape(name)):
                    offline.verify(current, offline.digest(manifest))

    def test_v26_requires_both_workspace_guides_but_still_verifies_v25(self):
        guides = {"preview-gateway.md", "workspace-controller.md"}
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                old, manifest, data = self.bundle(25, terms)
                offline.verify(old, offline.digest(manifest))
                self.assertTrue(guides.isdisjoint(data["files"]))
                self.assertEqual(set(data["files"]) | guides, offline.members(terms, 26))
                data["version"] = 26
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(old, offline.digest(manifest))
                current, manifest, _ = self.bundle(26, terms)
                offline.verify(current, offline.digest(manifest))
                for guide in sorted(guides):
                    path = current / guide
                    original = path.read_bytes()
                    path.write_bytes(b"incomplete")
                    with self.assertRaisesRegex(ValueError, "damaged file: " + re.escape(guide)):
                        offline.verify(current, offline.digest(manifest))
                    path.write_bytes(original)

    def test_current_bundles_include_all_reviewed_schemas_and_mit_examples(self):
        # Discover omissions only in this test. The packer must still copy
        # reviewed paths explicitly, never an entire local fixture tree.
        root = offline.ROOT.parent
        sources = ["schemas", "fixtures/hooks", "fixtures/mcp", "fixtures/openapi",
                   "fixtures/portal", "fixtures/roles"]
        with tempfile.TemporaryDirectory() as scratch:
            stage = Path(scratch)
            offline.resources(stage)
            for prefix in sources:
                for original in sorted((root / prefix).rglob("*")):
                    if not original.is_file() or "__pycache__" in original.parts:
                        continue
                    path = original.relative_to(root)
                    packaged = path.relative_to("fixtures") if prefix == "fixtures/roles" else path
                    with self.subTest(member=str(packaged)):
                        self.assertTrue((stage / packaged).is_file(), str(packaged))
                        expected = original.read_bytes()
                        if path.as_posix() == "schemas/README.md":
                            expected = expected.replace(b"](../deploy/", b"](../")
                        self.assertEqual((stage / packaged).read_bytes(), expected)

    def test_delivery_pack_requires_v27_without_changing_existing_v26(self):
        delivery = {"fixtures/portal/delivery" + suffix for suffix in
                    (".html", "-changed.html", "-operation.json", "-role.json")}
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                old, manifest, data = self.bundle(26, terms)
                offline.verify(old, offline.digest(manifest))
                self.assertTrue(delivery.isdisjoint(data["files"]))
                self.assertEqual(set(data["files"]) | delivery, offline.members(terms, 27))
                data["version"] = 27
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(old, offline.digest(manifest))
                current, manifest, _ = self.bundle(27, terms)
                offline.verify(current, offline.digest(manifest))
                (current / "fixtures/portal/delivery-operation.json").write_bytes(b"{}")
                with self.assertRaisesRegex(ValueError, "damaged file: fixtures/portal/delivery-operation"):
                    offline.verify(current, offline.digest(manifest))

    def test_v27_alternate_inventory_is_exact_and_cannot_be_relabeled(self):
        schema = "schemas/release-gate-v1.json"
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                folder, manifest, data = self.bundle(27, terms)
                (folder / schema).write_text("{}")
                data["files"][schema] = offline.digest(folder / schema)
                for guide in ("preview-gateway.md", "workspace-controller.md"):
                    offline.write_json(manifest, data)
                    with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                        offline.verify(folder, offline.digest(manifest))
                    (folder / guide).unlink()
                    del data["files"][guide]
                offline.write_json(manifest, data)
                offline.verify(folder, offline.digest(manifest))
                data["version"] = 30
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(folder, offline.digest(manifest))
        self.check_added_guide(30, schema)

    def test_v30_gate_and_tracker_formats_are_independent_and_v36_combines_them(self):
        schema = "schemas/release-gate-v1.json"
        linear = "linear-issue-creation.md"
        jira = "jira-cloud-issue-creation.md"
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                folder, manifest, data = self.bundle(30, terms)
                self.assertIn(schema, data["files"])
                self.assertNotIn(linear, data["files"])
                (folder / linear).write_text("Linear")
                data["files"][linear] = offline.digest(folder / linear)
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(folder, offline.digest(manifest))
                (folder / schema).unlink()
                del data["files"][schema]
                offline.write_json(manifest, data)
                offline.verify(folder, offline.digest(manifest))
                self.assertEqual(data["files"].keys() | {jira}, offline.members(terms, 31))
                data["version"] = 31
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(folder, offline.digest(manifest))
                (folder / jira).write_text("Jira")
                data["files"][jira] = offline.digest(folder / jira)
                offline.write_json(manifest, data)
                offline.verify(folder, offline.digest(manifest))
                self.assertTrue({linear, jira, schema} <= offline.members(terms, 36))

    def test_v37_requires_the_private_workstation_helper(self):
        self.check_added_guide(37, "private_browser.py")

    def test_both_v36_inventories_and_no_downgrade_for_v37(self):
        schema = "schemas/swarm-v1.json"
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            for version in (36, 37):
                with self.subTest(version=version, terms=terms):
                    folder, manifest, data = self.bundle(version, terms)
                    original = offline.digest(manifest)
                    offline.verify(folder, original)
                    (folder / schema).unlink()
                    with self.assertRaisesRegex(ValueError, "Missing or damaged file"):
                        offline.verify(folder, original)
                    del data["files"][schema]
                    offline.write_json(manifest, data)
                    with self.assertRaisesRegex(ValueError, "trusted digest"):
                        offline.verify(folder, original)
                    if version == 36:
                        offline.verify(folder, offline.digest(manifest))
                    else:
                        with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                            offline.verify(folder, offline.digest(manifest))

    def test_v36_requires_the_gate_schema_and_the_search_setup_together(self):
        additions = {"schemas/release-gate-v1.json", "schemas/swarm-v1.json",
                     "search/README.md", "search/compose.yaml", "search/settings.yml"}
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms):
                old, manifest, data = self.bundle(35, terms)
                self.assertTrue(additions.isdisjoint(data["files"]))
                self.assertEqual(data["files"].keys() | additions, offline.members(terms, 36))
                data["version"] = 36
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(old, offline.digest(manifest))
                current, manifest, data = self.bundle(36, terms)
                for name in additions:
                    saved = data["files"].pop(name)
                    offline.write_json(manifest, data)
                    with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                        offline.verify(current, offline.digest(manifest))
                    data["files"][name] = saved

    def test_v28_statement_tool_runs_with_packaged_example_and_no_checkout(self):
        self.check_added_guide(28, "usage_statements.py")
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            stage = work / "bundle"
            stage.mkdir()
            offline.resources(stage)
            guide = (stage / "usage-failures.md").read_text()
            sample = guide.split("## Compare a provider statement offline", 1)[1]
            statement = json.loads(sample.split("```json", 1)[1].split("```", 1)[0])
            row, = statement
            request = {key: row[key] for key in (
                "profile_id", "started_at", "input_tokens", "cached_tokens", "output_tokens",
                "reasoning_tokens")}
            request.update(id=row["call_id"], cost_nanos="16500000", cost_source="reported", status="success")
            (work / "details.json").write_text(json.dumps([
                {"request": request, "team": None, "day": "2026-12-15"}]))
            (work / "statement.json").write_text(json.dumps(statement))
            result = subprocess.run(
                [sys.executable, "-I", "-B", "-S", stage / "usage_statements.py",
                 "details.json", "statement.json"],
                cwd=work, capture_output=True, text=True, check=True, timeout=10)
            self.assertEqual(json.loads(result.stdout)["matched"], 1)
            self.assertNotIn(row["call_id"], result.stdout + result.stderr)

    def test_v29_disconnected_reader_kit_uses_the_packaged_tool_and_manifest(self):
        self.check_added_guide(29, "transcription_bundle.py")
        # resources() always copies the current release, including new schemas.
        release, manifest, data = self.bundle(offline.VERSION, offline.CORE_TERMS)
        offline.resources(release)
        data["files"] = {name: offline.digest(release / name) for name in data["files"]}
        offline.write_json(manifest, data)
        digest = offline.digest(manifest)
        offline.verify(release, digest)
        with tempfile.TemporaryDirectory() as scratch:
            work = Path(scratch)
            tool = [sys.executable, "-I", "-B", "-S", release / "transcription_bundle.py",
                    "--release-digest", digest]
            sources = []
            for flag in ("cli", "model", "runtime-notice", "model-notice"):
                (work / flag).write_text("inert " + flag)
                sources.extend(["--" + flag, flag])

            def invoke(*args):
                result = subprocess.run([*tool, *args], cwd=work, capture_output=True,
                                        text=True, check=True, timeout=15)
                return json.loads(result.stdout)

            kit = invoke("pack", "kit", "--model-id", "sample", "--model-revision", "v1",
                         "--runtime-revision", "1.8.3", *sources)
            installed = invoke("install", "kit", "reader", "--digest", kit["transcription_sha256"])
            self.assertEqual(installed["release_sha256"], digest)
            self.assertEqual(installed["runtime_image"], data["images"]["runtime"])
            override = (release / "compose.transcription.yaml").read_text()
            for setting in ("OPENEMPLOYEE_READER_TOOLS", "OPENEMPLOYEE_WHISPER_MODEL"):
                self.assertIn(setting, override)
                self.assertTrue(Path(installed[setting]).is_relative_to(work / "reader"))
        offline.verify(release, digest)

    def check_added_guide(self, version, guide):
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms, version=version):
                prior, manifest, data = self.bundle(version - 1, terms)
                offline.verify(prior, offline.digest(manifest))
                self.assertNotIn(guide, data["files"])
                self.assertEqual(set(data["files"]) | {guide}, offline.members(terms, version))
                data["version"] = version
                offline.write_json(manifest, data)
                with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                    offline.verify(prior, offline.digest(manifest))
                current, manifest, data = self.bundle(version, terms)
                (current / guide).write_text("obsolete instructions")
                with self.assertRaisesRegex(ValueError, f"damaged file: {re.escape(guide)}"):
                    offline.verify(current, offline.digest(manifest))

    def test_withdrawn_runtime_refused_without_blocking_corrected_v15(self):
        folder, manifest, data = self.bundle(15, offline.LEGACY_CORE)
        for digest in (
            "028f4e87b1f584969e5096f5bc5b8c2aafc12f745d800bcbb76ab119646e89f9",
            "bcfdd3907cd93f26667399efde3af7b40b8a6756bd7066c2b435673faac39047",
        ):
            data["images"]["runtime"] = "sha256:" + digest
            offline.write_json(manifest, data)
            with self.assertRaisesRegex(ValueError, "Withdrawn schema 115"):
                offline.verify(folder, offline.digest(manifest))
        data["images"]["runtime"] = "sha256:2f0053773e133b8b1d16289c6145ec9d23989526e5bef264ed1799b9684039c0"
        offline.write_json(manifest, data)
        self.assertEqual(offline.verify(folder, offline.digest(manifest)), data["images"])

    def test_import_checks_both_archive_ids_before_loading_an_image(self):
        withdrawn = "bcfdd3907cd93f26667399efde3af7b40b8a6756bd7066c2b435673faac39047"
        descriptor = "sha256:" + "b" * 64
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            with tarfile.open(folder / "runtime.tar", "w") as archive:
                for name, payload in [
                    ("manifest.json", [{"Config": "blobs/sha256/" + withdrawn}]),
                    ("index.json", {"manifests": [{"digest": descriptor}]}),
                ]:
                    raw = json.dumps(payload).encode()
                    member = tarfile.TarInfo(name)
                    member.size = len(raw)
                    archive.addfile(member, io.BytesIO(raw))
            with patch.object(offline.subprocess, "run") as run:
                with self.assertRaisesRegex(ValueError, "Withdrawn schema 115"):
                    offline.load(folder, {"runtime": descriptor})
                run.assert_not_called()

    def test_pack_rejects_legacy_images_before_copying_notices(self):
        for terms in (offline.LEGACY_CORE, offline.LEGACY_OFFICIAL, None):
            labels = json.dumps({"org.opencontainers.image.licenses": terms})
            with self.subTest(terms=terms), patch.object(offline, "docker", return_value=labels) as docker:
                with self.assertRaisesRegex(ValueError, "Unknown runtime license"):
                    offline.notices(None, "old-image")
                self.assertEqual(docker.call_count, 1)
                self.assertEqual(docker.call_args.args[:2], ("image", "inspect"))

    def test_pack_copies_verified_notices_for_the_selected_edition(self):
        sources = {"LICENSE": "LICENSE", "LICENSE-MIT": "LICENSE-MIT",
                   "passkey-notices.txt": "crates/app/assets/passkey-notices.txt",
                   "dm-sans-license.txt": "crates/app/assets/fonts/OFL.txt"}
        for terms in (offline.CORE_TERMS, offline.OFFICIAL_TERMS):
            with self.subTest(terms=terms), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                stage = root / "bundle"
                stage.mkdir()
                expected = sources.copy()
                if terms == offline.OFFICIAL_TERMS:
                    expected["ENTERPRISE-LICENSE"] = "enterprise/LICENSE"
                for name, source in expected.items():
                    path = root / source
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("notice: " + name)

                def docker(command, *args):
                    if command == "image":
                        return json.dumps({"org.opencontainers.image.licenses": terms})
                    if command == "create":
                        return "stopped"
                    if command == "cp":
                        name = Path(args[1]).name
                        self.assertEqual(args[0], "stopped:/usr/share/doc/openemployee/" + name)
                        Path(args[1]).write_text("notice: " + name)
                    else:
                        self.assertEqual(command, "rm")

                with patch.object(offline, "ROOT", root / "deploy"), patch.object(offline, "docker", docker):
                    self.assertEqual(offline.notices(stage, "fixture"), terms)
                    self.assertEqual({path.name for path in stage.iterdir()}, set(expected))
                    (root / "LICENSE-MIT").write_text("wrong component notice")
                    with self.assertRaisesRegex(ValueError, "does not match the release: LICENSE-MIT"):
                        offline.notices(stage, "fixture")

    def test_release_rejects_an_older_image_or_an_edited_migration_with_the_same_version(self):
        rows = offline.source_migrations()
        for altered in (rows[:-1], [{**rows[0], "sha384": "0" * 96}, *rows[1:]]):
            with patch.object(offline, "docker", return_value=json.dumps(altered)):
                with self.assertRaisesRegex(ValueError, "differ from the release"):
                    offline.image_migrations("fixture")
        with patch.object(offline, "docker", return_value=json.dumps(rows)):
            self.assertEqual(offline.image_migrations("fixture"), rows)

    def test_authenticated_migration_inventory_must_be_ordered_and_well_formed(self):
        folder, manifest, data = self.bundle(14, offline.LEGACY_CORE)
        path = folder / "database-migrations.json"
        a, b = offline.source_migrations()[:2]
        for rows in ([], [b, a], [a, a], [dict(a, version=True)], [dict(a, sha384="short")]):
            offline.write_json(path, rows)
            data["files"][path.name] = offline.digest(path)
            offline.write_json(manifest, data)
            with self.assertRaisesRegex(ValueError, "database migrations"):
                offline.verify(folder, offline.digest(manifest))

    def test_delegation_requires_both_instructions_and_the_matching_contract(self):
        folder, manifest, data = self.bundle(15, offline.LEGACY_CORE)
        (folder / "delegation.md").write_text("Outdated instructions")
        with self.assertRaisesRegex(ValueError, "damaged file: delegation.md"):
            offline.verify(folder, offline.digest(manifest))
        del data["files"]["schemas/peer-delegation-v1.json"]
        (folder / "schemas/peer-delegation-v1.json").unlink()
        offline.write_json(manifest, data)
        with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
            offline.verify(folder, offline.digest(manifest))

    def test_missing_or_altered_packaged_notices_prevent_installation(self):
        for terms in (offline.LEGACY_CORE, offline.LEGACY_OFFICIAL):
            folder, manifest, data = self.bundle(13, terms)
            (folder / "passkey-notices.txt").write_bytes(b"stale notice")
            with self.assertRaisesRegex(ValueError, "damaged file: passkey-notices"):
                offline.verify(folder, offline.digest(manifest))
            del data["files"]["dm-sans-license.txt"]
            offline.write_json(manifest, data)
            with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
                offline.verify(folder, offline.digest(manifest))

    def test_missing_or_altered_activity_disclosure_prevents_installation(self):
        folder, manifest, data = self.bundle(6, offline.LEGACY_CORE)
        (folder / "activity.md").write_text("All reporting is disabled.")
        with self.assertRaisesRegex(ValueError, "damaged file: activity.md"):
            offline.verify(folder, offline.digest(manifest))
        del data["files"]["activity.md"]
        (folder / "activity.md").unlink()
        offline.write_json(manifest, data)
        with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
            offline.verify(folder, offline.digest(manifest))

    def test_changed_missing_and_unexpected_examples_fail_closed(self):
        folder, manifest, data = self.bundle(offline.VERSION, offline.CORE_TERMS)
        suite = "replay/software-developer.json"
        original = (folder / suite).read_bytes()
        (folder / suite).write_text("{}")
        with self.assertRaisesRegex(ValueError, "damaged"):
            offline.verify(folder, offline.digest(manifest))
        (folder / suite).write_bytes(original)
        (folder / "grading-key.json").write_text("{}")
        with self.assertRaisesRegex(ValueError, "Unexpected bundle member"):
            offline.verify(folder, offline.digest(manifest))
        del data["files"][suite]
        offline.write_json(manifest, data)
        with self.assertRaisesRegex(ValueError, "Unexpected release contents"):
            offline.verify(folder, offline.digest(manifest))

    def test_resources_resolve_without_source_tree_or_private_evaluation(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = Path(tmp)
            offline.resources(stage)
            self.assertEqual((stage / "roles/ledger-charges.wat").read_bytes(),
                             (offline.ROOT.parent / "fixtures/roles/ledger-charges.wat").read_bytes())
            for name in ("choice.html", "choice-changed.html"):
                path = Path("fixtures/portal") / name
                self.assertEqual((stage / path).read_bytes(), (offline.ROOT.parent / path).read_bytes())
            self.assertIn("](model-recovery.md)", (stage / "README.md").read_text())
            self.assertEqual((stage / "model-recovery.md").read_bytes(),
                             (offline.ROOT / "model-recovery.md").read_bytes())
            assets = {p.relative_to(stage).as_posix() for p in stage.rglob("*") if p.is_file()}
            generated = {"compose.json", "helm-offline.json", "runtime.tar", "database.tar", "LICENSE", "LICENSE-MIT"}
            generated.update(("passkey-notices.txt", "dm-sans-license.txt", "database-migrations.json"))
            self.assertEqual(assets | generated, offline.members(offline.CORE_TERMS))
            for path in stage.rglob("*.md"):
                for target in re.findall(r"\]\(([^)\s]+)\)", path.read_text()):
                    if target.startswith(("http:", "https:")):
                        continue
                    name, _, fragment = target.partition("#")
                    resolved = (path.parent / name).resolve() if name else path
                    self.assertTrue(resolved.is_relative_to(stage) and resolved.exists(), (path, target))
                    if fragment:
                        headings = re.findall(r"^#{1,6} +(.+)$", resolved.read_text(), re.MULTILINE)
                        anchors = {re.sub(r"[^\w -]", "", title.lower()).strip().replace(" ", "-")
                                   for title in headings}
                        self.assertIn(fragment, anchors, (path, target))
            self.assertFalse({"enterprise", ".git", "evaluation", "docs"} & {p.parts[0] for p in map(Path, assets)})

    def test_v3_requires_a_database_profile_and_verified_worker_template(self):
        folder, manifest, data = self.bundle(3, offline.LEGACY_CORE)
        for profile in ("pgvector", "lexical", "unsupported"):
            data["database_profile"] = profile
            offline.write_json(manifest, data)
            if profile == "unsupported":
                with self.assertRaisesRegex(ValueError, "database profile"):
                    offline.verify(folder, offline.digest(manifest))
            else:
                offline.verify(folder, offline.digest(manifest))
        data["database_profile"] = "lexical"
        offline.write_json(manifest, data)
        (folder / "helm/openemployee/templates/workers.yaml").write_text("changed")
        with self.assertRaisesRegex(ValueError, "damaged"):
            offline.verify(folder, offline.digest(manifest))


if __name__ == "__main__":
    unittest.main()
