"""Exercise two private Enterprise binaries against one real database and both backups.

Use the test-only public verifier printed by installed_recovery.py --public-key
and key ID oe-restore-fixture for both builds. Never distribute those builds.
"""

import argparse
from contextlib import contextmanager
from copy import copy
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from urllib.parse import unquote, urlsplit
from uuid import uuid4

from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from playwright.sync_api import sync_playwright

from installed_recovery import KID, LICENSE, OIDC, RETENTION, Terms, fixture_signer
from pending_logins import Pending, Provider, interrupted_provider, login, provider
from saml_browser import DESK, PROVIDER, SAML, Desk, prepare, tls, wrap
from upgrade_directory import Directory
from upgrade_review import Paired, Review

from fixture_api import database, empty_database, serving
from preview_upgrade import Site


def build(binary):
    def inspect(*args):
        return json.loads(subprocess.check_output([binary, *args], timeout=60))

    verifier = inspect("license", "verifier")
    public = fixture_signer().public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)
    assert verifier["entitlement_key_id"] == KID
    assert verifier["entitlement_public_key_sha256"] == sha256(public).hexdigest()
    with binary.open("rb") as stream:
        digest = file_digest(stream, "sha256").hexdigest()
    print("Fixture binary SHA-256:", digest)
    return digest, inspect("migration-inventory")


def socket_directory(env):
    target = urlsplit(env["DATABASE_URL"])
    if target.hostname == "127.0.0.1":
        return None
    directory = Path(unquote(target.netloc.rsplit("@", 1)[-1]))
    assert directory.is_absolute() and (directory / ".s.PGSQL.5432").is_socket()
    return directory


class Local(Site):
    def __init__(self, root, idp, binary, env, origin, token):
        self.root, self.provider, self.binary = root, idp, binary
        self.env, self.origin, self.token = env, origin, token
        self.stack = SimpleNamespace(ip="127.0.0.1")
        self.api_port = urlsplit(origin).port
        assert urlsplit(origin).hostname == self.stack.ip

    def sql(self, query):
        target = urlsplit(self.env["DATABASE_URL"])
        host = socket_directory(self.env) or target.hostname
        assert re.fullmatch(r"/oe_eval_[a-f0-9]{32}", target.path)
        return subprocess.check_output([
            "psql", "-XqAt", "--no-password", "-h", str(host), "-p", str(target.port or 5432),
            "-U", target.username, "-d", target.path[1:], "-v", "ON_ERROR_STOP=1",
        ], env={**self.env, "PGPASSWORD": target.password or ""}, input=query, text=True, timeout=60).strip()

    def command(self, *args):
        subprocess.run([self.binary, *args], env=self.env, stdout=subprocess.DEVNULL, check=True, timeout=480)

    def credential(self, *args):
        output = self.root / str(uuid4())
        self.command(*args, "--token-file", output)
        token = output.read_text().strip()
        output.unlink()
        return token

    def check_schema(self, inventory):
        installed = self.sql("""SELECT json_agg(json_build_object('version',version,
            'sha384',CASE WHEN success THEN encode(checksum,'hex') END) ORDER BY version)
            FROM _sqlx_migrations""")
        assert json.loads(installed) == inventory
        activity = self.api("local/activity")
        assert activity["mode"] == "fixture" and not activity["attempts"] and not activity["day"]

    def configure(self, saml, employee):
        recovery = self.root / "config/recovery"
        recovery.write_text(self.token)
        base = self.provider.base
        config = self.root / "oidc.json"
        config.write_text(json.dumps({
            "issuer": base + "/example", "client_id": "installed-desk",
            "authorization_endpoint": PROVIDER + "/signin", "token_endpoint": base + "/token",
            "jwks_url": base + "/keys", "redirect_uri": DESK + OIDC + "callback",
        }))
        self.command("oidc", "--recovery-token-file", recovery, "configure", config)
        self.command("oidc", "--recovery-token-file", recovery, "bind", "verified-employee", employee)
        for command in (["configure", "/config/settings.json", "--certificate-file", "/config/signer.pem"],
                        ["bind", "worker-73", employee]):
            subprocess.run([*saml, *command], env=self.env, timeout=90, check=True)
        recovery.unlink()

    def check_pending(self, present):
        # Fail if a slow swap could explain a refusal by ordinary expiry.
        for name in ("oidc_challenges", "oidc_handoffs", "saml_challenges", "saml_handoffs"):
            condition = "EXISTS(SELECT FROM oe_" + name
            if present:
                condition += " WHERE expires_at>clock_timestamp()"
            assert self.sql("SELECT " + condition + ")") == ("t" if present else "f"), name

    def check_sessions(self, sessions, employee):
        for token in sessions:
            assert self.api("session", actor=token)["id"] == employee


