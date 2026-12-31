"""Rehearse a Community in-place update and restore both sides of schema 140."""

import argparse
from contextlib import ExitStack
from datetime import UTC, datetime, timedelta
import hashlib
import json
import os
from pathlib import Path
import secrets
import tempfile
from uuid import UUID, uuid4

from preview_upgrade import Bundle, Site, Stack, docker


def uid():
    return str(uuid4())


class Lab(Stack):
    """Use only an isolated fixture database, API and PDF reader. No app keys."""

    def __init__(self, initial, tmp):
        self.project = "oe-employee-upgrade-" + secrets.token_hex(6)
        print("Disposable project:", self.project)
        self.bundle = initial
        password = secrets.token_hex(24)
        self.dsn = f"postgres://openemployee:{password}@db/"
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("OPENEMPLOYEE_", "COMPOSE_")) and k != "DATABASE_URL"}
        self.env.update(OPENEMPLOYEE_DATABASE_URL=self.dsn + "openemployee",
                        OPENEMPLOYEE_DB_PASSWORD=password,
                        OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT="true")
        self.override = tmp / "isolated.json"
        self.override.write_text(json.dumps({
            "networks": {"default": {"internal": True}},
            "services": {"api": {"cpus": 1.25, "mem_limit": "2g"}, "db": {"cpus": 1, "mem_limit": "1g"}},
        }))

    @staticmethod
    def isolate(bundle, tmp, *, version=19):
        manifest = json.loads((bundle.path / "manifest.json").read_text())
        assert manifest["version"] == version
        assert docker("image", "inspect", "--format",
                      '{{index .Config.Labels "io.openemployee.acceptance-only"}}', bundle.image) == "true"
        config = json.loads(bundle.compose.read_text())
        services = config["services"]
        assert all(s["pull_policy"] == "never" and "build" not in s for s in services.values())
        config["services"] = {name: services[name] for name in ("db", "pdf", "api")}
        api = services["api"]
        api.pop("ports")
        assert api["environment"].pop("OPENEMPLOYEE_CREDENTIAL_KEY_FILE") == "/secrets/credential-key"
        api["volumes"] = [v for v in api["volumes"] if v["target"] != "/secrets/credential-key"]
        for svc in config["services"].values():
            assert not svc.get("ports") and all(v["type"] == "volume" for v in svc["volumes"])
        bundle.compose = tmp / (bundle.revision + ".json")
        bundle.compose.write_text(json.dumps(config))


class FixtureSite(Site):
    def person(self, label):
        return str(UUID(self.api("employees", {"label": label})["id"]))

    def login(self, person):
        return self.api(f"employees/{person}/session", {})["token"]

    def attest_publisher(self, person):
        # This isolated fixture has no IdP. Only the subsequent acceptance
        # request decides whether ownership actually changes.
        self.sql(f"""UPDATE sessions SET proof_kind='oidc'
            WHERE principal_id='{person}' AND revoked_at IS NULL;""")

    def close_person(self, person):
        row = next(p for p in self.api("local/access")["people"] if p["id"] == person)
        assert self.api(f"local/employees/{person}/departure", {
            "expected_revision": row["local_revision"], "confirm_name": row["name"],
        }, method="PUT") == {"id": person, "closed": True}

    def check_activity(self):
        activity = self.api("local/activity")
        assert activity["mode"] == "fixture" and not activity["include_counts"]
        assert not activity["day"] and not activity["attempts"] and not activity["delivered_at"]


class Installed(FixtureSite):
    def __init__(self, stack, index=0):
        super().__init__(stack, index)
        self.prefix = []

    def start(self):
        self.wait(self.api_port, "/readyz", 200)
        rows = self.sql("""SELECT json_agg(json_build_object('version',version,
            'sha384',CASE WHEN success THEN encode(checksum,'hex') END)
            ORDER BY version) FROM _sqlx_migrations;""")
        assert json.loads(rows) == self.stack.bundle.inventory


