"""Signed local Slack/Teams intake, then one reviewed Jira Cloud or Data Center issue."""
from argparse import ArgumentParser
from copy import deepcopy
import hmac
import json
from pathlib import Path
import re
import subprocess
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import ProxyHandler, Request, build_opener
from uuid import UUID

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api
from issue_creation import BODY, PRIVATE, TITLE
from issue_import import JIRA_PATH
from issue_publication import ROOT
import jira_cloud_creation as cloud
import jira_dc_creation as dc
from linear_issue_chat import SCHEMA, received, transport
from linear_issue_comment import private_slack_card
from linear_issue_creation import company, refused
from fixture_browser import Desk


def key(vendor):
    return "jira_cloud" if vendor is cloud else "jira_data_center"


def name(vendor):
    return "Jira Cloud" if vendor is cloud else "Jira Data Center"


def handler(vendor):
    return cloud.Jira if vendor is cloud else dc.DataCenter


def role(vendor, *sources):
    pack = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    pack["capabilities"] = [vendor.CAP]
    pack["issue_publication"] = {"mode": key(vendor) + "_chat", "public_title": TITLE, "public_body": BODY,
                                 **{"include_" + source: True for source in sources}}
    SCHEMA.validate(pack)
    return pack


def provision(api, origin, server, vendor, pack, *, opposite=False, multiple=False, missing=False):
    base = f"http://127.0.0.1:{server.server_port}"
    server.base = base + "/jira"
    server.scope = {"jira_dc_site": server.base, "author_id": dc.AUTHOR, "project_key": "OPS",
                    "project_id": cloud.PROJECT["id"], "issue_type_id": cloud.KIND["id"],
                    "issue_type": cloud.KIND["name"]}
    team, model = cloud.setup(api, origin)

    def destination(target, extra=False):
        config = {"team_id": team, "label": name(target) + (" spare" if extra else " support"),
                  "credential": "loopback-fixture", "preset": key(target) + "_issue_publisher",
                  "endpoint": base + JIRA_PATH if target is cloud else server.base}
        connection = api("connections/preset", config)["id"]
        scope = cloud.SCOPE if target is cloud else server.scope

        def bind(project):
            grant = {"connection": connection, "capability": target.CAP, "resource": project, "require_review": True,
                     "arguments": {k: [v] for k, v in scope.items() if k != "project_id"}}
            return api("bindings", {"team_id": team, "grant": grant})["id"]

        ids = [bind(cloud.PROJECT["id"])]
        if multiple and not extra:
            ids.append(bind("10004"))
        return ids

    bindings = [] if missing else destination(vendor)
    if multiple:
        # Conflicting scopes on one connection alongside another valid connection
        # must not silently select the remaining project.
        bindings.extend(destination(vendor, extra=True))
    if opposite:
        other = dc if vendor is cloud else cloud
        pack = {**pack, "capabilities": [vendor.CAP, other.CAP]}
        bindings.extend(destination(other))
    deployment = {"team_id": team, "name": "River Li", "role": pack["role"], "mode": "supervised",
                  "digest": api("roles", pack)["digest"], "primary": model, "bindings": bindings}
    seat = api("seats", deployment)["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    person = api("employees", {"label": "Requester"})["id"]
    api(f"seats/{seat}/requesters", {"allowed": True, "employee_id": person})
    server.withdraw = lambda: api(f"seats/{seat}/requesters", {"allowed": False, "employee_id": person})
    employee = Api(origin, api(f"employees/{person}/session", {})["token"])
    return seat, employee, deployment


def submitted(api, send, employee, connection, server, vendor):
    path, review = received(api, send, employee, connection)
    assert vendor.proposal(api, path, server) == review
    assert not server.posts and not server.calls and len(api("tasks")["items"]) == 1
    return path, review


def approval_callback(args, database, origin, channel, key, card_id):
    # The normal card correctly omits this reference. Exercise a late callback
    # for the exact test card, independently of the presentation check.
    assert re.fullmatch(r"oe_eval_[0-9a-f]{32}", database)
    result = subprocess.run(["docker", "exec", "-i", args.postgres, "psql", "-U", "openemployee",
        "-d", database, "-XqAt", "-v", "ON_ERROR_STOP=1", "-v", "id=" + str(UUID(card_id))],
        input="SELECT action_ref FROM chat_cards WHERE id=:'id';", text=True, stdout=subprocess.PIPE,
        check=True, timeout=15)
    payload = {"type": "block_actions", "team": {"id": "T42"}, "user": {"id": "U42", "team_id": "T42"},
               "trigger_id": "review.1", "actions": [{"action_id": "oe_approve", "value": str(UUID(result.stdout.strip()))}]}
    data = urlencode({"payload": json.dumps(payload)}).encode()
    now = str(int(time.time()))
    signature = hmac.digest(key.encode(), f"v0:{now}:".encode() + data, "sha256")
    request = Request(origin + f"/api/v1/ingress/slack/{channel}/cards", data=data, headers={
        "X-Slack-Request-Timestamp": now, "X-Slack-Signature": "v0=" + signature.hex()})
    try:
        with build_opener(ProxyHandler({})).open(request, timeout=15):
            raise AssertionError("Jira publication requires Work Desk review")
    except HTTPError as error:
        assert error.code == 409
    print("PASS: the active reviewer cannot approve this posting from a chat callback")


def exercise(args, vendor, source, scenario):
    names = []
    with company(args, handler(vendor), fixture_db=names.append) as (api, origin, _, worker, server):
        seat, employee, deployment = provision(api, origin, server, vendor, role(vendor, source),
                                                opposite=scenario == "verified")
        person = employee.call("session", prefix="")["id"]
        with transport(api, origin, seat, employee, source) as (send, bind, route, connection):
            path, review = submitted(api, send, employee, connection, server, vendor)
            approve = "proposals/" + review["id"] + "/approve"
            digest = {"digest": review["digest"]}
            refused(lambda: employee.call(approve, digest, prefix=""), 403, 404)
            refused(lambda: api(approve, {"digest": "stale"}), 409)
            if scenario == "actor":
                replacement = api("employees", {"label": "Replacement sender"})["id"]
                bind(replacement)
                bind(person)
                assert not api(path)["review"]
                refused(lambda: api(approve, digest), 403, 409)
                assert not server.posts and not server.calls
                return
            if scenario == "decline":
                endpoint = path + "/issue-publication"
                api(endpoint + "/decline", api(endpoint)["pending"])
                assert send()["duplicate"] and not api(path)["review"]
                assert not server.posts and not server.calls
                return
            if scenario == "verified":
                private_slack_card(api, origin, path, issue_id=server.label, check_callback=lambda *card:
                                   approval_callback(args, names[0], origin, *card))
                assert api(path)["task"]["state"] == "waiting_approval" and not server.posts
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
            if scenario == "lost":
                detail = api(path)
                assert detail["task"]["state"] == "needs_reconciliation" and not detail["receipts"]
                assert len(server.posts) == 1 and send()["duplicate"]
                worker()
                assert len(server.posts) == 1
                endpoint = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
                server.withdraw()
                controls = ("wrong-site", "creator", "edited", "old") if vendor is dc else ("label", "creator", "edited", "old")
                for conflict in controls:
                    server.mode = conflict
                    assert not api(endpoint, method="POST")["verified"], conflict
                    assert len(server.posts) == 1
                server.mode = ""
                assert api(endpoint, method="POST")["verified"]
            vendor.verify(api, path, employee, server)
            assert send()["duplicate"] and len(api("tasks")["items"]) == 1
            assert api(path)["review"] is None and len(server.posts) == 1


def exclusions(args, vendor, disposition):
    with company(args, handler(vendor)) as (api, origin, _, _, server):
        pack = role(vendor, "teams")
        for change in ({"include_teams": False}, {"include_routed": True}, {"public_body": "a\n" * 64 + "b"}):
            invalid = deepcopy(pack)
            invalid["issue_publication"].update(change)
            assert not SCHEMA.is_valid(invalid)
            refused(lambda: api("roles", invalid), 422)
        wrong = {**pack, "capabilities": [dc.CAP if vendor is cloud else cloud.CAP]}
        assert not SCHEMA.is_valid(wrong)
        refused(lambda: api("roles", wrong), 422)
        seat, employee, _ = provision(api, origin, server, vendor, pack,
                                      multiple=disposition == "ambiguous_destination",
                                      missing=disposition == "no_destination",
                                      opposite=disposition == "no_destination")
        direct = employee.call("tasks", {"seat_id": seat, "title": "Private client",
                                          "input": {"request": PRIVATE}}, prefix="")
        assert direct["state"] == "queued" and not api("tasks/" + direct["id"])["review"]
        with transport(api, origin, seat, employee, "slack") as (send, *_):
            path = "tasks/" + send()["task_id"]
            assert not api(path)["review"] and "role_draft_skipped" not in api(path + "/issue-publication")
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
                elif disposition:
                    assert status["role_draft_skipped"] == disposition
                else:
                    assert status["role_draft"]
        assert not server.posts and not server.calls


def studio(desk, origin, token, vendor):
    expected = role(vendor, "slack", "teams")
    with desk.session(origin, token) as page:
        page.set_default_timeout(30_000)
        page.locator("[data-view=studio]").press("Enter")
        page.locator("#role-editor > summary").press("Enter")
        editor = page.locator("#role")

        def upload(pack):
            page.locator("#role-file").set_input_files({
                "name": "support.json", "mimeType": "application/json", "buffer": json.dumps(pack).encode(),
            })

        def tracker(label):
            return editor.get_by_role("combobox", name=label + " issues", exact=True)

        other = cloud if vendor is dc else dc
        publish = tracker(name(vendor))
        manual = tracker(name(other))
        slack = editor.get_by_label("Slack requests", exact=True)
        teams = editor.get_by_label("Teams requests", exact=True)
        title = editor.get_by_label("Public issue title")
        body = editor.get_by_label("Public description")
        option = key(vendor) + "_chat"
        upload(expected)
        expect(publish).to_have_value(option)
        expect(slack).to_be_checked()
        expect(teams).to_be_checked()
        expect(body).to_have_value(BODY)
        expect(title).to_have_value(TITLE)
        expect(manual.locator("[value=" + key(other) + "_chat]")).to_have_js_property("disabled", True)
        expect(tracker("Linear").locator("[value=linear_chat]")).to_have_js_property("disabled", True)
        expect(tracker("GitHub").locator("[value=all_tasks]")).to_have_js_property("disabled", True)
        manual.select_option("selective")
        combined = json.loads(page.locator("#manifest").input_value())
        assert combined["issue_publication"] == expected["issue_publication"]
        assert set(combined["capabilities"]) == {vendor.CAP, other.CAP}
        manual.select_option("off")
        publish.select_option("selective")
        assert "issue_publication" not in json.loads(page.locator("#manifest").input_value())
        expect(body).to_be_hidden()
        publish.select_option(option)
        expect(slack).not_to_be_checked()
        expect(teams).not_to_be_checked()
        title.fill(TITLE)
        body.fill(BODY)
        assert not editor.evaluate("form => form.checkValidity()")
        slack.press("Space")
        teams.press("Space")
        body.fill("line\n" * 64 + "stop")
        expect(editor).to_contain_text("64 lines")
        assert not editor.evaluate("form => form.checkValidity()")
        body.fill(BODY)
        assert editor.evaluate("form => form.checkValidity()")
        assert json.loads(page.locator("#manifest").input_value()) == expected
        title.scroll_into_view_if_needed()
        desk.record(page, key(vendor) + "-chat-setup")
        with page.expect_response("**/api/v1/roles") as saved:
            page.locator("#publish").press("Enter")
        assert saved.value.ok and saved.value.request.post_data_json == expected
        return expected, saved.value.json()["digest"]


def keyboard(args, vendor):
    with company(args, handler(vendor)) as (api, origin, token, worker, server), sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        pack, digest = studio(desk, origin, token, vendor)
        seat, employee, deployment = provision(api, origin, server, vendor, pack)
        assert deployment["digest"] == digest
        with transport(api, origin, seat, employee, "teams") as (send, _, _, connection):
            path, _ = submitted(api, send, employee, connection, server, vendor)
            with desk.session(origin, token) as page:
                page.set_default_timeout(30_000)
                page.locator("[data-view=review]").press("Enter")
                page.locator(".decision-row").press("Enter")
                card = page.locator("#detail .action-review")
                expect(card).to_contain_text(f"Create a {name(vendor)} issue?")
                expect(card).to_contain_text("public text")
                expect(card.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
                expect(card).not_to_contain_text(PRIVATE)
                expect(card).to_contain_text(server.label)
                expect(card.get_by_role("button", name="Decline issue")).to_be_visible()
                desk.record(page, key(vendor) + "-chat-approval")
                card.get_by_role("button", name="Approve issue").press("Enter")
                expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
            assert not server.posts
            worker()
            vendor.verify(api, path, employee, server)
        browser.close()
        print("PASS: keyboard Role Studio to signed Teams request and approved", name(vendor), "receipt")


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
        cli.error("Use assertions and a new private output folder outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    for target in (cloud, dc):
        for channel in ("slack", "teams"):
            for case in ("verified", "lost", "actor", "route", "requester", "decline"):
                exercise(args, target, channel, case)
                print("PASS:", name(target), channel, case)
        for reason in ("", "ambiguous_destination", "no_destination"):
            exclusions(args, target, reason)
            print("PASS:", name(target), "source restrictions and", reason or "one approved project")
        if args.browser:
            keyboard(args, target)
