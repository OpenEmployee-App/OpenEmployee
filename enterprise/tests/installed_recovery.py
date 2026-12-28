"""Upgrade and restore disposable Enterprise packages without live services."""

import argparse
import hashlib
import io
import json
import os
import re
import secrets
import subprocess
import sys
import tarfile
import tempfile
import time
from base64 import urlsafe_b64encode
from contextlib import ExitStack, contextmanager
from copy import copy
from datetime import UTC, datetime, timedelta
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlsplit
from uuid import UUID, uuid4

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ed25519, padding, rsa

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from employee_upgrade import FixtureSite
from preview_upgrade import Stack as PreviewStack, docker, offline

KID = "oe-restore-fixture"
LICENSE = "enterprise/license"
RETENTION = "enterprise/audit/retention"
ROLLOUTS = "enterprise/rollouts"
OIDC = "/api/v1/enterprise/oidc/"


def b64(data):
    return urlsafe_b64encode(data).decode().rstrip("=")


def encoded(value):
    return b64(json.dumps(value, separators=(",", ":")).encode())


def fixture_signer():
    # Publicly reproducible test material. Never install this verifier for distribution.
    seed = hashlib.sha256(b"OpenEmployee test-only installed recovery v1").digest()
    return ed25519.Ed25519PrivateKey.from_private_bytes(seed)


def test_key():
    return b64(
        fixture_signer()
        .public_key()
        .public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    )


class Installed:
    def __init__(self, bundle, digest, revision):
        self.path = bundle.resolve()
        self.images = offline.verify(self.path, digest)
        manifest = json.loads((self.path / "manifest.json").read_text())
        notices = offline.notice_files(manifest["licenses"], manifest["version"])
        assert "ENTERPRISE-LICENSE" in notices, "Expected an official Enterprise package"
        self.inventory = json.loads((self.path / "database-migrations.json").read_text())
        self.compose = self.path / "compose.json"
        services = json.loads(self.compose.read_text())["services"]
        self.image = services["api"]["image"]
        assert offline.image_id(self.image) == self.images["runtime"]
        assert offline.image_id(services["db"]["image"]) == self.images["database"]
        labels = json.loads(
            docker("image", "inspect", "--format", "{{json .Config.Labels}}", self.image)
        )
        assert labels["io.openemployee.acceptance-only"] == "true"
        assert labels["org.opencontainers.image.revision"] == revision
        assert labels["org.opencontainers.image.licenses"] == manifest["licenses"]
        print(
            "Private Enterprise fixture:",
            revision,
            self.images["runtime"],
            "through schema",
            self.inventory[-1]["version"],
        )


class Terms:
    def __init__(self, site):
        initial = site.api(LICENSE)
        assert initial["state"] == "unlicensed"
        self.org = initial["organization_id"]
        self.series = str(uuid4())

    def term(self, revision, *, start=-30, end=900):
        now = datetime.now(UTC)
        header = encoded({"alg": "EdDSA", "typ": "openemployee-license+jws", "kid": KID})
        body = encoded(
            {
                "version": 1,
                "iss": "sourcehat",
                "aud": "openemployee-enterprise",
                "organization_id": self.org,
                "license_id": self.series,
                "revision": revision,
                "grant": "enterprise",
                "valid_from": (now + timedelta(seconds=start)).isoformat(),
                "valid_until": (now + timedelta(seconds=end)).isoformat(),
            }
        )
        message = header + "." + body
        return {"key": message + "." + b64(fixture_signer().sign(message.encode()))}


class Stack(PreviewStack):
    def install(self, bundle):
        # Read the API on its internal bridge. Leave both verified bundles intact.
        spec = json.loads(bundle.compose.read_bytes())
        for service in spec["services"].values():
            service.pop("ports", None)
        local = copy(bundle)
        local.compose = self.override.with_name("internal-compose.json")
        local.compose.write_text(json.dumps(spec))
        db = super().install(local)
        for cid in self.compose("ps", "-q").decode().splitlines():
            assert not json.loads(docker("inspect", "--format", "{{json .HostConfig.PortBindings}}", cid))
        print("Internal Compose network, no published ports.")
        return db


