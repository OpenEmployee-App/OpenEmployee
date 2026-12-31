"""Check branded pages and action review on a local Enterprise test build.

Use only a disposable build with key ID oe-restore-fixture and the public
verifier from enterprise/tests/installed_recovery.py --public-key.
"""

import argparse
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
from uuid import uuid4
import zlib

from playwright.sync_api import expect, sync_playwright

from installed_recovery import Terms
from appearance_delivery import check_delivery

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, RequestFailure, database, serving
from appearance_navigation import check_reviewer, reachable
from desktop_zoom import emulate


def logo():
    def chunk(kind, raw):
        return struct.pack(">I", len(raw)) + kind + raw + struct.pack(">I", zlib.crc32(kind + raw))

    rows = b"".join(b"\x00" + b"".join(
        b"\xf6\xa4\x3b" if y >= 32 - x else b"\x11\x3c\x56" for x in range(32)
    ) for y in range(32))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 32, 32, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def check(args):
    args.directory.mkdir(parents=True, mode=0o700, exist_ok=False)
    with (database(args, fixture=True) as (env, token), TemporaryDirectory(dir=args.directory) as artifacts,
          serving(args.binary, dict(env, OPENEMPLOYEE_ARTIFACT_ROOT=artifacts)) as origin,
          sync_playwright() as pw):
        admin = Api(origin, token)

        def call(path, body=None):
            return admin.call(path, body, prefix="")

        def notices():
            with admin.client.open(origin + "/assets/passkey-notices.txt") as response:
                return response.read()

        def execute():
            subprocess.run([args.binary, "fixture-executor", "--once"], env=env, check=True,
                           timeout=60, stdout=subprocess.DEVNULL)

        terms = Terms(SimpleNamespace(api=call))
        license_path = "enterprise/license"
        settings = "enterprise/appearance"
        assert call(license_path)["state"] == "unlicensed"
        attribution = notices()
        assert b"OpenEmployee | Third-party Rust library notices" in attribution
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        errors = []

        def new_page(providers=()):
            page = browser.new_page(viewport={"width": 1360, "height": 900}, reduced_motion="reduce")
            page.set_default_timeout(10000)
            page.on("pageerror", lambda err: errors.append(str(err)))

            def local(route):
                url = route.request.url
                if not url.startswith(origin + "/"):
                    errors.append("Unexpected request outside the fixture")
                    return route.abort()
                # Only simulate which login buttons are offered. Never contact an IdP.
                for protocol in providers:
                    if url == origin + "/api/v1/enterprise/" + protocol + "/available":
                        return route.fulfill(json={"enabled": True})
                    if url == origin + "/api/v1/enterprise/" + protocol + "/complete":
                        return route.fulfill(status=204)
                return route.continue_()

            page.route("**/*", local)
            return page

        def sign_in(page):
            page.locator("#token").fill(token)
            page.locator("#enter").press("Enter")
            expect(page.locator("#account-kind")).to_have_text("Administrator")

        def widths(page, name):
            for width in (1360, 920, 375, 320):
                page.set_viewport_size({"width": width, "height": 850})
                if args.screenshots:
                    page.screenshot(path=args.directory / f"{name}-{width}.png", full_page=True)
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (name, width)
                if name.startswith("signin"):
                    assert page.evaluate("""() => document.querySelector('#rail').getBoundingClientRect().bottom
                        <= document.querySelector('.opening h1').getBoundingClientRect().top"""), (name, width)
            page.set_viewport_size({"width": 1360, "height": 900})

        controls = new_page()
        controls.goto(origin)
        expect(controls).to_have_title("Work desk | OpenEmployee")
        expect(controls.locator(".company-help, .company-notice, .company-mark")).to_have_count(0)
        assert call(license_path, terms.term(1))["state"] == "active"
        sign_in(controls)
        controls.locator("[data-view=enterprise]").press("Enter")
        editor = controls.locator("#administration .appearance")
        editor.locator("summary").press("Enter")
        values = {
            "name": "Cedar & Cove International Research and Operations Group",
            "monogram": "CC",
            "primary": "#113c56", "highlight": "#ffd964",
            "desk_heading": "Sign in to the Cedar & Cove operations desk",
            "introduction": "Use your company account to review assignments and confirm work.",
            "sign_in_label": "Continue with Cedar & Cove",
            "notice": ("Internal use only. Review the intended recipients before sharing any files. " * 4)[:280].strip(),
            "help_url": "https://help.example.test/contact?source=desk&area=login",
            "delivery_heading": "A private delivery from Cedar & Cove",
            "delivery_notice": "Use the email address selected by the sender.",
        }
        for field, value in values.items():
            editor.locator(f"[name={field}]").fill(value)
        publish = editor.get_by_role("button", name="Publish appearance", exact=True)
        help_link = editor.locator("[name=help_url]")
        primary, highlight = editor.locator("[name=primary]"), editor.locator("[name=highlight]")
        help_link.fill("https://name@help.example.test")
        primary.fill("#ffffff")
        expect(editor.locator("#appearance-contrast")).to_contain_text("darker primary")
        expect(editor.locator("#appearance-help")).to_contain_text("HTTPS address")
        publish.press("Enter")
        expect(primary).to_be_focused()
        primary.fill(values["primary"])
        highlight.fill(values["primary"])
        expect(editor.locator("#appearance-contrast")).to_contain_text("4.5:1")
        publish.press("Enter")
        expect(highlight).to_be_focused()
        highlight.fill(values["highlight"])
        publish.press("Enter")
        expect(help_link).to_be_focused()
        upload = editor.locator("input[type=file]")
        controls.evaluate("""() => {
          const original = File.prototype.arrayBuffer;
          File.prototype.arrayBuffer = function() {
            if (this.name !== "delayed.png") return original.call(this);
            return new Promise(resolve => { window.finishLogo = () => {
              File.prototype.arrayBuffer = original;
              resolve(original.call(this));
            }; });
          };
        }""")
        upload.set_input_files({"name": "delayed.png", "mimeType": "image/png", "buffer": logo()})
        expect(publish).to_be_disabled()
        upload.set_input_files({"name": "wrong.png", "mimeType": "image/png", "buffer": b"not a png"})
        expect(editor.locator("#appearance-logo")).to_contain_text("valid PNG")
        controls.evaluate("() => window.finishLogo()")
        expect(publish).to_be_enabled()
        expect(editor.locator(".sample img")).to_be_hidden()
        expect(editor.locator(".sample span")).to_have_text(values["monogram"])
        widths(controls, "editor-corrections")
        help_link.fill(values["help_url"])
        publish.press("Enter")
        expect(upload).to_be_focused()
        assert call(settings)["revision"] == 0
        keep = editor.get_by_role("button", name="Keep current mark")
        keep.press("Enter")
        expect(keep).to_be_hidden()
        expect(upload).to_be_focused()
        assert editor.locator("form").evaluate("form => form.checkValidity()")
        oversized = logo()[:16] + struct.pack(">I", 513) + logo()[20:]
        upload.set_input_files({"name": "wide.png", "mimeType": "image/png", "buffer": oversized})
        expect(editor.locator("#appearance-logo")).to_contain_text("512 x 512")
        upload.set_input_files({
            "name": "cedar.png", "mimeType": "image/png", "buffer": logo(),
        })
        preview = editor.locator(".sample")
        expect(preview.locator("img")).to_be_visible()
        expect(editor.locator("#appearance-logo")).to_be_hidden()
        expect(editor.locator("#appearance-help")).to_be_hidden()
        expect(editor.locator("#appearance-contrast")).to_contain_text("Contrast")
        expect(editor.locator("textarea[name=notice]")).to_have_value(values["notice"])
        expect(preview.locator("strong")).to_have_text(values["name"])
        expect(preview.locator("span")).to_be_hidden()
        expect(preview.locator("small")).to_be_hidden()
        expect(preview).to_have_css("background-color", "rgb(17, 60, 86)")
        use_mark = editor.get_by_label("Use the short mark instead of a logo")
        hide_product = editor.get_by_label("Remove OpenEmployee attribution")
        use_mark.check()
        hide_product.uncheck()
        expect(preview.locator("img")).to_be_hidden()
        expect(preview.locator("span")).to_have_text("CC")
        expect(preview.locator("small")).to_be_visible()
        use_mark.uncheck()
        hide_product.check()
        assert upload.evaluate("file => file.files[0].name") == "cedar.png"
        widths(controls, "editor")
        editor.get_by_role("button", name="Publish appearance").press("Enter")
        expect(editor).to_contain_text("Published.")
        saved = call(settings)["appearance"]
        assert all(saved[key] == value for key, value in values.items())
        assert saved["white_label"] and saved["logo_png"]
        assert notices() == attribution
        for invalid in ({"help_url": "http://help.example.test"}, {"help_url": "https:help.example.test"},
                        {"help_url": "https://help.example.test/path with spaces"}, {"logo_png": "AAAA"},
                        {"primary": "#eeeeee"}, {"highlight": saved["primary"]}):
            try:
                call(settings, {"expected_revision": 1, "appearance": {**saved, **invalid}})
            except RequestFailure as error:
                assert error.status == 422
            else:
                raise AssertionError("Invalid appearance was published")
        assert call(settings) == {"revision": 1, "appearance": saved}
        page = new_page(("saml",))
        page.goto(origin)
        expect(page).to_have_title("Sign in | " + values["name"])
        expect(page.locator('meta[name="theme-color"]')).to_have_attribute("content", values["primary"])
        expect(page.locator('link[rel="icon"]')).to_have_attribute("href", "data:image/png;base64," + saved["logo_png"])
        expect(page.locator(".brand")).to_have_text(values["name"])
        expect(page.locator(".company-help")).to_have_attribute("href", values["help_url"])
        expect(page.locator(".company-notice")).to_have_text(values["notice"])
        expect(page.locator(".opening h1")).to_have_text(values["desk_heading"])
        expect(page.locator(".introduced")).to_have_text(values["introduction"])
        expect(page.locator(".company-mark")).to_be_visible()
        assert page.locator(".company-mark").evaluate("e=>e.naturalWidth===32")
        assert page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--deep')") == values["primary"]
        expect(page.locator(".attribution")).to_have_count(0)
        expect(page.locator("#company-saml")).to_be_visible()
        widths(page, "signin")
        expect(page.locator("#company-saml")).to_have_text(values["sign_in_label"])
        expect(page.locator("#company-saml")).to_have_attribute("href", "/api/v1/enterprise/saml/login")
        expect(page.locator("#company-sign-in")).to_be_hidden()
        both = new_page(("oidc", "saml"))
        both.goto(origin)
        expect(both.locator("#company-saml")).to_contain_text("SAML")
        expect(both.locator("#company-sign-in")).to_contain_text("OpenID Connect")
        both.close()
        retry = new_page()
        slack_return = "/api/v1/chat-setup/slack/" + str(uuid4()) + "/callback?state=old&code=private-return"
        oidc_return = "/api/v1/enterprise/oidc/callback?state=old&code=private-return"

        def recovery_page(response, title, guidance, name, expected_status=None):
            assert 400 <= response.status < 600
            if expected_status:
                assert response.status == expected_status
            assert "no-store" in response.headers["cache-control"]
            assert response.headers["referrer-policy"] == "no-referrer"
            policy = response.headers["content-security-policy"]
            assert "default-src 'none'" in policy and "frame-ancestors 'none'" in policy and "script-src" not in policy
            expect(retry).to_have_title(title + " | " + values["name"])
            expect(retry.locator("main h1")).to_have_text(title)
            expect(retry.locator("main")).to_contain_text(guidance)
            expect(retry.locator("main a")).to_have_attribute("href", "/")
            expect(retry.locator(".company-help")).to_have_attribute("href", values["help_url"])
            expect(retry.locator(".brand")).to_have_text(values["name"])
            if name == "slack":
                expect(retry.locator(".company-notice")).to_have_count(0)
            else:
                expect(retry.locator(".company-notice")).to_have_text(values["notice"])
            expect(retry.locator("script, form, .attribution")).to_have_count(0)
            assert retry.locator(".company-mark").evaluate("e=>e.naturalWidth===32")
            assert "private-return" not in retry.content()
            widths(retry, "signin-" + name)

        recovery_page(retry.goto(origin + oidc_return), "Sign-in interrupted", "choose another sign-in method", "oidc", 401)
        recovery_page(retry.goto(origin + "/api/v1/enterprise/saml/login"), "Sign-in interrupted", "Return to sign in", "saml")
        # Exercise a top-level form return without a matching browser challenge.
        # A POST from an API client is not a browser navigation.
        retry.goto(origin)
        callback = origin + "/api/v1/enterprise/saml/callback"
        with retry.expect_response(callback) as reply:
            retry.evaluate("""target => {
              const form = document.createElement("form");
              form.method = "post";
              form.action = target;
              for (const name of ["RelayState", "SAMLResponse"]) {
                const input = document.createElement("input");
                input.name = name;
                input.value = "private-return";
                form.append(input);
              }
              document.body.append(form);
              form.submit();
            }""", callback)
        retry.wait_for_url(callback)
        assert reply.value.request.method == "POST"
        recovery_page(reply.value, "Sign-in interrupted", "Return to sign in", "saml-return", 401)
        recovery_page(retry.goto(origin + slack_return), "Check Slack installation", "Don't create another app.", "slack", 403)
        account = new_page()
        for action, title, guidance in (
            ("complete", "Review your account", "Review the account before connecting it."),
            ("incomplete", "Sign-in incomplete", "check the connection and start again if needed."),
        ):
            response = account.goto(origin + "/api/v1/knowledge/oauth/" + action + "?sample=not-for-delivery")
            assert response.headers["referrer-policy"] == "no-referrer"
            assert "default-src 'none'" in response.headers["content-security-policy"]
            expect(account).to_have_title(title + " | " + values["name"])
            expect(account.locator("main")).to_contain_text(guidance)
            expect(account.locator("main")).to_contain_text(values["name"])
            expect(account.locator(".company-help")).to_have_attribute("href", values["help_url"])
            expect(account.locator("script, form, .company-notice, .attribution")).to_have_count(0)
            assert "not-for-delivery" not in account.content()
            widths(account, "account-" + action)
        shared = new_page()
        shared.goto(origin + "/shared/" + uuid4().hex)
        expect(shared).to_have_title("Shared file | " + values["name"])
        expect(shared.locator(".company-help")).to_have_attribute("href", values["help_url"])
        expect(shared.locator(".brand")).to_have_text(values["name"])
        expect(shared.locator(".company-notice")).to_have_text(values["delivery_notice"])
        expect(shared.locator(".download-card h1")).to_have_text(values["delivery_heading"])
        expect(shared.locator("#verify")).to_be_visible()
        expect(shared.locator(".download-card")).to_contain_text("one-time code")
        assert shared.locator("#verification-code").evaluate("e => e.required && !e.validity.valid")
        shared.locator("#verification-code").fill("12345678")
        shared.locator("#verify button").press("Enter")
        expect(shared.locator("#verification-status")).to_contain_text("no longer valid")
        widths(shared, "file")
        sign_in(page)
        expect(page).to_have_title("Tasks | " + values["name"])
        expect(page.locator("#account-name")).to_contain_text("Fixture")
        expect(page.locator("#section-name")).to_contain_text("Reference Company")
        expect(page.locator(".company-notice")).to_be_visible()
        page.locator("[data-view=tools]").press("Enter")
        expect(page).to_have_title("Tools & models | " + values["name"])
        expect(page.locator("#model-balance")).to_be_visible()
        page.locator("#model-limit").press("Enter")
        page.get_by_label("Daily limit (USD)").fill("25.50")
        page.once("dialog", lambda dialog: dialog.accept())
        page.get_by_role("button", name="Save limit").press("Enter")
        expect(page.locator("#model-balance")).to_contain_text("$25.50")
        assert call("budget")["daily_ceiling"] == 25_500_000
        widths(page, "budget")
        page.set_viewport_size({"width": 320, "height": 640})
        # Wait for the responsive navigation to finish closing the desktop rail.
        page.wait_for_function("() => document.querySelector('#rail').inert")
        page.locator("#menu").press("Enter")
        expect(page.locator("#menu")).to_have_attribute("aria-expanded", "true")
        expect(page.locator("#account-kind")).to_be_visible()
        assert page.locator("#desk-views").evaluate("e => e.clientHeight >= 40")
        if args.screenshots:
            page.screenshot(path=args.directory / "menu-320.png")
        page.locator("#rail-shade").click(position={"x": 305, "y": 300})
        page.set_viewport_size({"width": 1360, "height": 900})
        page.wait_for_function("() => !document.querySelector('#rail').inert")
        seat = next(s for s in call("seats")["items"] if s["role"] == "billing")
        task = call("tasks", {"seat_id": seat["id"], "title": "Check invoice 320", "input": {
            "resource": "demo/billing/branding", "field": "status", "value": "complete", "expected_revision": 0,
        }})["id"]
        execute()
        proposal = call("tasks/" + task)["review"]
        page.locator("[data-view=review]").press("Enter")
        item = page.locator(f'.decision-row[data-task="{task}"]')
        expect(item).to_contain_text("Check invoice 320")
        item.press("Enter")
        card = page.locator(".approval-card")
        expect(page).to_have_title("Review inbox | " + values["name"])
        expect(card).to_contain_text("Approval requested")
        expect(card).to_contain_text(proposal["effect"]["target"]["resource"])
        widths(page, "approval")
        with page.expect_response("**/proposals/" + proposal["id"] + "/approve") as approval:
            card.get_by_role("button", name="Approve this action").press("Enter")
        assert approval.value.ok and approval.value.request.post_data_json == {"digest": proposal["digest"]}
        execute()
        receipt, = call("tasks/" + task)["receipts"]
        assert receipt["verified"] and receipt["evidence"]["source"] == "fixture-readback"
        page.close()
        check_delivery(admin, task, new_page, values)
        assert call(license_path, terms.term(2, end=4))["state"] == "active"
        end = time.monotonic() + 18
        while call(license_path)["state"] != "expired":
            assert time.monotonic() < end
            time.sleep(0.2)
        try:
            call(settings, {"expected_revision": 1, "appearance": None})
        except RequestFailure as error:
            assert error.status == 402
        else:
            raise AssertionError("Expired appearance update was accepted")
        shared.reload()
        expect(shared.locator(".brand")).to_contain_text("OpenEmployee")
        expect(shared).to_have_title("Shared file | OpenEmployee")
        expect(shared.locator('link[rel="icon"], .company-help')).to_have_count(0)
        account.reload()
        expect(account).to_have_title("Sign-in incomplete")
        retry.reload()
        expect(retry).to_have_title("Check Slack installation")
        expect(retry.locator(".company-help, .company-mark")).to_have_count(0)
        expect(account.locator("main")).to_contain_text("Return to OpenEmployee")
        expect(shared.locator("#verification-code")).to_be_visible()
        public = new_page()
        public.goto(origin)
        expect(public.locator(".opening h1")).to_have_text("Sign in")
        expect(public.locator(".company-notice")).to_have_count(0)
        # A local admin can reach the renewal form without a licensed sign-in.
        recovery = new_page()
        session = recovery.context.new_cdp_session(recovery)
        emulate(recovery, session, 4)
        recovery.goto(origin)
        # Add the usage links above Enterprise after the admin reaches it.
        scopes = origin + "/api/v1/usage/scopes"
        deferred = []
        recovery.route(scopes, lambda route: deferred.append(route), times=1)
        with recovery.expect_request(scopes):
            sign_in(recovery)
        recovery.locator("#menu").press("Enter")
        enterprise = recovery.locator("[data-view=enterprise]")
        enterprise.focus()
        reachable(enterprise)
        target = enterprise.element_handle()
        with recovery.expect_response(scopes) as ready:
            deferred.pop().continue_()
        assert ready.value.ok
        expect(recovery.locator("[data-view=company]")).to_be_visible()
        assert target.evaluate("el => el.isConnected && document.activeElement === el")
        reachable(enterprise)
        recovery.keyboard.press("Enter")
        panel = recovery.locator("#administration")
        expect(panel.locator(".package-heading > .badge").first).to_have_text("expired")
        expect(panel.locator(".appearance")).to_have_count(0)
        panel.get_by_label("Signed license file").set_input_files({
            "name": "renewal.jws", "mimeType": "text/plain",
            "buffer": terms.term(3)["key"].encode(),
        })
        submit = panel.get_by_role("button", name="Import license")
        submit.focus()
        reachable(submit)
        recovery.keyboard.press("Enter")
        expect(panel.locator(".package-heading > .badge").first).to_have_text("active")
        expect(panel.locator(".appearance")).to_be_visible()
        assert call(license_path)["state"] == "active"
        recovery.close()
        account.reload()
        expect(account).to_have_title("Sign-in incomplete | " + values["name"])
        account.close()
        retry.reload()
        expect(retry).to_have_title("Check Slack installation | " + values["name"])
        retry.close()
        public.reload()
        expect(public.locator(".brand")).to_have_text(values["name"])
        assert call(settings)["appearance"] == saved
        shared.reload()
        expect(shared.locator(".company-notice")).to_have_text(values["delivery_notice"])
        mark = {**saved, "white_label": False, "logo_png": None, "primary": "#40301d",
                "highlight": "#fcede0", "name": "M" * 60}
        assert call(settings, {"expected_revision": 1, "appearance": mark})["revision"] == 2
        public.reload()
        expect(public).to_have_title("Sign in | " + mark["name"])
        expect(public.locator('link[rel="icon"]')).to_have_count(0)
        expect(public.locator(".brand .emblem")).to_have_text("CC")
        expect(public.locator(".attribution")).to_have_text("via OpenEmployee")
        expect(public.locator(".company-mark")).to_have_count(0)
        widths(public, "signin-attribution")
        check_reviewer(args, new_page, origin, call, execute, seat, mark)
        assert notices() == attribution
        assert call(settings, {"expected_revision": 2, "appearance": None})["revision"] == 3
        public.reload()
        expect(public.locator(".brand")).to_contain_text("OpenEmployee")
        expect(public.locator(".company-help")).to_have_count(0)
        assert not errors, errors
        browser.close()
        print("Passed branding, identity, budget, exact review, file verification, expiry and renewal.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--postgres", default="oe-hybrid-fast")
    location = cli.add_mutually_exclusive_group()
    location.add_argument("--port", type=int, default=15440)
    location.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--screenshots", action="store_true")
    check(cli.parse_args())
