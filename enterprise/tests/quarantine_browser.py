"""Exercise masked request review with the installed-recovery test verifier."""

import argparse
from contextlib import contextmanager
import hmac
import json
from pathlib import Path
import secrets
import subprocess
import sys
from tempfile import NamedTemporaryFile
import time
from types import SimpleNamespace
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from uuid import UUID, uuid4

from playwright.sync_api import expect, sync_playwright
from installed_recovery import Terms

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from activity_recovery import sql
from fixture_api import Api, RequestFailure, database
from passkeys import https

ROOT = Path(__file__).resolve().parents[2]


@contextmanager
def review_company(args):
    with database(args) as (env, token), NamedTemporaryFile(dir=args.directory) as key:
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        yield env, token


def slack_request(api, peer, employee, seat, text):
    assert urlsplit(peer).hostname == "127.0.0.1"
    connection = api("connections/preset", {
        "preset": "slack", "label": "Local intake", "endpoint": peer + "/unused",
    })["id"]
    path = f"connections/{connection}/slack"
    secret = secrets.token_hex(32)
    api(path, {"workspace": "T42", "signing_secret": secret, "deliver_results": False})
    api(path + "/actors", {"employee_id": employee, "external_user": "U42"})
    api(path + "/routes", {"channel": "C42", "seat_id": seat})
    event = {"type": "event_callback", "event_id": "E42", "team_id": "T42", "event": {
        "type": "app_mention", "user": "U42", "channel": "C42", "ts": "1234.5", "text": text,
    }}
    body = json.dumps(event).encode()
    now = str(int(time.time()))
    signature = hmac.digest(secret.encode(), f"v0:{now}:".encode() + body, "sha256")
    req = Request(peer + f"/api/v1/ingress/slack/{connection}", data=body, headers={
        "Content-Type": "application/json", "X-Slack-Request-Timestamp": now,
        "X-Slack-Signature": "v0=" + signature.hex(),
    })
    with build_opener(ProxyHandler({})).open(req, timeout=10) as reply:
        task = json.load(reply)["task_id"]
    return task, "connection." + connection.replace("-", "")


def blocked(api, peer, args, env):
    employee = api("employees", {"label": "Jamie Hall"})["id"]
    team = api("teams", {"label": "Operations"})["id"]
    api(f"teams/{team}/members", {"employee_id": employee, "role": "member"})
    login = api(f"employees/{employee}/session", {})["token"]
    model = api("models", {"profile": {
        "label": "Unused", "endpoint": peer + "/unused", "model": "fixture",
        "data": {"scope": "all_authorized"}, "max_call_micros": 0,
    }})["id"]
    role = {"schema_version": 1, "role": "review", "title": "Coordinator",
            "mission": "Verify a date.", "capabilities": [],
            "duties": [{"id": "date", "description": "Verify the date.", "evidence": ["Record"]}]}
    version = api("roles", role)["digest"]
    seat = api("seats", {"team_id": team, "name": "Operations coordinator", "role": "review",
                         "digest": version, "mode": "supervised", "primary": model})["id"]
    if getattr(args, "shorten", False):
        # Use only a synthetic directory grant, rather than a permanent local grant.
        group = uuid4()
        sql(args, env, f"""
            INSERT INTO managed_request_authorities VALUES ('{group}',clock_timestamp()+interval '1 hour');
            INSERT INTO managed_request_seats VALUES ('{group}','{UUID(seat)}');
            INSERT INTO managed_request_members VALUES ('{group}','{UUID(employee)}');
        """)
    else:
        api(f"seats/{seat}/requesters", {"employee_id": employee, "allowed": True})
    text = "Check PRIVATE-CODE with the finance team."
    if getattr(args, "slack", False):
        task, source = slack_request(api, peer, employee, seat, text)
    else:
        source = "human.request"
        task = Api(peer, login).call("tasks", {
            "seat_id": seat, "title": "Verify the deadline", "input": {"request": text},
        }, prefix="")["id"]
    api(f"seats/{seat}/source-rules", {"expected_revision": 0, "rules": [
        {"id": "private-rule", "source": source, "literal": "PRIVATE-CODE", "mode": "block"}
    ]})
    subprocess.run([args.binary, "executor", "--once"], env=env, timeout=50, check=True,
                   stdout=subprocess.DEVNULL)
    assert api(f"tasks/{task}")["task"]["state"] == "waiting"
    assert api("enterprise/quarantine")["items"][0]["status"] == "pending"
    try:
        Api(peer, login).call("enterprise/quarantine/mine", prefix="")
    except RequestFailure as error:
        assert error.status == 403
    else:
        raise AssertionError("An administrator-issued employee session passed as personal consent")
    return employee, task


