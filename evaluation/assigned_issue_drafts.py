"""Role drafts for direct, routed and selected chat requests; loopback providers only."""
from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from uuid import UUID

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api
from issue_creation import BODY, PRIVATE, TITLE
from issue_publication import ROOT
import jira_cloud_creation as cloud
import jira_dc_creation as dc
import jira_issue_chat as jira
import linear_issue_chat as chat
import linear_issue_creation as linear
from linear_issue_creation import company, refused
from fixture_browser import Desk

VENDORS = (linear, cloud, dc)


def key(vendor):
    return "linear" if vendor is linear else jira.key(vendor)


def name(vendor):
    return "Linear" if vendor is linear else jira.name(vendor)


def provider(vendor):
    return linear.Linear if vendor is linear else jira.handler(vendor)


def role(vendor, *, queue=False, slack=False, teams=False):
    pack = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    pack["capabilities"] = [vendor.CAP]
    rule = {"mode": key(vendor) + "_tasks", "public_title": TITLE, "public_body": BODY}
    rule.update({k: True for k, yes in (("include_routed", queue), ("include_slack", slack),
                                       ("include_teams", teams)) if yes})
    pack["issue_publication"] = rule
    chat.SCHEMA.validate(pack)
    return pack


def provision(api, origin, server, vendor, pack, *, multiple=False, opposite=False):
    if vendor is linear:
        return linear.provision(api, origin, server, pack, multiple=multiple)[:3]
    return jira.provision(api, origin, server, vendor, pack, multiple=multiple, opposite=opposite)


def enroll(api, seat, deployment, employee):
    def profile():
        return next(item for item in api("seats")["items"] if item["id"] == seat)

    def capacity(count):
        api(f"seats/{seat}/routing", {"expected_revision": profile()["control_revision"],
                                      "max_open": count}, method="PUT")

    person = employee.call("session", prefix="")["id"]
    api(f"teams/{deployment['team_id']}/members", {"employee_id": person, "role": "member"})
    capacity(10)
    return profile()["assignment_queue"], capacity


def request(employee, seat, queue=None, *, ticket="request", title="Private client", instructions=PRIVATE):
    if queue:
        body = {"queue_id": queue, "title": title, "instructions": instructions,
                "reference": {"kind": "project", "code": "private-project"}}
        return employee.call("routed-tasks", body, prefix="", idempotency_key=ticket)
    return employee.call("tasks", {"title": title, "seat_id": seat, "input": {"request": instructions}},
                         prefix="", idempotency_key=ticket)


def proposal(api, path, employee, server, vendor):
    review = api(path)["review"]
    assert review and review["role_draft"], api(path)["task"]
    assert review["effect"]["capability"] == vendor.CAP
    assert employee.call(path, prefix="")["review"] is None
    assert all(field not in str(review) for field in (PRIVATE, "Private client", "private-project"))
    assert not server.posts
    if vendor is linear:
        args = review["effect"]["arguments"]
        assert UUID(args["issue_id"]).version == 4 and review["effect"]["target"]["resource"] == linear.TEAM
        assert args == {"title": TITLE, "body": BODY, "author_id": linear.AUTHOR, "workspace_id": linear.WORKSPACE,
                        "issue_id": args["issue_id"], "team_key": "OPS"}
    else:
        assert vendor.proposal(api, path, server) == review
    return review


def verify(api, path, employee, server, vendor, review, *, routed=False):
    if vendor is linear:
        linear.verify(api, path, employee, server, review["effect"]["arguments"]["issue_id"], team_member=routed)
    else:
        vendor.verify(api, path, employee, server, team_member=routed)
    assert len(server.posts) == 1


