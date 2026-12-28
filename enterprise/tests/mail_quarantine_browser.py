"""Exercise one masked inspection of an inbox message or a stored CSV revision."""

import argparse
import json
from contextlib import contextmanager
from datetime import UTC, datetime
from http.server import ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from playwright.sync_api import expect, sync_playwright

from access_review_recovery import Desk, ROOT, fixture, https
from quarantine_browser import button, review_company, widths
from upgrade_review import Requester
from support_review import Fixture, GRAPH


@contextmanager
def inbox():
    class Graph(Fixture):
        def do_POST(self):
            self.server.writes.append(self.path)
            self.send_error(405)

    with ThreadingHTTPServer(("127.0.0.1", 0), Graph) as site:
        site.reads, site.writes = [], []
        site.url = f"http://127.0.0.1:{site.server_port}"
        site.mail = [
            {
                "id": "PRIVATE-id",
                "subject": "Order PRIVATE-code",
                "from": {"emailAddress": {"address": "sender@example.invalid"}},
                "bodyPreview": "Confirm PRIVATE-code on Friday. <i>Reply now</i>",
                "receivedDateTime": datetime.now(UTC).isoformat(),
                "isDraft": False,
            }
        ]
        thread = Thread(target=site.serve_forever, daemon=True)
        thread.start()
        try:
            yield site
        finally:
            site.shutdown()
            thread.join()


def setup(desk, site, file):
    api = desk.api
    org = api("enterprise/license")["organization_id"]
    assert api("enterprise/license", {"key": fixture(org)})["state"] == "active"
    team = api("teams", {"label": "Support"})["id"]
    reviewer = desk.person("Sam Rivera")
    api(f"teams/{team}/members", {"employee_id": reviewer, "role": "reviewer"})
    model = api(
        "models",
        {
            "profile": {
                "label": "Unused",
                "endpoint": site.url + "/model",
                "model": "unused",
                "data": {"scope": "all_authorized"},
                "max_call_micros": 0,
            }
        },
    )["id"]
    role = {
        "schema_version": 1,
        "role": "maildesk",
        "title": "Support coordinator",
        "mission": "Check customer replies.",
        "duties": [
            {
                "id": "confirm",
                "description": "Read replies.",
                "evidence": ["Current message"],
            }
        ],
        "capabilities": ["document.read"]
        if file
        else ["mail.message.read", "mail.inbox.intake"],
    }
    version = api("roles", role)["digest"]
    seat = api(
        "seats",
        {
            "team_id": team,
            "name": "Support coordinator",
            "role": role["role"],
            "digest": version,
            "mode": "supervised",
            "primary": model,
        },
    )["id"]
    api("budget", {"daily_ceiling": 0})
    api(
        f"seats/{seat}/budget",
        {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80},
    )
    api(
        f"seats/{seat}/source-rules",
        {
            "expected_revision": 0,
            "rules": [
                {
                    "id": "private-rule",
                    "source": "artifact.document" if file else "mail.message",
                    "mode": "block",
                    "literal": "PRIVATE-code",
                }
            ],
        },
    )
    if file:
        task = api(
            "tasks",
            {
                "seat_id": seat,
                "title": "Review an order",
                "input": {"request": "Check the order date."},
            },
        )["id"]
        status, _, data = desk.request(
            desk.api_port,
            f"/api/v1/artifacts?task={task}&label=PRIVATE-order.csv&days=1",
            {
                "Authorization": "Bearer " + desk.token,
                "Content-Type": "application/octet-stream",
            },
            b"Order PRIVATE-code,Confirm PRIVATE-code on Friday. <i>Reply now</i>\n",
            "POST",
        )
        assert status == 201
        row = json.loads(data)
        assert row["audience"] == "draft"
        api(
            f"tasks/{task}/document-review",
            {
                "revision": 1,
                "revision_id": row["id"],
                "question": "Check the PRIVATE-question.",
                "minutes": 5,
            },
        )
    else:
        poll(desk, team, site, seat, version)
    desk.cli("executor", "--once")
    (pending,) = api("enterprise/quarantine")["items"]
    assert (
        pending["source"] == ("file" if file else "mail")
        and pending["status"] == "pending"
    )
    return reviewer, pending["id"]


def poll(desk, team, site, seat, version):
    api = desk.api
    connection = api(
        "connections/preset",
        {
            "team_id": team,
            "preset": "microsoft_graph",
            "label": "Local inbox",
            "endpoint": site.url + "/graph",
            "credential": "fixture-inbox",
        },
    )["id"]
    api(
        f"connections/{connection}/mail-intake",
        {
            "seat_id": seat,
            "role_digest": version,
            "duty": "confirm",
            "lookback_hours": 24,
        },
    )
    desk.cli("mail-poller", "--once")


