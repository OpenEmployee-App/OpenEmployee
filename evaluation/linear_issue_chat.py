"""Exercise signed Slack and Teams requests against an isolated Core and loopback Linear."""

from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hmac
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import secrets
from threading import Thread
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from uuid import UUID, uuid4

from cryptography.hazmat.primitives.asymmetric import rsa
from jsonschema import Draft202012Validator
import jwt
from playwright.sync_api import expect, sync_playwright

from linear_issue_creation import (
    AUTHOR, BODY, CAP, PRIVATE, ROOT, TEAM, TITLE, WORKSPACE, Tracker, company, provision, refused, verify,
)
from fixture_browser import Desk

SCHEMA = Draft202012Validator(json.loads((ROOT / "schemas/role-pack-v1.json").read_text()))


def pack(*sources):
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = [CAP]
    rule = {"mode": "linear_chat", "public_title": TITLE, "public_body": BODY}
    rule.update({"include_" + provider: True for provider in sources})
    role["issue_publication"] = rule
    SCHEMA.validate(role)
    return role


def post_local(url, data, headers, status):
    assert urlsplit(url).hostname == "127.0.0.1"
    request = Request(url, data=data, headers={"Content-Type": "application/json", **headers})
    try:
        with build_opener(ProxyHandler({})).open(request, timeout=15) as response:
            assert response.status == status
            return json.load(response)
    except HTTPError as error:
        assert error.code == status, (error.code, status)


class Keys(Tracker):
    def do_GET(self):
        assert self.path == "/keys"
        self.respond({"keys": [self.server.public]})


@contextmanager
def transport(api, origin, seat, employee, provider):
    connection = api("connections/preset", {"preset": provider, "label": "Private intake",
                                           "endpoint": origin + "/unused"})["id"]
    setup = f"connections/{connection}/{provider}"
    ingress = f"{origin}/api/v1/ingress/{provider}/{connection}"
    person = employee.call("session", prefix="")["id"]
    channel = "C42" if provider == "slack" else "private-room"
    actor = "U42" if provider == "slack" else str(uuid4())
    actor_key = "external_user" if provider == "slack" else "object_id"
    route_key = "channel" if provider == "slack" else "conversation"

    def bind(who):
        api(setup + "/actors", {actor_key: actor, "employee_id": who})

    def route(owner):
        api(setup + "/routes", {route_key: channel, "seat_id": owner})

    if provider == "slack":
        signing = secrets.token_bytes(32).hex()
        api(setup, {"workspace": "T42", "signing_secret": signing, "deliver_results": False})
        bind(person)
        route(seat)

        def slack(event_id="E42", text=PRIVATE, status=200, *, valid=True, sender=actor):
            data = json.dumps({"type": "event_callback", "event_id": event_id, "team_id": "T42",
                "event": {"type": "app_mention", "text": text, "user": sender,
                          "channel": channel, "ts": "private-thread"}}).encode()
            now = str(int(time.time()))
            signature = hmac.digest(signing.encode(), f"v0:{now}:".encode() + data, "sha256")
            return post_local(ingress, data, {"X-Slack-Request-Timestamp": now,
                "X-Slack-Signature": "v0=" + (signature.hex() if valid else "0" * 64)}, status)

        yield slack, bind, route, connection
        return
    assert provider == "teams"
    tenant, bot = str(uuid4()), str(uuid4())
    service = origin + "/local-bot"
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    with ThreadingHTTPServer(("127.0.0.1", 0), Keys) as keys:
        keys.public = {**json.loads(jwt.algorithms.RSAAlgorithm.to_jwk(key.public_key())),
                       "kid": "fixture", "alg": "RS256", "endorsements": ["msteams"]}
        Thread(target=keys.serve_forever, daemon=True).start()
        try:
            api(setup, {"tenant": tenant, "bot_app_id": bot, "service_url": service,
                        "jwks_endpoint": f"http://127.0.0.1:{keys.server_port}/keys"})
            bind(person)
            route(seat)

            def teams(event_id="E42", text=PRIVATE, status=200, *, valid=True, sender=actor):
                now = int(time.time())
                claims = {"nbf": now - 1, "exp": now + 60, "iss": "https://api.botframework.com",
                          "aud": bot if valid else str(uuid4()), "serviceurl": service}
                token = jwt.encode(claims, key, algorithm="RS256", headers={"kid": "fixture"})
                data = json.dumps({"type": "message", "channelId": "msteams", "serviceUrl": service,
                    "id": event_id, "from": {"aadObjectId": sender}, "text": text,
                    "conversation": {"id": channel, "tenantId": tenant}}).encode()
                return post_local(ingress, data, {"Authorization": "Bearer " + token}, status)

            yield teams, bind, route, connection
        finally:
            keys.shutdown()


