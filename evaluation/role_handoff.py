"""Check private role export and a named handbook transfer in a disposable company."""

import argparse
from copy import copy
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from uuid import UUID, uuid4

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, RequestFailure, database, serving
from diagnostic_recovery import migrations
from role_practice import GUIDANCE, model, teach

GAP = "Who checks a holiday collection?"
RESOLVED = "On holidays ask the duty registrar to confirm before collection."


def action(parent, name):
    return parent.get_by_role("button", name=name, exact=True)


def sign_in(browser, origin, token, failures):
    page = browser.new_page(
        viewport={"width": 1360, "height": 920}, reduced_motion="reduce"
    )
    page.set_default_timeout(10000)
    page.on("pageerror", lambda _: failures.append("uncaught browser error"))

    def local(route):
        if route.request.url.startswith(origin + "/"):
            return route.continue_()
        failures.append("nonlocal request")
        route.abort()

    page.route("**/*", local)
    page.goto(origin)
    page.locator("#token").fill(token)
    page.locator("#enter").press("Enter")
    page.locator("[data-view=studio]").click()
    expect(page.locator("#interview-start")).to_be_visible()
    return page


def capture(args, page, element, label):
    for width in (1360, 375, 320):
        page.set_viewport_size({"width": width, "height": 850})
        element.scroll_into_view_if_needed()
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (
            width,
            label,
        )
        assert element.evaluate("el => el.scrollWidth <= el.clientWidth + 1"), (
            width,
            label,
        )
        if args.screenshots:
            page.screenshot(path=args.directory / f"{label}-{width}.png")
    page.set_viewport_size({"width": 1360, "height": 920})


def resume(page):
    page.get_by_label("Filter recent interviews").fill("registrar")
    action(page, "Resume interview: Loan registrar").press("Enter")
    expect(page.locator("#interview h3").first).to_have_text("Loan registrar")


def export_role(args, page, session):
    resume(page)
    panel = page.locator("#interview .interview-delivery").filter(
        has_text="Portable role"
    )
    reviewed = panel.get_by_role("checkbox")
    button = action(panel, "Download role pack")
    expect(button).to_be_disabled()
    expect(action(panel, "Review in role editor")).to_be_disabled()
    capture(args, page, panel, "role-export")
    # A successful HTTP response is not enough: its contents must still match.
    downloads = []
    page.on("download", lambda item: downloads.append(item))
    path = "**/api/v1/onboarding/*/role"

    def substitute(route):
        response = route.fetch()
        assert response.ok
        route.fulfill(
            response=response, json={**response.json(), "title": "Unreviewed content"}
        )

    page.route(path, substitute, times=1)
    reviewed.press("Space")
    button.press("Enter")
    expect(page.locator("#interview-status")).to_contain_text("differs")
    expect(button).to_be_disabled()
    assert not downloads
    page.set_viewport_size({"width": 320, "height": 760})
    reviewed.press("Space")
    page.keyboard.press("Tab")
    expect(button).to_be_focused()
    with page.expect_download() as file, page.expect_response(path) as sent:
        page.keyboard.press("Enter")
    assert sent.value.ok and sent.value.request.post_data_json == {
        "revision": session["revision"],
        "role_digest": session["readiness"]["draft_digest"],
        "confirm_portable": True,
    }
    assert file.value.suggested_filename == "registrar.json" and len(downloads) == 1
    raw = file.value.path().read_text()
    assert json.loads(raw) == session["workbook"]["draft"]["role"]
    assert all(
        secret not in raw
        for secret in (
            "Teacher-only",
            "Loan specialist",
            "Record signed movement dates.",
            "Use signed dates",
        )
    )
    page.set_viewport_size({"width": 1360, "height": 920})
    return raw


