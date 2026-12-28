"""Use the local SCIM service only, including during paused recovery."""

import json
from tempfile import TemporaryDirectory
from pathlib import Path
from uuid import UUID, uuid4

from installed_departures import patch


def operator(site):
    with TemporaryDirectory(dir=site.args.directory) as root:
        path = Path(root) / "directory"
        site.cli("scim-token", "--token-file", path)
        return path.read_text().strip()


def version(record):
    return record["meta"]["version"]


def members(*people):
    return [{"type": "User", "value": person} for person in people]


class Records:
    """One accepting publisher, one independent reader and a departing owner."""

    def __init__(self, site, seat, person, original):
        self.owner = person
        self.publisher = site.person("Continuing publisher")
        self.reader = site.person("Continuing reader")
        team = str(UUID(site.sql(f"SELECT team_id FROM seats WHERE id='{seat}'")))
        for who in (person, self.publisher, self.reader):
            site.api(f"teams/{team}/members", {"employee_id": who, "role": "member"})
        accepted_by = site.login(self.publisher)
        viewer = site.login(self.reader)
        site.attest_publisher(person)
        site.attest_publisher(self.publisher)
        self.records = []
        for accepted in [True, False]:
            collection = str(uuid4())
            root = "knowledge/collections/" + collection
            site.api("knowledge/collections", {"id": collection, "label": "Returns " + collection},
                     actor=original)
            for revision, who in enumerate([self.publisher, self.reader], 1):
                site.api(f"{root}/members/{who}?revision={revision}", {
                    "principal_id": who, "can_publish": who == self.publisher, "can_delegate": False,
                }, actor=original, method="PUT")
            marker = "FREIGHT-" + uuid4().hex[:8]
            site.api(root + "/documents", {"expected_revision": 0, "document": {
                "external_id": marker, "title": marker, "authority": "record", "source_revision": "v1",
                "records": [{"locator": "Schedule", "text": "File signed return receipts."}],
            }}, actor=original)
            hit, = site.api("knowledge/search", {"query": marker, "collection_id": collection}, actor=viewer)
            page = site.api(root + "/directory", {}, actor=original)
            choice = next(row for row in page["items"] if row["principal_id"] == self.publisher)
            offer = site.api(root + "/ownership", {
                "action": "offer", "id": str(uuid4()), "generation": page["generation"],
                "selection": choice["selection"], "recipient": self.publisher,
            }, actor=original)
            if accepted:
                result = site.api(root + "/ownership", {
                    "action": "accept", "id": offer["id"], "generation": offer["generation"],
                }, actor=accepted_by)
                assert result["state"] == "accepted"
            self.records.append((collection, str(UUID(offer["id"])), accepted, hit))

    def verify(self, site, returning, new_hire):
        reader = site.login(self.reader)
        for collection, offer, accepted, hit in self.records:
            owner, state = (self.publisher, "accepted") if accepted else (self.owner, "invalidated")
            assert site.sql(f"""
                SELECT count(*) FROM knowledge_collections c JOIN knowledge_ownership_offers o
                    ON o.collection_id=c.id WHERE c.id='{collection}' AND o.id='{offer}'
                    AND o.state='{state}' AND o.ended_at IS NOT NULL AND c.owner_id='{owner}'
                    AND (c.owner_withdrawn_at IS NULL)={str(accepted).lower()}
            """) == "1"
            path = "knowledge/citations/" + hit["citation_id"]
            assert site.api(path, actor=reader)["digest"] == hit["digest"]
            for former in [returning, new_hire]:
                site.api(path, actor=former, status=404)
        print("PASS: directory departure kept the accepted owner and independent reader, not an open transfer.")


