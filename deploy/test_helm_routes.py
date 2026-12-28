"""The qualification probe must not forward a fixture token to an unrelated pod."""
import json
import time
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch
from urllib.error import HTTPError

from helm import qualify


class DatabaseRecovery(unittest.TestCase):
    def test_retry_only_reads_and_require_the_original_pause_before_claiming_recovery(self):
        lab = qualify.Lab.__new__(qualify.Lab)
        lab.seat, lab.pause_revision = "billing", 1
        wrong = {"items": [{"id": "other", "control_revision": 2, "paused": True}]}
        lab.api = Mock(side_effect=[HTTPError("", 503, "", None, None), wrong])
        with patch.object(qualify.time, "sleep"), self.assertRaisesRegex(RuntimeError, "seat resumed"):
            lab.wait_after_database_restart("http://fixture", time.monotonic())
        self.assertEqual([c.args for c in lab.api.call_args_list], [("http://fixture", "seats")] * 2)


class InstalledImages(unittest.TestCase):
    def test_unverified_or_swapped_input_stops_before_the_first_cluster_command(self):
        current = "openemployee-offline/runtime:" + "a" * 64
        database = "openemployee-offline/database:" + "b" * 64
        defaults = dict(image=current, database_image=database, upgrade_from=None)
        for changes, option in (
            ({"image": "local/app:latest"}, "--image-digest"),
            ({"database_image": "pgvector/pgvector:0.8.1-pg16-bookworm"}, "--database-image-digest"),
            ({"upgrade_from": "local/app:previous"}, "--upgrade-from-digest"),
            ({"upgrade_from": current[:-1]}, "--upgrade-from"),
            ({"upgrade_from": "docker.io/" + current}, "--upgrade-from"),
            ({"upgrade_from": "local/app:older", "upgrade_from_digest": "sha256:" + "a" * 64}, "--upgrade-from"),
            ({"upgrade_from": database}, "--upgrade-from"),
            ({"database_image": current}, "--database-image"),
            ({"image": database}, "--image"),
            ({"image_digest": "sha256:" + "c" * 64}, "--image-digest"),
            ({"upgrade_from_digest": "sha256:" + "a" * 64}, "--upgrade-from-digest"),
            ({"image": "local/app:current", "image_digest": "sha256:abc"}, "--image-digest"),
        ):
            args = SimpleNamespace(**(defaults | changes))
            with self.subTest(changes=changes), patch.object(qualify, "command") as command:
                with self.assertRaisesRegex(RuntimeError, option):
                    qualify.Lab(args)
                command.assert_not_called()

    def test_custom_tag_requires_the_trusted_digest_in_every_status(self):
        image = "registry.local:5000/team/app:canary"
        trusted = "sha256:" + "c" * 64
        pod = {
            "spec": {"containers": [{"name": "api", "image": image, "imagePullPolicy": "Never"}]},
            "status": {"containerStatuses": [{"name": "api", "imageID": trusted}]},
        }
        with self.assertRaisesRegex(RuntimeError, "--image-digest"):
            qualify.check_installed_image(pod, image)
        qualify.check_installed_image(pod, image, trusted)
        for other in (None, "", "sha256:" + "d" * 64):
            pod["status"]["containerStatuses"][0]["imageID"] = other
            with self.subTest(other=other), self.assertRaisesRegex(RuntimeError, "supplied digest"):
                qualify.check_installed_image(pod, image, trusted)

    def test_upgrade_checks_distinct_current_previous_and_database_images(self):
        args = SimpleNamespace(
            image="local/employee:current", image_digest="sha256:" + "1" * 64,
            upgrade_from="local/employee:previous", upgrade_from_digest="sha256:" + "2" * 64,
            database_image="local/db:16", database_image_digest="sha256:" + "3" * 64,
        )
        qualify.validate_images(args)
        lab = qualify.Lab.__new__(qualify.Lab)
        lab.args = args
        lab.status = Mock()

        def installed(component, image, image_id):
            labels = {"app.kubernetes.io/component": component, "app.kubernetes.io/instance": "desk"}
            if component == "db":
                labels = {"app": "fixture-db"}
            container = {
                "name": component, "image": image, "imagePullPolicy": "Never",
                "securityContext": {"allowPrivilegeEscalation": False, "capabilities": {"drop": ["ALL"]}},
                "volumeMounts": [{"name": "staged-credential", "readOnly": True},
                                 {"name": "artifacts", "readOnly": component == "executor"}],
            }
            status = {"name": component, "ready": True, "restartCount": 0, "imageID": image_id}
            return {"metadata": {"labels": labels}, "status": {"containerStatuses": [status]},
                    "spec": {"automountServiceAccountToken": False, "containers": [container], "initContainers": []}}

        for image, expected, wrong in (
            (args.upgrade_from, args.upgrade_from_digest, args.image_digest),
            (args.image, args.image_digest, args.upgrade_from_digest),
        ):
            lab.image = image
            executor = installed("executor", image, expected)
            db = installed("db", args.database_image, args.database_image_digest)
            api = installed("api", image, expected)
            lab.active_pods = Mock(return_value=[db, api, executor])
            lab.verify_pods()
            for pod in (api, executor, db):
                status = pod["status"]["containerStatuses"][0]
                original = status["imageID"]
                status["imageID"] = wrong
                with self.subTest(image=image, name=status["name"]), self.assertRaisesRegex(RuntimeError, "digest"):
                    lab.verify_pods()
                status["imageID"] = original

    def test_old_initializer_or_missing_pod_status_does_not_prove_rollback(self):
        image = "openemployee-offline/runtime:" + "a" * 64
        pod = {"spec": {}, "status": {}}
        for field, status, name in (
            ("initContainers", "initContainerStatuses", "stage-credentials"),
            ("containers", "containerStatuses", "api"),
        ):
            pod["spec"][field] = [{"name": name, "image": image, "imagePullPolicy": "Never"}]
            pod["status"][status] = [{"name": name, "imageID": "docker.io/runtime@sha256:" + "a" * 64}]
        qualify.check_installed_image(pod, image)
        before = pod["status"]["initContainerStatuses"][0]
        before["imageID"] = "sha256:" + "b" * 64
        with self.assertRaisesRegex(RuntimeError, "offline package"):
            qualify.check_installed_image(pod, image)
        before["imageID"] = "sha256:" + "a" * 64
        pod["status"]["containerStatuses"] = []
        with self.assertRaisesRegex(RuntimeError, "offline package"):
            qualify.check_installed_image(pod, image)


