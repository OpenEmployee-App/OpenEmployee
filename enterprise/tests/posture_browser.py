"""Managed-device reviews in real Chrome, on an isolated test-verifier installation."""

import argparse
from base64 import urlsafe_b64encode
from datetime import UTC, datetime, timedelta
import json
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from jsonschema import Draft202012Validator, FormatChecker
from playwright.sync_api import expect, sync_playwright

from access_review_browser import database
from fixture_api import Api, RequestFailure, database as socket_database, empty_database
from passkeys import https
from supervision import fixture

ACTION = "fixture.record.put"
TITLE = "Match December invoice"
TARGET = "demo/billing/invoice-105"
ROOT = Path(__file__).resolve().parents[2]


def encode(raw):
    return urlsafe_b64encode(raw).decode("ascii").rstrip("=")


class Device:
    def __init__(self, peer):
        self.bind(peer)
        self.key = Ed25519PrivateKey.generate()
        self.public = encode(self.key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw))
        self.id = str(uuid4())

    def bind(self, peer):
        assert urlsplit(peer).hostname == "127.0.0.1"
        self.url = peer + "/api/v1/enterprise/posture/signals"

    def report(self, context, verdict="compliant", seconds=180):
        fields = ("provider", "tenant", "actor", "organization", "policy_revision", "challenge")
        signal = {k: context[k] for k in fields}
        now = datetime.now(UTC)
        signal.update(device=self.id, verdict=verdict, observed_at=now.isoformat(),
                      expires_at=(now + timedelta(seconds=seconds)).isoformat())
        if verdict != "compliant":
            signal.update(actor=None, challenge=None)
        payload = encode(json.dumps(signal, separators=(",", ":")).encode())
        signature = self.key.sign(("openemployee-posture-v1." + payload).encode())
        body = json.dumps({"payload": payload, "signature": encode(signature)}).encode()
        req = Request(self.url, data=body, headers={"Content-Type": "application/json"})
        with build_opener(ProxyHandler({})).open(req, timeout=20) as response:
            assert response.status == 204


def button(panel, name):
    return panel.get_by_role("button", name=name, exact=True)


def capture(args, page, panel, stage):
    original = page.viewport_size
    for width in (1360, 375, 320):
        page.set_viewport_size({"width": width, "height": 880})
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (stage, width)
        assert panel.evaluate("el => el.scrollWidth <= el.clientWidth + 1"), (stage, width)
        if args.screens:
            panel.screenshot(path=args.screens / f"{stage}-{width}.png")
    page.set_viewport_size(original)


def passkey(page, label, invite=None):
    client = page.context.new_cdp_session(page)
    client.send("WebAuthn.enable")
    client.send("WebAuthn.addVirtualAuthenticator", {"options": {
        "protocol": "ctap2", "transport": "usb", "hasResidentKey": True,
        "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True,
    }})
    if invite:
        button(page, "Invitation or recovery code").click()
        page.get_by_label("Invitation or recovery code", exact=True).fill(invite)
    else:
        page.locator("#account").click()
        button(page, "Set up a passkey").click()
    page.get_by_label("Passkey name").fill(label)
    button(page, "Create passkey").click()
    page.get_by_label("Single-use recovery codes").wait_for(state="visible")
    button(page, "I saved my codes").click()
    page.locator("#passkey-login").click()
    expect(page.locator("#inbox-heading")).to_be_visible()
    return client


def policy_panel(page):
    button(page, "Enterprise").click()
    panel = page.locator(".company-policy")
    panel.locator(":scope > summary").press("Enter")
    expect(button(panel, "Review changes")).to_be_visible()
    return panel


