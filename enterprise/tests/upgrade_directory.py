"""SCIM and local grant controls for the identity upgrade."""

from http.client import HTTPConnection
import json
from time import monotonic, sleep
from uuid import UUID

from installed_departures import patch


class Directory:
    def __init__(self, site):
        self.operator = site.credential("scim-token")
        self.actor = site.sql("SELECT actor_id FROM oe_scim_client")
        employee = site.api("scim/v2/Users", {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "externalId": "company-employee", "userName": "person@example.test",
        }, actor=self.operator, status=201)
        self.employee = str(UUID(employee["id"]))
        self.user = "scim/v2/Users/" + self.employee
        self.members = [{"value": self.employee, "type": "User"}]
        group = site.api("scim/v2/Groups", {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "externalId": "finance", "displayName": "Finance", "members": self.members,
        }, actor=self.operator, status=201)
        self.group = "scim/v2/Groups/" + str(UUID(group["id"]))
        self.seat = next(s["id"] for s in site.api("seats")["items"] if s["role"] == "billing")
        site.api(f"enterprise/seats/{self.seat}/request-groups/" + group["id"], method="PUT", status=204)
        self.local = site.api("employees", {"label": "Independent requester"})["id"]
        site.api(f"seats/{self.seat}/requesters", {"employee_id": self.local, "allowed": True}, status=204)
        self.initial = self.read(site, self.operator)
        assert self.initial == (employee["meta"]["version"], group["meta"]["version"])
        self.stored = self.versions(site)
        self.request(site, True)

    def versions(self, site):
        user, group = site.sql("SELECT version FROM oe_scim_users; SELECT version FROM oe_scim_groups").splitlines()
        return UUID(user), UUID(group)

    def read(self, site, operator):
        user = site.api(self.user, actor=operator)
        group = site.api(self.group, actor=operator)
        assert user["id"] == self.employee and user["active"] and group["members"] == self.members
        return user["meta"]["version"], group["meta"]["version"]

    def reject(self, site, operator, tags):
        patch(site, operator, self.user, tags[0], "active", True, 412)
        patch(site, operator, self.group, tags[1], "members", self.members, 412)

    def request(self, site, allowed):
        for person, status in ((self.employee, 202 if allowed else 403), (self.local, 202)):
            token = site.api(f"employees/{person}/session", {})["token"]
            site.api("tasks", {"title": "Review statement", "seat_id": self.seat, "input": {}},
                     actor=token, status=status)

    def transitioned(self, site, restart):
        assert self.versions(site) == self.stored
        self.current = self.read(site, self.operator)
        bare = tuple(f'"{value}"' for value in self.stored)
        assert all(a != b for a, b in zip(self.current, bare, strict=True))
        if restart:
            assert self.initial == self.current
        else:
            assert self.initial == bare
            self.reject(site, self.operator, self.initial)
        self.request(site, True)

    def restored(self, site):
        for path in (self.user, self.group):
            site.api(path, actor=self.operator, status=401)
        self.request(site, False)
        operator = site.credential("scim-token")
        assert site.sql("SELECT actor_id FROM oe_scim_client") == self.actor
        assert all(a != b for a, b in zip(self.versions(site), self.stored, strict=True))
        for tags in dict.fromkeys((self.initial, self.current)):
            self.reject(site, operator, tags)
        fresh = self.read(site, operator)
        self.request(site, False)
        updated = patch(site, operator, self.group, fresh[1], "members", self.members)
        assert updated["members"] == self.members
        self.request(site, True)

    def interrupt(self, site):
        # Drop the response, not the write. Observe the committed roster
        # independently before closing the first connection without reading it.
        version = self.read(site, self.operator)[1]
        headers = {"Authorization": "Bearer " + self.operator,
                   "Content-Type": "application/scim+json", "If-Match": version}
        body = {"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": [{"op": "replace", "path": "members", "value": []}]}
        assert site.stack.ip == "127.0.0.1"
        connection = HTTPConnection(site.stack.ip, site.api_port, timeout=15)
        try:
            connection.request("PATCH", "/api/v1/" + self.group, json.dumps(body).encode(), headers)
            until = monotonic() + 15
            while True:
                observed = site.api(self.group, actor=self.operator)
                if observed["meta"]["version"] != version:
                    break
                assert monotonic() < until, "the interrupted directory change never committed"
                sleep(.025)
        finally:
            connection.close()
        assert observed["members"] == []
        self.request(site, False)
        # The old version cannot turn a late add into a current assignment.
        patch(site, self.operator, self.group, version, "members", self.members, 412)
        assert site.api(self.group, actor=self.operator) == observed
        self.request(site, False)
        new = patch(site, self.operator, self.group, observed["meta"]["version"], "members", self.members)
        assert new["members"] == self.members
        self.request(site, True)
        print("Interrupted directory update: committed removal observed, stale change refused, local grant retained.")
