"""Exercise Jira Data Center REST v2 using synthetic accounts on a private loopback server."""

from argparse import ArgumentParser
from datetime import UTC, datetime
from hashlib import sha256
import json
from pathlib import Path
import re
from urllib.parse import parse_qs, urlsplit

from issue_creation import BODY, PRIVATE, TITLE
from issue_import import JIRA_PATH, JiraDataCenter, provision_tracker
from issue_publication import ROOT, Tracker
from jira_cloud_creation import IDENTITY, KIND, PROJECT, browser_review, direct_task, setup
from linear_issue_creation import company, refused

CAP = "tracker.jira.data_center.issue.create"
POSTING = "JIRAUSER142"
AUTHOR = "jira-key:" + POSTING
STOP = ("cloud", "wrong-site", "actor", "inactive", "mixed-actor", "wrong-project", "project-url",
        "key", "archived", "type", "subtask", "BROWSE_PROJECTS", "CREATE_ISSUES", "withdrawn")
UNCERTAIN = ("lost", "edited", "creator", "bad-ack", "mixed", "wrong-self")
BAD_PROOFS = ("empty", "multiple", "higher-total", "start", "next", "missing-total", "wrong-search-url",
              "wrong-self", "creator", "edited", "moved", "retyped", "changed-label", "old", "cloud", "wrong-site",
              "actor", "mixed", "adf", "reused-login")


def user(key=POSTING, name="desk-user"):
    return {"key": key, "name": name, "active": True}


class DataCenter(Tracker):
    def request_info(self):
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.headers["Cache-Control"] == "no-cache"
        url = urlsplit(self.path)
        prefix = "/jira/rest/api/2/"
        assert url.path.startswith(prefix) and PRIVATE not in self.path
        name = url.path.removeprefix(prefix)
        self.server.calls.append(name)
        return name, parse_qs(url.query), self.server.mode

    def identity(self, number="671", key="OPS-7"):
        return {"id": number, "key": key, "self": self.server.base + "/rest/api/2/issue/" + number}

    def do_POST(self):
        action, params, mode = self.request_info()
        assert action == "issue" and not params
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.posts.append(body)
        assert len(self.server.posts) == 1
        assert body == {"fields": {"summary": TITLE, "description": BODY,
            "labels": [self.server.label], "issuetype": {"id": KIND["id"]}, "project": {"id": PROJECT["id"]}}}
        self.server.created = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%S.000%z")
        if mode == "lost":
            self.close_connection = True
            return
        return self.respond(IDENTITY if mode == "bad-ack" else self.identity(), 201)

    def do_GET(self):
        action, params, mode = self.request_info()
        if action == "serverInfo":
            assert not params
            return self.respond({"deploymentType": "Cloud" if mode == "cloud" else "Data Center",
                "baseUrl": "https://different.invalid" if mode == "wrong-site" else self.server.base})
        if action == "myself":
            account = user("OTHER") if mode == "actor" else user()
            if mode == "inactive":
                account["active"] = False
            if mode == "mixed-actor":
                account["accountId"] = POSTING
            return self.respond(account)
        if action == "project/10003":
            assert params == {"expand": ["issueTypes"]}
            project = {**PROJECT, "issueTypes": [KIND], "self": self.server.base + "/rest/api/2/project/10003"}
            project.update({"wrong-project": {"id": "222"}, "project-url": {"self": "https://wrong.invalid/"},
                            "key": {"key": "ELSE"}, "type": {"issueTypes": []}, "archived": {"archived": True},
                            "subtask": {"issueTypes": [{**KIND, "subtask": True}]}}.get(mode, {}))
            return self.respond(project)
        if action == "mypermissions":
            assert params == {"projectId": ["10003"], "permissions": ["BROWSE_PROJECTS,CREATE_ISSUES"]}
            if mode == "withdrawn":
                self.server.withdraw()
                self.server.withdrawn = True
            return self.respond({"permissions": {key: {"key": key, "havePermission": key != mode}
                                                for key in ("CREATE_ISSUES", "BROWSE_PROJECTS")}})
        if action == "search":
            assert params == {"jql": [f'project = 10003 AND labels = "{self.server.label}"'],
                              "fields": ["id,key"], "maxResults": ["2"]}
            search = {"startAt": 0, "maxResults": 2, "total": 1, "issues": [self.identity()]}
            search.update({"start": {"startAt": 1}, "higher-total": {"total": 2}, "empty": {"issues": []},
                           "next": {"nextPageToken": "more"},
                           "multiple": {"issues": [self.identity(), self.identity("672", "OPS-8")]},
                           "wrong-search-url": {"issues": [IDENTITY]}}.get(mode, {}))
            if mode == "missing-total":
                del search["total"]
            return self.respond(search)
        if action == "issue/OPS-7":
            assert params == {"fields": ["project,summary,updated,assignee,status,resolution"]}
            return self.respond({**self.identity(), "fields": {"project": PROJECT,
                "summary": TITLE, "updated": self.server.created, "assignee": user(JiraDataCenter.actor),
                "status": {"id": "304", "statusCategory": {"key": "new"}}, "resolution": None}})
        assert action == "issue/671"
        assert params == {"fields": ["project,issuetype,summary,description,labels,creator,created"]}
        fields = {"project": PROJECT, "issuetype": KIND, "summary": TITLE, "description": BODY,
                  "labels": [self.server.label], "creator": user(name="renamed-user"), "created": self.server.created}
        fields.update({"edited": {"description": "changed"}, "moved": {"project": {**PROJECT, "id": "2"}},
                       "retyped": {"issuetype": {**KIND, "id": "3"}}, "creator": {"creator": user("OTHER", "new")},
                       "reused-login": {"creator": user("OTHER")}, "mixed": {"creator": {**user(), "accountId": POSTING}},
                       "changed-label": {"labels": []}, "old": {"created": "2020-01-01T00:00:00Z"},
                       "adf": {"description": {"type": "doc", "version": 1, "content": []}}}.get(mode, {}))
        row = self.identity()
        if mode == "wrong-self":
            row["self"] = "https://other.invalid/rest/api/2/issue/671"
        return self.respond({**row, "fields": fields})


