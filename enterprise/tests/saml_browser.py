"""Exercise the real Enterprise SAML routes in Chrome across two loopback TLS sites."""

import argparse
from base64 import b64decode, b64encode
from contextlib import contextmanager
from hashlib import sha256
from html import escape
import http.client
import http.server
import json
import os
from pathlib import Path
import re
import shlex
import ssl
import subprocess
import sys
import tempfile
import threading
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4
from xml.etree import ElementTree
import zlib

from cryptography import x509
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, database, serving
from supervision import fixture


ROOT = Path(__file__).resolve().parents[2]
DESK = "https://desk.example.test"
PROVIDER = "https://login.identity.test"
SAML = "/api/v1/enterprise/saml/"
SIGN_IN = PROVIDER + "/login"
ACS = DESK + SAML + "callback"
SP = DESK + "/saml"
# Entity identifiers are opaque; the IdP's login service is deliberately on
# a different registrable domain from the desk, not another port or subdomain.
ISSUER = "https://idp.example.test/issuer"
CONTEXT = "urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport"


def prepare(directory, binary, pg_socket=None):
    """Only the verifier class is mounted into the service's private namespace."""
    classes = directory / "verifier"
    signing = directory / "signing"
    config = directory / "config"
    for path in (classes, signing, config):
        path.mkdir(mode=0o700)
    java = ROOT / "enterprise/saml"
    opts = ["-J-XX:-UsePerfData", "-J-Djava.io.tmpdir=" + str(directory)]
    for dest, source in [(classes, "SamlVerifier.java"), (signing, "tests/FixtureIdp.java")]:
        subprocess.run(["javac", *opts, "--release", "17", "-d", dest, java / source],
                       check=True, timeout=30)
    subprocess.run(["keytool", *opts, "-genkeypair", "-alias", "synthetic", "-storetype", "PKCS12",
                    "-keystore", signing / "fixture.p12", "-keyalg", "RSA", "-keysize", "2048",
                    "-storepass", "fixture-only", "-validity", "1", "-dname", "CN=synthetic.example.test"],
                   capture_output=True, check=True, timeout=30)
    cert, _ = assertion(signing, "_setup")
    (config / "signer.pem").write_text(ssl.DER_cert_to_PEM_cert(b64decode(cert, validate=True)))
    (config / "settings.json").write_text(json.dumps({
        "idp_entity_id": ISSUER, "sp_entity_id": SP, "sso_endpoint": SIGN_IN, "callback": ACS,
        "authn_context": CONTEXT, "require_signed_response": True,
    }))
    return wrap(directory, binary, "desk", pg_socket)


def wrap(directory, binary, name, pg_socket=None):
    """Restart a different binary with the same fixture IdP and verifier."""
    classes, config = directory / "verifier", directory / "config"
    # The application uses a fixed production verifier path. Mount it for this
    # process only; do not add a runtime override or modify the host's /usr.
    wrapper = directory / name
    command = ["bwrap", "--die-with-parent", "--unshare-pid", "--proc", "/proc", "--dev", "/dev",
               "--tmpfs", "/tmp", "--ro-bind", "/usr/bin", "/usr/bin", "--ro-bind", "/etc", "/etc",
               "--ro-bind", "/usr/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu",
               "--ro-bind", "/usr/lib/jvm", "/usr/lib/jvm", "--ro-bind", "/usr/lib64", "/usr/lib64",
               "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
               "--ro-bind", str(classes), "/usr/lib/openemployee/saml", "--ro-bind", str(binary), "/desk"]
    if pg_socket:
        # The validated, network-disabled PostgreSQL fixture is reached via
        # its own socket rather than a published host port.
        assert (pg_socket / ".s.PGSQL.5432").is_socket()
        command.extend(["--ro-bind", str(pg_socket), str(pg_socket)])
    wrapper.write_text("#!/bin/sh\nexec " + shlex.join(command) + ' /desk "$@"\n')
    wrapper.chmod(0o700)
    return wrapper, [*command, "--ro-bind", str(config), "/config", "/desk", "saml",
                     "--recovery-token-file", "/config/recovery"]


