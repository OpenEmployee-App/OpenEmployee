"""Direct Jira Cloud publication using an isolated company and a loopback v3 service."""

from argparse import ArgumentParser
from datetime import UTC, datetime
from hashlib import sha256
import json
from pathlib import Path
import re
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api
from issue_creation import BODY, PRIVATE, TITLE, open_tracker
from issue_import import ACCOUNT, CLOUD, JIRA_PATH, JiraCloud, provision_tracker
from issue_publication import ROOT, Tracker
from linear_issue_creation import company, refused
from fixture_browser import Desk

CAP = "tracker.jira.cloud.issue.create"
POSTING = "557058:5b58f26f"
PROJECT = {"id": "10003", "key": "OPS"}
KIND = {"id": "10001", "name": "Task", "subtask": False}
SCOPE = {"cloud_id": CLOUD, "project_id": PROJECT["id"], "project_key": "OPS",
         "issue_type": KIND["name"], "issue_type_id": KIND["id"], "author_id": POSTING}
IDENTITY = {"id": "671", "key": "OPS-7"}
DOC = {"version": 1, "type": "doc", "content": [
    {"type": "paragraph", "content": [{"type": "text", "text": line}]} for line in BODY.splitlines()
]}


def actor(account=POSTING):
    return {"accountId": account, "accountType": "atlassian", "active": True}


class Jira(Tracker):
    def request_info(self):
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.headers["Cache-Control"] == "no-cache"
        url = urlsplit(self.path)
        prefix = JIRA_PATH + "/rest/api/3/"
        assert url.path.startswith(prefix) and PRIVATE not in self.path
        action = url.path.removeprefix(prefix)
        self.server.calls.append(action)
        return action, parse_qs(url.query), self.server.mode

    def do_POST(self):
        action, params, mode = self.request_info()
        assert action == "issue" and params == {}
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.posts.append(payload)
        assert len(self.server.posts) == 1
        assert payload == {"fields": {"project": {"id": PROJECT["id"]}, "issuetype": {"id": KIND["id"]},
                                      "summary": TITLE, "description": DOC, "labels": [self.server.label]}}
        self.server.created = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%S.%f%z")
        if mode == "lost":
            self.close_connection = True
            return
        result = dict(IDENTITY)
        if mode == "bad-ack":
            result["key"] = "ELSE-77"
        if mode == "partial-ack":
            result["errors"] = {"summary": "unconfirmed"}
        return self.respond(result, 201)

    def do_GET(self):
        action, params, mode = self.request_info()
        if action == "myself":
            assert params == {}
            account = actor()
            if mode == "inactive":
                account["active"] = False
            if mode == "app":
                account["accountType"] = "app"
            return self.respond(actor("other") if mode == "actor" else account)
        if action == "project/10003":
            assert params == {"expand": ["issueTypes"]}
            result = {**PROJECT, "issueTypes": [KIND], "archived": False}
            result.update({"project": {"id": "111"}, "key": {"key": "ELSE"},
                           "archived": {"archived": True}, "type": {"issueTypes": []},
                           "subtask": {"issueTypes": [{**KIND, "subtask": True}]}}.get(mode, {}))
            return self.respond(result)
        if action == "mypermissions":
            assert params == {"projectId": ["10003"], "permissions": ["BROWSE_PROJECTS,CREATE_ISSUES"]}
            if mode == "withdrawn":
                self.server.withdraw()
                self.server.withdrawn = True
            return self.respond({"permissions": {key: {"key": key, "havePermission": key != mode}
                                                for key in ("CREATE_ISSUES", "BROWSE_PROJECTS")}})
        if action == "search/jql":
            assert params == {"jql": [f'project = 10003 AND labels = "{self.server.label}"'],
                              "fields": ["id,key"], "maxResults": ["2"]}
            search = {"isLast": mode != "paged", "issues": [IDENTITY]}
            if mode == "missing":
                search["issues"] = []
            if mode == "ambiguous":
                search["issues"].append({"key": "OPS-8", "id": "672"})
            if mode == "next":
                search["nextPageToken"] = "more"
            if mode == "warning":
                search["warningMessages"] = ["partial"]
            return self.respond(search)
        if action in ("issue/OPS-7", "issue/OPS-8"):
            assert params == {"fields": ["project,summary,updated,assignee,status,resolution"]}
            address = {"key": "OPS-8", "id": "672"} if action.endswith("8") else IDENTITY
            return self.respond({**address, "fields": {
                "project": PROJECT, "summary": TITLE, "updated": self.server.created, "assignee": actor(ACCOUNT),
                "status": {"id": "304", "statusCategory": {"key": "new"}}, "resolution": None}})
        assert action == "issue/671"
        assert params == {"fields": ["project,issuetype,summary,description,labels,creator,created"]}
        fields = {"project": PROJECT, "issuetype": KIND, "summary": TITLE, "description": DOC,
                  "labels": [self.server.label], "creator": actor(), "created": self.server.created}
        fields.update({"edited": {"description": {"type": "doc", "version": 1, "content": []}},
                       "moved": {"project": {**PROJECT, "id": "41"}}, "old": {"created": "2020-01-01T00:00:00Z"},
                       "creator": {"creator": actor("someone-else")}, "renamed": {"summary": "Different"},
                       "retyped": {"issuetype": {**KIND, "name": "Incident"}}, "label": {"labels": []}}.get(mode, {}))
        result = {**IDENTITY, "fields": fields}
        if mode == "other-id":
            result["id"] = "672"
        if mode == "partial":
            result["errorMessages"] = ["not complete"]
        return self.respond(result)


