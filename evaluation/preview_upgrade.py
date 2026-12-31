"""Exercise a packaged Community upgrade and recover both sides of the preview migration."""

import argparse
from contextlib import ExitStack
from datetime import UTC, datetime, timedelta
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit
from uuid import UUID, uuid4

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "deploy"))
import offline

HOST = "packaged-fixture"
ASSET = "/assets/desk.css"
DRIVER = ["workspace-controller", "--host", HOST, "--provider", "simulated",
          "--warm-seconds", "0", "--capacity", "1", "--once", "--simulation-root"]


def run(command, *, env=None, data=None):
    # The CLI, tar stream and Compose diagnostics can contain synthetic secrets.
    result = subprocess.run(command, env=env, input=data, capture_output=True, timeout=650)
    if result.returncode:
        raise RuntimeError(f"Local command failed (exit {result.returncode}); see last test stage.")
    return result.stdout


def docker(*args):
    return run(["docker", *args]).decode().strip()


class Bundle:
    def __init__(self, path, digest):
        self.path = path.resolve()
        self.images = offline.verify(self.path, digest)
        manifest = json.loads((self.path / "manifest.json").read_text())
        assert manifest["licenses"] == (offline.CORE_TERMS if manifest["version"] >= 16 else offline.LEGACY_CORE)
        self.inventory = json.loads((self.path / "database-migrations.json").read_text())
        self.compose = self.path / "compose.json"
        services = json.loads(self.compose.read_text())["services"]
        self.image = services["api"]["image"]
        assert offline.image_id(self.image) == self.images["runtime"]
        assert offline.image_id(services["db"]["image"]) == self.images["database"]
        self.revision = docker("image", "inspect", "--format",
                               '{{index .Config.Labels "org.opencontainers.image.revision"}}', self.image)
        print(f"Verified Community image {self.images['runtime']} at {self.revision}; "
              f"{len(self.inventory)} migrations through {self.inventory[-1]['version']}")


class Stack:
    """Only a new, isolated Compose project. Use the two bundles' installed CLIs."""
    def __init__(self, current, tmp):
        self.project = "oe-preview-restore-" + secrets.token_hex(6)
        print("Disposable project:", self.project)
        key = tmp / "operator"
        key.write_bytes(os.urandom(32))
        key.chmod(0o600)
        docker("run", "--rm", "--network", "none", "--pull", "never", "--user", "0",
               "-v", str(tmp) + ":/files", "--entrypoint", "/usr/bin/install", current.image,
               "-o", "999", "-g", "999", "-m", "0600", "/files/operator", "/files/key")
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = str(sock.getsockname()[1])
        password = secrets.token_hex(24)
        self.dsn = f"postgres://openemployee:{password}@db/"
        self.env = dict(os.environ, OPENEMPLOYEE_DATABASE_URL=self.dsn + "openemployee",
                        OPENEMPLOYEE_DB_PASSWORD=password, OPENEMPLOYEE_HTTP_PORT=port,
                        OPENEMPLOYEE_CREDENTIAL_KEY_FILE=str(tmp / "key"))
        for name in ["COMPOSE_PROFILES", "DATABASE_URL", "OPENEMPLOYEE_PASSKEY_ORIGIN"]:
            self.env.pop(name, None)
        self.override = tmp / "isolate.json"
        self.override.write_text(json.dumps({"networks": {"default": {"internal": True}},
            "services": {"api": {"cpus": 1.25, "mem_limit": "2g"}, "db": {"cpus": 1, "mem_limit": "1g"}}}))
        self.bundle = current

    def compose(self, *args, database=None, data=None):
        command = ["docker", "compose", "--env-file", os.devnull, "-p", self.project,
                   "-f", str(self.bundle.compose), "-f", str(self.override), *args]
        env = self.env if not database else dict(self.env, DATABASE_URL=self.dsn + database)
        return run(command, env=env, data=data)

    def close(self):
        self.compose("--profile", "*", "down", "--volumes", "--timeout", "8")
        for resource in ["container", "network", "volume"]:
            flag = "-aq" if resource == "container" else "-q"
            assert not docker(resource, "ls", flag, "--filter", "label=com.docker.compose.project=" + self.project)
        print("Removed disposable containers, volumes and network.")

    def install(self, bundle):
        self.bundle = bundle
        self.compose("up", "-d", "--wait", "--no-build", "--pull", "never", "--wait-timeout", "520", "api")
        ids = {}
        for service in ["db", "pdf", "api"]:
            ids[service] = self.compose("ps", "-q", service).decode().strip()
            kind = "database" if service == "db" else "runtime"
            assert docker("inspect", "--format", "{{.Image}}", ids[service]) == bundle.images[kind]
        net, = json.loads(docker("inspect", "--format", "{{json .NetworkSettings.Networks}}",
                                 ids["api"])).values()
        assert docker("network", "inspect", "--format", "{{.Internal}}", net["NetworkID"]) == "true"
        self.ip = net["IPAddress"]
        return ids["db"]


