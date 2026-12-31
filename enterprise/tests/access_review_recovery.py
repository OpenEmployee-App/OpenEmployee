"""Recover a real named review and its two audit destinations on loopback only."""

import argparse
import http.server
import json
import secrets
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack, contextmanager
from datetime import datetime
from pathlib import Path
from urllib.parse import urlsplit
from uuid import UUID, uuid4

from playwright.sync_api import sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from activity_recovery import cli, sql
from fixture_api import database, empty_database
from passkeys import https
from supervision import fixture
from departure_recovery import Local
from group_request_recovery import GroupReview
from upgrade_review import Requester

ROOT = Path(__file__).resolve().parents[2]
REVIEWS = "enterprise/access-reviews"
AUDIT = "enterprise/audit"
RETENTION = AUDIT + "/retention"
FORMATS = ("https", "splunk-hec")


class Desk(Local):
    def credential(self, *command):
        with tempfile.TemporaryDirectory(dir=self.args.directory) as tmp:
            result = Path(tmp) / "credential"
            cli(self.args, self.env, *command, "--token-file", result)
            assert result.stat().st_mode & 0o777 == 0o600
            return result.read_text().strip()


@contextmanager
def receiver(token):
    """Validate both wire formats without writing request bytes or headers."""
    packets = {name: [] for name in FORMATS}

    class Receive(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            name = self.path.removeprefix("/")
            hec = name == "splunk-hec"
            auth = ("Splunk " if hec else "Bearer ") + token
            assert name in FORMATS and self.headers["Authorization"] == auth
            raw = self.rfile.read(int(self.headers["Content-Length"]))
            assert b"PRIVATE" not in raw and token.encode() not in raw
            payload = json.loads(raw)
            key = self.headers["Idempotency-Key"]
            event = payload["event"]["record"] if hec else payload["event"]
            assert set(event) == {
                "seq",
                "event_id",
                "stream_epoch",
                "actor_id",
                "task_id",
                "event",
                "at",
            }
            expected = {"id": key, "event": event}
            if hec:
                expected = {
                    "source": "openemployee",
                    "sourcetype": "openemployee:audit",
                    "time": int(datetime.fromisoformat(event["at"]).timestamp()),
                    "event": {"event_id": key, "record": event},
                }
            assert payload == expected
            packets[name].append((key, event))
            self.send_response(200 if hec else 204)
            self.end_headers()
            if hec:
                self.wfile.write(b'{"code":0}')

    with http.server.HTTPServer(("127.0.0.1", 0), Receive) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", packets
        finally:
            server.shutdown()
            thread.join()


class Destinations:
    def __init__(self, site, root, endpoint, packets, token):
        self.packets = packets
        self.ids = {}
        self.first = int(
            site.sql("SELECT max(seq) FROM history WHERE event='access_review.opened'")
        )
        self.initial = site.sql(
            "SELECT initial_epoch FROM oe_audit_retention WHERE singleton"
        )
        path = root / "receiver"
        path.write_text(token)
        path.chmod(0o600)
        for name in FORMATS:
            value = site.cli(
                "audit",
                "configure",
                "--format",
                name,
                "--endpoint",
                endpoint + "/" + name,
                "--first-seq",
                str(self.first),
                "--token-file",
                path,
            )
            self.ids[name] = str(UUID(value))
        path.unlink()

    def send_one(self, site, name, row):
        destination = self.ids[name]
        before = len(self.packets[name])
        site.cli("audit", "deliver", destination, "--once")
        assert len(self.packets[name]) == before + 1
        key, event = self.packets[name][-1]
        prefix = destination + ":"
        if row["stream_epoch"] != self.initial:
            prefix += row["stream_epoch"] + ":"
        assert key == prefix + str(row["seq"])
        assert datetime.fromisoformat(event["at"]) == datetime.fromisoformat(row["at"])
        assert event == dict(row, at=event["at"])

    def receipts(self, site):
        return site.sql(
            "SELECT destination,seq,attempts,delivered_at FROM oe_audit_deliveries "
            "ORDER BY destination,seq"
        )

    def checkpoint(self, site, initial):
        # Preserve different receipt prefixes and leave both receivers backlogged.
        for count, name in enumerate(FORMATS, 1):
            assert len(initial) > count
            for row in initial[:count]:
                self.send_one(site, name, row)
        self.accepted = self.receipts(site)
        assert len(self.accepted.splitlines()) == sum(map(len, self.packets.values()))

    def withheld(self, site):
        assert self.receipts(site) == self.accepted
        counts = {name: len(rows) for name, rows in self.packets.items()}
        for destination in self.ids.values():
            result = subprocess.run(
                [site.args.binary, "audit", "deliver", destination, "--once"],
                env=site.env,
                capture_output=True,
                timeout=120,
            )
            assert (
                result.returncode
                and b"audit retention review required after restore" in result.stderr
            )
        assert counts == {name: len(rows) for name, rows in self.packets.items()}
        assert self.receipts(site) == self.accepted

    def deliver(self, site, records):
        for name, destination in self.ids.items():

            def health():
                return json.loads(site.cli("audit", "health", destination))

            count = len(self.packets[name])
            prior = health()
            assert prior["delivered"] == count
            assert prior["backlog"] == len(records) - count
            assert (
                prior["cursor"]
                == prior["complete_through"]
                == records[count - 1]["seq"]
            )
            assert prior["first_pending"] == records[count]["seq"]
            for row in records[count:]:
                self.send_one(site, name, row)
            site.cli("audit", "deliver", destination, "--once")
            assert len(self.packets[name]) == len(records)
            state = health()
            assert state["cursor"] == state["complete_through"] == records[-1]["seq"]
            assert state["gaps"] == state["backlog"] == state["unavailable"] == 0
            assert state["delivered"] == len(records)
            print(
                f"PASS: {name} resumed after {count} accepted; {len(records)} records, no missing or extra receipts."
            )

    def records(self, site):
        return json.loads(
            site.sql(f"""
            SELECT json_agg(json_build_object(
              'seq',h.seq,'event_id',e.event_id,'stream_epoch',e.stream_epoch,
              'actor_id',h.actor_id,'task_id',h.task_id,'event',h.event,
              'at',to_char(h.at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
            ) ORDER BY h.seq)
            FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
            WHERE h.seq>={self.first} AND e.retired_at IS NULL
              AND e.task_id IS NOT DISTINCT FROM h.task_id
        """)
        )


def prepare(site, browser, origin):
    org = site.api("enterprise/license")["organization_id"]
    assert site.api("enterprise/license", {"key": fixture(org)})["state"] == "active"
    owner = site.api("session")["id"]
    subject = site.person("Grant holder")
    reviewer = site.person("Independent reviewer")
    reader = Requester(site, browser, reviewer, origin=origin, local_tls=True)
    role = str(uuid4())
    site.api(
        f"local/roles/{role}",
        {
            "expected_revision": 0,
            "label": "PRIVATE assignment",
            "enabled": True,
            "people": [subject],
            "permissions": ["create_teams"],
            "groups": [],
        },
        method="PUT",
    )
    site.api("teams", {"label": "Before review"}, actor=site.login(subject))
    request = {
        "grant": {"role_id": role, "revision": 1, "subject_id": subject},
        "reviewer_id": reviewer,
        "purpose": "PRIVATE scope",
        "reference": "PRIVATE-case",
        "review_minutes": 8,
        "limit_minutes": 90,
    }
    opened = site.api(REVIEWS, request, status=201)["id"]
    group = (
        GroupReview(site, subject, reader, reviewer)
        if site.args.group_requests
        else None
    )
    offers = reader.request(REVIEWS + "/mine")["items"]
    assert [item["id"] for item in offers] == (
        [group.pending, opened] if group else [opened]
    )
    if group:
        assert offers[0]["kind"] == "group_request"
        assert offers[0]["member_count"] == 1
        assert not {"roster", "members", "excluded_reviewers"}.intersection(offers[0])
    assert site.api(RETENTION)["policy"]["review_required"] is False
    return owner, reader, request, opened, group


def verify(site, browser, origin, prior, source_token, destinations):
    owner, old_reader, request, previous, group = prior
    reviewer = request["reviewer_id"]
    role = request["grant"]["role_id"]
    actor = site.login(request["grant"]["subject_id"])
    site.api("session", actor=source_token, status=401)
    old_reader.request("session", status=401)
    old_reader.page.close()
    reader = Requester(site, browser, reviewer, origin=origin, local_tls=True)
    assert reader.request(REVIEWS + "/mine")["items"] == []
    reader.request(AUDIT, status=403)
    site.api(AUDIT, actor=actor, status=403)
    status, _, raw = site.request(
        site.api_port, "/api/v1/" + AUDIT, {"Authorization": "Bearer " + site.token}
    )
    assert status == 409 and not raw
    policy = site.api(RETENTION)["policy"]
    assert policy["review_required"] is True
    decision = {"decision": "suspend", "reference": "PRIVATE-review"}
    old_path = f"{REVIEWS}/{previous}/decision"
    reader.request(old_path, decision, status=409)
    # Restore fences both the old review and the role appointment. Use the
    # latest revision here so only the audit hold explains this refusal.
    inventory = site.api(REVIEWS)
    (current,) = (g for g in inventory["grants"] if g["id"] == role)
    assert current["subject_id"] == request["grant"]["subject_id"]
    revision = current["revision"]
    assert revision == request["grant"]["revision"] + 1
    refreshed = dict(request, grant=dict(request["grant"], revision=revision))
    site.api(REVIEWS, refreshed, status=409)
    if group:
        group.held(site, reader, inventory)
    destinations.withheld(site)
    print(
        "PASS: sessions invalidated, reviewer re-enrolled, old appointment refused, export and both senders withheld."
    )

    reconcile = {
        "revision": policy["revision"],
        "change": {"action": "reconcile", "reference": "PRIVATE-restore"},
    }
    site.api(RETENTION, reconcile, actor=actor, status=403)
    site.api(RETENTION, dict(reconcile, revision=policy["revision"] - 1), status=409)
    assert site.api(RETENTION, reconcile)["revision"] == policy["revision"] + 1
    site.api(RETENTION, reconcile, status=409)
    reader.request(old_path, decision, status=409)
    site.api(REVIEWS, request, status=409)
    if group:
        group.recovered(site, reader, actor)
    site.api("teams", {"label": "Still entitled"}, actor=actor)
    new = site.api(REVIEWS, refreshed, status=201)["id"]
    assert new != previous
    reader.request(f"{REVIEWS}/{new}/decision", decision, status=204)
    site.api("teams", {"label": "After suspension"}, actor=actor, status=403)
    assert (
        site.sql(
            f"SELECT NOT enabled AND revision={revision + 1} FROM local_roles WHERE id='{role}'"
        )
        == "t"
    )
    exported = site.api(AUDIT + "?limit=1000")
    records = destinations.records(site)
    by_seq = {row["seq"]: row for row in exported}
    assert records[-1]["event"] == "admin.audit_exported"
    assert records[-1]["seq"] not in by_seq
    for row in records[:-1]:
        sent = by_seq[row["seq"]]
        assert set(sent) == set(row) | {"recorded_at", "class"}
        assert datetime.fromisoformat(sent["at"]) == datetime.fromisoformat(row["at"])
        assert all(sent[k] == v for k, v in row.items() if k != "at")
    epoch = site.sql("SELECT stream_epoch FROM oe_audit_retention WHERE singleton")
    assert epoch != destinations.initial
    reviews = [
        (row["actor_id"], row["event"], row["stream_epoch"])
        for row in records
        if row["event"].startswith("access_review.")
        or row["event"]
        in (
            "admin.audit_export_withheld",
            "admin.audit_exported",
            "audit.restore_reconciled",
        )
    ]
    if group:
        group.check_audit(reviews, owner, destinations.initial, epoch)
        reviews = [
            row for row in reviews if not row[1].startswith("access_review.group_")
        ]
    assert reviews == [
        (owner, "access_review.opened", destinations.initial),
        (reviewer, "access_review.inspected", destinations.initial),
        (owner, "admin.audit_export_withheld", epoch),
        (reviewer, "access_review.decision_denied", epoch),
        (owner, "access_review.open_denied", epoch),
        (owner, "audit.restore_reconciled", epoch),
        (reviewer, "access_review.decision_denied", epoch),
        (owner, "access_review.open_denied", epoch),
        (owner, "access_review.opened", epoch),
        (reviewer, "access_review.suspended", epoch),
        (owner, "admin.audit_exported", epoch),
    ]
    print(
        "PASS: fresh approval required after reconciliation; old and new audit IDs match the journal."
    )
    destinations.deliver(site, records)


def check(args):
    with ExitStack() as stack:
        root = Path(
            stack.enter_context(tempfile.TemporaryDirectory(dir=args.directory))
        )
        source, token = stack.enter_context(database(args, fixture=True))
        target = stack.enter_context(empty_database(args))
        for env, name in ((source, "old"), (target, "restored")):
            env["OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT"] = "true"
            env["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / name)
            env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = str(root / (name + ".key"))
        cli(args, source, "generate-credential-key", root / "old.key")
        secret = secrets.token_urlsafe(32)
        endpoint, packets = stack.enter_context(receiver(secret))
        pw = stack.enter_context(sync_playwright())
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-gpu",
                "--disable-background-networking",
                "--no-proxy-server",
                "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
            ],
        )
        stack.callback(browser.close)
        with https(args, source) as (_, peer, origin, completed):
            original = Desk(args, source, peer, token)
            prior = prepare(original, browser, origin)
            assert ("/api/v1/local/passkeys/login/finish", 1) in completed
            destinations = Destinations(original, root, endpoint, packets, secret)
            initial = destinations.records(original)
            destinations.checkpoint(original, initial)
        snapshot = root / "snapshot"
        cli(args, source, "backup", snapshot)
        cli(args, target, "restore", snapshot)
        assert (root / "restored.key").read_bytes() == (root / "old.key").read_bytes()
        assert (
            sql(args, target, "SELECT count(*) FROM sessions WHERE revoked_at IS NULL")
            == "0"
        )
        assert sql(args, target, "SELECT bool_and(paused) FROM seats") == "t"
        assert (
            sql(args, target, "SELECT bool_and(suspended) FROM local_passkey_accounts")
            == "t"
        )
        print(
            "PASS: CLI backup and restore into a new database; operator key restored, seats paused, sign-ins fenced."
        )
        recovery = root / "operator"
        cli(
            args,
            target,
            "recovery-session",
            "--administrator",
            prior[0],
            "--token-file",
            recovery,
        )
        with https(args, target, port=urlsplit(origin).port) as (
            _,
            peer,
            same_origin,
            completed,
        ):
            assert same_origin == origin
            restored = Desk(args, target, peer, recovery.read_text().strip())
            assert destinations.records(restored)[: len(initial)] == initial
            verify(restored, browser, origin, prior, token, destinations)
            assert ("/api/v1/local/passkeys/login/finish", 1) in completed
        assert destinations.records(original) == initial
        assert destinations.receipts(original) == destinations.accepted


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--browser", type=Path, required=True)
    parser.add_argument("--postgres", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument(
        "--group-requests",
        action="store_true",
        help="Restore a pending local requester grant together with a completed group review and a direct role.",
    )
    options = parser.parse_args()
    if (
        not __debug__
        or not options.directory.is_dir()
        or options.directory.resolve().is_relative_to(ROOT)
    ):
        parser.error(
            "Use existing private scratch storage outside the checkout and run without optimization."
        )
    check(options)
