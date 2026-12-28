"""A reviewed comment on one assigned Jira Cloud issue, with no vendor traffic."""
from argparse import ArgumentParser
from copy import deepcopy
from datetime import UTC, datetime
from hashlib import sha256
import json
from pathlib import Path
from uuid import UUID, uuid4

from fixture_api import Api
from issue_import import ACCOUNT, CLOUD, JIRA_PATH, PRIVATE, JiraCloud
from issue_publication import NOTE, ROOT
from jira_cloud_creation import IDENTITY, POSTING, PROJECT, Jira, actor
from linear_issue_comment import browser_review, private_slack_card
from linear_issue_creation import company, refused

CAP = "tracker.jira.cloud.issue.comment"
SCOPE = {"cloud_id": CLOUD, "project_key": "OPS", "project_id": PROJECT["id"],
         "author_id": POSTING, "assignee_id": ACCOUNT, "issue_id": IDENTITY["id"]}
DOCUMENT = {"type": "doc", "version": 1, "content": [
    {"type": "paragraph", "content": [{"type": "text", "text": line}]} for line in NOTE.splitlines()
]}
COMMENT_ID = "10420"
CHANGED = ("other-author", "inactive", "app", "BROWSE_PROJECTS", "ADD_COMMENTS", "moved", "replaced",
           "project", "archived", "service-desk", "closed", "resolved", "reassigned", "unassigned",
           "inactive-assignee", "partial", "withdrawn")
UNCERTAIN = ("lost", "wrong-ack", "empty-ack", "direct-edit", "direct-id", "direct-author",
             "direct-reference", "direct-warning", "direct-visibility", "direct-time", "proof-moved")
BAD_PROOF = ("empty", "missing", "missing-property", "duplicate-property", "ambiguous", "duplicate-id",
             "paged", "first-offset", "next", "incomplete", "error", "old", "edited", "wrong-author",
             "property-conflict", "wrong-type", "other-author", *UNCERTAIN[3:])
INJECTED = ("reference", "document", "comment_id")


