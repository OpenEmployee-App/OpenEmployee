"""Exercise the authorized task board with a synthetic backlog and real HTTP reads."""

import argparse
import json
from pathlib import Path
import subprocess
from urllib.parse import urlsplit

from jsonschema import Draft202012Validator, FormatChecker
from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving


def seed(args, env):
    name = urlsplit(env["DATABASE_URL"]).path.removeprefix("/")
    assert name.startswith("oe_eval_")
    # No worker runs in this fixture. It represents a roster at one point
    # in time; the separate desk exercise checks actual writes and receipts.
    sql = """
        UPDATE company SET name='Northwind Studio';
        UPDATE principals SET name='Jamie Reed' WHERE kind='admin';
        UPDATE seats SET name=CASE role WHEN 'billing' THEN 'Elena Ortiz'
            WHEN 'operations' THEN 'Owen Chen' ELSE 'Sam Rivers' END;
        INSERT INTO tasks(id,seat_id,requester_id,title,input,state,updated_at)
        SELECT gen_random_uuid(),s.id,p.id,b.title,'{}',b.state,now()-b.age*interval '1 minute'
        FROM (VALUES
          ('billing','Reconcile the November invoices','waiting_approval',3),
          ('operations','Confirm laptop delivery for new hires','running',8),
          ('customer-success','Prepare the Atlas renewal brief','queued',14),
          ('operations','Book the new starter orientation','waiting',19),
          ('billing','Check duplicate remittance for Acme','needs_reconciliation',27),
          ('customer-success','Send onboarding notes to Parkside','done',42),
          ('operations','Update the holiday coverage calendar','queued',55),
          ('billing','Follow up on missing purchase orders','waiting',65),
          ('customer-success','Summarize account health for this week','running',80),
          ('operations','Order access cards for the design team','closed',120),
          ('billing','Replace the original invoice export','canceled',140),
          ('customer-success','Review the Henderson service plan','waiting_approval',160)
        ) b(role,title,state,age) JOIN seats s ON s.role=b.role
        CROSS JOIN principals p WHERE p.kind='admin';
        INSERT INTO tasks(id,seat_id,requester_id,title,input,state,updated_at)
        SELECT gen_random_uuid(),s.id,p.id,'Archive statement '||n,'{}','queued',
            now()-n*interval '1 day' FROM generate_series(1,27) n
            CROSS JOIN seats s CROSS JOIN principals p WHERE s.role='billing' AND p.kind='admin';
        INSERT INTO commitments(id,seat_id,created_by,outcome,due_at)
        SELECT gen_random_uuid(),s.id,p.id,'Confirm the December close with Finance',now()-interval '1 hour'
            FROM seats s CROSS JOIN principals p WHERE s.role='billing' AND p.kind='admin';
        INSERT INTO commitments(id,seat_id,created_by,outcome,due_at,state)
        SELECT gen_random_uuid(),s.id,p.id,'Send onboarding packet '||n,now()-interval '3 days','fulfilled'
            FROM generate_series(1,105) n CROSS JOIN seats s CROSS JOIN principals p
            WHERE s.role='operations' AND p.kind='admin';
        INSERT INTO commitments(id,seat_id,created_by,outcome,due_at,state)
        SELECT gen_random_uuid(),s.id,p.id,'Send Parkside’s renewal options',now()+interval '2 days','communicated'
            FROM seats s CROSS JOIN principals p WHERE s.role='customer-success' AND p.kind='admin';
    """
    subprocess.run(["docker", "exec", "-i", args.postgres, "psql", "-Xq", "-U", "openemployee",
                    "-v", "ON_ERROR_STOP=1", "-d", name], input=sql, text=True, check=True)


