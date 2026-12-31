"""Optional local Enterprise lifecycle checks for operator_matrix.py."""

import os
from pathlib import Path
import sys
from types import SimpleNamespace

from playwright.sync_api import expect

from fixture_api import Api, RequestFailure, database, serving

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "enterprise" / "tests"))
from installed_recovery import KID, LICENSE, Terms, release_change, test_key


def fixture_environment():
    return {
        **os.environ,
        "OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY": test_key(),
        "OPENEMPLOYEE_ENTITLEMENT_KEY_ID": KID,
    }


def import_term(page, term):
    panel = page.locator("#administration")
    upload = panel.get_by_label("Signed license file")
    upload.set_input_files(
        {
            "name": "acceptance-test.jws",
            "mimeType": "text/plain",
            "buffer": term["key"].encode(),
        }
    )
    with page.expect_response("**/api/v1/enterprise/license") as response:
        panel.get_by_role("button", name="Import license").press("Enter")
    assert response.value.request.method == "POST" and response.value.ok
    expect(panel.locator(":scope > [role=status]")).to_have_text(
        "Signed license accepted."
    )
    expect(upload).to_have_value("")
    return response.value.json()


def check_policy(desk, page, call):
    policy = page.locator("#administration .company-policy")
    policy.locator("summary").first.press("Enter")
    expect(policy).to_contain_text("Revision 0")
    policy.get_by_label("Blocked capabilities").fill("workspace.preview")
    policy.get_by_label("Require signoff for every role release").press("Space")
    review = policy.get_by_role("button", name="Review changes")
    review.press("Enter")
    expect(policy).to_contain_text("Require signoff for role releases.")
    expect(policy).to_contain_text("Blocked capabilities: add workspace.preview")
    back = policy.get_by_role("button", name="Back to draft")
    expect(back).to_be_focused()
    desk.record(page, "policy-review")
    back.press("Enter")
    expect(review).to_be_focused()
    assert call("enterprise/policy")["revision"] == 0
    review.press("Enter")
    policy.get_by_role("button", name="Publish policy").press("Enter")
    expect(policy).to_contain_text("Published revision 1.")
    saved = call("enterprise/policy")
    assert saved["revision"] == 1 and saved["rules"]["require_release_signoff"]
    assert saved["rules"]["deny_capabilities"] == ["workspace.preview"]
    policy.locator("summary").first.press("Enter")
    return saved


def check_schedule(desk, page, call):
    panel = page.locator("#administration .supervision-reports")
    panel.locator("summary").press("Enter")
    expect(panel).to_contain_text("Create a schedule")
    expect(panel.get_by_label("Report scope")).to_have_value("company")
    delivery = panel.get_by_role("combobox", name="Delivery", exact=True)
    expect(delivery).to_have_value("")
    panel.get_by_label("Awaiting approval").fill("1")
    panel.get_by_role("button", name="Review schedule").press("Enter")
    preview = panel.locator(".report-review")
    expect(preview).to_contain_text("Review schedule for Entire company")
    expect(preview).to_contain_text("Work Desk only")
    expect(preview).to_contain_text("Awaiting approval: 1")
    desk.record(page, "schedule-review")
    preview.get_by_role("button", name="Save schedule").press("Enter")
    expect(panel).to_contain_text("Schedule saved.")
    expect(panel).to_contain_text("Active schedule")
    rule = call("enterprise/supervision/reports/company")["rule"]
    assert rule["enabled"] and rule["approvals"] == 1 and rule["destination"] is None
    panel.locator("summary").press("Enter")
    return rule["revision"]


def check_dashboard(desk, page, name, state):
    panel = page.locator("#administration")
    panel.get_by_text("Workforce supervision", exact=True).press("Enter")
    expect(panel.locator(".workforce li")).to_have_count(3)
    expect(panel.locator(".totals strong")).to_have_text(["3", "1", "1", "0", "0", "0"])
    panel.get_by_label("Needs attention").press("Space")
    expect(panel.locator(".workforce li")).to_have_count(1)
    expect(panel.locator(".workforce")).to_contain_text(name)
    expect(panel.locator(".workforce")).to_contain_text("1 awaiting approval")
    desk.record(page, state)


def expect_refusal(call, status, path, body=None):
    try:
        call(path, body)
    except RequestFailure as error:
        assert error.status == status
    else:
        raise AssertionError(f"{path}: expected HTTP {status}")


