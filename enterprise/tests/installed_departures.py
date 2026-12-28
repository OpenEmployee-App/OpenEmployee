"""Scoped SCIM history and recovery checks for the installed Enterprise rehearsal."""

import json
from uuid import UUID, uuid4


def patch(site, operator, resource, version, path, value, expected=200):
    headers = {
        "Authorization": "Bearer " + operator,
        "Content-Type": "application/scim+json",
        "If-Match": version,
    }
    body = {
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "replace", "path": path, "value": value}],
    }
    code, reply, raw = site.request(
        site.api_port, "/api/v1/" + resource, headers, json.dumps(body).encode(), "PATCH"
    )
    assert code == expected, (resource, path, code, expected)
    if code == 200:
        record = json.loads(raw)
        assert reply["etag"] == record["meta"]["version"] != version
        return record


class Departures:
    def __init__(self, site, team):
        self.team = team
        self.policy = site.api("enterprise/policy")
        assert self.policy["revision"] == 1
        assert self.policy["rules"]["require_release_signoff"]
        assert self.policy["rules"]["deny_capabilities"] == ["workspace.preview"]
        operator = team.operator
        self.actor = site.sql("SELECT actor_id FROM oe_scim_client WHERE singleton;")
        employee = site.api(
            "scim/v2/Users",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "externalId": "returning-reviewer",
                "userName": "returning@example.test",
            },
            actor=operator,
            status=201,
        )
        self.person = str(UUID(employee["id"]))
        self.user_path = "scim/v2/Users/" + self.person
        self.members = [{"value": self.person, "type": "User"}]
        group = site.api(
            "scim/v2/Groups",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
                "externalId": "reviewer-group",
                "displayName": "Reviewers",
                "members": self.members,
            },
            actor=operator,
            status=201,
        )
        self.group_id = str(UUID(group["id"]))
        self.group_path = "scim/v2/Groups/" + self.group_id
        self.route = f"enterprise/seats/{team.seat}/request-groups/" + group["id"]
        site.api(self.route, method="PUT", status=204)
        self.local_role = "local/roles/" + str(uuid4())
        self.role(site, revision=0, status=200)
        team_id = str(UUID(site.sql(f"SELECT team_id FROM seats WHERE id='{team.seat}';")))
        site.api(f"teams/{team_id}/members", {"role": "owner", "employee_id": self.person})
        token = self.session(site)
        work = site.api("tasks", dict(team.body, title="Prior shift"), actor=token, status=202)
        self.task = str(UUID(work["id"]))
        disabled = patch(site, operator, self.user_path, employee["meta"]["version"], "active", False)
        site.api("seats", actor=token, status=401)
        patch(site, operator, self.user_path, employee["meta"]["version"], "active", True, 412)
        returned = patch(site, operator, self.user_path, disabled["meta"]["version"], "active", True)
        assert returned["active"]
        self.version = returned["meta"]["version"]
        patch(site, operator, self.group_path, group["meta"]["version"], "members", self.members, 412)
        current = site.api(self.group_path, actor=operator)
        assert current["members"] == []
        self.group_version = current["meta"]["version"]
        assert self.group_version != group["meta"]["version"]
        self.stored_versions = self.versions(site)
        assert self.team_creation(site, self.person)
        print("SCIM: disable revoked sign-in and group; stale activation and membership returned 412. "
              "Fresh sign-in still had the former custom role on the predecessor.")

    def versions(self, site):
        user, group = site.sql(f"""SELECT version FROM oe_scim_users WHERE id='{self.person}';
            SELECT version FROM oe_scim_groups WHERE id='{self.group_id}';""").splitlines()
        return UUID(user), UUID(group)

    def role(self, site, revision, status):
        site.api(self.local_role, {
            "label": "Local setup", "expected_revision": revision, "enabled": True,
            "people": [self.person, self.team.local], "groups": [], "permissions": ["create_teams"],
        }, method="PUT", status=status)

    def session(self, site):
        return site.api(f"employees/{self.person}/session", {})["token"]

    @staticmethod
    def team_creation(site, person):
        login = site.api(f"employees/{person}/session", {})["token"]
        grants = site.api("local/my-access", actor=login)["permissions"]
        return next(p["granted"] for p in grants if p["permission"] == "create_teams")

    def check(self, site, *, restored):
        assert site.api("enterprise/policy") == self.policy
        activity = site.api("local/activity")
        assert activity["mode"] == "fixture" and not activity["attempts"] and not activity["day"]
        assert not self.team_creation(site, self.person)
        assert self.team_creation(site, self.team.local)
        self.role(site, revision=1, status=409)
        assert site.sql(f"""SELECT count(*) FROM memberships WHERE principal_id='{self.person}';
            SELECT count(*) FROM tasks WHERE id='{self.task}' AND requester_id='{self.person}';""") == "0\n1"
        self.team.request(site, self.person, False)
        self.team.request(site, self.team.local, True)
        if not restored:
            user = site.api(self.user_path, actor=self.team.operator)
            group = site.api(self.group_path, actor=self.team.operator)
            assert user["id"] == self.person and user["active"]
            assert group["id"] == self.group_id and group["members"] == []
            assert self.versions(site) == self.stored_versions
            # The schema-136 predecessor exposed bare resource versions.
            # No grant prepared with one may cross the upgrade.
            patch(site, self.team.operator, self.user_path, self.version, "active", True, 412)
            patch(site, self.team.operator, self.group_path, self.group_version, "members", self.members, 412)
            self.version = user["meta"]["version"]
            self.group_version = group["meta"]["version"]
            print("Upgrade: retained directory and original task; former local authority ended. "
                  "Separately appointed operator still has access.")
            return
        site.api(self.user_path, actor=self.team.operator, status=401)
        patch(site, self.team.operator, self.group_path, self.group_version, "members", self.members, 401)
        path = "/tmp/" + site.db + ".provisioning"
        site.command("scim-token", "--token-file", path)
        replacement = site.stack.compose("exec", "-T", "api", "cat", path).decode().strip()
        assert site.sql("SELECT actor_id FROM oe_scim_client WHERE singleton;") == self.actor
        assert all(new != old for new, old in zip(self.versions(site), self.stored_versions, strict=True))
        patch(site, replacement, self.user_path, self.version, "active", True, 412)
        patch(site, replacement, self.group_path, self.group_version, "members", self.members, 412)
        self.team.request(site, self.person, False)
        user = site.api(self.user_path, actor=replacement)
        group = site.api(self.group_path, actor=replacement)
        assert user["active"] and user["id"] == self.person and user["meta"]["version"] != self.version
        assert group["members"] == [] and group["meta"]["version"] != self.group_version
        updated = patch(site, replacement, self.group_path, group["meta"]["version"], "members", self.members)
        assert updated["members"] == self.members
        self.team.request(site, self.person, True)
        assert not self.team_creation(site, self.person)
        assert site.sql("SELECT bool_and(paused) FROM seats;") == "t"
        site.api(self.user_path, actor=self.team.operator, status=401)
        print(site.db + ": old SCIM credential and pre-restore user/group versions refused. "
              "Rotation retained the actor; a fresh, complete snapshot enabled requests only.")