@contextmanager
def running(root, idp, desk, binary, wrapper, env, token, inventory):
    runtime = {"PATH": os.environ["PATH"], "DATABASE_URL": env["DATABASE_URL"],
               "OPENEMPLOYEE_PASSKEY_ORIGIN": DESK, "OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT": "true"}
    with serving(wrapper, runtime) as origin:
        desk.upstream = urlsplit(origin).netloc
        site = Local(root, idp, binary, env, origin, token)
        site.check_schema(inventory)
        yield site
        assert not desk.failed.is_set()


def rehearsal(args, root, browser, desk, idp):
    original = copy(args)
    original.binary = args.previous or args.binary
    candidate, inventory = build(args.binary)
    previous_inventory = inventory
    if not args.restart_only:
        legacy, previous_inventory = build(args.previous)
        assert previous_inventory and previous_inventory == inventory[:len(previous_inventory)], "migration history changed"
        assert legacy != candidate, "the two builds must differ"
        print(f"Matching test verifier: schema {previous_inventory[-1]['version']} -> {inventory[-1]['version']}.")
    with database(original, fixture=True) as (env, token):
        socket = socket_directory(env)
        previous, saml = prepare(root, original.binary, socket)
        current, _ = wrap(root, args.binary, "updated-desk", socket)
        with running(root, idp, desk, original.binary, previous, env, token, previous_inventory) as site:
            terms = Terms(site)
            assert site.api(LICENSE, terms.term(1, end=7200))["state"] == "active"
            admin = site.api("session")["id"]
            team = Directory(site)
            site.configure(saml, team.employee)
            sessions = [login(site, flow) for flow in (SAML, OIDC)]
            site.check_sessions(sessions, team.employee)
            review = Review(site, browser)
            before = Pending(site)
            site.check_pending(True)
            site.command("backup", root / "before")
            print("Initial site: signed logins, directory and local access, masked offer and first archive.")
            # Make fresh, unexpired interrupted flows immediately before the
            # swap. A slow backup must never explain the refusal on upgrade.
            cutover = Pending(site)
        with running(root, idp, desk, args.binary, current, env, token, inventory) as site:
            site.check_pending(True)
            if args.restart_only:
                cutover.finish(site, team.employee)
            else:
                cutover.reject(site)
            site.check_sessions(sessions, team.employee)
            team.transitioned(site, args.restart_only)
            if args.restart_only:
                print("Same-build control only: pending sign-ins and term-bound tags survived restart.")
            else:
                print("Upgrade: old in-flight sign-ins and bare ETags refused; valid sessions and grants kept.")
            review.after_upgrade(site)
            upgraded = [login(site, flow) for flow in (SAML, OIDC)]
            site.check_sessions(upgraded, team.employee)
            paired = Paired(site, browser)
            after = Pending(site)
            site.check_pending(True)
            site.command("backup", root / "after")
            print("Updated: previous masked copy accepted once; new offer and pending logins archived.")
            # A pending renewal must not discard valid current proofs.
            active = Pending(site)
            state = site.api(LICENSE, terms.term(2, start=7200, end=14400))
            assert state["effective"]["revision"] == 1 and state["pending"]["revision"] == 2
        with running(root, idp, desk, args.binary, current, env, token, inventory) as site:
            site.check_pending(True)
            assert team.read(site, team.operator) == team.current
            active.finish(site, team.employee)
            paired.check_parent(site, 1)
            changed = Pending(site)
            assert site.api(LICENSE, terms.term(3, end=3600))["effective"]["revision"] == 3
            site.check_pending(True)
            changed.reject(site)
            team.reject(site, team.operator, team.current)
            for login_token in sessions + upgraded:
                site.api("session", actor=login_token, status=401)
            review.reader.request(f"{review.queue}/{review.later}/accept", review.later_proof, 409)
            paired.corrected()
            assert site.api("session")["id"] == admin
            latest = [login(site, flow) for flow in (SAML, OIDC)]
            site.check_sessions(latest, team.employee)
            print("Restart with renewal pending preserved login; correction denied stale flows, sessions, tags and offer.")
        for label, pending, newer in (("before", before, False), ("after", after, True)):
            with empty_database(args) as recovered:
                subprocess.run([args.binary, "restore", root / label], env=recovered,
                               check=True, timeout=480, stdout=subprocess.DEVNULL)
                recovery = root / "local-recovery"
                subprocess.run([args.binary, "recovery-session", "--administrator", admin,
                                "--token-file", recovery], env=recovered, check=True, timeout=90,
                               stdout=subprocess.DEVNULL)
                local = recovery.read_text().strip()
                recovery.unlink()
                with running(root, idp, desk, args.binary, current, recovered, local, inventory) as site:
                    assert site.api("session")["id"] == admin
                    assert site.api(LICENSE)["effective"]["revision"] == 1
                    assert site.sql("SELECT bool_and(paused) FROM seats; SELECT count(*) FROM leases") == "t\n0"
                    for old in [token, *sessions, *upgraded]:
                        site.api("session", actor=old, status=401)
                    site.check_pending(False)
                    paired.request("session", status=401)
                    pending.reject(site, restored=True)
                    site.api("enterprise/audit", status=409)
                    policy = site.api(RETENTION)["policy"]
                    assert policy["review_required"]
                    site.api(RETENTION, {"revision": policy["revision"],
                        "change": {"action": "reconcile", "reference": "RESTORE-157"}})
                    team.restored(site)
                    review.after_restore(site, browser, newer)
                    fresh = [login(site, flow) for flow in (SAML, OIDC)]
                    site.check_sessions(fresh, team.employee)
                    assert site.sql("SELECT bool_and(paused) FROM seats") == "t"
                    print(label + ": independent paused restore, local recovery and fresh grants only.")
        with running(root, idp, desk, args.binary, current, env, token, inventory) as site:
            assert site.api(LICENSE)["effective"]["revision"] == 3
            site.check_sessions(latest, team.employee)
            paired.check_parent(site, 3)
            assert team.versions(site) == team.stored
            team.read(site, team.operator)
            assert site.sql("SELECT count(*) FROM history WHERE event='quarantine.mask_accepted'") == "1"
            assert site.api(f"tasks/{review.task}")["task"]["revision"] == 2
            assert site.api(f"tasks/{review.second}")["task"]["revision"] == 1
            print("PASS: both restores left source sessions, directory, work and term intact.")
            team.interrupt(site)
            interrupted_provider(site, admin, team.employee)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--previous", type=Path, help="Earlier build with bare SCIM ETags and matching migration history")
    mode.add_argument("--restart-only", action="store_true", help="Positive control, not upgrade evidence")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--postgres", required=True, help="Disposable local Docker PostgreSQL container")
    connection = parser.add_mutually_exclusive_group(required=True)
    connection.add_argument("--port", type=int, help="Its published loopback port")
    connection.add_argument("--postgres-socket", action="store_true", help="Use a network-disabled socket fixture")
    parser.add_argument("--browser", type=Path, required=True)
    parser.add_argument("--directory", type=Path, required=True)
    options = parser.parse_args()
    options.directory = options.directory.resolve()
    if options.previous:
        options.previous = options.previous.resolve(strict=True)
    options.binary = options.binary.resolve(strict=True)
    if not __debug__ or options.directory.is_relative_to(Path(__file__).resolve().parents[2]):
        parser.error("use assertions and a private scratch directory outside the checkout")
    for key in list(os.environ):
        if key.startswith("OPENEMPLOYEE_") or key.startswith("PG") or key == "DATABASE_URL":
            del os.environ[key]
    os.umask(0o077)
    options.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    with TemporaryDirectory(dir=options.directory) as scratch:
        work = Path(scratch)
        with (provider() as identity, tls(work, DESK, Desk) as proxy,
              tls(work, PROVIDER, Provider, issuer=identity) as login_site, sync_playwright() as pw):
            browser = pw.chromium.launch(executable_path=options.browser, timeout=90000, args=[
                "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
                f"--host-resolver-rules=MAP desk.example.test 127.0.0.1:{proxy.server_port},"
                f"MAP login.identity.test 127.0.0.1:{login_site.server_port},MAP * ~NOTFOUND",
                "--ignore-certificate-errors-spki-list=" + proxy.pin + "," + login_site.pin,
            ])
            try:
                rehearsal(options, work, browser, proxy, identity)
            finally:
                browser.close()
