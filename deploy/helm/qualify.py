"""Exercise the Community chart on a dedicated, local single-node kind cluster."""

import argparse
import base64
from contextlib import contextmanager
import ipaddress
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import subprocess
import time
from urllib import error, request
import uuid

CHART = Path(__file__).resolve().parent / "openemployee"
WORKERS = {
    "hookDelivery": "hooks",
    "knowledgePoller": "knowledge-poller",
    "mailPoller": "mail-poller",
    "mattermostPoller": "mattermost-poller",
    "trackerPoller": "tracker-poller",
    "slackDelivery": "slack-delivery",
    "teamsDelivery": "teams-delivery",
}


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def image_identity(image, digest=None, *, option="--image"):
    """Resolve a package tag or an independently pinned local tag before deployment."""
    kind = "database" if option == "--database-image" else "runtime"
    repo, _, tag = image.rpartition(":")
    check(
        repo and not re.search(r"[@\s]", repo) and re.fullmatch(r"\w[\w.-]{0,127}", tag, re.ASCII),
        f"{option} must name a local repository:tag",
    )
    local = repo.removeprefix("docker.io/")
    if local.startswith("openemployee-offline/"):
        check(
            local == f"openemployee-offline/{kind}" and re.fullmatch(r"[0-9a-f]{64}", tag),
            f"{option} requires an offline {kind} identity",
        )
        embedded = "sha256:" + tag
        check(digest is None or digest == embedded, f"{option}-digest disagrees with the offline tag")
        return embedded
    check(
        digest is not None and re.fullmatch(r"sha256:[0-9a-f]{64}", digest),
        f"{option} needs a trusted {option}-digest sha256:<64 lowercase hex digits>",
    )
    return digest


def validate_images(args):
    current = image_identity(args.image, getattr(args, "image_digest", None))
    image_identity(args.database_image, getattr(args, "database_image_digest", None), option="--database-image")
    previous = getattr(args, "upgrade_from_digest", None)
    if args.upgrade_from is not None:
        prior = image_identity(args.upgrade_from, previous, option="--upgrade-from")
        check(args.upgrade_from != args.image and prior != current,
              "--upgrade-from requires a distinct runtime reference and image digest")
    else:
        check(previous is None, "--upgrade-from-digest requires --upgrade-from")


def check_installed_image(pod, image, digest=None, *, option="--image"):
    expected = image_identity(image, digest, option=option)
    spec, status = pod["spec"], pod["status"]
    check(spec.get("containers"), "missing installed workload")
    for field, status_field in (
        ("initContainers", "initContainerStatuses"), ("containers", "containerStatuses")
    ):
        containers = spec.get(field, [])
        check(
            all(c["imagePullPolicy"] == "Never" and c["image"] == image for c in containers),
            "unexpected image or pull policy",
        )
        observed = status.get(status_field) or []
        check(
            len(observed) == len(containers)
            and {s["name"] for s in observed} == {c["name"] for c in containers}
            and all((s.get("imageID") or "").split("@")[-1] == expected for s in observed),
            "installed image does not match the offline package or supplied digest",
        )


def checked_service_ip(service, slices, pods, count):
    """Only send a fixture session to a Service backed by the current API pods."""
    spec = service["spec"]
    ports = spec["ports"]
    check(
        spec["type"] == "ClusterIP" and not spec.get("externalIPs")
        and len(ports) == 1 and ports[0]["protocol"] == "TCP"
        and ports[0]["port"] == 8080 and ports[0]["targetPort"] == "http",
        "unexpected API Service type or port",
    )
    ip = ipaddress.ip_address(spec["clusterIP"])
    check(
        ip.is_private and not (ip.is_loopback or ip.is_link_local or ip.is_unspecified or ip.is_reserved),
        "unexpected API ClusterIP",
    )
    expected = {
        (pod["metadata"]["uid"], pod["status"]["podIP"]) for pod in pods
        if pod["metadata"]["labels"].get("app.kubernetes.io/component") == "api"
        and pod["metadata"]["labels"].get("app.kubernetes.io/instance") == "desk"
    }
    ready = set()
    for group in slices:
        # Kubernetes emits a placeholder slice with null arrays while a
        # Service has no matching pods. It contributes no ready backends.
        endpoints = group.get("endpoints") or []
        group_ports = group.get("ports") or []
        check(
            any(owner["uid"] == service["metadata"]["uid"]
                for owner in group["metadata"].get("ownerReferences", []))
            and (not endpoints or (
                len(group_ports) == 1 and group_ports[0]["port"] == 8080
                and group_ports[0]["protocol"] == "TCP"
            )),
            "unexpected API EndpointSlice owner or port",
        )
        for item in endpoints:
            if item["conditions"].get("ready") is False:
                continue
            target = item.get("targetRef", {})
            check(
                target.get("kind") == "Pod" and item["conditions"].get("ready") is True
                and not item["conditions"].get("terminating"),
                "unexpected API Service endpoint",
            )
            ready.update((target["uid"], address) for address in item["addresses"])
    check(len(expected) == count and ready == expected, "API Service does not route to current replicas")
    return str(ip)