class Company(FixtureSite):
    def start(self):
        super().start()
        migrations = self.stack.bundle.inventory
        print(f"{self.db}: checked {len(migrations)} migrations through {migrations[-1]['version']}.")

    def capture(self, name):
        # The previous API container will be replaced. Keep the backup and
        # its operator key in memory, never in the evidence directory.
        self.backup(name)
        return self.stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-cf", "-", name)

    def restore(self, path, archive=None):
        if archive is not None:
            self.stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=archive)
        super().restore(path)

    def command(self, *args, expected_failure=False):
        opts = ["-e", "DATABASE_URL"]
        if self.db != "openemployee":
            opts.extend(["-e", "OPENEMPLOYEE_CREDENTIAL_KEY_FILE=/tmp/" + self.db + ".key"])
        try:
            raw = self.stack.compose("exec", "-T", *opts, "api", "openemployee", *args, database=self.db)
        except RuntimeError:
            if expected_failure:
                return
            raise
        assert not expected_failure, "command unexpectedly succeeded"
        return raw.decode().strip()

    def put(self, name, data):
        with io.BytesIO() as content:
            with tarfile.open(mode="w", fileobj=content) as tar:
                info = tarfile.TarInfo(name)
                info.size, info.mode = len(data), 0o600
                tar.addfile(info, io.BytesIO(data))
            self.stack.compose(
                "exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=content.getvalue()
            )
        return "/tmp/" + name

    def change(self, revision, action, status=200, **kwargs):
        return self.api(
            RETENTION, {"revision": revision, "change": {"action": action, **kwargs}}, status=status
        )

    def stage(self, change):
        staged = self.api(ROLLOUTS, {"minutes": 60, "changes": [change]}, status=201)
        return staged["signoff"]["id"]

    def apply(self, approval):
        path = f"/api/v1/{ROLLOUTS}/{approval}/apply"
        return self.request(
            self.api_port, path, {"Authorization": "Bearer " + self.token}, method="POST"
        )[0]


# One disposable receiver in the application's isolated network namespace.
# Only the controller of this test has the short-lived fixture material.
SERVICE = """
from base64 import urlsafe_b64encode
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json, os
from urllib.parse import parse_qs
job = json.loads(os.environ["OE_TEST_SERVICE"])
class Local(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass
    def respond(self, status, data=None):
        content = json.dumps(data).encode() if data is not None else b""
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)
    def do_GET(self):
        assert self.path == "/keys"
        self.respond(200, job["keys"])
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/token":
            form = parse_qs(raw.decode())
            assert form["code"] == ["company-fixture"] and form["client_id"] == ["installed-desk"]
            challenge = urlsafe_b64encode(sha256(form["code_verifier"][0].encode()).digest()).decode().rstrip("=")
            assert challenge == job["challenge"]
            self.respond(200, {"id_token":job["signed"]})
        else:
            assert self.path == "/audit"
            assert self.headers["Authorization"] == "Bearer " + job["receiver"]
            event = json.loads(raw)
            assert event["id"] == self.headers["Idempotency-Key"]
            print(json.dumps([event["id"],event["event"]["seq"]]), flush=True)
            self.respond(job["status"])
with HTTPServer(("127.0.0.1",18992),Local) as http:
    http.timeout=35
    print("ready",flush=True)
    for _ in range(2 if "keys" in job else 1):
        http.handle_request()
"""


@contextmanager
def receiver(site, **job):
    api = site.stack.compose("ps", "-q", "api").decode().strip()
    name = "oe-check-ee-" + secrets.token_hex(6)
    args = [
        "docker",
        "run",
        "--rm",
        "--pull",
        "never",
        "--name",
        name,
        "--log-driver",
        "none",
        "--network",
        "container:" + api,
        "--memory",
        "96m",
        "--cpus",
        "0.25",
        "--read-only",
        "--user",
        "65534",
        "--security-opt",
        "no-new-privileges",
        "--cap-drop",
        "ALL",
        "-e",
        "OE_TEST_SERVICE",
        site.stack.receiver_image,
        "python",
        "-B",
        "-u",
        "-c",
        SERVICE,
    ]
    with subprocess.Popen(
        args,
        env=dict(os.environ, OE_TEST_SERVICE=json.dumps(job)),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    ) as child:
        try:
            assert child.stdout.readline().strip() == "ready", "fixture service unavailable"
            yield child
            # docker run --rm may wait for filesystem cleanup after the
            # one-shot receiver replied. Its own request timeout is 35 s.
            assert child.wait(timeout=180) == 0
        finally:
            if child.poll() is None:
                subprocess.run(
                    ["docker", "rm", "-f", name],
                    check=False,
                    capture_output=True,
                    timeout=20,
                )


