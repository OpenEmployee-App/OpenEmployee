"""Create a reviewed issue from a private task. All services use loopback."""

import argparse
from hashlib import sha256
import hmac
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
from threading import Thread
import time
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener

from jsonschema import Draft202012Validator, FormatChecker
from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, RequestFailure, database, serving
from issue_publication import ISSUE, REPO, ROOT, Tracker
from fixture_browser import Desk

CAP = "tracker.issue.create"
TITLE = "Check delivery for the North dock"
BODY = "Confirm the updated time.\nKeep the <dispatch> label on the package."
PRIVATE = "Internal customer rate: 210"


class Issues(Tracker):
    def do_GET(self):
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        if self.path == "/user":
            return self.respond({"id": 29})
        if self.path == REPO:
            return self.respond({"url": self.server.base + REPO, "full_name": "example/desk",
                                 "has_issues": True, "archived": False, "disabled": False})
        if self.path == REPO + "/issues?state=all&per_page=100":
            self.server.lists += 1
            return self.respond([self.server.item])
        assert self.path == ISSUE
        self.server.reads += 1
        self.respond(self.server.item)

    def do_POST(self):
        assert self.path == REPO + "/issues"
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        record = json.loads(self.rfile.read(int(self.headers["content-length"])))
        self.server.writes.append(record)
        assert len(self.server.writes) == 1 and PRIVATE not in str(record)
        self.server.item = {
            **record, "number": 7, "id": 671, "url": self.server.base + ISSUE, "user": {"id": 29},
            "repository_url": self.server.base + REPO, "other": "Unrelated personal details",
        }
        # The provider committed, but its acknowledgement did not arrive.
        self.respond({}, 502)