def exercise(args, vendor, mode):
    with company(args, provider(vendor)) as (api, origin, _, worker, server):
        routed = mode in ("queue", "lost", "unenroll", "decline")
        pack = role(vendor, queue=routed)
        seat, employee, deployment = provision(api, origin, server, vendor, pack, opposite=mode == "queue")
        queue, capacity = enroll(api, seat, deployment, employee) if routed else (None, None)

        def submit():
            return request(employee, seat, queue)

        with ThreadPoolExecutor(2) as pool:
            first, duplicate = list(pool.map(lambda _: submit(), range(2)))
        assert first["id"] == duplicate["id"] and first["seat_id"] == seat
        assert first["state"] == duplicate["state"] == "waiting_approval", first
        path = "tasks/" + first["id"]
        review = proposal(api, path, employee, server, vendor)
        assert len(api("tasks")["items"]) == 1 and api(path + "/issue-publication")["role_draft"]
        refused(lambda: request(employee, seat, queue, instructions="Another request"), 409)
        approve = "proposals/" + review["id"] + "/approve"
        digest = {"digest": review["digest"]}
        refused(lambda: employee.call(approve, digest, prefix=""), 403, 404)
        refused(lambda: api(approve, {"digest": "stale"}), 409)
        if mode == "decline":
            endpoint = path + "/issue-publication"
            api(endpoint + "/decline", api(endpoint)["pending"])
            assert submit()["state"] == "queued" and not api(path)["review"] and not server.posts
            return
        if mode in ("direct", "queue"):
            authority = "owner" if mode == "direct" else "reviewer"
            person = api("employees", {"label": "Approver"})["id"]
            member = {"employee_id": person, "role": authority}
            other = api("teams", {"label": "Other team"})["id"]
            api(f"teams/{other}/members", member)
            reviewer = Api(origin, api(f"employees/{person}/session", {})["token"])
            refused(lambda: reviewer.call(approve, digest, prefix=""), 403, 404)
            api(f"teams/{deployment['team_id']}/members", member)
            assert reviewer.call(path, prefix="")["review"] == review
            reviewer.call(approve, digest, prefix="")
        else:
            api(approve, digest)
        if mode in ("requester", "unenroll"):
            if mode == "unenroll":
                server.withdraw = lambda: capacity(0)
            server.mode = "withdrawn"
        elif mode == "lost":
            server.mode = "lost"
        worker()
        if mode in ("requester", "unenroll"):
            assert server.withdrawn and not server.posts and not api(path)["receipts"]
            return
        if mode == "lost":
            detail = api(path)
            assert detail["task"]["state"] == "needs_reconciliation" and not detail["receipts"]
            assert submit()["id"] == first["id"]
            worker()
            assert len(server.posts) == 1
            endpoint = "attempts/" + detail["result_check"]["attempt_id"] + "/reconcile"
            capacity(0)
            for bad in ("edited", "old", "other-creator" if vendor is linear else "creator"):
                server.mode = bad
                assert not api(endpoint, method="POST")["verified"]
                assert len(server.posts) == 1
            server.mode = ""
            assert api(endpoint, method="POST")["verified"]
        verify(api, path, employee, server, vendor, review, routed=routed)
        assert submit()["id"] == first["id"] and not api(path)["review"] and len(server.posts) == 1


def legacy(vendor):
    return chat.pack("teams") if vendor is linear else jira.role(vendor, "teams")