def publish(args, page, device):
    panel = policy_panel(page)
    panel.locator(".device-rules summary").press("Enter")
    required = panel.get_by_label("Actions requiring a managed device", exact=True)
    required.fill(ACTION)
    review = button(panel, "Review changes")
    review.press("Enter")
    expect(required).to_be_focused()
    expect(panel).to_contain_text("Require review first")
    panel.get_by_label("Require review", exact=True).fill(ACTION)
    panel.get_by_label("Device provider", exact=True).fill("fleet")
    panel.get_by_label("Organization at provider").fill("north")
    key = panel.get_by_label("Public verification key")
    key.fill("incomplete")
    review.press("Enter")
    expect(panel).to_contain_text("43-character public verification key")
    expect(button(panel, "Publish policy")).to_have_count(0)
    key.fill(device.public)
    review.press("Enter")
    expect(button(panel, "Back to draft")).to_be_focused()
    expect(panel).to_contain_text("Require a managed device: " + ACTION)
    expect(panel).to_contain_text(device.public)
    capture(args, page, panel, "policy-review")
    button(panel, "Back to draft").press("Enter")
    expect(key).to_have_value(device.public)
    review.press("Enter")
    with page.expect_response("**/enterprise/policy") as published:
        button(panel, "Publish policy").press("Enter")
    assert published.value.ok
    version = published.value.json()
    assert version["revision"] == 1
    assert version["rules"]["review_proof"] == {
        "provider": "fleet", "tenant": "north", "public_key": device.public, "capabilities": [ACTION],
    }
    expect(panel).to_contain_text("Published revision 1.")
    print("PASS: reviewed exact action and provider, rejected incomplete drafts, published policy.")
    return panel


def check_other_channels(args, api, peer, token, task, proposal):
    # A fresh result for a different browser cannot authorize a local session.
    handoff = api(f"tasks/{task}/review")
    contract = json.loads((ROOT / "schemas/runtime-v1.json").read_text())
    for name, value in [("ActionProposal", proposal), ("ProposalReview", handoff)]:
        Draft202012Validator(dict(contract, **{"$ref": "#/$defs/" + name}),
                             format_checker=FormatChecker()).validate(value)
    assert handoff == {"status": "work_desk", "task_id": task}
    with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
        session = Path(tmp) / "session"
        session.touch(mode=0o600)
        session.write_text(token)
        command = [args.binary, "review", task, "--origin", peer, "--token-file", session]

        def review(*flags):
            result = subprocess.run([*command, *flags], capture_output=True, text=True,
                                    env={"TOKIO_WORKER_THREADS": "2"}, timeout=30)
            for private in (token, TARGET, proposal["id"], proposal["digest"]):
                assert private not in result.stdout + result.stderr
            return result

        view = review()
        assert view.returncode == 0
        assert json.loads(view.stdout) == {
            "task_id": task, "status": "work_desk", "url": f"{peer}/?task={task}",
        }
        denied = review("--approve", proposal["digest"])
        assert denied.returncode != 0 and not denied.stdout and "Work Desk" in denied.stderr

    for extra, status in (({}, 409), ({"exception": "CASE-310"}, 422)):
        try:
            api(f"proposals/{proposal['id']}/approve", {"digest": proposal["digest"], **extra})
        except RequestFailure as error:
            assert error.status == status
        else:
            raise AssertionError("A separate sign-in approved a device-controlled action")
    waiting = api("tasks/" + task)
    assert waiting["task"]["state"] == "waiting_approval" and not waiting["receipts"]
    print("PASS: CLI handoff, direct API refusal and no exception by case reference.")