def prepare(api, origin, server, cross_reader=False):
    base = f"http://127.0.0.1:{server.server_port}"
    server.base = base + "/jira"
    team, model = setup(api, origin)
    server.scope = {"jira_dc_site": server.base, "author_id": AUTHOR, "project_key": "OPS",
                    "project_id": PROJECT["id"], "issue_type_id": KIND["id"], "issue_type": KIND["name"]}
    config = {"team_id": team, "label": "Operations server", "credential": "loopback-fixture",
              "preset": "jira_data_center_issue_publisher", "endpoint": server.base}
    refused(lambda: api("connections/preset", {**config, "endpoint": base + JIRA_PATH}), 422)
    refused(lambda: api("connections/preset", {**config, "endpoint": "https://example.atlassian.net"}), 422)
    connection = api("connections/preset", config)["id"]
    grant = {"connection": connection, "capability": CAP, "resource": PROJECT["id"], "require_review": True,
             "arguments": {k: [v] for k, v in server.scope.items() if k != "project_id"}}

    def bind(spec):
        return api("bindings", {"team_id": team, "grant": spec})["id"]

    for field, wrong in (("jira_dc_site", base), ("author_id", "desk-user"), ("author_id", POSTING)):
        refused(lambda: bind({**grant, "arguments": {**grant["arguments"], field: [wrong]}}), 422)
    refused(lambda: bind({**grant, "require_review": False}), 422)
    cloud = api("connections/preset", {**config, "label": "Cloud",
        "preset": "jira_cloud_issue_publisher", "endpoint": base + JIRA_PATH})["id"]
    refused(lambda: bind({**grant, "connection": cloud}), 403)
    path, employee, target = direct_task(api, origin, server, team, model, CAP, bind(grant))
    assert target["jira_data_center"] == server.scope and target["connection"] == connection
    assert all(field not in target for field in ("jira_cloud", "linear", "repository"))
    if cross_reader:
        seat, reader, _ = provision_tracker(api, base, JiraDataCenter)
        server.preview = lambda: api("issue-imports", {"action": "preview", "draft": {
            "seat_id": seat, "connection": reader, "number": "OPS-7", "title": "Triage",
            "instructions": "Check the deadline."}})
    return path, employee, {"revision": 1, "connection": connection, "title": TITLE, "body": BODY}