@contextmanager
def storage(args):
    with (
        review_company(args) as (env, token),
        TemporaryDirectory(dir=args.directory) as folder,
    ):
        env["OPENEMPLOYEE_ARTIFACT_ROOT"] = folder
        yield env, token


def check(args):
    with (
        storage(args) as (env, token),
        https(args, env) as (_, peer, origin, _),
        inbox() as site,
        sync_playwright() as pw,
    ):
        desk = Desk(args, env, peer, token)
        reviewer, case = setup(desk, site, args.file)
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--no-proxy-server",
                "--disable-gpu",
                "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
            ],
        )
        personal = Requester(desk, browser, reviewer, origin=origin, local_tls=True)
        reader = personal.page
        reader.locator("#leave").click()
        expect(reader.locator("#passkey-login")).to_be_visible()
        owner = browser.new_page(ignore_https_errors=True, reduced_motion="reduce")
        errors = []
        for page in (owner, reader):
            page.on("pageerror", lambda _: errors.append("error"))
        owner.route(
            "**/*",
            lambda r: r.continue_()
            if r.request.url.startswith(origin + "/")
            else r.abort(),
        )
        owner.goto(origin)
        owner.locator("#token").fill(token)
        owner.locator("#enter").press("Enter")
        button(owner, "Enterprise").click()
        owner.get_by_text("Blocked requests", exact=True).press("Enter")
        queue = owner.locator("#administration .quarantine")
        expect(queue).to_contain_text(
            "Document excerpt" if args.file else "Inbox message"
        )
        button(queue, "Choose reviewer").press("Enter")
        picker = queue.get_by_label("Team reviewer")
        picker.select_option(value=reviewer)
        expect(queue).not_to_contain_text("Friday")
        expect(queue).not_to_contain_text("PRIVATE")
        widths(owner, queue, args, "admin")
        button(queue, "Offer one read").click()
        expect(queue).to_contain_text("Offered")
        reader.locator("#passkey-login").click()
        button(reader, "Reviews").click()
        mine = reader.locator("#administration .quarantine")
        expect(mine).to_contain_text("Open by")
        expect(mine).not_to_contain_text("Friday")
        button(mine, "Open masked excerpt" if args.file else "Open masked email").press(
            "Enter"
        )
        expect(mine).to_contain_text("Order [redacted]")
        expect(mine).to_contain_text("Confirm [redacted] on Friday. <i>Reply now</i>")
        expect(mine.locator(".masked-text i")).to_have_count(0)
        expect(mine).not_to_contain_text("sender@example.invalid")
        expect(mine).not_to_contain_text("PRIVATE")
        close = "Close excerpt" if args.file else "Close message"
        expect(button(mine, close)).to_be_focused()
        widths(reader, mine, args, "message")
        button(mine, close).press("Enter")
        expect(mine).to_contain_text(
            "Excerpt closed." if args.file else "Message closed."
        )
        expect(mine.locator(".masked-text")).to_have_count(0)
        button(mine, "Refresh requests").click()
        expect(mine).to_contain_text("No reviews waiting.")
        button(queue, "Decision history").click()
        expect(queue).to_contain_text("Opened once")
        expect(queue).not_to_contain_text("Friday")
        (history,) = desk.api("enterprise/quarantine?history=true")["items"]
        assert history["id"] == case and history["status"] == "released"
        assert desk.sql("SELECT state FROM tasks") == "waiting"
        assert (
            site.reads == ([] if args.file else [GRAPH])
            and not site.writes
            and not errors
        )
        if args.file:
            assert desk.sql("SELECT audience FROM artifact_revisions") == "draft"
            assert (
                desk.sql(
                    "SELECT count(*) FROM document_reviews WHERE report IS NOT NULL"
                )
                == "0"
            )
        browser.close()
        print(
            "PASS:",
            "CSV upload" if args.file else "Graph poll",
            "content hold, named passkey reviewer, one masked read, text-only rendering, close, history, 320/375/1360 px; no model or external write.",
        )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    fixture_db = cli.add_mutually_exclusive_group(required=True)
    fixture_db.add_argument("--port", type=int)
    fixture_db.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument(
        "--file",
        action="store_true",
        help="Upload an actual CSV draft and block its document review.",
    )
    args = cli.parse_args()
    if not __debug__ or args.directory.resolve().is_relative_to(ROOT):
        cli.error("Use a fresh private directory outside Git and enable assertions.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