def setup(api, origin):
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Support"})["id"]
    model = api("models", {"profile": {"label": "Local", "endpoint": origin + "/unused",
               "model": "unused", "max_call_micros": 0, "data": {"scope": "all_authorized"}}})["id"]
    return team, model


def direct_task(api, origin, server, team, model, capability, binding):
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = [capability]
    seat = api("seats", {"team_id": team, "name": "Taylor Lee", "role": role["role"], "mode": "supervised",
               "digest": api("roles", role)["digest"], "primary": model, "bindings": [binding]})["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    person = api("employees", {"label": "Requester"})["id"]
    api(f"seats/{seat}/requesters", {"allowed": True, "employee_id": person})
    server.withdraw = lambda: api(f"seats/{seat}/requesters", {"allowed": False, "employee_id": person})
    employee = Api(origin, api(f"employees/{person}/session", {})["token"])
    task = employee.call("tasks", {"seat_id": seat, "title": "Private client",
                                   "input": {"request": PRIVATE}}, prefix="")["id"]
    path = "tasks/" + task
    assert api(path)["review"] is None
    assert employee.call(path + "/issue-publication", prefix="", missing_ok=True) is None
    target, = api(path + "/issue-publication")["choices"]
    return path, employee, target


def prepare(api, origin, server, cross_reader=False):
    base = f"http://127.0.0.1:{server.server_port}"
    team, model = setup(api, origin)
    config = {"team_id": team, "label": "Support project", "credential": "loopback-fixture",
              "preset": "jira_cloud_issue_publisher", "endpoint": base + JIRA_PATH}
    refused(lambda: api("connections/preset", {**config, "endpoint": base + "/jira"}), 422)
    connection = api("connections/preset", config)["id"]
    grant = {"connection": connection, "capability": CAP, "resource": PROJECT["id"], "require_review": True,
             "arguments": {k: [v] for k, v in SCOPE.items() if k != "project_id"}}

    def bind(spec):
        return api("bindings", {"team_id": team, "grant": spec})["id"]

    refused(lambda: bind({**grant, "require_review": False}), 422)
    refused(lambda: bind({**grant, "arguments": {**grant["arguments"], "cloud_id": [str(uuid4())]}}), 422)
    dc = api("connections/preset", {**config, "label": "Server", "preset": "jira_data_center",
                                    "endpoint": base + "/jira"})["id"]
    refused(lambda: bind({**grant, "connection": dc}), 403)
    path, employee, target = direct_task(api, origin, server, team, model, CAP, bind(grant))
    assert target["jira_cloud"] == SCOPE and target["connection"] == connection
    assert "repository" not in target and "linear" not in target
    if cross_reader:
        desk, reader, deployment = provision_tracker(api, base, JiraCloud)
        reader_two = api("connections/preset", {"team_id": deployment["team_id"], "label": "Other reader",
            "preset": "jira_cloud", "endpoint": base + JIRA_PATH, "credential": "loopback-fixture"})["id"]
        binding = api("bindings", {"team_id": deployment["team_id"], "grant": {
            "connection": reader_two, "capability": "tracker.issue.read", "resource": "OPS-8",
            "require_review": False, "arguments": {}}})["id"]
        second = api("seats", {**deployment, "name": "Scheduling", "bindings": [binding]})["id"]
        api(f"connections/{reader_two}/tracker-assignees", {"seat_id": second, "external_actor": ACCOUNT})

        def preview(key):
            target, route = (desk, reader) if key == "OPS-7" else (second, reader_two)
            return api("issue-imports", {"action": "preview", "draft": {
                "seat_id": target, "connection": route, "number": key,
                "title": "Already reported", "instructions": "Check the follow-up."}})

        server.preview = preview
    return path, employee, {"revision": 1, "connection": connection, "title": TITLE, "body": BODY}


def proposal(api, path, server):
    review = api(path)["review"]
    assert PRIVATE not in str(review) and "Private client" not in str(review)
    effect = review["effect"]
    assert effect["capability"] == CAP and effect["target"]["resource"] == PROJECT["id"]
    args = effect["arguments"]
    server.label = args["label"]
    assert re.fullmatch(r"oe-pub-[0-9a-f]{32}", server.label)
    assert args == {**{k: v for k, v in SCOPE.items() if k != "project_id"},
                    "title": TITLE, "body": BODY, "document": DOC, "label": server.label}
    assert not server.posts
    return review


def verify(api, path, employee, server, *, team_member=False):
    status = api(path + "/issue-publication")
    published = status["published"]
    assert published["number"] == "OPS-7" and published["issue_id"] == "671"
    assert published["jira_cloud"] == SCOPE and not status["choices"]
    record = api(path)
    proof, = record["receipts"]
    assert record["task"]["state"] == "queued"
    assert proof["verified"] and proof["evidence"] == {
        "operation": CAP, "issue_id": "671", "number": "OPS-7", "label": server.label,
        "cloud_id": CLOUD, "project_id": PROJECT["id"], "author_id": POSTING, "issue_type_id": KIND["id"],
        "title_sha256": sha256(TITLE.encode()).hexdigest(), "body_sha256": sha256(BODY.encode()).hexdigest(),
    }
    assert employee.call(path, prefix="")["receipts"] == ([proof] if team_member else [])
    assert len(server.posts) == 1


STOP = ("actor", "app", "inactive", "project", "key", "archived", "type", "subtask",
        "CREATE_ISSUES", "BROWSE_PROJECTS", "withdrawn")
UNCERTAIN = ("lost", "bad-ack", "partial-ack", "edited", "creator", "partial")
BAD_PROOF = ("missing", "paged", "next", "warning", "ambiguous", "other-id", "label", "moved",
             "retyped", "renamed", "old", "creator", "edited", "partial", "project", "actor")


def exercise(args, mode):
    with company(args, Jira) as (api, origin, token, worker, server):
        path, employee, draft = prepare(api, origin, server, cross_reader=mode == "lost")
        create = path + "/issue-publication"
        refused(lambda: api(create, {**draft, "body": "x\n" * 64 + "y"}), 422)
        api(create, draft)
        review = proposal(api, path, server)
        refused(lambda: api(create, draft), 409)
        approval = "proposals/" + review["id"] + "/approve"
        digest = {"digest": review["digest"]}
        refused(lambda: employee.call(approval, digest, prefix=""), 403, 404)
        refused(lambda: api(approval, {"digest": "wrong"}), 409)
        if mode == "decline":
            api(create + "/decline", api(create)["pending"])
            assert not api(path)["review"] and not server.posts
            refused(lambda: api(create, draft), 409)
            print("PASS: decline invalidated the original draft")
            return
        api(approval, digest)
        assert not server.calls
        server.mode = mode
        worker()
        detail = api(path)
        if mode in STOP:
            if mode == "withdrawn":
                assert server.withdrawn
            assert detail["task"]["state"] == "waiting" and not detail["receipts"]
            assert not server.posts
            print("PASS: no write:", mode)
            return
        assert len(server.posts) == 1 and server.calls[:4] == ["myself", "project/10003", "mypermissions", "issue"]
        if mode in UNCERTAIN:
            assert detail["task"]["state"] == "needs_reconciliation" and not detail["receipts"]
            worker()
            assert len(server.posts) == 1
            check = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
            if mode == "lost":
                refused(lambda: server.preview("OPS-7"), 409)
                refused(lambda: server.preview("OPS-8"), 409)
                for mismatch in BAD_PROOF:
                    server.mode = mismatch
                    assert not api(check, method="POST")["verified"], mismatch
                    assert not api(path)["receipts"] and len(server.posts) == 1
            server.mode = ""
            assert api(check, method="POST")["verified"]
            assert server.calls[-4:] == ["myself", "project/10003", "search/jql", "issue/671"]
        verify(api, path, employee, server)
        refused(lambda: api(create, draft), 409)
        if mode == "lost":
            refused(lambda: server.preview("OPS-7"), 409)
            assert server.preview("OPS-8")["status"] == "review"
            assert len(api("tasks")["items"]) == 1
            print("PASS: another reader admits an unrelated issue only after the outstanding write is resolved")
        print("PASS:", mode or "confirmed", "one issue, exact receipt, private evidence")


def browser_review(args, *, handler=Jira, setup_task=prepare, check_proposal=proposal, check_receipt=verify,
                   capability=CAP, tracker="Jira Cloud", ids=lambda _: (CLOUD, POSTING)):
    expect.set_options(timeout=15_000)
    with company(args, handler) as (api, origin, token, worker, server), sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        with desk.session(origin, token) as page:
            page.locator("[data-view=studio]").press("Enter")
            page.locator("#role-editor > summary").press("Enter")
            role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
            role["capabilities"] = []
            page.locator("#role-file").set_input_files({
                "name": "support.json", "mimeType": "application/json", "buffer": json.dumps(role).encode(),
            })
            # Loading the file is asynchronous and resets the drafts panel.
            page.wait_for_function(
                "pack => document.querySelector('#manifest').value === JSON.stringify(pack, null, 2)", arg=role
            )
            editor = page.locator("#role")
            options = editor.locator(".role-issue-options")
            if not options.evaluate("panel => panel.open"):
                options.locator(":scope > summary").press("Enter")
            jira = editor.get_by_role("combobox", name=tracker + " issues", exact=True)
            expect(jira).to_have_value("off")
            jira.select_option("selective")
            role["capabilities"] = [capability]
            assert json.loads(page.locator("#manifest").input_value()) == role
            expect(editor.get_by_label("Public issue title")).to_be_hidden()
            page.set_default_timeout(30_000)
            desk.record(page, "jira-setting")
            with page.expect_response("**/api/v1/roles") as saved:
                page.locator("#publish").press("Enter")
            assert saved.value.ok and saved.value.request.post_data_json == role
            expect(page.locator("#published-role")).to_contain_text(saved.value.json()["digest"][:12])
        path, employee, _ = setup_task(api, origin, server)
        with desk.session(origin, token) as page:
            panel = open_tracker(page)
            panel.get_by_role("button", name=f"Draft a {tracker} issue").press("Enter")
            expect(panel).to_contain_text("OPS")
            expect(panel).to_contain_text("Task")
            title = panel.get_by_label("Issue title", exact=True)
            body = panel.get_by_label("Description", exact=True)
            expect(title).to_have_value("")
            expect(body).to_have_value("")
            title.fill(TITLE)
            body.fill("x\n" * 64 + "y")
            submit = panel.get_by_role("button", name="Request approval")
            expect(submit).to_be_disabled()
            expect(panel).to_contain_text("64 lines")
            body.fill(BODY)
            page.set_default_timeout(30_000)
            desk.record(page, "jira-compose")
            submit.press("Enter")
            card = page.locator("#detail .action-review")
            expect(card).to_contain_text(f"Create a {tracker} issue?")
            expect(card).not_to_contain_text(PRIVATE)
            expect(card.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
            review = check_proposal(api, path, server)
            expect(card).to_contain_text(server.label)
            expect(card.get_by_role("button", name="Decline issue")).to_be_visible()
            details = card.locator(".jira-references")
            expect(details.locator("dl")).to_be_hidden()
            details.locator(":scope > summary").press("Enter")
            for name in (*ids(server), PROJECT["id"], KIND["id"], review["effect"]["target"]["connection"]):
                expect(details.locator("dl")).to_contain_text(name)
            details.locator(":scope > summary").press("Enter")
            desk.record(page, "jira-review")
            card.get_by_role("button", name="Approve issue").press("Enter")
            expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
        assert not server.posts
        server.mode = "lost"
        worker()
        assert len(server.posts) == 1 and api(path)["task"]["state"] == "needs_reconciliation"
        server.mode = ""
        with desk.session(origin, token) as page:
            page.locator("#tasks .task-row").press("Enter")
            page.get_by_role("button", name="Check result", exact=True).press("Enter")
            proof = page.locator("#detail .receipt-summary")
            expect(proof).to_contain_text(f"Created {tracker} OPS-7")
            proof.locator("summary").press("Enter")
            expect(proof.locator("pre")).to_contain_text(server.label)
            proof.locator("summary").press("Enter")
            page.set_default_timeout(30_000)
            desk.record(page, "jira-recovered")
        check_receipt(api, path, employee, server)
        browser.close()
        print("PASS: Role Studio, blank manual composer, exact approval and recovered issue in Work Desk")


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser")
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--postgres-socket", action="store_true", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Use assertions and a private directory outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for mode in ("", "decline", *STOP, *UNCERTAIN):
        exercise(args, mode)
    if args.browser:
        browser_review(args)
