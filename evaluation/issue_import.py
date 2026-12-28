"""Review and recover GitHub, Jira and Linear assignments in the local composer."""

import argparse
from contextlib import nullcontext
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import tempfile
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from jsonschema import Draft202012Validator, FormatChecker
from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving
from issue_publication import ISSUE, REPO, ROOT, Tracker, seed
from fixture_browser import Desk

TITLE = "Confirm the dispatch date"
NOTE = "Check shipping and flag any conflict before Friday."
PRIVATE = "Private issue text. Do not import this."
CLOUD = "9f37ad9f-062d-4c87-8acd-e4d4dbcbb422"
JIRA_PATH = "/ex/jira/" + CLOUD
ACCOUNT = "worker:41"
SCHEMA = json.loads((ROOT / "schemas/runtime-v1.json").read_text())


def validate(name, payload):
    schema = dict(SCHEMA, **{"$ref": "#/$defs/" + name})
    Draft202012Validator(schema, format_checker=FormatChecker()).validate(payload)
    return payload


class GitHub(Tracker):
    provider, label, actor, captures = "github.issues", "GitHub", "colleague", "core"

    def do_GET(self):
        assert self.path == ISSUE
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.headers["Cache-Control"] == "no-cache"
        self.server.reads += 1
        self.respond({
            "id": 671, "number": 7, "state": "open", "title": PRIVATE, "body": PRIVATE,
            "updated_at": "2026-10-11T10:00:00Z",
            "repository_url": self.server.base + REPO, "url": self.server.base + ISSUE,
            "assignees": [{"login": self.server.login, "id": 106}],
        })

    def do_POST(self):
        self.server.writes += 1
        self.respond({}, 405)


class JiraCloud(GitHub):
    provider, label, actor, captures = "jira.cloud", "Jira Cloud", ACCOUNT, "core-jira"
    preset, prefix, mapping = "jira_cloud", JIRA_PATH, ACCOUNT

    def do_GET(self):
        url = urlsplit(self.path)
        assert url.path == JIRA_PATH + "/rest/api/3/issue/OPS-7"
        fields = parse_qs(url.query)
        owner = fields == {"fields": ["assignee"]}
        assert owner or fields == {"fields": ["project,summary,updated,assignee,status,resolution"]}
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.headers["Cache-Control"] == "no-cache"
        self.server.reads += 1
        user = {"accountId": self.server.login, "displayName": PRIVATE, "active": True, "accountType": "atlassian"}
        if owner:
            return self.respond({"id": "671", "key": "OPS-7", "fields": {"assignee": user}})
        self.respond({"id": "671", "key": "OPS-7", "fields": {
            "project": {"key": "OPS", "id": "10003"}, "summary": PRIVATE,
            "updated": "2026-10-11T10:00:00.000+0000",
            "status": {"id": "304", "statusCategory": {"key": "new"}}, "resolution": None,
            "assignee": user,
        }})


class JiraDataCenter(GitHub):
    provider, label, actor, captures = "jira.data_center", "Jira Data Center", "JIRAUSER103", "core-dc"
    preset, prefix, mapping = "jira_data_center", "/jira", "jira-key:" + actor

    def do_GET(self):
        url = urlsplit(self.path)
        assert url.path == self.prefix + "/rest/api/2/issue/OPS-7"
        fields = parse_qs(url.query)
        owner = fields == {"fields": ["project,assignee"]}
        assert owner or fields == {"fields": ["project,summary,updated,assignee,status,resolution"]}
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.headers["Cache-Control"] == "no-cache"
        self.server.reads += 1
        result = {
            "project": {"key": "OPS", "id": "10003"},
            "assignee": {"key": self.server.login, "name": "local-colleague", "active": True},
        }
        if not owner:
            result.update(summary=PRIVATE, updated="2026-10-11T10:00:00.000+0200",
                          resolution=None, status={"id": "3", "statusCategory": {"key": "indeterminate"}})
        self.respond({"id": "671", "key": "OPS-7", "fields": result,
                      "self": self.server.base + self.prefix + "/rest/api/2/issue/671"})