def exercise(args, env, peer, origin, token, browser, archive=None):
    admin = Api(peer, token)
    device = Device(peer)
    faults, approvals = [], []

    def api(path, body=None):
        return admin.call(path, body, prefix="")

    def page():
        tab = browser.new_page(viewport={"width": 1360, "height": 880},
                               ignore_https_errors=True, reduced_motion="reduce")
        tab.set_default_timeout(25_000)
        tab.on("pageerror", lambda _: faults.append("browser exception"))

        def guard(route):
            if not route.request.url.startswith(origin + "/"):
                faults.append("non-local request")
                return route.abort()
            if route.request.url.endswith("/approve"):
                approvals.append(route.request.post_data_json["digest"])
            return route.continue_()

        tab.route("**/*", guard)
        tab.goto(origin)
        return tab

    def run_worker():
        subprocess.run([args.binary, "fixture-executor", "--once"], env=env, check=True,
                       stdout=subprocess.DEVNULL, timeout=60)

    org = api("enterprise/license")["organization_id"]
    if archive:
        from installed_recovery import Terms
        terms = Terms(SimpleNamespace(api=api)).term(1, end=7200)
    else:
        terms = {"key": fixture(org)}
    assert api("enterprise/license", terms)["state"] == "active"
    reviewer = api("employees", {"label": "Sam Rivers"})["id"]
    billing = next(s for s in api("seats")["items"] if s["role"] == "billing")
    team = next(t["id"] for t in api("teams")["items"] if t["label"] == billing["name"])
    api(f"teams/{team}/members", {"employee_id": reviewer, "role": "reviewer"})
    member = Api(peer, api(f"employees/{reviewer}/session", {})["token"])
    for path in ("enterprise/policy", "enterprise/posture/holds"):
        try:
            member.call(path, prefix="")
        except RequestFailure as error:
            assert error.status == 403
        else:
            raise AssertionError("A team reviewer obtained company controls")

    owner = page()
    owner.locator("#token").fill(token)
    owner.locator("#enter").press("Enter")
    controls = publish(args, owner, device)
    task = api("tasks", {"seat_id": billing["id"], "title": TITLE, "input": {
        "resource": TARGET, "field": "status", "value": "matched", "expected_revision": 0,
    }})["id"]
    run_worker()
    initial = api("tasks/" + task)
    assert initial["task"]["state"] == "waiting_approval" and not initial["receipts"]
    proposal = initial["review"]
    assert proposal["effect"]["capability"] == ACTION and proposal["requires_session_proof"]
    with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
        path = Path(tmp) / "invite"
        subprocess.run([
            args.binary, "passkey-invitation", "--origin", origin,
            "--administrator", api("session")["id"], "--employee", reviewer,
            "--token-file", path,
        ], env=env, check=True, stdout=subprocess.DEVNULL)
        reader = page()
        passkey(reader, "Review desk", invite=path.read_text().strip())
    expect(reader.locator("#account-kind")).to_have_text("Employee")
    expect(reader.locator(".company-policy")).to_have_count(0)
    card = reader.get_by_role("region", name="Approval requested")
    approve = button(card, "Approve this action")
    check_device = button(card, "Check this device")
    reference = card.get_by_text("Device check reference", exact=True)

    def check_device_status():
        with reader.expect_response("**/enterprise/posture") as status:
            check_device.press("Enter")
        assert status.value.ok
        body = status.value.json()
        assert body["actor"] == reviewer and body["organization"] == org
        assert body["provider"] == "fleet" and body["tenant"] == "north"
        assert body["policy_revision"] == 1
        return body

    def confirm():
        with reader.expect_response("**/approve") as result:
            approve.press("Enter")
        assert result.value.ok
        expect(reader.locator("#detail-notice")).to_have_text("Approval recorded.")

    button(reader.locator("#tasks"), TITLE).press("Enter")
    expect(card).to_contain_text(TARGET)
    expect(card).not_to_contain_text("15 minutes")
    expect(approve).to_be_disabled()
    expect(reference).to_be_hidden()
    context = check_device_status()
    assert context["valid_until"] is None and not context["on_hold"]
    expect(reference).to_be_visible()
    reference.press("Enter")
    expect(card.locator("details[open] code")).to_have_text(context["challenge"])
    reference.press("Enter")
    capture(args, reader, card, "check-required")
    device.report(context, seconds=8)
    assert check_device_status()["valid_until"]
    expect(approve).to_be_focused()
    expect(reference).to_be_hidden()
    expect(card).to_contain_text("device check expired", timeout=20_000)
    expect(approve).to_be_disabled()
    assert check_device_status()["valid_until"] is None and not approvals
    device.report(context)
    assert check_device_status()["valid_until"]
    expect(approve).to_be_enabled()
    check_other_channels(args, api, peer, token, task, proposal)
    capture(args, reader, card, "verified")
    confirm()
    assert approvals == [proposal["digest"]]
    print("PASS: passkey check, real proof expiry, fresh check and exact approval.")

    # Accept a real approval, then hold that device before dispatch. The
    # executor must return the same practice action for a new decision.
    device.report(context, "noncompliant")
    run_worker()
    paused = api("tasks/" + task)
    assert paused["task"]["state"] == "waiting_approval" and not paused["receipts"]
    assert paused["review"]["digest"] == proposal["digest"]
    if archive:
        administrator = api("session")["id"]
        subprocess.run([args.binary, "backup", archive], env=env, check=True,
                       timeout=480, stdout=subprocess.DEVNULL)
    reader.locator("#refresh-detail").press("Enter")
    expect(check_device).to_be_visible()
    assert check_device_status()["on_hold"]
    expect(approve).to_be_disabled()
    expect(reference).to_be_hidden()
    expect(card).to_contain_text("on hold")
    capture(args, reader, card, "on-hold")

    holds = controls.locator(".device-holds")
    holds.get_by_text("Devices on hold", exact=True).press("Enter")
    expect(holds).to_contain_text("Device held")
    device.report(context)
    assert check_device_status()["on_hold"]
    button(holds, "Refresh devices").press("Enter")
    expect(holds).to_contain_text("Reported compliant")
    expect(button(holds, "Release hold")).to_have_count(0)
    assert not api("enterprise/posture/holds")["items"][0]["can_release"]
    print("PASS: new hold stopped dispatch, later compliance alone did not release it.")

    passkey(owner, "Administrator desk")
    holds = policy_panel(owner).locator(".device-holds")
    holds.get_by_text("Devices on hold", exact=True).press("Enter")
    release = button(holds, "Release hold")
    ref = holds.get_by_label("Review reference")
    expect(release).to_be_visible()
    capture(args, owner, holds, "held-device")
    owner.set_viewport_size({"width": 320, "height": 880})
    ref.fill("missing reference format")
    with owner.expect_response("**/holds/*/release") as invalid:
        release.press("Enter")
    assert invalid.value.status == 422
    expect(holds).to_contain_text("without spaces")
    ref.fill("CASE-310")
    device.report(context)
    with owner.expect_response("**/holds/*/release") as stale:
        release.press("Enter")
    assert stale.value.status == 409
    expect(release).to_be_disabled()
    expect(holds).to_contain_text("Refresh devices")
    button(holds, "Refresh devices").press("Enter")
    ref.fill("CASE-311")
    with owner.expect_response("**/holds/*/release") as accepted:
        release.press("Enter")
    assert accepted.value.status == 204
    assert accepted.value.request.post_data_json["reference"] == "CASE-311"
    expect(holds).to_contain_text("Hold released.")
    expect(button(holds, "Refresh devices")).to_be_focused()
    button(holds, "Refresh devices").press("Enter")
    expect(holds).to_contain_text("No devices on hold.")
    print("PASS: independent passkey administrator, invalid reference, stale decision and reviewed release.")

    unblocked = check_device_status()
    assert not unblocked["on_hold"] and unblocked["valid_until"] is None
    assert unblocked["challenge"] != context["challenge"]
    expect(approve).to_be_disabled()
    expect(reference).to_be_visible()
    reference.press("Enter")
    expect(card.locator("details[open] code")).to_have_text(unblocked["challenge"])
    reference.press("Enter")
    device.report(unblocked)
    assert check_device_status()["valid_until"]
    expect(approve).to_be_focused()
    confirm()
    assert approvals == [proposal["digest"], proposal["digest"]]
    run_worker()
    with reader.expect_response("**/tasks/" + task) as final:
        reader.locator("#refresh-detail").press("Enter")
    assert final.value.ok
    body = final.value.json()
    done = body.get("detail", body)
    assert done["task"]["id"] == task and done["task"]["state"] == "done"
    assert len(done["receipts"]) == 1 and done["receipts"][0]["verified"]
    expect(reader.get_by_role("region", name="Action verified")).to_be_visible()
    expect(check_device).to_have_count(0)
    reader.locator("#task-dialog").press("Escape")
    reader.locator("#leave").click()
    expect(reader.locator("#token")).to_be_visible()
    expect(reader.locator("body")).not_to_contain_text(TITLE)
    assert not faults, faults
    print("PASS: release did not revive proof or approval; fresh approval produced one verified receipt.")
    if archive:
        return administrator, reviewer, task, device, context