def exclusions(args, vendor, reason):
    with company(args, provider(vendor)) as (api, origin, _, _, server):
        pack = legacy(vendor) if reason == "legacy" else role(vendor, queue=reason != "direct-only")
        if reason == "manual":
            del pack["issue_publication"]
        if reason == "no_destination":
            assert vendor is not linear
            seat, employee, deployment = jira.provision(api, origin, server, vendor, pack,
                                                       missing=True, opposite=True)
        else:
            seat, employee, deployment = provision(api, origin, server, vendor, pack,
                                                   multiple=reason == "ambiguous_destination")
        queue, capacity = enroll(api, seat, deployment, employee)

        def skipped(task, why=None):
            path = "tasks/" + task["id"]
            assert task["state"] == "queued" and not api(path)["review"]
            status = api(path + "/issue-publication")
            assert not status.get("role_draft") and status.get("role_draft_skipped") == why, status
            assert not server.posts

        if reason in ("legacy", "manual", "direct-only"):
            skipped(request(employee, seat, queue, ticket="queued"))
            if reason != "direct-only":
                skipped(request(employee, seat))
            else:
                assert request(employee, seat)["state"] == "waiting_approval"
            if reason == "manual":
                capacity(0)
                disabled = {**pack, "capabilities": ["fixture.record.put"]}
                other = api("seats", {**deployment, "name": "No publisher", "bindings": [],
                                      "digest": api("roles", disabled)["digest"]})["id"]
                person = employee.call("session", prefix="")["id"]
                api(f"seats/{other}/requesters", {"allowed": True, "employee_id": person})
                other_queue, _ = enroll(api, other, deployment, employee)
                skipped(request(employee, other, ticket="disabled"))
                queued = request(employee, other, other_queue, ticket="disabled-queue")
                assert queued["seat_id"] == other
                skipped(queued)
            return
        if reason in ("no_destination", "ambiguous_destination"):
            skipped(request(employee, seat), reason)
            skipped(request(employee, seat, queue, ticket="queued"), reason)
            return
        assert reason == "content"
        api(f"seats/{seat}/source-rules", {"expected_revision": 0, "rules": [
            {"id": "block", "source": "human.request", "mode": "block", "literal": "blocked"},
            {"id": "mask", "source": "human.request", "mode": "redact", "literal": "restricted"},
        ]})
        for kind, selected in (("named", None), ("routed", queue)):
            for field in ("title", "instructions"):
                for text in ("blocked", "restricted"):
                    ticket = "-".join((kind, field, text))
                    skipped(request(employee, seat, selected, ticket=ticket, **{field: text}), "ineligible")
        for n, extra in enumerate(({"source": "slack"}, {"request": {"file": "private"}},
                                   {"attachment": PRIVATE}, {"review_correction": PRIVATE},
                                   {"import": "OPS-1"}, {"parent_id": "original"})):
            skipped(employee.call("tasks", {"title": "Private client", "seat_id": seat,
                                           "input": {"request": PRIVATE, **extra}}, prefix="",
                                  idempotency_key=f"other-{n}"), "ineligible")
        assert request(employee, seat)["state"] == "waiting_approval" and not server.posts


def channels(args, vendor, source):
    with company(args, provider(vendor)) as (api, origin, _, worker, server):
        pack = role(vendor, **{source: True})
        seat, employee, _ = provision(api, origin, server, vendor, pack)
        with chat.transport(api, origin, seat, employee, source) as (send, _, _, connection):
            path, review = chat.received(api, send, employee, connection)
            assert proposal(api, path, employee, server, vendor) == review
            api("proposals/" + review["id"] + "/approve", {"digest": review["digest"]})
            worker()
            verify(api, path, employee, server, vendor, review)
            assert send()["duplicate"] and len(server.posts) == 1
        omitted = "teams" if source == "slack" else "slack"
        with chat.transport(api, origin, seat, employee, omitted) as (send, *_):
            path = "tasks/" + send()["task_id"]
            assert not api(path)["review"] and "role_draft_skipped" not in api(path + "/issue-publication")
            assert len(server.posts) == 1


