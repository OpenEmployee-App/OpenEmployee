"""Upgrade a populated v23 Community installation from schema 151 and restore both archives.

Use two trusted, preloaded acceptance bundles and a local Python image ID.
Only synthetic inputs are created. The API, reader and database use a new
Compose project. Each restored database gets an independent artifact root.
"""

import argparse
from base64 import b64encode
from contextlib import contextmanager, ExitStack
from copy import copy
from datetime import UTC, datetime, timedelta
import hashlib
import json
from pathlib import Path
import re
import tempfile
import time
from uuid import UUID

from employee_upgrade import Installed, Lab, uid
from media_fixture import generate
from preview_upgrade import Bundle, docker


@contextmanager
def vectors(stack, image, expected):
    """Run deterministic vectors on loopback, sharing only the isolated API network."""
    api = stack.compose("ps", "-q", "api").decode().strip()
    script = Path(__file__).with_name("media_fixture.py").read_text()
    container = docker("run", "-d", "--pull=never", "--read-only", "--cap-drop=ALL",
                       "--security-opt=no-new-privileges", "--user", "65534:65534",
                       "--memory=256m", "--cpus=1", "--network=container:" + api,
                       "--name", stack.project + "-vectors", "--entrypoint", "/usr/bin/python3",
                       image, "-B", "-c", script)
    try:
        deadline = time.monotonic() + 30
        while docker("logs", container) != "ready":
            if time.monotonic() > deadline:
                raise TimeoutError("Fixture vector service did not start")
            time.sleep(.25)
        yield
        batches = [json.loads(row) for row in docker("logs", container).splitlines()[1:]]
        assert batches == expected
        print("Synthetic processor batches:", ", ".join(f"{len(b)} {b[0]}" for b in batches))
    finally:
        docker("rm", "-f", container)


def step(site):
    return json.loads(site.cli("fixture-executor", "--once"))


def citation(key):
    return "knowledge/citations/" + key + "/media"


class Work:
    def __init__(self, site):
        report = json.loads(site.cli("demo", "--cycle"))
        assert len(report["proofs"]) == 5 and all(p["receipts"][0]["verified"] for p in report["proofs"])
        assert not report["live_apps_tested"] and not report["whole_job_qualification"]
        site.session()
        site.check_activity()
        self.admin_token = site.token
        self.admin = str(UUID(site.sql("SELECT id FROM principals WHERE kind='admin'")))
        seat = str(UUID(site.sql("SELECT id FROM seats WHERE role='billing'")))
        # Two individually approved requests. The resource already exists when the
        # second write is attempted. Identical field values do not prove its effect.
        attempts = []
        for expected in ("verified", "reconciliation"):
            self.task = site.api("tasks", {
                "seat_id": seat, "title": "Record the shipment status",
                "input": {"resource": "demo/billing/shipment", "field": "status",
                          "value": "confirmed", "expected_revision": 0},
            }, status=202)["id"]
            if expected == "reconciliation":
                self.promise = site.api("commitments", {
                    "task_id": self.task, "outcome": "Obtain independent shipping confirmation",
                    "due_at": (datetime.now(UTC) + timedelta(days=2)).isoformat(),
                })
            assert step(site) == {"awaiting_approval": {"task_id": self.task}}
            review = site.api("tasks/" + self.task)["review"]
            site.api("proposals/" + review["id"] + "/approve", {"digest": review["digest"]}, status=204)
            result = step(site)[expected]
            assert result["task_id"] == self.task
            attempts.append(str(UUID(result["attempt_id"])))
        self.first, self.uncertain = attempts
        self.contents = b"Shipment 245: confirm with dispatch.\n"
        code, _, data = site.request(site.api_port, "/api/v1/artifacts?task=" + self.task + "&label=Dispatch.txt",
                                     {"Authorization": "Bearer " + site.token,
                                      "Content-Type": "application/octet-stream"}, self.contents, "POST")
        assert code == 201
        self.file = "artifacts/" + str(UUID(json.loads(data)["id"]))
        published = site.api(self.file + "/publish", {"audience": "team"})
        assert published["sha256"] == hashlib.sha256(self.contents).hexdigest()
        self.snapshot = self.check(site)
        print("Work snapshot SHA-256:", hashlib.sha256(self.snapshot.encode()).hexdigest())
        print("Six verified effects; an overlapping request needs reconciliation. "
              "Published bytes and the shipping commitment are present.")

    def check(self, site, *, poll=True):
        site.check_activity()
        assert self.promise in site.api("commitments")["items"]
        assert site.api(f"attempts/{self.uncertain}/reconcile", {}) == {"verified": False}
        if poll:
            assert step(site) == "idle"
        assert site.sql(f"""SELECT count(*) FROM receipts WHERE verified;
            SELECT revision FROM fixture_records WHERE resource='demo/billing/shipment'
                AND value='confirmed' AND last_attempt='{self.first}';
            SELECT count(*) FROM attempts WHERE resource='demo/billing/shipment';
            SELECT count(*) FROM attempts a JOIN proposals p ON p.id=a.proposal_id
              JOIN tasks t ON t.id=p.task_id LEFT JOIN receipts r ON r.attempt_id=a.id
              WHERE a.id='{self.uncertain}' AND a.outcome='uncertain' AND p.state='uncertain'
                AND t.id='{self.task}' AND t.state='needs_reconciliation' AND r.attempt_id IS NULL;
            """) == "6\n1\n2\n1"
        status, _, data = site.request(site.api_port, "/api/v1/" + self.file,
                                       {"Authorization": "Bearer " + site.token})
        assert status == 200 and data == self.contents
        return site.snapshot() + site.sql("""
            SELECT role,digest FROM role_versions ORDER BY role,digest;
            SELECT to_jsonb(f) FROM fixture_records f ORDER BY connection,resource,field;""")


