"""Packaged Community ownership, departure and file recovery across schemas 121-123."""

import argparse
from contextlib import ExitStack, contextmanager
from datetime import UTC, datetime, timedelta
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import ssl
import subprocess
import tempfile
import threading
from uuid import UUID, uuid4

from playwright.sync_api import expect, sync_playwright

from preview_upgrade import ROOT, Bundle, Site, Stack, docker


def uid():
    return str(uuid4())


# Run a single synthetic relay inside the API's isolated network namespace.
# No browser, application credentials or company data leave the local stack.
RECEIVER = """
from http.server import BaseHTTPRequestHandler, HTTPServer
import json, os
class Mail(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["content-length"])))
        assert self.path == "/deliver" and data["purpose"] == "artifact_download"
        assert self.headers["Authorization"] == "Bearer " + os.environ["OE_TEST_RELAY"]
        assert data["recipient"] == "casey@example.org"
        self.send_response(204)
        self.end_headers()
        print(data["code"], flush=True)
with HTTPServer(("127.0.0.1", 18433), Mail) as r:
    print("ready", flush=True)
    r.timeout = 25
    r.handle_request()
"""


class Sharing:
    def __init__(self, site, task, python_image):
        self.image = docker("image", "inspect", "--format", "{{.Id}}", python_image)
        self.contents = b"Independent published delivery record.\n"
        headers = {"Authorization": "Bearer " + site.token, "Content-Type": "application/octet-stream"}
        status, _, body = site.request(site.api_port, "/api/v1/artifacts?task=" + task + "&label=Delivery.txt",
                                      headers, self.contents, "POST")
        assert status == 201, status
        self.file = json.loads(body)["id"]
        self.path = "artifacts/" + self.file
        published = site.api(self.path + "/publish", {"audience": "team"})
        assert published["sha256"] == hashlib.sha256(self.contents).hexdigest()
        relay = self.connect(site)
        self.waiting = self.link(site)
        self.unused = self.link(site)
        self.code = self.challenge(site, self.waiting, relay)

    def connect(self, site):
        secret = secrets.token_hex(24)
        site.api("artifact-delivery", {"endpoint": "http://127.0.0.1:18433/deliver",
                                       "credential": secret}, status=204)
        assert site.sql("SELECT count(*) FROM external_delivery WHERE secret IS NOT NULL;") == "1"
        return secret

    def link(self, site, expected=201):
        link = site.api(self.path + "/external-link", {"recipient": "casey@example.org", "days": 1},
                        status=expected)
        if expected == 201:
            assert re.fullmatch(r"/shared/[0-9a-f]{64}", link["path"])
            return "/api/v1" + link["path"]

    def challenge(self, site, link, relay):
        api = site.stack.compose("ps", "-q", "api").decode().strip()
        name = "oe-mail-" + secrets.token_hex(8)
        args = ["docker", "run", "--rm", "--name", name, "--pull", "never", "--read-only", "--cap-drop=ALL",
                "--user", "65534:65534", "--security-opt", "no-new-privileges", "--log-driver", "none",
                "--network", "container:" + api, "--memory", "96m", "--cpus", "0.25",
                "-e", "OE_TEST_RELAY", self.image, "python", "-B", "-u", "-c", RECEIVER]
        with subprocess.Popen(args, env=dict(os.environ, OE_TEST_RELAY=relay), stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True) as mail:
            try:
                assert mail.stdout.readline().strip() == "ready", "isolated relay did not start"
                assert site.request(site.api_port, link + "/challenge", method="POST")[0] == 204
                response, _ = mail.communicate(timeout=35)
                assert mail.returncode == 0 and re.fullmatch("[0-9a-f]{8}", response.strip())
                return response.strip()
            finally:
                if mail.poll() is None:
                    subprocess.run(["docker", "rm", "-f", name], capture_output=True, timeout=20)

    def download(self, site, link, code, expected):
        status, _, body = site.request(site.api_port, link + "/download",
            {"Content-Type": "application/json"}, json.dumps({"code": code}).encode(), "POST")
        assert status == expected, ("download", status, expected)
        if expected == 200:
            assert body == self.contents

    def original(self, site):
        code, _, body = site.request(site.api_port, "/api/v1/" + self.path,
                                     {"Authorization": "Bearer " + site.token})
        assert code == 200 and body == self.contents

    def check_source(self, site):
        self.original(site)
        assert site.sql("""SELECT count(*) FROM external_delivery WHERE secret IS NOT NULL;
            SELECT count(*) FROM artifact_links WHERE revoked_at IS NULL;
            SELECT count(*) FROM artifact_links WHERE code_hash IS NOT NULL
                AND code_expires_at>clock_timestamp();""") == "1\n2\n1"
        # The schema 121 image predates the recipient-list endpoint.
        if site.stack.bundle.inventory[-1]["version"] >= 123:
            assert len(site.api(self.path + "/external-links")["items"]) == 2

    def check_recovery(self, site):
        self.original(site)
        assert site.sql("""SELECT count(*) FROM external_delivery;
            SELECT count(*) FROM artifact_links WHERE revoked_at IS NOT NULL
               AND code_hash IS NULL AND code_expires_at IS NULL;""") == "0\n2"
        assert site.api(self.path + "/external-links")["status"] == "unconfigured"
        self.link(site, 409)
        self.download(site, self.waiting, self.code, 409)
        relay = self.connect(site)
        self.download(site, self.waiting, self.code, 404)
        assert site.request(site.api_port, self.unused + "/challenge", method="POST")[0] == 404
        fresh = self.link(site)
        assert fresh not in (self.waiting, self.unused)
        code = self.challenge(site, fresh, relay)
        self.download(site, fresh, code, 200)
        self.download(site, fresh, code, 404)
        print("Published bytes survived. Prior relay, unused link and pending code stayed withdrawn. "
              "A new relay, link and code allowed exactly one download.")