def verify_person(args, env, employee):
    # Local fixture identity proof only, following peer_desk.py. No live IdP.
    db = urlsplit(env["DATABASE_URL"]).path.lstrip("/")
    assert re.fullmatch(r"oe_eval_[0-9a-f]{32}", db)
    subprocess.run(
        [
            "docker",
            "exec",
            args.postgres,
            "psql",
            "-XqAt",
            "-U",
            "openemployee",
            "-d",
            db,
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            f"UPDATE sessions SET proof_kind='oidc' WHERE principal_id='{UUID(employee)}'",
        ],
        check=True,
        timeout=15,
        stdout=subprocess.DEVNULL,
    )


def team_owner(admin, args, env, team):
    person = admin.call("employees", {"label": "Leslie Rowan"}, prefix="")["id"]
    admin.call(
        f"teams/{team}/members", {"employee_id": person, "role": "owner"}, prefix=""
    )
    token = admin.call(f"employees/{person}/session", {}, prefix="")["token"]
    verify_person(args, env, person)
    return person, token


def practice(editor, interview, *, repeat=True):
    path = "onboarding/" + interview["id"]
    profile = editor.call("models", prefix="")["items"][0]["id"]

    def revise(route, **kwargs):
        nonlocal interview
        body = {
            "version": {"revision": interview["revision"], "request_id": str(uuid4())},
            **kwargs,
        }
        interview = editor.call(path + "/" + route, body, prefix="")

    # The existing fixture deliberately makes the first date wrong.
    for _ in range(2 if repeat else 1):
        revise(
            "round",
            profile=profile,
            operation="practice",
            reviewed_digest=interview["readiness"]["exercise_digest"],
        )
    for index in range(2):
        revise(
            "reviews",
            case=index,
            passed=True,
            note="Teacher-only: confirmed against the signed form.",
            reviewed_digest=interview["readiness"]["practice"]["review_digest"],
        )
    assert interview["readiness"]["practice"]["passed"] == 2
    assert interview["readiness"]["practice"]["complete"] == (not interview["readiness"]["gaps"])
    return interview