def exercise(args):
    schema = json.loads((Path(__file__).parents[1] / "schemas/runtime-v1.json").read_text())
    def validate(name, value):
        Draft202012Validator(dict(schema, **{"$ref": "#/$defs/" + name}),
                             format_checker=FormatChecker()).validate(value)
    with (database(args, fixture=True) as (env, token), serving(args.binary, env) as origin,
          sync_playwright() as pw):
        seed(args, env)
        api = Api(origin, token)
        for route, name in [("task-board", "TaskBoard"), ("task-board/lanes", "TaskLanes")]:
            old = api.call(route + "?limit=1", prefix="")
            validate(name, old)
            extended = api.call(route + "?limit=1&snapshot=true", prefix="")
            validate(name + "Snapshot", extended)
            original = {**extended, "counts": dict(extended["counts"])}
            if name == "TaskBoard":
                original.pop("snapshot")
            assert original["counts"].pop("waiting") == 2
            assert original["counts"].pop("canceled") == 1
            assert original == old, name
        payload = extended
        assert payload["counts"] == {"all": 39, "open": 36, "waiting": 2, "review": 3, "done": 2, "canceled": 1}
        assert [lane["total"] for lane in payload["lanes"]] == [29, 2, 2, 3, 3]
        promises = api.call("commitment-board?filter=ended", prefix="")
        Draft202012Validator(dict(schema, **{"$ref": "#/$defs/CommitmentBoard"}),
                             format_checker=FormatChecker()).validate(promises)
        assert promises["counts"] == {"all": 107, "open": 2, "late": 1, "ended": 105}
        assert "December close" in promises["upcoming"][0]["outcome"]
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        page = browser.new_page(viewport={"width": 1440, "height": 920}, reduced_motion="reduce")
        page.set_default_timeout(12000)
        expect.set_options(timeout=12000)
        errors, writes, pending = [], [], []
        page.on("pageerror", lambda e: errors.append(str(e)))

        def intercept(route):
            if not route.request.url.startswith(origin + "/"):
                errors.append("Unexpected non-local request")
                return route.abort()
            if route.request.method != "GET":
                writes.append(urlsplit(route.request.url).path)
            return route.continue_()

        def capture(name):
            for width in (1440, 1120, 920, 375, 320):
                page.set_viewport_size({"width": width, "height": 900})
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (name, width)
                assert page.evaluate("""Array.from(document.querySelectorAll(
                  '.task-row,.task-card,.lane,.task-toolbar,.person-card,dialog[open]'
                )).every(e => e.scrollWidth <= e.clientWidth)"""), (name, width)
                if name == "employee-controls":
                    assert page.locator(".employee-toggle:visible").evaluate("""e => {
                      const line = document.createRange();
                      line.selectNodeContents(e);
                      return line.getClientRects().length === 1;
                    }"""), width
                if args.screenshots:
                    page.screenshot(path=args.directory / f"{name}-{width}.png")
            page.set_viewport_size({"width": 1440, "height": 920})

        page.route("**/*", intercept)
        loc = page.locator
        page.goto(origin)
        capture("signin")
        loc("#token").fill(token)
        loc("#enter").press("Enter")
        expect(loc("#tasks .task-row")).to_have_count(25)
        expect(loc("#account-name")).to_have_text("Jamie Reed")
        expect(loc("#view-commitments")).to_contain_text("Overdue")
        capture("tasks")
        loc("[data-layout=board]").press("Enter")
        expect(loc(".lane")).to_have_count(5)
        queued = loc("[data-lane=queued]")
        expect(queued.locator(".task-card")).to_have_count(12)
        expect(queued.locator(".lane-count")).to_have_text("29")
        expect(loc("[data-lane=review] .task-card")).to_have_count(3)
        expect(loc("[data-lane=finished]")).to_contain_text("Canceled")
        capture("board")
        page.set_viewport_size({"width": 320, "height": 800})
        picker = page.get_by_label("Board column", exact=True)
        expect(picker).to_be_visible()
        picker.select_option("review")
        expect(loc(".lane:visible")).to_have_count(1)
        expect(loc("[data-lane=review] .task-card:visible")).to_have_count(3)
        small_card = loc("[data-lane=review] .task-card").first
        small_card.press("Enter")
        expect(loc("#detail h3")).to_be_focused()
        page.keyboard.press("Escape")
        expect(small_card).to_be_focused()
        picker.select_option("queued")
        page.set_viewport_size({"width": 1440, "height": 920})
        expect(loc(".lane:visible")).to_have_count(5)
        queued.locator(".more-cards").press("Enter")
        expect(queued.locator(".task-card")).to_have_count(24)
        expect(queued.locator(".task-card").nth(12)).to_be_focused()
        queued.locator(".more-cards").press("Enter")
        expect(queued.locator(".task-card")).to_have_count(29)
        expect(queued.locator(".more-cards")).to_have_count(0)
        card = queued.locator(".task-card").last
        card.press("Enter")
        expect(loc("#detail h3")).to_have_text("Archive statement 27")
        page.keyboard.press("Escape")
        expect(card).to_be_focused()
        loc("[data-view=review]").click()
        # Status alone is not permission or a pending decision. These
        # synthetic tasks have no current proposals or verifiable attempts.
        expect(loc("#decisions")).to_contain_text("Nothing needs your review")
        expect(loc("#decisions .decision-row")).to_have_count(0)
        loc("#team-review").press("Enter")
        expect(loc(".lane")).to_have_count(1)
        expect(loc(".task-card")).to_have_count(3)
        capture("review-tasks")
        loc("[data-filter=done]").click()
        expect(loc(".task-card")).to_have_count(2)
        expect(loc("#board-view")).not_to_contain_text("Canceled")
        expect(loc("#board-view .task-status")).to_have_text(["Done", "Closed"])
        page.set_viewport_size({"width": 320, "height": 800})
        loc("[data-filter=canceled]").press("Enter")
        expect(loc("#board-view .lane h2")).to_contain_text("Canceled")
        expect(loc("#board-view .lane-count")).to_have_text("1")
        expect(loc(".task-card")).to_have_count(1)
        expect(loc(".task-card")).to_contain_text("Replace the original invoice export")
        loc("[data-layout=list]").press("Enter")
        expect(loc("#tasks .task-status")).to_have_text(["Canceled"])
        loc("[data-filter=waiting]").press("Enter")
        expect(loc("#tasks .task-status")).to_have_text(["Waiting", "Waiting"])
        loc("#filter-owner").select_option(label="Owen Chen")
        expect(loc(".task-row")).to_have_count(1)
        loc("#task-search").fill("orientation")
        loc("[data-layout=board]").press("Enter")
        expect(loc(".task-card")).to_have_count(1)
        expect(loc(".task-card")).to_contain_text("Book the new starter orientation")
        expect(loc(".lane")).to_have_attribute("data-lane", "waiting")
        expect(loc("#filter-owner option:checked")).to_have_text("Owen Chen")
        expect(loc("#task-search")).to_have_value("orientation")
        loc("[data-filter=canceled]").press("Enter")
        expect(loc("#board-view")).to_contain_text("No matching tasks")
        loc("#board-view").get_by_role("button", name="Clear filters").press("Enter")
        expect(loc("#task-search")).to_be_focused()
        expect(loc("#filter-owner")).to_have_value("")
        page.set_viewport_size({"width": 1440, "height": 920})
        loc("[data-filter=all]").click()
        expect(loc(".lane")).to_have_count(5)
        loc("#task-search").fill("nonexistent duty")
        expect(loc("#board-view")).to_contain_text("No matching tasks")
        expect(loc(".lane")).to_have_count(0)
        loc("#board-view").get_by_role("button", name="Clear filters").press("Enter")
        expect(loc("#task-search")).to_be_focused()
        expect(loc(".lane")).to_have_count(5)
        loc("#task-search").fill("Atlas")
        expect(loc(".task-card")).to_have_count(1)
        loc("[data-layout=list]").click()
        expect(loc(".task-row")).to_have_count(1)
        expect(loc(".task-row")).to_contain_text("Atlas")
        loc("[data-layout=board]").click()
        expect(loc(".task-card")).to_have_count(1)
        loc("#task-search").fill("")
        expect(queued.locator(".task-card")).to_have_count(12)
        page.route("**/task-board/lanes?*before=*", lambda route: pending.append(route), times=1)
        with page.expect_request("**/task-board/lanes?*before=*"):
            queued.locator(".more-cards").click()
        loc("#filter-owner").select_option(label="Owen Chen")
        expect(loc(".task-card")).to_have_count(4)
        with page.expect_response("**/task-board/lanes?*before=*"):
            pending.pop().continue_()
        expect(loc("#board-view")).not_to_contain_text("Archive statement")
        loc("#collapse-rail").click()
        expect(loc("#collapse-rail")).to_have_attribute("aria-expanded", "false")
        loc("[data-view=people]").click()
        expect(loc(".person-card")).to_have_count(3)
        loc("#collapse-rail").click()
        capture("employees")
        row = loc(".person-card").filter(has_text="Elena Ortiz")
        manage = row.get_by_role("button", name="Manage Elena Ortiz")
        expect(row.locator(".computer-panel")).to_be_hidden()
        manage.press("Enter")
        expect(row.locator(".computer-panel")).to_be_visible()
        row.locator(".employee-toggle").press("Enter")
        expect(loc("#employee-control #employee-action")).to_have_text("Pause Elena Ortiz?")
        loc("#employee-control").get_by_role("button", name="Cancel").press("Enter")
        expect(row.locator(".employee-toggle")).to_be_focused()
        capture("employee-controls")
        manage.press("Enter")
        expect(row.locator(".computer-panel")).to_be_hidden()
        row.get_by_role("button", name="Assign task to Elena Ortiz").press("Enter")
        expect(loc("#seat")).to_have_value(row.get_attribute("data-worker"))
        page.keyboard.press("Escape")
        loc("[data-view=studio]").click()
        expect(loc("#studio-heading")).to_be_visible()
        capture("studio")
        loc("[data-view=desk]").click()
        expect(loc(".lane")).to_have_count(5)
        loc("#view-commitments").click()
        expect(loc("#promises")).to_contain_text("December close")
        expect(loc(".due-item")).to_have_count(2)
        expect(loc(".due-item .badge")).to_have_text(["Overdue", "Promised"])
        capture("commitments")
        loc("#commitment-filter").select_option("ended")
        expect(loc(".due-item")).to_have_count(25)
        loc("#more-commitments").press("Enter")
        expect(loc(".due-item")).to_have_count(50)
        expect(loc(".due-item").nth(25)).to_be_focused()
        loc("#commitment-owner").select_option(label="Elena Ortiz")
        expect(loc("#promises")).to_contain_text("No matching commitments")
        expect(loc("[data-view=commitments] .nav-count")).to_have_text("1")
        loc("#commitment-filter").select_option("late")
        expect(loc(".due-item")).to_have_count(1)
        loc("#commitment-owner").select_option("")
        loc("#commitment-filter").select_option("open")
        expect(loc(".due-item")).to_have_count(2)
        page.route("**/commitment-board?*q=Finance*", lambda route: pending.append(route), times=1)
        with page.expect_request("**/commitment-board?*q=Finance*"):
            loc("#commitment-query").fill("Finance")
        loc("#commitment-query").fill("renewal")
        expect(loc(".due-item")).to_have_count(1)
        expect(loc(".due-item")).to_contain_text("Parkside")
        with page.expect_response("**/commitment-board?*q=Finance*"):
            pending.pop().continue_()
        expect(loc("#promises")).not_to_contain_text("December close")
        expect(loc("#view-commitments")).to_contain_text("December close")
        loc("#leave").click()
        expect(loc("#token")).to_be_visible()
        assert "Archive statement" not in loc("body").text_content()
        assert "Northwind Studio" not in loc("body").text_content()
        assert "December close" not in loc("body").text_content()
        assert "Parkside" not in loc("body").text_content()
        expect(loc("#commitment-query")).to_have_value("")
        assert not errors and not writes, (errors, writes)
        browser.close()
        print("Passed task lanes, pagination, filters, delayed response, focus, sign-out and reflow")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", type=int, required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    if not __debug__ or args.directory.resolve().is_relative_to(Path(__file__).resolve().parents[1]):
        cli.error("Choose a private directory outside the checkout and run without optimization.")
    exercise(args)