def seed(api, origin, base, published=None):
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Dispatch"})["id"]
    model = api("models", {"profile": {
        "label": "Loopback", "endpoint": base + "/model", "model": "fixture",
        "max_call_micros": 0, "data": {"scope": "all_authorized"},
    }})["id"]
    connection = api("connections/preset", {
        "team_id": team, "label": "Delivery desk", "preset": "github_issues",
        "credential": "loopback-fixture", "endpoint": base + REPO,
    })["id"]
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = [CAP]
    binding = api("bindings", {"team_id": team, "grant": {
        "connection": connection, "capability": CAP, "resource": "issues",
        "require_review": True, "arguments": {"repository": ["example/desk"], "author_id": ["29"]},
    }})["id"]
    seat = api("seats", {
        "team_id": team, "name": "Sam Rivera", "role": role["role"], "mode": "supervised",
        "digest": published or api("roles", role)["digest"], "primary": model, "bindings": [binding],
    })["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    person = api("employees", {"label": "Dispatch requester"})["id"]
    api(f"seats/{seat}/requesters", {"allowed": True, "employee_id": person})
    requester = Api(origin, api(f"employees/{person}/session", {})["token"])
    task = requester.call("tasks", {"seat_id": seat, "title": "Resolve the customer delivery",
                                    "input": {"request": PRIVATE}}, prefix="")
    reviewer = api("employees", {"label": "Temporary reviewer"})["id"]
    api(f"teams/{team}/members", {"employee_id": reviewer, "role": "reviewer"})
    token = api(f"employees/{reviewer}/session", {})["token"]
    return "tasks/" + task["id"], connection, requester, team, reviewer, token


def open_tracker(page):
    page.locator("#tasks .task-row").press("Enter")
    page.locator("#detail .task-management > summary").press("Enter")
    panel = page.locator("#detail .tracker")
    panel.locator("summary").press("Enter")
    return panel


def draft(page):
    panel = open_tracker(page)
    panel.get_by_role("button", name="Draft a GitHub issue").press("Enter")
    name = panel.get_by_label("Issue title", exact=True)
    text = panel.get_by_label("Description", exact=True)
    submit = panel.get_by_role("button", name="Request approval")
    expect(name).to_be_focused()
    expect(name).to_have_value("")
    expect(text).to_have_value("")
    expect(panel).to_contain_text("example/desk")
    expect(panel).to_contain_text("GitHub account ID 29")
    expect(submit).to_be_disabled()
    name.fill("\u754c" * 67)
    text.fill(BODY)
    expect(submit).to_be_disabled()
    expect(panel).to_contain_text("Shorten")
    name.fill(TITLE)
    text.fill("<!-- reserved -->")
    expect(submit).to_be_disabled()
    text.fill(BODY)
    expect(submit).to_be_enabled()
    return panel, submit


def role_draft(desk, origin, token, api, server, validate):
    pack = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    pack["capabilities"] = ["tracker.issue.read"]
    with desk.session(origin, token) as page:
        page.locator("[data-view=studio]").press("Enter")
        page.locator("#role-editor > summary").press("Enter")
        page.locator("#role-file").set_input_files({
            "name": "dispatch.json", "mimeType": "application/json", "buffer": json.dumps(pack).encode(),
        })
        editor = page.locator("#role")
        manifest = page.locator("#manifest")
        rule = editor.get_by_role("combobox", name="GitHub issues", exact=True)
        slack = editor.get_by_label("Slack requests", exact=True)
        teams = editor.get_by_label("Teams requests", exact=True)
        title = editor.get_by_label("Public issue title")
        body = editor.get_by_label("Public description")
        summary = page.locator("#role-summary")
        expect(summary).to_contain_text(pack["title"])
        expect(summary).to_contain_text(pack["mission"])
        expect(manifest).to_be_hidden()
        summary.get_by_text("Duties", exact=False).first.press("Enter")
        expect(summary.get_by_text(pack["duties"][0]["description"])).to_be_visible()
        summary.locator("summary").first.press("Enter")
        page.locator("#role-file").set_input_files({
            "name": "bad.json", "mimeType": "application/json", "buffer": b"broken",
        })
        restore = page.get_by_role("button", name="Return to previous draft")
        expect(restore).to_be_visible()
        expect(page.locator("#publish")).to_be_hidden()
        expect(summary).to_be_hidden()
        restore.press("Enter")
        expect(summary).to_be_focused()
        editor.locator(".role-issue-options > summary").press("Enter")
        expect(rule).to_have_value("off")
        rule.select_option("selective")
        expect(slack).to_be_hidden()
        selective = json.loads(manifest.input_value())
        assert "issue_publication" not in selective and selective["capabilities"].count(CAP) == 1
        rule.select_option("all_tasks")
        expect(title).to_have_value("")
        expect(body).to_have_value("")
        title.fill("x" * 201)
        body.fill("Public note")
        assert not editor.evaluate("f => f.checkValidity()")
        title.fill(TITLE)
        body.fill("<!-- reserved -->")
        assert not editor.evaluate("f => f.checkValidity()")
        body.fill(BODY)
        assert editor.evaluate("f => f.checkValidity()")
        expected = {**selective, "issue_publication": {
            "mode": "all_tasks", "public_title": TITLE, "public_body": BODY,
        }}
        assert json.loads(manifest.input_value()) == expected
        rule.select_option("direct_and_queue")
        expected["issue_publication"]["include_routed"] = True
        assert json.loads(manifest.input_value()) == expected
        expect(slack).not_to_be_checked()
        expect(teams).not_to_be_checked()
        slack.press("Space")
        expected["issue_publication"]["include_slack"] = True
        assert json.loads(manifest.input_value()) == expected
        teams.check()
        expected["issue_publication"]["include_teams"] = True
        assert json.loads(manifest.input_value()) == expected
        rule.select_option("all_tasks")
        assert "include_routed" not in json.loads(manifest.input_value())["issue_publication"]
        rule.select_option("off")
        assert json.loads(manifest.input_value()) == pack
        editor.locator("#role-definition > summary").press("Enter")
        manifest.fill(json.dumps(expected))
        editor.locator("#role-definition > summary").press("Enter")
        expect(rule).to_have_value("direct_and_queue")
        expect(slack).to_be_checked()
        expect(teams).to_be_checked()
        expect(body).to_have_value(BODY)
        title.scroll_into_view_if_needed()
        desk.record(page, "issue-rule")
        with page.expect_response("**/api/v1/roles") as saved:
            page.locator("#publish").press("Enter")
        assert saved.value.ok and saved.value.request.post_data_json == expected
        digest = saved.value.json()["digest"]
        expect(page.locator("#published-role")).to_contain_text(digest[:12])
        body.fill("Different text")
        expect(page.locator("#published-role")).to_be_hidden()
        delayed = []
        page.route("**/api/v1/roles", lambda route: delayed.append(route), times=1)
        with page.expect_request("**/api/v1/roles"):
            page.locator("#publish").press("Enter")
        body.fill("Next draft")
        delayed.pop().continue_()
        expect(page.locator("#publish")).not_to_have_attribute("aria-disabled", "true")
        expect(page.locator("#published-role")).to_be_hidden()
        page.locator("#leave").press("Enter")
        expect(manifest).to_have_value("")
        expect(summary).to_be_empty()
        expect(body).to_have_value("")
        expect(title).to_have_value("")
    path, _, requester, _, _, _ = seed(api, origin, server.base, published=digest)
    review = api(path)["review"]
    validate("ActionProposal", review)
    assert review["role_draft"] and review["github_issue"] and PRIVATE not in str(review)
    assert api(path + "/issue-publication")["role_draft"]
    assert requester.call(path, prefix="")["review"] is None
    with desk.session(origin, token) as page:
        page.locator("[data-view=review]").press("Enter")
        page.locator(".decision-row").press("Enter")
        card = page.locator("#detail .action-review")
        expect(card).to_contain_text("public text")
        expect(card.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
        expect(card).not_to_contain_text(PRIVATE)
        desk.record(page, "issue-from-role")
        page.once("dialog", lambda dialog: dialog.accept())
        card.get_by_role("button", name="Decline issue").press("Enter")
        expect(page.locator("#detail-notice")).to_contain_text("Issue declined")
    assert not server.writes and api(path)["task"]["state"] == "queued" and not api(path)["review"]
    admin = Api(origin, token)
    seat = api(path)["task"]["seat_id"]

    def worker():
        return next(s for s in api("seats")["items"] if s["id"] == seat)

    admin.call(f"seats/{seat}/routing", {
        "expected_revision": worker()["control_revision"], "max_open": 2,
    }, prefix="", method="PUT")
    routed = {"queue_id": worker()["assignment_queue"], "title": "Private queue task",
              "instructions": PRIVATE, "reference": {"kind": "project", "code": "private-project"}}

    def submit():
        return admin.call("routed-tasks", routed, prefix="", idempotency_key="retry-queue-issue")

    task = submit()
    assert task["state"] == "waiting_approval" and task["seat_id"] == seat
    routed_path = "tasks/" + task["id"]
    proposal = api(routed_path)["review"]
    validate("ActionProposal", proposal)
    assert proposal["role_draft"] and proposal["github_issue"]
    assert all(value not in str(proposal) for value in (PRIVATE, routed["title"], "private-project"))
    assert submit()["id"] == task["id"] and api(routed_path)["review"]["id"] == proposal["id"]
    status = routed_path + "/issue-publication"
    api(status + "/decline", api(status)["pending"])
    retried = submit()
    assert retried["id"] == task["id"] and retried["state"] == "queued"
    assert not api(routed_path)["review"] and not server.writes
    assert urlsplit(origin).hostname == "127.0.0.1"
    connection = api("connections/preset", {
        "preset": "slack", "label": "Private intake", "endpoint": origin + "/unused",
    })["id"]
    slack_path = f"connections/{connection}/slack"
    signing = secrets.token_hex(32)
    api(slack_path, {"workspace": "T42", "signing_secret": signing, "deliver_results": False})
    api(slack_path + "/actors", {
        "external_user": "U42", "employee_id": requester.call("session", prefix="")["id"],
    })
    api(slack_path + "/routes", {"channel": "C42", "seat_id": seat})

    def send_event():
        event = json.dumps({
            "type": "event_callback", "event_id": "E42", "team_id": "T42",
            "event": {"type": "app_mention", "text": PRIVATE, "user": "U42",
                      "channel": "C42", "ts": "private-thread"},
        }).encode()
        now = str(int(time.time()))
        signature = hmac.digest(signing.encode(), f"v0:{now}:".encode() + event, "sha256")
        request = Request(origin + f"/api/v1/ingress/slack/{connection}", data=event, headers={
            "Content-Type": "application/json", "X-Slack-Request-Timestamp": now,
            "X-Slack-Signature": "v0=" + signature.hex(),
        })
        with build_opener(ProxyHandler({})).open(request, timeout=15) as result:
            return json.load(result)

    first = send_event()
    assert not first["duplicate"]
    chat_path = "tasks/" + first["task_id"]
    review = api(chat_path)["review"]
    validate("ActionProposal", review)
    assert review["github_issue"] and review["role_draft"]
    assert review["effect"]["arguments"]["title"] == TITLE
    assert re.fullmatch(re.escape(BODY) + r"\n\n<!-- openemployee-issue:[a-f0-9]{64} -->",
                        review["effect"]["arguments"]["body"])
    assert all(s not in str(review) for s in (PRIVATE, "private-thread", "Private intake", connection))
    assert requester.call(chat_path, prefix="")["review"] is None
    assert send_event() == {"task_id": first["task_id"], "duplicate": True}
    assert api(chat_path)["review"] == review
    status = chat_path + "/issue-publication"
    api(status + "/decline", api(status)["pending"])
    assert send_event()["duplicate"] and not api(chat_path)["review"] and not server.writes
    print("Passed role selection, literal text, direct assignment, queue replay, signed Slack redelivery, privacy and decline.")


def check(args):
    schema = json.loads((ROOT / "schemas/runtime-v1.json").read_text())

    def validate(name, value):
        contract = dict(schema, **{"$ref": "#/$defs/" + name})
        Draft202012Validator(contract, format_checker=FormatChecker()).validate(value)

    with (database(args) as (env, token), tempfile.NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), Issues) as server, sync_playwright() as pw):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        server.base = f"http://127.0.0.1:{server.server_port}"
        server.writes = []
        server.reads = server.lists = 0
        Thread(target=server.serve_forever, daemon=True).start()

        def run():
            subprocess.run([args.binary, "executor", "--once"], env=env, check=True,
                           stdout=subprocess.DEVNULL, timeout=60)

        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        with serving(args.binary, env) as origin:
            admin = Api(origin, token)

            def api(path, data=None):
                return admin.call(path, data, prefix="")

            if args.role:
                try:
                    role_draft(desk, origin, token, api, server, validate)
                finally:
                    browser.close()
                    server.shutdown()
                return
            path, connection, requester, team, reviewer, review_token = seed(api, origin, server.base)
            endpoint = path + "/issue-publication"
            task = api(path)["task"]
            assert requester.call(endpoint, prefix="", missing_ok=True) is None
            with desk.session(origin, review_token) as page:
                panel, submit = draft(page)
                api(f"teams/{team}/members", {"employee_id": reviewer, "role": "member"})
                submit.press("Enter")
                expect(panel.locator("textarea")).to_have_count(0)
                expect(page.locator("#detail")).not_to_contain_text(BODY.splitlines()[0])
            assert not api(path)["review"]
            with desk.session(origin, token) as page:
                panel, submit = draft(page)
                requester.call(path + "/change", {"kind": "revise", "revision": task["revision"],
                               "title": "Resolve the updated delivery", "input": {"request": PRIVATE}}, prefix="")
                submit.press("Enter")
                expect(page.locator("#detail-notice")).to_contain_text("task or your access changed")
                expect(page.locator("#detail h3")).to_have_text("Resolve the updated delivery")
                expect(panel.locator("textarea")).to_have_count(0)
            assert not api(path)["review"] and not server.writes
            current = api(path)["task"]
            assert current["revision"] > task["revision"]
            api(endpoint, {"connection": connection, "revision": current["revision"],
                           "title": "Review the old date", "body": "Obsolete draft"})
            pending = api(endpoint)["pending"]
            assert requester.call(endpoint + "/decline", pending, prefix="", missing_ok=True) is None
            assert api(endpoint)["pending"] == pending
            with desk.session(origin, token) as page:
                page.locator("#tasks .task-row").press("Enter")
                decline = page.get_by_role("button", name="Decline issue", exact=True)
                page.once("dialog", lambda dialog: dialog.dismiss())
                decline.press("Enter")
                assert api(endpoint)["pending"] == pending
                page.once("dialog", lambda dialog: dialog.accept())
                decline.press("Enter")
                expect(page.locator("#detail-notice")).to_contain_text("Issue declined")
                expect(page.locator("#detail .action-review")).to_have_count(0)
            assert "pending" not in api(endpoint) and not server.writes
            current = api(path)["task"]
            assert current["revision"] > pending["revision"]
            requests = []

            def interrupt(route):
                if route.request.method != "POST":
                    return route.continue_()
                requests.append(route.request.post_data_json)
                if len(requests) == 2:
                    assert route.fetch().status == 204
                route.abort()

            with desk.session(origin, token) as page:
                panel, submit = draft(page)
                desk.record(page, "issue-compose")
                page.route("**/" + endpoint, interrupt)
                submit.press("Enter")
                check_status = panel.get_by_role("button", name="Check approval status")
                expect(check_status).to_be_focused()
                check_status.press("Enter")
                expect(panel).to_contain_text("No request was saved")
                expect(panel.get_by_label("Issue title")).to_have_value(TITLE)
                expect(panel.get_by_label("Description")).to_have_value(BODY)
                assert len(requests) == 1 and not api(path)["review"]
                submit.press("Enter")
                expect(check_status).to_be_focused()
                check_status.press("Enter")
                card = page.locator("#detail .action-review")
                expect(card).to_contain_text("Create a GitHub issue?")
                expect(card).to_contain_text("example/desk")
                expect(card).to_contain_text("GitHub account ID 29")
                expect(card.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
                expect(card.locator("dispatch")).to_have_count(0)
                desk.record(page, "issue-approval")
                assert requests == [{"connection": connection, "revision": current["revision"],
                                     "title": TITLE, "body": BODY}] * 2
                review = api(path)["review"]
                validate("ActionProposal", review)
                assert review["github_issue"] and PRIVATE not in str(review)
                try:
                    api(endpoint + "/decline", pending)
                except RequestFailure as error:
                    assert error.status == 409
                else:
                    raise AssertionError("old decision declined a replacement issue")
                assert api(path)["review"]["id"] == review["id"]
                card.locator("summary").press("Enter")
                assert json.loads(card.locator("pre").text_content()) == review["effect"]
                exact = review["effect"]["arguments"]["body"]
                assert re.fullmatch(re.escape(BODY) + r"\n\n<!-- openemployee-issue:[a-f0-9]{64} -->", exact)
                card.locator("summary").press("Enter")
                run()
                assert not server.writes
                card.get_by_role("button", name="Approve issue").press("Enter")
                expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
            assert not server.writes
            run()
            assert api(path)["task"]["state"] == "needs_reconciliation"
            assert server.writes == [{"title": TITLE, "body": exact}]
            run()
            assert len(server.writes) == 1
            with desk.session(origin, token) as page:
                page.locator("#tasks .task-row").press("Enter")
                page.get_by_role("button", name="Check result", exact=True).press("Enter")
                proof = page.locator("#detail .receipt-summary")
                expect(proof).to_contain_text("Created example/desk#7")
                expect(proof).to_contain_text("GitHub issue ID 671")
                desk.record(page, "issue-created")
                page.locator("#detail .task-management > summary").press("Enter")
                panel = page.locator("#detail .tracker")
                panel.locator("summary").press("Enter")
                expect(panel).to_contain_text("example/desk#7")
                expect(panel.get_by_role("button")).to_have_count(0)
            detail = api(path)
            assert detail["task"]["seat_id"] == task["seat_id"]
            assert api(path + "/tracker") is None
            receipt, = detail["receipts"]
            validate("Receipt", receipt)
            assert receipt["github_issue"] and receipt["verified"]
            assert receipt["evidence"] == {
                "operation": CAP, "repository": "example/desk", "issue_id": "671", "number": "7",
                "author_id": "29", "body_sha256": sha256(exact.encode()).hexdigest(),
                "title_sha256": sha256(TITLE.encode()).hexdigest(),
            }
            assert server.lists == server.reads == len(server.writes) == 1
            private = requester.call(path, prefix="")
            assert not private["review"] and not private["receipts"] and "example/desk" not in str(private)
            try:
                api(endpoint, requests[0])
            except RequestFailure as error:
                assert error.status == 409
            else:
                raise AssertionError("accepted a second publication")
        browser.close()
        server.shutdown()
        print("Passed revocation, revision, decline, stale decision, draft recovery, lost provider reply and private proof.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    fixture = cli.add_mutually_exclusive_group(required=True)
    fixture.add_argument("--port", type=int)
    fixture.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    cli.add_argument("--role", action="store_true", help="Publish a role and check the resulting assignment review")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Use a private folder outside the repository and run without Python optimization.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(args)