def configure_identity(site, employee):
    provider = "http://127.0.0.1:18992"
    config = {
        "issuer": provider + "/example",
        "client_id": "installed-desk",
        "authorization_endpoint": provider + "/signin",
        "token_endpoint": provider + "/token",
        "jwks_url": provider + "/keys",
        "redirect_uri": "https://desk.example.test" + OIDC + "callback",
    }
    path = site.put("oidc.json", json.dumps(config).encode())
    base = ["oidc", "--recovery-token-file", "/tmp/openemployee.session"]
    site.command(*base, "configure", path)
    site.command(*base, "bind", "verified-employee", employee)


def begin_login(site):
    code, headers, _ = site.request(site.api_port, OIDC + "login")
    assert code == 303
    return (parse_qs(urlsplit(headers["Location"]).query), headers["Set-Cookie"].split(";")[0])


def signed_identity(params, issuer, *, subject="verified-employee", audience="installed-desk"):
    def integer(n):
        return b64(n.to_bytes((n.bit_length() + 7) // 8, "big"))

    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    public = key.public_key().public_numbers()
    keys = {
        "keys": [
            {
                "kty": "RSA",
                "alg": "RS256",
                "use": "sig",
                "kid": "fixture",
                "n": integer(public.n),
                "e": integer(public.e),
            }
        ]
    }
    now = int(time.time())
    claims = {
        "sub": subject,
        "iss": issuer,
        "aud": audience,
        "iat": now,
        "exp": now + 120,
        "nonce": params["nonce"][0],
    }
    value = encoded({"kid": "fixture", "alg": "RS256"}) + "." + encoded(claims)
    signed = value + "." + b64(key.sign(value.encode(), padding.PKCS1v15(), hashes.SHA256()))
    return keys, signed


def login(site, finish=True):
    params, cookie = begin_login(site)
    keys, signed = signed_identity(params, "http://127.0.0.1:18992/example")
    with receiver(site, keys=keys, signed=signed, challenge=params["code_challenge"][0]):
        query = urlencode({"state": params["state"][0], "code": "company-fixture"})
        code, headers, _ = site.request(site.api_port, OIDC + "callback?" + query, {"Cookie": cookie})
        assert code == 303, ("provider callback", code)
    if not finish:
        return None
    (ticket,) = [
        v.split(";")[0] for v in headers.get_all("Set-Cookie") if v.startswith("__Host-oe-oidc-handoff=")
    ]
    code, _, raw = site.request(
        site.api_port,
        OIDC + "complete",
        {"Cookie": ticket, "X-OpenEmployee-Login": "complete"},
        method="POST",
    )
    assert code == 200, ("complete login", code)
    return json.loads(raw)["token"]


def upgrade(site, bundle, first_db, team, change, previous_term_bound, previous_signoff):
    """Use a real previous-release login, then replace the API on the same database."""
    previous = team.session
    if previous_term_bound:
        # A same-term upgrade is distinct from restoring a backup. Carry the
        # predecessor's actual approval through both recovery and expiry.
        before = site.api(f"{ROLLOUTS}/{previous_signoff}")
        assert not before["review_required"] and before["signoff"]["applied_at"] is None
        assert before["seats"][0]["current_digest"] == change["expected_digest"]
        assert site.api("session", actor=previous)["id"] == team.employee
    retained = site.snapshot()
    assert site.stack.install(bundle) == first_db
    site.start()
    assert site.snapshot() == retained
    assert site.api(LICENSE)["state"] == "active"
    if previous_term_bound:
        assert site.api("session", actor=previous)["id"] == team.employee
        site.api("seats", actor=previous, status=200)
        assert site.api(f"{ROLLOUTS}/{previous_signoff}") == before
        print("Upgrade: valid same-term provider login and unapplied release approval retained.")
    else:
        site.api("session", actor=previous, status=401)
        site.api("seats", actor=previous, status=401)
        assert site.apply(previous_signoff) == 409
        assert site.api(f"{ROLLOUTS}/{previous_signoff}")["review_required"]
        print("Upgrade: legacy provider login and pending signoff rejected.")
    rollout_status(site, change)
    team.session = login(site)
    assert site.api("session", actor=team.session)["id"] == team.employee
    login(site, finish=False)
    begin_login(site)
    print("Upgrade: local recovery preserved. Fresh OIDC sign-in succeeded.")
    return previous, previous_signoff if previous_term_bound else site.stage(change)


def release_change(site):
    item = next(row for row in site.api("seats")["items"] if row["role"] == "customer-success")
    digest = item["role_digest"]
    pack = site.api("roles/" + item["role"] + "/" + digest)
    pack["mission"] += " Check delivery reports before closing the period."
    target = site.api("roles", pack)["digest"]
    assert target != digest
    return {"seat": item["id"], "expected_digest": digest, "digest": target}


def core_denies(site, change):
    site.api(
        "seats/" + change["seat"] + "/role",
        {"expected_digest": change["expected_digest"], "digest": change["digest"]},
        status=409,
    )


def rollout_status(site, change):
    item = next(row for row in site.api("seats")["items"] if row["id"] == change["seat"])
    assert item["role_digest"] == change["expected_digest"]


def confirm_release(site, change, previous):
    rollout_status(site, change)
    detail = site.api(f"{ROLLOUTS}/{previous}")
    assert detail["review_required"] and detail["signoff"]["applied_at"] is None
    row = next(r for r in site.api(ROLLOUTS)["items"] if r["id"] == previous)
    assert row["review_required"]
    fresh = site.stage(change)
    assert fresh != previous and site.apply(fresh) == 204
    detail = site.api(f"{ROLLOUTS}/{fresh}")
    assert detail["signoff"]["applied_at"] and not detail["review_required"]
    assert detail["seats"][0]["current_digest"] == change["digest"]
    assert site.api(f"{ROLLOUTS}/{previous}")["signoff"]["applied_at"] is None


class Evidence:
    def __init__(self, site):
        self.receiver = secrets.token_hex(20)
        path = site.put("receiver", self.receiver.encode())
        self.destination = str(
            UUID(
                site.command(
                    "audit",
                    "configure",
                    "--endpoint",
                    "http://127.0.0.1:18992/audit",
                    "--format",
                    "https",
                    "--token-file",
                    path,
                )
            )
        )
        first = self.send(site, 204)
        self.retry = self.send(site, 429)
        assert first[1] < self.retry[1]
        self.marker = first[1]
        status = self.health(site)
        assert status["cursor"] == self.marker and status["delivered"] == 1
        assert status["first_pending"] == self.retry[1] and status["last_result"] == "throttled"
        site.change(0, "policy", reference="RET-123", identity_days=30, work_days=365)
        self.hold = site.change(
            1, "hold", reference="CASE-123", first_seq=self.marker, last_seq=self.marker
        )["result"]["hold"]
        self.review = site.change(2, "review", hold=self.hold)["result"]["review"]
        self.ledger = self.snapshot(site)
        self.epoch = site.sql("SELECT stream_epoch FROM oe_audit_retention;")
        print(
            "Audit: accepted one event, retained a throttled retry, placed a hold and reviewed release."
        )

    def send(self, site, status):
        with receiver(site, receiver=self.receiver, status=status) as child:
            site.command("audit", "deliver", self.destination, "--once")
            return json.loads(child.stdout.readline())

    def health(self, site):
        return json.loads(site.command("audit", "health", self.destination))

    def snapshot(self, site):
        return site.sql("""SELECT to_jsonb(d) FROM oe_audit_deliveries d ORDER BY seq;
            SELECT id,reference,first_seq,last_seq,placed_by,released_at FROM oe_audit_holds ORDER BY id;""")


class Directory:
    def __init__(self, site):
        site.command("scim-token", "--token-file", "/tmp/scim-fixture")
        self.operator = (
            site.stack.compose("exec", "-T", "api", "cat", "/tmp/scim-fixture").decode().strip()
        )
        user = site.api(
            "scim/v2/Users",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "externalId": "synthetic-employee",
                "userName": "employee@example.test",
            },
            actor=self.operator,
            status=201,
        )
        self.employee = str(UUID(user["id"]))
        group = site.api(
            "scim/v2/Groups",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
                "externalId": "synthetic-group",
                "displayName": "Contributors",
                "members": [{"value": self.employee, "type": "User"}],
            },
            actor=self.operator,
            status=201,
        )
        self.seat = next(row["id"] for row in site.api("seats")["items"] if row["role"] == "billing")
        self.route = f"enterprise/seats/{self.seat}/request-groups/" + group["id"]
        self.group_path = "scim/v2/Groups/" + group["id"]
        self.body = {"seat_id": self.seat, "title": "Review delivery", "input": {}}
        self.local = site.api("employees", {"label": "Separate manual grant"})["id"]
        site.api(
            f"seats/{self.seat}/requesters", {"employee_id": self.local, "allowed": True}, status=204
        )
        self.recheck(site)
        configure_identity(site, self.employee)
        self.session = login(site)
        assert site.api("session", actor=self.session)["id"] == self.employee
        assignment = site.api("tasks", self.body, actor=self.session, status=202)
        self.task = assignment["id"]
        self.promise = site.api(
            "commitments",
            {
                "task_id": self.task,
                "outcome": "Check the receipt",
                "due_at": (datetime.now(UTC) + timedelta(days=2)).isoformat(),
            },
        )
        login(site, finish=False)
        begin_login(site)
        assert (
            site.sql("SELECT count(*) FROM oe_oidc_challenges; SELECT count(*) FROM oe_oidc_handoffs;")
            == "1\n1"
        )
        print(
            "Identity: SCIM group and local requester active. Signed OIDC took one task. "
            "A separate challenge and a handoff remain pending at backup."
        )

    def recheck(self, site):
        site.api(self.route, method="PUT", status=204)

    def request(self, site, person, allowed):
        login = site.api(f"employees/{person}/session", {})["token"]
        site.api("tasks", self.body, actor=login, status=202 if allowed else 403)