def received(api, send, employee, connection):
    send(valid=False, status=401)
    send(sender=str(uuid4()), status=403)
    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(lambda _: send(), range(2)))
    task = results[0]["task_id"]
    assert results[1]["task_id"] == task and {r["duplicate"] for r in results} == {False, True}
    send(text="Changed request", status=409)
    path = "tasks/" + task
    review = api(path)["review"]
    assert review["role_draft"] and not review.get("github_issue")
    assert employee.call(path, prefix="")["review"] is None
    assert employee.call(path + "/issue-publication", prefix="", missing_ok=True) is None
    status = api(path + "/issue-publication")
    assert status["choices"] == [] and status["role_draft"]
    for private in (PRIVATE, "private-room", "private-thread", "Private intake", connection):
        assert private not in str(review)
    return path, review


def submitted(api, send, employee, connection):
    path, review = received(api, send, employee, connection)
    args = review["effect"]["arguments"]
    assert args == {"title": TITLE, "body": BODY, "author_id": AUTHOR, "workspace_id": WORKSPACE,
                    "issue_id": args["issue_id"], "team_key": "OPS"}
    assert review["effect"]["capability"] == CAP and review["effect"]["target"]["resource"] == TEAM
    assert UUID(args["issue_id"]).version == 4
    return path, review


def exercise(args, provider, scenario):
    with company(args) as (api, origin, _, worker, server):
        seat, employee, deployment, _, _ = provision(api, origin, server, pack(provider))
        person = employee.call("session", prefix="")["id"]
        with transport(api, origin, seat, employee, provider) as (send, bind, route, connection):
            path, review = submitted(api, send, employee, connection)
            assert not server.posts and len(api("tasks")["items"]) == 1
            approve = "proposals/" + review["id"] + "/approve"
            digest = {"digest": review["digest"]}
            refused(lambda: employee.call(approve, digest, prefix=""), 403, 404)
            refused(lambda: api(approve, {"digest": "changed"}), 409)
            if scenario == "actor":
                replacement = api("employees", {"label": "Other sender"})["id"]
                bind(replacement)
                bind(person)
                assert not api(path)["review"]
                refused(lambda: api(approve, digest), 403, 409)
                assert not server.posts
                return
            if scenario == "decline":
                endpoint = path + "/issue-publication"
                api(endpoint + "/decline", api(endpoint)["pending"])
                assert send()["duplicate"] and not api(path)["review"]
                assert not server.posts
                return
            api(approve, digest)
            if scenario == "route":
                other = api("seats", {**deployment, "name": "Taylor Lee"})["id"]

                def reroute():
                    route(other)
                    route(seat)

                server.withdraw = reroute
                server.mode = "withdrawn"
            elif scenario == "requester":
                server.mode = "withdrawn"
            elif scenario == "lost":
                server.mode = "lost"
            worker()
            if scenario in ("route", "requester"):
                assert server.withdrawn and not server.posts
                assert not api(path)["receipts"]
                return
            issue_id = review["effect"]["arguments"]["issue_id"]
            if scenario == "lost":
                detail = api(path)
                assert detail["task"]["state"] == "needs_reconciliation" and not detail["receipts"]
                assert len(server.posts) == 1
                assert send()["duplicate"]
                worker()
                assert len(server.posts) == 1
                endpoint = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
                # Withdrawing chat access after a possible write cannot authorize
                # another send or prevent an authorized reviewer checking proof.
                server.withdraw()
                for conflict in ("other-creator", "other-id", "edited", "old", "partial"):
                    server.mode = conflict
                    assert not api(endpoint, method="POST")["verified"]
                    assert server.calls[-1] == "query OpenEmployeePublishedIssue"
                server.mode = ""
                assert api(endpoint, method="POST")["verified"]
            verify(api, path, employee, server, issue_id)
            assert send()["duplicate"] and len(api("tasks")["items"]) == 1
            assert api(path)["review"] is None and len(server.posts) == 1


def exclusions(args, multiple):
    with company(args) as (api, origin, _, _, server):
        seat, employee, _, _, _ = provision(api, origin, server, pack("teams"), multiple=multiple)
        direct = employee.call("tasks", {"seat_id": seat, "title": "Private client",
                                            "input": {"request": PRIVATE}}, prefix="")
        assert direct["state"] == "queued" and not api("tasks/" + direct["id"])["review"]
        with transport(api, origin, seat, employee, "slack") as (send, *unused):
            path = "tasks/" + send()["task_id"]
            assert not api(path)["review"]
            assert "role_draft_skipped" not in api(path + "/issue-publication")
        with transport(api, origin, seat, employee, "teams") as (send, _, _, connection):
            api(f"seats/{seat}/source-rules", {"expected_revision": 0, "rules": [
                {"id": "block", "source": "human.request", "mode": "block", "literal": "blocked"},
                {"id": "mask", "source": "connection." + UUID(connection).hex, "mode": "redact",
                 "literal": "restricted"},
            ]})
            for text in ("blocked", "restricted", "clear"):
                path = "tasks/" + send(text, text)["task_id"]
                status = api(path + "/issue-publication")
                assert not status["choices"]
                if text != "clear":
                    assert status["role_draft_skipped"] == "ineligible"
                elif multiple:
                    assert status["role_draft_skipped"] == "ambiguous_destination"
                else:
                    assert status["role_draft"]
        assert not server.posts


