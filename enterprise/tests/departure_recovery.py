"""Restore a synthetic company with active work and private interview invitations."""

import argparse
from contextlib import ExitStack
from datetime import UTC, datetime, timedelta
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from urllib.parse import urlsplit
from uuid import UUID, uuid4

from installed_recovery import LICENSE, Terms
from directory_order import Ordering
from activity_recovery import cli, sql
from employee_upgrade import FixtureSite, Shift, uid
from fixture_api import database, empty_database, serving


class Local(FixtureSite):
    def __init__(self, args, env, url, token):
        endpoint = urlsplit(url)
        assert endpoint.hostname == "127.0.0.1"
        self.stack = SimpleNamespace(ip=endpoint.hostname)
        self.args, self.env, self.token, self.api_port = args, env, token, endpoint.port

    def sql(self, query):
        return sql(self.args, self.env, query)

    def attest_publisher(self, person):
        super().attest_publisher(person)
        # The installed build also requires the synthetic sign-in to
        # reference the signed test term active when it was created.
        assert self.sql(f"""
            INSERT INTO oe_enterprise_identity_sessions(digest,license_id,license_revision,valid_until)
            SELECT s.digest,e.license_id,e.revision,now()+interval '5 minutes'
            FROM sessions s CROSS JOIN oe_entitlements e
            WHERE s.principal_id='{person}' AND s.revoked_at IS NULL AND s.proof_kind='oidc'
            RETURNING 1
        """) == "1"

    def cli(self, *command):
        return subprocess.check_output(
            [self.args.binary, *command], env=self.env, text=True, timeout=120
        ).strip()


class Work(Shift):
    """Use the existing appointment and independent-ownership fixture on current code."""

    def __init__(self, site):
        self.seat = str(UUID(site.sql("SELECT id FROM seats WHERE role='billing'")))
        self.team = str(UUID(site.sql(f"SELECT team_id FROM seats WHERE id='{self.seat}'")))
        self.staff = site.person("Alex Kim")
        self.peer, self.publisher = site.person("Second reader"), site.person("Publisher")
        self.original, self.peer_token = site.login(self.staff), site.login(self.peer)
        self.group, self.role = uid(), uid()
        self.appoint(site, self.staff, "owner")
        self.members(site, 0)
        self.accepted = self.handoff(site, True)
        self.pending = self.handoff(site, False)
        body = {"seat_id": self.seat, "title": "Review the freight invoice", "input": {
            "resource": "demo/billing/freight", "field": "status", "value": "verified",
            "expected_revision": 0,
        }}
        self.task = str(UUID(site.api("tasks", body, actor=self.original)["id"]))
        self.promise = site.api("commitments", {
            "task_id": self.task, "outcome": "Provide the freight receipt",
            "due_at": (datetime.now(UTC) + timedelta(days=1)).isoformat(),
        })
        assert json.loads(site.cli("fixture-executor", "--once")) == {"awaiting_approval": {"task_id": self.task}}
        proposal = site.api("tasks/" + self.task)["review"]
        self.approval = str(UUID(proposal["id"]))
        site.api(f"proposals/{self.approval}/approve", {"digest": proposal["digest"]}, actor=self.original)
        body["title"] = "Check the shipment date"
        self.running = str(UUID(site.api("tasks", body, actor=self.original)["id"]))
        # Represent a claimed task before dispatch. No executor or provider
        # runs in the background, so the source remains stable during backup.
        self.generation = int(site.sql(f"""
            UPDATE tasks SET state='running' WHERE id='{self.running}';
            WITH claimed AS (UPDATE seats SET generation=generation+1
                WHERE id='{self.seat}' RETURNING id,generation)
            INSERT INTO leases SELECT id,'{self.running}',gen_random_uuid(),generation,
                now()+interval '10 minutes' FROM claimed RETURNING generation;
        """))
        site.close_person(self.staff)
        site.api("seats", actor=self.original, status=401)
        self.hire = site.person("Alex Kim")
        assert self.hire != self.staff
        self.delayed_membership(site, 1)
        self.verify_history(site)
        assert site.sql("SELECT count(*) FROM leases") == "1"

    def delayed_membership(self, site, revision):
        # An obsolete roster names the closed employee. Substituting the
        # enabled namesake must not make the old selection current.
        self.members(site, revision, status=422)
        common = {"label": "Dispatch", "enabled": True, "expected_revision": revision}
        people = [self.peer, self.hire]
        site.api("local/groups/" + self.group, dict(common, members=people, requester_seats=[self.seat]),
                 method="PUT", status=409)
        site.api("local/roles/" + self.role, dict(common, permissions=["create_teams"], groups=[], people=people),
                 method="PUT", status=409)

    def verify_history(self, site):
        assert site.sql(f"""
            SELECT count(*) FROM tasks WHERE id IN ('{self.task}','{self.running}')
                AND requester_id='{self.staff}' AND seat_id='{self.seat}';
            SELECT count(*) FROM approvals WHERE actor_id='{self.staff}'
                AND proposal_id='{self.approval}' AND expires_at<=now();
            SELECT count(*) FROM attempts;
        """) == "2\n1\n0"
        assert self.promise in site.api("commitments")["items"]
        assert self.promise["state"] == "planned" and self.promise["seat_id"] == self.seat

    def check_restored(self, site):
        self.verify_history(site)
        assert site.sql(f"""
            SELECT count(*) FROM leases;
            SELECT count(*) FROM tasks WHERE id IN ('{self.task}','{self.running}') AND state='queued';
            SELECT generation>{self.generation} FROM seats WHERE id='{self.seat}';
        """) == "0\n2\nt"
        assert json.loads(site.cli("fixture-executor", "--once")) == "idle"
        site.api("seats", actor=self.original, status=401)
        self.delayed_membership(site, 2)
        fresh = site.login(self.hire)
        assert not self.can_create(site, fresh)
        for task in [self.task, self.running]:
            site.api("tasks/" + task, actor=fresh, status=404)
        site.api("tasks", {"seat_id": self.seat, "title": "Namesake", "input": {}},
                 actor=fresh, status=403)
        reader = site.login(self.peer)
        assert self.can_create(site, reader)
        for cid, offer, citation, digest in (self.accepted, self.pending):
            accepted = cid == self.accepted[0]
            owner = self.publisher if accepted else site.api("session")["id"]
            state = "accepted" if accepted else "invalidated"
            assert site.sql(f"""
                SELECT count(*) FROM knowledge_ownership_offers o
                JOIN knowledge_collections c ON c.id=o.collection_id
                WHERE o.id='{offer}' AND o.state='{state}' AND o.ended_at IS NOT NULL
                    AND c.owner_id='{owner}' AND c.id='{cid}';
            """) == "1"
            assert site.api("knowledge/citations/" + citation, actor=reader)["digest"] == digest
        print("PASS: original requester, open promise and accepted owner survived; old lease, namesake access, stale roster and pending transfer refused.")


