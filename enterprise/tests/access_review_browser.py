"""Private access-review UI check. Only the supplied disposable socket cluster is used."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
from urllib.parse import quote
from uuid import UUID, uuid4

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, RequestFailure
from passkeys import https
from supervision import fixture


@contextmanager
def database(args):
    def inspect(field):
        return subprocess.check_output(
            ["docker", "inspect", "--format", field, args.postgres], text=True
        ).strip()

    assert inspect("{{.HostConfig.NetworkMode}}") == "none"
    mounts = json.loads(inspect("{{json .Mounts}}"))
    (socket,) = [
        row["Source"] for row in mounts if row["Destination"] == "/var/run/postgresql"
    ]
    assert (Path(socket) / ".s.PGSQL.5432").is_socket()
    name = "oe_review_" + uuid4().hex

    def db(action):
        subprocess.run(
            ["docker", "exec", args.postgres, action, "-U", "postgres", name],
            check=True,
        )

    db("createdb")
    try:
        env = {
            **os.environ,
            "DATABASE_URL": f"postgres://postgres@localhost/{name}?host={quote(socket, safe='')}",
        }
        with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
            path = Path(tmp) / "session"
            subprocess.run(
                [args.binary, "fixture-session", "--token-file", path],
                env=env,
                stdout=subprocess.DEVNULL,
                check=True,
            )
            yield env, path.read_text().strip()
    finally:
        db("dropdb")


def link_review_alias(args, env, token, holder, reviewer):
    """Bind the same synthetic issuer subject across a local OIDC client change."""
    with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
        recovery = Path(tmp) / "recovery"
        recovery.write_text(token)
        recovery.chmod(0o600)
        config = Path(tmp) / "settings.json"
        command = [args.binary, "oidc", "--recovery-token-file", recovery]
        for client, employee in [("before", holder), ("after", reviewer)]:
            config.write_text(json.dumps({
                "issuer": "https://login.example.test/tenant",
                "client_id": client,
                "authorization_endpoint": "https://login.example.test/authorize",
                "token_endpoint": "https://login.example.test/token",
                "jwks_url": "https://login.example.test/jwks",
                "redirect_uri": "https://desk.example.test/api/v1/enterprise/oidc/callback",
            }))
            for operation in [["configure", config], ["bind", "test-person-52", employee]]:
                subprocess.run(
                    command + operation, env=env, check=True, stdout=subprocess.DEVNULL
                )


def check(args):
    with (
        database(args) as (env, token),
        https(args, env) as (_, peer, origin, _),
        sync_playwright() as pw,
    ):
        admin = Api(peer, token)

        def api(path, body=None, **options):
            return admin.call(path, body, prefix="", **options)

        if args.repeats:
            # This isolated build uses the installed recovery test verifier,
            # which can cover whole days without changing the host clock.
            from installed_recovery import Terms

            entitlement = Terms(SimpleNamespace(api=api)).term(1, end=31 * 86400)
        else:
            org = api("enterprise/license")["organization_id"]
            entitlement = {"key": fixture(org)}
        assert api("enterprise/license", entitlement)["state"] == "active"
        reviewer = api("employees", {"label": "Taylor Chen"})["id"]
        holder = api("employees", {"label": "Casey Green"})["id"]
        subject = Api(peer, api(f"employees/{holder}/session", {})["token"])
        role = str(uuid4())
        api(
            f"local/roles/{role}",
            {
                "expected_revision": 0,
                "label": "Hiring coordinator",
                "enabled": True,
                "people": [holder],
                "permissions": ["create_teams"],
                "groups": [],
            },
            method="PUT",
        )
        subject.call("teams", {"label": "Before review"}, prefix="")
        with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
            path = Path(tmp) / "invite"
            subprocess.run(
                [
                    args.binary,
                    "passkey-invitation",
                    "--origin",
                    origin,
                    "--administrator",
                    api("session")["id"],
                    "--employee",
                    reviewer,
                    "--token-file",
                    path,
                ],
                env=env,
                stdout=subprocess.DEVNULL,
                check=True,
            )
            code = path.read_text().strip()
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--no-proxy-server",
                "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
            ],
        )
        expect.set_options(timeout=12000)
        errors = []

        def page():
            tab = browser.new_page(ignore_https_errors=True, reduced_motion="reduce")
            tab.set_default_timeout(12000)
            tab.on("pageerror", lambda _: errors.append("browser error"))
            tab.route(
                "**/*",
                lambda r: r.continue_()
                if r.request.url.startswith(origin + "/")
                else r.abort(),
            )
            tab.goto(origin)
            return tab

        def button(tab, name):
            return tab.get_by_role("button", name=name, exact=True)

        reader = page()
        client = reader.context.new_cdp_session(reader)
        client.send("WebAuthn.enable")
        client.send(
            "WebAuthn.addVirtualAuthenticator",
            {
                "options": {
                    "protocol": "ctap2",
                    "transport": "usb",
                    "hasResidentKey": True,
                    "hasUserVerification": True,
                    "isUserVerified": True,
                    "automaticPresenceSimulation": True,
                }
            },
        )
        button(reader, "Invitation or recovery code").click()
        reader.get_by_label("Invitation or recovery code", exact=True).fill(code)
        reader.get_by_label("Passkey name").fill("Reviewer desk")
        button(reader, "Create passkey").click()
        reader.get_by_label("Single-use recovery codes").wait_for(state="visible")
        button(reader, "I saved my codes").click()
        owner = page()
        owner.locator("#token").fill(token)
        owner.locator("#enter").press("Enter")
        button(owner, "Enterprise").click()
        owner.get_by_text("Access reviews", exact=True).click()
        panel = owner.locator(".access-review")
        panel.get_by_label("Employee and role").select_option(value=role)
        choice = panel.get_by_role("combobox", name="Reviewer", exact=True)
        expect(choice).to_contain_text("Taylor Chen")
        choice.select_option(value=reviewer)
        panel.get_by_label("Why review this access?").fill("Quarter-end cover")
        panel.get_by_label("Request reference").fill("CASE-294")
        button(panel, "Check request").press("Enter")
        expect(button(panel, "Back")).to_be_focused()
        button(panel, "Request review").click()
        expect(panel).to_contain_text("Review requested.")
        expect(panel).to_contain_text("Awaiting review")
        if args.screens:
            panel.screenshot(path=args.screens / "admin-request.png")
        reader.locator("#passkey-login").click()
        expect(reader.locator("#account-kind")).to_have_text("Employee")
        button(reader, "Access reviews").click()
        actions = reader.locator(".access-review")
        expect(actions).to_contain_text("Casey Green / Hiring coordinator")
        expect(actions).to_contain_text("Quarter-end cover")
        expect(actions).to_contain_text("create teams")
        expect(reader.locator(".seat-coverage")).to_have_count(0)
        expect(button(actions, "Suspend now")).to_have_count(0)
        expect(button(actions, "Emergency suspensions")).to_have_count(0)
        for width in [320, 375, 1360]:
            reader.set_viewport_size({"width": width, "height": 860})
            assert reader.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert actions.evaluate("el => el.scrollWidth <= el.clientWidth")
            if args.screens and width in (375, 1360):
                actions.screenshot(path=args.screens / f"reviewer-{width}.png")
        reader.set_viewport_size({"width": 375, "height": 860})
        button(actions, "Set time limit").press("Enter")
        dialog = actions.locator("dialog")
        expect(dialog).to_contain_text("Access will end on")
        expect(dialog.get_by_label("Decision reference")).to_be_focused()
        dialog.get_by_label("Decision reference").fill("EVIDENCE-295")
        if args.drop_decision_reply:
            # Lose the successful reply, not the request. The next campaign
            # decision also loses its receipt check, so it must stay uncertain.
            reader.evaluate("""() => {
              const original = window.fetch;
              window.reviewReplies = [];
              let loseInbox = false;
              window.fetch = async (...args) => {
                const reply = await original(...args);
                const path = new URL(reply.url).pathname;
                if (loseInbox && path.endsWith("/access-reviews/mine")) {
                  loseInbox = false;
                  throw new TypeError("Fixture lost inbox refresh");
                }
                if (path.endsWith("/decision")) {
                  window.reviewReplies.push(["decision", reply.status]);
                  if (window.reviewReplies.length < 4) throw new TypeError("Fixture lost decision reply");
                }
                if (path.endsWith("/mine/receipt")) {
                  window.reviewReplies.push(["receipt", reply.status]);
                  if (window.reviewReplies.length === 4) throw new TypeError("Fixture lost check");
                  loseInbox = true;
                }
                return reply;
              };
            }""")
        button(dialog, "Set time limit").click()
        if args.drop_decision_reply:
            expect(actions).to_contain_text("Confirmed your saved decision.")
            expect(actions).to_contain_text("Refresh to see the remaining reviews.")
            expect(actions.locator(".notice.error")).to_have_count(0)
            assert reader.evaluate("window.reviewReplies") == [["decision", 204], ["receipt", 200]]
            assert actions.evaluate("el => el.scrollWidth <= el.clientWidth")
            if args.screens:
                actions.screenshot(path=args.screens / "confirmed-decision.png")
            button(actions, "Refresh reviews").click()
        else:
            expect(actions).to_contain_text("Decision saved.")
        expect(actions).to_contain_text("No decisions waiting.")
        button(panel, "Refresh reviews").click()
        expect(panel).to_contain_text("Time limited")
        expect(panel).to_contain_text("EVIDENCE-295")
        view = api("enterprise/access-reviews")
        assert view["items"][0]["limit_until"] == view["grants"][0]["expires_at"]
        subject.call("teams", {"label": "During the exception"}, prefix="")
        owner.set_viewport_size({"width": 375, "height": 860})
        panel.get_by_label("Employee and role").select_option(value=role)
        assert panel.evaluate("el => el.scrollWidth <= el.clientWidth")
        button(panel, "Suspend now").click()
        emergency = panel.locator("dialog")
        emergency.get_by_label("Decision reference").fill("CASE-296")
        if args.drop_suspension_reply:
            # Use the browser's own loopback TLS mapping and interrupt only
            # after the real server replies, before the desk sees the status.
            owner.evaluate("""() => {
              const original = window.fetch;
              window.suspensionReplies = [];
              window.fetch = async (...args) => {
                const reply = await original(...args);
                if (new URL(reply.url).pathname === "/api/v1/enterprise/access-reviews/suspend") {
                  window.suspensionReplies.push(reply.status);
                  throw new TypeError("Fixture dropped reply");
                }
                return reply;
              };
            }""")
        button(emergency, "Suspend access").click()
        if args.drop_suspension_reply:
            expect(panel).to_contain_text("Check Emergency suspensions")
        else:
            expect(panel).to_contain_text("Role suspended.")
        button(panel, "Emergency suspensions").press("Enter")
        receipt = panel.locator("article")
        expect(receipt).to_have_count(1)
        expect(receipt).to_contain_text("CASE-296")
        expect(receipt).to_contain_text("Casey Green / Hiring coordinator")
        expect(receipt).to_contain_text("Earlier review CASE-294")
        expect(receipt).not_to_contain_text("EVIDENCE-295")
        receipt.get_by_text("Grant details", exact=True).press("Enter")
        expect(receipt).to_contain_text(f"Role {role} / revision 2")
        expect(receipt).to_contain_text(f"Employee {holder}")
        for width in (320, 375, 1360):
            owner.set_viewport_size({"width": width, "height": 860})
            assert owner.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert panel.evaluate("el => el.scrollWidth <= el.clientWidth")
            if args.screens:
                panel.screenshot(path=args.screens / f"suspension-{width}.png")
        owner.set_viewport_size({"width": 375, "height": 860})
        button(panel, "Back to reviews").press("Enter")
        expect(panel).to_contain_text("Scheduled end at review")
        expect(panel).to_contain_text("EVIDENCE-295")
        if args.drop_suspension_reply:
            assert owner.evaluate("window.suspensionReplies") == [204]
            print("PASS: one committed suspension despite a lost reply, verified by administrator history")
        try:
            subject.call("teams", {"label": "After suspension"}, prefix="")
        except RequestFailure as failure:
            assert failure.status == 403
        else:
            raise AssertionError("The active session retained the suspended permission")
        campaign_roles = []
        for name in ("Casey Green", "Adrian Miller", "Taylor Chen"):
            person = {"Taylor Chen": reviewer, "Casey Green": holder}.get(name)
            if not person:
                person = api("employees", {"label": name})["id"]
            key = str(uuid4())
            campaign_roles.append(key)
            api(
                f"local/roles/{key}",
                {
                    "expected_revision": 0,
                    "label": "Quarter close",
                    "people": [person],
                    "enabled": True,
                    "permissions": ["create_teams"],
                    "groups": [],
                },
                method="PUT",
            )
        button(panel, "Refresh reviews").click()
        grant = panel.get_by_label("Employee and role")
        grant.select_option(value=campaign_roles[0])
        button(panel, "Review multiple roles").press("Enter")
        expect(button(panel, "Check campaign")).to_be_disabled()
        expect(button(panel, "Suspend now")).to_be_hidden()
        choice.select_option(value=reviewer)
        grant.select_option(value=campaign_roles[2])
        button(panel, "Add role").click()
        expect(choice).to_have_value("")
        expect(choice).not_to_contain_text("Taylor Chen")
        button(panel, "Remove Taylor Chen / Quarter close").press("Enter")
        grant.select_option(value=campaign_roles[1])
        button(panel, "Add role").press("Enter")
        choice.select_option(value=reviewer)
        panel.get_by_label("Why review this access?").fill("Quarter close exceptions")
        panel.get_by_label("Request reference").fill("CASE-297")
        delay = panel.get_by_label("Start in (hours)")
        interval = panel.get_by_label("Repeat campaign")
        reminder = panel.get_by_label("In-app reminder")
        expect(interval).to_have_value("0")
        expect(reminder).to_have_value("0")
        if args.repeats:
            interval.select_option("90")
        else:
            delay.fill("1")
        button(panel, "Check campaign").press("Enter")
        expect(
            panel.get_by_label("Total cycles") if args.repeats else delay
        ).to_be_focused()
        expect(panel).to_contain_text("before the current Enterprise term ends")
        expect(panel.get_by_role("dialog")).to_have_count(0)
        if args.repeats:
            interval.select_option("7")
            reminder.select_option("24")
        else:
            delay.fill("0")
        expect(panel).not_to_contain_text("before the current Enterprise term ends")
        for width in [320, 375, 1360]:
            owner.set_viewport_size({"width": width, "height": 860})
            assert owner.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert panel.evaluate("el => el.scrollWidth <= el.clientWidth")
            if args.screens:
                panel.screenshot(path=args.screens / f"campaign-{width}.png")
        button(panel, "Check campaign").press("Enter")
        confirmation = panel.get_by_role("dialog")
        expect(confirmation).to_contain_text("Adrian Miller / Quarter close")
        expect(confirmation).to_contain_text("Casey Green / Quarter close")
        for selected in campaign_roles[:2]:
            expect(confirmation).to_contain_text(selected[:8] + " (revision 1)")
        expect(confirmation).not_to_contain_text(campaign_roles[2][:8])
        if args.repeats:
            expect(confirmation).to_contain_text("Weekly / 3 cycles")
            expect(confirmation).to_contain_text("In-app reminder")
        button(confirmation, "Request campaign").press("Enter")
        expect(panel).to_contain_text("Campaign requested.")
        button(panel, "View campaign").first.click()
        expect(panel).to_contain_text("0 decided, 2 outstanding")
        button(actions, "Refresh reviews").click()
        if args.repeats:
            expect(panel).to_contain_text("Cycle 2 / Scheduled")
            expect(actions).to_contain_text("2 reviews are due soon.")
            button(actions, "Due soon").click()
            expect(actions.locator(".review-due")).to_have_count(2)
            button(actions, "Due soon").click()
            expect(actions.locator(".review-due")).to_have_count(2)
        card = actions.locator("article").filter(has_text="Casey Green / Quarter close")
        button(card, "Keep access").press("Enter")
        dialog.get_by_label("Decision reference").fill("EVIDENCE-298")
        button(dialog, "Keep access").click()
        if args.drop_decision_reply:
            expect(actions.locator(".notice.error")).to_contain_text("Ask the review owner")
            expect(actions).not_to_contain_text("Confirmed your saved decision.")
            expect(actions).not_to_contain_text("Decision saved.")
            assert reader.evaluate("window.reviewReplies") == [["decision", 204], ["receipt", 200]] * 2
            if args.screens:
                actions.screenshot(path=args.screens / "uncertain-decision.png")
            button(actions, "Refresh reviews").click()
            print("PASS: exact saved decision checked once; lost confirmation did not replay a campaign vote")
        else:
            expect(actions).to_contain_text("Decision saved.")
        expect(actions).not_to_contain_text("Casey Green / Quarter close")
        expect(actions).to_contain_text("Adrian Miller / Quarter close")
        button(panel, "Refresh reviews").click()
        expect(panel).to_contain_text("1 decided, 1 outstanding")
        button(panel, "Withdraw remaining").click()
        expect(confirmation).not_to_contain_text("Casey Green")
        expect(confirmation).to_contain_text("Adrian Miller")
        confirmation.get_by_label("Decision reference").fill("CASE-299")
        with owner.expect_response(
            lambda reply: reply.request.method == "POST" and reply.url.endswith("/withdraw"),
            timeout=30000,
        ) as withdrawn:
            button(confirmation, "Withdraw remaining").click()
        assert withdrawn.value.status == 204
        expect(panel).to_contain_text(
            "1 decided, 0 outstanding, 1 closed without a decision"
        )
        expect(panel).to_contain_text("EVIDENCE-298")
        expect(panel).to_contain_text("CASE-299")
        if args.repeats:
            expect(panel).to_contain_text("Cycle 2 / Stopped by owner")
            expect(panel).to_contain_text("Cycle 3 / Stopped by owner")
        button(actions, "Refresh reviews").click()
        expect(actions).to_contain_text("No decisions waiting.")
        button(panel, "All reviews").click()
        expect(panel).to_contain_text("Review history")
        if args.repeats:
            # Run a second series. The first one proves withdrawal stops
            # repeats; this one needs a new live cycle without an admin visit.
            candidates = api("enterprise/access-reviews")["grants"]
            exact = [
                {k: grant[k] for k in ("subject_id", "revision")}
                | {"role_id": grant["id"]}
                for grant in candidates
                if grant["id"] in campaign_roles[:2]
            ]
            series = api(
                "enterprise/access-reviews/campaigns",
                {
                    "grants": exact,
                    "reviewer_id": reviewer,
                    "purpose": "Period close",
                    "reference": "SERIES-300",
                    "review_minutes": 60,
                    "limit_minutes": 120,
                    "start_minutes": 0,
                    "repeat": {"every_days": 1, "cycles": 3},
                    "remind_minutes": 60,
                },
            )
            group = UUID(series["id"])
            button(actions, "Refresh reviews").click()
            for i in (2, 1):
                expect(actions.locator("article")).to_have_count(i)
                actions.locator("article").first.get_by_role(
                    "button", name="Keep access"
                ).click()
                dialog.get_by_label("Decision reference").fill(f"CHECK-{i}")
                button(dialog, "Keep access").click()
            expect(actions).to_contain_text("No decisions waiting.")
            db_name = env["DATABASE_URL"].split("?")[0].rsplit("/", 1)[1]
            assert db_name.startswith("oe_review_")

            def sql(statement):
                return subprocess.check_output(
                    [
                        "docker",
                        "exec",
                        args.postgres,
                        "psql",
                        "-XAtq",
                        "-v",
                        "ON_ERROR_STOP=1",
                        "-U",
                        "postgres",
                        "-d",
                        db_name,
                        "-c",
                        statement,
                    ],
                    text=True,
                ).strip()

            # Only the test DB's second scheduled window moves. Neither the
            # API nor a page refresh may be required to open it.
            sql(f"""UPDATE oe_access_review_cycles SET scheduled_for=now()-interval '1 minute',
                     remind_at=now()-interval '1 minute', deadline=now()+interval '59 minutes',
                     limit_until=now()+interval '119 minutes'
                     WHERE series_id='{group}' AND cycle_no=2""")
            until = time.monotonic() + 40
            while (
                sql(f"""SELECT count(*) FROM oe_access_review_cycles c JOIN oe_access_reviews a
                       ON a.campaign_id=c.id WHERE c.series_id='{group}' AND c.cycle_no=2
                       AND c.state='opened'""")
                != "2"
            ):
                assert time.monotonic() < until, (
                    "Background worker did not open cycle 2"
                )
                time.sleep(0.5)
            button(actions, "Refresh reviews").click()
            expect(actions).to_contain_text("2 reviews are due soon.")
            button(panel, "Refresh reviews").click()
            button(panel, "View campaign").first.click()
            expect(panel).to_contain_text("Cycle 2 / Viewing")
            for width in [320, 375, 1360]:
                owner.set_viewport_size({"width": width, "height": 860})
                assert panel.evaluate("el => el.scrollWidth <= el.clientWidth")
                if args.screens:
                    panel.screenshot(path=args.screens / f"review-schedule-{width}.png")
            button(panel, "Stop repeats").click()
            confirmation.get_by_label("Decision reference").fill("STOP-301")
            button(confirmation, "Stop repeats").click()
            expect(panel).to_contain_text("Cycle 3 / Stopped by owner")
            expect(panel).to_contain_text("STOP-301")
            button(actions, "Refresh reviews").click()
            expect(actions.locator("article")).to_have_count(2)
            button(panel, "View cycle 1").click()
            expect(panel).to_contain_text("2 decided, 0 outstanding")
            print(
                "PASS: two API workers opened one repeat independently, private reminders, cycle history, owner stop"
            )
        if not args.repeats:
            link_review_alias(args, env, token, holder, reviewer)
            with owner.expect_response("**/enterprise/access-reviews") as refreshed:
                button(panel, "Refresh reviews").click()
            assert refreshed.value.ok and "test-person-52" not in refreshed.value.text()
            grant.select_option(value=campaign_roles[0])
            expect(choice).not_to_contain_text("Taylor Chen")
            grant.select_option(value=campaign_roles[1])
            expect(choice).to_contain_text("Taylor Chen")
            button(panel, "Review multiple roles").press("Enter")
            choice.select_option(value=reviewer)
            grant.select_option(value=campaign_roles[0])
            button(panel, "Add role").press("Enter")
            expect(choice).to_have_value("")
            expect(choice).not_to_contain_text("Taylor Chen")
            expect(button(panel, "Check campaign")).to_be_disabled()
            print("PASS: linked OIDC accounts excluded from individual and campaign reviews")
        reader.locator("#menu").click()
        reader.locator("#leave").click()
        expect(reader.locator("#token")).to_be_visible()
        expect(reader.locator(".access-review")).to_have_count(0)
        assert not errors, errors
        browser.close()
        print(
            "PASS: direct and campaign passkey review, conflict exclusion, mobile layouts, "
            "partial withdrawal, immediate suspension and sign-out"
        )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument(
        "--drop-decision-reply", action="store_true",
        help="Lose two reviewer replies and one receipt check after the real server commits",
    )
    cli.add_argument(
        "--drop-suspension-reply", action="store_true",
        help="Drop the response after a successful suspension and verify it without a second write",
    )
    cli.add_argument(
        "--repeats",
        action="store_true",
        help="Test repeats with the isolated recovery fixture verifier",
    )
    cli.add_argument(
        "--screens",
        type=Path,
        help="Private folder for synthetic review-panel screenshots",
    )
    check(cli.parse_args())
