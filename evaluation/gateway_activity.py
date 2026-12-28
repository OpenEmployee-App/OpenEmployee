"""Exercise the compiled administrator gateway ledger, using synthetic records only."""

import argparse
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import re
import subprocess
from urllib.parse import urlencode, urlsplit
from uuid import uuid4

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, RequestFailure, database, serving

ROOT = Path(__file__).resolve().parents[1]
PATH = "gateway/activity"


def fixture(args, env, admin):
    def create(path, body):
        return admin.call(path, body, prefix="")

    team = create("teams", {"label": "Finance"})["id"]
    person = create("employees", {"label": "Usage reviewer"})["id"]
    create(f"teams/{team}/members", {"employee_id": person, "role": "owner"})
    admin.call("local/roles/" + str(uuid4()), {
        "expected_revision": 0, "enabled": True, "people": [person], "groups": [],
        "label": "Cost review", "permissions": ["view_usage"],
    }, method="PUT", prefix="")
    reader = Api(admin.url, create(f"employees/{person}/session", {})["token"])
    profile = create("models", {"profile": {
        "label": "Shared model", "model": "private-fixture-model", "max_call_micros": 50_000,
        "endpoint": admin.url + "/unused", "data": {"scope": "sources", "names": ["gateway.external"]},
    }})["id"]
    expires = (datetime.now(timezone.utc) + timedelta(days=1)).isoformat()
    service = create("gateway/services", {
        "label": "Help center", "team_id": team, "expires_at": expires, "daily_ceiling": 3_000_000,
        "requests_per_minute": 60, "daily_tokens": 100_000, "max_output_tokens": 200,
        "models": [{"alias": alias, "operation": "chat", "profile_id": profile} for alias in ["draft", "extract"]],
    })["id"]
    key = create(f"gateway/services/{service}/keys", {"expires_at": expires})
    db = urlsplit(env["DATABASE_URL"]).path.lstrip("/")
    assert re.fullmatch("oe_eval_[0-9a-f]{32}", db)
    # All 25 requests for the same alias share a timestamp. Include a reservation
    # without a dispatch, a pending result, two failures and one estimate.
    subprocess.run([
        "docker", "exec", "-i", args.postgres, "psql", "-U", "openemployee", "-d", db,
        "-Xq", "-v", "ON_ERROR_STOP=1", "-v", "profile=" + profile, "-v", "service=" + service,
        "-v", "key=" + key["id"],
    ], check=True, text=True, input="""
        INSERT INTO gateway_services(id, label, created_by, expires_at, requests_per_minute,
            daily_ceiling, daily_tokens, max_output_tokens)
        SELECT gen_random_uuid(),'Internal app '||CASE WHEN i IN (20,21) THEN 8 ELSE i END,created_by,
            CASE WHEN i=20 THEN now()-interval '1 hour' ELSE expires_at END,60,100000,10000,100
          FROM gateway_services,generate_series(1,22) i WHERE id=:'service';
        INSERT INTO gateway_models(service_id,alias,profile_id,operation)
        SELECT id,'draft',:'profile','chat' FROM gateway_services WHERE id<>:'service';
        INSERT INTO gateway_keys(id, service_id, digest, issued_by, expires_at)
        SELECT gen_random_uuid(),id,uuid_send(id)||uuid_send(id),created_by,expires_at
          FROM gateway_services WHERE id<>:'service';
        WITH request AS MATERIALIZED (
          SELECT gen_random_uuid() AS id, k.id AS key, k.service_id, i,
             date_trunc('day',now(),'UTC') - CASE WHEN i>25 THEN interval '1 day' ELSE interval '0' END AS stamp
          FROM gateway_keys k CROSS JOIN LATERAL
            generate_series(1,CASE WHEN k.id=:'key' THEN 28 ELSE 1 END) i
        ), held AS (
          INSERT INTO processing_reservations(id,profile_id,request_id,purpose,sources,day,ceiling_micros,
              reserved_at,gateway_service,gateway_key,gateway_alias,gateway_tokens)
          SELECT id,:'profile',gen_random_uuid(),'gateway',ARRAY['gateway.external'],
              (stamp AT TIME ZONE 'UTC')::date,50000,stamp,service_id,key,
              CASE WHEN i>25 THEN 'extract' ELSE 'draft' END,180 FROM request RETURNING *
        )
        INSERT INTO model_calls(id,profile_id,processing_id,purpose,day,started_at,finished_at,status,
           input_tokens,output_tokens,cost_nanos,cost_source)
        SELECT gen_random_uuid(),h.profile_id,h.id,'gateway',h.day,h.reserved_at,
           CASE WHEN i<>2 THEN h.reserved_at + interval '1 second' END,
           CASE i WHEN 2 THEN 'pending' WHEN 3 THEN 'unavailable' WHEN 4 THEN 'rejected' ELSE 'success' END,
           CASE WHEN i NOT IN (2,3) THEN 100 END,CASE WHEN i NOT IN (2,3) THEN 10 END,
           CASE WHEN q.service_id<>:'service' THEN 1000000 WHEN i>3 THEN 12000001 END,
           CASE WHEN i=5 THEN 'estimate' WHEN i NOT IN (2,3) THEN 'reported' END
        FROM held h JOIN request q USING(id) WHERE q.service_id<>:'service' OR i<>1;
    """)
    active_key = create("gateway/services/" + next(
        s["id"] for s in admin.call("gateway/services", prefix="")["items"] if s["label"] == "Internal app 1"
    ) + "/keys", {"expires_at": expires})
    admin.call(f"gateway/services/{service}", method="DELETE", prefix="")
    return reader, Api(admin.url, active_key["secret"]), service, team