def assertion(signing, request):
    output = subprocess.run([
        "java", "-XX:-UsePerfData", "-XX:ActiveProcessorCount=1", "-Djava.io.tmpdir=" + str(signing),
        "-cp", signing, "FixtureIdp", signing / "fixture.p12", request, "ok", uuid4().hex,
    ], capture_output=True, text=True, check=True, timeout=15)
    cert, message = output.stdout.splitlines()
    return cert, message


class Handler(http.server.BaseHTTPRequestHandler):
    # Never put RelayState, the request, or a form body in server logs.
    def log_message(self, *args):
        pass

    def fail(self):
        self.server.failed.set()
        self.send_error(500, "Local fixture failed")


class Provider(Handler):
    def do_GET(self):
        try:
            url = urlsplit(self.path)
            if url.path != "/login":
                return self.send_error(404)
            assert self.headers["Host"] == urlsplit(PROVIDER).hostname
            assert self.headers["Sec-Fetch-Site"] == "cross-site"
            assert not any(self.headers.get(h) for h in ("Authorization", "Cookie", "Referer"))
            inputs = parse_qs(url.query, strict_parsing=True)
            assert set(inputs) == {"RelayState", "SAMLRequest"}
            relay, = inputs["RelayState"]
            request, = inputs["SAMLRequest"]
            assert re.fullmatch(r"[a-f0-9]{64}", relay)
            decoded = zlib.decompress(b64decode(request, validate=True), -15)
            xml = ElementTree.fromstring(decoded)
            assert xml.tag == "{urn:oasis:names:tc:SAML:2.0:protocol}AuthnRequest"
            assert xml.findtext("{urn:oasis:names:tc:SAML:2.0:assertion}Issuer") == SP
            assert xml.attrib["Destination"] == SIGN_IN
            assert xml.attrib["AssertionConsumerServiceURL"] == ACS
            assert xml.attrib["ProtocolBinding"].endswith(":HTTP-POST")
            assert re.fullmatch(r"_[a-f0-9]{32}", xml.attrib["ID"])
            _, message = assertion(self.server.signing, xml.attrib["ID"])
            body = (
                '<!doctype html><title>Local identity provider</title>'
                f'<form method="post" action="{ACS}">'
                f'<input type="hidden" name="RelayState" value="{escape(relay)}">'
                f'<input type="hidden" name="SAMLResponse" value="{escape(message)}">'
                '<button>Continue as fixture employee</button></form>'
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except Exception:
            self.fail()


class Desk(Handler):
    def forward(self):
        upstream = http.client.HTTPConnection(self.server.upstream, timeout=15)
        try:
            assert self.headers["Host"] == urlsplit(DESK).hostname
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            if self.path == SAML + "callback":
                assert self.command == "POST"
                assert self.headers["Sec-Fetch-Site"] == "cross-site"
                assert "__Host-oe-saml-state=" in self.headers.get("Cookie", "")
                assert not self.headers.get("Authorization")
            if self.path == SAML + "complete":
                assert self.command == "POST" and not body
                assert self.headers["Sec-Fetch-Site"] == "same-origin"
                assert self.headers["X-OpenEmployee-Login"] == "complete"
                assert not self.headers.get("Authorization")
            upstream.request(self.command, self.path, body, dict(self.headers))
            response = upstream.getresponse()
            raw = response.read()
            if self.path == SAML + "callback" and response.status == 303:
                assert response.getheader("Location") == "/#saml"
                cookies = response.getheader("Set-Cookie")
                assert "__Host-oe-saml-handoff=" in cookies and "Secure; HttpOnly; SameSite=Strict" in cookies
                if self.server.before_return:
                    callback, self.server.before_return = self.server.before_return, None
                    callback()
            if self.path == SAML + "complete" and response.status == 200:
                assert "__Host-oe-saml-handoff=" in self.headers.get("Cookie", "")
                assert response.getheader("Cache-Control") == "no-store"
            self.send_response(response.status)
            for key, value in response.getheaders():
                if key.lower() not in ("content-length", "transfer-encoding", "connection"):
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
        except (ConnectionResetError, BrokenPipeError):
            pass  # Chrome cancels in-flight assets as the login navigates.
        except Exception:
            self.fail()
        finally:
            upstream.close()

    do_GET = do_POST = do_DELETE = do_PUT = forward


@contextmanager
def tls(directory, origin, handler, **attributes):
    host = urlsplit(origin).hostname
    cert, key = directory / (host + ".pem"), directory / (host + ".key")
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=" + host, "-addext", "subjectAltName=DNS:" + host,
                    "-keyout", key, "-out", cert], check=True, capture_output=True, timeout=15)
    public = x509.load_pem_x509_certificate(cert.read_bytes()).public_key()
    spki = public.public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        server.pin = b64encode(sha256(spki).digest()).decode()
        server.failed = threading.Event()
        server.before_return = None
        for name, value in attributes.items():
            setattr(server, name, value)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(cert, key)
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def access(page):
    expect(page.locator("#account-name")).to_have_text("Fixture employee")
    expect(page.locator("#account-kind")).to_have_text("Employee")
    assert page.url == DESK + "/"
    assert not page.evaluate("document.cookie || location.hash || localStorage.length || sessionStorage.length")
    assert not [cookie for cookie in page.context.cookies() if "saml" in cookie["name"]]
    with page.expect_response(DESK + "/api/v1/local/sessions") as sessions:
        page.locator("#account").click()
    summary = sessions.value.json()
    assert summary["current"]["method"] == "saml" and not summary["independently_verified"]
    signins = page.locator("#sign-ins")
    expect(signins).to_contain_text("Company SSO (SAML)")
    page.get_by_role("button", name="My access", exact=True).click()
    expect(signins).to_contain_text("cannot authorize use of your personal app access")
    assert not re.search(r"oe_[a-f0-9]{64}|worker-73|SAMLResponse|RelayState", page.locator("body").inner_text())
    page.locator("#leave").click()
    expect(page.locator("#token")).to_be_visible()
    assert "Fixture employee" not in page.locator("body").inner_text()