def roster(site):
    return site.sql("SELECT id, team_id, principal_id, role, role_digest FROM seats ORDER BY id;")


def check_paused(site):
    assert site.sql("SELECT count(*) > 0 AND bool_and(paused) FROM seats;") == "t", (
        "Every restored worker must stay paused, including standby seats"
    )


def check_restored_access(site, expected_roster):
    # Compare the roster at backup time, before issuing any new recovery session.
    assert expected_roster and roster(site) == expected_roster, "Restored seat identities or roles changed"
    check_paused(site)
    assert (
        site.sql("""SELECT count(*) FROM leases;
        SELECT count(*) FROM sessions WHERE revoked_at IS NULL; SELECT count(*) FROM oe_oidc_challenges;
        SELECT count(*) FROM oe_oidc_handoffs;""")
        == "0\n0\n0\n0"
    )


def check_recovery(source, restored, team, evidence, before, revision, signoff, failures,
                   *, archive=None, original_session=None, expected_roster=None):
    restored.restore("institution-before" if archive is not None else "institution", archive)
    assert restored.snapshot() == before
    check_restored_access(restored, roster(source) if expected_roster is None else expected_roster)
    admin = str(UUID(restored.sql("SELECT id FROM principals WHERE kind='admin';")))
    restored.session(admin)
    restored.api("session", actor=source.token, status=401)
    restored.api("session", actor=team.session, status=401)
    if original_session is not None:
        restored.api("session", actor=original_session, status=401)
    assert restored.api(LICENSE)["effective"]["revision"] == 1
    assert json.loads(restored.cli("fixture-executor", "--once")) == "idle"
    assert team.promise in restored.api("commitments")["items"]
    core_denies(restored, revision)
    team.request(restored, team.employee, False)
    team.request(restored, team.local, True)
    assert evidence.snapshot(restored) == evidence.ledger
    health = evidence.health(restored)
    assert health["cursor"] == evidence.marker and health["delivered"] == 1
    assert health["first_pending"] == evidence.retry[1]
    state = restored.api(RETENTION)
    assert state["summary"]["held"] == 1 and state["policy"]["review_required"]
    assert state["policy"]["reference"] == "RET-123" and state["policy"]["identity_days"] == 30
    assert restored.sql("SELECT stream_epoch FROM oe_audit_retention;") != evidence.epoch
    restored.api("enterprise/audit", status=409)
    restored.change(3, "review", hold=evidence.hold, status=409)
    restored.command("audit", "deliver", evidence.destination, "--once", expected_failure=True)
    assert evidence.snapshot(restored) == evidence.ledger
    restored.change(3, "reconcile", reference="RESTORE-123")
    restored.change(
        4, "release", hold=evidence.hold, review=evidence.review, reference="STALE-123", status=409
    )
    assert restored.api("enterprise/audit")
    assert restored.api(RETENTION)["summary"]["held"] == 1
    print(
        "Restore: paused, sessions and pending logins ended, local recovery available, stored policy "
        "and hold retained. Export and delivery required reconciliation."
    )
    observation = restored.apply(signoff)
    print("Apply pre-backup rollout after recovery:", observation)
    if observation != 409:
        failures.append("pre-backup release signoff")
    else:
        confirm_release(restored, revision, signoff)
        check_paused(restored)
    # Wait for the original 15-second receiver retry, never rewrite the queue.
    deadline = time.monotonic() + 25
    while evidence.health(restored)["delayed"]:
        assert time.monotonic() < deadline
        time.sleep(0.5)
    assert evidence.send(restored, 204) == evidence.retry
    assert evidence.health(restored)["delivered"] == 2
    # A rejected old review must not leave the recovered operator stuck.
    current = restored.change(4, "review", hold=evidence.hold)["result"]["review"]
    assert current != evidence.review
    restored.change(4, "release", hold=evidence.hold, review=current, reference="RECHECK-123")
    assert restored.api(RETENTION)["summary"]["held"] == 0
    assert source.api(RETENTION)["summary"]["held"] == 1
    assert evidence.snapshot(source) == evidence.ledger
    print(
        "Retry: original event ID accepted with the restored operator key. "
        "Fresh review released the restored hold only. Source checkpoint unchanged."
    )


