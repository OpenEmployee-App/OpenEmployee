"""Compiled Enterprise acceptance: two API replicas, simulated controllers and local signed reports."""

import argparse
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from uuid import UUID, uuid4

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from playwright.sync_api import expect, sync_playwright

from access_review_browser import database
from posture_browser import ROOT, button, capture, encode, passkey, policy_panel
from fixture_api import Api, RequestFailure
from passkeys import https
from supervision import fixture

HOST, SPARE = "build-01", "spare"
HOSTS = "enterprise/posture/hosts"


@contextmanager
def controller(args, env, name, disks):
    cmd = [args.binary, "workspace-controller", "--host", name, "--provider", "simulated",
           "--capacity", "1", "--warm-seconds", "0", "--simulation-root", disks]
    process = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL)
    try:
        yield
        assert process.poll() is None
    finally:
        if process.poll() is None:
            # SIGTERM now drains the controller. Exercise a real crash on
            # the managed host and an ordinary shutdown on the spare.
            if name == HOST:
                process.kill()
            else:
                process.terminate()
            try:
                code = process.wait(timeout=20)
                assert code == (-9 if name == HOST else 0), (name, code)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise


def administrator(args, env, label):
    # Seed only a principal, never a session, grant, posture decision or passkey.
    name = urlsplit(env["DATABASE_URL"]).path.removeprefix("/")
    assert re.fullmatch("oe_review_[a-f0-9]{32}", name)
    person = str(uuid4())
    subprocess.run(["docker", "exec", "-i", args.postgres, "psql", "-Xq", "-U", "postgres",
                    "-v", "ON_ERROR_STOP=1", "-v", "person=" + person, "-v", "name=" + label, "-d", name],
                   input="INSERT INTO principals(id,name,kind) VALUES(:'person',:'name','admin');",
                   text=True, check=True, timeout=20)
    with tempfile.TemporaryDirectory(dir=args.directory) as folder:
        output = Path(folder) / "setup"
        subprocess.run([args.binary, "recovery-session", "--administrator", person, "--token-file", output],
                       env=env, check=True, stdout=subprocess.DEVNULL, timeout=30)
        return output.read_text().strip()


class Reporter:
    def __init__(self, peer):
        assert urlsplit(peer).hostname == "127.0.0.1"
        self.client = build_opener(ProxyHandler({}))
        self.url = peer + "/api/v1/" + HOSTS + "/signals"
        self.key = Ed25519PrivateKey.generate()
        public = encode(self.key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw))
        self.identity = {"machine_id": str(uuid4()), "backend": "simulated", "image_sha256": "ba" * 32}
        self.rule = {"provider": "local-signals", "tenant": "north", "public_key": public,
                     "hosts": {HOST: self.identity}}

    def report(self, inventory, seconds=150, **overrides):
        now = datetime.now(UTC)
        row, = [r for r in inventory["hosts"] if r["host"] == HOST]
        assert row["controller_id"]
        claim = dict(self.identity, provider=self.rule["provider"], tenant=self.rule["tenant"], host=HOST,
                     organization=inventory["organization"], policy_revision=inventory["policy_revision"],
                     controller_id=row["controller_id"], verdict="compliant", observed_at=now.isoformat(),
                     expires_at=(now + timedelta(seconds=seconds)).isoformat())
        return dict(claim, **overrides)

    def send(self, report, expected=204):
        payload = encode(json.dumps(report, separators=(",", ":")).encode())
        signature = self.key.sign(("openemployee-workspace-v1." + payload).encode())
        envelope = {"payload": payload, "signature": encode(signature)}
        request = Request(self.url, data=json.dumps(envelope).encode(), headers={"Content-Type": "application/json"})
        try:
            with self.client.open(request, timeout=20) as response:
                actual = response.status
        except HTTPError as error:
            actual = error.code
            error.close()
        assert actual == expected, (actual, expected)


def wait_for(read, expected, label):
    until = time.monotonic() + 25
    while time.monotonic() < until:
        result = read()
        if expected(result):
            return result
        time.sleep(0.15)
    raise AssertionError("Timed out: " + label)


