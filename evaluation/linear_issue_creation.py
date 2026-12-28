"""Manual issue publication with an isolated PostgreSQL company and loopback Linear."""

from argparse import ArgumentParser
from contextlib import contextmanager
from datetime import UTC, datetime
from hashlib import sha256
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import subprocess
from tempfile import NamedTemporaryFile
from threading import Thread
from urllib.parse import urlsplit
from uuid import UUID, uuid4

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, RequestFailure, database, serving
from issue_creation import BODY, PRIVATE, TITLE, open_tracker
from issue_publication import ROOT, Tracker
from fixture_browser import Desk

CAP = "tracker.linear.issue.create"
WORKSPACE, TEAM, AUTHOR, ASSIGNEE, STATE = [str(uuid4()) for _ in range(5)]
DESTINATION = {"workspace_id": WORKSPACE, "team_id": TEAM, "author_id": AUTHOR, "team_key": "OPS"}


class Linear(Tracker):
    def conflicting_identity(self, result, expected):
        # The last ID looks right to a decoder that discards duplicate fields.
        member = f'"id": "{expected}"'
        raw = json.dumps(result)
        assert raw.count(member) == 1
        body = raw.replace(member, f'"id": "{uuid4()}", {member}').encode()
        assert json.loads(body) == result
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        raise AssertionError("Expected a fixed GraphQL operation")

    def do_POST(self):
        assert self.path == "/graphql"
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert PRIVATE not in str(request) and "Private client" not in str(request)
        operation = request["query"].split("(")[0]
        self.server.calls.append(operation)
        mode = self.server.mode
        team = {"id": TEAM, "key": "OPS", "archivedAt": None, "organization": {"id": WORKSPACE}}
        viewer = {"id": AUTHOR, "active": True, "isMe": True, "app": False, "organization": {"id": WORKSPACE}}
        if mode == "other-team":
            team["id"] = str(uuid4())
        if mode == "inactive":
            viewer["active"] = False
        if mode == "other-account":
            viewer["id"] = str(uuid4())
        if mode == "other-workspace":
            viewer["organization"]["id"] = str(uuid4())
        variables = request["variables"]
        if operation == "query OpenEmployeeAssignmentScope":
            assert variables == {"id": TEAM}
            if mode == "withdrawn":
                self.server.withdraw()
                self.server.withdrawn = True
            result = {"data": {"viewer": viewer, "team": team}}
            if mode == "conflicting-author":
                return self.conflicting_identity(result, AUTHOR)
            return self.respond(result)
        if operation == "query OpenEmployeeAssignmentReview":
            assert variables == {"id": "OPS-42"}
            issue = {"id": self.server.reader_issue, "identifier": "OPS-42",
                     "title": TITLE, "updatedAt": self.server.issue["createdAt"],
                     "team": team, "archivedAt": None, "state": {"id": STATE, "type": "started"},
                     "assignee": {"id": ASSIGNEE, "active": True, "app": False, "organization": {"id": WORKSPACE}}}
            return self.respond({"data": {"viewer": viewer, "issue": issue}})
        if operation == "mutation OpenEmployeePublishIssue":
            item = variables["input"]
            assert UUID(item["id"]).version == 4
            assert variables == {"input": {"id": item["id"], "teamId": TEAM, "title": TITLE, "description": BODY}}
            self.server.posts.append(item)
            assert len(self.server.posts) == 1
            self.server.issue = {"id": item["id"], "identifier": "OPS-42", "title": TITLE,
                                 "description": BODY, "creator": {"id": AUTHOR},
                                 "createdAt": datetime.now(UTC).isoformat(), "archivedAt": None}
            if mode == "lost":
                self.close_connection = True
                return
            result = {"data": {"issueCreate": {"success": True, "issue": {
                "id": item["id"], "identifier": "OPS-42",
            }}}}
            if mode == "partial-write":
                result["errors"] = [{"message": "unconfirmed"}]
            if mode == "conflicting-write":
                return self.conflicting_identity(result, item["id"])
            return self.respond(result)
        assert operation == "query OpenEmployeePublishedIssue"
        assert variables == {"id": self.server.issue["id"]}
        issue = {**self.server.issue, "team": team}
        changes = {"edited": {"description": "changed"}, "other-creator": {"creator": {"id": str(uuid4())}},
                   "other-id": {"id": str(uuid4())}, "moved": {"identifier": "OTHER-42"},
                   "old": {"createdAt": "2020-04-12T12:00:00Z"}, "archived": {"archivedAt": "2026-01-01"}}
        issue.update(changes.get(mode, {}))
        result = {"data": {"viewer": viewer, "issue": issue}}
        if mode == "conflicting-read":
            return self.conflicting_identity(result, issue["id"])
        if mode == "mixed-error":
            result["error"] = {"message": "incomplete results"}
        if mode == "partial":
            result["errors"] = [{"message": "partial"}]
        return self.respond(result)