def role_editor(desk, origin, token, api):
    with desk.session(origin, token) as page:
        page.locator("[data-view=studio]").press("Enter")
        page.locator("#role-editor > summary").press("Enter")
        editor = page.locator("#role")
        expected = pack("slack", "teams")
        github = editor.get_by_role("combobox", name="GitHub issues", exact=True)
        linear = editor.get_by_role("combobox", name="Linear issues", exact=True)
        slack = editor.get_by_label("Slack requests", exact=True)
        teams = editor.get_by_label("Teams requests", exact=True)
        title = editor.get_by_label("Public issue title")
        body = editor.get_by_label("Public description")

        def upload(role):
            page.locator("#role-file").set_input_files({
                "name": "support.json", "mimeType": "application/json", "buffer": json.dumps(role).encode(),
            })

        portal = json.loads((ROOT / "fixtures/portal/role.json").read_text())
        portal["capabilities"] += [CAP, "tracker.issue.create", "tracker.jira.cloud.issue.create",
                                   "tracker.jira.data_center.issue.create", "tracker.linear.issue.comment",
                                   "tracker.jira.cloud.issue.comment", "tracker.jira.data_center.issue.comment"]
        for action in portal["capabilities"]:
            imported = {**portal, "browser_guides": [{"duty": "match", "capability": action,
                        "field": "status", "submit_labels": ["Record match"]}]}
            if action == "invoice.reconcile":
                SCHEMA.validate(imported)
                assert api("roles", imported)["digest"]
            else:
                assert not SCHEMA.is_valid(imported)
                refused(lambda: api("roles", imported), 422)
        upload(portal)
        guide = page.locator("#guide-capability option")
        expect(guide).to_have_text(["invoice.reconcile"])
        upload({**portal, "capabilities": portal["capabilities"][1:]})
        expect(guide).to_have_count(0)
        expect(page.locator("#guide-file")).to_be_disabled()
        print("PASS: only the ordinary action can be taught through a form or imported as a browser guide")
        upload(expected)
        expect(linear).to_have_value("linear_chat")
        expect(github).to_have_value("off")
        expect(slack).to_be_checked()
        expect(teams).to_be_checked()
        expect(body).to_have_value(BODY)
        linear.select_option("selective")
        expect(title).to_be_hidden()
        github.select_option("all_tasks")
        expect(title).to_have_value("")
        expect(slack).not_to_be_checked()
        expect(linear.locator("[value=linear_chat]")).to_have_js_property("disabled", True)
        body.fill("Only for GitHub")
        github.select_option("selective")
        linear.select_option("linear_chat")
        expect(body).to_have_value("")
        expect(github.locator("[value=all_tasks]")).to_have_js_property("disabled", True)
        expect(github.locator("[value=direct_and_queue]")).to_have_js_property("disabled", True)
        title.fill(TITLE)
        body.fill(BODY)
        assert not editor.evaluate("f => f.checkValidity()")
        slack.press("Space")
        assert editor.evaluate("f => f.checkValidity()")
        mixed = json.loads(page.locator("#manifest").input_value())
        assert mixed["issue_publication"] == pack("slack")["issue_publication"]
        assert set(mixed["capabilities"]) == {CAP, "tracker.issue.create"}
        github.select_option("off")
        teams.press("Space")
        assert json.loads(page.locator("#manifest").input_value()) == expected
        title.scroll_into_view_if_needed()
        desk.record(page, "linear-chat-settings")
        with page.expect_response("**/api/v1/roles") as saved:
            page.locator("#publish").press("Enter")
        assert saved.value.ok and saved.value.request.post_data_json == expected
        digest = saved.value.json()["digest"]
        expect(page.locator("#published-role")).to_contain_text(digest[:12])
        return expected, digest


def browser_review(args):
    with company(args) as (api, origin, token, worker, server), sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        role, digest = role_editor(desk, origin, token, api)
        seat, employee, deployment, _, _ = provision(api, origin, server, role)
        assert deployment["digest"] == digest
        with transport(api, origin, seat, employee, "teams") as (send, _, _, connection):
            path, review = submitted(api, send, employee, connection)
            with desk.session(origin, token) as page:
                page.locator("[data-view=review]").press("Enter")
                page.locator(".decision-row").press("Enter")
                card = page.locator("#detail .action-review")
                expect(card).to_contain_text("Create a Linear issue?")
                expect(card).to_contain_text("public text")
                expect(card.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
                expect(card).not_to_contain_text(PRIVATE)
                desk.record(page, "linear-chat-approval")
                card.get_by_role("button", name="Approve issue").press("Enter")
                expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
            assert not server.posts
            worker()
            verify(api, path, employee, server, review["effect"]["arguments"]["issue_id"])
        browser.close()
        print("PASS: Role Studio to signed Teams assignment to reviewed Linear receipt")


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
        cli.error("Use assertions and a private output folder outside this checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for channel in ("slack", "teams"):
        for scenario in ("verified", "lost", "actor", "route", "requester", "decline"):
            exercise(args, channel, scenario)
            print("PASS:", channel, scenario)
    for multiple in (False, True):
        exclusions(args, multiple)
        print("PASS: opt-in, blocked and masked requests;", "ambiguous" if multiple else "one valid destination")
    if args.browser:
        browser_review(args)