def proposal(api, path, server):
    review = api(path)["review"]
    assert PRIVATE not in str(review) and "Private client" not in str(review)
    effect = review["effect"]
    assert effect["capability"] == CAP and effect["target"]["resource"] == PROJECT["id"]
    server.label = effect["arguments"]["label"]
    assert re.fullmatch(r"oe-pub-[0-9a-f]{32}", server.label)
    assert effect["arguments"] == {**{k: v for k, v in server.scope.items() if k != "project_id"},
                                   "title": TITLE, "body": BODY, "label": server.label}
    assert not server.calls
    return review


def verify(api, path, employee, server, *, team_member=False):
    status = api(path + "/issue-publication")
    published = status["published"]
    assert published["issue_id"] == "671" and published["number"] == "OPS-7"
    assert published["jira_data_center"] == server.scope and not status["choices"]
    assert "jira_cloud" not in published
    detail = api(path)
    receipt, = detail["receipts"]
    assert detail["task"]["state"] == "queued"
    assert receipt["verified"] and receipt["evidence"] == {
        "operation": CAP, "number": "OPS-7", "issue_id": "671", "label": server.label,
        "jira_dc_site": server.base, "project_id": PROJECT["id"], "issue_type_id": KIND["id"],
        "author_id": AUTHOR, "title_sha256": sha256(TITLE.encode()).hexdigest(),
        "body_sha256": sha256(BODY.encode()).hexdigest(),
    }
    assert employee.call(path, prefix="")["receipts"] == ([receipt] if team_member else [])
    assert len(server.posts) == 1


def exercise(args, mode):
    with company(args, DataCenter) as (api, origin, _, worker, server):
        path, employee, draft = prepare(api, origin, server, cross_reader=mode == "lost")
        create = path + "/issue-publication"
        api(create, draft)
        review = proposal(api, path, server)
        approval = "proposals/" + review["id"] + "/approve"
        digest = {"digest": review["digest"]}
        refused(lambda: api(create, draft), 409)
        refused(lambda: employee.call(approval, digest, prefix=""), 403, 404)
        refused(lambda: api(approval, {"digest": "wrong"}), 409)
        if mode in ("decline", "revoke"):
            pending = api(create)["pending"]
            if mode == "revoke":
                api("access/connection/" + draft["connection"] + "/revoke", method="POST")
                assert api(path)["review"] is None
                refused(lambda: api(approval, digest), 403, 404, 409)
                assert api(create)["pending"] == pending
            api(create + "/decline", pending)
            assert api(path)["task"]["state"] == "queued" and not server.calls
            refused(lambda: api(create, draft), 409)
            print("PASS:", mode, "pending work released without any provider request")
            return
        api(approval, digest)
        assert not server.calls
        server.mode = mode
        worker()
        detail = api(path)
        if mode in STOP:
            if mode == "withdrawn":
                assert server.withdrawn
            assert detail["task"]["state"] == "waiting" and not detail["receipts"] and not server.posts
            print("PASS: no write:", mode)
            return
        assert server.calls[:5] == ["serverInfo", "myself", "project/10003", "mypermissions", "issue"]
        assert len(server.posts) == 1
        if mode in UNCERTAIN:
            assert detail["task"]["state"] == "needs_reconciliation" and not detail["receipts"]
            worker()
            assert len(server.posts) == 1
            check = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
            if mode == "lost":
                refused(server.preview, 409)
                for mismatch in BAD_PROOFS:
                    server.mode = mismatch
                    assert not api(check, method="POST")["verified"], mismatch
                    assert len(server.posts) == 1 and not api(path)["receipts"]
            server.mode = ""
            assert api(check, method="POST")["verified"]
            assert server.calls[-5:] == ["serverInfo", "myself", "project/10003", "search", "issue/671"]
        verify(api, path, employee, server)
        refused(lambda: api(create, draft), 409)
        if mode == "lost":
            refused(server.preview, 409)
            assert len(api("tasks")["items"]) == 1
        print("PASS:", mode or "confirmed", "one v2 issue and verified receipt after a login rename")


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
        cli.error("Use assertions and a private directory outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for mode in ("", "revoke", "decline", *UNCERTAIN, *STOP):
        exercise(args, mode)
    if args.browser:
        browser_review(args, handler=DataCenter, setup_task=prepare, check_proposal=proposal,
                       check_receipt=verify, capability=CAP, tracker="Jira Data Center",
                       ids=lambda server: (server.base, AUTHOR))
