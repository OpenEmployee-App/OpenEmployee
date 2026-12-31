"""Check the cost investigation flow in two separate Chrome sessions."""

import argparse
from datetime import date, timedelta
import json
from pathlib import Path
import subprocess
from urllib.parse import urlsplit
from uuid import UUID

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving


def seed(args, env, admin):
    def call(path, body=None):
        return admin.call(path, body, prefix="")

    name = urlsplit(env["DATABASE_URL"]).path.removeprefix("/")
    assert name.startswith("oe_eval_")
    person = call("employees", {"label": "Billing lead"})["id"]
    owner = call("employees/" + person + "/session", {})["token"]
    pack = json.loads((Path(__file__).resolve().parents[1] / "fixtures/roles/billing.json").read_text())
    digest = call("roles", pack)["digest"]
    call("budget", {"daily_ceiling": 8_000_000})
    for i, label in enumerate(("Billing model", "Other team")):
        team = call("teams", {"label": ("Billing", "Fulfillment")[i]})["id"]
        if not i:
            call("teams/" + team + "/members", {"role": "owner", "employee_id": person})
        profile = call("models", {"profile": {"label": label, "model": "fixture", "max_call_micros": 300000,
                       "endpoint": admin.url + "/unused", "data": {"scope": "all_authorized"}}})["id"]
        seat = call("seats", {"team_id": team, "role": "billing", "digest": digest, "primary": profile,
                             "name": ("Payment checks", "Order checks")[i], "mode": "supervised"})
        call("seats/" + seat["id"] + "/budget", {
            "daily_ceiling": 3_000_000, "priority_reserve": 1_000_000, "reserve_priority": 80,
        })
        task = call("tasks", {"seat_id": seat["id"], "title": "Private financial records",
                              "input": {"request": "Reconcile this month"}})
        # One unpriced request, one at its ceiling, one below, and 22 over.
        statement = """
        WITH r AS (
            INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros,reserved_at)
            SELECT gen_random_uuid(),:'task',worker.id,primary_model,(now() AT TIME ZONE 'UTC')::date,100000,
                   date_trunc('day',now(),'UTC') + n * interval '1 minute'
            FROM seats AS worker, generate_series(1,25) n WHERE worker.id=:'seat' RETURNING *
        ), priced AS (
            SELECT *, extract(minute FROM reserved_at AT TIME ZONE 'UTC')::int AS n FROM r
        )
        INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,started_at,finished_at,status,
                                input_tokens,output_tokens,cached_tokens,reasoning_tokens,cost_nanos,cost_source,latency_ms)
        SELECT gen_random_uuid(),profile_id,id,'task',day,reserved_at,reserved_at+interval '1 second',
               CASE WHEN n=25 THEN 'invalid' ELSE 'success' END,2500,180,500,24,
               CASE WHEN n=1 THEN NULL WHEN n=2 THEN 100000000 WHEN n=3 THEN 75000000 ELSE 125000000 END,
               CASE WHEN n=1 THEN NULL WHEN n%2=0 THEN 'estimate' ELSE 'reported' END,1000 FROM priced;

        -- Days 1-6 cost $0.10 through $0.60. A later test selects older history
        -- with a pending call (7 days ago) and missing pricing (8 days ago).
        WITH prior AS (
            INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros,reserved_at)
            SELECT gen_random_uuid(),:'task',worker.id,primary_model,
                   (now() AT TIME ZONE 'UTC')::date-n,700000,
                   date_trunc('day',now(),'UTC') - n * interval '1 day' + interval '12 hours'
            FROM seats AS worker, generate_series(1,9) n WHERE worker.id=:'seat' RETURNING *
        ), history AS (
            SELECT *, (now() AT TIME ZONE 'UTC')::date-day AS age FROM prior
        )
        INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,started_at,finished_at,status,
                                input_tokens,output_tokens,cost_nanos,cost_source,latency_ms)
        SELECT gen_random_uuid(),profile_id,id,'document',day,reserved_at,
               CASE WHEN age<>7 THEN reserved_at+interval '1 second' END,
               CASE WHEN age=7 THEN 'pending' ELSE 'success' END,500,200,
               CASE WHEN age<>8 THEN LEAST(age,6)*100000000 END,
               CASE WHEN age=8 THEN NULL WHEN age%2=0 THEN 'reported' ELSE 'estimate' END,1000
        FROM history;
        """
        subprocess.run(["docker", "exec", "-i", args.postgres, "psql", "-U", "openemployee",
                        "-d", name, "-Xq", "-v", "ON_ERROR_STOP=1", "-v", "task=" + str(UUID(task["id"])),
                        "-v", "seat=" + str(UUID(seat["id"]))],
                       input=statement, text=True, check=True)
    return owner