def handoff(args, browser, env, admin, editor, page, session, team, failures):
    sender = page.get_by_role("region", name="Handbook handoff", exact=True)
    action(sender, "Choose an owner").press("Enter")
    expect(sender.get_by_role("alert")).to_contain_text("verified sign-in")
    expect(action(page, "Download role pack")).to_be_enabled()
    verify_person(args, env, editor.call("session", prefix="")["id"])
    action(sender, "Check current status").press("Enter")
    expect(sender).to_contain_text("Resolve the open questions")
    expect(page.locator(".interview-gaps")).to_contain_text(GAP)
    expect(page.locator(".practice-overview")).to_contain_text("2 passed")
    capture(args, page, sender, "gap-blocked")
    recipient, key = team_owner(admin, args, env, team)
    _, other = team_owner(admin, args, env, team)
    target = next(
        row for row in editor.call("seats", prefix="")["items"] if row["name"] == "Sam Rivera"
    )
    seat = target["id"]
    path = "onboarding/" + session["id"]
    try:
        editor.call(path + "/handoff", {
            "request_id": str(uuid4()), "revision": session["revision"],
            "role_digest": session["readiness"]["draft_digest"], "seat_id": seat,
            "recipient_id": recipient, "expected_handbook_revision": 0, "confirm_share": True,
        }, prefix="")
    except RequestFailure as exc:
        assert exc.status == 409
    else:
        raise AssertionError("An unanswered question did not block handbook sharing")
    entry = next(index for index, row in enumerate(session["workbook"]["draft"]["handbook"])
                 if row["topic"] == "recurrence")
    fixed = editor.call(path + "/guidance", {
        "version": {"revision": session["revision"], "request_id": str(uuid4())},
        "entry": entry, "guidance": RESOLVED, "resolve_gap": 0,
    }, prefix="")
    assert not fixed["readiness"]["gaps"] and fixed["readiness"]["practice"]["passed"] == 0
    assert fixed["readiness"]["draft_digest"] == session["readiness"]["draft_digest"]
    assert fixed["readiness"]["exercise_digest"] != session["readiness"]["exercise_digest"]
    current = practice(editor, fixed, repeat=False)
    action(sender, "Check again").press("Enter")
    expect(sender).to_contain_text("The draft changed")
    action(page, "All interviews").press("Enter")
    resume(page)
    admin.call(
        f"seats/{seat}/pause",
        {"paused": True, "expected_revision": target["control_revision"]},
        prefix="",
    )
    options = "onboarding/" + current["id"] + "/handoff"
    entries = editor.call(options, prefix="")["entries"]
    assert len(entries) == len(GUIDANCE)
    guidance = dict(GUIDANCE, recurrence=RESOLVED)
    assert {entry["guidance"] for entry in entries} == set(guidance.values())
    assert not any(note in json.dumps(current["workbook"]["draft"]["role"]) for note in GUIDANCE.values())
    reviewer = sign_in(browser, admin.url, key, failures)
    reader = Api(admin.url, key)
    inbox = reviewer.get_by_role("region", name="Incoming handbook offers")

    def offer():
        person = sender.get_by_label("Receiving owner")
        employee = sender.get_by_label("AI employee")
        expect(person).to_have_value("")
        expect(employee).to_have_value("")
        labels = person.locator("option").all_text_contents()
        assert len(labels) == 3 and len(set(labels)) == 3
        employee.select_option(seat)
        expect(action(sender, "Review offer")).to_be_disabled()
        person.select_option(recipient)
        chosen = person.locator("option:checked").inner_text()
        action(sender, "Review offer").press("Enter")
        expect(sender.get_by_role("heading")).to_contain_text(chosen)
        expect(sender).to_contain_text("one hour")
        expect(sender.locator(".delivery-guidance p")).to_have_text(
            [item["guidance"] for item in entries]
        )
        send = action(sender, "Send offer")
        expect(send).to_be_disabled()
        sender.get_by_role("checkbox").press("Space")
        page.keyboard.press("Tab")
        expect(send).to_be_focused()
        return send

    def preview():
        action(reviewer, "Handbook offers").press("Enter")
        action(inbox, "Review handbook for Sam Rivera").press("Enter")
        expect(inbox.get_by_role("heading")).to_have_text("Handbook for Sam Rivera")
        expect(inbox.locator("time")).to_contain_text("Expires")
        expect(inbox.locator(".delivery-guidance p")).to_have_text(
            [item["guidance"] for item in entries]
        )
        expect(inbox).not_to_contain_text("Teacher-only")
        expect(inbox).not_to_contain_text("Proposed movement date")
        expect(action(inbox, "Accept handbook")).to_be_disabled()

    def book():
        return reader.call(f"seats/{seat}/handbook", prefix="")

    action(sender, "Choose an owner").press("Enter")
    send = offer()
    capture(args, page, sender, "offer-confirmation")
    sent = []

    def lose_reply(route):
        assert route.request.method == "POST"
        response = route.fetch()
        assert response.ok
        sent.append(response.json())
        route.abort()

    page.route("**/onboarding/*/handoff", lose_reply, times=1)
    send.press("Enter")
    expect(sender.get_by_role("alert")).to_contain_text("No confirmation")
    expect(action(sender, "Send offer")).to_have_count(0)
    action(sender, "Check current status").press("Enter")
    expect(sender).to_contain_text("Awaiting")
    (pending,) = sent
    assert pending["recipient_id"] == recipient and pending["seat_id"] == seat
    assert Api(admin.url, other).call("onboarding/handoffs", prefix="") == {"items": []}
    preview()
    capture(args, reviewer, inbox, "recipient-preview")
    action(sender, "Withdraw offer").press("Enter")
    expect(sender).to_contain_text("Offer withdrawn")
    inbox.get_by_role("checkbox").press("Space")
    action(inbox, "Accept handbook").press("Enter")
    expect(inbox.get_by_role("alert")).to_contain_text("no longer available")
    expect(inbox.locator(".delivery-guidance")).to_have_count(0)
    assert book()["revision"] == 0

    action(sender, "Check handoff options").press("Enter")
    offer().press("Enter")
    expect(sender).to_contain_text("Awaiting")
    preview()
    action(inbox, "Decline offer").press("Enter")
    action(inbox, "Confirm decline").press("Enter")
    expect(inbox).to_contain_text("Offer declined")
    assert book()["revision"] == 0
    assert reader.call("onboarding/handoffs", prefix="") == {"items": []}

    action(page, "All interviews").press("Enter")
    resume(page)
    action(sender, "Choose an owner").press("Enter")
    offer().press("Enter")
    expect(sender).to_contain_text("Awaiting")
    preview()
    # The first open page wins. A second page must not consume the same review.
    second = sign_in(browser, admin.url, key, failures)
    action(second, "Handbook offers").press("Enter")
    action(second, "Review handbook for Sam Rivera").press("Enter")
    older = second.get_by_role("region", name="Incoming handbook offers")
    expect(older.get_by_role("checkbox")).to_be_visible()
    reviewer.set_viewport_size({"width": 320, "height": 750})
    inbox.get_by_role("checkbox").press("Space")
    reviewer.keyboard.press("Tab")
    expect(action(inbox, "Accept handbook")).to_be_focused()
    with reviewer.expect_response("**/handoffs/*/accept") as accepted:
        reviewer.keyboard.press("Enter")
    assert accepted.value.ok and accepted.value.json() == {"revision": 1}
    expect(inbox.get_by_role("heading")).to_have_text("Handbook accepted")
    expect(action(inbox, "Accept handbook")).to_have_count(0)
    capture(args, reviewer, inbox, "handbook-accepted")
    older.get_by_role("checkbox").press("Space")
    with second.expect_response("**/handoffs/*/accept") as conflict:
        action(older, "Accept handbook").press("Enter")
    assert conflict.value.status in (404, 409)
    expect(older.get_by_role("alert")).to_be_visible()
    expect(older.locator(".delivery-guidance")).to_have_count(0)
    assert reader.call("onboarding/handoffs", prefix="") == {"items": []}
    received = book()
    assert received["revision"] == 1 and received["approved_by"] == recipient
    assert received["entries"] == entries
    employee = next(
        row for row in reader.call("seats", prefix="")["items"] if row["id"] == seat
    )
    assert employee["paused"] and employee["mode"] == "shadow"
    assert employee["role_digest"] == current["readiness"]["draft_digest"]

    # Advance only this page's clock. A new offer would replace version one;
    # the browser should remove its text and controls even without a refresh.
    action(page, "All interviews").press("Enter")
    resume(page)
    action(sender, "Choose an owner").press("Enter")
    offer().press("Enter")
    expect(sender).to_contain_text("Awaiting")
    reviewer.clock.install()
    preview()
    expect(inbox).to_contain_text("replaces handbook version 1")
    inbox.get_by_role("checkbox").press("Space")
    reviewer.clock.fast_forward("01:01:00")
    expect(inbox.get_by_role("heading")).to_have_text("Offer expired")
    expect(inbox.get_by_role("heading")).to_be_focused()
    expect(inbox.locator(".delivery-guidance")).to_have_count(0)
    expect(action(inbox, "Accept handbook")).to_have_count(0)
    expect(action(inbox, "Decline offer")).to_have_count(0)
    assert book()["revision"] == 1
    action(sender, "Withdraw offer").press("Enter")
    expect(sender).to_contain_text("Offer withdrawn")


