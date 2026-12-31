"""Exercise owner attendance in a real Chrome drawer and a disposable company."""

import argparse
import json
import secrets
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from fixture_api import database, serving
from jsonschema import Draft202012Validator, FormatChecker
from meeting_visits import PROBE, denied, provision
from playwright.sync_api import expect, sync_playwright


def check(args):
    spec = json.loads(
        (Path(__file__).parents[1] / "schemas/runtime-v1.json").read_bytes()
    )

    def verify(name, body):
        Draft202012Validator(
            dict(spec, **{"$ref": "#/$defs/" + name}), format_checker=FormatChecker()
        ).validate(body)

    with (
        database(args) as (env, token),
        TemporaryDirectory(dir=args.directory) as directory,
    ):
        root = Path(directory)
        media = root / "local-probe"
        media.write_text(PROBE)
        media.chmod(0o700)
        key = root / "key"
        key.write_bytes(secrets.token_bytes(32))
        key.chmod(0o600)
        origin = "ws://127.0.0.1:17880"
        env.update(
            OPENEMPLOYEE_CREDENTIAL_KEY_FILE=str(key),
            OPENEMPLOYEE_MEETING_ORIGIN=origin,
        )
        config = root / "host.json"
        config.write_text(
            json.dumps(
                {
                    "origin": origin,
                    "api_key": "fixture",
                    "api_secret": secrets.token_hex(32),
                    "media": str(media),
                    "recognize": str(root / "stt"),
                    "synthesize": str(root / "tts"),
                }
            )
        )
        config.chmod(0o600)
        with serving(args.binary, env) as url, sync_playwright() as pw:
            post, team, human, owner, reviewer, fixture = provision(url, token, origin)
            ordinary, _ = fixture("calendar", ["calendar.event.create"], "Maya Reed")
            _other, next_worker = fixture("listener", ["meeting.listen"], "Alex Hall")
            path, scope = fixture(
                "participant",
                [
                    "meeting.listen",
                    "meeting.speak",
                    "meeting.transcribe",
                    "meeting.retain",
                    "meeting.frames",
                    "meeting.promise",
                ],
                "Jordan Park",
            )
            post(
                f"seats/{scope['seat_id']}/requesters",
                {"employee_id": human, "allowed": True},
            )
            endpoint = url + "/api/v1/" + path
            errors, reads, writes = [], [], []
            browser = pw.chromium.launch(
                executable_path=args.browser,
                args=[
                    "--disable-background-networking",
                    "--disable-gpu",
                    "--no-proxy-server",
                    "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
                ],
            )

            def open_task(actor, route):
                page = browser.new_page(
                    viewport={"width": 1360, "height": 920}, reduced_motion="reduce"
                )
                page.set_default_timeout(12000)
                page.clock.install()
                page.on("pageerror", lambda error: errors.append(str(error)))
                page.route(
                    "**/*",
                    lambda request: (
                        request.continue_()
                        if request.request.url.startswith(url + "/")
                        else request.abort()
                    ),
                )
                page.on(
                    "request",
                    lambda request: (
                        reads.append(request.method)
                        if request.url.endswith("/meetings")
                        else None
                    ),
                )
                page.goto(url + "/?task=" + route.split("/")[1])
                page.locator("#token").fill(actor.token)
                page.locator("#enter").press("Enter")
                expect(page.locator("#detail h3").first).to_have_text(
                    "Join the planning meeting"
                )
                return page

            for actor, route in ((owner, ordinary), (reviewer, path)):
                page = open_task(actor, route)
                expect(page.locator(".task-meeting")).to_have_count(0)
                page.close()
            assert not reads
            page = open_task(owner, path)
            panel = page.get_by_role("region", name="Meeting attendance")

            def button(title):
                return panel.get_by_role("button", name=title, exact=True)

            expect(button("Set up visit")).to_be_visible()
            button("Set up visit").press("Enter")
            expect(panel.get_by_label("Room", exact=True)).to_be_focused()
            panel.get_by_label("Room", exact=True).fill("Quarterly planning")
            panel.get_by_label("Time limit").select_option("600")
            panel.get_by_label("Audio").select_option("both")
            panel.get_by_label("Keep transcript").select_option("60")
            button("Review visit").press("Enter")
            for label in (
                "Jordan Park",
                "Quarterly planning",
                origin,
                "10 min",
                "Listen and introduce",
                "1 min maximum",
            ):
                expect(panel).to_contain_text(label)
            expect(panel).to_contain_text("Hello. I am an AI employee.")
            expect(panel.locator("input,select")).to_have_count(0)

            def view(label):
                for width in (1360, 375, 320):
                    page.set_viewport_size({"width": width, "height": 910})
                    panel.scroll_into_view_if_needed()
                    for region in (panel, page.locator("#task-dialog")):
                        assert region.evaluate(
                            "el=>el.scrollWidth <= el.clientWidth + 1"
                        )
                    if args.screenshots:
                        page.screenshot(path=args.directory / f"{label}-{width}.png")

            view("review")

            def lose_response(route):
                if route.request.method != "POST":
                    route.continue_()
                    return
                request = route.request.post_data_json
                verify("MeetingApproval", request)
                writes.append(request)
                response = route.fetch()
                assert response.ok and "no-store" in response.headers["cache-control"]
                route.abort("failed")

            page.route(endpoint, lose_response)
            button("Approve visit").press("Enter")
            expect(panel).to_contain_text("Awaiting host")
            assert len(writes) == 1
            approved = owner.call(path, prefix="")
            verify("MeetingDesk", approved)
            visit = approved["visit"]
            assert visit["id"] == writes[0]["id"] and visit["status"] == "pending"
            assert visit["room"] == "Quarterly planning" and visit["seconds"] == 600
            assert (
                visit["listen"] and visit["speak"] and visit["transcript_seconds"] == 60
            )
            view("pending")
            evidence_path = path + "/" + visit["id"] + "/evidence"
            evidence_list = path.removesuffix("/meetings") + "/meeting-evidence"
            panel.get_by_text("Keep searchable meeting evidence", exact=True).press(
                "Enter"
            )
            frames = panel.get_by_label("Allow the approving person")
            expect(frames).not_to_be_checked()
            frames.check()
            button("Approve retention").press("Enter")
            evidence = panel.locator(".meeting-evidence")
            expect(evidence).to_contain_text("Meeting evidence · expires")
            retained = owner.call(evidence_list, prefix="")
            verify("MeetingEvidenceDesk", retained)
            assert retained["items"][0]["allow_frames"] and retained["offer"] is None
            denied(reviewer, evidence_path + "/search", 404, {"query": "agenda"})
            button("Add a promise").press("Enter")
            panel.get_by_label("Recipient’s LiveKit identity").fill("casey.e")
            button("Review promise").press("Enter")
            for label in (
                "Jordan Park",
                "casey.e",
                "Quarterly planning",
                origin,
                approved["promise_offer"],
            ):
                expect(panel).to_contain_text(label)
            view("promise")
            approvals = []

            def interrupted_approval(route):
                body = route.request.post_data_json
                verify("MeetingPromiseApproval", body)
                approvals.append(body)
                response = route.fetch()
                assert response.ok
                verify("MeetingPromise", response.json())
                route.abort("failed")

            page.route(endpoint + "/" + visit["id"] + "/promise", interrupted_approval)
            button("Approve promise").press("Enter")
            expect(panel).to_contain_text("Approved for this visit")
            expect(button("Add a promise")).to_have_count(0)
            assert len(approvals) == 1
            verify("MeetingDesk", owner.call(path, prefix=""))
            with subprocess.Popen(
                [
                    args.binary,
                    "meeting-run",
                    "--visit",
                    visit["id"],
                    "--config",
                    config,
                ],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ) as process:
                try:
                    expect(panel).to_contain_text("Access active", timeout=9000)
                    expect(panel).to_contain_text(
                        "Delivery unconfirmed. Do not repeat."
                    )
                    expect(page.locator("#detail .task-next")).to_be_hidden()
                    view("active")
                    evidence.locator(":scope > summary").press("Enter")
                    evidence.get_by_label("Search the transcript").fill("AGENDA")
                    button("Search moments").press("Enter")
                    expect(evidence).to_contain_text("Speaker unknown")
                    expect(evidence).to_contain_text("synthetic participant")
                    view("retained")
                    evidence.locator(":scope > summary").press("Enter")
                    expect(evidence.locator("article")).to_have_count(0)
                    evidence.locator(":scope > summary").press("Enter")
                    evidence.get_by_text("Add a presentation frame", exact=True).press(
                        "Enter"
                    )
                    png = page.evaluate("""() => {
                        const c=document.createElement("canvas");
                        c.width=128;c.height=72;
                        const g=c.getContext("2d");
                        g.fillStyle="#fff";
                        g.fillRect(0,0,128,72);
                        g.fillStyle="#333";
                        g.fillRect(10,10,40,40);
                        return Array.from(Uint8Array.from(atob(c.toDataURL().split(",")[1]),c=>c.charCodeAt(0)));
                    }""")
                    evidence.locator('input[type="file"]').set_input_files(
                        {
                            "name": "frame.png",
                            "mimeType": "image/png",
                            "buffer": bytes(png),
                        }
                    )
                    evidence.get_by_label("Describe this frame").fill(
                        "First approved slide"
                    )
                    button("Attach this frame").press("Enter")
                    expect(panel).to_contain_text("Meeting evidence updated.")
                    evidence.locator(":scope > summary").press("Enter")
                    evidence.get_by_label("Search the transcript").fill(
                        "approved slide"
                    )
                    button("Search moments").press("Enter")
                    expect(
                        evidence.get_by_role("img", name="First approved slide")
                    ).to_be_visible()
                    view("frame")
                    response = owner.call(
                        evidence_path + "/search", {"query": ""}, prefix=""
                    )
                    verify("MeetingMomentResults", response)
                    assert [m["attribution"] for m in response["items"]] == [
                        "unknown",
                        "presentation",
                    ]
                    # Only the local page clock advances. The real server is
                    # still authorized until the explicit withdrawal below.
                    page.clock.fast_forward(3_600_100)
                    expect(panel.locator(".meeting-evidence")).to_have_count(0)
                    expect(panel).not_to_contain_text("First approved slide")

                    def withdraw(route):
                        response = route.fetch()
                        assert response.status == 204
                        route.abort("failed")

                    page.route(endpoint + "/" + visit["id"], withdraw, times=1)
                    button("Revoke access").press("Enter")
                    expect(panel).to_contain_text("Meeting access revoked.")
                    process.wait(timeout=5)
                    denied(owner, path + "/" + visit["id"] + "/transcript", 403)
                    denied(owner, evidence_path + "/search", 404, {"query": ""})
                    expect(panel.locator(".meeting-evidence")).to_have_count(0)
                    print(
                        "PASS: opt-in search, private frame preview, clearing and withdrawal"
                    )
                    assert len(writes) == 1
                finally:
                    if process.poll() is None:
                        process.terminate()
            print(
                "PASS: interrupted approval and withdrawal, one visit, host start and stop, mobile and keyboard"
            )
            button("Open follow-up").press("Enter")
            expect(page.locator("#detail h3").first).to_have_text(
                "Prepare a written meeting update for review"
            )
            print(
                "PASS: fixed promise review, lost response, uncertain delivery and linked task"
            )
            page.close()
            page = open_task(owner, path)
            panel = page.get_by_role("region", name="Meeting attendance")
            button("Set up visit").press("Enter")
            panel.get_by_label("Room", exact=True).fill("Private planning")
            button("Review visit").press("Enter")
            assert "Private planning" in panel.inner_text()
            post(
                path.removesuffix("/meetings") + "/change",
                {
                    "kind": "transfer",
                    "revision": scope["task_revision"],
                    "seat_id": next_worker["seat_id"],
                },
            )
            button("Approve visit").press("Enter")
            expect(panel).to_contain_text("The task changed.")
            expect(panel).not_to_contain_text("Private planning")
            assert owner.call(path, prefix="")["visit"] is None
            button("Refresh task").press("Enter")
            expect(button("Set up visit")).to_be_visible()
            button("Set up visit").press("Enter")
            expect(panel.get_by_label("Audio").locator("option")).to_have_text(
                ["Listen only"]
            )
            expect(panel.get_by_label("Keep transcript")).to_have_count(0)
            panel.get_by_label("Room", exact=True).fill("Budget call")
            button("Review visit").press("Enter")
            expect(panel).to_contain_text("Alex Hall")
            post(f"teams/{team}/members", {"employee_id": human, "role": "member"})
            button("Approve visit").press("Enter")
            expect(panel).to_contain_text("Your access to this meeting changed.")
            expect(panel).not_to_contain_text("Budget call")
            expect(button("Approve visit")).to_have_count(0)
            assert not errors, errors
            browser.close()
            print(
                "PASS: ordinary and reviewer tasks stay clear, stale transfer and owner loss scrub the review"
            )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--postgres", required=True)
    transport = cli.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(
        Path(__file__).resolve().parents[1]
    ):
        cli.error(
            "Use assertions and a private output directory outside the repository"
        )
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