def refused(action, status):
    try:
        action()
    except RequestFailure as error:
        assert error.status == status, (error.status, status)
    else:
        raise AssertionError("Operation was not refused")


def publish(args, page, reporter):
    panel = policy_panel(page)
    settings = panel.locator(".workspace-rules")
    settings.locator(":scope > summary").press("Enter")
    settings.get_by_label("Require signed workspace checks").press("Space")
    for label, value in (("Host provider", reporter.rule["provider"]), ("Host tenant", reporter.rule["tenant"]),
                         ("Host public key", reporter.rule["public_key"]), ("Host name", HOST),
                         ("Machine ID", reporter.identity["machine_id"]), ("Image SHA-256", reporter.identity["image_sha256"])):
        settings.get_by_label(label, exact=True).fill(value)
    settings.get_by_role("combobox", name="Platform").select_option("simulated")
    button(panel, "Review changes").press("Enter")
    expect(panel).to_contain_text("Currently excluded: " + SPARE)
    panel.get_by_text("Allow " + HOST, exact=True).press("Enter")
    expect(panel.locator(".host-change dl")).to_contain_text(reporter.identity["image_sha256"])
    capture(args, page, panel, "publish")
    with page.expect_response("**/api/v1/enterprise/policy") as saved:
        button(panel, "Publish policy").press("Enter")
    assert saved.value.ok
    assert saved.value.json()["rules"]["workspace_proof"] == reporter.rule
    expect(panel).to_contain_text("Published revision 1.")
    return panel.locator(".host-status")