def movement(day):
    return {"capability": "fixture.record.put", "arguments": {"value": day},
            "target": {"resource": "movement", "connection": "00000000-0000-0000-0000-000000000e50"}}


def check_replay(publisher, digest, endpoint, proposals, *, role="registrar"):
    model_id = publisher.call("models", {"profile": {
        "label": "Read-only local rehearsal", "model": "fixture",
        "endpoint": endpoint, "data": {"scope": "all_authorized"}, "max_call_micros": 0,
    }}, prefix="")["id"]
    tool = {"resource": "movement", "operation": {
        "capability": "fixture.record.put", "method": "patch", "path": [{"kind": "resource"}],
        "arguments": {"value": {"kind": "text", "required": True}},
        "body": {"value": {"$arg": "value"}}, "verification": {"kind": "receipt", "pointer": "/receipt"},
    }}
    suite = {"role": role, "role_digest": digest, "cases": [
        {"id": "signed", "duty": "record", "input": {"signed": True, "day": "Monday"},
         "tools": [tool], "expected": {"kind": "effect", "effect": movement("Monday")}},
        {"id": "unsigned", "duty": "record", "input": {"signed": False, "day": "Monday"},
         "tools": [], "expected": {"kind": "hold"}},
    ]}
    path = f"models/{model_id}/replay"
    failed = publisher.call(path, suite, prefix="")
    assert not failed["passed"] and failed["cases"] == [{"id": "signed", "duty": "record", "passed": False}]
    passed = publisher.call(path, suite, prefix="")
    assert passed["passed"] and all(row["passed"] for row in passed["cases"])
    assert [row["id"] for row in passed["cases"]] == ["signed", "unsigned"]
    assert failed["suite_sha256"] == passed["suite_sha256"]
    assert proposals == ["Tuesday", "Monday", "hold"]
    print("PASS: imported role, unchanged expectations, wrong date refused, signed action and unsigned hold.",
          passed["suite_sha256"])


