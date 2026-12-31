"""Check local registration in an isolated build using the installed-recovery fixture verifier."""

import argparse
import json
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlsplit
from uuid import uuid4

from playwright.sync_api import expect, sync_playwright

from installed_recovery import Terms
from fixture_api import Api, database, serving

ROOT = Path(__file__).resolve().parents[2]


def seed(api):
    team = api("teams", {"label": "Operations"})["id"]
    tenant, client = str(uuid4()), str(uuid4())
    connection = api("connections/preset", {
        "label": "Operations channel", "preset": "teams", "team_id": team,
    })["id"]
    api(f"connections/{connection}/teams", {
        "tenant": tenant, "bot_app_id": str(uuid4()),
        "service_url": "https://smba.trafficmanager.net/amer/",
    })
    channel = "19:operations-desk@thread.tacv2"
    grant = api("bindings", {"team_id": team, "grant": {
        "connection": connection, "capability": "chat.channel.read",
        "require_review": True, "resource": f"{uuid4()}/{channel}",
    }})["id"]
    pack = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    pack["capabilities"].append("chat.channel.read")
    digest = api("roles", pack)["digest"]
    model = api("models", {"profile": {
        "label": "Local example", "endpoint": "http://127.0.0.1:8800/v1",
        "model": "fixture", "max_call_micros": 0, "data": {"scope": "all_authorized"},
    }})["id"]

    def deploy(name, bindings):
        return api("seats", {"name": name, "team_id": team, "mode": "supervised",
            "role": pack["role"], "digest": digest, "primary": model,
            "bindings": bindings, "company_requests": False})["id"]
    return SimpleNamespace(seat=deploy("Jordan Chen", [grant]), other=deploy("Casey Green", []),
                           tenant=tenant, client=client, channel=channel, grant=grant)