def exercise(args, env, peer, origin, token, browser, disks):
    operator = Api(peer, token)
    reporter = Reporter(peer)
    faults = []

    def api(path, data=None):
        return operator.call(path, data, prefix="")

    def admin_page(name):
        page = browser.new_page(ignore_https_errors=True, reduced_motion="reduce",
                                viewport={"width": 1360, "height": 880})
        page.set_default_timeout(20_000)
        page.on("pageerror", lambda _: faults.append("browser exception"))

        def block(route):
            faults.append("nonlocal request")
            route.abort()

        page.route(re.compile(r"^(?!" + re.escape(origin + "/") + ")"), block)
        page.goto(origin)
        page.locator("#token").fill(administrator(args, env, name))
        page.locator("#enter").press("Enter")
        expect(page.locator("#inbox-heading")).to_be_visible()
        passkey(page, name)
        return page

    org = api("enterprise/license")["organization_id"]
    assert api("enterprise/license", {"key": fixture(org)})["state"] == "active"
    seat, unassigned = [s["id"] for s in api("seats")["items"][:2]]
    path = "workspaces/" + seat
    power = disks / HOST / UUID(seat).hex / "powered"

    def hosts():
        return {row["host"]: row for row in api(HOSTS)["hosts"]}

    def report(**options):
        return reporter.report(api(HOSTS), **options)

    def wake(host=HOST):
        # An existing seat's affinity would reject reassignment before the host check.
        target = path if host == HOST else "workspaces/" + unassigned
        return api(target, {"host": host, "purpose": "code", "seconds": 900})

    def computer(running):
        expected = "running" if running else "off"
        wait_for(lambda: api(path), lambda view: view["state"] == expected and
                 view["active_leases"] == int(running), "workspace " + expected)
        assert power.exists() == running
        return int(power.read_text()) if running else None

    owner = admin_page("Policy publisher")
    reviewer = admin_page("Host reviewer")
    with controller(args, env, HOST, disks / HOST):
        wait_for(hosts, lambda page: all(page.get(name, {}).get("controller_id") for name in (HOST, SPARE)),
                 "registration of both controllers")
        assert all(row["state"] == "unmanaged" for row in hosts().values())
        wake()
        first = computer(True)
        status = publish(args, owner, reporter)
        assert api("enterprise/policy")["rules"]["workspace_proof"] == reporter.rule
        computer(False)
        status.locator(":scope > summary").press("Enter")
        expect(status.get_by_role("article", name=HOST)).to_contain_text("No current check")
        expect(status.get_by_role("article", name=SPARE)).to_contain_text("Not allowed")
        capture(args, owner, status, "unverified")
        refused(wake, 403)
        refused(lambda: wake(SPARE), 403)
        print("PASS: published in Chrome; running lease closed, unverified and unlisted controller denied.")

        reporter.send(report(machine_id=str(uuid4())), 403)
        good = report()
        reporter.send(good)
        reporter.send(good, 409)
        lease = wake()
        assert datetime.fromisoformat(lease["expires_at"]) <= datetime.fromisoformat(good["expires_at"])
        second = computer(True)
        assert second > first
        reporter.send(report(image_sha256="cd" * 32))
        assert hosts()[HOST]["state"] == "held"
        computer(False)
        refused(wake, 403)
        reporter.send(report())
        refused(wake, 403)
        fixed = hosts()[HOST]
        assert fixed["state"] == "held" and not fixed["can_release"]
        refused(lambda: api(HOSTS + "/" + HOST + "/release",
                            {"revision": fixed["revision"], "reference": "OPS/100"}), 409)
        button(status, "Refresh hosts").press("Enter")
        expect(status.get_by_role("article", name=HOST)).to_contain_text("On hold")
        expect(status.get_by_text("Review release")).to_have_count(0)
        capture(args, owner, status, "publisher")
        print("PASS: wrong machine and duplicate report refused; lease bounded; image drift shut down compute.")

        review = policy_panel(reviewer).locator(".host-status")
        review.locator(":scope > summary").press("Enter")
        release = review.get_by_text("Review release", exact=True)
        release.press("Enter")
        ref = review.get_by_label("Case reference")
        ref.fill("OPS/101")
        capture(args, reviewer, review, "hold-review")
        reviewer.set_viewport_size({"width": 320, "height": 880})
        reporter.send(report())
        with reviewer.expect_response("**/posture/hosts/*/release") as stale:
            button(review, "Release hold").press("Enter")
        assert stale.value.status == 409
        expect(review).to_contain_text("Host status changed")
        button(review, "Refresh hosts").press("Enter")
        release.press("Enter")
        ref.fill("OPS/102")
        delayed = report()
        with reviewer.expect_response("**/posture/hosts/*/release") as confirmed:
            button(review, "Release hold").press("Enter")
        assert confirmed.value.status == 204
        expect(review).to_contain_text("new signed check")
        assert hosts()[HOST]["state"] == "unknown"
        reporter.send(delayed, 409)
        refused(wake, 403)
        recovered = report()
        assert recovered["controller_id"] != delayed["controller_id"]
        reporter.send(recovered)
        button(review, "Refresh hosts").press("Enter")
        expect(review.get_by_role("article", name=HOST)).to_contain_text("Eligible")
        capture(args, reviewer, review, "recovered")
        wake()
        third = computer(True)
        assert third > second
        print("PASS: independent passkey review rejected stale revision, accepted current case, required new proof.")

    wait_for(hosts, lambda data: data[HOST]["state"] == "offline", "controller disconnect")
    refused(wake, 403)
    with controller(args, env, HOST, disks / HOST):
        restarted = wait_for(hosts, lambda data: data[HOST]["state"] == "unknown", "controller restart")
        assert restarted[HOST]["controller_id"] != recovered["controller_id"]
        reporter.send(recovered, 409)
        computer(False)
        refused(wake, 403)
        reporter.send(report())
        wake()
        assert computer(True) > third
        reporter.send(report(seconds=3))
        computer(False)
        assert hosts()[HOST]["state"] == "stale"
        refused(wake, 403)
        print("PASS: replacement controller rejected prior proof; shorter evidence expired a running lease.")
    assert not faults, faults


def check(args):
    with (database(args) as (env, token), https(args, env) as (_, peer, origin, _),
          tempfile.TemporaryDirectory(dir=args.directory) as folder, sync_playwright() as pw):
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND",
        ])
        expect.set_options(timeout=20_000)
        try:
            disks = Path(folder)
            with controller(args, env, SPARE, disks / SPARE):
                exercise(args, env, peer, origin, token, browser, disks)
        finally:
            browser.close()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screens", type=Path)
    args = cli.parse_args()
    if not __debug__ or any(p.resolve().is_relative_to(ROOT) for p in [args.directory, args.screens] if p):
        cli.error("Use assertions and private output outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    if args.screens:
        args.screens.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(args)