class Linear(GitHub):
    provider, label, captures = "linear", "Linear", "core-linear"
    actor = mapping = "10fef14c-7cab-4884-9a42-c80f36584ed6"
    preset, prefix = "linear", ""
    team = "cdee3345-cda0-4f16-bef6-90df00828d2d"
    workspace = "24ff4b15-8c15-46f5-953d-5a7cb32a890a"
    reader = "4f6944a8-de76-4896-828f-34a909bb6cb2"
    item = "9f37ad9f-062d-4c87-8acd-e4d4dbcbb422"

    def do_POST(self):
        assert self.path == "/graphql"
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.headers["Cache-Control"] == "no-cache"
        request = json.loads(self.rfile.read(int(self.headers["content-length"])))
        assert set(request) == {"query", "variables"} and "loopback-fixture" not in str(request)
        query = request["query"]
        if not query.startswith("query ") or "mutation" in query:
            self.server.writes += 1
            return self.respond({}, 405)
        assert "description" not in query
        organization = {"id": self.workspace}
        viewer = {"id": getattr(self.server, "reader", self.reader), "isMe": True,
                  "active": True, "app": False, "organization": organization}
        team = {"id": self.team, "key": "OPS", "organization": organization, "archivedAt": None}
        if query.startswith("query OpenEmployeeAssignmentScope("):
            assert request["variables"] == {"id": self.team}
            self.server.scopes += 1
            return self.respond({"data": {"viewer": viewer, "team": team}})
        owner = query.startswith("query OpenEmployeeAssignmentOwner(")
        assert owner or query.startswith("query OpenEmployeeAssignmentReview(")
        assert ("title" in query) == ("updatedAt" in query) == (not owner)
        assert request["variables"] == {"id": "OPS-7"}
        self.server.reads += 1
        issue = {
            "id": self.item, "identifier": "OPS-7", "team": team, "archivedAt": None,
            "state": {"id": "766c0f34-1614-40da-bbe3-a9fd35cce475", "type": "started"},
            "assignee": {"id": self.server.login, "active": True, "app": False, "organization": organization},
        }
        if not owner:
            issue.update(title=PRIVATE, updatedAt="2026-12-12T08:30:45.231Z")
        self.respond({"data": {"viewer": viewer, "issue": issue}})


def provision_tracker(api, base, tracker):
    team = api("teams", {"label": "Customer operations"})["id"]
    model = api("models", {"profile": {
        "label": "Loopback", "endpoint": base + "/model", "model": "fixture",
        "max_call_micros": 0, "data": {"scope": "all_authorized"},
    }})["id"]
    connection = api("connections/preset", {
        "team_id": team, "label": "Delivery desk", "preset": tracker.preset,
        "credential": "loopback-fixture", "endpoint": base + tracker.prefix,
    })["id"]
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = ["tracker.issue.read"]
    binding = api("bindings", {"team_id": team, "grant": {
        "connection": connection, "capability": "tracker.issue.read", "resource": "OPS-7",
        "require_review": False, "arguments": {},
    }})["id"]
    deployment = {
        "team_id": team, "name": "Sam Rivera", "role": role["role"], "mode": "supervised",
        "digest": api("roles", role)["digest"], "primary": model, "bindings": [binding],
    }
    seat = api("seats", deployment)["id"]
    if tracker is Linear:
        assert api(f"seats/{seat}/issue-imports") == []
        scope = {"local_team": team, "workspace_id": tracker.workspace, "team_id": tracker.team,
                 "team_key": "OPS", "reader_id": tracker.reader}
        endpoint = f"connections/{connection}/linear-assignment"
        assert validate("LinearAssignmentScope", api(endpoint, scope)) == api(endpoint) == scope
        assert api(f"seats/{seat}/issue-imports") == []
    api(f"connections/{connection}/tracker-assignees", {"seat_id": seat, "external_actor": tracker.mapping})
    return seat, connection, deployment