class Site:
    def __init__(self, stack, index=0):
        self.stack = stack
        self.db = ["openemployee", "oe_legacy", "oe_upgraded"][index]
        self.api_port = 8080 + 10 * index
        self.gateway = self.api_port + 1
        self.extra = ["-e", "DATABASE_URL"] if index else []
        self.prefix = ["--credential-key-file", f"/tmp/{self.db}.key"] if index else []
        self.artifacts = f"/tmp/{self.db}.files" if index else "/var/lib/openemployee"
        self.token = None

    def cli(self, *args, detach=False):
        flags = ["-d"] if detach else []
        return self.stack.compose("exec", "-T", *flags, *self.extra, "api", "openemployee",
                                  *self.prefix, *args, database=self.db).decode().strip()

    def sql(self, query):
        return self.stack.compose("exec", "-T", "db", "psql", "-U", "openemployee", "-XAtq",
                                  "-v", "ON_ERROR_STOP=1", "-d", self.db, data=query.encode()).decode().strip()

    def request(self, port, path, headers=None, body=None, method="GET"):
        client = http.client.HTTPConnection(self.stack.ip, port, timeout=35)
        try:
            client.request(method, path, body, headers or {})
            reply = client.getresponse()
            return reply.status, reply.headers, reply.read()
        finally:
            client.close()

    def wait(self, port, path, expected):
        until = time.monotonic() + 120
        while time.monotonic() < until:
            try:
                if self.request(port, path)[0] == expected:
                    return
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(.3)
        raise TimeoutError("Installed endpoint did not become ready")

    def start(self):
        self.wait(self.api_port, "/readyz", 200)
        self.cli("preview-gateway", "--listen", f"0.0.0.0:{self.gateway}", detach=True)
        self.wait(self.gateway, "/", 404)
        inventory = self.sql("""SELECT json_agg(json_build_object('version',version,
            'sha384',CASE WHEN success THEN encode(checksum,'hex') END) ORDER BY version) FROM _sqlx_migrations;""")
        assert json.loads(inventory) == self.stack.bundle.inventory

    def api(self, path, body=None, *, actor=None, status=None, key=None, method=None):
        headers = {"Authorization": "Bearer " + (actor or self.token), "Content-Type": "application/json",
                   "Idempotency-Key": key or str(uuid4())}
        data = json.dumps(body).encode() if body is not None else None
        code, _, content = self.request(self.api_port, "/api/v1/" + path, headers, data,
                                        method or ("POST" if data else "GET"))
        assert (code == status if status else 200 <= code < 300), (path, code)
        return json.loads(content) if content and code < 300 else None

    def sweep(self):
        # The fixture's mounted data volume survives the image replacement.
        # Restores get independent, initially empty simulator directories.
        root = self.artifacts + "/simulated"
        raw = self.cli(*DRIVER, root)
        if not raw:
            return None
        result = json.loads(raw)
        powered = root + "/" + UUID(result["seat_id"]).hex + "/powered"
        if result["action"] == "start":
            marker = self.stack.compose("exec", "-T", "api", "cat", powered)
            assert int(marker) == result["generation"]
        else:
            assert result["action"] == "stop"
            self.stack.compose("exec", "-T", "api", "test", "!", "-e", powered)
        return result["seat_id"], result["action"]

    def session(self, admin=None):
        path = "/tmp/" + self.db + ".session"
        command = ["recovery-session", "--administrator", admin] if admin else ["fixture-session"]
        self.cli(*command, "--token-file", path)
        self.token = self.stack.compose("exec", "-T", "api", "cat", path).decode().strip()
        assert self.token

    def entry(self, service, actor=None, status=200):
        record = self.api(f"preview-services/{service}/launch", {}, actor=actor, status=status)
        if status == 200:
            link = urlsplit(record["url"])
            assert link.scheme == "https" and link.hostname.endswith(".example.test")
            return link.hostname, link.path

    def activate(self, entry, status=303):
        host, path = entry
        code, headers, _ = self.request(self.gateway, path, {"Host": host})
        assert code == status, ("entry", status, code)
        if status == 303:
            cookie = headers["Set-Cookie"]
            assert "Secure" in cookie and "HttpOnly" in cookie
            return host, cookie.split(";")[0]
        assert not headers.get("Set-Cookie")

    def visit(self, visit, status):
        host, cookie = visit
        code, headers, data = self.request(self.gateway, "/", {"Host": host, "Cookie": cookie})
        assert code == status, ("visit", status, code)
        if status == 200:
            asset = self.request(self.api_port, ASSET)
            assert asset[0] == 200 and data and data == asset[2]
            assert "text/css" in headers["Content-Type"] and "no-store" in headers["Cache-Control"]

    def snapshot(self):
        return self.sql("""SELECT to_jsonb(r) FROM receipts r ORDER BY attempt_id;
            SELECT to_jsonb(a) FROM attempts a ORDER BY id;
            SELECT to_jsonb(c) FROM commitments c ORDER BY id;
            SELECT to_jsonb(i) FROM intake i ORDER BY task_id;
            SELECT id,seat_id,requester_id,revision,state,pinned_model,title,input FROM tasks ORDER BY id;""")

    def backup(self, path):
        self.cli("backup", "/tmp/" + path, "--artifact-root", self.artifacts)

    def restore(self, path):
        self.stack.compose("exec", "-T", "db", "createdb", "-U", "openemployee", self.db)
        self.cli("restore", "/tmp/" + path, "--artifact-root", self.artifacts)
        self.cli("serve", "--listen", f"0.0.0.0:{self.api_port}", "--artifact-root", self.artifacts,
                 detach=True)
        self.start()