def install_from_git(args, session, raw, endpoint, proposals):
    """Take only the browser's reviewed manifest through a private local repository."""
    pack = json.loads(raw)
    digest = session["readiness"]["draft_digest"]
    assert sha256(json.dumps(pack, sort_keys=True, separators=(",", ":"),
                             ensure_ascii=False).encode()).hexdigest() == digest
    assert set(pack) == {"schema_version", "role", "title", "mission", "duties",
                         "capabilities", "tool_modules"}
    assert all(set(duty) == {"id", "description", "evidence"} for duty in pack["duties"])
    assert not pack["tool_modules"] and pack["capabilities"] == ["fixture.record.put"]
    private = session["workbook"]["draft"]
    for case in private["scenarios"]:
        assert case["situation"] not in raw and case["expected"] not in raw
    assert not any(line["guidance"] in raw for line in private["handbook"])
    assert GAP not in raw and RESOLVED not in raw
    with TemporaryDirectory(dir=args.directory) as scratch:
        folder = Path(scratch)
        tree = folder / "roles"
        tree.mkdir(mode=0o700)
        isolated = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        isolated.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

        def git(*command):
            return subprocess.check_output(
                ["git", "-c", "core.hooksPath=" + os.devnull, *command],
                env=isolated, cwd=tree, timeout=30, text=True,
            )

        filename = "registrar.json"
        git("init", "--quiet", "--initial-branch=main")
        (tree / filename).write_text(raw)
        git("add", "--", filename)
        git("-c", "user.name=Exercise", "-c", "user.email=fixture@example.invalid",
            "commit", "--quiet", "-m", "Review a reusable job")
        assert git("ls-tree", "--name-only", "-r", "HEAD").splitlines() == [filename]
        checkout = folder / "clean"
        git("clone", "--quiet", "--local", "--no-hardlinks", str(tree), str(checkout))
        portable = checkout / filename
        assert portable.read_text() == raw
        with database(args) as (fresh, token):
            auth = folder / "local-session"
            auth.write_text(token)
            auth.chmod(0o600)

            def cli(*command):
                return subprocess.check_output(
                    [args.binary, *command], env=fresh, timeout=45, text=True,
                ).strip()

            assert cli("validate-role", portable) == f"registrar {digest}"
            assert cli("role-import", portable, "--token-file", auth) == digest
            assert json.loads(cli("role-export", "registrar", digest, "--token-file", auth)) == pack
            auth.unlink()
            with serving(args.binary, fresh) as url:
                publisher = Api(url, token)
                assert publisher.call("roles/registrar/" + digest, prefix="") == pack
                assert publisher.call("onboarding", prefix="")["items"] == []
                assert publisher.call("seats", prefix="")["items"] == []
                check_replay(publisher, digest, endpoint, proposals)
                team = publisher.call("teams", {"label": "Other museum"}, prefix="")["id"]
                imported = publisher.call("onboarding", {
                    "team_id": team, "preset": pack, "brief": {"title": "Loan registrar", "inputs": []},
                }, prefix="")
                assert imported["workbook"]["setup"]["preset"] == pack
                assert not imported["workbook"]["sources"] and not imported["workbook"]["decisions"]
                assert len(imported["readiness"]["unresolved"]) == 11
                assert not imported["readiness"]["review_ready"] and imported["workbook"]["draft"] is None
        print("PASS: reviewed browser export -> private Git -> CLI import/export -> fresh interview.", digest)


