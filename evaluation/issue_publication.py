"""Exercise reviewed publication against a disposable company and loopback issue tracker."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
from threading import Thread
from urllib.parse import urlsplit

from jsonschema import Draft202012Validator, FormatChecker
from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving
from fixture_browser import Desk

ROOT = Path(__file__).resolve().parents[1]
REPO = "/repos/example/desk"
ISSUE = REPO + "/issues/7"
CAP = "tracker.issue.comment"
NOTE = "The revised delivery date is Friday.\nPlease review the remaining dependency."
SCOPE = {"repository": "example/desk", "issue_id": "671", "author_id": "29"}


class Tracker(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def respond(self, data, status=200):
        body = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        base = self.server.base
        if self.path == "/user":
            return self.respond({"id": 29})
        if self.path == ISSUE:
            return self.respond({
                "id": 671, "number": 7, "state": "open", "locked": False,
                "url": base + ISSUE, "repository_url": base + REPO,
                "assignees": [{"login": "colleague"}],
            })
        assert self.path == REPO + "/issues/comments/983"
        self.respond(self.server.item)

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["content-length"])))
        if self.path == "/model":
            assert "loopback-fixture" not in str(data)
            plan = json.loads(data["messages"][1]["content"])
            tools = {t["grant"]["capability"]: t["grant"] for t in plan["allowed_tools"]}
            if not plan["observations"]:
                grant = tools[CAP]
                decision = {"kind": "propose", "effect": {
                    "capability": CAP, "target": {"connection": grant["connection"], "resource": "7"},
                    "arguments": {**SCOPE, "body": NOTE},
                }}
            else:
                assert CAP not in tools
                decision = {"kind": "outcome", "report": "The issue was updated.",
                            "evidence": [plan["observations"][0]["attempt_id"]]}
            return self.respond({"choices": [{"message": {"content": json.dumps(decision)}}]})
        assert self.headers["Authorization"] == "Bearer loopback-fixture"
        assert self.path == ISSUE + "/comments" and not self.server.writes
        self.server.writes.append(data)
        self.server.item = {
            "id": 983, "issue_url": self.server.base + ISSUE,
            "url": self.server.base + REPO + "/issues/comments/983",
            "user": {"id": 29}, "body": data["body"], "other": "Unrelated personal details",
        }
        self.respond(self.server.item, 201)


def seed(api, base):
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Customer operations"})["id"]
    model = api("models", {"profile": {
        "label": "Loopback", "endpoint": base + "/model", "model": "fixture",
        "max_call_micros": 0, "data": {"scope": "all_authorized"},
    }})["id"]
    connection = api("connections/preset", {
        "team_id": team, "label": "Delivery desk", "preset": "github_issues",
        "credential": "loopback-fixture", "endpoint": base + REPO,
    })["id"]
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = ["tracker.issue.read", CAP]
    bindings = [api("bindings", {"team_id": team, "grant": {
        "connection": connection, "capability": cap, "resource": "7",
        "require_review": cap == CAP, "arguments": {k: [v] for k, v in SCOPE.items()} if cap == CAP else {},
    }})["id"] for cap in role["capabilities"]]
    seat = api("seats", {
        "team_id": team, "name": "Sam Rivera", "role": role["role"], "mode": "supervised",
        "digest": api("roles", role)["digest"], "primary": model, "bindings": bindings,
    })["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    api(f"connections/{connection}/tracker-assignees", {"seat_id": seat, "external_actor": "colleague"})
    task = api("tasks", {"seat_id": seat, "title": "Share the revised delivery date",
                         "input": {"request": "Send the updated date to the project team."}})
    return "tasks/" + task["id"]


def upgraded_link(args, env, path, desk, origin, token, api, run, server):
    # Model the state left by migration 150 on a previously approved task.
    # The migration itself runs against a populated predecessor in the store suite.
    database_name = urlsplit(env["DATABASE_URL"]).path.lstrip("/")
    assert re.fullmatch(r"oe_eval_[0-9a-f]{32}", database_name)
    before = api(path)
    assert before["task"]["state"] == "queued"
    subprocess.run([
        "docker", "exec", "-i", args.postgres, "psql", "-U", "openemployee", "-d", database_name,
        "-Xq", "-v", "ON_ERROR_STOP=1", "-v", "task=" + before["task"]["id"],
    ], check=True, text=True, timeout=20, input="""
        UPDATE tracker_links SET requires_identity_review=true, upstream_id=NULL, suspended=true,
            synced_at=NULL, revision=revision+1, next_sync_at=clock_timestamp() WHERE task_id=:'task';
    """)
    run("tracker-poller")
    run()
    previous = api(path + "/tracker")
    assert previous["requires_identity_review"] and not previous["upstream_id"] and not server.writes
    with desk.session(origin, token) as page:
        page.locator("#tasks .task-row").press("Enter")
        page.locator("#detail .task-management > summary").press("Enter")
        panel = page.locator("#detail .tracker")
        panel.locator("summary").press("Enter")
        entry = panel.get_by_label("Permanent issue ID", exact=True)
        verified = panel.get_by_role("checkbox")
        submit = panel.get_by_role("button", name="Verify original issue")
        expect(entry).to_have_value("")
        expect(submit).to_be_disabled()
        entry.fill("18446744073709551616")
        verified.check()
        expect(submit).to_be_disabled()
        entry.fill("671")
        expect(verified).not_to_be_checked()
        expect(submit).to_be_disabled()
        verified.press("Space")
        expect(submit).to_be_enabled()
        desk.record(page, "original-issue")
        writes = []

        def interrupt(route):
            if route.request.method != "POST":
                return route.continue_()
            writes.append(route.request.post_data_json)
            response = route.fetch()
            assert response.status == 204
            route.abort()

        page.route("**/" + path + "/tracker", interrupt)
        submit.press("Enter")
        check = panel.get_by_role("button", name="Check current link")
        expect(check).to_be_focused()
        expect(submit).to_have_count(0)
        check.press("Enter")
        expect(panel).to_contain_text("Waiting for verification")
        expect(panel).to_contain_text("Permanent issue ID: 671")
        assert writes == [{
            "revision": before["task"]["revision"], "connection": previous["connection_id"],
            "resource": "7", "confirm_upstream_id": "671",
        }]
    run()
    assert not server.writes and not api(path + "/tracker")["fresh"]
    run("tracker-poller")
    assert api(path + "/tracker")["fresh"]
    run()
    review = api(path)["review"]
    assert review and review["github_comment"] and not server.writes
    print("Passed previous approval retirement, independent ID review, lost reply and fresh check.")
    return review


def check(args):
    schema = json.loads((ROOT / "schemas/runtime-v1.json").read_text())

    def validate(name, value):
        contract = dict(schema, **{"$ref": "#/$defs/" + name})
        Draft202012Validator(contract, format_checker=FormatChecker()).validate(value)

    with (database(args) as (env, token), tempfile.NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), Tracker) as server, sync_playwright() as pw):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        server.base = f"http://127.0.0.1:{server.server_port}"
        server.writes = []
        Thread(target=server.serve_forever, daemon=True).start()

        def run(command="executor"):
            subprocess.run([args.binary, command, "--once"], env=env, check=True,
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

            path = seed(api, server.base)
            with desk.session(origin, token) as page:
                page.locator("#tasks .task-row").press("Enter")
                page.locator("#detail .task-management > summary").press("Enter")
                tracker = page.locator("#detail .tracker")
                tracker.locator("summary").press("Enter")
                tracker.get_by_label("Authoritative issue").select_option(label="Delivery desk / 7")
                page.once("dialog", lambda dialog: dialog.accept())
                tracker.get_by_role("button", name="Link issue").press("Enter")
                expect(tracker).to_contain_text("Waiting for verification")
                assert not server.writes
                run("tracker-poller")
                tracker.get_by_role("button", name="Refresh status").press("Enter")
                expect(tracker).to_contain_text("Assignment current")
                expect(tracker).to_contain_text("Last assignee: colleague")
                assert api(path + "/tracker")["fresh"] and not server.writes
            run()
            review = api(path)["review"]
            validate("ActionProposal", review)
            assert review["github_comment"] and not server.writes
            with desk.session(origin, token) as page:
                page.locator("[data-view=review]").press("Enter")
                page.locator(".decision-row").press("Enter")
                card = page.locator("#detail .action-review")
                expect(card).to_contain_text("Post a GitHub comment?")
                expect(card).to_contain_text("example/desk#7")
                expect(card).to_contain_text("GitHub account ID 29")
                expect(card.locator(".proposed-value dd")).to_have_text(NOTE)
                desk.record(page, "issue-review")
                card.locator("summary").press("Enter")
                assert json.loads(card.locator("pre").text_content()) == review["effect"]
                expect(card).to_contain_text("OpenEmployee delivery reference")
                desk.record(page, "issue-reference")
                card.locator("summary").press("Enter")
                card.get_by_role("button", name="Approve comment").press("Enter")
                expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
                assert not server.writes
            if args.upgrade_link:
                review = upgraded_link(args, env, path, desk, origin, token, api, run, server)
                validate("ActionProposal", review)
                with desk.session(origin, token) as page:
                    page.locator("[data-view=review]").press("Enter")
                    page.locator(".decision-row").press("Enter")
                    card = page.locator("#detail .action-review")
                    expect(card.locator(".proposed-value dd")).to_have_text(NOTE)
                    card.get_by_role("button", name="Approve comment").press("Enter")
                    expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
                    assert not server.writes
            run()
            assert server.writes == [{"body": review["effect"]["arguments"]["body"]}]
            run()
            receipt, = api(path)["receipts"]
            validate("Receipt", receipt)
            assert receipt["github_comment"] and receipt["verified"]
            assert set(receipt["evidence"]) == {
                "operation", "repository", "number", "issue_id", "author_id", "comment_id", "body_sha256",
            }
            assert "Unrelated personal details" not in str(receipt) and NOTE.splitlines()[0] not in str(receipt)
            with desk.session(origin, token) as page:
                page.locator("[data-view=review]").press("Enter")
                page.locator(".decision-row").press("Enter")
                proof = page.locator("#detail .receipt-summary")
                expect(proof).to_contain_text("Comment 983 verified on example/desk#7")
                proof.scroll_into_view_if_needed()
                desk.record(page, "issue-proof")
            assert len(server.writes) == 1
        browser.close()
        server.shutdown()
        print("Passed linked issue approval, exact publication, independent readback and receipt display.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", type=int, required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    cli.add_argument("--upgrade-link", action="store_true", help="Exercise pre-150 identity review before dispatch")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Use a private folder outside the repository and run without Python optimization.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(args)