def private_failure(args, stderr):
    # Only known, static hints may cross the private fixture boundary.
    if tuple(args[-2:]) != ("openemployee", "demo") and tuple(args[-3:]) != (
        "openemployee", "demo", "--cycle"
    ):
        return "private fixture command failed"
    reason = "demo stopped"
    for line in stderr.splitlines():
        if line.startswith("Error: Demo stopped: fixture queue busy."):
            return "fixture queue busy; wait for the other demo or fixture step to finish"
        if line in ("Error: the reference task did not retain its scheduled wait",
                    "Error: the reference task's checkpoint changed"):
            reason = "demo stopped at the scheduled wait"
            break
        if line.startswith("Error: Demo stopped: unfinished work."):
            reason = "demo found unfinished work"
            break
        if line.startswith("Error: Demo stopped: reference seats unavailable."):
            reason = "check the reference seats' pause, access and replay settings"
            break
    return f"{reason}; inspect tasks and receipts with fixture-session before retrying"


def command(args, payload=None, *, sensitive=False, timeout=240):
    try:
        result = subprocess.run(args, input=payload, text=True, capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        if not sensitive:
            raise
        # TimeoutExpired includes the full command in its default traceback.
        raise RuntimeError(f"timed out: {private_failure(args, '')}") from None
    if result.returncode:
        detail = private_failure(args, result.stderr) if sensitive else result.stderr[:1200]
        raise RuntimeError(f"{Path(args[0]).name} returned {result.returncode}: {detail}")
    return result.stdout.strip()


def manifest(kind, name, **fields):
    return dict(apiVersion="v1", kind=kind, metadata={"name": name}, **fields)


def claim(name):
    return manifest(
        "PersistentVolumeClaim",
        name,
        spec={
            "accessModes": ["ReadWriteOnce"],
            "resources": {"requests": {"storage": "1Gi"}},
        },
    )


def db_deployment(image):
    label = {"app": "fixture-db"}
    container = {
        "name": "db",
        "image": image,
        "imagePullPolicy": "Never",
        "securityContext": {
            "allowPrivilegeEscalation": False,
            "capabilities": {"drop": ["ALL"]},
        },
        "env": [
            {"name": "POSTGRES_USER", "value": "openemployee"},
            {"name": "PGDATA", "value": "/var/lib/postgresql/data/pgdata"},
            {
                "name": "POSTGRES_PASSWORD",
                "valueFrom": {"secretKeyRef": {"name": "database", "key": "password"}},
            },
        ],
        "readinessProbe": {
            # The transient initdb instance accepts local sockets but no TCP.
            "exec": {"command": ["pg_isready", "-h", "127.0.0.1", "-U", "openemployee"]},
            "periodSeconds": 2,
        },
        "volumeMounts": [{"name": "data", "mountPath": "/var/lib/postgresql/data"}],
    }
    pod = {
        "automountServiceAccountToken": False,
        "securityContext": {
            "runAsNonRoot": True,
            "runAsUser": 999,
            "runAsGroup": 999,
            "fsGroup": 999,
            "seccompProfile": {"type": "RuntimeDefault"},
        },
        "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": "database"}}],
        "containers": [container],
    }
    deploy = manifest(
        "Deployment",
        "fixture-db",
        spec={
            "replicas": 1,
            "strategy": {"type": "Recreate"},
            "selector": {"matchLabels": label},
            "template": {"metadata": {"labels": label}, "spec": pod},
        },
    )
    deploy["apiVersion"] = "apps/v1"
    return deploy, manifest("Service", "fixture-db", spec={"selector": label, "ports": [{"port": 5432}]})