def exercise_terms(desk, official, people, execute_fixture):
    args = desk.args
    with (
        database(args, fixture=True) as (env, token),
        serving(args.binary, env) as origin,
        desk.session(origin, token) as page,
    ):
        admin = Api(origin, token)

        def call(path, body=None):
            return admin.call(path, body, prefix="")

        site = SimpleNamespace(api=call)
        terms = Terms(site)
        reporting = call("local/activity")
        assert reporting["mode"] == "fixture" and reporting["day"] is None
        tokens, seat, _ = people(admin, token)
        panel = page.locator("#administration")
        state = panel.locator(".package-heading .badge")
        page.locator("[data-view=enterprise]").press("Enter")
        expect(state).to_have_text("unlicensed")
        initial = import_term(page, terms.term(1))
        assert initial["state"] == "active" and initial["effective"]["revision"] == 1
        expect(state).to_have_text("active")
        coverage = panel.get_by_role("region", name="Enterprise seat coverage")
        coverage.get_by_text("What counts as a seat?").press("Enter")
        expect(coverage).to_contain_text("3 replay")
        expect(coverage.locator("strong")).to_have_text("0")
        desk.record(page, "active")

        # Repeat the same four live account journeys before creating another
        # task to carry through the gap between two signed terms.
        desk.inventory(origin, tokens)
        desk.assignment(admin, env, tokens, seat)
        assert desk.routes == official["shared_routes"]
        checks = desk.checks[1:]
        start = official["checks"].index(checks[0])
        assert checks == official["checks"][start : start + len(checks)]
        saved = check_policy(desk, page, call)
        change = release_change(site)
        schedule = check_schedule(desk, page, call)
        task = call(
            "tasks",
            {
                "title": "Confirm December remittance",
                "seat_id": seat["id"],
                "input": {
                    "resource": "demo/billing/december",
                    "field": "status",
                    "value": "complete",
                    "expected_revision": 0,
                },
            },
        )["id"]
        execute_fixture(args.binary, env)
        proposal = call("tasks/" + task)["review"]
        assert proposal and proposal["digest"]
        check_dashboard(desk, page, seat["name"], "supervision")

        assert import_term(page, terms.term(2, end=12))["effective"]["revision"] == 2
        pending = import_term(page, terms.term(3, start=28))
        assert (
            pending["pending"]["revision"] == 3
            and pending["effective"]["revision"] == 2
        )
        expect(panel.locator(".periods")).to_contain_text("Pending renewal / Rev 3")
        check_dashboard(desk, page, seat["name"], "pending-renewal")
        expect(state).to_have_text("expired", timeout=20000)
        expect(panel).to_contain_text("Existing restrictions stay in effect.")
        expect(panel).to_contain_text("Ended / Rev 2")
        expect(
            panel.locator(".workforce, .company-policy, .supervision-reports")
        ).to_have_count(0)
        assert call(LICENSE)["state"] == "expired"
        expect_refusal(call, 402, "enterprise/supervision")
        expect_refusal(call, 402, "enterprise/supervision/reports/company")
        expect_refusal(
            call,
            402,
            "enterprise/policy",
            {
                "expected_revision": saved["revision"],
                "rules": {},
            },
        )
        expect_refusal(
            call,
            409,
            "seats/" + change["seat"] + "/role",
            {
                "expected_digest": change["expected_digest"],
                "digest": change["digest"],
            },
        )
        assert call("enterprise/policy") == saved
        assert call("local/activity")["revision"] == reporting["revision"]
        desk.record(page, "expired")

        with desk.session(origin, tokens["reviewer"]) as reviewer:
            expect(reviewer.locator("[data-view=enterprise]")).to_have_count(0)
            reviewer.get_by_role(
                "button", name="Confirm December remittance", exact=True
            ).press("Enter")
            card = reviewer.locator(".approval-card")
            expect(card).to_contain_text(proposal["effect"]["target"]["resource"])
            expect(
                card.get_by_role("button", name="Approve this action")
            ).to_be_enabled()
            assert call("tasks/" + task)["review"]["digest"] == proposal["digest"]
            assert call(LICENSE)["state"] == "expired"
            desk.record(reviewer, "expired-local-review")
        expect(state).to_have_text("active", timeout=26000)
        renewed = call(LICENSE)
        assert renewed["effective"]["revision"] == 3 and renewed["pending"] is None
        expect(panel.locator(".periods")).to_contain_text("Current period / Rev 3")
        assert call("enterprise/policy") == saved
        assert (
            call("enterprise/supervision/reports/company")["rule"]["revision"]
            == schedule
        )
        check_dashboard(desk, page, seat["name"], "renewed")
        assert call("tasks/" + task)["review"]["digest"] == proposal["digest"]
        current = call("local/activity")
        for field in ("revision", "day", "include_counts", "include_usage", "attempts"):
            assert current[field] == reporting[field]
        assert not desk.follow_up
        return {
            "test_verifier": KID,
            "checks": desk.checks,
            "matching_active_views": len(checks),
            "terms": [
                "unlicensed",
                "active",
                "active_with_renewal",
                "expired",
                "active",
            ],
            "held_task": "awaiting approval",
        }
