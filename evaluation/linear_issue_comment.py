"""One reviewed Linear comment on an imported assignment, using only local fixtures."""
from argparse import ArgumentParser
from datetime import UTC, datetime
from hashlib import sha256
import hmac
import json
from pathlib import Path
import secrets
import time
from urllib.parse import urlencode
from urllib.request import ProxyHandler, Request, build_opener
from uuid import UUID, uuid4

from playwright.sync_api import sync_playwright, expect

from fixture_api import Api
from issue_import import Linear as Reader, PRIVATE
from issue_publication import ROOT, NOTE, Tracker
from linear_issue_creation import company, refused
from fixture_browser import Desk

CAP = "tracker.linear.issue.comment"
SCOPE = {"workspace_id": Reader.workspace, "team_id": Reader.team, "team_key": "OPS",
         "assignee_id": Reader.actor, "author_id": Reader.reader, "issue_id": Reader.item}


class Linear(Tracker):
    def do_GET(self):
        raise AssertionError("The test permits only fixed GraphQL documents")

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mode = self.server.mode
        if self.path == "/model":
            assert "loopback-fixture" not in str(data) and PRIVATE not in str(data)
            plan = json.loads(data["messages"][1]["content"])
            tools = {tool["grant"]["capability"]: tool for tool in plan["allowed_tools"]}
            if not plan["observations"]:
                assert CAP in tools and "comment_id" not in tools[CAP]["operation"]["arguments"]
                grant = tools[CAP]["grant"]
                effect = {"capability": CAP, "target": {"connection": grant["connection"], "resource": "OPS-7"},
                          "arguments": {**SCOPE, "body": NOTE}}
                if mode == "injected-id":
                    effect["arguments"]["comment_id"] = str(uuid4())
                decision = {"kind": "propose", "effect": effect}
            else:
                assert CAP not in tools and NOTE not in str(plan["observations"])
                decision = {"kind": "outcome", "report": "The issue was updated.",
                            "evidence": [plan["observations"][0]["attempt_id"]]}
                self.server.finished = True
            return self.respond({"choices": [{"message": {"content": json.dumps(decision)}}]})
        assert self.path == "/graphql" and self.headers["Authorization"] == "Bearer loopback-fixture"
        assert PRIVATE not in str(data)
        query = data["query"].split("(")[0]
        self.server.calls.append(query)
        args = data["variables"]
        org = {"id": Reader.workspace}
        viewer = {"id": Reader.reader, "active": True, "isMe": True, "app": False, "organization": org}
        team = {"id": Reader.team, "key": "OPS", "archivedAt": None, "organization": org}
        if mode == "other-user":
            viewer["id"] = str(uuid4())
        if mode == "other-team":
            team["id"] = str(uuid4())
        if mode == "other-workspace":
            viewer["organization"] = {"id": str(uuid4())}
        if mode == "app":
            viewer["app"] = True
        if mode == "inactive":
            viewer["active"] = False
        if query == "query OpenEmployeeAssignmentScope":
            assert args == {"id": Reader.team}
            return self.respond({"data": {"viewer": viewer, "team": team}})
        issue = {"id": Reader.item, "identifier": "OPS-7", "team": team}
        if mode == "replaced":
            issue["id"] = str(uuid4())
        if mode == "renumbered":
            issue["identifier"] = "OPS-8"
        if query in ("query OpenEmployeeAssignmentOwner", "query OpenEmployeeAssignmentReview"):
            assert args == {"id": "OPS-7"}
            issue.update(archivedAt=None, state={"id": "766c0f34-1614-40da-bbe3-a9fd35cce475", "type": "started"},
                         assignee={"id": Reader.actor, "active": True, "app": False, "organization": org})
            if query.endswith("Review"):
                issue.update(title=PRIVATE, updatedAt="2026-12-12T08:30:45.231Z")
            if mode == "closed":
                issue["state"]["type"] = "completed"
            if mode == "archived":
                issue["archivedAt"] = "2026-01-01"
            if mode == "reassigned":
                issue["assignee"]["id"] = str(uuid4())
            if mode == "unassigned":
                issue["assignee"] = None
            if mode == "revoke":
                self.server.revoke()
                self.server.revoked = True
            return self.respond({"data": {"viewer": viewer, "issue": issue}})
        if query == "mutation OpenEmployeePublishComment":
            assert args == {"input": {"id": self.server.comment, "issueId": Reader.item, "body": NOTE}}
            self.server.posts.append(args)
            assert len(self.server.posts) == 1
            self.server.created = datetime.now(UTC).isoformat()
            if mode == "lost":
                self.close_connection = True
                return
            return self.respond({"data": {"commentCreate": {"success": True, "comment": {
                "id": str(uuid4()) if mode == "other-ack" else self.server.comment}}}})
        assert query == "query OpenEmployeePublishedComment" and args == {"id": self.server.comment}
        item = {"id": self.server.comment, "body": NOTE, "createdAt": self.server.created,
                "archivedAt": None, "user": {"id": Reader.reader}, "issue": issue}
        item.update({"edited": {"body": "different"}, "removed": {"archivedAt": "2026-01-01"},
                     "other-author": {"user": {"id": str(uuid4())}}, "other-id": {"id": str(uuid4())},
                     "old": {"createdAt": "2020-01-01T00:00:00Z"}}.get(mode, {}))
        response = {"data": {"viewer": viewer, "comment": item}}
        if mode == "partial":
            response["errors"] = [{"message": "incomplete"}]
        return self.respond(response)