def enroll(page, invitation):
    client = page.context.new_cdp_session(page)
    client.send("WebAuthn.enable")
    client.send("WebAuthn.addVirtualAuthenticator", {"options": {
        "protocol": "ctap2", "transport": "usb", "hasResidentKey": True,
        "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True,
    }})
    page.get_by_role("button", name="Invitation or recovery code").click()
    page.get_by_label("Invitation or recovery code", exact=True).fill(invitation)
    page.get_by_label("Passkey name").fill("Virtual fixture key")
    page.get_by_role("button", name="Create passkey", exact=True).click()
    expect(page.get_by_label("Single-use recovery codes")).to_be_visible()
    page.get_by_role("button", name="I saved my codes").click()
    page.locator("#passkey-login").click()
    expect(page.locator("#account-name")).to_have_text("Fixture employee")
    page.locator("#account").click()
    expect(page.locator("#sign-ins")).to_contain_text("Passkey /")
    page.locator("#leave").click()
    expect(page.locator("#token")).to_be_visible()


def browser_checks(page, desk, provider, invalidate, invite):
    errors = []
    page.on("pageerror", lambda _: errors.append("page error"))

    def only_local(route):
        if route.request.url.startswith((DESK + "/", PROVIDER + "/")):
            return route.continue_()
        errors.append("unexpected network request")
        route.abort()

    page.route("**/*", only_local)
    page.set_default_timeout(15000)
    expect.set_options(timeout=15000)

    def sign_in(before_submit=None):
        page.goto(DESK)
        expect(page.locator("#company-saml")).to_have_text("Sign in with your company")
        expect(page.locator("#company-sign-in")).to_be_hidden()
        page.locator("#company-saml").click()
        expect(page.get_by_role("button", name="Continue as fixture employee")).to_be_visible()
        assert page.url.startswith(SIGN_IN + "?")
        state, = [c for c in page.context.cookies() if c["name"] == "__Host-oe-saml-state"]
        assert state["secure"] and state["httpOnly"] and state["sameSite"] == "None"
        assert state["domain"] == urlsplit(DESK).hostname
        assert state["value"] not in page.url
        assert not page.evaluate("document.cookie || localStorage.length || sessionStorage.length")
        if before_submit:
            before_submit()
        with page.expect_response(ACS) as callback:
            page.get_by_role("button", name="Continue as fixture employee").click()
        return callback.value.status

    # Change the effective term at the provider, then after an otherwise
    # successful callback. Neither interrupted login may create a session.
    assert sign_in(lambda: invalidate("challenge")) == 401
    expect(page.get_by_role("heading", name="Sign-in interrupted")).to_be_visible()
    retry = page.get_by_role("link", name="Return to sign in", exact=True)
    assert retry.get_attribute("href") == "/"
    assert not re.search(r"worker-73|SAMLResponse|RelayState", page.locator("body").inner_text())
    for width in (1360, 320):
        page.set_viewport_size({"width": width, "height": 800})
        expect(retry).to_be_in_viewport()
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    retry.focus()
    retry.press("Enter")
    expect(page.locator("#company-saml")).to_be_visible()
    page.set_viewport_size({"width": 1360, "height": 900})
    assert not [c for c in page.context.cookies() if c["name"] == "__Host-oe-saml-handoff"]
    desk.before_return = lambda: invalidate("handoff")
    with page.expect_response(DESK + SAML + "complete") as stale:
        assert sign_in() == 303
    assert stale.value.status == 401 and desk.before_return is None
    expect(page.locator("#signin-error")).to_contain_text("Start again")
    assert "Fixture employee" not in page.locator("body").inner_text()
    # Expire the already refused row so the next real login tests cleanup.
    invalidate("expired")
    with page.expect_response(DESK + SAML + "complete") as complete:
        assert sign_in() == 303
    assert complete.value.status == 200
    access(page)

    # A fresh document with no handoff cannot silently sign the browser back in.
    with page.expect_response(DESK + SAML + "complete") as absent:
        page.goto(DESK + "/?case=missing#saml")
    assert absent.value.status == 204
    expect(page.locator("#signin-error")).to_contain_text("Start again")
    assert not page.evaluate("location.hash")

    # Change only the fresh database handoff after a real callback and before
    # the browser receives its redirect. Do not forge or replay cookies.
    for reason in ("expired", "withdrawn"):
        desk.before_return = lambda reason=reason: invalidate(reason)
        with page.expect_response(DESK + SAML + "complete") as refused:
            assert sign_in() == 303
        assert refused.value.status == 401 and desk.before_return is None
        expect(page.locator("#signin-error")).to_contain_text("Start again")
        expect(page.locator("#token")).to_be_visible()
        assert "Fixture employee" not in page.locator("body").inner_text()
        # Start again in the same browser; the previous HttpOnly ticket may
        # remain until its short Max-Age elapses.
        with page.expect_response(DESK + SAML + "complete") as fresh:
            assert sign_in() == 303
        assert fresh.value.status == 200
        access(page)

    # The same employee retains the IdP binding but now requires an enrolled
    # passkey. A correctly signed assertion alone may no longer produce a ticket.
    enroll(page, invite())
    assert sign_in() == 401
    assert not [c for c in page.context.cookies() if c["name"] == "__Host-oe-saml-handoff"]
    assert "Fixture employee" not in page.locator("body").inner_text()
    assert not errors and not desk.failed.is_set() and not provider.failed.is_set()