class Shift:
    """Exercise authorized setup and departure against a disposable package."""

    def __init__(self, site):
        cycle = json.loads(site.cli("demo", "--cycle"))
        assert len(cycle["proofs"]) == 5
        assert all(p["receipts"][0]["verified"] for p in cycle["proofs"])
        assert not cycle["live_apps_tested"] and not cycle["whole_job_qualification"]
        site.session()
        self.admin_token = site.token
        site.check_activity()
        self.admin = str(UUID(site.sql("SELECT id FROM principals WHERE kind='admin';")))
        self.seat = str(UUID(site.sql("SELECT id FROM seats WHERE role='billing';")))
        self.team = str(UUID(site.sql(f"SELECT team_id FROM seats WHERE id='{self.seat}';")))
        self.staff = site.person("Avery Flores")
        self.peer = site.person("Taylor Lane")
        self.publisher = site.person("Jordan Park")
        self.closed = site.person("Sam Green")
        self.reappointed = site.person("Reappointed reviewer")
        self.group, self.role = uid(), uid()
        self.original = site.login(self.staff)
        self.peer_token = site.login(self.peer)
        for person in (self.staff, self.closed, self.reappointed):
            self.appoint(site, person, "owner")
        self.members(site, 0)
        assert self.can_create(site, self.original) and self.can_create(site, self.peer_token)
        self.task = site.api("tasks", {
            "seat_id": self.seat, "title": "Confirm a freight invoice",
            "input": {"resource": "demo/billing/freight", "field": "status",
                      "value": "verified", "expected_revision": 0},
        }, actor=self.original, status=202)["id"]
        self.promise = site.api("commitments", {
            "task_id": self.task, "outcome": "Confirm the freight reference",
            "due_at": (datetime.now(UTC) + timedelta(days=2)).isoformat(),
        })
        assert json.loads(site.cli("fixture-executor", "--once")) == {"awaiting_approval": {"task_id": self.task}}
        review = site.api("tasks/" + self.task)["review"]
        self.approval = str(UUID(review["id"]))
        site.api(f"proposals/{self.approval}/approve", {"digest": review["digest"]}, actor=self.original)
        self.setup_chat(site)
        self.make_file(site)
        self.accepted = self.handoff(site, True)
        self.pending = self.handoff(site, False)
        for person in (self.staff, self.reappointed):
            self.directory_cycle(site, person)
        self.appoint(site, self.reappointed, "reviewer")
        site.api(f"seats/{self.seat}/requesters", {"employee_id": self.closed, "allowed": True})
        self.closed_login = site.login(self.closed)
        self.closed_task = site.api("tasks", {
            "seat_id": self.seat, "title": "Keep the original requester", "input": {},
        }, actor=self.closed_login, status=202)["id"]
        site.close_person(self.closed)
        site.api("seats", actor=self.closed_login, status=401)
        self.new_hire = site.person("Sam Green")
        assert self.new_hire != self.closed
        site.api("seats", actor=self.original, status=401)
        self.returning = site.login(self.staff)
        assert self.can_create(site, self.returning), "the predecessor did not reproduce the stale grant"
        self.snapshot = self.work(site)
        print("Legacy: five verified receipts, open task, withdrawn approval, promise, file, "
              "accepted and pending handoffs. Fresh sign-in reproduced the old custom role.")
        print("Work snapshot SHA-256:", hashlib.sha256(self.snapshot.encode()).hexdigest())

    def appoint(self, site, person, role):
        site.api(f"teams/{self.team}/members", {"employee_id": person, "role": role})

    def setup_chat(self, site):
        # Locally provision the synthetic app and private destinations.
        # The installed API reviews both employee links to one shared channel.
        self.connection = uid()
        site.sql(f"""INSERT INTO connections(id,label,provider,endpoint)
            VALUES('{self.connection}','Dispatch','teams','http://127.0.0.1:18433/unused');
            INSERT INTO teams_ingress VALUES('{self.connection}',gen_random_uuid(),gen_random_uuid(),
                'http://127.0.0.1:18433/unused','http://127.0.0.1:18433/unused');""")
        for person in (self.staff, self.peer):
            route = {"connection": self.connection, "actor": uid(), "employee": person,
                     "conversation": "dispatch", "seat": self.seat}
            review = site.api("chat-setup/intake/preview", route)
            saved = site.api("chat-setup/intake", {"route": route, "digest": review["digest"]})
            assert saved["linked"] and saved["routed"]
            site.sql(f"""INSERT INTO teams_result_routes VALUES('{self.connection}',
                '{route["actor"]}',gen_random_uuid(),'private');""")

    def members(self, site, expected, status=200):
        grant = {"expected_revision": expected, "label": "Dispatch", "enabled": True}
        people = [self.staff, self.peer]
        site.api(f"local/groups/{self.group}", dict(grant, members=people, requester_seats=[self.seat]),
                 method="PUT", status=status)
        site.api(f"local/roles/{self.role}", dict(grant, permissions=["create_teams"], groups=[], people=people),
                 method="PUT", status=status)

    @staticmethod
    def can_create(site, token):
        access = site.api("local/my-access", actor=token)
        return next(p["granted"] for p in access["permissions"] if p["permission"] == "create_teams")

    def directory_cycle(self, site, person):
        # Supply the historic directory event locally; this is not a SCIM test.
        site.sql(f"""BEGIN;
            UPDATE principals SET enabled=false WHERE id='{person}';
            INSERT INTO history(actor_id,event,detail) VALUES('{self.admin}','scim.employee_activation_changed',
                jsonb_build_object('id','{person}'::uuid,'active',false));
            COMMIT;
            UPDATE principals SET enabled=true WHERE id='{person}';""")

    def make_file(self, site):
        self.contents = b"Freight invoice confirmation: 81-57.\n"
        headers = {"Authorization": "Bearer " + site.token, "Content-Type": "application/octet-stream"}
        code, _, data = site.request(site.api_port, "/api/v1/artifacts?task=" + self.task + "&label=Invoice.txt",
                                     headers, self.contents, "POST")
        assert code == 201, code
        self.file = "artifacts/" + str(UUID(json.loads(data)["id"]))
        published = site.api(self.file + "/publish", {"audience": "team"})
        assert published["sha256"] == hashlib.sha256(self.contents).hexdigest()
        # No relay runs. Check link revocation without asking for an email.
        site.api("artifact-delivery", {"endpoint": "http://127.0.0.1:18433/unused"}, status=204)
        invitation = {"recipient": "example@example.invalid", "days": 1}
        site.api(self.file + "/external-link", invitation, actor=self.original, status=201)
        site.api(self.file + "/external-link", invitation, status=201)

    def handoff(self, site, accepted):
        root = "knowledge/collections/" + uid()
        cid = root.split("/")[-1]
        site.api("knowledge/collections", {"id": cid, "label": "Freight " + ("rates" if accepted else "terms")})
        for i, person in enumerate((self.peer, self.publisher), 1):
            site.api(f"{root}/members/{person}?revision={i}", {
                "principal_id": person, "can_publish": person == self.publisher, "can_delegate": False,
            }, method="PUT")
        term = "FREIGHT-" + uuid4().hex[:8]
        site.api(root + "/documents", {"expected_revision": 0, "document": {
            "external_id": term, "title": "Terms", "authority": "record", "source_revision": "v1",
            "records": [{"locator": "Schedule", "text": "Keep this invoice for twelve months."}],
        }})
        query = {"query": term, "collection_id": cid}
        hit, = site.api("knowledge/search", query, actor=self.peer_token)
        page = site.api(root + "/directory", {})
        selection = next(x["selection"] for x in page["items"] if x["principal_id"] == self.publisher)
        offer = site.api(root + "/ownership", {
            "action": "offer", "id": uid(), "generation": page["generation"],
            "selection": selection, "recipient": self.publisher,
        })
        assert offer["state"] == "pending"
        choice = {"id": offer["id"], "action": "accept", "generation": offer["generation"]}
        token = site.login(self.publisher)
        site.api(root + "/ownership", choice, actor=token, status=403)
        if accepted:
            site.attest_publisher(self.publisher)
            receipt = site.api(root + "/ownership", choice, actor=token)
            assert receipt["state"] == "accepted" and receipt["generation"] == offer["generation"] + 1
        return cid, offer["id"], hit["citation_id"], hit["digest"]

    def work(self, site):
        assert site.sql(f"""SELECT count(*) FROM receipts WHERE verified;
            SELECT count(*) FROM tasks WHERE id='{self.task}' AND requester_id='{self.staff}' AND state='queued';
            SELECT count(*) FROM tasks WHERE id='{self.closed_task}' AND requester_id='{self.closed}' AND state='queued';
            SELECT count(*) FROM approvals WHERE proposal_id='{self.approval}' AND expires_at<=now();
            SELECT count(*) FROM model_calls;""") == "5\n1\n1\n1\n0"
        assert self.promise in site.api("commitments")["items"]
        status, _, data = site.request(site.api_port, "/api/v1/" + self.file,
                                       {"Authorization": "Bearer " + site.token})
        assert status == 200 and data == self.contents
        return site.snapshot() + site.sql("SELECT role,digest FROM role_versions ORDER BY role,digest;")

    def verify(self, site, *, restored):
        site.check_activity()
        assert self.work(site) == self.snapshot
        assert site.sql(f"""SELECT count(*) FROM memberships
                WHERE principal_id IN ('{self.staff}','{self.closed}','{self.new_hire}');
            SELECT role FROM memberships WHERE principal_id='{self.reappointed}' AND team_id='{self.team}';
            SELECT count(*) FROM local_role_people WHERE role_id='{self.role}' AND principal_id='{self.staff}';
            SELECT count(*) FROM local_group_members WHERE group_id='{self.group}' AND principal_id='{self.staff}';
            SELECT count(*) FROM artifact_links WHERE revoked_at IS NULL AND requested_by='{self.staff}';"""
        ) == "0\nreviewer\n0\n0\n0"
        self.members(site, 1, status=409)
        current = site.login(self.staff)
        peer = site.login(self.peer)
        assert not self.can_create(site, current)
        assert self.can_create(site, peer)
        site.api("teams", {"label": "Old role"}, actor=current, status=403)
        site.api("teams", {"label": "Independent appointment"}, actor=peer)
        replacement = site.login(self.new_hire)
        assert not self.can_create(site, replacement)
        site.api("tasks/" + self.closed_task, actor=replacement, status=404)
        site.api("tasks/" + self.task, actor=replacement, status=404)
        site.api("tasks", {"seat_id": self.seat, "title": "Namesake", "input": {}},
                 actor=replacement, status=403)
        links = site.sql(f"""SELECT count(*) FROM teams_actor_links WHERE connection_id='{self.connection}';
            SELECT count(*) FROM teams_result_routes r JOIN teams_actor_links a USING(connection_id,object_id)
                WHERE a.connection_id='{self.connection}' AND a.employee_id='{self.peer}';
            SELECT count(*) FROM teams_intake_routes WHERE connection_id='{self.connection}';""")
        assert links == ("0\n0\n0" if restored else "1\n1\n1")
        for cid, offer, citation, digest in (self.accepted, self.pending):
            accepted = cid == self.accepted[0]
            expected = "accepted" if accepted else "invalidated"
            owner = self.publisher if accepted else self.admin
            assert site.sql(f"""SELECT count(*) FROM knowledge_ownership_offers o
                JOIN knowledge_collections c ON c.id=o.collection_id
                WHERE o.id='{offer}' AND o.state='{expected}' AND o.ended_at IS NOT NULL
                AND c.owner_id='{owner}' AND c.id='{cid}' AND c.owner_withdrawn_at IS NULL;""") == "1"
            assert site.api("knowledge/citations/" + citation, actor=peer)["digest"] == digest
        active = site.api(self.file + "/external-links")
        if restored:
            assert active["status"] == "unconfigured" and not active["items"]
        else:
            assert active["status"] == "available" and len(active["items"]) == 1
        print(f"{site.db}: accepted owner and reader citations retained, stale offer, approval, "
              "file invitation and grants withdrawn; reappointment retained; namesake denied; "
              "Teams actor and private result routes checked.")

    def recover(self, replica, label):
        replica.restore(label)
        assert replica.sql("""SELECT bool_and(paused) FROM seats;
            SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
            SELECT count(*) FROM leases;
            SELECT count(*) FROM knowledge_ownership_offers WHERE state='pending';""") == "t\n0\n0\n0"
        assert json.loads(replica.cli("fixture-executor", "--once")) == "idle"
        for token in (self.original, self.returning, self.peer_token, self.admin_token):
            replica.api("seats", actor=token, status=401)
        replica.session(self.admin)
        self.verify(replica, restored=True)
        login = replica.login(self.reappointed)
        replica.close_person(self.reappointed)
        replica.api("seats", actor=login, status=401)
        assert replica.sql(f"SELECT count(*) FROM memberships WHERE principal_id='{self.reappointed}';") == "0"
        assert self.work(replica) == self.snapshot
        print(label + ": distinct database and artifact root, all seats paused, executor idle, "
              "no active leases or prior sign-ins; recovery administrator closed the remaining reviewer.")


