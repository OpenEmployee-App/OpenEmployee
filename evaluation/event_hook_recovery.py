"""Exercise the compiled hook sender with the published receiver and a disposable company."""

import argparse
from contextlib import closing, contextmanager
from datetime import UTC, datetime, timedelta
from http.server import HTTPServer
import importlib.util
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
from threading import Event, Thread
import time
from types import SimpleNamespace
from uuid import UUID, uuid4

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

from fixture_api import Api, RequestFailure, database, empty_database, serving

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("hook_example", ROOT / "fixtures/hooks/receiver.py")
receiver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(receiver)
PRIVATE = "Confidential invoice notes"


class Interrupted(receiver.Handler):
    """Change only the response transport after the example has committed its inbox."""

    def end_headers(self):
        server = self.server
        server.visits += 1
        if server.interrupt:
            server.interrupt = False
            server.accepted.set()
            if not server.release.wait(10):
                server.timed_out = True
            if server.drop:
                self.close_connection = True
                return
        super().end_headers()


def hooks(api):
    return {row["id"]: row for row in api.call("hooks", prefix="")["items"]}


def deliveries(api, hook):
    result = api.call(f"hooks/{hook}/deliveries", prefix="")
    assert result.get("next_before") is None and PRIVATE not in json.dumps(result)
    return {row["event"]["task_id"]: row for row in result["items"]}


def change(api, hook, action):
    before = hooks(api)[hook]
    reply = api.call(f"hooks/{hook}/{action}", {"expected_revision": before["revision"]}, prefix="")
    assert reply["revision"] == before["revision"] + 1


@contextmanager
def subscription(api, seat, root):
    key = Ed25519PrivateKey.generate()
    hook = str(uuid4())
    ledger = root / (hook + ".sqlite")
    with (
        HTTPServer(("127.0.0.1", 0), Interrupted) as server,
        closing(sqlite3.connect(ledger, check_same_thread=False)) as db,
    ):
        db.execute("CREATE TABLE inbox (hook TEXT, delivery TEXT, sha256 TEXT, PRIMARY KEY (hook,delivery))")
        public = key.public_key()
        body = {
            "id": hook, "label": "Customer operations", "seat_id": seat,
            "receiver_key": public.public_bytes_raw().hex(), "events": ["task.assigned"],
            "expires_at": (datetime.now(UTC) + timedelta(hours=1)).isoformat(),
            "endpoint": f"http://127.0.0.1:{server.server_port}/events",
        }
        for _ in range(2):
            assert api.call("hooks", body, prefix="")["id"] == hook
        registered = hooks(api)[hook]
        assert registered["state"] == "paused" and "signing_seed" not in registered
        server.config = SimpleNamespace(
            hook=UUID(hook), seat=UUID(seat), event=body["events"],
            sender=receiver.public_key(registered["sender_key"]), receiver=public,
        )
        server.db, server.key, server.ledger = db, key, ledger
        server.visits = 0
        server.accepted, server.release = Event(), Event()
        server.interrupt = server.timed_out = False
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            change(api, hook, "activate")
            assert server.visits == 1 and not inbox(server)
            yield hook, server
        finally:
            server.release.set()
            server.shutdown()
            thread.join()


def inbox(server):
    with closing(sqlite3.connect(server.ledger)) as db:
        return db.execute("SELECT hook, delivery, sha256 FROM inbox ORDER BY rowid").fetchall()


def verify(server, row):
    assert row["state"] == row["reason"] == "verified"
    assert (str(server.config.hook), row["event"]["delivery_id"], row["body_sha256"]) in inbox(server)
    proof = server.ledger.with_suffix(".json")
    proof.write_text(json.dumps(row))
    try:
        receiver.verify(SimpleNamespace(**vars(server.config), proof=proof))
    finally:
        proof.unlink()


def setup(api):
    def post(path, body):
        return api.call(path, body, prefix="")

    pack = json.loads((ROOT / "fixtures/roles/billing.json").read_text())
    digest = post("roles", pack)["digest"]
    post("budget", {"daily_ceiling": 0})
    profile = post("models", {"profile": {
        "label": "Unused", "model": "fixture", "endpoint": api.url + "/unused",
        "max_call_micros": 0, "data": {"scope": "all_authorized"},
    }})["id"]
    seats = []
    for name in ("Billing", "Operations"):
        team = post("teams", {"label": name})["id"]
        seats.append(post("seats", {
            "team_id": team, "role": "billing", "digest": digest,
            "name": name, "mode": "supervised", "primary": profile,
        })["id"])
    return seats


