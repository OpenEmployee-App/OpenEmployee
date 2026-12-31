"""Verify invitation-only navigation in an isolated test-verifier build."""

import argparse
from pathlib import Path
import sys
from types import SimpleNamespace
from uuid import uuid4

from playwright.sync_api import expect, sync_playwright

from installed_recovery import LICENSE, Terms

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, database, serving
from operator_matrix import Desk
from shared_publication import check_publication


def exercise(args):
    args.directory.mkdir(parents=True, mode=0o700, exist_ok=False)
    if args.socket:
        from access_review_browser import database as socket_database

        isolated = socket_database(args)
    else:
        isolated = database(args, fixture=True)
    with (
        isolated as (env, token),
        serving(args.binary, env) as origin,
        sync_playwright() as pw,
    ):
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--no-proxy-server",
                "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
            ],
        )
        desk = Desk(args, browser, "official")
        admin = Api(origin, token)

        def call(path, body=None):
            return admin.call(path, body, prefix="")

        def person(label):
            key = call("employees", {"label": label})["id"]
            return key, call("employees/" + key + "/session", {})["token"]

        terms = Terms(SimpleNamespace(api=call))
        assert call(LICENSE, terms.term(1))["state"] == "active"
        team = call("usage/scopes")["teams"][0]["id"]
        teacher, invited = person("Visiting teacher")
        _, stranger = person("Unrelated requester")
        title = "Archive loan returns"
        brief = "Check each return with the library registrar."
        job = call(
            "onboarding",
            {
                "team_id": team,
                "brief": {
                    "title": title,
                    "inputs": [{"kind": "goal", "text": brief}],
                },
            },
        )
        path = "enterprise/interviews/" + job["id"]
        job = call(
            "onboarding/" + job["id"] + "/direct-answers",
            {
                "version": {"revision": job["revision"], "request_id": str(uuid4())},
                "answers": [
                    {
                        "topic": "responsibilities",
                        "answer": "Coordinate each loan return.",
                    },
                    {"topic": "outputs", "answer": "File the return slip."},
                    {"topic": "recurrence", "answer": "Check every weekday."},
                ],
            },
        )

        def edit(action, endpoint=path):
            revision = call(endpoint)["revision"]
            return call(
                endpoint,
                {"revision": revision, "request_id": str(uuid4()), "action": action},
            )

        def invite(endpoint=path):
            return edit(
                {
                    "kind": "invite",
                    "permission": "coauthor",
                    "participant": teacher,
                    "minutes": 1,
                },
                endpoint,
            )["invitation"]

        def visit(page):
            page.locator("[data-view=studio]").press("Enter")
            expect(
                page.locator(
                    "#interview-start, #onboarding, #role-editor, #handbooks, #qualification"
                ).filter(visible=True)
            ).to_have_count(0)
            shared = page.locator("#shared-interviews")
            shared.get_by_text("Shared role interviews", exact=True).press("Enter")
            expect(shared.locator(".shared-row")).to_have_count(1)
            shared.get_by_role("button", name="Open interview").press("Enter")
            expect(shared.locator("h3")).to_have_text(title)
            expect(shared).not_to_contain_text("Manage invitations")
            expect(shared).not_to_contain_text("Publish reviewed version")
            shared.get_by_text("Brief and evidence", exact=True).press("Enter")
            expect(shared.get_by_text(brief, exact=True)).to_be_visible()

        def closed(page):
            expect(page.locator("[data-view=studio]")).to_have_count(0)
            expect(page.locator("#inbox-heading")).to_be_visible()
            expect(page.locator("#shared-interviews")).not_to_contain_text(brief)
            expect(page.locator("#shared-interviews")).not_to_contain_text(title)

        def correct(page, answer, expected):
            shared = page.locator("#shared-interviews")
            shared.get_by_text("Decisions (3)", exact=True).press("Enter")
            box = shared.get_by_label("outputs", exact=True)
            box.fill(answer)
            page.once("dialog", lambda dialog: dialog.accept())
            with page.expect_response(
                lambda r: r.url.endswith("/" + path) and r.request.method == "POST"
            ) as result:
                box.locator("xpath=ancestor::form").get_by_role(
                    "button", name="Correct answer"
                ).press("Enter")
            assert result.value.status == expected
            if expected == 409:
                expect(shared).to_contain_text("Your change wasn't saved.")
                expect(shared.locator("textarea")).to_have_count(0)
                shared.get_by_role("button", name="Open latest version").press("Enter")
            expect(shared.locator("h3")).to_have_text(title)

        with desk.session(origin, token) as owner:
            owner.locator("[data-view=studio]").press("Enter")
            studio = owner.locator("#shared-interviews")
            studio.get_by_text("Shared role interviews", exact=True).press("Enter")
            studio.locator(".shared-row").filter(has_text=title).get_by_role(
                "button", name="Open interview"
            ).click()
            studio.get_by_text("Manage invitations", exact=True).press("Enter")
            studio.get_by_role("combobox", name="Permission", exact=True).select_option(
                "subject_expert"
            )
            visibility = studio.get_by_role("combobox", name="What they can see")
            expect(visibility).to_have_value("whole_interview")
            studio.get_by_label("Employee ID", exact=True).fill(teacher)
            add = studio.get_by_role("button", name="Invite employee")
            expect(add).to_be_disabled()
            expect(studio.get_by_role("checkbox", name="Authority")).to_have_count(0)
            studio.get_by_role("checkbox", name="Outputs").check()
            expect(add).to_be_enabled()
            desk.record(owner, "choose-topics")
            add.press("Enter")
            expect(studio).to_contain_text("Subject expert: outputs")
            with desk.session(origin, invited) as expert:
                visit(expert)
                form = expert.locator("#shared-interviews")
                expect(form).to_contain_text("You can edit: outputs")
                form.get_by_text("Decisions (3)", exact=True).press("Enter")
                expect(form.get_by_label("outputs", exact=True)).to_be_editable()
                for name in ("responsibilities", "recurrence"):
                    expect(form.get_by_label(name, exact=True)).not_to_be_editable()
                expect(form.get_by_role("button", name="Correct answer")).to_have_count(
                    1
                )
                desk.record(expert, "selected-topic")
                form.get_by_text("Decisions (3)", exact=True).press("Enter")
                correct(expert, "Check the return slip.", 200)
                job = call(path)
                assert (
                    job["workbook"]["decisions"]["outputs"]["answer"]
                    == "Check the return slip."
                )
                assert (
                    job["workbook"]["decisions"]["recurrence"]["answer"]
                    == "Check every weekday."
                )
                studio.get_by_role("button", name="Refresh version").press("Enter")
                studio.get_by_text("Manage invitations", exact=True).press("Enter")
                owner.once("dialog", lambda dialog: dialog.accept())
                studio.get_by_role("button", name="Revoke", exact=True).press("Enter")
                expect(studio).to_contain_text("revoked.")
                # Leave the full guest page open. A narrower replacement for
                # the same session must clear that stale view on refresh.
                studio.get_by_text("Manage invitations", exact=True).click()
                studio.get_by_role(
                    "combobox", name="Permission", exact=True
                ).select_option("subject_expert")
                visibility.select_option("selected_questions")
                studio.get_by_label("Employee ID", exact=True).fill(teacher)
                studio.get_by_role("checkbox", name="Outputs").check()
                expect(studio).to_contain_text(
                    "Only these questions and their confirmed answers are shared"
                )
                desk.record(owner, "question-only-invitation")
                add.click()
                expect(studio).to_contain_text("Selected questions only: outputs")
                expert.locator("[data-view=desk]").press("Enter")
                expert.locator("#refresh").press("Enter")
                expect(form).not_to_contain_text(title)
                expect(form).not_to_contain_text(brief)
                expert.locator("[data-view=studio]").press("Enter")
                with expert.expect_response(
                    lambda r: r.url.endswith("/" + path) and r.request.method == "GET"
                ) as opened:
                    form.get_by_role("button", name="Open interview").click()
                response = opened.value.json()
                assert (
                    response["visibility"] == "selected_questions"
                    and "workbook" not in response
                )
                assert "history" not in response and "review" not in response
                expect(form.locator("h3")).to_have_text("Selected questions only")
                for hidden in (
                    title,
                    brief,
                    "Check every weekday.",
                    "Coordinate each loan return.",
                    "Review history",
                    "Brief and evidence",
                    "Manage invitations",
                ):
                    assert hidden not in str(response)
                    expect(form).not_to_contain_text(hidden)
                expect(form.locator("textarea")).to_have_count(1)
                field = form.get_by_label("Answer for outputs")
                expect(field).to_have_value("Check the return slip.")
                field.fill("Record the checked return slip.")
                form.get_by_role("button", name="Update answer").press("Enter")
                expect(form).to_contain_text("corrected.")
                expect(field).to_have_value("Record the checked return slip.")
                desk.record(expert, "questions-only")
                job = call(path)
                assert (
                    job["workbook"]["decisions"]["outputs"]["answer"]
                    == "Record the checked return slip."
                )
                assert (
                    job["workbook"]["decisions"]["recurrence"]["answer"]
                    == "Check every weekday."
                )
                studio.get_by_role("button", name="Refresh version").press("Enter")
                studio.get_by_text("Manage invitations", exact=True).click()
                owner.once("dialog", lambda dialog: dialog.accept())
                studio.get_by_role("button", name="Revoke", exact=True).click()
                expect(studio).to_contain_text("revoked.")
                form.get_by_role("button", name="Refresh version").press("Enter")
                closed(expert)
            print(
                "Passed narrowed replacement, limited API response, selected question and private guest view."
            )
            print("Passed invitation, selected-topic correction and owner withdrawal.")
        with desk.session(origin, invited) as page:
            expect(page.locator("#shared-interviews")).to_be_attached()
            closed(page)
            grant = invite()
            page.locator("#refresh").press("Enter")
            visit(page)
            desk.record(page, "invited-teacher")
            with desk.session(origin, stranger) as other:
                expect(other.locator("#shared-interviews")).to_be_attached()
                closed(other)
                desk.record(other, "no-invitation")
            # An editor can withdraw and replace this invitation without
            # changing the workbook version. The old tab must not reuse it.
            edit({"kind": "revoke", "invitation": grant})
            grant = invite()
            correct(page, "Unsubmitted notes from the earlier invitation.", 409)
            assert call(path)["revision"] == job["revision"]
            owner_copy = "Compare the registrar's signed copy."
            edit(
                {
                    "kind": "answer",
                    "correct": True,
                    "answers": [{"topic": "outputs", "answer": owner_copy}],
                }
            )
            correct(page, "Stale changes made while the owner edited.", 409)
            expect(
                page.locator("#shared-interviews").get_by_label("outputs", exact=True)
            ).to_have_value(owner_copy)
            latest = "File the signed copy with the return slip."
            correct(page, latest, 200)
            saved = call(path)
            assert saved["revision"] == job["revision"] + 2
            assert saved["workbook"]["decisions"]["outputs"]["answer"] == latest
            desk.record(page, "reopened-and-saved")
            print(
                "Passed replacement invitation, version conflict and a deliberate edit after reopening."
            )
            edit({"kind": "revoke", "invitation": grant})
            page.get_by_role("button", name="Refresh version").press("Enter")
            closed(page)
            desk.record(page, "revoked-teacher")
        grant = invite()
        with desk.session(origin, invited) as page:
            visit(page)
            second = call(
                "onboarding",
                {
                    "team_id": team,
                    "brief": {
                        "title": "Delivery checks",
                        "inputs": [{"kind": "goal", "text": "Check delivery dates."}],
                    },
                },
            )
            second_path = "enterprise/interviews/" + second["id"]
            other_grant = invite(second_path)
            edit({"kind": "revoke", "invitation": grant})
            page.locator("[data-view=desk]").press("Enter")
            page.locator("#refresh").press("Enter")
            expect(page.locator("#shared-interviews .shared-row")).to_have_count(1)
            expect(page.locator("#shared-interviews")).not_to_contain_text(brief)
            page.locator("[data-view=studio]").press("Enter")
            page.get_by_role("button", name="Open interview").press("Enter")
            expect(page.locator("#shared-interviews h3")).to_have_text(
                "Delivery checks"
            )
            edit({"kind": "revoke", "invitation": other_grant}, second_path)
        invite()
        with desk.session(origin, invited) as page:
            page.clock.install()
            visit(page)
            page.clock.fast_forward(65_000)
            closed(page)
            desk.record(page, "invitation-clock-ended")
        with desk.session(origin, token) as page:
            page.locator("[data-view=studio]").press("Enter")
            expect(page.locator("#role-editor")).to_be_visible()
            expect(page.locator("#interview-start")).to_be_visible()
        check_publication(desk, origin, token, team, person)
        browser.close()
        print(
            "Passed invitation-only access, empty and unrelated requesters, withdrawal and display expiry."
        )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--postgres", default="oe-hybrid-fast")
    cli.add_argument("--port", type=int, default=15440)
    cli.add_argument("--screenshots", action="store_true")
    cli.add_argument(
        "--socket",
        action="store_true",
        help="Use a private network-disabled PostgreSQL socket fixture.",
    )
    exercise(cli.parse_args())