def main():
    if not __debug__:
        raise SystemExit("Python assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("prior", "candidate"):
        parser.add_argument("--" + field, type=Path, required=True)
        parser.add_argument("--" + field + "-digest", required=True)
    args = parser.parse_args()
    old = Bundle(args.prior, args.prior_digest)
    new = Bundle(args.candidate, args.candidate_digest)
    assert old.images["database"] == new.images["database"] and old.image != new.image
    assert old.inventory[-1]["version"] == 136 and new.inventory[:-4] == old.inventory
    assert [m["version"] for m in new.inventory[-4:]] == [137, 138, 139, 140]
    with tempfile.TemporaryDirectory() as directory, ExitStack() as cleanup:
        tmp = Path(directory)
        for bundle in (old, new):
            Lab.isolate(bundle, tmp)
        stack = Lab(old, tmp)
        cleanup.callback(stack.close)
        database = stack.install(old)
        source = Installed(stack)
        source.start()
        case = Shift(source)
        source.backup("before")
        archive = stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-cf", "-", "before")
        stack.compose("stop", "--timeout", "10", "api")
        assert stack.install(new) == database
        source.start()
        case.verify(source, restored=False)
        source.backup("after")
        stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=archive)
        for i, label in enumerate(("before", "after"), start=1):
            case.recover(Installed(stack, i), label)
        assert case.work(source) == case.snapshot
        print("PASS: upgraded 136 to 140 in place and restored both archives without live services.")


if __name__ == "__main__":
    main()