class Ordering:
    def __init__(self, site, seat):
        token = operator(site)
        self.seat = seat
        self.original = token
        users, groups = "scim/v2/Users", "scim/v2/Groups"

        def person(external, login, expected=201):
            return site.api(users, {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "externalId": external, "userName": login, "displayName": "Devon Gupta",
            }, actor=token, status=expected)

        old = person("late-return", "return@example.invalid")
        returning = self.returning = str(UUID(old["id"]))
        user = self.user = users + "/" + returning

        def new_group(label, initial):
            return site.api(groups, {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
                "externalId": "test-" + label, "displayName": label, "members": initial,
            }, actor=token, status=201)

        connected = new_group("Past", members(returning))
        unrelated = new_group("Next", [])
        independent = new_group("Other", [])
        past = groups + "/" + connected["id"]
        next_group = self.group = groups + "/" + unrelated["id"]
        other = groups + "/" + independent["id"]
        for group in (connected, unrelated):
            site.api(f"enterprise/seats/{seat}/request-groups/" + group["id"], method="PUT", status=204)
        previous = site.login(returning)
        self.records = Records(site, seat, returning, previous)
        task = self.request(site, previous, 202)["id"]
        stopped = patch(site, token, user, version(old), "active", False)
        site.api("seats", actor=previous, status=401)
        patch(site, token, user, version(old), "active", True, 412)
        assert site.api(past, actor=token)["members"] == []
        assert site.api(next_group, actor=token) == unrelated
        # The original stable ID and login remain reserved while disabled.
        person("late-return", "new-name@example.invalid", 409)
        person("different-person", "RETURN@example.invalid", 409)
        peer = person("different-person", "new-name@example.invalid")
        self.peer = str(UUID(peer["id"]))
        assert self.peer != returning
        replacement = site.login(self.peer)
        site.api("tasks/" + task, actor=replacement, status=404)
        self.request(site, replacement, 403)
        # An unrelated write prepared before disable still works. It does
        # not restore membership to the disabled principal under either name.
        changed = patch(site, token, other, version(independent), "members", members(self.peer))
        patch(site, token, next_group, version(unrelated), "members", members(returning), 400)
        restored = patch(site, token, user, version(stopped), "active", True)
        patch(site, token, user, version(stopped), "active", True, 412)
        patch(site, token, user, version(old), "active", False, 412)
        assert site.api(users + "/" + self.peer, actor=token) == peer
        assert site.api(other, actor=token)["members"] == changed["members"]
        current = site.api(next_group, actor=token)
        assert version(current) != version(unrelated) and current["members"] == []
        tags = {r["id"]: version(r) for r in site.api(groups, actor=token)["Resources"]}
        assert tags[current["id"]] == version(current)
        fresh = site.login(returning)
        self.records.verify(site, fresh, replacement)
        self.request(site, fresh, 403)
        # Deliver the same stale addition both before and after a newly
        # authorized replacement on a group the employee had never joined.
        def late():
            code, _, _ = site.request(site.api_port, "/api/v1/" + next_group, {
                "Authorization": "Bearer " + token, "If-Match": version(unrelated),
                "Content-Type": "application/scim+json",
            }, json.dumps({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": [{"op": "add", "path": "members", "value": members(returning)}],
            }).encode(), "PATCH")
            assert code == 412
            self.request(site, fresh, 403)

        late()
        self.user_state = patch(site, token, user, version(restored), "active", True)
        assert site.api(next_group, actor=token) == current
        winner = patch(site, token, next_group, version(current), "members", members(self.peer))
        self.group_state = winner
        late()
        assert site.api(next_group, actor=token) == winner
        assert site.api("tasks/" + task, actor=fresh)["task"]["id"] == task
        self.request(site, replacement, 202)
        print("PASS: unrelated updates, namesake separation and stale additions before and after fresh roster.")

    def request(self, site, key, expected):
        return site.api("tasks", {"seat_id": self.seat, "title": "Check the ledger", "input": {}},
                        actor=key, status=expected)

    def verify(self, site):
        site.api(self.group, actor=self.original, status=401)
        token = operator(site)
        patch(site, token, self.user, version(self.user_state), "active", True, 412)
        patch(site, token, self.group, version(self.group_state), "members", members(self.returning), 412)
        person = site.login(self.returning)
        peer = site.login(self.peer)
        self.records.verify(site, person, peer)
        self.request(site, person, 403)
        self.request(site, peer, 403)
        group = site.api(self.group, actor=token)
        assert group["members"] == members(self.peer)
        patch(site, token, self.group, version(group), "members", members(self.peer))
        self.request(site, peer, 202)
        self.request(site, person, 403)
        print("PASS: restored directory required new provisioning, current versions and an authorized roster.")
