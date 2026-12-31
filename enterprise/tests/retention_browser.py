"""Check audit retention with an isolated fixture Enterprise build, Chromium and PostgreSQL."""
import argparse
from pathlib import Path
import sys

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, database, serving
from supervision import fixture


def check(args):
    with database(args) as (env, token), serving(args.binary, env) as origin, sync_playwright() as pw:
        admin = Api(origin, token)
        endpoint = "enterprise/license"
        org = admin.call(endpoint, prefix="")["organization_id"]
        assert admin.call(endpoint, {"key": fixture(org)}, prefix="")["state"] == "active"
        browser = pw.chromium.launch(executable_path=args.browser)
        page = browser.new_page(viewport={"width": 1360, "height": 900}, reduced_motion="reduce")
        errors = []
        page.on("pageerror", lambda err: errors.append(str(err)))
        page.route("**/*", lambda r: r.continue_() if r.request.url.startswith(origin + "/") else r.abort())
        page.set_default_timeout(12000)
        expect.set_options(timeout=12000)
        page.goto(origin)
        page.locator("#token").fill(token)
        page.locator("#enter").press("Enter")
        page.get_by_role("button", name="Enterprise", exact=True).click()
        panel = page.locator(".audit-life")
        panel.get_by_text("Audit retention and holds", exact=True).click()
        button = lambda name: panel.get_by_role("button", name=name, exact=True)
        panel.get_by_label("Identity (days)").fill("30")
        panel.get_by_label("Policy reference").fill("POL-1")
        button("Review retention").press("Enter")
        expect(button("Back")).to_be_focused()
        expect(panel.locator("dialog")).to_contain_text("Identity: 30 days")
        button("Save retention").click()
        expect(panel).to_contain_text("Retention policy saved.")
        panel.get_by_text("Find event numbers", exact=True).click()
        panel.locator(".life-events button").first.click()
        assert panel.get_by_label("First event").input_value() == panel.get_by_label("Last event").input_value()
        panel.get_by_label("Case reference").fill("REF-1")
        button("Review hold").click()
        expect(panel.locator("dialog")).to_contain_text("REF-1")
        button("Place hold").click()
        expect(panel).to_contain_text("Hold placed on 1 current")
        page.set_viewport_size({"width":375, "height":850})
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        button("Review release").click()
        expect(panel.get_by_label("Release reference")).to_be_focused()
        button("Back").click()
        expect(panel).to_contain_text("REF-1")
        button("Review release").click()
        panel.get_by_label("Release reference").fill("REL-1")
        button("Release hold").press("Enter")
        expect(panel).to_contain_text("Hold released.")
        button("Released holds").click()
        expect(panel).to_contain_text("REL-1")
        assert panel.evaluate("element => element.scrollWidth <= element.clientWidth")
        page.locator("#menu").click()
        page.locator("#leave").click()
        expect(page.locator("#token")).to_be_visible()
        assert not page.locator(".audit-life").count()
        assert not errors, errors
        browser.close()
        print("PASS: scoped audit review, single-event hold, release, mobile history and sign-out")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", type=int, required=True)
    cli.add_argument("--directory", type=Path, required=True)
    check(cli.parse_args())