@contextmanager
def desktop(tmp):
    """Forward one private HTTPS hostname to the selected installed API."""
    errors = []

    class Desk(ThreadingHTTPServer):
        # Drain every browser request while the Compose API is still up.
        daemon_threads = False

        def handle_error(self, *args):
            errors.append("loopback proxy request failed")

    class Proxy(BaseHTTPRequestHandler):
        timeout = 15

        def log_message(self, *args):
            pass

        def handle_api(self):
            site = self.server.site
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            status, headers, data = site.request(site.api_port, self.path, dict(self.headers), body, self.command)
            self.send_response(status)
            for name, value in headers.items():
                if name.lower() not in {"content-length", "transfer-encoding", "connection"}:
                    self.send_header(name, value)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = do_PUT = do_DELETE = handle_api

    cert, key = tmp / "desk.crt", tmp / "desk.key"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=desk.example.test", "-addext", "subjectAltName=DNS:desk.example.test",
                    "-keyout", key, "-out", cert], check=True, stderr=subprocess.DEVNULL)
    with Desk(("127.0.0.1", 0), Proxy) as server:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(cert, key)
        server.origin = f"https://desk.example.test:{server.server_port}"
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()
    assert not errors, errors


@contextmanager
def publisher(site, desk, browser, admin, recipient):
    """The second person uses the shipped passkey flow, not a seeded identity."""
    desk.site = site
    path = "/tmp/" + uid() + ".invite"
    site.cli("passkey-invitation", "--origin", desk.origin, "--administrator", admin,
             "--employee", recipient, "--token-file", path)
    invite = site.stack.compose("exec", "-T", "api", "cat", path).decode().strip()
    with sync_playwright() as pw:
        chrome = pw.chromium.launch(executable_path=browser, args=[
            "--host-resolver-rules=MAP desk.example.test 127.0.0.1,MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu"])
        try:
            page = chrome.new_page(ignore_https_errors=True, viewport={"width": 1360, "height": 900})
            page.route("**/*", lambda r: r.continue_() if r.request.url.startswith(desk.origin + "/") else r.abort())
            page.set_default_timeout(15000)
            device = page.context.new_cdp_session(page)
            device.send("WebAuthn.enable")
            device.send("WebAuthn.addVirtualAuthenticator", {"options": {
                "protocol": "ctap2", "transport": "usb", "hasResidentKey": True,
                "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True}})
            page.goto(desk.origin)
            def button(label):
                return page.get_by_role("button", name=label, exact=True)
            button("Invitation or recovery code").click()
            page.get_by_label("Invitation or recovery code", exact=True).fill(invite)
            page.get_by_label("Passkey name").fill("Operations fixture")
            button("Create passkey").click()
            button("I saved my codes").click()
            page.locator("#passkey-login").click()
            expect(page.locator("#inbox-heading")).to_be_visible()
            button("Knowledge").click()
            yield page, button
            page.wait_for_load_state("networkidle")
        finally:
            chrome.close()


def session(site, person):
    return site.api(f"employees/{person}/session", {})["token"]


def employee(site, name):
    return str(UUID(site.api("employees", {"label": name})["id"]))


def leave(site, person):
    row = next(item for item in site.api("local/access")["people"] if item["id"] == person)
    assert site.api(f"local/employees/{person}/departure", {
        "expected_revision": row["local_revision"], "confirm_name": row["name"]},
        method="PUT") == {"id": person, "closed": True}


class Collection:
    def __init__(self, site, label, reader, publisher=None, owner=None):
        self.cid = uid()
        self.root = "knowledge/collections/" + self.cid
        site.api("knowledge/collections", {"id": self.cid, "label": label}, actor=owner)
        for revision, person in enumerate([reader, publisher], 1):
            if person:
                result = site.api(f"{self.root}/members/{person}?revision={revision}",
                    {"principal_id": person, "can_publish": person == publisher, "can_delegate": False},
                    actor=owner, method="PUT")
                assert result["generation"] == revision + 1
        self.term = "DELIVERY-" + uuid4().hex[:8]
        self.digest = site.api(self.root + "/documents", {"expected_revision": 0, "document": {
            "external_id": self.term, "title": label, "authority": "record", "source_revision": "v1",
            "records": [{"locator": "Section 1", "text": "Keep the receiving report for twelve months."}]}},
            actor=owner)["digest"]
        self.citation = self.search(site, session(site, reader))

    def search(self, site, actor, *, denied=False):
        rows = site.api("knowledge/search", {"query": self.term, "collection_id": self.cid}, actor=actor)
        if denied:
            assert not rows
            return None
        row, = rows
        assert row["digest"] == self.digest
        assert site.api("knowledge/citations/" + row["citation_id"], actor=actor)["digest"] == self.digest
        return row["citation_id"]

    def retained(self, site, reader):
        assert self.search(site, reader) == self.citation

    def offer(self, site, recipient):
        page = site.api(self.root + "/directory", {})
        choice = next(row for row in page["items"] if row["principal_id"] == recipient)
        request = {"id": uid(), "action": "offer", "generation": page["generation"],
                   "selection": choice["selection"], "recipient": recipient}
        self.route = self.root + "/ownership"
        receipt = site.api(self.route, request)
        assert receipt["state"] == "pending" and receipt["id"] == request["id"]
        assert site.api(self.route, request) == receipt
        self.decision = {"id": receipt["id"], "action": "accept", "generation": receipt["generation"]}


class Scenario:
    def __init__(self, source, args):
        self.source = site = source
        self.args = args
        reports = json.loads(site.cli("demo"))
        assert len(reports) == 3 and all(r["receipts"][0]["verified"] for r in reports)
        site.session()
        self.admin = str(UUID(site.sql("SELECT id FROM principals WHERE kind='admin';")))
        self.seat = str(UUID(site.sql("SELECT id FROM seats WHERE role='billing';")))
        self.body = {"seat_id": self.seat, "title": "Keep this delivery open",
                     "input": {"resource": "demo/billing/owner", "field": "status", "value": "verified",
                               "expected_revision": 0}}
        self.key = uid()
        self.task = site.api("tasks", self.body, key=self.key, status=202)["id"]
        self.promise = site.api("commitments", {"task_id": self.task, "outcome": "Confirm the shipment",
            "due_at": (datetime.now(UTC) + timedelta(days=2)).isoformat()})
        self.sharing = Sharing(site, self.task, args.python_image)
        self.reader = employee(site, "Institutional reader")
        self.publisher = employee(site, "Incoming publisher")
        self.reader_login = session(site, self.reader)
        self.temporary = session(site, self.publisher)
        self.accepted = Collection(site, "Receiving", self.reader, self.publisher)
        self.pending = Collection(site, "Stock checks", self.reader, self.publisher)
        self.departures = []
        self.depart("Legacy", upgraded=False)
        self.legacy = self.snapshot = site.snapshot()
        self.work(site)
        self.sharing.check_source(site)
        print("121: closed owner still has a membership row. Independent reader can cite the original. "
              "Queued task, commitment, three receipts, published file, email code and unused link saved.")

    def work(self, site, expected=None):
        assert site.snapshot() == (expected or self.snapshot)
        assert site.api("tasks", self.body, key=self.key, status=202)["id"] == self.task
        assert self.promise in site.api("commitments")["items"]
        assert site.sql("SELECT count(*) FROM receipts WHERE verified; SELECT count(*) FROM model_calls;") == "3\n0"

    def depart(self, label, *, upgraded):
        site = self.source
        person = employee(site, label + " owner")
        token = session(site, person)
        collection = Collection(site, label + " dispatch", self.reader, owner=token)
        site.api(f"seats/{self.seat}/requesters", {"employee_id": person, "allowed": True})
        task = site.api("tasks", {"seat_id": self.seat, "title": label + " request", "input": {}},
                        actor=token, status=202)["id"]
        leave(site, person)
        site.api("knowledge/collections", actor=token, status=401)
        assert site.api("tasks/" + task)["task"]["id"] == task
        replacement = employee(site, label + " owner")
        assert replacement != person
        collection.search(site, session(site, replacement), denied=True)
        collection.retained(site, self.reader_login)
        assert site.sql(f"SELECT count(*) FROM knowledge_members WHERE principal_id='{person}';") == (
            "0" if upgraded else "1")
        self.departures.append((collection, person, replacement, task))

    def records(self, site, reader, count):
        for collection, person, replacement, task in self.departures[:count]:
            assert site.sql(f"""SELECT count(*) FROM knowledge_members WHERE principal_id='{person}';
                SELECT count(*) FROM knowledge_collections WHERE id='{collection.cid}'
                 AND owner_id='{person}' AND owner_withdrawn_at IS NOT NULL;
                SELECT count(*) FROM tasks WHERE id='{task}' AND requester_id='{person}' AND state='queued';""") == "0\n1\n1"
            collection.retained(site, reader)
            collection.search(site, session(site, replacement), denied=True)
            collection.search(site, site.token, denied=True)
        self.accepted.retained(site, reader)
        self.pending.retained(site, reader)

    def handoff(self, desk):
        site = self.source
        self.work(site)
        self.sharing.check_source(site)
        self.records(site, self.reader_login, 1)
        self.depart("Current", upgraded=True)
        self.snapshot = site.snapshot()
        self.records(site, self.reader_login, 2)
        print("123: old and new owner grants ended. Separate records, citations and both former requesters' "
              "tasks survived. Neither a same-name replacement nor an administrator inherited access.")

        for collection in [self.accepted, self.pending]:
            collection.offer(site, self.publisher)
            site.api(collection.route, collection.decision, actor=self.temporary, status=403)
            site.api(collection.route, collection.decision, status=403)
        with publisher(site, desk, self.args.browser, self.admin, self.publisher) as (page, button):
            page.locator(".knowledge-filters select").first.select_option(self.accepted.cid)
            button("Collection ownership").click()
            with page.expect_response(lambda r: r.url.endswith(self.accepted.route) and
                                      r.request.method == "POST") as reply:
                button("Accept ownership").click()
            assert reply.value.ok
            receipt = reply.value.json()
            assert receipt["id"] == self.accepted.decision["id"] and receipt["state"] == "accepted"
            assert receipt["generation"] == self.accepted.decision["generation"] + 1
            expect(button("Collection access")).to_be_visible()
        site.api(self.accepted.route, status=403)
        self.accepted.search(site, site.token, denied=True)
        self.records(site, self.reader_login, 2)
        self.check_offers(site, "pending")
        print("Handoff: temporary and self-acceptance rejected. A Chrome virtual passkey accepted one "
              "offer through the packaged desk. The other remained pending.")

    def check_offers(self, site, pending_state):
        offered = self.pending.decision["id"]
        accepted = self.accepted.decision["id"]
        assert site.sql(f"""SELECT count(*) FROM knowledge_ownership_offers
            WHERE id='{accepted}' AND state='accepted' AND ended_at IS NOT NULL;
            SELECT count(*) FROM knowledge_ownership_offers
            WHERE id='{offered}' AND state='{pending_state}' AND (ended_at IS NULL)=(state='pending');
            SELECT count(*) FROM knowledge_collections WHERE id='{self.accepted.cid}'
            AND owner_id='{self.publisher}' AND generation={self.accepted.decision['generation'] + 1};
            SELECT count(*) FROM knowledge_collections WHERE id='{self.pending.cid}'
            AND owner_id='{self.admin}' AND generation={self.pending.decision['generation']};""") == "1\n1\n1\n1"
        view = site.api(self.pending.route)
        assert view["owned"] and (view["offer"] is None) == (pending_state == "invalidated")

    def restore(self, replica, desk, path):
        replica.restore(path)
        assert replica.sql("""SELECT count(*) FROM seats WHERE paused;
            SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
            SELECT count(*) FROM leases; SELECT count(*) FROM knowledge_ownership_offers
            WHERE state='pending';""") == "3\n0\n0\n0"
        assert json.loads(replica.cli("fixture-executor", "--once")) == "idle"
        replica.session(self.admin)
        for old in [self.source.token, self.reader_login]:
            replica.api("session", actor=old, status=401)
        legacy = path == "before"
        self.work(replica, self.legacy if legacy else self.snapshot)
        self.records(replica, session(replica, self.reader), 1 if legacy else 2)
        if legacy:
            assert replica.sql("SELECT count(*) FROM knowledge_ownership_offers;") == "0"
            assert replica.api(self.accepted.route)["owned"]
        else:
            self.check_offers(replica, "invalidated")
            request = dict(self.pending.decision, action="cancel")
            replica.api(self.pending.route, request, status=409)
            replica.api(self.accepted.route, status=403)
            with publisher(replica, desk, self.args.browser, self.admin, self.publisher) as (page, button):
                choice = page.locator(".knowledge-filters select").first
                choice.select_option(self.accepted.cid)
                expect(button("Collection access")).to_be_visible()
                choice.select_option(self.pending.cid)
                button("Collection ownership").click()
                expect(page.get_by_role("dialog")).to_contain_text("No pending offer")
            print("123 restore: fresh passkey confirmed accepted ownership; the open offer was "
                  "invalidated and its old ID returned conflict.")
        self.sharing.check_recovery(replica)
        self.work(replica, self.legacy if legacy else self.snapshot)
        print(path + ": restored paused and old sessions withdrawn. Tasks, commitment, "
              "receipt history, independent grants, original citations and file bytes matched.")


def check(args):
    old = Bundle(args.previous, args.previous_digest)
    new = Bundle(args.candidate, args.digest)
    assert re.fullmatch("[0-9a-f]{40}", args.revision) and new.revision == args.revision
    assert old.images["database"] == new.images["database"] and old.inventory[-1]["version"] == 121
    expected = old.inventory.copy()
    for version, name in [(122, "knowledge_departure"), (123, "collection_ownership")]:
        path = ROOT / f"crates/store/migrations/{version:04d}_{name}.sql"
        expected.append({"version": version, "sha384": hashlib.sha384(path.read_bytes()).hexdigest()})
    assert new.inventory[:len(expected)] == expected
    with tempfile.TemporaryDirectory(dir=args.scratch) as folder, ExitStack() as cleanup, desktop(Path(folder)) as desk:
        stack = Stack(old, Path(folder))
        stack.env["OPENEMPLOYEE_PASSKEY_ORIGIN"] = desk.origin
        cleanup.callback(stack.close)
        db = stack.install(old)
        source = Site(stack)
        source.start()
        case = Scenario(source, args)
        source.backup("before")
        archive = stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-cf", "-", "before")
        assert stack.install(new) == db
        source.start()
        case.handoff(desk)
        source.backup("after")
        stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=archive)
        for index, label in enumerate(["before", "after"], 1):
            case.restore(Site(stack, index), desk, label)
        case.work(source)
        case.check_offers(source, "pending")
        case.sharing.check_source(source)
        case.sharing.download(source, case.sharing.waiting, case.sharing.code, 200)
        print("Source: open offer unaffected. Original code still worked on the source alone.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--previous", required=True, type=Path)
    cli.add_argument("--previous-digest", required=True)
    cli.add_argument("--candidate", required=True, type=Path)
    cli.add_argument("--digest", required=True)
    cli.add_argument("--revision", required=True)
    cli.add_argument("--scratch", required=True, type=Path)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--python-image", default="python:3.12-slim-bookworm")
    if not __debug__:
        cli.error("keep Python assertions enabled")
    check(cli.parse_args())