class Scenario:
    def __init__(self, site):
        self.site = site
        self.reports = json.loads(site.cli("demo"))
        assert len(self.reports) == 3 and all(len(r["receipts"]) == 1 and r["receipts"][0]["verified"]
                                             for r in self.reports)
        site.session()
        self.admin = str(UUID(site.sql("SELECT id FROM principals WHERE kind='admin';")))
        self.seat = str(UUID(site.sql("SELECT id FROM seats WHERE role='billing';")))
        self.other = str(UUID(site.sql("SELECT id FROM seats WHERE role='customer-success';")))
        self.body = {"seat_id": self.seat, "title": "Review delivery evidence",
                     "input": {"resource": "demo/billing/recover", "field": "status", "value": "verified",
                               "expected_revision": 0}}
        self.key = str(uuid4())
        self.task = site.api("tasks", self.body, key=self.key, status=202)["id"]
        self.promise = site.api("commitments", {"task_id": self.task, "outcome": "Confirm delivery",
            "due_at": (datetime.now(UTC) + timedelta(days=1)).isoformat()})
        assert site.sweep() is None
        employee = site.api("employees", {"label": "Departing viewer"})["id"]
        actor = site.api(f"employees/{employee}/session", {})["token"]

        def register(label, seat, person):
            return site.api("preview-services", {"seat": seat, "host": HOST, "label": label,
                "endpoint": "http://127.0.0.1:8080" + ASSET,
                "preview_origin": f"https://{label}.example.test",
                "console_origin": "https://console.example.test", "max_seconds": 3600,
                "viewers": [person]}, status=201)["id"]

        self.retired = site.activate(site.entry(register("gone", self.other, employee), actor))
        self.pending = site.entry(register("gone-pending", self.other, employee), actor)
        site.visit(self.retired, 503)
        person = next(p for p in site.api("local/access")["people"] if p["id"] == employee)
        site.api(f"local/employees/{employee}/departure", {
            "expected_revision": person["local_revision"], "confirm_name": person["name"]}, method="PUT")
        site.visit(self.retired, 404)
        site.activate(self.pending, 404)
        # Isolate the old behavior without depending on queue order.
        assert site.sweep() == (self.other, "start")
        self.service = register("live", self.seat, self.admin)
        self.live = site.activate(site.entry(self.service))
        self.valid = site.entry(register("live-pending", self.seat, self.admin))
        assert site.sweep() is None
        site.visit(self.live, 503)
        assert site.sql("SELECT count(*) FROM workspace_leases WHERE closed_at IS NULL;") == "4"
        self.leases = set(site.sql("SELECT id FROM workspace_leases;").split())
        assert len(self.leases) == 4
        self.work = site.snapshot()
        self.confirm_work(site)
        print("120: a departed viewer woke a computer and blocked an authorized visit. Four open leases. "
              "Three original receipts, one queued task and its commitment recorded.")

    def confirm_work(self, site):
        assert site.snapshot() == self.work
        assert site.api("tasks", self.body, key=self.key, status=202)["id"] == self.task
        assert self.promise in site.api("commitments")["items"]
        for report in self.reports:
            assert site.api("tasks/" + report["task"]["id"])["receipts"] == report["receipts"]
        assert site.sql("SELECT count(*) FROM model_calls;") == "0"

    def check_upgrade(self):
        site = self.site
        self.confirm_work(site)
        site.visit(self.retired, 404)
        site.activate(self.pending, 404)
        assert site.api(f"workspaces/{self.other}/status")["purposes"] == []
        assert site.api(f"workspaces/{self.seat}/status")["purposes"] == ["viewer"]
        assert site.sql("""SELECT count(*) FROM workspace_leases WHERE closed_at IS NULL;
            SELECT count(*) FROM preview_sessions WHERE revoked_at IS NOT NULL
              AND entry_hash IS NULL AND cookie_hash IS NULL;""") == "2\n2"
        site.visit(self.live, 503)
        marker = site.artifacts + "/simulated/" + UUID(self.other).hex + "/powered"
        site.stack.compose("exec", "-T", "api", "test", "-f", marker)
        assert site.sweep() == (self.other, "stop")
        assert site.sweep() == (self.seat, "start") and site.sweep() is None
        site.visit(self.live, 200)
        print("Upgrade: both invalid visits withdrawn. Authorized cookie and unopened entry preserved. "
              "Only the authorized seat woke; the gateway served the packaged asset.")

    def check_restore(self, replica, path):
        replica.restore(path)
        assert replica.snapshot() == self.work
        assert replica.sql("""SELECT count(*) FROM seats WHERE paused;
            SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
            SELECT count(*) FROM workspace_leases WHERE closed_at IS NULL;
            SELECT count(*) FROM preview_sessions WHERE revoked_at IS NULL
              OR entry_hash IS NOT NULL OR cookie_hash IS NOT NULL;""") == "3\n0\n0\n0"
        assert json.loads(replica.cli("fixture-executor", "--once")) == "idle"
        replica.session(self.admin)
        replica.api("seats", actor=self.site.token, status=401)
        self.confirm_work(replica)
        replica.entry(self.service, status=404)
        for visit in [self.retired, self.live]:
            replica.visit(visit, 404)
        for entry in [self.pending, self.valid]:
            replica.activate(entry, 404)

        # A restored simulator must never operate on its source disk. Older
        # packages reconciled remembered power against an empty directory.
        if replica.sql("SELECT to_regclass('workspace_archive_disposals') IS NOT NULL;") == "t":
            assert replica.sql("""SELECT count(*) FROM workspaces
                WHERE state<>'off' OR simulation_disk IS NULL;""") == "0"
        else:
            assert replica.sweep() is None
            assert replica.sweep() == (self.seat if path == "after" else self.other, "stop")
        assert replica.sweep() is None
        seat = next(s for s in replica.api("seats")["items"] if s["id"] == self.seat)
        replica.api(f"seats/{self.seat}/pause",
                    {"paused": False, "expected_revision": seat["control_revision"]}, status=204)
        replica.visit(self.live, 404)
        replica.activate(self.valid, 404)
        assert replica.sweep() is None
        fresh = replica.activate(replica.entry(self.service))
        assert fresh != self.live
        lease = str(UUID(replica.sql("SELECT id FROM current_workspace_leases;")))
        assert lease not in self.leases
        assert replica.sweep() == (self.seat, "start")
        replica.visit(fresh, 200)
        assert replica.sql("SELECT count(*) FROM seats WHERE paused;") == "2"
        self.confirm_work(replica)
        print(path + ": restored paused in a separate database. Old sessions, visits and links unavailable. "
              "One approved resume and fresh lease woke only the intended seat. Work preserved.")


