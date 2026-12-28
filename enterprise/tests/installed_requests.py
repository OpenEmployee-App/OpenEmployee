"""Verify the installed Enterprise 134 to 136 request migration on two v18 bundles."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import UUID, uuid4

from jsonschema import Draft202012Validator, FormatChecker

from installed_recovery import (
    LICENSE, Company, Installed, Stack, Terms, configure_identity, docker, login,
)


def receipts(site):
    return site.sql("""
        SELECT id,issue_request_id,issue_fingerprint FROM chat_cards ORDER BY id;
        SELECT employee_id,request_id,card_id,fingerprint FROM employee_request_receipts
            ORDER BY employee_id,request_id;
    """)


def card_states(site, path):
    return {row["id"]: row for row in site.api(path)}


class Published:
    """Reuse the installed sharing checks with an independently signed OIDC successor."""

    def __init__(self, site, task, reader, successor, verified, local):
        from ownership_upgrade import Collection, Sharing

        self.reader = reader
        self.successor = successor
        self.file = Sharing(site, str(task), site.stack.receiver_image)
        self.moved = Collection(site, "Operations journal", reader, str(successor))
        self.pending = Collection(site, "Delivery journal", reader, str(successor))
        for collection in (self.moved, self.pending):
            collection.offer(site, str(successor))
            site.api(collection.route, collection.decision, actor=local, status=403)
        result = site.api(self.moved.route, self.moved.decision, actor=verified)
        assert result["id"] == self.moved.decision["id"] and result["state"] == "accepted"
        self.check(site)

    def check(self, site, *, recovered=False):
        reader = site.api(f"employees/{self.reader}/session", {})["token"]
        for collection in (self.moved, self.pending):
            collection.retained(site, reader)
        self.moved.search(site, site.token, denied=True)
        site.api(self.moved.route, status=403)
        assert site.sql(f"""
            SELECT owner_id FROM knowledge_collections WHERE id='{UUID(self.moved.cid)}';
            SELECT state FROM knowledge_ownership_offers WHERE id='{UUID(self.moved.decision['id'])}';
            SELECT state FROM knowledge_ownership_offers WHERE id='{UUID(self.pending.decision['id'])}';
        """) == f"{self.successor}\naccepted\n" + ("invalidated" if recovered else "pending")
        view = site.api(self.pending.route)
        assert view["owned"] and (view["offer"] is None) == recovered
        if recovered:
            site.api(self.pending.route, dict(self.pending.decision, action="cancel"), status=409)
            self.file.check_recovery(site)
            print("Accepted transfer retained, reader reopened both citations. Former owner denied, pending offer invalidated.")
        else:
            self.file.check_source(site)


def exercise(stack, previous, current, *, published=False):
    first_db = stack.install(previous)
    site = Company(stack)
    site.start()
    assert len(json.loads(site.cli("demo"))) == 3
    site.session()
    term = Terms(site)
    assert site.api(LICENSE, term.term(1))["effective"]["revision"] == 1
    employee = UUID(site.api("employees", {"label": "Recipient"})["id"])
    configure_identity(site, str(employee))
    verified = login(site)
    assert site.api("session", actor=verified)["id"] == str(employee)
    local = site.api(f"employees/{employee}/session", {})["token"]
    seat = UUID(next(s for s in site.api("seats")["items"] if s["role"] == "billing")["id"])
    team = UUID(site.sql(f"SELECT team_id FROM seats WHERE id='{seat}'"))
    colleague = site.api("employees", {"label": "Second reviewer"})["id"]
    site.api(f"teams/{team}/members", {"employee_id": colleague, "role": "reviewer"})
    other = site.api(f"employees/{colleague}/session", {})["token"]
    connection, actor, task = uuid4(), uuid4(), uuid4()
    # The directory mapping and an already waiting task are synthetic.
    # The installed APIs issue the requests on both sides of the upgrade.
    site.sql(f"""
        INSERT INTO connections(id,label,provider,endpoint)
            VALUES ('{connection}','Fixture Teams','teams','https://example.invalid');
        INSERT INTO teams_ingress VALUES
            ('{connection}',gen_random_uuid(),gen_random_uuid(),'http://localhost','http://localhost/keys');
        INSERT INTO teams_actor_links VALUES ('{connection}','{actor}','{employee}');
        INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
            SELECT '{task}','{seat}',id,'Private contract','{{}}','waiting'
            FROM principals WHERE kind='admin';
    """)
    site.api(f"connections/{connection}/cards", {"desk_url": "https://desk.invalid", "approvals": False})
    path = f"tasks/{task}/cards"
    body = {
        "connection": str(connection), "external_actor": str(actor),
        "employee_id": str(employee), "revision": 1, "instruction": "Confirm the workshop date.",
    }
    old_keys = [str(uuid4()) for _ in range(6)]
    old_ids = [
        site.api(path, dict(body, instruction=f"Check the workshop date {n}."), key=key)["id"]
        for n, key in enumerate(old_keys)
    ]
    site.api(f"{path}/{old_ids[-1]}", method="DELETE", status=204)
    # This old package has no desk response endpoint. Represent a prior
    # chat acceptance without claiming to have contacted a chat provider.
    site.sql(f"UPDATE chat_cards SET state='accepted' WHERE id='{UUID(old_ids[0])}'")
    before = card_states(site, path)
    assert len(before) == 6
    assert before[old_ids[0]]["state"] == "accepted" and before[old_ids[-1]]["state"] == "withdrawn"
    materials = Published(site, task, colleague, employee, verified, local) if published else None
    original_work = site.snapshot()
    prior_archive = site.capture("requests-before")
    assert stack.install(current) == first_db
    site.start()
    assert site.snapshot() == original_work and card_states(site, path) == before
    if materials:
        materials.check(site)
    assert site.api(LICENSE)["effective"]["revision"] == 1
    assert site.sql("""
        SELECT count(*) FROM chat_cards WHERE issue_request_id IS NOT NULL OR issue_fingerprint IS NOT NULL;
        SELECT count(*) FROM employee_request_receipts;
    """) == "0\n0"
    print("Upgrade: six original requests preserved, one accepted and one withdrawn. No fabricated receipts.")

    schema = json.loads((current.path / "schemas/runtime-v1.json").read_bytes())

    def validate(kind, value):
        Draft202012Validator(
            {**schema, "$ref": "#/$defs/" + kind}, format_checker=FormatChecker()
        ).validate(value)
        return value

    def lookup(where, key, reviewer=None):
        result = where.api(f"{path}/issued/{key}", actor=reviewer)
        return validate("EmployeeRequestReceipt", result)["id"]

    for old in old_keys:
        assert lookup(site, old) is None
    site.api("employee-requests", actor=local, status=403)
    site.api(f"tasks/{task}", actor=verified, status=404)
    inbox = validate("EmployeeRequestPage", site.api("employee-requests", actor=verified))
    assert not inbox["more"] and [row["id"] for row in inbox["items"]] == old_ids[:5]
    assert not any(v in json.dumps(inbox) for v in (str(task), str(connection), "Private contract"))

    # Deliberately discard the send response. Recover by reading, never by
    # counting matching instructions in the reviewer's history.
    key = str(uuid4())
    assert lookup(site, key) is None
    site.api(path, body, key=key, status=200)
    current_id = str(UUID(lookup(site, key)))
    assert current_id not in before
    offered = card_states(site, path)[current_id]
    assert offered["state"] == "offered" and offered["instruction"] == body["instruction"]
    assert offered in site.api(path, actor=other) and lookup(site, key, other) is None
    site.api(f"{path}/issued/{key}", actor=verified, status=404)
    assert site.api(path, body, key=key)["id"] == current_id
    site.api(path, dict(body, instruction="Check a different date."), key=key, status=409)
    site.api(path, dict(body, employee_id=colleague), key=key, status=409)
    assert card_states(site, path)[current_id] == offered
    page = validate("DecisionPage", site.api("decisions", actor=verified))
    assert page["more_employee_requests"] and len(page["employee_requests"]) == 5
    tail = site.api(f"employee-requests?after={old_ids[4]}", actor=verified)
    assert [row["id"] for row in validate("EmployeeRequestPage", tail)["items"]] == [current_id]
    print("Recovery: an ignored response resolved to one request. Same body replayed; changed body rejected.")

    response = f"employee-requests/{current_id}/respond"
    accept = validate("EmployeeResponse", {"action": "accept"})
    complete = validate("EmployeeResponse", {"action": "complete", "evidence": "Booked for Friday."})
    accept_key, complete_key = str(uuid4()), str(uuid4())
    site.api(response, accept, actor=verified, key=accept_key, status=204)
    site.api(response, complete, actor=verified, key=complete_key, status=204)
    saved = card_states(site, path)
    assert saved[current_id]["state"] == "completed" and saved[current_id]["evidence"] == complete["evidence"]
    assert len(saved) == 7 and site.sql("SELECT count(*) FROM employee_request_receipts") == "2"
    assert site.sql("SELECT count(*) FROM chat_cards WHERE issue_request_id IS NOT NULL") == "1"
    assert site.sql("SELECT count(*) FROM history WHERE event='card.responded'") == "2"
    checkpoint = receipts(site)
    stack.compose("restart", "api")
    assert stack.install(current) == first_db
    site.start()
    assert lookup(site, key) == current_id
    site.api(response, complete, actor=verified, key=complete_key, status=204)
    site.api(response, dict(complete, evidence="Different"), actor=verified, key=complete_key, status=409)
    assert site.snapshot() == original_work and card_states(site, path) == saved
    assert receipts(site) == checkpoint
    assert site.sql("SELECT count(*) FROM history WHERE event='card.responded'") == "2"
    print("Restart: two response receipts and one answer persisted. Retrying did not change parent work.")

    site.backup("requests-after")
    for index, (name, archive) in enumerate([("requests-before", prior_archive), ("requests-after", None)], 1):
        recovered = Company(stack, index)
        recovered.restore(name, archive)
        assert recovered.snapshot() == original_work
        assert recovered.sql("""
            SELECT bool_and(paused) FROM seats;
            SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
            SELECT count(*) FROM leases;
        """) == "t\n0\n0"
        assert json.loads(recovered.cli("fixture-executor", "--once")) == "idle"
        recovered.session(str(UUID(recovered.sql("SELECT id FROM principals WHERE kind='admin'"))))
        for token in (site.token, verified, local, other):
            recovered.api("session", actor=token, status=401)
        restored = card_states(recovered, path)
        for old in old_ids:
            assert restored[old] == dict(before[old], state="withdrawn")
        if archive is not None:
            assert set(restored) == set(before) and lookup(recovered, key) is None
            assert recovered.sql("""
                SELECT count(*) FROM chat_cards WHERE issue_request_id IS NOT NULL OR issue_fingerprint IS NOT NULL;
                SELECT count(*) FROM employee_request_receipts;
                SELECT count(*) FROM history WHERE event='card.responded';
            """) == "0\n0\n0"
            print("Before: migrated the backup, six original cards withdrawn. No later card, answer or receipt.")
        else:
            assert set(restored) == set(saved) and restored[current_id] == saved[current_id]
            assert receipts(recovered) == checkpoint and lookup(recovered, key) == current_id
            print("After: same withdrawals, completed evidence and both response receipts intact.")
        assert site.snapshot() == original_work and card_states(site, path) == saved and receipts(site) == checkpoint
        assert site.api("session", actor=verified)["id"] == str(employee)
        if materials:
            materials.check(recovered, recovered=True)
            materials.check(site)
        print(f"{name}: paused, no leases, old sessions rejected. Source company unchanged.")


def check(args):
    previous = Installed(args.previous, args.previous_digest, args.previous_revision)
    current = Installed(args.bundle, args.digest, args.revision)
    for package in (previous, current):
        assert json.loads((package.path / "manifest.json").read_text())["version"] == 18
    assert previous.images["database"] == current.images["database"]
    assert previous.inventory[-1]["version"] == 134
    assert current.inventory[: len(previous.inventory)] == previous.inventory
    assert [row["version"] for row in current.inventory[len(previous.inventory):]] == [135, 136]
    with TemporaryDirectory(dir=args.scratch) as tmp, ExitStack() as cleanup:
        stack = Stack(previous, Path(tmp))
        cleanup.callback(stack.close)
        stack.receiver_image = docker("image", "inspect", "--format", "{{.Id}}", args.python_image)
        exercise(stack, previous, current, published=args.published)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("previous", "bundle", "scratch"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("previous-digest", "previous-revision", "digest", "revision"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--python-image", default="python:3.12-slim-bookworm")
    parser.add_argument("--published", action="store_true",
                        help="Check collection ownership, citations, private file bytes and link withdrawal.")
    if not __debug__:
        parser.error("Keep assertions enabled")
    check(parser.parse_args())