def wait_state(site, expected, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        status = site.api(LICENSE)
        if status["state"] == expected:
            return status
        time.sleep(0.25)
    raise TimeoutError("expected signed transition did not occur")


def check_renewal(site, terms, team, evidence, change, signoff, legacy_login, failures, *, media=None):
    from installed_departures import patch

    # Capture a real, unmodified membership and its tag from the upgraded
    # service. Simulate the directory queue resuming only after renewal.
    queued = site.api(team.group_path, actor=team.operator)
    assert queued["members"] == [{"type": "User", "value": team.employee}]
    # The admin starts from an intact term, then receives a shorter correction.
    assert site.api(LICENSE, terms.term(2, end=6))["effective"]["revision"] == 2
    next_term = terms.term(3, start=18)
    pending = site.api(LICENSE, next_term)
    assert pending["pending"]["revision"] == 3 and pending["effective"]["revision"] == 2
    wait_state(site, "expired")
    assert site.apply(signoff) == 402
    site.api("enterprise/supervision", status=402)
    site.api(RETENTION, status=402)
    site.api("scim/v2/Users", actor=team.operator, status=403)
    assert site.request(site.api_port, OIDC + "login")[0] == 402
    site.api("seats", actor=team.session, status=401)
    if media:
        path = f"knowledge/citations/{media.old}/media"
        site.api(path, actor=team.session, status=401)
        site.api(path, actor=media.revoked, status=404)
        assert site.api(path, actor=media.read)["coverage"]["truncated"] is None
        print("Expiry: OIDC lost access; local reader kept the legacy citation and former reader was denied.")
    # The official image also rejects existing SSO sessions on ordinary Core
    # endpoints, including rows issued by the pre-fix binary.
    old_session_info = site.request(
        site.api_port, "/api/v1/session", {"Authorization": "Bearer " + team.session}
    )[0]
    print("OIDC session-profile endpoint after shortened license expired:", old_session_info)
    if old_session_info != 401:
        failures.append("OIDC session after shortened term")
    legacy_info = site.request(
        site.api_port, "/api/v1/session", {"Authorization": "Bearer " + legacy_login}
    )[0]
    print("pre-upgrade OIDC token on Core endpoint:", legacy_info)
    if legacy_info != 401:
        failures.append("legacy OIDC session after correction")
    site.command("audit", "deliver", evidence.destination, "--once", expected_failure=True)
    core_denies(site, change)
    team.request(site, team.employee, False)
    team.request(site, team.local, True)
    assert evidence.snapshot(site) == evidence.ledger
    assert wait_state(site, "active")["effective"]["revision"] == 3
    if old_session_info == 401:
        site.api("session", actor=team.session, status=401)
        assert (
            site.request(site.api_port, "/api/v1/session", {"Authorization": "Bearer " + legacy_login})[
                0
            ]
            == 401
        )
        assert (
            site.sql("""SELECT count(*) FROM oe_oidc_handoffs WHERE expires_at>clock_timestamp();
            SELECT count(*) FROM oe_oidc_challenges WHERE expires_at>clock_timestamp();""")
            == "0\n0"
        )
        assert (
            site.sql("""SELECT count(*) FROM oe_enterprise_identity_sessions
            WHERE valid_until>clock_timestamp() AND license_revision<3""")
            == "0"
        )
    site.change(
        2, "release", hold=evidence.hold, review=evidence.review, reference="STALE-123", status=409
    )
    patch(site, team.operator, team.group_path, queued["meta"]["version"], "members", queued["members"], 412)
    team.request(site, team.employee, False)
    team.request(site, team.local, True)
    fresh = site.api(team.group_path, actor=team.operator)
    assert fresh["members"] == queued["members"] and fresh["meta"]["version"] != queued["meta"]["version"]
    patch(site, team.operator, team.group_path, fresh["meta"]["version"], "members", fresh["members"])
    team.request(site, team.employee, True)
    renewed_login = login(site)
    assert site.api("session", actor=renewed_login)["id"] == team.employee
    if media:
        site.api(path, actor=team.session, status=401)
        assert site.api(path, actor=renewed_login) == site.api(path, actor=media.read)
    future = site.api(LICENSE, terms.term(4, start=180, end=3600))
    assert future["effective"]["revision"] == 3 and future["pending"]["revision"] == 4
    assert site.api("session", actor=renewed_login)["id"] == team.employee
    assert site.api(RETENTION)["summary"]["held"] == 1
    status = site.apply(signoff)
    print("Apply prior-term release after renewal:", status)
    if status != 409:
        failures.append("prior-term release signoff")
    else:
        confirm_release(site, change, signoff)
    print(
        "Renewal: local grant survived, queued SCIM replacement returned 412, fresh full snapshot restored access."
    )


def check(args):
    original = Installed(args.previous, args.previous_digest, args.previous_revision)
    bundle = Installed(args.bundle, args.digest, args.revision)
    assert original.images["database"] == bundle.images["database"]
    assert bundle.inventory[: len(original.inventory)] == original.inventory
    if args.employee_departure:
        assert original.inventory[-1]["version"] == 136 and bundle.inventory[-1]["version"] >= 140
    if args.media_fixture_image:
        from media_upgrade import Recordings, Work, vectors

        assert original.inventory[-1]["version"] == 151 and bundle.inventory[-1]["version"] == 152
        assert bundle.inventory[:-1] == original.inventory
        for package in original, bundle:
            assert json.loads((package.path / "manifest.json").read_text())["version"] == 23
            verifier = json.loads(docker("run", "--rm", "--pull=never", "--network=none",
                                         "--read-only", "--cap-drop=ALL", package.image, "license", "verifier"))
            public = fixture_signer().public_key().public_bytes(
                serialization.Encoding.Raw, serialization.PublicFormat.Raw
            )
            assert verifier["entitlement_key_id"] == KID
            assert verifier["entitlement_public_key_sha256"] == hashlib.sha256(public).hexdigest()
        print("Both installed verifier fingerprints match the disposable recovery fixture.")
    failures = []
    with tempfile.TemporaryDirectory(dir=args.scratch) as tmp, ExitStack() as cleanup:
        stack = Stack(original, Path(tmp))
        if args.media_fixture_image:
            stack.env["OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT"] = "true"
        stack.receiver_image = docker("image", "inspect", "--format", "{{.Id}}", args.python_image)
        cleanup.callback(stack.close)
        first_db = stack.install(original)
        site = Company(stack)
        site.start()
        media = None
        if args.media_fixture_image:
            work = Work(site)
        else:
            reports = json.loads(site.cli("demo"))
            assert len(reports) == 3 and all(
                len(row["receipts"]) == 1 and row["receipts"][0]["verified"] for row in reports
            )
            site.session()
        terms = Terms(site)
        # Leave room for both real imports on a busy offline host. The
        # deliberately shortened expiry below still runs on the real clock.
        term = terms.term(1, end=3600 if args.employee_departure or args.media_fixture_image else 900)
        initial = site.api(LICENSE, term)
        assert initial["state"] == "active" and initial["effective"]["revision"] == 1
        site.api(
            "enterprise/policy",
            {
                "expected_revision": 0,
                "rules": {"require_release_signoff": True, "deny_capabilities": ["workspace.preview"]},
            },
        )
        change = release_change(site)
        core_denies(site, change)
        team = Directory(site)
        if args.media_fixture_image:
            with vectors(stack, args.media_fixture_image, [["audio"] * 6, ["audio"] * 6]):
                media = Recordings(site, work.admin, publisher=(team.employee, team.session))
        lifecycle = None
        if args.employee_departure:
            from installed_departures import Departures

            lifecycle = Departures(site, team)
        previous_signoff = site.stage(change)
        if args.both_backups:
            evidence = Evidence(site)
            earlier, earlier_roster = site.snapshot(), roster(site)
            archive = site.capture("institution-before")
            print("Captured predecessor backup with a pending signoff, commitment, audit retry and hold.")
        started = time.monotonic()
        legacy_login, signoff = upgrade(
            site, bundle, first_db, team, change, args.previous_term_bound, previous_signoff
        )
        if lifecycle:
            lifecycle.check(site, restored=False)
        if media:
            # The directory fixture deliberately left an unrelated task queued.
            work.check(site, poll=False)
            media.check(site, upgraded=False)
            print(f"Upgrade through checked identity, work and media reads in {time.monotonic() - started:.1f}s.")
            writer = copy(site)
            writer.token = team.session
            with vectors(stack, args.media_fixture_image, [["image"] * 3, ["text"]]):
                media.upgrade(writer)
            media.check(site, upgraded=True)
        if args.both_backups:
            assert evidence.snapshot(site) == evidence.ledger
            # A distinct post-upgrade assignment makes a swapped backup fail.
            later = site.api("tasks", dict(team.body, title="After the upgrade"), actor=team.session, status=202)
            assert later["id"] != team.task
        else:
            evidence = Evidence(site)
        saved, saved_roster = site.snapshot(), roster(site)
        site.backup("institution")
        if args.both_backups:
            assert earlier != saved
            prior = Company(stack, 1)
            started = time.monotonic()
            check_recovery(site, prior, team, evidence, earlier, change, signoff, failures,
                           archive=archive, original_session=legacy_login, expected_roster=earlier_roster)
            if lifecycle:
                lifecycle.check(prior, restored=True)
            if media:
                work.check(prior)
                media.check_restore(prior, upgraded=False)
                print(f"Before restore through checked reads and audit retry in {time.monotonic() - started:.1f}s.")
            assert site.snapshot() == saved and roster(site) == saved_roster
            print("Pre-upgrade backup recovered independently. Source still has the later assignment.")
        current = Company(stack, 2)
        started = time.monotonic()
        check_recovery(site, current, team, evidence, saved, change, signoff, failures,
                       original_session=legacy_login, expected_roster=saved_roster)
        if lifecycle:
            lifecycle.check(current, restored=True)
        if media:
            work.check(current)
            media.check_restore(current, upgraded=True)
            print(f"After restore through checked reads and audit retry in {time.monotonic() - started:.1f}s.")
        assert site.snapshot() == saved and roster(site) == saved_roster
        assert site.api("session", actor=team.session)["id"] == team.employee
        print("Upgraded backup recovered independently. Original source still active.")
        check_renewal(site, terms, team, evidence, change, signoff, legacy_login, failures, media=media)
        if media:
            work.check(site, poll=False)
            media.check(site, upgraded=True)
    assert not failures, failures


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--previous", type=Path)
    cli.add_argument("--previous-digest")
    cli.add_argument("--previous-revision")
    cli.add_argument(
        "--employee-departure",
        action="store_true",
        help="Exercise directory reactivation on schema 136, upgrade to 140+ and reset both restored directories.",
    )
    cli.add_argument(
        "--both-backups",
        action="store_true",
        help="Restore the previous term-bound backup and the upgraded company into separate fresh databases.",
    )
    cli.add_argument(
        "--previous-term-bound",
        action="store_true",
        help="Expect an earlier build with sign-ins and approvals bound to the same signed term. "
        "Without this flag the exercise requires an unbound legacy predecessor.",
    )
    cli.add_argument("--bundle", type=Path)
    cli.add_argument("--digest")
    cli.add_argument("--revision")
    cli.add_argument("--scratch", type=Path)
    cli.add_argument("--python-image", default="python:3.12-slim-bookworm")
    cli.add_argument("--media-fixture-image", help="Also check schema 151 to 152 with a local Python 3 image ID.")
    cli.add_argument("--public-key", action="store_true")
    args = cli.parse_args()
    if args.media_fixture_image and (
        not re.fullmatch(r"sha256:[a-f0-9]{64}", args.media_fixture_image)
        or not args.both_backups or args.employee_departure
    ):
        cli.error("Use a full local media image ID with --both-backups, without --employee-departure.")
    if args.both_backups and not args.previous_term_bound:
        cli.error("--both-backups requires --previous-term-bound")
    if args.employee_departure and not args.both_backups:
        cli.error("--employee-departure requires --both-backups")
    if args.public_key:
        print(test_key())
    elif not __debug__ or not all(
        [
            args.previous,
            args.previous_digest,
            args.previous_revision,
            args.bundle,
            args.digest,
            args.revision,
            args.scratch,
        ]
    ):
        cli.error("provide bundle, digest, revision and scratch directory; keep assertions enabled")
    else:
        check(args)