def restore_check(args, browser, archive, original_origin, snapshot):
    administrator, reviewer, task, device, prior = snapshot
    with empty_database(args) as env, tempfile.TemporaryDirectory(dir=args.directory) as tmp:
        def command(*parts):
            subprocess.run([args.binary, *parts], env=env, check=True, timeout=480,
                           stdout=subprocess.DEVNULL)

        command("restore", archive)
        recovery = Path(tmp) / "recovery"
        command("recovery-session", "--administrator", administrator, "--token-file", recovery)
        with https(args, env, port=urlsplit(original_origin).port) as (_, peer, origin, _):
            assert origin == original_origin
            client = Api(peer, recovery.read_text().strip())
            device.bind(peer)

            def api(path, body=None):
                return client.call(path, body, prefix="")

            def old_check():
                try:
                    device.report(prior)
                except HTTPError as error:
                    assert error.code == 409
                else:
                    raise AssertionError("A pre-restore challenge became usable")

            seats = api("seats")["items"]
            assert seats and all(row["paused"] for row in seats)
            retention = "enterprise/audit/retention"
            policy = api(retention)["policy"]
            assert policy["review_required"]
            old_check()
            api(retention, {"revision": policy["revision"],
                            "change": {"action": "reconcile", "reference": "RESTORE-DEVICE"}})
            old_check()
            held, = api("enterprise/posture/holds")["items"]
            assert not held["can_release"] and held["verdict"] == "noncompliant"
            invitation = Path(tmp) / "invite"
            command("passkey-invitation", "--origin", origin, "--administrator", administrator,
                    "--employee", reviewer, "--token-file", invitation)
            def restored_tab():
                page = browser.new_page(ignore_https_errors=True, reduced_motion="reduce")
                page.route("**/*", lambda r: r.continue_() if r.request.url.startswith(origin + "/") else r.abort())
                page.goto(origin)
                return page

            tab = restored_tab()
            passkey(tab, "Restored desk", invite=invitation.read_text().strip())
            expect(tab.locator("#account-kind")).to_have_text("Employee")
            button(tab.locator("#tasks"), TITLE).press("Enter")
            card = tab.get_by_role("region", name="Approval requested")

            def check():
                with tab.expect_response("**/enterprise/posture") as result:
                    button(card, "Check this device").press("Enter")
                assert result.value.ok
                return result.value.json()

            fresh = check()
            assert fresh["challenge"] != prior["challenge"] and fresh["valid_until"] is None
            device.report(fresh)
            remediated = check()
            assert remediated["on_hold"] and remediated["valid_until"] is None
            expect(button(card, "Approve this action")).to_be_disabled()
            pending, = api("enterprise/posture/holds")["items"]
            assert pending["id"] == held["id"] and pending["revision"] == held["revision"] + 1
            assert pending["verdict"] == "compliant"
            assert all(row["paused"] for row in api("seats")["items"])
            assert not api("tasks/" + task)["receipts"]
            print("PASS: restored paused, old challenge refused across reconciliation; new check preserved the hold.")

            manager = restored_tab()
            manager.locator("#token").fill(client.token)
            manager.locator("#enter").press("Enter")
            expect(manager.locator("#account-kind")).to_have_text("Administrator")
            passkey(manager, "Restored administrator")
            holds = policy_panel(manager).locator(".device-holds")
            holds.get_by_text("Devices on hold", exact=True).press("Enter")
            release = button(holds, "Release hold")
            expect(release).to_be_visible()
            holds.get_by_label("Review reference").fill("RESTORE-REVIEW")
            tab.locator("#task-dialog").press("Escape")
            with tab.expect_response("**/passkeys/logout") as ended:
                tab.locator("#leave").press("Enter")
            assert ended.value.status == 204
            expect(tab.locator("#token")).to_be_visible()
            with manager.expect_response("**/holds/*/release") as denied:
                release.press("Enter")
            assert denied.value.status == 409
            button(holds, "Refresh devices").press("Enter")
            expect(holds).to_contain_text("Reported compliant")
            expect(holds).to_contain_text("Needs a current device check")
            expect(release).to_have_count(0)
            for current in (tab, manager):
                current.wait_for_load_state("networkidle")
                current.close()
            print("PASS: signing out on the restored device invalidated the administrator's open release form.")


def check(args):
    args.postgres_socket = args.restore
    source = socket_database(args, fixture=True) if args.restore else database(args)
    with source as (env, token), tempfile.TemporaryDirectory(dir=args.directory) as root, sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
        ])
        expect.set_options(timeout=20_000)
        try:
            archive = Path(root) / "archive" if args.restore else None
            with https(args, env) as (_, peer, origin, _):
                snapshot = exercise(args, env, peer, origin, token, browser, archive)
            if archive:
                restore_check(args, browser, archive, origin, snapshot)
        finally:
            browser.close()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screens", type=Path)
    cli.add_argument("--restore", action="store_true",
                     help="Use the oe-restore-fixture build and an isolated openemployee socket cluster to check a full restore.")
    args = cli.parse_args()
    if not __debug__ or any(p.resolve().is_relative_to(ROOT) for p in [args.directory, args.screens] if p):
        cli.error("Use assertions and private output outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    if args.screens:
        args.screens.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(args)