def seed_tracker(api, base, tracker):
    seat, _, _ = provision_tracker(api, base, tracker)
    task = api("tasks", {"seat_id": seat, "title": "Review the delivery calendar", "input": {}})
    return "tasks/" + task["id"]


def exercise(desk, origin, token, api, server, during_refresh=None):
    tracker = server.RequestHandlerClass
    keyed = tracker is not GitHub
    prior = api(seed_tracker(api, server.base, tracker) if keyed else seed(api, server.base))["task"]
    seat = prior["seat_id"]
    choices = validate("IssueImportChoices", api("seats/" + seat + "/issue-imports"))
    assert len(choices) == 1 and PRIVATE not in json.dumps(choices)
    with desk.session(origin, token) as page:
        if desk.args.screenshots:
            # Full resolution captures can stall on a shared runner during compilation.
            page.set_default_timeout(30_000)
        loc = page.locator
        submits = []

        def submitted(request):
            path = urlsplit(request.url).path
            if request.method == "POST" and path in ("/api/v1/tasks", "/api/v1/routed-tasks", "/api/v1/issue-imports"):
                submits.append((path, request.post_data_json.get("action")))

        def title_with_enter(title):
            field = loc("#title")
            for blank in ("", "   "):
                field.fill(blank)
                field.press("Enter")
                expect(field).to_be_focused()
                if blank:
                    expect(field).to_have_attribute("aria-invalid", "true")
                    expect(loc("#title-error")).to_contain_text("Enter a task title")
                else:
                    assert field.evaluate("item => item.validity.valueMissing")
                expect(loc("#send")).to_be_enabled()
                assert not submits
            field.fill(title)
            expect(field).not_to_have_attribute("aria-invalid", "true")
            expect(loc("#title-error")).to_be_hidden()
            field.press("Enter")

        page.on("request", submitted)
        loc("#new-task").press("Enter")
        loc("#title").fill(TITLE)
        loc("#seat").select_option(seat)
        expect(loc("#issue-work-option")).to_be_enabled()
        expect(loc("#issue-work-option")).to_have_text("Assigned " + tracker.label + " issue")
        expect(loc("#assignment-kind")).to_have_value("standard")
        expect(loc("#issue-picker")).to_be_hidden()
        loc("#task-instructions").fill(NOTE)
        loc("#assignment-kind").select_option("issue")
        loc("#issue-address").select_option(index=1)
        expect(loc("#issue-address option:checked")).to_contain_text(tracker.label + " OPS-7" if keyed else "example/desk #7")
        expect(loc("#structured-input")).to_be_hidden()
        expect(loc("#send")).to_have_text("Review assignment")
        desk.record(page, "issue-import")
        assert server.reads == server.writes == 0
        review = loc("#issue-review")
        if tracker is Linear:
            def mismatch(route):
                assert route.request.post_data_json["action"] == "preview"
                response = route.fetch()
                assert response.status == 200
                preview = response.json()
                preview["linear"]["team_id"] = "ff0cf713-701d-44a0-9ff9-c23ad6242027"
                route.fulfill(response=response, json=preview)

            page.route("**/api/v1/issue-imports", mismatch, times=1)
            # Wait for the changed preview before timing the UI response.
            with page.expect_response("**/api/v1/issue-imports") as changed:
                loc("#send").press("Enter")
            assert changed.value.status == 200
            expect(loc("#assignment-error")).to_have_text("The tracker or assignment changed. Review the issue again.")
            expect(loc("#assignment-error")).to_be_visible()
            expect(review).to_be_hidden()
            assert server.reads == 1 and len(api("tasks")["items"]) == 1
            desk.record(page, "issue-scope-changed")
        expected_reads = 5 if tracker is Linear else 4
        submits.clear()
        with page.expect_response("**/api/v1/issue-imports") as observed:
            title_with_enter(TITLE)
        response = observed.value
        request = validate("IssueImportRequest", response.request.post_data_json)
        reviewed = validate("IssueImportOutcome", response.json())
        assert reviewed["status"] == "review" and reviewed["draft"] == request["draft"]
        assert PRIVATE not in json.dumps(reviewed)
        expect(review.locator("h3")).to_be_focused()
        assert submits == [("/api/v1/issue-imports", "preview")]
        assert len(api("tasks")["items"]) == 1 and server.writes == 0
        expect(review).to_contain_text(TITLE)
        expect(review).to_contain_text(NOTE)
        expect(review).to_contain_text(tracker.actor if keyed else "@colleague")
        if tracker is Linear:
            expect(review.locator("dl")).to_contain_text("Sam Rivera")
            expect(review.locator("dl")).not_to_contain_text(tracker.actor)
            expect(review).not_to_contain_text("Jira")
            expect(review).not_to_contain_text("GitHub")
            desk.record(page, "issue-summary")
            review.locator("summary").press("Enter")
            expect(review.locator("details")).to_contain_text("Linear user ID: " + tracker.actor)
            expect(review).to_contain_text("Permanent ID " + tracker.item)
            expect(review).to_contain_text("Workspace: " + tracker.workspace)
            expect(review).to_contain_text("Reader: " + tracker.reader)
            expect(review).to_contain_text("Linear team: OPS / " + tracker.team)
        elif keyed:
            expect(review).not_to_contain_text("GitHub")
            review.locator("summary").press("Enter")
            expect(review).to_contain_text(CLOUD if tracker is JiraCloud else server.base + tracker.prefix)
            if tracker is JiraDataCenter:
                expect(review).to_contain_text("User key")
                expect(review).not_to_contain_text("local-colleague")
                expect(review).not_to_contain_text("Jira Cloud")
            expect(review).to_contain_text("Permanent ID 671")
        expect(review).not_to_contain_text(PRIVATE)
        expect(review).not_to_contain_text("loopback-fixture")
        desk.record(page, "issue-assignment")
        submit = review.get_by_role("button", name="Assign task", exact=True)
        if tracker is Linear:
            page.set_viewport_size({"width": 320, "height": 830})
            expect(submit).to_be_in_viewport(ratio=1)
        server.login = "ee197583-2fe3-4dbc-94c4-cdbf266edb75" if tracker is Linear else "unmapped"
        submit.press("Enter")
        expect(review.get_by_role("alert")).to_be_focused()
        expect(submit).to_be_hidden()
        assert len(api("tasks")["items"]) == 1
        if tracker is Linear:
            expect(review.get_by_role("alert")).to_be_in_viewport(ratio=1)
            expect(review.get_by_role("button", name="Edit task")).to_be_in_viewport(ratio=1)
            desk.record(page, "issue-reassigned")
            page.set_viewport_size({"width": 1360, "height": 900})
        review.get_by_role("button", name="Edit task").press("Enter")
        expect(loc("#issue-address")).to_be_focused()
        expect(loc("#task-instructions")).to_have_value(NOTE)
        server.login = tracker.actor
        loc("#send").press("Enter")
        expect(submit).to_be_visible()
        receipts, accepted = [], []

        def interrupt(route):
            if route.request.method != "POST":
                return route.continue_()
            receipts.append(validate("IssueImportRequest", route.request.post_data_json))
            assert receipts[-1]["action"] == "confirm"
            if len(receipts) == 1:
                reply = route.fetch()
                assert reply.status == 200
                accepted.append(validate("IssueImportOutcome", reply.json()))
                return route.abort()
            return route.continue_()

        page.route("**/api/v1/issue-imports", interrupt)
        # The first POST must commit before its reply is dropped. Wait for
        # that network event before checking focus on the recovery controls.
        with page.expect_event("requestfailed", predicate=lambda req:
                               req.method == "POST" and req.url == origin + "/api/v1/issue-imports"):
            submit.press("Enter")
        assert len(accepted) == 1
        expect(review.get_by_role("alert")).to_be_focused()
        desk.record(page, "issue-recovery")
        board = origin + "/api/v1/task-board?snapshot=true"
        delayed = []
        if during_refresh:
            page.route(board, lambda route: delayed.append(route), times=1)
        with (page.expect_response("**/api/v1/issue-imports") as retried,
              page.expect_request(board) if during_refresh else nullcontext()):
            review.get_by_role("button", name="Retry confirmation").press("Enter")
        assert accepted == [validate("IssueImportOutcome", retried.value.json())]
        if during_refresh:
            expect(loc("#assignment-dialog")).to_be_hidden()
            if during_refresh == "task":
                loc(f'#tasks [data-task="{prior["id"]}"]').press("Enter")
                expect(loc("#detail .task-summary h3")).to_have_text(prior["title"])
            else:
                loc("#new-task").press("Enter")
                loc("#title").fill("Separate follow-up")
            with page.expect_response(board):
                delayed.pop().continue_()
            expect(loc("#tasks")).to_contain_text(TITLE)
            if during_refresh == "task":
                expect(loc("#detail .task-summary h3")).to_have_text(prior["title"])
                expect(loc("#detail-notice")).not_to_contain_text("issue assigned")
            else:
                expect(loc("#task-dialog")).to_be_hidden()
                expect(loc("#title")).to_have_value("Separate follow-up")
                expect(loc("#title")).to_be_focused()
            assert len(receipts) == 2 and receipts[0] == receipts[1]
            assert len(api("tasks")["items"]) == 2 and server.reads == expected_reads and not server.writes
            print("PASS: the delayed tracker refresh preserved the newer " + during_refresh)
            return
        expect(loc("#task-dialog")).to_be_visible()
        expect(loc("#detail")).to_contain_text(TITLE)
        expect(loc("#detail-notice")).to_have_text(tracker.label + " issue assigned.")
        expect(loc("#detail")).not_to_contain_text(PRIVATE)
        assert len(receipts) == 2 and receipts[0] == receipts[1]
        assert server.reads == expected_reads and server.writes == 0
        tasks = api("tasks")["items"]
        assert len(tasks) == 2
        imported = next(t for t in tasks if t["id"] != prior["id"])
        assert accepted == [{"status": "imported", "task_id": imported["id"]}]
        link = api("tasks/" + imported["id"] + "/tracker")
        assert link["external_item"] == ("OPS-7" if keyed else "7")
        assert link["upstream_id"] == (tracker.item if tracker is Linear else "671")
        assert link["provider"] == tracker.provider
        if keyed:
            assert link["upstream_assignee"] == tracker.mapping
        assert not link["fresh"]
        loc("#task-dialog").press("Escape")
        loc("#new-task").press("Enter")
        expect(loc("#assignment-kind")).to_have_value("standard")
        expect(loc("#issue-picker")).to_be_hidden()
        loc("#seat").select_option(seat)
        submits.clear()
        title_with_enter("Ordinary assignment")
        expect(loc("#detail")).to_contain_text("Ordinary assignment")
        assert submits == [("/api/v1/tasks", None)]
        assert len(api("tasks")["items"]) == 3 and server.reads == expected_reads
        assert server.scopes == int(tracker is Linear)
        print(tracker.label + ": Enter sent no blank tasks, one preview and one ordinary assignment; "
              "changed assignment, lost confirmation and exact retry passed.")


def check(args, tracker, during_refresh=None):
    with (database(args) as (env, token), tempfile.NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), tracker) as server, sync_playwright() as pw):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        server.base = f"http://127.0.0.1:{server.server_port}"
        server.reads = server.writes = server.scopes = 0
        server.login = tracker.actor
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        try:
            with serving(args.binary, env) as origin:
                admin = Api(origin, token)

                def api(path, data=None):
                    return admin.call(path, data, prefix="")

                label = tracker.captures + ("-" + during_refresh if during_refresh else "")
                exercise(Desk(args, browser, "core", label=label), origin, token, api, server, during_refresh)
        finally:
            browser.close()
            server.shutdown()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    access = cli.add_mutually_exclusive_group(required=True)
    access.add_argument("--port", type=int)
    access.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Use a private folder outside the repository and run without Python optimization.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for tracker in (GitHub, JiraCloud, JiraDataCenter, Linear):
        check(args, tracker)
    for visit in ("task", "draft"):
        check(args, GitHub, visit)