def exercise(args):
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with database(args) as (env, token), serving(args.binary, env) as origin, sync_playwright() as pw:
        owner = seed(args, env, Api(origin, token))
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        errors = []
        for view, session, n in [("company", token, 2), ("workers", owner, 1)]:
            page = browser.new_page(viewport={"width": 1360, "height": 980}, reduced_motion="reduce")
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(origin)
            page.locator("#token").fill(session)
            page.locator("#enter").press("Enter")
            page.locator("[data-view=" + view + "]").click()
            area = page.locator("#usage")
            count = area.locator(".usage-stat strong").nth(2)
            rows = area.locator("#usage-requests tbody tr")
            toggle = area.locator("#usage-over")
            source = area.locator("#usage-cost")
            expect(count).to_have_text(str(31 * n))
            pace = area.locator(".usage-pace")
            expect(pace).to_contain_text(("$0.35" if n == 1 else "$0.70") + " daily average")
            expect(pace).to_contain_text("6 days")
            expect(area.locator(".usage-filters")).to_be_hidden()
            expect(area.locator(".usage-amount")).to_have_text("$2.50" if n == 1 else "$3.00")
            if n == 1:
                expect(area.locator(".usage-budget")).to_contain_text("At 80% or more")
                expect(area.get_by_role("button", name="Budget", exact=True)).to_have_count(0)
                area.get_by_role("button", name="View Payment checks").click()
                expect(area.locator(".usage-amount")).to_have_text("$0.50")
                expect(area.locator(".usage-budget")).to_contain_text("Priority 80+")
            else:
                # Future price edits must not change a historical charge.
                area.locator("tr").filter(has_text="Billing model").get_by_role("button", name="Rates").click()
                rates = page.get_by_role("dialog", name="Billing model rates")
                for label, price in [("Input", "1"), ("Cached input", "0.5"), ("Output", "2")]:
                    rates.get_by_label(label, exact=True).fill(price)
                rates.get_by_role("button", name="Save").click()
                expect(rates).to_have_count(0)
                expect(area.locator(".usage-stat strong").first).to_have_text("$10.05")
                area.get_by_role("button", name="Edit company limit").click()
                dialog = page.get_by_role("dialog", name="Company daily limit")
                dialog.get_by_label("Daily limit (USD)").fill("9")
                Api(origin, token).call("budget", {"daily_ceiling": 7_000_000}, prefix="")
                with page.expect_response("**/api/v1/budget") as stale:
                    dialog.get_by_role("button", name="Save").click()
                assert stale.value.status == 409
                dialog.get_by_role("button", name="Check current budget").press("Enter")
                expect(area.locator(".usage-budget")).to_be_focused()
                expect(area.locator(".usage-amount")).to_have_text("$2.00")
                area.get_by_role("button", name="Edit company limit").press("Enter")
                expect(dialog.get_by_label("Daily limit (USD)")).to_have_value("7")
                dialog.get_by_label("Daily limit (USD)").fill("9")
                with page.expect_response("**/api/v1/budget") as saved_budget:
                    dialog.get_by_role("button", name="Save").click()
                assert saved_budget.value.request.post_data_json == {"expected": 7_000_000, "value": 9_000_000}
                expect(area.locator(".usage-amount")).to_have_text("$4.00")
            area.locator("#usage-by-purpose").click()
            expect(area.get_by_role("table", name="Usage by purpose")).to_contain_text("Document review")
            # Preserve observed totals if a mixed-version response lacks the
            # split between unfinished calls and finished, unpriced calls.
            def partial_status(route):
                response = route.fetch()
                body = response.json()
                for row in body["series"]:
                    del row["pending"]
                route.fulfill(response=response, json=body)

            page.route("**/api/v1/usage?*", partial_status, times=1)
            area.locator("#usage-refresh").click()
            expect(area.locator(".usage-stat").nth(2)).to_contain_text("Pending unknown")
            expect(count).to_have_text(str(31 * n))
            expect(area.get_by_role("table", name="Usage by purpose")
                   .locator('td[data-label="Pending"]').first).to_have_text("Unknown")
            expect(pace).to_contain_text("Refresh to check the totals")
            area.locator("#metric-calls").press("Enter")
            expect(area.locator(".usage-readout")).to_contain_text("Requests")
            expect(area.locator(".usage-readout")).not_to_contain_text("Successful")
            expect(area).not_to_contain_text("NaN")
            area.locator("#usage-refresh").click()
            expect(area.locator(".usage-stat").nth(2)).to_contain_text("0 pending")
            expect(area.locator(".usage-readout")).to_contain_text("Successful")
            area.locator("#metric-tokens").press("Enter")
            expect(pace).to_have_count(0)
            selected = area.locator(".usage-bar[tabindex='0']")
            selected.press("Home")
            expect(area.locator(".usage-bar").first).to_be_focused()
            selected.press("End")
            expect(area.locator(".usage-bar").last).to_be_focused()
            area.locator("#metric-spend").press("Enter")
            for width in (1360, 900, 375, 320):
                page.set_viewport_size({"width": width, "height": 980})
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
                assert area.evaluate("el => el.scrollWidth <= el.clientWidth+1")
                if args.screenshots:
                    page.screenshot(path=args.directory / f"{view}-overview-{width}.png")
            page.set_viewport_size({"width": 1360, "height": 980})
            expect(area).not_to_contain_text("Private financial records")
            if n == 1:
                expect(area).not_to_contain_text("Other team")
            toggle.press("Enter")
            expect(count).to_have_text(str(22 * n))
            expect(pace).to_contain_text("Not enough history")
            expect(area.locator(".usage-amount")).to_have_text("$0.50" if n == 1 else "$4.00")
            expect(toggle).to_be_focused()
            expect(area).to_contain_text(("$0.55" if n == 1 else "$1.10") + " above reservations")
            expect(rows).to_have_count(20)
            area.get_by_role("button", name="Load older requests").click()
            expect(rows).to_have_count(min(40, 22 * n))
            expect(rows.nth(20)).to_be_focused()
            expect(rows.first).to_contain_text("$0.10 reserved")
            expect(rows.first).to_contain_text("$0.025 over")
            expect(rows.first.get_by_role("button", name="Payment checks")).to_have_count(1 if n == 1 else 0)
            area.locator("#usage-toggle").press("Enter")
            source.select_option("estimate")
            expect(count).to_have_text(str(11 * n))
            expect(rows.first).to_contain_text("Estimated")
            page.evaluate("window.scrollTo(0, 0)")
            for width in (1360, 375, 320):
                page.set_viewport_size({"width": width, "height": 980})
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
                assert area.evaluate("el => el.scrollWidth <= el.clientWidth+1")
                if args.screenshots:
                    page.screenshot(path=args.directory / f"{view}-{width}.png")
            source.select_option("unknown")
            expect(count).to_have_text("0")
            expect(area).to_contain_text("No charges above reservations")
            expect(area).to_contain_text("No requests match these filters.")
            source.select_option("estimate")
            expect(count).to_have_text(str(11 * n))
            toggle.press("Enter")
            expect(count).to_have_text(str(15 * n))
            expect(source).to_have_value("estimate")
            source.select_option("unknown")
            expect(count).to_have_text(str(n))
            expect(rows.first).to_contain_text("Unknown")
            expect(area.locator(".usage-readout")).to_contain_text("unpriced")
            expect(area.locator(".usage-chart")).not_to_contain_text("$0.00")
            expect(area.get_by_role("region", name="Known spend by purpose")).to_have_count(0)
            expect(area.locator(".usage-excess")).to_have_count(0)
            area.locator("#usage-toggle").press("Enter")
            area.get_by_role("button", name="Remove filter: No price (incl. pending)", exact=True).click()
            expect(count).to_have_text(str(31 * n))
            area.locator("#usage-days").select_option("1")
            expect(count).to_have_text(str(25 * n))
            expect(area.locator(".usage-bar")).to_have_count(24)
            expect(pace).to_have_count(0)
            area.locator("#usage-days").select_option("90")
            expect(pace).to_contain_text("Not enough history")
            expect(area.locator(".usage-bar")).to_have_count(90)
            # The open call already has a price. It must not cancel a
            # different, completed call that has none.
            area.locator("#usage-by-purpose").click()
            documents = area.get_by_role("table", name="Usage by purpose").locator("tr").filter(has_text="Document review")
            expect(documents.locator('td[data-label="Pending"]')).to_have_text(str(n))
            expect(documents.locator('td[data-label="Unpriced"]')).to_have_text(str(n))
            area.locator("#usage-by-requests").click()
            area.locator("#usage-days").select_option("custom")
            today = date.fromisoformat(area.locator("#usage-to").input_value())
            for start, end in [(7, 6), (9, 8)]:
                area.locator("#usage-from").fill(str(today - timedelta(days=start)))
                area.locator("#usage-to").fill(str(today - timedelta(days=end)))
                area.get_by_role("button", name="Apply dates").click()
                expect(count).to_have_text(str(2 * n))
                expect(pace).to_contain_text("Pending or unpriced requests")
                expect(area.locator(".usage-stat").nth(2)).to_contain_text(f"{n if start == 7 else 0} pending")
            # An internally inconsistent report must not produce a daily average.
            def mismatch(route):
                response = route.fetch()
                body = response.json()
                next(row for row in body["series"] if row["dimension"] == "total")["reported_nanos"] += 1
                route.fulfill(response=response, json=body)

            page.route("**/api/v1/usage?*", mismatch, times=1)
            area.locator("#usage-from").fill(str(today - timedelta(days=6)))
            area.locator("#usage-to").fill(str(today - timedelta(days=1)))
            area.get_by_role("button", name="Apply dates").click()
            expect(pace).to_contain_text("Refresh to check the totals")
            area.locator("#usage-refresh").click()
            expect(pace).to_contain_text(("$0.35" if n == 1 else "$0.70") + " daily average")
            area.locator("#usage-from").fill("2020-01-01")
            area.locator("#usage-to").fill("2020-01-07")
            area.get_by_role("button", name="Apply dates").click()
            expect(count).to_have_text("0")
            expect(area.locator(".usage-chart")).to_contain_text("No model requests")
            expect(area.get_by_role("region", name="Known spend by purpose")).to_have_count(0)
            expect(pace).to_have_count(0)
            expect(area.locator(".usage-amount")).to_have_text("$0.50" if n == 1 else "$4.00")
            if n == 1:
                expect(area).not_to_contain_text("Other team")
            page.close()
        assert not errors, errors
        browser.close()
        print("Passed company and owner filters, costs, paging, keyboard focus and phone widths.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--port", type=int, default=15435)
    cli.add_argument("--postgres", default="oe-knowledge-tests")
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    if not __debug__ or args.directory.resolve().is_relative_to(Path(__file__).resolve().parents[1]):
        cli.error("Use a private directory outside the repository and leave Python assertions enabled.")
    exercise(args)