def inspect_api(admin, reader, key, service, team):
    def activity(client=admin, expected=200, **query):
        try:
            body = client.call("activity?" + urlencode(query), prefix="gateway/")
        except RequestFailure as error:
            assert error.status == expected, error.status
            return
        assert expected == 200
        for marker in ("private-fixture-model", "request_id", "gateway_key", "oeg_", "profile_id", "team_id"):
            assert marker not in json.dumps(body), marker
        return body

    first = activity()
    second = activity(before=first["next_before"])
    assert first["total"] == second["total"]
    assert first["total"]["requests"] == 50
    assert first["total"]["known_nanos"] == "322000025"
    assert len(first["groups"]) == 20 and len(second["groups"]) == 3 and second["next_before"] is None
    assert len({r["service_id"] for r in first["groups"] + second["groups"]}) == 23
    assert first["groups"][0]["service_id"] == service and first["groups"][0]["state"] == "revoked"
    namesakes = [r for r in first["groups"] + second["groups"] if r["label"] == "Internal app 8"]
    assert first["groups"][-1] in namesakes and second["groups"][0] in namesakes
    assert len({r["reference"] for r in namesakes}) == 3
    assert {r["state"] for r in namesakes} == {"active", "expired"}
    assert first["groups"][0]["reference"] is None
    report = activity(service=service)
    assert report["total"] == {
        "requests": 28, "dispatched": 27, "failed": 2, "pending": 1, "unpriced": 1, "priced": 25,
        "metered": 25, "tokens": "2750", "known_nanos": "300000025", "estimated_nanos": "12000001",
        "reserved_micros": "1400000",
    }
    assert {row["alias"]: row["requests"] for row in report["groups"]} == {"draft": 25, "extract": 3}
    part = activity(service=service, alias="draft")
    rest = activity(service=service, alias="draft", before=part["next_before"])
    assert len({r["id"] for r in part["recent"] + rest["recent"]}) == 25
    assert all(r["alias"] == "draft" for r in part["recent"] + rest["recent"])
    assert rest["next_before"] is None
    for state, expected, cost in [("failed", 2, "12000001"), ("reserved", 1, None),
                                  ("pending", 1, None), ("unpriced", 1, None)]:
        subset = activity(service=service, status=state)
        assert subset["total"]["requests"] == expected
        assert subset["total"]["known_nanos"] == cost
    today = date.fromisoformat(report["today"])
    yesterday = str(today - timedelta(days=1))
    for selection in [{}, {"service": service}]:
        activity(reader, 403, **selection)
        activity(key, 401, **selection)
    activity(expected=422, service=service, alias="extract", before=part["next_before"])
    activity(expected=422, service=service, before=first["next_before"])
    activity(expected=422, status="other")
    activity(expected=422, alias="draft")
    activity(expected=422, to=str(today + timedelta(days=1)))
    activity(expected=404, service=service, alias="missing")
    prior = activity(service=service, **{"from": yesterday, "to": yesterday})
    assert prior["total"]["requests"] == 3 and prior["groups"][0]["alias"] == "extract"
    for suffix in ("", "&team=" + team):
        ordinary = reader.call("usage?purpose=gateway" + suffix, prefix="")
        assert service not in json.dumps(ordinary) and "Help center" not in json.dumps(ordinary)
        if suffix:
            assert ordinary["recent"] == []
    print("PASS: 23 services, 50 reservations, 25 tied timestamps, two aliases, exact spend and role boundaries")
    return yesterday