def assign(api, seat):
    return api.call("tasks", {
        "seat_id": seat, "title": PRIVATE, "input": {"request": PRIVATE},
    }, prefix="")["id"]


def deliver(args, env):
    subprocess.run([args.binary, "hook-delivery", "--once"], env=env, check=True, timeout=60)


@contextmanager
def interrupted(args, env, server, *, drop):
    server.drop = drop
    server.accepted.clear()
    server.release.clear()
    server.interrupt = True
    with subprocess.Popen([args.binary, "hook-delivery", "--once"], env=env, stderr=subprocess.PIPE) as worker:
        try:
            assert server.accepted.wait(45), "Receiver did not reach the acknowledgment"
            yield
        finally:
            server.release.set()
            _, error = worker.communicate(timeout=45)
        assert not server.timed_out
        assert PRIVATE.encode() not in error
        if drop:
            assert worker.returncode == 0
        else:
            assert worker.returncode != 0 and b"fenced" in error


def recover(args, env, api, root, registered, former):
    snapshot = root / "snapshot"
    admin_id = api.call("session", prefix="")["id"]
    subprocess.run([args.binary, "backup", snapshot], env=env, check=True, timeout=120)
    with empty_database(args) as fresh:
        assert fresh["DATABASE_URL"] != env["DATABASE_URL"]
        fresh["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = str(root / "restored-key")
        fresh["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / "restored-files")
        token = root / "restored-session"
        for command in [
            ["restore", snapshot],
            ["recovery-session", "--administrator", admin_id, "--token-file", token],
        ]:
            subprocess.run([args.binary, *command], env=fresh, check=True, timeout=120, stdout=subprocess.DEVNULL)
        with serving(args.binary, fresh) as origin:
            restored = Api(origin, token.read_text().strip())
            token.unlink()
            try:
                hooks(Api(origin, api.token))
            except RequestFailure as error:
                assert error.status == 401
            else:
                raise AssertionError("Previous session survived recovery")
            summary = hooks(restored)
            assert summary[former]["state"] == "revoked"
            assert summary[registered]["state"] == "paused"
            assert summary[registered]["counts"] == {"pending": 0, "verified": 1, "canceled": 1, "failed": 0}
            assert all(item["paused"] for item in restored.call("seats", prefix="")["items"])
            deliver(args, fresh)
            assert hooks(restored)[registered]["counts"] == summary[registered]["counts"]


def exercise(args, env, api, root):
    seat, other = setup(api)
    with subscription(api, seat, root) as (first, old):
        assign(api, other)
        task = assign(api, seat)
        assert list(deliveries(api, first)) == [task]
        with interrupted(args, env, old, drop=True):
            assert len(inbox(old)) == 1
        lost = deliveries(api, first)[task]
        assert lost["reason"] == "transport" and lost["state"] == "pending"
        assert lost["attempts"] == 1 and "receipt" not in lost
        wait = (datetime.fromisoformat(lost["next_attempt"]) - datetime.now(UTC)).total_seconds()
        assert wait <= 6
        time.sleep(max(0, wait) + 0.1)
        deliver(args, env)
        retry = deliveries(api, first)[task]
        assert retry["attempts"] == 2 and retry["attempt_id"] != lost["attempt_id"]
        assert retry["body"] == lost["body"] and len(inbox(old)) == 1
        verify(old, retry)
        print("One durable inbox entry after a dropped receipt, two attempts and a new process.")

        pending = assign(api, seat)
        with interrupted(args, env, old, drop=False):
            assert len(inbox(old)) == 2
            change(api, first, "pause")
        canceled = deliveries(api, first)[pending]
        assert canceled["state"] == "canceled" and "receipt" not in canceled
        change(api, first, "revoke")
        visits = old.visits
        with subscription(api, seat, root) as (second, new):
            rows = hooks(api)
            for field in ("receiver_key", "sender_key"):
                assert rows[first][field] != rows[second][field]
            assert not deliveries(api, second)
            fresh = assign(api, seat)
            deliver(args, env)
            verify(new, deliveries(api, second)[fresh])
            assert old.visits == visits and len(inbox(new)) == 1
            print("Late acknowledgment fenced. Only the new registration received the next event.")
            queued = assign(api, seat)
            assert deliveries(api, second)[queued]["state"] == "pending"
            count = new.visits
            recover(args, env, api, root, second, first)
            assert old.visits == visits and new.visits == count
            assert deliveries(api, second)[queued]["state"] == "pending"
            print("Restored queues canceled, verified history retained, source installation unchanged.")


def check_desk(args, env, api, root):
    from playwright.sync_api import expect, sync_playwright
    from fixture_browser import Desk, tab_to

    seat, other = setup(api)
    with (
        subscription(api, seat, root) as (first, old),
        subscription(api, other, root) as (second, _),
        sync_playwright() as playwright,
    ):
        # This receiver no longer accepts the subscribed event. A retry is
        # appropriate only after the receiver is configured again.
        old.config.event = []
        task = assign(api, seat)
        deliver(args, env)
        failed = deliveries(api, first)[task]
        assert failed["state"] == "failed" and failed["status"] == 400
        old.config.event = ["task.assigned"]
        browser = playwright.chromium.launch(executable_path=args.browser, headless=True)
        desk = Desk(args, browser, "Core")
        with desk.session(api.url, api.token) as page:
            root_ui = page.locator("#local-admin")
            panel = root_ui.locator(".local-page")
            picker = panel.get_by_role("combobox", name="Destination", exact=True)
            attempt = panel.locator(".hook-delivery")
            posts = []
            page.on("request", lambda req: posts.append(req.url)
                    if "/api/v1/hooks" in req.url and req.method == "POST" else None)

            def view(label):
                expect(root_ui).not_to_have_attribute("aria-busy", "true")
                expect(panel).not_to_contain_text(PRIVATE)
                assert page.evaluate("""() => [document.documentElement, ...document.querySelectorAll(
                    '.local-content, .local-page, .hook-overview, .hook-delivery, .hook-stats'
                )].every(el => el.scrollWidth <= el.clientWidth + 1)"""), label
                page.screenshot(path=args.directory / (label + ".png"), full_page=True)

            page.get_by_role("button", name="Administration", exact=True).press("Enter")
            root_ui.get_by_role("button", name="Event hooks", exact=True).press("Enter")
            expect(picker).to_have_value(first)
            expect(attempt.locator(".hook-state")).to_have_text("Failed")
            expect(panel.locator(".hook-keys")).to_be_hidden()
            view("needs-attention")
            for width in [375, 320]:
                page.set_viewport_size({"width": width, "height": 790})
                view("failed-" + str(width))
            picker.select_option(second)
            expect(picker).to_be_focused()
            expect(panel).to_contain_text("No visible deliveries")
            picker.select_option(first)
            expect(attempt.locator(".hook-state")).to_have_text("Failed")
            summary = attempt.locator(":scope > summary")
            tab_to(page, summary)
            page.keyboard.press("Enter")
            retry = attempt.get_by_role("button", name="Retry failed delivery")
            tab_to(page, retry)
            view("failed-action")

            def lose_reply(route):
                assert route.fetch().status == 204
                route.abort()

            target = api.url + f"/api/v1/hooks/{first}/deliveries/{failed['event']['delivery_id']}/retry"
            page.route(target, lose_reply, times=1)
            page.keyboard.press("Enter")
            expect(root_ui.locator(".notice")).to_contain_text("No confirmation received")
            expect(attempt.locator(".hook-state")).to_have_text("Pending")
            expect(picker).to_be_focused()
            expect(retry).to_have_count(0)
            assert posts == [target]
            assert deliveries(api, first)[task]["attempts"] == 1
            deliver(args, env)
            root_ui.get_by_role("button", name="Refresh", exact=True).press("Enter")
            expect(attempt.locator(".hook-state")).to_have_text("Verified")
            summary.press("Enter")
            expect(attempt.locator("pre")).to_be_hidden()
            attempt.get_by_text("Verified receipt and signed message", exact=True).press("Enter")
            expect(attempt.locator("pre")).to_be_visible()
            view("receipt")
            verified = deliveries(api, first)[task]
            verify(old, verified)
            assert verified["attempts"] == 2 and verified["body"] == failed["body"] and posts == [target]
            print("One retry despite reply loss; keyboard, receipt, destination switch and mobile widths passed.")
        browser.close()


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", type=int, required=True)
    cli.add_argument("--browser", help="Run the operator retry check instead of the restore exercise.")
    args = cli.parse_args()
    if not __debug__ or args.directory.resolve().is_relative_to(ROOT):
        cli.error("Use assertions and a new private directory outside the checkout.")
    os.umask(0o077)
    args.directory.mkdir(parents=True, mode=0o700)
    with database(args) as (env, token), TemporaryDirectory(dir=args.directory) as private:
        root = Path(private)
        key = root / "key"
        key.write_bytes(secrets.token_bytes(32))
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = str(key)
        env["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / "files")
        with serving(args.binary, env) as origin:
            check = check_desk if args.browser else exercise
            check(args, env, Api(origin, token), root)


if __name__ == "__main__":
    main()
