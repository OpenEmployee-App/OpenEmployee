"""Review one local group requester route using the compiled desk and API."""

import argparse
import time
from pathlib import Path
from uuid import UUID, uuid4

from playwright.sync_api import expect, sync_playwright

from access_review_recovery import Desk, ROOT, database, fixture, https, sql
from quarantine_browser import button
from upgrade_review import Requester


def check(args):
    with (
        database(args, fixture=True) as (env, token),
        https(args, env) as (_, peer, origin, _),
        sync_playwright() as pw,
    ):
        site = Desk(args, env, peer, token)
        if args.repeats:
            from installed_recovery import Terms

            term = Terms(site).term(1, end=31 * 86400)
        else:
            org = site.api("enterprise/license")["organization_id"]
            term = {"key": fixture(org)}
        assert site.api("enterprise/license", term)["state"] == "active"
        first, second, *_ = site.api("seats")["items"]
        holder, reviewer = site.person("Quinn Grant"), site.person("Taylor Lee")
        group = str(uuid4())
        site.api(
            "local/groups/" + group,
            {
                "expected_revision": 0,
                "enabled": True,
                "label": "Seasonal support",
                "members": [holder],
                "requester_seats": [first["id"], second["id"]],
            },
            method="PUT",
        )
        site.api(
            "local/roles/" + str(uuid4()),
            {
                "expected_revision": 0,
                "enabled": True,
                "label": "Coordinator",
                "people": [holder],
                "permissions": ["create_teams"],
                "groups": [],
            },
            method="PUT",
        )
        task = {"seat_id": first["id"], "title": "Prepare a receipt", "input": {}}
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-gpu",
                "--disable-background-networking",
                "--no-proxy-server",
                "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
            ],
        )
        expect.set_options(timeout=15000)
        namesake = site.person("Taylor Lee")
        if args.roles:
            role = str(uuid4())
            site.api(
                "local/groups/" + group,
                {
                    "expected_revision": 1,
                    "enabled": True,
                    "label": "Seasonal support",
                    "members": [holder, namesake],
                    "requester_seats": [first["id"], second["id"]],
                },
                method="PUT",
            )
            site.api(
                "local/roles/" + role,
                {
                    "expected_revision": 0,
                    "enabled": True,
                    "label": "Staff administration",
                    "people": [namesake],
                    "permissions": ["create_employees", "view_usage"],
                    "groups": [group],
                },
                method="PUT",
            )
        worker = Requester(site, browser, holder, origin=origin, local_tls=True)
        prior = worker.request("tasks", task, status=202)["id"]
        other = Requester(site, browser, namesake, origin=origin, local_tls=True)
        reader = Requester(site, browser, reviewer, origin=origin, local_tls=True).page
        reader.locator("#leave").click()
        expect(reader.locator("#passkey-login")).to_be_visible()
        owner = browser.new_page(ignore_https_errors=True, reduced_motion="reduce")
        owner.route(
            "**/*",
            lambda r: r.continue_()
            if r.request.url.startswith(origin + "/")
            else r.abort(),
        )
        failures = []
        for page in (reader, owner, worker.page, other.page):
            page.on("pageerror", lambda _: failures.append("page error"))

        def verify_layout(page, view, name):
            for width in (1360, 375, 320):
                page.set_viewport_size({"width": width, "height": 860})
                assert page.evaluate(
                    "document.documentElement.scrollWidth <= innerWidth"
                ), (name, width)
                assert view.evaluate("el => el.scrollWidth <= el.clientWidth + 1"), (
                    name,
                    width,
                )
                if args.screens:
                    view.screenshot(path=args.screens / f"{name}-{width}.png")
            page.set_viewport_size({"width": 1360, "height": 860})

        owner.goto(origin)
        owner.locator("#token").fill(token)
        owner.locator("#enter").press("Enter")
        button(owner, "Enterprise").click()
        owner.get_by_text("Access reviews", exact=True).press("Enter")
        panel = owner.locator(".access-review")
        expect(panel.get_by_label("Employee and role")).to_be_visible()
        if args.roles:
            from group_role_browser import review

            review(
                panel,
                reader,
                worker,
                other,
                group,
                role,
                holder,
                namesake,
                reviewer,
                verify_layout,
                task,
                prior,
            )
            assert not failures
            browser.close()
            return
        button(panel, "Group requests").press("Enter")
        route = panel.get_by_label("Group and AI employee")
        route.select_option(value=group + "/" + first["id"])
        picker = panel.get_by_role("combobox", name="Reviewer", exact=True)
        expect(picker.locator(f'option[value="{holder}"]')).to_have_count(0)
        for candidate in (reviewer, namesake):
            expect(picker.locator(f'option[value="{candidate}"]')).to_contain_text(
                candidate
            )
        picker.select_option(value=reviewer)
        panel.get_by_label("Why review this access?").fill("End of seasonal coverage")
        panel.get_by_label("Request reference").fill("OPS-314")
        expect(panel).to_contain_text("1 member can send new tasks")
        expect(button(panel, "Suspend now")).to_have_count(0)
        if args.campaign:
            button(panel, "Review multiple routes").press("Enter")
            if not args.repeats:
                panel.get_by_label("Start campaign").select_option(value="1")
            frequency = panel.get_by_label("Repeat campaign")
            expect(frequency).to_have_value("0")
            expect(panel.get_by_label("Total cycles")).to_be_hidden()
            panel.get_by_label("In-app reminder").select_option(value="-1")
            button(panel, "Add route").press("Enter")
            expect(button(panel, "Check campaign")).to_be_disabled()
            route.select_option(value=group + "/" + second["id"])
            picker.select_option(value=namesake)
            panel.get_by_label("Review within (hours)").fill("12")
            panel.get_by_label("In-app reminder").select_option(value="0")
            button(panel, "Add route").press("Enter")
            expect(panel).to_contain_text("2 of 25 routes selected")
            if args.repeats:
                frequency.select_option(value="90")
                button(panel, "Check campaign").press("Enter")
                expect(panel).to_contain_text("before the current Enterprise term ends")
                expect(panel.get_by_role("dialog")).to_have_count(0)
                frequency.select_option(value="7")
                panel.get_by_label("Total cycles").fill("3")
                expect(panel).not_to_contain_text(
                    "before the current Enterprise term ends"
                )
            verify_layout(owner, panel, "campaign")
            button(panel, "Check campaign").press("Enter")
        else:
            verify_layout(owner, panel, "request")
            button(panel, "Check request").press("Enter")
        dialog = panel.get_by_role("dialog")
        expect(button(dialog, "Back")).to_be_focused()
        expect(dialog).to_contain_text(first["name"])
        expect(dialog).to_contain_text(reviewer)
        if args.campaign:
            expect(dialog).to_contain_text(namesake)
            expect(dialog).to_contain_text(second["name"])
            expect(dialog).to_contain_text("12 hours")
            expect(dialog).to_contain_text("When review opens")
            if args.repeats:
                expect(dialog).to_contain_text("Weekly / 3 cycles. Last start:")
            verify_layout(owner, dialog, "schedule")
            button(dialog, "Request campaign").press("Enter")
            expect(panel).to_contain_text("Campaign requested.")
            button(panel, "View campaign").first.press("Enter")
            if args.repeats:
                expect(panel).to_contain_text("Cycle 2 / Scheduled")
            else:
                expect(panel.get_by_text("Scheduled", exact=True)).to_have_count(2)
                assert other.request("enterprise/access-reviews/mine")["items"] == []
                # Check the real one-minute boundary in the one-time fixture.
                expect(panel).to_contain_text(
                    "A review or access period changed", timeout=75000
                )
                button(panel, "Refresh reviews").click()
            expect(panel).to_contain_text("Due soon")
            (offer,) = other.request("enterprise/access-reviews/mine")["items"]
            assert offer["seat_id"] == second["id"] and not offer["reminder_due"]
        else:
            expect(dialog).not_to_contain_text(namesake)
            dialog.get_by_text("Grant details", exact=True).press("Enter")
            expect(dialog).to_contain_text(first["id"])
            button(dialog, "Request review").press("Enter")
            expect(panel).to_contain_text("Review requested.")
            assert other.request("enterprise/access-reviews/mine")["items"] == []
        reader.locator("#passkey-login").click()
        button(reader, "Access reviews").click()
        offers = reader.locator(".access-review")
        expect(offers).to_contain_text("Seasonal support")
        expect(offers).not_to_contain_text("Quinn Grant")
        if args.campaign:
            expect(offers).to_contain_text("One review is due soon.")
            button(offers, "Due soon").click()
            expect(offers.get_by_role("article")).to_have_count(1)
            expect(offers).not_to_contain_text(second["name"])
        expect(button(offers, "Set time limit")).to_have_count(0)
        verify_layout(reader, offers, "offer")
        if args.repeats:
            button(offers, "Keep request access").press("Enter")
            decision = offers.get_by_role("dialog")
            decision.get_by_label("Decision reference").fill("KEEP-1")
            button(decision, "Keep request access").press("Enter")
            expect(offers).to_contain_text("No reviews due soon.")
            other.request(
                "enterprise/access-reviews/group-requests/" + offer["id"] + "/decision",
                {"decision": "keep", "reference": "KEEP-2"},
                204,
            )
            series = UUID(offer["campaign_id"])
            # Only the disposable database's next scheduled window moves.
            # Neither API replica is asked to advance the schedule directly.
            sql(
                args,
                env,
                f"""UPDATE oe_group_review_cycles SET scheduled_for=now()-interval '10 minutes',
              deadline=now()+interval '11 hours 50 minutes'
              WHERE series_id='{series}' AND cycle_no=2""",
            )
            timeout = time.monotonic() + 45
            while (
                sql(args, env, "SELECT count(*) FROM oe_group_request_reviews") != "4"
            ):
                assert time.monotonic() < timeout, "The second group cycle did not open"
                time.sleep(0.5)
            button(offers, "Refresh reviews").press("Enter")
            expect(offers.get_by_role("article")).to_have_count(1)
            expect(offers).to_contain_text("One review is due soon.")
            (new_offer,) = other.request("enterprise/access-reviews/mine")["items"]
            assert new_offer["id"] != offer["id"] and not new_offer["reminder_due"]
            button(panel, "Refresh reviews").press("Enter")
            button(panel, "View cycle 2").press("Enter")
            expect(panel).to_contain_text("Cycle 2 / Viewing")
            verify_layout(owner, panel, "later")
            button(panel, "Stop repeats").press("Enter")
            stop = panel.get_by_role("dialog")
            expect(stop.get_by_label("Decision reference")).to_be_focused()
            stop.get_by_label("Decision reference").fill("END-3")
            button(stop, "Stop repeats").press("Enter")
            expect(panel).to_contain_text("Cycle 3 / Stopped by owner")
            expect(panel).to_contain_text("END-3")
            button(panel, "View cycle 1").press("Enter")
            expect(panel).to_contain_text("2 decided, 0 outstanding")
            button(panel, "View cycle 2").press("Enter")
            expect(panel).to_contain_text("0 decided, 2 outstanding")
            print(
                "PASS: simulated second cycle opened once, individual reminders, earlier decisions and owner stop."
            )
        button(offers, "Remove request access").press("Enter")
        confirm = offers.get_by_role("dialog")
        expect(confirm).to_contain_text("Separate grants still apply")
        evidence = confirm.get_by_label("Decision reference")
        expect(evidence).to_be_focused()
        evidence.fill("OPS-315")
        verify_layout(reader, confirm, "remove")
        confirm.get_by_text("Grant details", exact=True).press("Enter")
        expect(confirm).to_contain_text(group)
        expect(confirm).to_contain_text(first["id"])
        expect(confirm).not_to_contain_text(second["id"])
        button(confirm, "Remove request access").press("Enter")
        expect(offers).to_contain_text(
            "No reviews due soon." if args.campaign else "No decisions waiting."
        )
        button(panel, "Refresh reviews").press("Enter")
        expect(panel).to_contain_text("OPS-315")
        expect(panel).to_contain_text("Removed")
        if args.campaign:
            button(panel, "Withdraw remaining").click()
            withdrawal = panel.get_by_role("dialog")
            expect(withdrawal).to_contain_text(second["name"])
            expect(withdrawal).not_to_contain_text(first["name"])
            withdrawal.get_by_label("Decision reference").fill("OPS-316")
            button(withdrawal, "Withdraw remaining").press("Enter")
            expect(panel).to_contain_text("Outstanding reviews withdrawn.")
            expect(panel).to_contain_text("1 decided, 0 outstanding")
            assert other.request("enterprise/access-reviews/mine")["items"] == []
            if not args.repeats:
                print(
                    "PASS: one real minute, separate assignments, one reminder, one removal and withdrawal of the other route."
                )
        worker.request("tasks", dict(task, title="Should be refused"), status=403)
        assert worker.request("tasks/" + prior)["task"]["id"] == prior
        worker.request("tasks", dict(task, seat_id=second["id"]), status=202)
        worker.request("teams", {"label": "Independent role"})
        assert not failures
        browser.close()
        print(
            "PASS: group request and personal passkey decision at 1360, 375, 320 px; single-route removal, second route and independent role retained."
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--browser", type=Path, required=True)
    parser.add_argument("--postgres", required=True)
    database_mode = parser.add_mutually_exclusive_group(required=True)
    database_mode.add_argument("--port", type=int)
    database_mode.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--screens", type=Path)
    parser.add_argument(
        "--roles",
        action="store_true",
        help="Check a group administrative role while preserving task requests and direct permissions.",
    )
    parser.add_argument(
        "--campaign",
        action="store_true",
        help="Wait one real minute for a two-reviewer campaign.",
    )
    parser.add_argument(
        "--repeats",
        action="store_true",
        help="Exercise two replicas with the installed-recovery test verifier and a simulated second window.",
    )
    opts = parser.parse_args()
    opts.campaign = opts.campaign or opts.repeats
    if opts.campaign and opts.roles:
        parser.error("Run administrative roles separately from requester campaigns.")
    if not __debug__ or any(
        path and path.resolve().is_relative_to(ROOT)
        for path in [opts.screens, opts.directory]
    ):
        parser.error(
            "Use private storage outside the checkout and run without optimization."
        )
    if opts.screens:
        opts.screens.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(opts)
