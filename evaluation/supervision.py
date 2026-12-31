"""Exercise the Enterprise report desk with a private fixture build and a disposable DB."""

import argparse
from base64 import urlsafe_b64encode
from datetime import UTC, datetime, timedelta
import json
from pathlib import Path
from uuid import uuid4

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving


def fixture(org, *, series=None, revision=1):
    # Same isolated signing fixture as enterprise/src/entitlement.rs. Never
    # build an artifact for distribution with this demonstration verifier.
    private = Ed25519PrivateKey.from_private_bytes(bytes([0x3B]) * 32)
    now = datetime.now(UTC)
    def encode(raw):
        return urlsafe_b64encode(raw).decode().rstrip("=")
    def part(record):
        return encode(json.dumps(record, separators=(",", ":")).encode())
    header = part({"alg": "EdDSA", "typ": "openemployee-license+jws", "kid": "sourcehat-1"})
    body = part({"version": 1, "iss": "sourcehat", "aud": "openemployee-enterprise",
                 "organization_id": org, "license_id": str(series or uuid4()), "revision": revision,
                 "grant": "enterprise", "valid_from": (now - timedelta(seconds=30)).isoformat(),
                 "valid_until": (now + timedelta(minutes=10)).isoformat()})
    msg = header + "." + body
    return msg + "." + encode(private.sign(msg.encode()))


def exercise(args):
    with database(args, fixture=True) as (env, token), serving(args.binary, env) as origin, sync_playwright() as pw:
        admin = Api(origin, token)
        license_path = "enterprise/license"
        org = admin.call(license_path, prefix="")["organization_id"]
        assert admin.call(license_path, {"key": fixture(org)}, prefix="")["state"] == "active"
        browser = pw.chromium.launch(executable_path=args.browser)
        page = browser.new_page(viewport={"width": 1360, "height": 900}, reduced_motion="reduce")
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.route("**/*", lambda r: r.continue_() if r.request.url.startswith(origin + "/") else r.abort())
        expect.set_options(timeout=12000)
        page.set_default_timeout(12000)
        page.goto(origin)
        page.locator("#token").fill(token)
        page.locator("#enter").press("Enter")
        page.get_by_role("button", name="Enterprise", exact=True).click()
        panel = page.locator(".supervision-reports")
        panel.locator("summary").click()
        scope = panel.get_by_label("Report scope")
        button = lambda text: panel.get_by_role("button", name=text, exact=True)
        expect(panel).to_contain_text("Create a schedule")
        scope.select_option(index=1)
        selected = scope.input_value()
        expect(panel).to_contain_text("Create a schedule")
        panel.get_by_label("Frequency").select_option("4")
        panel.get_by_label("Report time (UTC)").fill("14:15")
        panel.get_by_label("Overdue promises", exact=True).fill("2")
        panel.get_by_label("Awaiting approval", exact=True).fill("3")
        panel.get_by_label("To reconcile", exact=True).fill("1")
        button("Review schedule").press("Enter")
        expect(panel.locator(".report-review")).to_contain_text("Every Thursday at 14:15 UTC")
        expect(button("Back")).to_be_focused()
        button("Save schedule").press("Enter")
        expect(panel).to_contain_text("Schedule saved")
        expect(panel).to_contain_text("Active schedule")
        path = "enterprise/supervision/reports/" + selected
        report = admin.call(path, prefix="")
        assert report["rule"]["revision"] == 1 and report["rule"]["uncertain"] == 1
        assert report["rule"]["destination"] is None
        page.set_viewport_size({"width": 375, "height": 850})
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        page.wait_for_function("""() => {
            if (document.querySelector('.supervision-reports .report-entry')) return true;
            document.querySelector('.supervision-reports button').click();
            return false;
        }""", timeout=22000, polling=1500)
        expect(panel.locator(".report-entry")).to_have_count(1)
        expect(panel).to_contain_text("Work Desk only")
        assert panel.evaluate("el => el.scrollWidth <= el.clientWidth")
        button("Pause schedule").click()
        expect(panel.locator(".report-review")).to_contain_text("Pending reports will be withheld")
        button("Confirm pause").click()
        expect(panel).to_contain_text("Schedule paused")
        assert not admin.call(path, prefix="")["rule"]["enabled"]
        scope.select_option("company")
        expect(panel).to_contain_text("Create a schedule")
        expect(panel.locator(".report-entry")).to_have_count(0)
        page.locator("#menu").click()
        page.locator("#leave").click()
        expect(page.locator("#token")).to_be_visible()
        assert not page.locator(".supervision-reports").count()
        assert not errors, errors
        browser.close()
        print("PASS: private report schedule, team scope, alerts, background snapshot, mobile history, pause and exit")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", type=int, required=True)
    cli.add_argument("--directory", type=Path, required=True)
    exercise(cli.parse_args())