class ServiceRouting(unittest.TestCase):
    def setUp(self):
        self.lab = qualify.Lab.__new__(qualify.Lab)
        self.lab.token = "PRIVATE"
        self.lab.task_id = "assignment"
        self.lab.seat = "billing"
        labels = {"app.kubernetes.io/component": "api", "app.kubernetes.io/instance": "desk"}
        self.lab.active_pods = Mock(return_value=[{
            "metadata": {"uid": "current", "labels": labels},
            "status": {"podIP": "10.244.0.7"},
        }])
        self.service = {
            "metadata": {"uid": "service"},
            "spec": {"type": "ClusterIP", "clusterIP": "10.96.32.8",
                     "ports": [{"protocol": "TCP", "port": 8080, "targetPort": "http"}]},
        }
        self.group = {
            "metadata": {"ownerReferences": [{"uid": "service"}]},
            "ports": [{"port": 8080, "protocol": "TCP"}],
            "endpoints": [{"addresses": ["10.244.0.7"], "conditions": {"ready": True},
                           "targetRef": {"kind": "Pod", "uid": "current"}}],
        }

    def probe(self, task="assignment", *, after=None):
        service, group = after or (self.service, self.group)
        self.lab.kub = Mock(side_effect=[
            json.dumps(self.service), json.dumps({"items": [self.group]}),
            'HTTP/1.0 200 OK\n\n{"ready":true}',
            json.dumps(service), json.dumps({"items": [group]}),
            'HTTP/1.0 200 OK\n\n' + json.dumps({"task": {
                "id": task, "seat_id": "billing", "state": "queued",
            }}),
        ])
        self.lab.verify_service(1)

    def test_empty_service_placeholder_is_a_routing_failure(self):
        self.group.update(ports=None, endpoints=None)
        with self.assertRaisesRegex(RuntimeError, "current replicas"):
            self.probe()
        self.assertEqual(self.lab.kub.call_count, 2)

    def test_replacement_during_dns_readiness_prevents_authenticated_probe(self):
        replacement = dict(self.service, metadata={"uid": "replacement"})
        other = dict(self.group, metadata={"ownerReferences": [{"uid": "replacement"}]})
        with self.assertRaisesRegex(RuntimeError, "changed during readiness"):
            self.probe(after=(replacement, other))
        self.assertNotIn(self.lab.token, str(self.lab.kub.call_args_list))

    def test_pod_uid_must_match_even_if_an_old_endpoint_reuses_the_ip(self):
        self.group["endpoints"][0]["targetRef"]["uid"] = "retired"
        with self.assertRaisesRegex(RuntimeError, "current replicas"):
            self.probe()
        self.assertEqual(self.lab.kub.call_count, 2)

    def test_unowned_slice_and_unready_endpoint_are_not_used(self):
        self.group["metadata"]["ownerReferences"] = []
        with self.assertRaisesRegex(RuntimeError, "EndpointSlice owner"):
            self.probe()
        self.assertEqual(self.lab.kub.call_count, 2)
        self.group["metadata"]["ownerReferences"] = [{"uid": "service"}]
        self.group["endpoints"][0]["conditions"]["ready"] = False
        with self.assertRaisesRegex(RuntimeError, "current replicas"):
            self.probe()
        self.assertEqual(self.lab.kub.call_count, 2)

    def test_correct_health_does_not_substitute_for_authorized_work(self):
        with self.assertRaisesRegex(RuntimeError, "different work"):
            self.probe("other")
        ready = self.lab.kub.call_args_list[2]
        assignment = self.lab.kub.call_args_list[-1]
        self.assertNotIn(self.lab.token, str(ready))
        self.assertNotIn(self.lab.token, str(assignment.args))
        self.assertIn("10.96.32.8", assignment.args)
        self.assertIn("Bearer PRIVATE", assignment.kwargs["payload"])
        self.assertTrue(assignment.kwargs["sensitive"])