class Cloud(Jira):
    def model(self, data):
        assert PRIVATE not in str(data) and "loopback-fixture" not in str(data)
        plan = json.loads(data["messages"][1]["content"])
        tools = {item["grant"]["capability"]: item for item in plan["allowed_tools"]}
        scope, cap = self.server.scope, self.server.cap
        if not plan["observations"]:
            assert set(tools) == {cap, "tracker.issue.read"}
            op = tools[cap]["operation"]
            assert set(op["arguments"]) == {*scope, "body"}
            effect = {"capability": cap, "target": {
                "resource": "OPS-7", "connection": tools[cap]["grant"]["connection"]},
                "arguments": {**scope, "body": NOTE}}
            mode = self.server.mode
            if mode in INJECTED:
                effect["arguments"][mode] = DOCUMENT if mode == "document" else str(uuid4())
            decision = {"kind": "propose", "effect": effect}
        else:
            assert cap not in tools and NOTE.splitlines()[0] not in str(plan["observations"])
            observation, = plan["observations"]
            assert "document" not in observation["effect"]["arguments"]
            self.server.finished = True
            decision = {"kind": "outcome", "report": "Comment posted.",
                        "evidence": [observation["attempt_id"]]}
        self.respond({"choices": [{"message": {"content": json.dumps(decision)}}]})

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/model":
            return self.model(data)
        action, params, mode = self.request_info()
        assert action == "issue/671/comment" and params == {}
        assert data == {"body": DOCUMENT, "properties": [
            {"key": "openemployee.comment", "value": {"reference": self.server.comment}}]}
        assert len(self.server.posts) == 0
        self.server.posts.append(data)
        now = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%S.000+0000")
        self.server.item = {**data, "id": COMMENT_ID, "created": now, "updated": now,
                            "author": actor(), "updateAuthor": actor()}
        if mode == "lost":
            self.close_connection = True
            return
        reply = deepcopy(self.server.item)
        del reply["properties"]  # Read the property independently by the assigned id.
        if mode == "wrong-ack":
            reply["id"] = "../1000"
        if mode == "empty-ack":
            reply = {}
        return self.respond(reply, 201)

    def do_GET(self):
        if self.path.startswith(JIRA_PATH + "/rest/api/3/issue/OPS-7?"):
            return JiraCloud.do_GET(self)
        action, params, mode = self.request_info()
        if action == "myself":
            assert params == {}
            account = actor()
            account.update({"other-author": {"accountId": "other"}, "inactive": {"active": False},
                            "app": {"accountType": "app"}}.get(mode, {}))
            return self.respond(account)
        if action == "mypermissions":
            assert params == {"issueId": ["671"], "permissions": ["BROWSE_PROJECTS,ADD_COMMENTS"]}
            if mode == "withdrawn":
                self.server.withdraw()
                self.server.withdrawn = True
            return self.respond({"permissions": {key: {"key": key, "havePermission": mode != key}
                                                  for key in ("BROWSE_PROJECTS", "ADD_COMMENTS")}})
        if action == "issue/671":
            project = {**PROJECT, "projectTypeKey": "software"}
            project.update({"project": {"id": "199"}, "archived": {"archived": True},
                            "service-desk": {"projectTypeKey": "service_desk"}}.get(mode, {}))
            result = {**IDENTITY, "fields": {"project": project}}
            if params == {"fields": ["project"]}:
                if mode == "proof-moved":
                    result["key"] = "MOVED-2"
                return self.respond(result)
            assert params == {"fields": ["project,assignee,status,resolution"]}
            result.update({"moved": {"key": "OPS-9"}, "replaced": {"id": "903"},
                           "partial": {"errorMessages": ["retry"]}}.get(mode, {}))
            assignee = actor(ACCOUNT)
            if mode == "inactive-assignee":
                assignee["active"] = False
            if mode == "reassigned":
                assignee["accountId"] = "other"
            status = {"id": "140", "statusCategory": {"key": "done" if mode == "closed" else "new"}}
            result["fields"].update(assignee=None if mode == "unassigned" else assignee, status=status,
                                    resolution={"id": "1"} if mode == "resolved" else None)
            return self.respond(result)
        if action == "issue/671/comment":
            assert params == {"expand": ["properties"], "startAt": ["0"], "maxResults": ["100"]}
            return self.collection(mode)
        assert action == f"issue/671/comment/{COMMENT_ID}" and params == {"expand": ["properties"]}
        if mode == "read-withdrawn":
            self.server.withdraw()
            self.server.withdrawn = True
        row = deepcopy(self.server.item)
        row.update({"direct-edit": {"body": "Changed"}, "direct-id": {"id": "19"},
                    "direct-author": {"author": actor("other")}, "direct-reference": {"properties": []},
                    "direct-warning": {"warningMessages": ["partial"]},
                    "direct-visibility": {"visibility": {"type": "group", "value": "other"}},
                    "direct-time": {"updated": datetime.now(UTC).isoformat()}}.get(mode, {}))
        return self.respond(row)

    def collection(self, mode):
        item = deepcopy(self.server.item)
        other = {**deepcopy(item), "id": "675", "properties": []}
        rows = [other, item]
        if mode == "empty":
            rows = []
        if mode == "missing":
            rows = [other]
        if mode == "missing-property":
            item.pop("properties")
        if mode == "duplicate-property":
            item["properties"].append(item["properties"][0])
        if mode == "property-conflict":
            item["properties"].insert(0, {"key": "openemployee.comment", "value": {"reference": str(uuid4())}})
        if mode == "ambiguous":
            other["properties"] = item["properties"]
        if mode == "duplicate-id":
            other["id"] = item["id"]
        item.update({"old": {"created": "2020-01-01T12:00:00Z", "updated": "2020-01-01T12:00:00Z"},
                     "edited": {"body": "Changed"}, "wrong-author": {"author": actor("other")},
                     "wrong-type": {"updateAuthor": {**actor(), "accountType": "app"}}}.get(mode, {}))
        result = {"comments": rows, "total": len(rows), "startAt": 0, "maxResults": 100}
        result.update({"paged": {"total": 101}, "first-offset": {"startAt": 100}, "next": {"nextPage": "unused"},
                       "incomplete": {"isLast": False}, "error": {"errors": {"comments": "partial"}}}.get(mode, {}))
        return self.respond(result)