def seed(api, origin, server, worker, mode=""):
    base = f"http://127.0.0.1:{server.server_port}"
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Operations"})["id"]
    model = api("models", {"profile": {"label": "Loopback", "endpoint": base + "/model",
        "model": "fixture", "data": {"scope": "all_authorized"}, "max_call_micros": 0}})["id"]
    connection = api("connections/preset", {"team_id": team, "label": "Delivery desk", "endpoint": base,
        "preset": "linear_issue_commenter", "credential": "loopback-fixture"})["id"]
    scope = {"workspace_id": Reader.workspace, "team_id": Reader.team, "team_key": "OPS",
             "reader_id": Reader.reader, "local_team": team}
    read = {"connection": connection, "resource": "OPS-7", "capability": "tracker.issue.read", "require_review": False}
    write = {**read, "capability": CAP, "require_review": True,
             "arguments": {k: [v] for k, v in SCOPE.items()}}

    def bind(grant):
        return api("bindings", {"team_id": team, "grant": grant})["id"]

    refused(lambda: bind(write), 422)
    assert api(f"connections/{connection}/linear-assignment", scope) == scope
    refused(lambda: bind({**write, "require_review": False}), 422)
    refused(lambda: bind({**write, "arguments": {**write["arguments"], "author_id": [str(uuid4())]}}), 422)
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = ["tracker.issue.read", CAP]
    seat = api("seats", {"team_id": team, "name": "Taylor Lee", "role": role["role"],
        "mode": "supervised", "digest": api("roles", role)["digest"], "primary": model,
        "bindings": [bind(read), bind(write)]})["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    api(f"connections/{connection}/tracker-assignees", {"seat_id": seat, "external_actor": Reader.actor})
    server.revoke = lambda: api(f"access/connection/{connection}/revoke", method="POST")
    review = api("issue-imports", {"action": "preview", "draft": {"seat_id": seat, "connection": connection,
        "number": "OPS-7", "title": "Coordinate delivery", "instructions": "Confirm the revised date."}})
    assigned = api("issue-imports", {"action": "confirm", "review": review["review"], "digest": review["digest"]})
    path = "tasks/" + assigned["task_id"]
    worker("tracker-poller")
    assert api(path + "/tracker")["fresh"]
    server.mode = mode
    worker()
    pending = api(path)["review"]
    if mode == "injected-id":
        assert not pending and not server.posts
        return path, None, None
    assert pending and pending["effect"]["capability"] == CAP, api(path)["task"]["state"]
    assert PRIVATE not in str(pending)
    args = pending["effect"]["arguments"]
    server.comment = args["comment_id"]
    assert UUID(server.comment).version == 4 and server.comment != pending["id"]
    assert args == {**SCOPE, "body": NOTE, "comment_id": server.comment}
    assert not server.posts
    return path, "proposals/" + pending["id"] + "/approve", {"digest": pending["digest"]}


CHANGED = ("other-user", "inactive", "app", "other-team", "other-workspace", "replaced", "renumbered",
           "closed", "archived", "unassigned", "reassigned", "revoke")
UNCERTAIN = ("lost", "edited", "other-ack", "other-id", "other-author", "partial")
BAD_PROOF = ("edited", "removed", "other-author", "other-id", "other-user", "other-team", "other-workspace",
             "replaced", "renumbered", "old", "partial")


def verify(api, path, server, worker):
    receipt, = api(path)["receipts"]
    assert receipt["verified"] and receipt["evidence"] == {
        "operation": CAP, "issue_id": Reader.item, "number": "OPS-7", "comment_id": server.comment,
        "author_id": Reader.reader, "team_id": Reader.team, "workspace_id": Reader.workspace,
        "body_sha256": sha256(NOTE.encode()).hexdigest(),
    }
    worker()
    assert server.finished and api(path)["task"]["state"] == "waiting"
    assert len(server.posts) == 1


def private_slack_card(api, origin, path, *, issue_id=Reader.item, check_callback=None):
    reviewer = api("session")["id"]
    channel = api("connections/preset", {"preset": "slack", "label": "Review chat",
                                         "endpoint": origin + "/unused"})["id"]
    key = secrets.token_hex(32)
    api(f"connections/{channel}/slack", {"workspace": "T42", "signing_secret": key, "deliver_results": False})
    api(f"connections/{channel}/slack/actors", {"external_user": "U42", "employee_id": reviewer})
    api(f"connections/{channel}/cards", {"desk_url": "https://desk.invalid", "approvals": True})
    detail = api(path)
    card_id = api(path + "/cards", {"connection": channel, "employee_id": reviewer, "external_actor": "U42",
        "proposal_id": detail["review"]["id"], "revision": detail["task"]["revision"]}, idempotency_key=str(uuid4()))["id"]
    data = urlencode({"command": "/openemployee", "text": "inbox", "team_id": "T42", "user_id": "U42"}).encode()
    now = str(int(time.time()))
    signature = hmac.digest(key.encode(), f"v0:{now}:".encode() + data, "sha256")
    request = Request(origin + f"/api/v1/ingress/slack/{channel}/cards", data=data, headers={
        "X-Slack-Request-Timestamp": now, "X-Slack-Signature": "v0=" + signature.hex()})
    with build_opener(ProxyHandler({})).open(request, timeout=15) as result:
        card = json.load(result)
    assert card["response_type"] == "ephemeral"
    action, = card["blocks"][-1]["elements"]
    assert action["url"] == "https://desk.invalid/?task=" + path.split("/")[1]
    assert all(value not in str(card) for value in ("oe_approve", NOTE.splitlines()[0], PRIVATE, issue_id))
    print("PASS: signed Slack card includes only the authenticated desk link")
    if check_callback is not None:
        check_callback(channel, key, card_id)


def exercise(args, mode):
    with company(args, Linear) as (api, origin, _, worker, server):
        path, approve, digest = seed(api, origin, server, worker, "injected-id" if mode == "injected-id" else "")
        if mode == "injected-id":
            assert not approve and not server.posts
            print("PASS: model cannot choose a provider comment ID")
            return
        user = api("employees", {"label": "Outside reviewer"})["id"]
        visitor = Api(origin, api(f"employees/{user}/session", {})["token"])
        before = len(server.calls)
        refused(lambda: visitor.call(approve, digest, prefix=""), 403, 404)
        refused(lambda: api(approve, {"digest": "stale"}), 409)
        assert len(server.calls) == before
        if mode == "approval":
            private_slack_card(api, origin, path)
            for problem in CHANGED:
                server.mode = problem
                refused(lambda: api(approve, digest), 403, 409)
                assert server.calls[-1] == "query OpenEmployeeAssignmentOwner"
                assert not server.posts
            assert server.revoked
            print("PASS: changed assignment, issue, reader or grant prevented approval")
            return
        api(approve, digest)
        assert len(server.calls) == before + 1 and not server.posts
        server.mode = mode
        worker()
        detail = api(path)
        if mode in CHANGED:
            if mode == "revoke":
                assert server.revoked
            assert not server.posts and not detail["receipts"]
            assert detail["task"]["state"] == "waiting"
            print("PASS: no mutation after", mode)
            return
        assert len(server.posts) == 1
        if mode in UNCERTAIN:
            assert not detail["receipts"] and detail["task"]["state"] == "needs_reconciliation"
            worker()
            assert len(server.posts) == 1
            check = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
            if mode == "lost":
                for problem in BAD_PROOF:
                    server.mode = problem
                    assert not api(check, method="POST")["verified"], problem
                    assert not api(path)["receipts"] and len(server.posts) == 1
                    assert server.calls[-1] == "query OpenEmployeePublishedComment"
            server.mode = ""
            assert api(check, method="POST")["verified"]
        verify(api, path, server, worker)
        print("PASS:", mode or "confirmed", "one comment and private verified proof")


def browser_review(args, *, handler=Linear, setup=seed, check_result=verify, site="Linear",
                   references=(Reader.workspace, Reader.team, Reader.item, Reader.actor, Reader.reader)):
    expect.set_options(timeout=15_000)
    label = site.lower().replace(" ", "-") + "-comment"
    with company(args, handler) as (api, origin, token, worker, server), sync_playwright() as pw:
        path, _, _ = setup(api, origin, server, worker)
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        with desk.session(origin, token) as page:
            page.set_default_timeout(30_000)
            page.locator("[data-view=review]").press("Enter")
            page.locator(".decision-row").press("Enter")
            card = page.locator("#detail .action-review")
            expect(card).to_contain_text(f"Post a {site} comment?")
            expect(card).to_contain_text("OPS-7")
            expect(card).to_contain_text("Delivery desk")
            expect(card.locator(".proposed-value dd")).to_have_text(getattr(server, "public", NOTE))
            expect(card).not_to_contain_text(PRIVATE)
            details = card.locator(".posting-references")
            expect(details.locator("dl")).to_be_hidden()
            desk.record(page, label)
            summary = details.locator(":scope > summary")
            summary.press("Enter")
            for item in (*references, server.comment):
                expect(details.locator("dl")).to_contain_text(item)
            desk.record(page, label + "-ids")
            summary.press("Enter")
            card.get_by_role("button", name="Approve comment").press("Enter")
            expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
            assert not server.posts
        server.mode = "lost"
        worker()
        assert len(server.posts) == 1 and api(path)["task"]["state"] == "needs_reconciliation"
        server.mode = ""
        with desk.session(origin, token) as page:
            page.set_default_timeout(30_000)
            page.locator("#tasks .task-row").press("Enter")
            page.get_by_role("button", name="Check result", exact=True).press("Enter")
            proof = page.locator("#detail .receipt-summary")
            expect(proof).to_contain_text(f"Comment verified on {site} OPS-7")
            proof.locator("summary").press("Enter")
            expect(proof.locator("pre")).to_contain_text(server.comment)
            expect(proof.locator("pre")).not_to_contain_text(NOTE.splitlines()[0])
            proof.locator("summary").press("Enter")
            desk.record(page, label + "-recovered")
        check_result(api, path, server, worker)
        browser.close()
        print("PASS: keyboard review of exact comment, identity references and read-only recovery")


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
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for mode in ("", "injected-id", "approval", *CHANGED, *UNCERTAIN):
        exercise(args, mode)
    if args.browser:
        browser_review(args)