AUDIO = {"kind": "audio", "intervals_ms": [[0, 60000]], "gaps_ms": [], "truncated": True}
LEGACY = {"kind": "audio", "intervals_ms": [[0, 10000], [20000, 60000]],
          "gaps_ms": [[10000, 20000]], "truncated": None}
VIDEO = {"kind": "video", "sample_times_ms": [0, 5000, 10000],
         "soundtrack_indexed": False, "truncated": False}


class Recordings:
    def __init__(self, site, admin, *, publisher=None):
        self.reader = site.person("Field archive reader")
        self.former = site.person("Former reader")
        self.read = site.login(self.reader)
        self.revoked = site.login(self.former)
        self.files = generate(lambda args: site.stack.compose("exec", "-T", "pdf", "ffmpeg", *args))
        site.api("budget", {"daily_ceiling": 100})
        model = site.api("models", {"profile": {
            "label": "Synthetic local vectors", "endpoint": "http://127.0.0.1:18726/fixture",
            "model": "samples", "data": {"scope": "all_authorized"}, "max_call_micros": 2,
        }})["id"]
        self.collection = uid()
        site.api("knowledge/collections", {"id": self.collection, "label": "Field archive"})
        self.root = "knowledge/collections/" + self.collection
        generation = 1
        for person in (self.reader, self.former):
            generation = site.api(f"{self.root}/members/{person}?revision={generation}", {
                "principal_id": person, "can_publish": False, "can_delegate": False,
            }, method="PUT")["generation"]
        self.config = site.api(self.root + "/media", {"settings": {
            "profile_id": model, "dimensions": 2, "model_revision": "coverage-1",
        }}, method="PUT")["configuration"]
        writer = copy(site)
        if publisher:
            person, writer.token = publisher
            generation = site.api(f"{self.root}/members/{person}?revision={generation}", {
                "principal_id": person, "can_publish": True, "can_delegate": False,
            }, method="PUT")["generation"]
        else:
            # Without an identity provider, supply a verified sign-in fact
            # only for the synthetic publishing administrator.
            assert site.sql(f"""UPDATE sessions SET proof_kind='oidc'
                WHERE principal_id='{admin}' AND revoked_at IS NULL RETURNING 1""")
        self.old = self.publish(writer, "field-legacy", 0, None)
        # Remove one indexed clip in the old database. The old publication
        # never stored the source truncation flag, even for a long recording.
        assert site.sql("""DELETE FROM knowledge_media_segments
            WHERE locator->>'start_ms'='10000' RETURNING 1""") == "1"
        self.provenance = site.api(citation(self.old), actor=self.read)
        assert "coverage" not in self.provenance
        assert self.provenance == site.api(citation(self.old), actor=self.revoked)
        site.api(f"{self.root}/members/{self.former}?revision={generation}", method="DELETE")
        site.api(citation(self.old), actor=self.revoked, status=404)
        # Keep a staged review across the upgrade. The original private review
        # still has its truncation flag and needs explicit partial acceptance.
        self.pending = self.stage(writer, "field-recheck", 0)
        assert "coverage" not in self.pending and self.pending["payload"]["truncated"]
        print("Legacy recording published, interval removed, second reader revoked, partial review open.")

    def consent(self):
        return {"configuration": self.config, "request_id": uid(), "process": True, "recording": True}

    def stage(self, site, key, i):
        name, _, contents = self.files[i]
        title, fmt = name.split(".")
        review = site.api(self.root + "/media/reviews", {
            "title": title, "external_id": key, "expected_revision": 0, "consent": self.consent(),
            "file": {"format": fmt, "content_base64": b64encode(contents).decode()},
        })
        assert review["payload"]["source"]["sha256"] == hashlib.sha256(contents).hexdigest()
        return review

    def publish(self, site, key, i, coverage, *, review=None):
        review = review or self.stage(site, key, i)
        assert review.get("coverage") == coverage
        path = "knowledge/media/reviews/" + review["id"] + "/publish"
        approval = {"digest": review["digest"]}
        if review["payload"]["truncated"]:
            site.api(path, approval, status=409)
            approval["accept_partial"] = True
        record = site.api(path, approval)
        assert site.api(path, approval) == record
        object_id = UUID(record["object_id"])
        ids = site.sql(f"""SELECT id FROM knowledge_passages
            WHERE object_id='{object_id}' ORDER BY ordinal""").splitlines()
        assert len(ids) == (6 if i == 0 else 3)
        return str(UUID(ids[0]))

    def upgrade(self, site):
        review, = site.api(self.root + "/media/reviews")
        assert review["id"] == self.pending["id"] and review["digest"] == self.pending["digest"]
        self.audio = self.publish(site, "field-recheck", 0, AUDIO, review=review)
        self.video = self.publish(site, "field-visit", 1, VIDEO)
        self.published = {key: site.api(citation(key), actor=self.read) for key in (self.audio, self.video)}
        result = site.api(self.root + "/media/search", {"consent": self.consent(), "text": "Field notes",
                                                       "limit": 24})
        observed = {hit["hit"]["external_id"]: hit["coverage"] for hit in result["hits"]}
        assert observed == {"field-legacy": LEGACY, "field-recheck": AUDIO, "field-visit": VIDEO}
        print("Partial review retained its digest, required acceptance, and published without reprocessing. "
              "Search distinguished sparse legacy audio, truncated audio and three still frames.")

    def check_restore(self, site, *, upgraded):
        for token in (self.read, self.revoked):
            site.api("seats", actor=token, status=401)
        if not upgraded:
            # Recovery access alone is not a verified source publisher session.
            site.api(self.root + "/media/reviews", status=403)
            site.api("knowledge/media/reviews/" + self.pending["id"] + "/publish",
                     {"digest": self.pending["digest"], "accept_partial": True}, status=403)
        self.check(site, upgraded=upgraded)

    def check(self, site, *, upgraded):
        reader, revoked = site.login(self.reader), site.login(self.former)
        expected = {self.old: LEGACY}
        if upgraded:
            expected.update({self.audio: AUDIO, self.video: VIDEO})
        for key, coverage in expected.items():
            proof = site.api(citation(key), actor=reader)
            assert proof["coverage"] == coverage and not proof["original_retained"]
            if key == self.old:
                assert proof == dict(self.provenance, coverage=LEGACY)
            else:
                assert proof == self.published[key]
                contents = self.files[1 if key == self.video else 0][2]
                assert proof["source_sha256"] == hashlib.sha256(contents).hexdigest()
            site.api(citation(key), actor=revoked, status=404)
        counts = site.sql("""SELECT count(*) FILTER (WHERE source_truncated IS NULL),
            count(*) FILTER (WHERE source_truncated), count(*) FILTER (WHERE NOT source_truncated)
            FROM knowledge_media_segments;
            SELECT count(*) FROM model_calls;
            SELECT count(*) FROM knowledge_media_reviews WHERE publication IS NULL;""")
        assert counts == ("5|6|3\n4\n0" if upgraded else "5|0|0\n2\n1")
        print(f"{site.db}: authorized citations and exact timing matched; former reader denied.")