class Interview:
    def __init__(self, site, team):
        book = site.api("onboarding", {
            "team_id": team,
            "brief": {"title": "Freight claims", "inputs": [
                {"kind": "goal", "text": "Prepare carrier exception notes."},
            ]},
        })
        self.path = "enterprise/interviews/" + book["id"]
        self.revision = book["revision"]
        self.roles = []
        for role in ("coauthor", "question_expert"):
            person = site.person("Visiting " + role)
            key = site.login(person)
            invitation = self.invite(site, person, role)
            view = site.api(self.path, actor=key)
            assert view["permission"] == role and view["invitation_id"] == invitation
            self.roles.append((role, person, key, invitation))
        self.workbook = site.api(self.path)["workbook"]

    def invite(self, site, person, permission):
        action = {"kind": "invite", "participant": person, "permission": permission, "minutes": 30}
        if permission == "question_expert":
            action["topics"] = ["outputs"]
        return site.api(self.path, {"action": action, "request_id": str(uuid4()),
                                    "revision": self.revision})["invitation"]

    def verify(self, site):
        current = site.api(self.path)
        assert current["workbook"] == self.workbook and current["revision"] == self.revision
        assert current["invitations"] == []
        assert sum(item["event"] == "invited" for item in current["history"]) == 2
        for role, person, key, original in self.roles:
            site.api(self.path, actor=key, status=401)
            fresh = site.login(person)
            assert site.api("enterprise/interviews", actor=fresh)["items"] == []
            site.api(self.path, actor=fresh, status=404)
            replacement = self.invite(site, person, role)
            assert original != replacement
            site.api(self.path, {
                "invitation_id": original, "revision": self.revision, "request_id": str(uuid4()),
                "action": {"kind": "answer", "answers": [{"topic": "outputs", "answer": "Old tab."}]},
            }, actor=fresh, status=409)
            assert site.api(self.path, actor=fresh)["invitation_id"] == replacement
        assert site.api(self.path)["workbook"] == self.workbook
        print("PASS: both interview grants ended; history survived and stale tabs failed after fresh invitations.")


def check(args):
    with ExitStack() as stack:
        root = Path(stack.enter_context(TemporaryDirectory(dir=args.directory)))
        source, token = stack.enter_context(database(args, fixture=True))
        target = stack.enter_context(empty_database(args))
        for env, name in [(source, "source"), (target, "target")]:
            env.pop("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", None)
            env["OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT"] = "true"
            env["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / name)
        with serving(args.binary, source) as url:
            site = Local(args, source, url, token)
            terms = Terms(site)
            assert site.api(LICENSE, terms.term(1))["state"] == "active"
            admin = str(UUID(site.api("session")["id"]))
            team = site.api("usage/scopes")["teams"][0]["id"]
            interview = Interview(site, team)
            work = Work(site)
            directory = Ordering(site, work.seat)
        snapshot = root / "backup"
        cli(args, source, "backup", snapshot)
        cli(args, target, "restore", snapshot)
        assert sql(args, target, "SELECT count(*) FROM sessions WHERE revoked_at IS NULL") == "0"
        assert sql(args, target, "SELECT bool_and(paused) FROM seats") == "t"
        recovery = root / "operator"
        cli(args, target, "recovery-session", "--administrator", admin, "--token-file", recovery)
        with serving(args.binary, target) as url:
            restored = Local(args, target, url, recovery.read_text().strip())
            restored.api("seats", actor=token, status=401)
            interview.verify(restored)
            work.check_restored(restored)
            directory.verify(restored)
        assert sql(args, source, "SELECT count(*) FROM oe_interview_access WHERE revoked_at IS NULL") == "2"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--postgres", required=True)
    parser.add_argument("--directory", type=Path, required=True)
    options = parser.parse_args()
    if not __debug__ or options.directory.resolve().is_relative_to(Path(__file__).resolve().parents[2]):
        parser.error("Use private scratch storage outside the checkout and run without optimization.")
    options.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    options.postgres_socket = True
    check(options)