class Lab:
    def __init__(self, args):
        validate_images(args)
        self.args = args
        self.image = args.upgrade_from or args.image
        self.namespace = "oe-check-" + secrets.token_hex(6)
        check(args.kubeconfig.is_file(), "supply the dedicated kind kubeconfig")
        check(
            re.fullmatch(r"oe-helm-[a-z0-9-]+", args.cluster),
            "expected an oe-helm-* cluster",
        )
        check(
            os.environ.get("DOCKER_HOST", "").startswith("unix:///"),
            "use a local Docker socket",
        )
        ctx = "kind-" + args.cluster
        self.k = [
            args.kubectl,
            "--kubeconfig",
            str(args.kubeconfig),
            "--context",
            ctx,
            "--cache-dir",
            str(args.kubeconfig.parent / "kube-cache"),
        ]
        self.h = [
            args.helm,
            "--kubeconfig",
            str(args.kubeconfig),
            "--kube-context",
            ctx,
            "--namespace",
            self.namespace,
        ]
        node = args.cluster + "-control-plane"
        cluster = command(
            [
                "docker",
                "inspect",
                "--format",
                '{{index .Config.Labels "io.x-k8s.kind.cluster"}}',
                node,
            ]
        )
        port = command(["docker", "port", node, "6443/tcp"])
        endpoint = command(
            [
                *self.k,
                "config",
                "view",
                "--minify",
                "-o",
                "jsonpath={.clusters[0].cluster.server}",
            ]
        )
        check(
            cluster == args.cluster
            and re.fullmatch(r"127\.0\.0\.1:\d+", port)
            and endpoint == "https://" + port,
            "expected this kind node's loopback API",
        )
        nodes = json.loads(command([*self.k, "get", "nodes", "-o", "json"]))["items"]
        check(
            [n["metadata"]["name"] for n in nodes] == [node],
            "expected a single dedicated node",
        )
        command([*self.k, "wait", "--for=condition=Ready", "node/" + node, "--timeout=45s"])
        print(
            "Ready:",
            nodes[0]["status"]["nodeInfo"]["kubeletVersion"],
            command([*self.h, "version", "--short"]),
        )
        self.k += ["--namespace", self.namespace]

    def kub(self, *args, **kw):
        return command([*self.k, *args], **kw)

    def create(self, obj):
        return self.kub(
            "create",
            "-f",
            "-",
            "-o",
            "name",
            payload=json.dumps(obj),
            sensitive=obj["kind"] == "Secret",
        )

    def status(self, name):
        self.kub("rollout", "status", "deployment/" + name, "--timeout=150s")

    def initialize(self):
        password = secrets.token_hex(24)
        self.create(
            manifest(
                "Secret",
                "database",
                stringData={
                    "password": password,
                    "database-url": f"postgres://openemployee:{password}@fixture-db:5432/openemployee",
                },
            )
        )
        self.create(
            manifest(
                "Secret",
                "credential",
                data={"credential-key": base64.b64encode(os.urandom(32)).decode()},
            )
        )
        for obj in [
            claim("database"),
            claim("artifacts"),
            *db_deployment(self.args.database_image),
        ]:
            self.create(obj)
        self.status("fixture-db")
        print("PostgreSQL ready:", self.sql("SHOW server_version"))

    def sql(self, statement):
        return self.kub(
            "exec",
            "deploy/fixture-db",
            "--",
            "psql",
            "-U",
            "openemployee",
            "-XAtq",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            statement,
        )

    def install(self, expanded=False, hold_api=False):
        repo, tag = self.image.rsplit(":", 1)
        values = {
            "image": {"repository": repo, "tag": tag, "pullPolicy": "Never"},
            "credentialSecret": "credential",
            "databaseSecret": "database",
            "artifactClaim": "artifacts",
        }
        if expanded:
            values.update(apiReplicas=2, executorReplicas=2, executorParallelism=2)
            values.update({name + "Replicas": 1 for name in WORKERS})
        if hold_api:
            values["apiReplicas"] = 0
        command(
            [
                *self.h,
                "upgrade",
                "--install",
                "desk",
                str(CHART),
                "--values",
                "-",
                "--wait=false" if hold_api else "--wait",
                "--timeout",
                "180s",
            ],
            json.dumps(values),
        )
        if hold_api:
            select = ["-l", "app.kubernetes.io/component=executor", "pod"]
            self.kub("wait", "--for=create", "--timeout=60s", *select)
            self.kub(
                "wait",
                '--for=jsonpath={.status.initContainerStatuses[?(@.name=="wait-for-artifacts")].state.running.startedAt}',
                "--timeout=100s",
                *select,
            )
            print("Executor waiting for the API on an empty claim")
            return
        print(
            "Installed",
            "all workers and two API/executor replicas" if expanded else "API and executor",
        )

    def active_pods(self):
        pods = json.loads(self.kub("get", "pods", "-o", "json"))["items"]
        return [p for p in pods if not p["metadata"].get("deletionTimestamp")]

    def verify_pods(self, expanded=False):
        old = self.image == self.args.upgrade_from
        digest = getattr(self.args, "upgrade_from_digest" if old else "image_digest", None)
        expected = {"api": 2 if expanded else 1, "executor": 2 if expanded else 1}
        if expanded:
            expected.update({component: 1 for component in WORKERS.values()})
        for key in expected:
            self.status("desk-" + key)
        actual = {}
        databases = 0
        for pod in self.active_pods():
            if pod["metadata"]["labels"].get("app") == "fixture-db":
                databases += 1
                check_installed_image(
                    pod, self.args.database_image, getattr(self.args, "database_image_digest", None),
                    option="--database-image",
                )
                continue
            if pod["metadata"]["labels"].get("app.kubernetes.io/instance") != "desk":
                continue
            component = pod["metadata"]["labels"]["app.kubernetes.io/component"]
            actual[component] = actual.get(component, 0) + 1
            check_installed_image(pod, self.image, digest, option="--upgrade-from" if old else "--image")
            spec = pod["spec"]
            check(not spec["automountServiceAccountToken"], "automatic service token")
            statuses = pod["status"].get("containerStatuses", [])
            check(
                len(statuses) == 1 and statuses[0]["ready"] and statuses[0]["restartCount"] == 0,
                f"{component} not stable",
            )
            for container in spec["initContainers"] + spec["containers"]:
                security = container["securityContext"]
                check(
                    not security["allowPrivilegeEscalation"] and "ALL" in security["capabilities"]["drop"],
                    "unexpected privilege",
                )
            mounts = {m["name"]: m for m in spec["containers"][0]["volumeMounts"]}
            check(
                "credentials" not in mounts and mounts["staged-credential"]["readOnly"],
                "unexpected key mount",
            )
            if component in ("api", "executor"):
                check(
                    mounts["artifacts"].get("readOnly", False) == (component == "executor"),
                    "wrong artifact access",
                )
            else:
                check("artifacts" not in mounts, "unexpected worker storage")
        check(databases == 1, "expected one active fixture database")
        check(actual == expected, f"expected {expected}, found {actual}")

    @contextmanager
    def endpoint(self, resource):
        # Let kubectl choose the local port. No external ingress or NodePort.
        with subprocess.Popen(
            [*self.k, "port-forward", "--address", "127.0.0.1", resource, ":8080"],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        ) as process:
            try:
                with selectors.DefaultSelector() as selector:
                    selector.register(process.stdout, selectors.EVENT_READ)
                    check(selector.select(30), "port-forward did not become ready")
                    line = process.stdout.readline()
                match = re.match(r"Forwarding from 127\.0\.0\.1:(\d+) -> 8080", line)
                check(match, "failed to forward test API")
                yield f"http://127.0.0.1:{match.group(1)}"
            finally:
                process.terminate()
                try:
                    process.wait(10)
                except subprocess.TimeoutExpired:
                    process.kill()

    def seed(self):
        path = "/tmp/fixture-" + secrets.token_hex(6)
        self.kub(
            "exec",
            "deployment/desk-api",
            "-c",
            "api",
            "--",
            "openemployee",
            "fixture-session",
            "--token-file",
            path,
            sensitive=True,
        )
        self.token = self.kub(
            "exec",
            "deployment/desk-api",
            "-c",
            "api",
            "--",
            "cat",
            path,
            sensitive=True,
        )
        self.kub("exec", "deployment/desk-api", "-c", "api", "--", "rm", path)
        with self.endpoint("service/desk-api") as base:
            seats = self.api(base, "seats")["items"]
            check(
                len(seats) == 3 and all(s["mode"] == "replay" for s in seats),
                "not a fresh replay fixture",
            )
            seat = seats[0]
            self.seat = seat["id"]
            self.pause_revision = seat["control_revision"]
            self.pause(base, True)
            self.task = "Kubernetes file receipt"
            self.payload = {"seat_id": self.seat, "title": self.task, "input": {}}
            self.request_id = uuid.uuid4().hex
            self.task_id = self.api(base, "tasks", self.payload, key=self.request_id)["id"]
            self.content = b"OpenEmployee synthetic receipt\n" + secrets.token_hex(8).encode()
            self.artifact = self.api(
                base,
                "artifacts?task=" + self.task_id + "&label=receipt.txt",
                self.content,
            )["id"]
            self.verify_state(base)
        self.verify_service(1)
        print("Verified replay fixture, paused seat, idempotent request and private artifact")

    def api(self, base, path, body=None, *, key=None, raw=False, timeout=30):
        data = body if isinstance(body, bytes) else None if body is None else json.dumps(body).encode()
        headers = {
            "Authorization": "Bearer " + self.token,
            "Idempotency-Key": key or uuid.uuid4().hex,
            "Content-Type": "application/octet-stream" if isinstance(body, bytes) else "application/json",
        }
        req = request.Request(base + "/api/v1/" + path, data=data, headers=headers)
        with request.build_opener(request.ProxyHandler({})).open(req, timeout=timeout) as response:
            content = response.read()
            return content if raw else json.loads(content) if content else None

    def pause(self, base, paused):
        return self.api(
            base,
            "seats/" + self.seat + "/pause",
            {"paused": paused, "expected_revision": self.pause_revision},
        )

    def verify_pause(self, response):
        seat = next((s for s in response["items"] if s["id"] == self.seat), None)
        check(
            seat is not None and seat["paused"] and seat["control_revision"] > self.pause_revision,
            "seat resumed or control revision lost",
        )

    def verify_state(self, base):
        self.verify_pause(self.api(base, "seats"))
        try:
            self.pause(base, False)
        except error.HTTPError as exc:
            if exc.code != 409:
                raise
        else:
            raise RuntimeError("stale resume succeeded")
        same = self.api(base, "tasks", self.payload, key=self.request_id)
        check(same["id"] == self.task_id, "duplicate task")
        detail = self.api(base, "tasks/" + self.task_id)["task"]
        check(
            detail["seat_id"] == self.seat and detail["state"] == "queued" and detail["title"] == self.task,
            "paused task changed",
        )
        actual = self.api(base, "artifacts/" + self.artifact, raw=True)
        check(actual == self.content, "original private file changed")

    def volume_ids(self):
        claims = json.loads(self.kub("get", "pvc", "-o", "json"))["items"]
        check(
            len(claims) == 2 and all(c["status"]["phase"] == "Bound" for c in claims),
            "expected two bound claims",
        )
        return {c["metadata"]["name"]: c["spec"]["volumeName"] for c in claims}

    def wait_after_database_restart(self, base, rollout_at):
        start = time.monotonic()
        deadline = start + 90
        print(f"First GET /seats started {start - rollout_at:.3f}s after database rollout was observed")
        attempt = 0
        while (remaining := deadline - time.monotonic()) > 0:
            attempt += 1
            sent = time.monotonic()
            try:
                # Leave room to observe SQLx's 30s acquisition timeout as an
                # HTTP response. Do not race it with an identical client timer.
                self.verify_pause(self.api(base, "seats", timeout=min(remaining, 35)))
            except error.HTTPError as exc:
                if exc.code != 503:
                    raise
                result = "HTTP 503"
            except TimeoutError:
                result = "client timeout"
            else:
                result = "success"
            observed = time.monotonic()
            print(
                f"GET /seats #{attempt}: {result}, request {observed - sent:.3f}s, "
                f"since first probe {observed - start:.3f}s, since rollout {observed - rollout_at:.3f}s"
            )
            if observed > deadline:
                break
            if result == "success":
                return
            time.sleep(min(1, deadline - observed))
        raise RuntimeError("no successful GET /seats observed within the 90s probe window")

    def read_each_api(self, count, *, database_rollout_at=None):
        check(self.volume_ids() == self.volumes, "unexpected storage replacement")
        names = [
            p["metadata"]["name"]
            for p in self.active_pods()
            if p["metadata"]["labels"].get("app.kubernetes.io/component") == "api"
        ]
        check(len(names) == count, "unexpected API count")
        for name in names:
            with self.endpoint("pod/" + name) as base:
                if database_rollout_at is not None:
                    self.wait_after_database_restart(base, database_rollout_at)
                self.verify_state(base)
        print("State verified directly on", len(names), "API replica(s)")
        self.verify_service(count)

    def service_route(self, count):
        service = json.loads(self.kub("get", "service/desk-api", "-o", "json"))
        slices = json.loads(self.kub(
            "get", "endpointslice", "-l", "kubernetes.io/service-name=desk-api", "-o", "json"
        ))["items"]
        ip = checked_service_ip(service, slices, self.active_pods(), count)
        return service["metadata"]["uid"], ip

    def verify_service(self, count):
        # kubectl port-forward chooses a pod and bypasses the Service dataplane.
        route = self.service_route(count)

        def get(host, path, auth=""):
            # Debian runtime images include Bash but do not require curl. HTTP/1.0
            # avoids chunked encoding; request bytes (including auth) go via stdin.
            response = self.kub(
                "exec", "-i", "deployment/desk-executor", "-c", "executor", "--",
                "timeout", "15", "bash", "-ec",
                'exec 3<>/dev/tcp/"$1"/8080; cat >&3; cat <&3', "probe", host,
                payload=f"GET {path} HTTP/1.0\r\nHost: desk-api\r\n{auth}Connection: close\r\n\r\n",
                sensitive=True, timeout=30,
            )
            headers, _, body = response.partition("\n\n")
            check(headers.startswith(("HTTP/1.0 200 ", "HTTP/1.1 200 ")), "API Service read failed")
            return json.loads(body)

        started = time.monotonic()
        check(get("desk-api", "/readyz") == {"ready": True}, "API not ready through Service DNS")
        ready = time.monotonic()
        # DNS readiness can block during a rollout. Confirm the address still
        # belongs to this same Service before sending the fixture session.
        check(self.service_route(count) == route, "API Service changed during readiness")
        _, ip = route
        sent = time.monotonic()
        result = get(ip, "/api/v1/tasks/" + self.task_id, f"Authorization: Bearer {self.token}\r\n")
        task = result["task"]
        check(
            task["id"] == self.task_id and task["seat_id"] == self.seat and task["state"] == "queued",
            "API Service returned different work",
        )
        print(
            f"Executor reached Service DNS in {ready - started:.3f}s; "
            f"authorized ClusterIP read verified the paused assignment in {time.monotonic() - sent:.3f}s"
        )

    def replace(self, deploy):
        before = {
            p["metadata"]["uid"]
            for p in self.active_pods()
            if p["metadata"]["name"].startswith(deploy + "-")
        }
        check(before, "no active pod")
        self.kub("rollout", "restart", "deployment/" + deploy)
        self.status(deploy)
        rollout_at = time.monotonic()
        current = {p["metadata"]["uid"] for p in self.active_pods()}
        check(not before.intersection(current), "deployment retained previous pod")
        print("Replaced", deploy)
        return rollout_at

    def mounted_files(self):
        # Check actual permissions and the read-only executor mount, not just YAML.
        for component in ("api", "executor"):
            mode = self.kub(
                "exec",
                "deployment/desk-" + component,
                "-c",
                component,
                "--",
                "stat",
                "-c",
                "%a %u %g %s",
                "/secrets/credential-key",
            )
            check(mode in ("400 999 999 32", "600 999 999 32"), "bad staged key")
            self.kub(
                "exec",
                "deployment/desk-" + component,
                "-c",
                component,
                "--",
                "sh",
                "-ec",
                "test ! -e /var/run/secrets/kubernetes.io/serviceaccount/token; "
                "test " + ("" if component == "api" else "! ") + "-w /var/lib/openemployee/artifacts",
            )

    def history(self):
        return json.loads(command([*self.h, "history", "desk", "--output", "json"]))

    def baseline(self):
        live = self.history()[-1]
        check(live["status"] == "deployed", "no deployed release to recover")
        return live["revision"], command([*self.h, "get", "manifest", "desk"])

    def check_failed_upgrade(self):
        revision, manifest = self.baseline()
        bad = "absent-" + secrets.token_hex(10)
        args = [
            *self.h,
            "upgrade",
            "desk",
            str(CHART),
            "--reuse-values",
            "--set-string",
            "image.tag=" + bad,
            "--atomic",
            "--timeout",
            "75s",
        ]
        result = subprocess.run(args, text=True, capture_output=True, timeout=240)
        check(result.returncode != 0, "invalid image unexpectedly rolled out")
        events = json.loads(
            self.kub("get", "events", "--field-selector", "reason=ErrImageNeverPull", "-o", "json")
        )
        check(
            any(bad in event.get("message", "") for event in events["items"]),
            "missing offline pull failure",
        )
        history = self.history()
        print("Revision status:", [h["status"] for h in history])
        check(
            [(h["revision"], h["status"]) for h in history[-2:]]
            == [(revision + 1, "failed"), (revision + 2, "deployed")]
            and self.baseline() == (revision + 2, manifest),
            "automatic rollback failed",
        )
        self.verify_pods()
        self.mounted_files()
        self.read_each_api(1)
        print("Recovered after failed offline image rollout")

    def check_rollbacks(self):
        revision, manifest = self.baseline()
        self.install(expanded=True)
        self.verify_pods(expanded=True)
        self.mounted_files()
        self.read_each_api(2)
        command([*self.h, "rollback", "desk", str(revision), "--wait", "--timeout", "180s"])
        check(self.baseline() == (revision + 2, manifest), "manual rollback restored a different release")
        self.verify_pods()
        self.mounted_files()
        self.read_each_api(1)
        print("Rolled back to settings from revision", revision)
        self.check_failed_upgrade()

    def migrations(self):
        rows = json.loads(self.sql(
            "SELECT json_agg(json_build_array(version, CASE WHEN success THEN encode(checksum, 'hex') "
            "END) ORDER BY version) FROM _sqlx_migrations"
        ))
        check(rows and all(digest for _, digest in rows), "missing or failed database migration")
        return rows

    def drain(self):
        # Helm can finish a scale-down while terminating containers still run.
        command([
            *self.h, "upgrade", "desk", str(CHART), "--reuse-values",
            "--set", "apiReplicas=0,executorReplicas=0", "--wait", "--timeout", "180s",
        ])
        deadline = time.monotonic() + 120
        while self.kub("get", "pod", "-l", "app.kubernetes.io/instance=desk", "-o", "name"):
            check(time.monotonic() < deadline, "previous application pods did not drain")
            time.sleep(1)
        check(self.volume_ids() == self.volumes, "drain replaced storage")
        print("Previous API and executor pods drained")

    def exercise(self):
        self.initialize()
        if self.args.upgrade_from:
            self.install(hold_api=True)
        self.install()
        self.verify_pods()
        self.mounted_files()
        self.volumes = self.volume_ids()
        initial = self.migrations()
        print("Current schema:", initial[-1][0])
        self.seed()
        if self.args.upgrade_from:
            # Keep rollbacks in the same-image run. An older binary might
            # not understand the upgraded schema or restored authority.
            self.drain()
            self.image = self.args.image
            self.install()
            self.verify_pods()
            self.mounted_files()
            self.read_each_api(1)
            current = self.migrations()
            check(
                len(current) > len(initial) and current[:len(initial)] == initial,
                "expected a forward migration retaining all previous checksums",
            )
            print("Migrated schema:", initial[-1][0], "to", current[-1][0])
            return
        rollout_at = self.replace("fixture-db")
        self.read_each_api(1, database_rollout_at=rollout_at)
        self.replace("desk-api")
        self.replace("desk-executor")
        self.verify_pods()
        self.read_each_api(1)
        self.check_rollbacks()
        check(self.migrations() == initial, "database migration checksums changed across rollback")

    def run(self):
        print("Fixture namespace:", self.namespace)
        self.kub("create", "namespace", self.namespace)
        try:
            self.exercise()
        except Exception:
            print(self.kub("get", "pods,pvc,deployment"))
            raise
        finally:
            self.kub("delete", "namespace", self.namespace, "--timeout=180s", "--wait=true")
            print("Deleted", self.namespace)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--kubeconfig", required=True, type=Path)
    p.add_argument("--cluster", required=True)
    p.add_argument("--image", required=True)
    p.add_argument("--upgrade-from", help="Run a forward schema upgrade instead of same-version rollback")
    p.add_argument("--database-image", required=True)
    for option in ("--image", "--database-image", "--upgrade-from"):
        p.add_argument(option + "-digest", help=f"Trusted sha256:... for {option} when using a local tag")
    p.add_argument("--helm", default="helm")
    p.add_argument("--kubectl", default="kubectl")
    try:
        lab = Lab(p.parse_args())
    except RuntimeError as exc:
        p.error(str(exc))
    lab.run()