def recover(site, label, work, media):
    started = time.monotonic()
    site.restore(label)
    assert site.sql("""SELECT bool_and(paused) FROM seats;
        SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
        SELECT count(*) FROM leases;""") == "t\n0\n0"
    site.api("seats", actor=work.admin_token, status=401)
    site.session(work.admin)
    assert work.check(site) == work.snapshot
    media.check_restore(site, upgraded=label == "after")
    print(f"{label} recovered in {time.monotonic() - started:.1f}s through checked reads: "
          "paused, no stale sign-ins or leases, executor idle, unresolved attempt not repeated.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("prior", "candidate"):
        parser.add_argument("--" + field, type=Path, required=True)
        parser.add_argument("--" + field + "-digest", required=True)
    parser.add_argument("--fixture-image", required=True, help="Local image ID with /usr/bin/python3")
    args = parser.parse_args()
    if not __debug__ or not re.fullmatch(r"sha256:[a-f0-9]{64}", args.fixture_image):
        parser.error("Keep assertions enabled and pass the full local fixture image ID.")
    old = Bundle(args.prior, args.prior_digest)
    new = Bundle(args.candidate, args.candidate_digest)
    assert old.images["database"] == new.images["database"] and old.image != new.image
    assert old.inventory[-1]["version"] == 151 and new.inventory[:-1] == old.inventory
    assert new.inventory[-1]["version"] == 152
    with tempfile.TemporaryDirectory() as directory, ExitStack() as cleanup:
        tmp = Path(directory)
        for bundle in (old, new):
            Lab.isolate(bundle, tmp, version=23)
        stack = Lab(old, tmp)
        cleanup.callback(stack.close)
        database = stack.install(old)
        source = Installed(stack)
        source.start()
        work = Work(source)
        with vectors(stack, args.fixture_image, [["audio"] * 6, ["audio"] * 6]):
            media = Recordings(source, work.admin)
        source.backup("before")
        archive = stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-cf", "-", "before")
        started = time.monotonic()
        stack.compose("stop", "--timeout", "10", "api")
        assert stack.install(new) == database
        source.start()
        assert work.check(source) == work.snapshot
        media.check(source, upgraded=False)
        print(f"In-place upgrade through checked reads in {time.monotonic() - started:.1f}s.")
        with vectors(stack, args.fixture_image, [["image"] * 3, ["text"]]):
            media.upgrade(source)
        media.check(source, upgraded=True)
        source.backup("after")
        stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=archive)
        for i, label in enumerate(("before", "after"), start=1):
            recover(Installed(stack, i), label, work, media)
        assert work.check(source) == work.snapshot
        print("PASS: upgraded 151 to 152 in place and independently restored both archives.")


if __name__ == "__main__":
    main()