def check(args):
    old = Bundle(args.previous, args.previous_digest)
    new = Bundle(args.candidate, args.digest)
    assert re.fullmatch("[0-9a-f]{40}", args.revision) and new.revision == args.revision
    assert old.images["database"] == new.images["database"] and old.inventory[-1]["version"] == 120
    assert new.inventory[:len(old.inventory)] == old.inventory
    migration = ROOT / "crates/store/migrations/0121_preview_demand.sql"
    assert new.inventory[len(old.inventory)] == {
        "version": 121, "sha384": hashlib.sha384(migration.read_bytes()).hexdigest()}
    with tempfile.TemporaryDirectory(dir=args.scratch) as tmp, ExitStack() as cleanup:
        stack = Stack(old, Path(tmp))
        cleanup.callback(stack.close)
        db = stack.install(old)
        source = Site(stack)
        source.start()
        case = Scenario(source)
        source.backup("before")
        # The old API container goes away. Never write a copy of the
        # snapshot or its operator key to the repository or console.
        archive = stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-cf", "-", "before")
        assert stack.install(new) == db
        source.start()
        case.check_upgrade()
        source.backup("after")
        stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=archive)
        for index, label in enumerate(["before", "after"], 1):
            case.check_restore(Site(stack, index), label)
        case.confirm_work(source)
        source.visit(case.live, 200)
        source.visit(source.activate(case.valid), 200)
        print("Source still serves both valid visits; all three databases retain the same task and commitment.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", required=True, type=Path, help="Installed schema 120 bundle")
    parser.add_argument("--previous-digest", required=True, help="Trusted SHA-256 of its manifest")
    parser.add_argument("--candidate", required=True, type=Path, help="Installed schema 121+ bundle")
    parser.add_argument("--digest", required=True, help="Trusted SHA-256 of candidate manifest")
    parser.add_argument("--revision", required=True, help="Full expected candidate image revision")
    parser.add_argument("--scratch", required=True, type=Path, help="Private temporary directory")
    if not __debug__:
        parser.error("keep Python assertions enabled")
    check(parser.parse_args())