def check(args):
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    source = copy(args)
    if args.previous:
        source.binary = args.previous
    proposals = []

    def replay(context):
        assert not any(field in json.dumps(context) for field in
                       ["Teacher-only", "Loan specialist", GAP, RESOLVED, "expected", "handbook"])
        if not context["request"]["signed"]:
            assert not context["allowed_tools"]
            proposals.append("hold")
            return {"kind": "hold"}
        value = context["request"]["day"] if proposals else "Tuesday"
        proposals.append(value)
        return {"kind": "propose", "effect": movement(value)}

    with (
        database(source) as (env, bootstrap),
        model(draft_gaps=[GAP], replay=replay) as (endpoint, samples),
    ):
        with serving(source.binary, env) as origin:
            token = teach(origin, bootstrap, endpoint, fixture_action=True)
            editor = Api(origin, token)
            catalog = editor.call("onboarding", prefix="")
            job = next(row for row in catalog["items"] if row["title"] == "Loan registrar")
            session = editor.call("onboarding/" + job["id"], prefix="")
            session = practice(editor, session)
            assert session["readiness"]["gaps"] == [GAP]
            assert not session["readiness"]["practice"]["complete"]
            before = migrations(args, env)
        with serving(args.binary, env) as origin:
            editor = Api(origin, token)
            assert editor.call("onboarding/" + job["id"], prefix="") == session
            after = migrations(args, env)
            assert after[:len(before)] == before
            if args.previous:
                assert len(after) > len(before)
            print("PASS: private workbook and practice preserved;", len(before), "to", len(after),
                  "verified migrations through", after[-1].split("|")[0])
            raw = review_in_browser(args, env, Api(origin, bootstrap), editor, session, job, samples)
        install_from_git(args, session, raw, endpoint, proposals)


def review_in_browser(args, env, admin, editor, session, job, samples):
    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--no-proxy-server",
                "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
            ],
        )
        failures = []
        try:
            page = sign_in(browser, admin.url, editor.token, failures)
            raw = export_role(args, page, session)
            assert not failures and samples == [2, 2]
            handoff(
                args,
                browser,
                env,
                admin,
                editor,
                page,
                session,
                job["team_id"],
                failures,
            )
            assert not failures and samples == [2, 2, 2]
        finally:
            browser.close()
        print("Passed: private role export and reviewed owner handoff.")
        return raw


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--previous", type=Path, help="Start with an older database and executable")
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", required=True, type=int)
    cli.add_argument("--directory", required=True, type=Path)
    cli.add_argument("--screenshots", action="store_true")
    options = cli.parse_args()
    if not __debug__ or options.directory.resolve().is_relative_to(
        Path(__file__).resolve().parents[1]
    ):
        cli.error(
            "Use private scratch storage outside the checkout, without Python optimization."
        )
    check(options)