def seed(api, origin, server, worker, mode=""):
    base = f"http://127.0.0.1:{server.server_port}"
    server.login, server.reads = ACCOUNT, 0
    server.cap, server.scope = CAP, SCOPE
    config = {"endpoint": base + JIRA_PATH, "preset": "jira_cloud_issue_commenter"}
    return assignment(api, server, worker, mode, config, [base + "/jira"],
                      (("cloud_id", str(uuid4())), ("author_id", "jira-key:42")))


def assignment(api, server, worker, mode, config, invalid_urls, invalid_grants):
    base = f"http://127.0.0.1:{server.server_port}"
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Operations"})["id"]
    model = api("models", {"profile": {"label": "Loopback", "endpoint": base + "/model",
        "model": "fixture", "data": {"scope": "all_authorized"}, "max_call_micros": 0}})["id"]
    preset = {"team_id": team, "label": "Delivery desk", **config, "credential": "loopback-fixture"}
    for invalid in invalid_urls:
        refused(lambda: api("connections/preset", {**preset, "endpoint": invalid}), 422)
    refused(lambda: api("connections/preset", {**preset, "team_id": None}), 422)
    connection = api("connections/preset", preset)["id"]
    read = {"connection": connection, "resource": "OPS-7", "capability": "tracker.issue.read", "require_review": False}
    write = {**read, "capability": server.cap, "require_review": True,
             "arguments": {k: [v] for k, v in server.scope.items()}}

    def bind(grant):
        return api("bindings", {"team_id": team, "grant": grant})["id"]

    refused(lambda: bind({**write, "require_review": False}), 422)
    for field, wrong in invalid_grants:
        refused(lambda: bind({**write, "arguments": {**write["arguments"], field: [wrong]}}), 422)
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = ["tracker.issue.read", server.cap]
    seat = api("seats", {"team_id": team, "name": "Taylor Lee", "role": role["role"],
        "mode": "supervised", "digest": api("roles", role)["digest"], "primary": model,
        "bindings": [bind(read), bind(write)]})["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    api(f"connections/{connection}/tracker-assignees", {"seat_id": seat, "external_actor": server.scope["assignee_id"]})
    server.withdraw = lambda: api(f"access/connection/{connection}/revoke", method="POST")
    review = api("issue-imports", {"action": "preview", "draft": {"seat_id": seat, "connection": connection,
        "number": "OPS-7", "title": "Coordinate delivery", "instructions": "Confirm the revised date."}})
    assigned = api("issue-imports", {"action": "confirm", "review": review["review"], "digest": review["digest"]})
    path = "tasks/" + assigned["task_id"]
    worker("tracker-poller")
    assert api(path + "/tracker")["fresh"]
    server.mode = mode
    worker()
    pending = api(path)["review"]
    if mode in INJECTED:
        assert not pending and not server.posts
        return path, None, None
    assert pending and pending["effect"]["capability"] == server.cap, api(path)["task"]["state"]
    assert PRIVATE not in str(pending)
    args = pending["effect"]["arguments"]
    server.comment = args["reference"]
    assert UUID(server.comment).version == 4 and server.comment != pending["id"]
    if server.cap == CAP:
        server.public = NOTE
        assert args == {**SCOPE, "body": NOTE, "document": DOCUMENT, "reference": server.comment}
    else:
        server.public = NOTE + "\n\nOpenEmployee reference: " + server.comment
        assert args == {**server.scope, "body": server.public, "reference": server.comment}
    assert not server.posts
    return path, "proposals/" + pending["id"] + "/approve", {"digest": pending["digest"]}


def verify(api, path, server, worker):
    receipt, = api(path)["receipts"]
    assert receipt["verified"] and receipt["evidence"] == {
        "operation": CAP, "number": "OPS-7", "issue_id": "671", "project_id": PROJECT["id"],
        "author_id": POSTING, "comment_id": COMMENT_ID, "reference": server.comment, "cloud_id": CLOUD,
        "body_sha256": sha256(NOTE.encode()).hexdigest(),
    }
    worker()
    assert server.finished and api(path)["task"]["state"] == "waiting"
    assert len(server.posts) == 1


def exercise(args, mode, *, handler=Cloud, setup=seed, check=verify, changed=CHANGED,
             uncertain=UNCERTAIN, invalid_proofs=BAD_PROOF, preflight=("myself", "mypermissions", "issue/671")):
    with company(args, handler) as (api, origin, _, worker, server):
        path, approve, digest = setup(api, origin, server, worker, mode if mode in INJECTED else "")
        if mode in INJECTED:
            assert not approve and not server.posts
            print("PASS: model cannot supply", mode)
            return
        user = api("employees", {"label": "Outside reviewer"})["id"]
        visitor = Api(origin, api(f"employees/{user}/session", {})["token"])
        before = len(server.calls)
        refused(lambda: visitor.call(approve, digest, prefix=""), 403, 404)
        refused(lambda: api(approve, {"digest": "stale"}), 409)
        assert len(server.calls) == before
        if mode == "approval":
            private_slack_card(api, origin, path, issue_id=server.comment)
            for problem in changed:
                server.mode = problem
                refused(lambda: api(approve, digest), 403, 409)
                assert not server.posts
            assert server.withdrawn and server.calls[-1] == "mypermissions"
            print("PASS: assignment, posting authority and connection changes all blocked approval")
            return
        api(approve, digest)
        assert server.calls[before:] == list(preflight) and not server.posts
        server.mode = mode
        worker()
        detail = api(path)
        if mode in changed:
            if mode == "withdrawn":
                assert server.withdrawn and server.calls[-1] == "mypermissions"
            assert not server.posts and not detail["receipts"]
            assert detail["task"]["state"] == "waiting"
            print("PASS: no mutation after", mode)
            return
        assert len(server.posts) == 1, mode
        if mode == "read-withdrawn":
            assert server.withdrawn and server.calls[-1] == f"issue/671/comment/{COMMENT_ID}"
            assert not detail["receipts"] and detail["task"]["state"] == "needs_reconciliation"
            calls = len(server.calls)
            worker()
            assert len(server.calls) == calls and len(server.posts) == 1
            print("PASS: the next provider read and the receipt stopped after in-flight withdrawal")
            return
        if mode in uncertain:
            assert not detail["receipts"] and detail["task"]["state"] == "needs_reconciliation", mode
            worker()
            assert len(server.posts) == 1
            endpoint = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
            if mode == "lost":
                for problem in invalid_proofs:
                    server.mode = problem
                    assert not api(endpoint, method="POST")["verified"], problem
                    assert not api(path)["receipts"] and len(server.posts) == 1
                    print("HELD: refused proof", problem)
            server.mode = ""
            assert api(endpoint, method="POST")["verified"]
        check(api, path, server, worker)
        print("PASS:", mode or "confirmed", "one comment and private verified proof")


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--postgres-socket", action="store_true", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--browser")
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Run with assertions and an output directory outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    for mode in ("", *INJECTED, "approval", *CHANGED, *UNCERTAIN, "read-withdrawn"):
        exercise(args, mode)
    if args.browser:
        browser_review(args, handler=Cloud, setup=seed, check_result=verify, site="Jira Cloud",
                       references=(CLOUD, PROJECT["id"], IDENTITY["id"], ACCOUNT, POSTING))