def studio(desk, origin, token, api, vendor):
    previous = legacy(vendor)
    old_digest = api("roles", previous)["digest"]
    with desk.session(origin, token) as page:
        page.set_default_timeout(30_000)
        page.locator("[data-view=studio]").press("Enter")
        page.locator("#role-editor > summary").press("Enter")
        editor = page.locator("#role")
        manifest = page.locator("#manifest")

        def upload(pack):
            page.locator("#role-file").set_input_files({
                "name": "support.json", "mimeType": "application/json", "buffer": json.dumps(pack).encode(),
            })
            page.wait_for_function("pack => document.querySelector('#manifest').value === JSON.stringify(pack, null, 2)",
                                   arg=pack)

        def publish(pack):
            assert editor.evaluate("f => f.checkValidity()")
            assert json.loads(manifest.input_value()) == pack
            with page.expect_response("**/api/v1/roles") as saved:
                page.locator("#publish").press("Enter")
            assert saved.value.ok and saved.value.request.post_data_json == pack
            digest = saved.value.json()["digest"]
            expect(page.locator("#published-role")).to_contain_text(digest[:12])
            return digest

        def tracker(label):
            return editor.get_by_role("combobox", name=label + " issues", exact=True)

        selected = tracker(name(vendor))
        slack = editor.get_by_label("Slack requests", exact=True)
        teams = editor.get_by_label("Teams requests", exact=True)
        summary = editor.locator(".role-issue-options > summary")
        upload(previous)
        expect(selected).to_have_value(key(vendor) + "_chat")
        expect(summary).to_have_text(name(vendor) + " issues: Teams")
        assert publish(previous) == old_digest
        selected.select_option("off")
        assert "issue_publication" not in json.loads(manifest.input_value())
        assert vendor.CAP not in json.loads(manifest.input_value())["capabilities"]
        selected.select_option(label="For each direct assignment")
        expect(slack).not_to_be_checked()
        expect(teams).not_to_be_checked()
        title = editor.get_by_label("Public issue title")
        expect(title).to_have_value("")
        title.fill(TITLE)
        editor.get_by_label("Public description").fill(BODY)
        expect(summary).to_have_text(name(vendor) + " issues: direct")
        assert json.loads(manifest.input_value()) == role(vendor)
        selected.select_option(label="Direct and queue assignments")
        expected = role(vendor, queue=True)
        assert json.loads(manifest.input_value()) == expected
        for alternative in (v for v in VENDORS if v != vendor):
            other = tracker(name(alternative))
            for option in (key(alternative) + "_chat", key(alternative) + "_tasks", "direct_and_queue"):
                expect(other.locator("[value=" + option + "]")).to_have_js_property("disabled", True)
        github = tracker("GitHub")
        for option in ("all_tasks", "direct_and_queue"):
            expect(github.locator("[value=" + option + "]")).to_have_js_property("disabled", True)
        github.select_option("selective")
        mixed = json.loads(manifest.input_value())
        assert mixed["issue_publication"] == expected["issue_publication"]
        assert set(mixed["capabilities"]) == {vendor.CAP, "tracker.issue.create"}
        github.select_option("off")
        slack.press("Space")
        teams.press("Space")
        assert json.loads(manifest.input_value()) == role(vendor, queue=True, slack=True, teams=True)
        upload(expected)
        expect(selected).to_have_value("direct_and_queue")
        expect(summary).to_have_text(name(vendor) + " issues: direct, queue")
        expect(slack).not_to_be_checked()
        expect(teams).not_to_be_checked()
        expect(editor.locator("#role-issue-guidance")).to_contain_text("A team owner, reviewer or company admin")
        if vendor is not linear:
            expect(editor.locator("#role-issue-guidance")).to_contain_text("in Work Desk")
        summary.scroll_into_view_if_needed()
        desk.record(page, key(vendor) + "-tasks-setup")
        return expected, publish(expected)


def keyboard(args, vendor):
    with company(args, provider(vendor)) as (api, origin, token, worker, server), sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        pack, digest = studio(desk, origin, token, api, vendor)
        seat, employee, deployment = provision(api, origin, server, vendor, pack)
        assert deployment["digest"] == digest
        queue, _ = enroll(api, seat, deployment, employee)
        path = "tasks/" + request(employee, seat, queue)["id"]
        review = proposal(api, path, employee, server, vendor)
        with desk.session(origin, token) as page:
            page.locator("[data-view=review]").press("Enter")
            page.locator(".decision-row").press("Enter")
            card = page.locator("#detail .action-review")
            expect(card).to_contain_text(f"Create a {name(vendor)} issue?")
            expect(card.locator(".proposed-value dd")).to_have_text([TITLE, BODY])
            for private in (PRIVATE, "private-project", "Private client"):
                expect(card).not_to_contain_text(private)
            expect(card.get_by_role("button", name="Decline issue")).to_be_visible()
            desk.record(page, key(vendor) + "-tasks-approval")
            card.get_by_role("button", name="Approve issue").press("Enter")
            expect(page.locator("#detail-notice")).to_have_text("Approval recorded.")
        assert not server.posts
        worker()
        verify(api, path, employee, server, vendor, review, routed=True)
        browser.close()
        print("PASS:", name(vendor), "preserved chat role, published queue role and approved one issue")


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
    for target in VENDORS:
        for case in ("direct", "queue", "lost", "requester", "unenroll", "decline"):
            exercise(args, target, case)
            print("PASS:", name(target), case)
        for case in ("legacy", "manual", "direct-only", "content", "ambiguous_destination", "no_destination"):
            if case == "no_destination" and target is linear:
                continue
            exclusions(args, target, case)
            print("PASS:", name(target), case)
        for channel in ("slack", "teams"):
            channels(args, target, channel)
            print("PASS:", name(target), channel, "selected")
        if args.browser:
            keyboard(args, target)
