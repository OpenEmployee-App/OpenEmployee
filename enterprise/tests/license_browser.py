"""Interrupt signed imports on a compiled Enterprise fixture, never a live site."""

import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, database, serving
from operator_matrix import Desk, fingerprint
from operator_terms import LICENSE, Terms

ROOT = Path(__file__).resolve().parents[2]
PRIVATE = "PRIVATE-parser-diagnostic"


def exercise(desk, origin, page, admin, session):
    def api(path, body=None):
        return admin.call(path, body, prefix="")

    terms = Terms(SimpleNamespace(api=api))
    panel = page.locator("#administration")
    state = panel.locator(".package-heading .badge")
    notice = panel.locator(":scope > [role=status]")
    periods = panel.locator(".periods")
    controls = panel.locator(".workforce, .company-policy, .supervision-reports")
    file = panel.get_by_label("Signed license file")
    submit = panel.get_by_role("button", name="Import license")
    refresh = panel.get_by_role("button", name="Refresh license")
    page.locator("[data-view=enterprise]").press("Enter")
    expect(state).to_have_text("unlicensed")
    endpoint = origin + "/api/v1/" + LICENSE
    calls, pending = [], []
    sink = origin + "/redirect-sink"
    redirected = []
    page.on("request", lambda request: redirected.append(request.method) if request.url == sink else None)

    def intercept(route):
        method = route.request.method
        calls.append(method)
        if method == "GET":
            assert route.request.post_data is None
            if read == "failed":
                return route.fulfill(status=503, json={"error": {"message": PRIVATE}})
            if read == "denied":
                return route.fulfill(status=403)
            if read == "corrupt":
                response = route.fetch()
                status = response.json()
                status["seat_coverage"]["configured_production"] = PRIVATE
                return route.fulfill(response=response, json=status)
            return route.continue_()
        assert method == "POST" and calls == ["POST"], "unexpected automatic import"
        if write == "redirect":
            return route.fulfill(status=307, headers={"Location": sink})
        if write == "hold":
            pending.append(route)
            return
        if write == "normal":
            return route.continue_()
        result = route.fetch()
        assert result.ok
        if write == "competing":
            assert api(LICENSE, terms.term(3))["effective"]["revision"] == 3
        elif write == "revoke":
            assert api("local/sessions/revoke", {"scope": "one", "id": session}) == {"ended": 1}
        elif write == "corrupt":
            return route.fulfill(status=200, json={"state": "active", "error": PRIVATE})
        elif write == "gateway":
            return route.fulfill(status=502, json={"error": {"message": PRIVATE}})
        else:
            assert write == "drop"
        return route.abort("connectionfailed")

    page.route(endpoint, intercept)

    def send(term, outcome="normal", recovery="normal"):
        nonlocal write, read
        write, read = outcome, recovery
        calls.clear()
        file.set_input_files({"name": "disposable.jws", "mimeType": "text/plain",
                              "buffer": term["key"].encode()})
        with page.expect_request(endpoint):
            submit.press("Enter")

    def checked(expected, revision=None):
        expect(refresh).to_be_enabled()
        expect(file).to_have_value("")
        assert calls == expected, calls
        assert PRIVATE not in panel.inner_text()
        if revision is not None:
            expect(state).to_have_text("active")
            expect(periods).to_contain_text("Current period / Rev " + str(revision))
            expect(panel.locator(".company-policy")).to_have_count(1)
            expect(submit).to_be_enabled()

    def withheld():
        expect(state).to_have_text("unavailable")
        expect(periods).to_be_empty()
        expect(panel.locator(".seat-coverage")).to_be_empty()
        expect(panel.locator(".seat-coverage")).to_be_hidden()
        expect(controls).to_have_count(0)
        expect(submit).to_be_disabled()
        checked(["POST", "GET"])

    def recover(revision):
        nonlocal read
        calls.clear()
        read = "normal"
        refresh.press("Enter")
        expect(notice).to_have_text("License refreshed.")
        checked(["GET"], revision)

    write = read = "normal"
    first = terms.term(1)
    send(first, "redirect")
    checked(["POST", "GET"])
    expect(notice).to_contain_text("Import not confirmed")
    assert not redirected
    expect(state).to_have_text("unlicensed")

    send(first, "drop")
    expect(refresh).to_be_enabled()
    assert api(LICENSE)["effective"]["revision"] == 1
    print("Server accepted revision 1; browser license requests:", calls, flush=True)
    checked(["POST", "GET"], 1)
    expect(notice).to_contain_text("Import not confirmed")
    assert first["key"] not in page.content()
    desk.record(page, "lost-import")

    page.set_viewport_size({"width": 375, "height": 840})
    send(terms.term(2), "competing")
    checked(["POST", "GET"], 3)
    expect(notice).to_contain_text("Import not confirmed")
    desk.record(page, "concurrent-import")
    send(terms.term(2))
    checked(["POST", "GET"], 3)
    expect(notice).to_contain_text("Import refused")
    send({"key": PRIVATE})
    checked(["POST"], 3)
    expect(notice).to_contain_text("invalid")

    # Hold a *successful* reply until its displayed term really expires.
    # No changes to browser/server clocks or entitlement storage.
    send(terms.term(4, end=8))
    checked(["POST"], 4)
    expect(notice).to_have_text("Signed license accepted.")
    send(terms.term(5, start=180), "hold")
    # Chromium emits the request before Playwright dispatches its route.
    deadline = time.monotonic() + 5
    while not pending and time.monotonic() < deadline:
        page.wait_for_timeout(20)
    assert pending, "signed import was not intercepted"
    held = pending.pop()
    expect(file).to_have_value("")
    result = held.fetch()
    assert result.ok and result.json()["effective"]["revision"] == 4
    assert result.json()["pending"]["revision"] == 5
    expect(controls).to_have_count(0, timeout=20000)
    expect(refresh).to_be_disabled()
    assert api(LICENSE)["state"] == "expired"
    assert calls == ["POST"]
    held.fulfill(response=result)
    checked(["POST", "GET"])
    expect(state).to_have_text("expired")
    expect(periods).to_contain_text("Ended / Rev 4")
    expect(periods).to_contain_text("Pending renewal / Rev 5")
    expect(controls).to_have_count(0)
    desk.record(page, "expiry-during-import")

    page.set_viewport_size({"width": 320, "height": 830})
    send(terms.term(6), "corrupt")
    checked(["POST", "GET"], 6)
    expect(notice).to_contain_text("Import not confirmed")
    send(terms.term(7), "gateway", "failed")
    withheld()
    expect(notice).to_contain_text("Import not confirmed")
    expect(notice).to_contain_text("Refresh license")
    desk.record(page, "status-unavailable")
    recover(7)

    send(terms.term(8), "drop", "corrupt")
    withheld()
    recover(8)

    send(terms.term(9), "drop", "denied")
    withheld()
    expect(notice).to_contain_text("administrator")
    recover(9)

    # Revoke the browser's real local session between the commit and read.
    send(terms.term(10), "revoke")
    expect(page.locator("#token")).to_be_visible()
    expect(page.locator("#signin-error")).to_contain_text("sign-in ended")
    expect(panel).to_have_count(0)
    assert calls == ["POST", "GET"]
    assert api(LICENSE)["effective"]["revision"] == 10
    print("PASS: redirect blocked, state recovery, competing revision, expiry, withheld controls, sign-out")


def check(args):
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    print("Test executable SHA-256:", fingerprint(args.binary), flush=True)
    with (
        database(args, fixture=True) as (env, token),
        serving(args.binary, env) as origin,
        sync_playwright() as pw,
    ):
        with tempfile.TemporaryDirectory(dir=args.directory) as private:
            target = Path(private) / "second-session"
            subprocess.run(
                [args.binary, "fixture-session", "--token-file", target],
                check=True, env=env, stdout=subprocess.DEVNULL,
            )
            admin = Api(origin, target.read_text().strip())
        session = Api(origin, token).call("local/sessions", prefix="")["current"]["id"]
        for asset in ("enterprise.js", "enterprise.css"):
            with admin.client.open(origin + "/assets/" + asset) as response:
                assert response.read() == (ROOT / "enterprise/assets" / asset).read_bytes()

        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        try:
            print("Chrome", browser.version, flush=True)
            desk = Desk(args, browser, "official", label="license")
            with desk.session(origin, token) as page:
                exercise(desk, origin, page, admin, session)
        finally:
            browser.close()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--postgres-socket", action="store_true", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    check(cli.parse_args())