def inspect_desk(args, browser, admin, reader, service, yesterday):
    def open_page(actor):
        page = browser.new_page(viewport={"width": 1360, "height": 900}, reduced_motion="reduce")
        page.set_default_timeout(8000)
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.route("**/*", lambda route: route.continue_()
                   if route.request.url.startswith(actor.url + "/") else route.abort())
        page.goto(actor.url)
        page.locator("#token").fill(actor.token)
        page.locator("#enter").press("Enter")
        page.locator("[data-view=company]").press("Enter")
        expect(page.locator("#usage .usage-stat strong").nth(2)).to_have_text("49")
        return page

    errors = []
    reviewer = open_page(reader)
    expect(reviewer.locator("#usage-gateway")).to_have_count(0)
    expect(reviewer.locator("#usage")).not_to_contain_text("Help center")
    reviewer.close()
    page = open_page(admin)
    trigger = page.get_by_role("button", name="Gateway apps")
    dialog = page.get_by_role("dialog", name="Gateway apps")
    trigger.press("Enter")
    apps = dialog.get_by_role("table", name="Usage by application")
    expect(apps.locator("tbody tr")).to_have_count(20)
    expect(apps.locator("tbody tr").last).to_contain_text("Internal app 8")
    expect(apps.locator("tbody tr").last.locator("small")).to_contain_text(" / ")
    expect(dialog.locator(".gateway-stats")).to_contain_text("$0.322000025")
    expect(dialog.locator(".gateway-stats")).to_contain_text("5,170")

    def capture(stage, width):
        page.set_viewport_size({"width": width, "height": 900})
        assert dialog.evaluate("""el => document.documentElement.scrollWidth <= innerWidth &&
          [el,...el.querySelectorAll('.gateway-scroll, .gateway-period,table,summary,dl,select')]
            .every(part => part.scrollWidth <= part.clientWidth + 1)"""), (stage, width)
        assert dialog.locator(".gateway-stats dd").first.evaluate("""el =>
          el.getBoundingClientRect().height <= Math.ceil(parseFloat(getComputedStyle(el).lineHeight))""")
        page.screenshot(path=args.directory / f"{stage}-{width}.png")

    capture("applications", 1360)
    dialog.get_by_role("button", name="More applications").press("Enter")
    expect(apps.locator("tbody tr")).to_have_count(23)
    expect(apps.locator("tbody tr button").nth(20)).to_be_focused()
    apps.get_by_role("button", name="Help center").press("Enter")
    aliases = dialog.get_by_role("table", name="Usage by alias")
    history = dialog.locator(".gateway-requests details")
    expect(dialog.get_by_role("heading", name="Help center")).to_be_focused()
    expect(dialog).to_contain_text("Revoked")
    expect(aliases.locator("tbody tr")).to_have_count(2)
    expect(dialog.locator(".gateway-stats")).to_contain_text("$0.300000025")
    for width in [1360, 375, 320]:
        capture("aliases", width)
    aliases.get_by_role("button", name="draft").press("Enter")
    expect(dialog.get_by_label("Public alias")).to_have_value("draft")
    expect(history).to_have_count(20)
    dialog.get_by_role("button", name="Older requests").press("Enter")
    expect(history).to_have_count(25)
    expect(history.nth(20).locator("summary")).to_be_focused()
    expect(history.filter(has_text="draft")).to_have_count(25)
    status = dialog.get_by_role("combobox", name="Request status")
    apply = dialog.get_by_role("button", name="Apply")
    status.select_option("failed")
    expect(history).to_have_count(0)
    apply.press("Enter")
    expect(history).to_have_count(2)
    paid = history.filter(has_text="Rejected")
    paid.locator("summary").press("Enter")
    expect(paid).to_contain_text("Reported")
    expect(paid).to_contain_text("Usage ID")
    expect(paid).to_contain_text("$0.012000001")
    capture("failures", 320)
    status.select_option("unpriced")
    apply.press("Enter")
    expect(history).to_have_count(1)
    expect(history.first).to_contain_text("Unavailable")
    expect(dialog.locator(".gateway-stats dd").first).to_have_text("Unknown")
    status.select_option("")
    dialog.get_by_label("From / UTC").fill(yesterday)
    dialog.get_by_label("Through / UTC").fill(yesterday)
    apply.press("Enter")
    expect(dialog).to_contain_text("No requests for these dates and filters.")
    dialog.get_by_label("Public alias").select_option("")
    expect(history).to_have_count(3)
    expect(history.filter(has_text="extract")).to_have_count(3)
    page.keyboard.press("Escape")
    expect(trigger).to_be_focused()

    # Opening a service from Administration preserves its selection. A
    # late reply must not replace the new alias or a newer close/reopen.
    page.set_viewport_size({"width": 1360, "height": 900})
    page.get_by_role("button", name="Administration", exact=True).press("Enter")
    area = page.locator("#local-admin")
    area.get_by_role("button", name="Model gateway", exact=True).press("Enter")
    area.get_by_role("combobox", name="Gateway service", exact=True).select_option(service)
    open_service = area.get_by_role("button", name="View application usage")
    open_service.press("Enter")
    expect(aliases.locator("tbody tr")).to_have_count(2)
    held = []
    endpoint = "**/api/v1/gateway/activity?*"
    page.route(endpoint, lambda route: held.append(route), times=1)
    with page.expect_request(endpoint):
        aliases.get_by_role("button", name="draft").press("Enter")
    expect(dialog.get_by_role("status")).to_contain_text("Checking gateway activity")
    page.keyboard.press("Escape")
    expect(open_service).to_be_focused()
    open_service.press("Enter")
    expect(aliases.locator("tbody tr")).to_have_count(2)
    wait = held.pop()
    with page.expect_event("requestfinished", predicate=lambda req: req == wait.request):
        wait.continue_()
    expect(dialog.get_by_label("Public alias")).to_have_value("")
    expect(dialog.locator(".gateway-stats")).to_contain_text("$0.300000025")
    capture("administration", 375)
    page.close()
    assert not errors, errors
    print("PASS: two entry points, restricted role, status and UTC dates, older pages, keyboard and narrow views")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--postgres", required=True)
    transport = parser.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--browser", default="/usr/bin/google-chrome")
    parser.add_argument("--directory", type=Path, required=True)
    args = parser.parse_args()
    if not __debug__ or args.directory.resolve().is_relative_to(ROOT):
        parser.error("Use assertions and a new private directory outside Git.")
    args.directory.mkdir(mode=0o700, parents=True)
    with database(args) as (env, token), serving(args.binary, env) as origin, sync_playwright() as pw:
        admin = Api(origin, token)
        reader, key, service, team = fixture(args, env, admin)
        yesterday = inspect_api(admin, reader, key, service, team)
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        inspect_desk(args, browser, admin, reader, service, yesterday)
        browser.close()


if __name__ == "__main__":
    main()