def refused(operation, *statuses):
    try:
        operation()
    except RequestFailure as error:
        assert error.status in statuses, error
    else:
        raise AssertionError("The operation should have been refused")


@contextmanager
def company(args, handler=Linear, *, fixture_db=None):
    with (database(args) as (env, token), NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), handler) as server):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        if fixture_db is not None:
            fixture_db(urlsplit(env["DATABASE_URL"]).path.lstrip("/"))
        server.mode = ""
        server.posts, server.calls = [], []
        Thread(target=server.serve_forever, daemon=True).start()
        with serving(args.binary, env) as origin:
            admin = Api(origin, token)

            def api(path, body=None, **options):
                return admin.call(path, body, prefix="", **options)

            def worker(command="executor"):
                subprocess.run([args.binary, command, "--once"], check=True, env=env,
                               timeout=75, stdout=subprocess.DEVNULL)
            try:
                yield api, origin, token, worker, server
            finally:
                server.shutdown()


def reader_draft(api, endpoint, scope, model):
    team = scope["local_team"]
    reader = api("connections/preset", {"team_id": team, "label": "Independent assignment reader",
        "preset": "linear", "credential": "loopback-fixture", "endpoint": endpoint})["id"]
    assert api(f"connections/{reader}/linear-assignment", scope) == scope
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = ["tracker.issue.read"]
    binding = api("bindings", {"team_id": team, "grant": {
        "connection": reader, "capability": "tracker.issue.read", "resource": "OPS-42",
        "require_review": False, "arguments": {},
    }})["id"]
    seat = api("seats", {"team_id": team, "name": "Taylor Lee", "role": role["role"], "mode": "supervised",
               "digest": api("roles", role)["digest"], "primary": model, "bindings": [binding]})["id"]
    api(f"connections/{reader}/tracker-assignees", {"seat_id": seat, "external_actor": ASSIGNEE})
    return {"seat_id": seat, "connection": reader, "number": "OPS-42",
            "title": "Check assignment", "instructions": "Confirm the next step."}


def check_reader(api, server, issue_id):
    def preview():
        return api("issue-imports", {"action": "preview", "draft": server.reader_draft})
    server.reader_issue = str(uuid4())
    control = preview()
    assert control["status"] == "review" and control["issue_id"] == server.reader_issue
    server.reader_issue = issue_id
    refused(preview, 409)
    assert len(api("tasks")["items"]) == 1 and len(server.posts) == 1