def check(args):
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with database(args) as (env, token), serving(args.binary, env) as origin, sync_playwright() as pw:
        admin = Api(origin, token)

        def api(path, body=None, **opts):
            return admin.call(path, body, prefix="", **opts)

        terms = Terms(SimpleNamespace(api=api))
        assert api("enterprise/license", terms.term(1))["state"] == "active"
        worker = seed(api)
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        page = browser.new_page(viewport={"width": 1360, "height": 920}, reduced_motion="reduce")
        page.set_default_timeout(16000)
        expect.set_options(timeout=16000)
        errors, requests = [], []
        page.on("pageerror", lambda err: errors.append(str(err)))

        def local(route):
            if not route.request.url.startswith(origin + "/"):
                errors.append("Request outside local server")
                return route.abort()
            path = urlsplit(route.request.url).path
            if "/workload-bindings" in path:
                requests.append((route.request.method, path))
            return route.continue_()

        page.route("**/*", local)
        page.goto(origin)
        for asset in ("enterprise.js", "enterprise.css", "workload-bindings.js"):
            with admin.client.open(origin + "/assets/" + asset) as response:
                assert response.read() == (ROOT / "enterprise/assets" / asset).read_bytes(), asset
        page.locator("#token").fill(token)
        page.locator("#enter").press("Enter")
        page.get_by_role("button", name="Enterprise", exact=True).click()
        panel = page.locator("#administration .workload")
        selector = panel.get_by_role("combobox", name="AI employee", exact=True)
        base = "enterprise/workload-bindings"
        record = f"{base}?seat_id={worker.seat}"

        def btn(name):
            return panel.get_by_role("button", name=name, exact=True)

        def widths(area, label):
            for width in (1360, 920, 375, 320):
                page.set_viewport_size({"width": width, "height": 850})
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (label, width)
                assert area.evaluate("el => el.scrollWidth <= el.clientWidth"), (label, width)
                if label == "review":
                    assert area.evaluate("""dialog => {
                        const scroll = dialog.querySelector('.workload-scroll');
                        const card = dialog.getBoundingClientRect();
                        return [0, scroll.scrollHeight].every(top => {
                            scroll.scrollTop = top;
                            return Array.from(dialog.querySelectorAll('button')).every(button => {
                                const rect = button.getBoundingClientRect();
                                return rect.top >= card.top && rect.bottom <= card.bottom &&
                                  rect.top >= 0 && rect.bottom <= innerHeight;
                            });
                        });
                    }"""), (label, width)
                    area.locator(".workload-scroll").evaluate("el => el.scrollTop = 0")
                if args.screenshots and width in (375, 1360):
                    area.screenshot(path=args.directory / f"{label}-{width}.png")
            page.set_viewport_size({"width": 1360, "height": 920})

        def stage():
            grant = panel.get_by_label("Teams channel grant")
            expect(grant).to_have_value(worker.grant)
            disclosure = panel.get_by_text("Binding ID", exact=True)
            disclosure.press("Enter")
            expect(panel.get_by_text(worker.grant, exact=True)).to_be_visible()
            disclosure.press("Enter")
            panel.get_by_label("Directory (tenant) ID").fill(worker.tenant)
            panel.get_by_label("Application (client) ID").fill(worker.client)
            panel.get_by_label("Federation issuer").fill("https://issuer.example.test/workloads")
            panel.get_by_label("Review window").select_option("60")
            expect(panel).to_contain_text("even after withdrawal")
            widths(panel, "stage")
            with page.expect_response("**/" + base) as created:
                btn("Stage registration").press("Enter")
            assert created.value.status == 201
            expect(panel).to_contain_text("Needs review")
            expect(panel).to_contain_text(worker.channel)
            return created.value.json()

        panel.locator(":scope > summary").press("Enter")
        selector.select_option(worker.other)
        expect(panel).to_contain_text("No Teams channel grant")
        selector.select_option(worker.seat)
        proposal = stage()
        widths(panel, "pending")
        # Hold a real response until the operator selects another employee.
        # It must not put the prior registration or its actions on their screen.
        held = []
        old_url = origin + "/api/v1/" + record
        page.route(old_url, lambda route: held.append(route), times=1)
        with page.expect_request(old_url):
            btn("Refresh").click()
        selector.select_option(worker.other)
        expect(panel).to_contain_text("No Teams channel grant")
        with page.expect_response(old_url):
            held[0].continue_()
        expect(panel).to_contain_text("No Teams channel grant")
        expect(btn("Review registration")).to_have_count(0)
        selector.select_option(worker.seat)
        btn("Review registration").press("Enter")
        dialog = panel.get_by_role("dialog")
        expect(btn("Back")).to_be_focused()
        for value in proposal["registration"]["identity"].values():
            expect(dialog).to_contain_text(value)
        widths(dialog, "review")
        page.keyboard.press("Escape")
        expect(btn("Review registration")).to_be_focused()
        assert api(record)["status"] == "staged"
        page.set_viewport_size({"width": 375, "height": 850})
        btn("Review registration").click()
        with page.expect_response("**/" + base + "/*/review") as reviewed:
            btn("Record my review").click()
        assert reviewed.value.ok
        assert reviewed.value.request.post_data_json == {
            "digest": proposal["digest"], "identity": proposal["registration"]["identity"],
        }
        expect(panel).to_contain_text("Microsoft access remains off")
        assert api(record)["status"] == "reviewed"
        btn("Refresh").press("Enter")
        expect(panel).to_contain_text("Microsoft access remains off")
        widths(panel, "reviewed")
        api(f"seats/{worker.seat}/pause", {"paused": True})
        btn("Refresh").click()
        expect(panel).to_contain_text("Details changed")
        expect(btn("Review registration")).to_have_count(0)
        btn("Withdraw registration").click()
        expect(btn("Keep registration")).to_be_focused()
        btn("Keep registration").press("Enter")
        assert api(record)["status"] == "stale"
        btn("Withdraw registration").click()
        btn("Confirm withdrawal").click()
        expect(panel).to_contain_text("Registration withdrawn")
        assert api(record, missing_ok=True) is None
        api(f"seats/{worker.seat}/pause", {"paused": False})
        btn("Refresh").click()
        new = stage()
        assert new["id"] != proposal["id"]
        assert api("enterprise/license", terms.term(2, end=6))["state"] == "active"
        page.get_by_role("button", name="Refresh license", exact=True).press("Enter")
        fallback = panel.get_by_text("Withdraw an Entra registration", exact=True)
        expect(fallback).to_be_visible(timeout=24000)
        requests.clear()
        fallback.press("Enter")
        selector.select_option(worker.seat)
        expect(panel).to_contain_text(new["id"])
        expect(panel).not_to_contain_text(worker.tenant)
        expect(panel).not_to_contain_text(worker.client)
        expect(panel).not_to_contain_text(worker.channel)
        expect(panel.locator("form")).to_have_count(0)
        widths(panel, "recovery")
        page.set_viewport_size({"width": 375, "height": 850})
        btn("Withdraw registration").click()
        expect(dialog).to_contain_text(new["id"])
        expect(btn("Keep registration")).to_be_focused()
        with page.expect_response("**/" + base + "/*/withdraw") as withdrawn:
            btn("Confirm withdrawal").click()
        assert withdrawn.value.status == 204
        assert withdrawn.value.request.post_data_json == {"digest": new["digest"]}
        expect(panel).to_contain_text("Registration withdrawn")
        assert requests == [
            ("GET", "/api/v1/" + base + "/withdrawal"),
            ("POST", "/api/v1/" + base + "/" + new["id"] + "/withdraw"),
        ], requests
        btn("Refresh").click()
        expect(panel).to_contain_text("There is no registration to withdraw")
        page.locator("#menu").click()
        page.locator("#leave").click()
        expect(page.locator("#token")).to_be_visible()
        expect(panel).to_have_count(0)
        assert not errors, errors
        browser.close()
        print("PASS: stage, exact review, pause and withdrawal, signed expiry, local recovery, mobile and sign-out")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    transport = cli.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    check(cli.parse_args())