def check(args, directory):
    wrapper, saml = prepare(directory, args.binary.resolve())
    with database(args) as (env, token):
        name = urlsplit(env["DATABASE_URL"]).path.lstrip("/")
        assert re.fullmatch(r"oe_eval_[0-9a-f]{32}", name)
        runtime = {"PATH": os.environ["PATH"], "DATABASE_URL": env["DATABASE_URL"],
                   "OPENEMPLOYEE_PASSKEY_ORIGIN": DESK}
        (directory / "config/recovery").write_text(token)
        with (serving(wrapper, runtime) as app,
              tls(directory, DESK, Desk, upstream=urlsplit(app).netloc) as desk,
              tls(directory, PROVIDER, Provider, signing=directory / "signing") as provider):
            admin = Api(app, token)
            path = "enterprise/license"
            org = admin.call(path, prefix="")["organization_id"]
            series = uuid4()

            def correct(revision):
                term = fixture(org, series=series, revision=revision)
                status = admin.call(path, {"key": term}, prefix="")
                assert status["state"] == "active" and status["effective"]["revision"] == revision

            correct(1)
            owner = admin.call("session", prefix="")["id"]
            employee = admin.call("employees", {"label": "Fixture employee"}, prefix="")["id"]
            subprocess.run([*saml, "configure", "/config/settings.json", "--certificate-file", "/config/signer.pem"],
                           env=runtime, check=True, timeout=20)
            subprocess.run([*saml, "bind", "worker-73", employee], env=runtime, check=True, timeout=20)

            def sql(statement):
                result = subprocess.run([
                    "docker", "exec", args.postgres, "psql", "-U", "openemployee",
                    "-XqAt", "-d", name, "-v", "ON_ERROR_STOP=1", "-c", statement,
                ], capture_output=True, text=True, check=True, timeout=10)
                return result.stdout.strip()

            def invalidate(reason):
                if reason in ("challenge", "handoff"):
                    return correct(2 if reason == "challenge" else 3)
                statement = {
                    "expired": "UPDATE oe_saml_handoffs SET expires_at=clock_timestamp()-interval '1 second' RETURNING 1",
                    "withdrawn": "DELETE FROM oe_saml_handoffs RETURNING 1",
                }[reason]
                assert sql(statement) == "1"

            def invite():
                output = directory / "invitation"
                subprocess.run([args.binary, "passkey-invitation", "--origin", DESK, "--administrator", owner,
                    "--employee", employee, "--token-file", output], env=runtime, check=True,
                    stdout=subprocess.DEVNULL, timeout=15)
                return output.read_text().strip()

            rules = (f"MAP desk.example.test 127.0.0.1:{desk.server_port},"
                     f"MAP login.identity.test 127.0.0.1:{provider.server_port},MAP * ~NOTFOUND")
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=args.browser, args=[
                    "--host-resolver-rules=" + rules, "--no-proxy-server", "--disable-background-networking",
                    "--ignore-certificate-errors-spki-list=" + desk.pin + "," + provider.pin,
                ])
                try:
                    page = browser.new_page(viewport={"width": 1360, "height": 900}, reduced_motion="reduce")
                    browser_checks(page, desk, provider, invalidate, invite)
                    # The first login and two fresh retries are the only SAML
                    # sessions, including after the employee enrolled a passkey.
                    assert sql("SELECT count(*) FROM sessions WHERE proof_kind='saml'") == "3"
                    assert sql("SELECT count(*) FROM oe_saml_handoffs") == "0"
                    assert sql("SELECT count(*) FROM history WHERE detail::text ~ "
                               "'worker-73|SAMLResponse|RelayState|oe_[a-f0-9]{64}'") == "0"
                    print("PASS: Chrome", browser.version, "signed SAML, two term changes, handoff expiry, consent and passkey isolation")
                finally:
                    browser.close()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", required=True, type=int)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--directory", required=True, type=Path)
    args = cli.parse_args()
    if not __debug__:
        cli.error("run without Python optimization so all checks remain enabled")
    with tempfile.TemporaryDirectory(dir=args.directory) as private:
        if len(os.fsencode(Path(private).resolve())) > 64:
            cli.error("choose a shorter private directory for Chrome's local sockets")
        os.environ["TMPDIR"] = private
        tempfile.tempdir = private
        check(args, Path(private).resolve())