def provision(api, origin, server, role, *, multiple=False):
    endpoint = f"http://127.0.0.1:{server.server_port}"
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Operations"})["id"]
    model = api("models", {"profile": {"label": "Local", "endpoint": origin + "/unused",
                "model": "unused", "max_call_micros": 0, "data": {"scope": "all_authorized"}}})["id"]
    connection = api("connections/preset", {"team_id": team, "label": "Operations board",
        "preset": "linear_issue_publisher", "credential": "loopback-fixture", "endpoint": endpoint})["id"]
    scope = {"local_team": team, "workspace_id": WORKSPACE, "reader_id": AUTHOR,
             "team_id": TEAM, "team_key": "OPS"}
    grant = {"connection": connection, "capability": CAP, "resource": TEAM, "require_review": True,
             "arguments": {"workspace_id": [WORKSPACE], "author_id": [AUTHOR], "team_key": ["OPS"]}}
    def bind(spec):
        return api("bindings", {"team_id": team, "grant": spec})
    refused(lambda: bind(grant), 403, 422)
    assert api(f"connections/{connection}/linear-assignment", scope) == scope
    refused(lambda: bind({**grant, "require_review": False}), 403, 422)
    refused(lambda: bind({**grant, "resource": str(uuid4())}), 403, 422)
    bindings = [bind(grant)["id"]]
    if multiple:
        other = api("connections/preset", {"team_id": team, "label": "Second board",
            "preset": "linear_issue_publisher", "credential": "loopback-fixture", "endpoint": endpoint})["id"]
        assert api(f"connections/{other}/linear-assignment", scope) == scope
        bindings.append(bind({**grant, "connection": other})["id"])
    deployment = {"team_id": team, "name": "Sam Rivera", "role": role["role"], "mode": "supervised",
                  "digest": api("roles", role)["digest"], "primary": model, "bindings": bindings}
    seat = api("seats", deployment)["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    person = api("employees", {"label": "Requester"})["id"]
    api(f"seats/{seat}/requesters", {"allowed": True, "employee_id": person})
    server.withdraw = lambda: api(f"seats/{seat}/requesters", {"allowed": False, "employee_id": person})
    employee = Api(origin, api(f"employees/{person}/session", {})["token"])
    return seat, employee, deployment, scope, connection


def prepare(api, origin, server, cross_reader=False):
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = [CAP]
    seat, employee, deployment, scope, connection = provision(api, origin, server, role)
    task = employee.call("tasks", {"seat_id": seat, "title": "Private client",
                         "input": {"request": PRIVATE}}, prefix="")["id"]
    path = "tasks/" + task
    assert api(path)["review"] is None
    assert employee.call(path + "/issue-publication", prefix="", missing_ok=True) is None
    target, = api(path + "/issue-publication")["choices"]
    assert target["linear"] == DESTINATION and target["connection"] == connection
    if cross_reader:
        endpoint = f"http://127.0.0.1:{server.server_port}"
        server.reader_draft = reader_draft(api, endpoint, scope, deployment["primary"])
    return path, employee, {"revision": 1, "connection": connection, "title": TITLE, "body": BODY}


def verify(api, path, employee, server, issue_id, *, team_member=False):
    published = api(path + "/issue-publication")["published"]
    assert published["number"] == "OPS-42" and published["linear"] == DESTINATION
    assert published["issue_id"] == issue_id and "repository" not in published
    record = api(path)
    assert record["task"]["state"] == "queued"
    proof, = record["receipts"]
    assert proof["verified"] and proof["evidence"] == {
        "operation": CAP, "issue_id": issue_id, "number": "OPS-42",
        "workspace_id": WORKSPACE, "team_id": TEAM, "author_id": AUTHOR,
        "title_sha256": sha256(TITLE.encode()).hexdigest(),
        "body_sha256": sha256(BODY.encode()).hexdigest(),
    }
    assert employee.call(path, prefix="")["receipts"] == ([proof] if team_member else [])
    assert len(server.posts) == 1


def exercise(args, mode):
    with company(args) as (api, origin, token, worker, server):
        path, employee, draft = prepare(api, origin, server, cross_reader=mode == "lost")
        create = path + "/issue-publication"
        api(create, draft)
        proposal = api(path)["review"]
        assert proposal["effect"]["capability"] == CAP
        issue_id = proposal["effect"]["arguments"]["issue_id"]
        assert UUID(issue_id).version == 4
        assert PRIVATE not in str(proposal) and not server.posts
        refused(lambda: api(create, draft), 409)
        approve = "proposals/" + proposal["id"] + "/approve"
        digest = {"digest": proposal["digest"]}
        refused(lambda: employee.call(approve, digest, prefix=""), 403, 404)
        refused(lambda: api(approve, {"digest": "wrong"}), 409)
        assert not server.posts
        api(approve, digest)
        server.mode = mode
        worker()
        if mode == "withdrawn":
            assert server.withdrawn and not server.posts
            assert not api(path)["receipts"]
            print("PASS: withdrawing requester access during preflight prevents a write")
            return
        if mode in ("other-team", "other-workspace", "other-account", "inactive", "conflicting-author"):
            assert api(path)["task"]["state"] == "waiting" and not server.posts
            assert not api(path)["receipts"]
            print("PASS: stopped before dispatch:", mode)
            return
        assert len(server.posts) == 1 and server.posts[0]["id"] == issue_id
        if mode:
            detail = api(path)
            assert detail["task"]["state"] == "needs_reconciliation", detail["task"]["state"]
            assert not detail["receipts"]
            attempt = detail["result_check"]["attempt_id"]
            if mode == "lost":
                check_reader(api, server, issue_id)
            worker()
            assert len(server.posts) == 1
            check = "attempts/" + attempt + "/reconcile"
            for mismatch in ("edited", "other-creator", "other-id", "moved", "archived", "old",
                             "other-account", "other-team", "other-workspace", "inactive", "partial",
                             "conflicting-read", "mixed-error"):
                server.mode = mismatch
                assert not api(check, method="POST")["verified"], mismatch
                assert server.calls[-1] == "query OpenEmployeePublishedIssue"
            server.mode = ""
            assert api(check, method="POST")["verified"]
        verify(api, path, employee, server, issue_id)
        if mode == "lost":
            check_reader(api, server, issue_id)
            print("PASS: a second reader refuses only the outgoing UUID before and after recovery")
        refused(lambda: api(create, draft), 409)
        assert len(server.posts) == 1
        print("PASS:", mode or "verified mutation", "one issue, exact proof, no repeated write")


def browser_review(args):
    with company(args) as (api, origin, token, worker, server), sync_playwright() as pw:
        path, employee, _ = prepare(api, origin, server)
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        with desk.session(origin, token) as page:
            panel = open_tracker(page)
            panel.get_by_role("button", name="Draft a Linear issue").press("Enter")
            expect(panel).to_contain_text("OPS")
            details = panel.locator(".linear-references")
            expect(details.locator("dl")).to_be_hidden()
            details.locator("summary").press("Enter")
            expect(details.locator("dl")).to_be_visible()
            for item in (AUTHOR, TEAM, WORKSPACE):
                expect(details.locator("dl")).to_contain_text(item)
            name = panel.get_by_label("Issue title", exact=True)
            body = panel.get_by_label("Description", exact=True)
            expect(name).to_have_value("")
            expect(body).to_have_value("")
            name.fill(TITLE)
            body.fill(BODY)
            expect(details.locator("dl")).to_be_visible()
            details.locator("summary").press("Enter")
            desk.record(page, "linear-compose")
            panel.get_by_role("button", name="Request approval").press("Enter")
            review = page.locator("#detail .action-review")
            expect(review).to_contain_text("Create a Linear issue?")
            expect(review).not_to_contain_text(PRIVATE)
            expect(review.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
            issue_id = api(path)["review"]["effect"]["arguments"]["issue_id"]
            details = review.locator(".linear-references")
            expect(details.locator("dl")).to_be_hidden()
            expect(review.locator("#approval-values")).to_contain_text("OPS")
            assert AUTHOR not in review.inner_text()
            details.locator(":scope > summary").press("Enter")
            expect(details.locator("dl")).to_be_visible()
            for item in (AUTHOR, TEAM, WORKSPACE, issue_id):
                expect(details.locator("dl")).to_contain_text(item)
            details.locator(":scope > summary").press("Enter")
            desk.record(page, "linear-review")
            review.get_by_role("button", name="Approve issue").press("Enter")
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
            expect(proof).to_contain_text("Created Linear OPS-42")
            assert issue_id not in proof.inner_text()
            proof.locator("summary").press("Enter")
            expect(proof.locator("pre")).to_be_visible()
            expect(proof.locator("pre")).to_contain_text(issue_id)
            proof.locator("summary").press("Enter")
            desk.record(page, "linear-recovered")
        verify(api, path, employee, server, issue_id)
        browser.close()
        print("PASS: blank draft, exact approval, lost response, read-only recovery and private receipt")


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
        cli.error("Use assertions and a private output folder outside this checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for mode in ("withdrawn", "", "lost", "partial-write", "edited", "other-creator", "other-workspace",
                 "other-team", "other-account", "inactive", "conflicting-author", "conflicting-write",
                 "conflicting-read", "mixed-error"):
        exercise(args, mode)
    if args.browser:
        browser_review(args)