def button(view, name):
    return view.get_by_role("button", name=name, exact=True)


def widths(tab, view, args, name):
    for width in [1360, 375, 320]:
        tab.set_viewport_size({"width": width, "height": 880})
        assert tab.evaluate("document.documentElement.scrollWidth <= innerWidth"), (name, width)
        assert view.evaluate("el => el.scrollWidth <= el.clientWidth"), (name, width)
        view.screenshot(path=args.directory / f"{name}-{width}.png")


def check(args):
    with review_company(args) as (env, token), https(args, env) as (_, peer, origin, _), sync_playwright() as pw:
        admin = Api(peer, token)

        def api(path, body=None):
            return admin.call(path, body, prefix="")

        if args.demo_verifier:
            from supervision import fixture
            license_input = {"key": fixture(api("enterprise/license")["organization_id"])}
        else:
            license_input = Terms(SimpleNamespace(api=api)).term(1)
        assert api("enterprise/license", license_input)["state"] == "active"
        employee, task = blocked(api, peer, args, env)
        invitation = args.directory / "invitation"
        subprocess.run([args.binary, "passkey-invitation", "--origin", origin,
                        "--administrator", api("session")["id"], "--employee", employee,
                        "--token-file", invitation], env=env, check=True, stdout=subprocess.DEVNULL)
        code = invitation.read_text().strip()
        invitation.unlink()
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
        ])
        errors = []
        expect.set_options(timeout=14000)

        def page():
            tab = browser.new_page(ignore_https_errors=True, reduced_motion="reduce")
            tab.set_default_timeout(14000)
            tab.on("pageerror", lambda _: errors.append("browser error"))
            tab.route("**/*", lambda r: r.continue_() if r.request.url.startswith(origin + "/") else r.abort())
            tab.goto(origin)
            return tab

        reader = page()
        device = reader.context.new_cdp_session(reader)
        device.send("WebAuthn.enable")
        device.send("WebAuthn.addVirtualAuthenticator", {"options": {
            "protocol": "ctap2", "transport": "usb", "hasResidentKey": True,
            "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True,
        }})
        button(reader, "Invitation or recovery code").click()
        reader.get_by_label("Invitation or recovery code", exact=True).fill(code)
        reader.get_by_label("Passkey name").fill("Request desk")
        button(reader, "Create passkey").click()
        reader.get_by_label("Single-use recovery codes").wait_for(state="visible")
        button(reader, "I saved my codes").click()

        owner = page()
        owner.locator("#token").fill(token)
        owner.locator("#enter").press("Enter")
        button(owner, "Enterprise").click()
        owner.get_by_text("Blocked requests", exact=True).click()
        queue = owner.locator("#administration .quarantine")
        expect(queue).to_contain_text("Needs review")
        source_label = "Slack" if args.slack else "Direct request"
        expect(queue).to_contain_text(source_label)
        expect(queue).not_to_contain_text("PRIVATE-CODE")
        expect(queue).not_to_contain_text("finance team")
        widths(owner, queue, args, "admin")
        queue.get_by_label("Offer valid for").select_option("5")
        button(queue, "Offer masked copy").press("Enter")
        expect(queue).to_contain_text("Waiting for requester")
        reader.locator("#passkey-login").click()
        expect(reader.locator("#account-kind")).to_have_text("Employee")
        button(reader, "Reviews").click()
        mine = reader.locator("#administration .quarantine")
        expect(mine).to_contain_text(source_label)
        button(mine, "Review masked request").press("Enter")
        expect(mine).to_contain_text("Check [redacted] with the finance team.")
        expect(mine).not_to_contain_text("PRIVATE-CODE")
        expect(button(mine, "Accept and retry")).to_be_focused()
        reader.locator('button[data-view="desk"]').click()
        expect(mine.locator(".masked-text")).to_have_count(0)
        button(reader, "Reviews").click()
        button(mine, "Review masked request").click()
        expect(mine.locator(".masked-text")).to_be_visible()
        widths(reader, mine, args, "requester")
        button(mine, "Cancel").click()
        expect(mine.locator(".masked-text")).to_have_count(0)
        if args.shorten:
            # The inbox has already advertised five minutes. Shorten that
            # appointment behind the open tab before asking for the preview.
            expect(button(mine, "Review masked request")).to_be_visible()
            original = mine.get_by_text("Accept by ").inner_text()
            sql(args, env, """
                UPDATE managed_request_authorities
                   SET expires_at=clock_timestamp()+interval '6 seconds';
            """)
        button(mine, "Review masked request").click()
        if args.withdraw:
            expect(mine.locator(".masked-text")).to_be_visible()
            button(queue, "Withdraw offer").press("Enter")
            expect(queue).to_contain_text("Offer withdrawn")
        if args.shorten:
            expect(mine.locator(".masked-text")).to_be_visible()
            assert mine.get_by_text("Accept by ").inner_text() != original
            expect(mine.locator(".masked-text")).to_have_count(0, timeout=11000)
            expect(button(mine, "Accept and retry")).to_have_count(0)
            expect(button(mine, "Refresh requests")).to_be_focused()
            widths(reader, mine, args, "expired")
            button(mine, "Refresh requests").press("Enter")
            expect(mine).to_contain_text("No reviews waiting.")
        else:
            button(mine, "Accept and retry").press("Enter")
        if args.withdraw:
            expect(mine).to_contain_text("This review is no longer current.")
            expect(button(mine, "Refresh requests")).to_be_focused()
            expect(button(mine, "Accept and retry")).to_have_count(0)
            widths(reader, mine, args, "withdrawn")
            button(mine, "Refresh requests").press("Enter")
            expect(mine).to_contain_text("No reviews waiting.")
        elif not args.shorten:
            expect(mine).to_contain_text("Replacement accepted")
        expect(mine.locator(".masked-text")).to_have_count(0)
        button(queue, "Decision history").click()
        result = "Scope changed" if args.shorten else "Offer withdrawn" if args.withdraw else "Replacement accepted"
        expect(queue).to_contain_text(result)
        expect(queue).to_contain_text(source_label)
        current = api(f"tasks/{task}")["task"]
        held = args.withdraw or args.shorten
        assert (current["revision"], current["state"]) == ((1, "waiting") if held else (2, "queued"))
        events = sql(args, env, f"""
            SELECT event FROM oe_audit_evidence
             WHERE task_id='{UUID(task)}' AND event IN ('quarantine.mask_previewed','quarantine.mask_accepted')
             ORDER BY seq;
        """).splitlines()
        assert events == ["quarantine.mask_previewed"] * 3 + ([] if held else ["quarantine.mask_accepted"])
        assert api("enterprise/quarantine")["items"] == []
        assert not errors, errors
        browser.close()
        print(f"PASS: {source_label}, requester passkey, separate admin queue, {result}, history and 320/375/1360 px")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    fixture = cli.add_mutually_exclusive_group(required=True)
    fixture.add_argument("--port", type=int)
    fixture.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--slack", action="store_true",
                     help="Use a signed local Slack event and a connection-specific block.")
    interruption = cli.add_mutually_exclusive_group()
    interruption.add_argument("--withdraw", action="store_true",
                              help="Withdraw the open preview as administrator, then try to accept it as requester.")
    interruption.add_argument("--shorten", action="store_true",
                              help="Shorten a directory-only grant between listing and opening the masked request.")
    cli.add_argument("--demo-verifier", action="store_true",
                     help="Use the short-lived public demonstration fixture instead of the installed-recovery fixture.")
    cli.add_argument("--directory", required=True, type=Path)
    options = cli.parse_args()
    options.directory = options.directory.resolve()
    if not __debug__ or options.directory.is_relative_to(ROOT):
        cli.error("use assertions and a private directory outside the checkout")
    options.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(options)
