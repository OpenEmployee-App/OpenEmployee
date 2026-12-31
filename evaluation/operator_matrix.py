"""Exercise the same operator journeys in two compiled editions. See OPERATOR_MATRIX.md."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, publish, serving
from fixture_browser import Desk as FixtureDesk, ROOT, WIDTHS, tab_to
from operator_targets import paired_targets
from task_lanes import seed as seed_backlog
from usage_desk import seed as seed_usage

SHARED = {"desk", "review", "commitments", "people", "rounds", "knowledge"}
REVIEW = SHARED | {"pulls", "studio"}
MANAGE = REVIEW | {"handoffs", "workers", "tools", "local"}
ROUTES = {
    "requester": SHARED,
    "reviewer": REVIEW,
    "owner": MANAGE,
    "admin": MANAGE | {"company"},
}
TITLE = "Confirm the invoice date for " + "Northwind" * 10
NOTE = "Check the August remittance and confirm when the invoice was issued."


def execute_fixture(binary, env):
    subprocess.run(
        [binary, "fixture-executor", "--once"],
        env=env,
        stdout=subprocess.DEVNULL,
        check=True,
        timeout=60,
    )


def clean_revision():
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()

    paths = [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates",
        "fixtures",
        "schemas",
        "enterprise",
    ]
    if git("status", "--porcelain", "--untracked-files=all", "--", *paths):
        raise RuntimeError("Build both editions from one clean application revision.")
    return git("rev-parse", "HEAD")


def build(edition, target, *, env=None):
    project = (
        ["-p", "openemployee"]
        if edition == "core"
        else ["--manifest-path", "enterprise/Cargo.toml"]
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--offline",
            "--target-dir",
            target,
            "--bin",
            "openemployee",
            *project,
        ],
        cwd=ROOT,
        check=True,
        env=env,
    )
    return target / "debug/openemployee"


def fingerprint(binary):
    with binary.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


class Desk(FixtureDesk):
    def first_use(self):
        with (
            database(self.args) as (env, token),
            serving(self.args.binary, env) as origin,
            self.session(origin, token) as page,
        ):
            admin = Api(origin, token)
            license_state = admin.call("enterprise/license", prefix="", missing_ok=True)
            if self.edition == "official":
                assert license_state["state"] == "unlicensed"
                assert not license_state["effective"] and not license_state["pending"]
            else:
                assert license_state is None
            loc = page.locator
            expect(loc("#tasks")).to_contain_text("No tasks yet")
            expect(loc("#new-task")).to_be_hidden()
            self.record(page, "bootstrap-empty")
            loc("#tasks").get_by_role("button", name="View AI employees").press("Enter")
            expect(loc("#seats")).to_contain_text("No AI employees listed")
            loc("#add-worker").press("Enter")
            dialog = loc("#worker-setup")
            expect(dialog).to_contain_text("Create a team first")
            self.record(page, "bootstrap-setup")
            dialog.get_by_role("button", name="Administration").press("Enter")
            area = loc("#local-admin")
            area.get_by_role("button", name="Operator tools", exact=True).press("Enter")
            expect(area).to_contain_text("Model rates")
            area.get_by_label("Team name", exact=True).fill("Service operations")
            with page.expect_response("**/api/v1/teams") as created:
                area.get_by_role("button", name="Create team", exact=True).click()
            assert created.value.ok
            teams = admin.call("usage/scopes", prefix="")["teams"]
            assert [team["label"] for team in teams] == ["Service operations"]
            self.record(page, "bootstrap-team")
            if self.edition == "official":
                loc("[data-view=enterprise]").press("Enter")
                expect(loc("#administration")).to_contain_text(
                    "Community remains available"
                )
                expect(loc("#administration .badge")).to_have_text("unlicensed")
                loc("#administration").get_by_role(
                    "button", name="Refresh license"
                ).press("Enter")
                expect(loc("#administration > [role=status]")).to_have_text(
                    "License refreshed."
                )
                self.record(page, "unlicensed")

    def inventory(self, origin, tokens):
        for role, token in tokens.items():
            with self.session(origin, token) as page:
                loc = page.locator
                expect(loc("#tasks")).to_contain_text("No tasks yet")
                expected = ROUTES[role]
                if role == "admin" and self.edition == "official":
                    expected = expected | {"enterprise"}
                links = loc("#desk-views [data-view]")
                expect(links).to_have_count(len(expected))
                routes = links.evaluate_all("items => items.map(e => e.dataset.view)")
                assert set(routes) == expected, (role, routes)
                self.routes[role] = sorted(set(routes) - {"enterprise"})
                assert loc("#new-task").is_visible() == (role in ("requester", "admin"))
                self.record(page, role + "-empty")
                loc("[data-view=people]").click()
                expect(loc("#directory-heading")).to_be_visible()
                expect(loc(".person-card")).to_have_count(3)
                expect(loc("#add-worker")).to_be_visible(
                    visible=role in ("owner", "admin")
                )
                expected_controls = {
                    "admin": 3,
                    "owner": 1,
                    "reviewer": 1,
                    "requester": 0,
                }
                expect(loc(".employee-manage")).to_have_count(expected_controls[role])
                self.record(page, role + "-directory")
                loc("#leave").click()
                expect(loc("#token")).to_be_visible()
                expect(loc("#desk-views")).to_be_empty()
                expect(loc("#tasks")).to_be_empty()
                expect(loc("#account-name")).to_be_empty()
                self.record(page, role + "-signed-out")

    def assignment(self, admin, env, tokens, seat):
        origin = admin.url
        with self.session(origin, tokens["requester"]) as page:
            loc = page.locator
            page.set_viewport_size({"width": 320, "height": 740})
            expect(loc("#rail")).to_have_attribute("inert", "")
            tab_to(page, loc("#new-task"))
            page.keyboard.press("Enter")
            expect(loc("#title")).to_be_focused()
            page.keyboard.type(TITLE)
            page.keyboard.press("Tab")
            expect(loc("#seat")).to_be_focused()
            expect(loc("#seat option")).to_have_count(2)
            page.keyboard.press("ArrowDown")
            expect(loc("#seat")).to_have_value(seat["id"])
            tab_to(page, loc("#task-instructions"))
            page.keyboard.type(NOTE)
            tab_to(page, loc("#send"))
            with page.expect_response("**/api/v1/tasks") as response:
                page.keyboard.press("Enter")
            assert response.value.ok
            saved = response.value.json()
            assert saved["seat_id"] == seat["id"] and saved["title"] == TITLE
            path = "tasks/" + saved["id"]
            expect(loc("#detail h3")).to_have_text(TITLE)
            expect(loc("#detail-meta")).to_contain_text(seat["name"])
            expect(loc("#detail-state")).to_have_text("Queued")
            expect(loc(".task-instructions")).to_contain_text(NOTE)
            self.record(page, "requester-assigned")
            execute_fixture(self.args.binary, env)
            loc("#refresh-detail").click()
            expect(loc(".task-summary .task-next")).to_contain_text(
                "authorized reviewer"
            )
            expect(
                loc(".approval-card,.task-management,.learning-history")
            ).to_have_count(0)
            proposal = admin.call(path, prefix="")["review"]
            resource = proposal["effect"]["target"]["resource"]
            expect(loc("#detail")).not_to_contain_text(resource)
            self.record(page, "requester-waiting")
            page.keyboard.press("Escape")
            expect(loc("#task-dialog")).to_be_hidden()

        with self.session(origin, tokens["reviewer"]) as page:
            loc = page.locator
            page.set_viewport_size({"width": 375, "height": 800})
            row = loc("#tasks .task-row")
            expect(row).to_have_count(1)
            expect(row).to_have_accessible_name(TITLE)
            expect(row).to_have_accessible_description(
                re.compile(r"Approval needed.*" + re.escape(seat["name"]))
            )
            tab_to(page, row)
            page.keyboard.press("Enter")
            expect(loc("#detail h3")).to_be_focused()
            card = loc(".approval-card")
            expect(card).to_contain_text(resource)
            self.record(page, "reviewer-approval")
            approve = card.get_by_role("button", name="Approve this action")
            tab_to(page, approve)
            with page.expect_response("**/proposals/*/approve") as response:
                page.keyboard.press("Enter")
            assert response.value.ok
            assert response.value.request.post_data_json == {
                "digest": proposal["digest"]
            }
            expect(loc("#detail-notice")).to_have_text("Approval recorded.")
            execute_fixture(self.args.binary, env)
            loc("#refresh-detail").click()
            expect(loc("#detail")).to_contain_text("Verified receipt")
            verified = admin.call(path, prefix="")
            assert verified["task"]["state"] == "done"
            (receipt,) = verified["receipts"]
            assert (
                receipt["verified"]
                and receipt["evidence"]["source"] == "fixture-readback"
            )
            self.record(page, "reviewer-receipt")
            history = loc(".learning-history")
            history.locator(":scope > summary").click()
            expect(history.locator(".method-policy")).to_be_visible()
            expect(
                history.get_by_role("button", name="Change method approval")
            ).to_have_count(0)
            self.record(page, "reviewer-learning")

    def dense(self, origin, tokens):
        for role, key in tokens.items():
            with self.session(origin, key) as page:
                loc = page.locator
                rows = loc("#tasks .task-row")
                if role == "requester":
                    expect(rows).to_have_count(1)
                    expect(rows).to_have_accessible_name(TITLE)
                    expect(loc("#view-commitments")).to_be_hidden()
                    expect(loc("#tasks")).not_to_contain_text("Archive statement")
                else:
                    expect(rows).to_have_count(25)
                    expect(loc("#view-commitments")).to_contain_text("Overdue")
                    expect(loc("#view-commitments time")).to_be_visible()
                    if role != "admin":
                        expect(loc("#tasks")).not_to_contain_text("laptop delivery")
                self.record(page, role + "-after-work")
                if role == "requester":
                    continue
                page.set_viewport_size({"width": 320, "height": 740})
                loc("[data-layout=board]").click()
                picker = page.get_by_label("Board column", exact=True)
                picker.select_option("review")
                expect(loc(".lane:visible")).to_have_count(1)
                cards = loc("[data-lane=review] .task-card:visible")
                expect(cards).to_have_count(3 if role == "admin" else 2)
                card = cards.first
                caption = card.get_attribute("aria-label")
                card.click()
                expect(loc("#detail h3")).to_have_text(caption)
                expect(loc(".approval-card")).to_have_count(0)
                page.keyboard.press("Escape")
                expect(card).to_be_focused()
                self.record(page, role + "-review-column")

    def recovery(self, admin, tokens, seat, requester):
        with self.session(admin.url, tokens["requester"]) as page:
            loc = page.locator
            page.set_viewport_size({"width": 320, "height": 740})
            page.context.set_offline(True)
            page.wait_for_function("!navigator.onLine")
            loc("#task-tabs [data-filter=done]").click()
            expect(loc(".task-table .empty-state")).to_contain_text("offline")
            expect(loc("#tasks .task-row")).to_have_count(0)
            expect(loc("#task-tabs button span")).to_have_text([""] * 6)
            self.record(page, "requester-offline")
            page.context.set_offline(False)
            page.wait_for_function("navigator.onLine")
            loc(".task-table").get_by_role("button", name="Try again").click()
            expect(loc("#tasks .task-row")).to_have_accessible_name(TITLE)
            self.record(page, "requester-reconnected")

            loc("#new-task").click()
            loc("#title").fill("Check a revised statement")
            loc("#seat").select_option(seat["id"])
            admin.call(
                f"seats/{seat['id']}/requesters",
                {
                    "allowed": False,
                    "employee_id": requester,
                },
                prefix="",
            )
            with page.expect_response("**/api/v1/tasks") as denied:
                loc("#send").click()
            assert denied.value.status in (403, 404)
            expect(loc("#assignment-error")).not_to_be_empty()
            assert (
                Api(admin.url, tokens["requester"]).call("task-board", prefix="")[
                    "counts"
                ]["all"]
                == 1
            )
            self.record(page, "requester-grant-removed")
            page.keyboard.press("Escape")
            loc("#menu").click()
            loc("[data-view=people]").click()
            with page.expect_response("**/api/v1/seats"):
                loc("#refresh-people").click()
            expect(loc("#new-task")).to_be_hidden()
            expect(loc("#seat option")).to_have_count(1)
            self.record(page, "requester-no-grant")

    def spend(self):
        with (
            database(self.args) as (env, token),
            serving(self.args.binary, env) as origin,
        ):
            owner = seed_usage(self.args, env, Api(origin, token))
            for role, scope, key, count in (
                ("owner", "workers", owner, 31),
                ("admin", "company", token, 62),
            ):
                with self.session(origin, key) as page:
                    area = page.locator("#usage")
                    if role == "owner":
                        page.locator("#tasks .task-row").click()
                        history = page.locator(".learning-history")
                        history.locator(":scope > summary").click()
                        expect(
                            history.get_by_role("button", name="Change method approval")
                        ).to_be_visible()
                        self.record(page, "owner-learning")
                        page.keyboard.press("Escape")
                    page.locator(f"[data-view={scope}]").click()
                    expect(area.locator(".usage-stat strong").nth(2)).to_have_text(
                        str(count)
                    )
                    expect(area.locator(".usage-amount")).to_have_text(
                        "$2.50" if role == "owner" else "$3.00"
                    )
                    self.record(page, role + "-spend")
                    if role == "owner":
                        expect(area).not_to_contain_text("Other team")
                        expect(
                            area.get_by_role("button", name="Budget", exact=True)
                        ).to_have_count(0)
                        area.get_by_role("button", name="View Payment checks").click()
                        expect(area.locator(".usage-amount")).to_have_text("$0.50")
                        expect(area.locator(".usage-budget")).to_contain_text(
                            "Priority 80+"
                        )
                        self.record(page, "owner-employee-budget")
                    else:
                        expect(
                            area.get_by_role("button", name="Edit company limit")
                        ).to_be_visible()
                    page.set_viewport_size({"width": 375, "height": 800})
                    area.locator("#usage-by-purpose").click()
                    expect(
                        area.get_by_role("table", name="Usage by purpose")
                    ).to_contain_text("Document review")
                    area.locator("#metric-tokens").press("Enter")
                    expect(area.locator(".usage-pace")).to_have_count(0)
                    self.record(page, role + "-tokens")

    def knowledge(self, admin, token, requester):
        name = "Service desk instructions"
        subject = "Check the mailbox before escalation"
        collection, revision = admin.create_collection(name, requester)
        publish(
            admin,
            collection,
            {
                "id": "escalations",
                "title": subject,
                "text": "Confirm the driftwood reference at intake.",
            },
            0,
        )
        with self.session(admin.url, token) as page:
            loc = page.locator
            loc("[data-view=knowledge]").click()
            search = page.get_by_label("Search company knowledge", exact=True)
            search.fill("driftwood")
            search.press("Enter")
            expect(loc(".knowledge-hit")).to_contain_text(subject)
            self.record(page, "source-match")
            check_source = page.get_by_role("button", name="Check source", exact=True)
            check_source.click()
            expect(loc(".knowledge-proof blockquote")).to_contain_text("driftwood")
            self.record(page, "source-proof")
            page.get_by_role("button", name="Close source", exact=True).click()
            expect(check_source).to_be_focused()
            admin.call(
                f"collections/{collection}/members/{requester}?revision={revision}",
                method="DELETE",
            )
            with page.expect_response("**/knowledge/citations/*") as denied:
                page.keyboard.press("Enter")
            assert denied.value.status == 404
            expect(loc("#knowledge .notice.error").first).to_be_visible()
            expect(loc(".knowledge-proof blockquote")).to_have_count(0)
            expect(page.get_by_role("button", name="Prepare assignment")).to_have_count(
                0
            )
            previous = loc("#knowledge").text_content()
            if (
                loc(".knowledge-hit").count()
                or subject in previous
                or "Confirm the driftwood" in previous
            ):
                self.follow_up.append(
                    "Prior search evidence retained after denied citation read"
                )
            self.record(page, "source-revoked")
            with page.expect_response("**/knowledge/search") as repeated:
                search.press("Enter")
            assert repeated.value.ok and repeated.value.json() == []
            expect(loc(".knowledge-hit")).to_have_count(0)
            expect(loc("#knowledge")).not_to_contain_text(subject)
            self.record(page, "source-rechecked")


def people(admin, token):
    def api(path, body=None):
        return admin.call(path, body, prefix="")

    seat = next(s for s in api("seats")["items"] if s["role"] == "billing")
    team = next(t for t in api("usage/scopes")["teams"] if t["label"] == seat["name"])
    tokens = {"admin": token}
    for role in ("owner", "reviewer", "requester"):
        person = api("employees", {"label": "Service " + role})["id"]
        if role == "requester":
            api(
                f"seats/{seat['id']}/requesters",
                {"allowed": True, "employee_id": person},
            )
        else:
            api(f"teams/{team['id']}/members", {"role": role, "employee_id": person})
        tokens[role] = api(f"employees/{person}/session", {})["token"]
    return tokens, seat, person


def exercise(args, browser, edition):
    desk = Desk(args, browser, edition)
    desk.first_use()
    with (
        database(args, fixture=True) as (env, token),
        serving(args.binary, env) as origin,
    ):
        admin = Api(origin, token)
        tokens, seat, requester = people(admin, token)
        desk.inventory(origin, tokens)
        desk.assignment(admin, env, tokens, seat)
        seed_backlog(args, env)
        desk.dense(origin, tokens)
        desk.recovery(admin, tokens, seat, requester)
        desk.knowledge(admin, tokens["requester"], requester)
    desk.spend()
    return {
        "shared_routes": desk.routes,
        "checks": desk.checks,
        "follow_up": desk.follow_up,
    }


def run(args):
    revision = clean_revision()
    args.directory.mkdir(parents=True, mode=0o700, exist_ok=False)
    results = {}
    expect.set_options(timeout=8000)
    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--no-proxy-server",
                "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
            ],
        )
        try:
            for edition, target in (
                ("core", args.core_target),
                ("official", args.official_target),
            ):
                signed = edition == "official" and args.test_entitlements
                if signed:
                    from operator_terms import exercise_terms, fixture_environment
                args.binary = build(
                    edition, target, env=fixture_environment() if signed else None
                )
                before = fingerprint(args.binary)
                result = exercise(args, browser, edition)
                if signed:
                    result["entitlements"] = exercise_terms(
                        Desk(args, browser, "official", label="signed"),
                        result,
                        people,
                        execute_fixture,
                    )
                assert clean_revision() == revision and before == fingerprint(
                    args.binary
                )
                results[edition] = {"binary_sha256": before, **result}
        finally:
            browser.close()
    core, official = results.values()
    assert core["binary_sha256"] != official["binary_sha256"]
    assert core["shared_routes"] == official["shared_routes"]
    assert core["follow_up"] == official["follow_up"]
    assert core["checks"] == [
        state for state in official["checks"] if state != "unlicensed"
    ]
    report = {
        "revision": revision,
        "widths": WIDTHS,
        "browser": browser.version,
        "driver_sha256": {
            name: fingerprint(Path(__file__).with_name(name))
            for name in ["operator_matrix.py", "operator_targets.py", "fixture_browser.py", "fixture_api.py"]
            + (["operator_terms.py"] if args.test_entitlements else [])
        },
        "results": results,
    }
    (args.directory / "matrix.json").write_text(json.dumps(report, indent=2) + "\n")
    print(
        f"MATCH: {len(core['checks'])} shared views on {revision}, plus official license status."
    )
    if args.test_entitlements:
        terms = official["entitlements"]
        print(
            f"Signed fixture: {terms['matching_active_views']} shared active views, "
            "policy, local reports, supervision, expiry and renewal."
        )
    for issue in core["follow_up"]:
        print("FOLLOW UP:", issue)
    if core["follow_up"]:
        raise SystemExit("Operator follow-up required; see matrix.json.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core-target", required=True, type=Path)
    parser.add_argument("--official-target", required=True, type=Path)
    parser.add_argument("--directory", required=True, type=Path)
    parser.add_argument("--postgres", required=True)
    parser.add_argument("--port", required=True, type=int)
    parser.add_argument("--browser", required=True)
    parser.add_argument("--screenshots", action="store_true")
    parser.add_argument(
        "--test-entitlements",
        action="store_true",
        help="Compile the official debug binary with a test-only public verifier and exercise expiry",
    )
    args = parser.parse_args()
    args.directory = args.directory.resolve()
    args.core_target, args.official_target = (
        args.core_target.resolve(),
        args.official_target.resolve(),
    )
    if (
        not __debug__
        or args.directory.is_relative_to(ROOT)
        or args.core_target == args.official_target
        or (args.test_entitlements and args.official_target.is_relative_to(ROOT))
    ):
        parser.error(
            "Run without optimization, with private output and two separate build targets."
        )
    with paired_targets(ROOT, args.core_target, args.official_target, args.test_entitlements):
        run(args)
