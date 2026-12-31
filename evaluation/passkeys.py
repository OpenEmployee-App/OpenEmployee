"""Exercise the passkey UI across two API processes with a virtual authenticator."""

import argparse
from contextlib import contextmanager
import http.client
import http.server
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading
import urllib.parse

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, RequestFailure, database, serving


@contextmanager
def https(args, env, *, port=0):
    """One exact synthetic hostname, loopback TLS and no upstream proxy."""
    class Forward(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def forward(self):
            # No sticky sessions. Start each ceremony on the first process,
            # complete it on the second, and return to the first for desk reads.
            path = urllib.parse.urlsplit(self.path).path
            ceremony = path.startswith("/api/v1/local/passkeys/")
            replica = int(ceremony and path.endswith("/finish"))
            conn = http.client.HTTPConnection(self.server.upstreams[replica], timeout=15)
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            conn.request(self.command, self.path, body, dict(self.headers))
            response = conn.getresponse()
            if ceremony and 200 <= response.status < 300:
                self.server.completed.add((path, replica))
            raw = response.read()
            self.send_response(response.status)
            for name, value in response.getheaders():
                if name.lower() not in {"content-length", "transfer-encoding", "connection"}:
                    self.send_header(name, value)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            conn.close()

        do_GET = do_POST = do_PUT = do_DELETE = forward

    with tempfile.TemporaryDirectory(dir=args.directory) as folder:
        key = Path(folder) / "local.key"
        cert = Path(folder) / "local.crt"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                        "-subj", "/CN=desk.example.test", "-addext", "subjectAltName=DNS:desk.example.test",
                        "-keyout", key, "-out", cert], stderr=subprocess.DEVNULL, check=True)
        # A restored database must be tested on the original passkey origin.
        with http.server.ThreadingHTTPServer(("127.0.0.1", port), Forward) as server:
            origin = f"https://desk.example.test:{server.server_port}"
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(cert, key)
            server.socket = ctx.wrap_socket(server.socket, server_side=True)
            options = {**env, "OPENEMPLOYEE_PASSKEY_ORIGIN": origin}
            with serving(args.binary, options) as app, serving(args.binary, options) as peer:
                server.upstreams = [urllib.parse.urlsplit(url).netloc for url in (app, peer)]
                assert server.upstreams[0] != server.upstreams[1]
                server.completed = set()
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    yield app, peer, origin, server.completed
                finally:
                    server.shutdown()
                    thread.join()


def exercise(args):
    with database(args) as (env, token), https(args, env) as (app, peer, origin, completed), sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-gpu", "--disable-background-networking",
            "--host-resolver-rules=MAP desk.example.test 127.0.0.1, MAP * ~NOTFOUND", "--no-proxy-server"])
        errors = []
        expect.set_options(timeout=10000)

        def workspace(width):
            tab = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce",
                                   ignore_https_errors=True)
            tab.on("pageerror", lambda err: errors.append(str(err)))
            tab.route("**/*", lambda r: r.continue_() if r.request.url.startswith(origin + "/") else r.abort())
            tab.set_default_timeout(10000)
            tab.set_default_navigation_timeout(45000)
            cdp = tab.context.new_cdp_session(tab)
            cdp.send("WebAuthn.enable")
            return tab, cdp

        page, client = workspace(1360)

        def device():
            return client.send("WebAuthn.addVirtualAuthenticator", {"options": {
                "protocol": "ctap2", "transport": "usb", "hasResidentKey": True,
                "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True,
            }})["authenticatorId"]

        def button(label):
            return page.get_by_role("button", name=label, exact=True)

        def account():
            page.locator("#account").click()
            expect(page.locator(".passkey-settings")).to_be_visible()

        def save_codes():
            output = page.get_by_label("Single-use recovery codes")
            expect(output).to_be_visible()
            codes = output.input_value().splitlines()
            assert len(set(codes)) == 6
            button("I saved my codes").click()
            expect(output).to_have_count(0)
            return codes

        def login():
            page.locator("#passkey-login").click()
            expect(page.locator("#inbox-heading")).to_be_visible()
            cookie, = [c for c in page.context.cookies() if c["name"] == "__Host-oe-passkey"]
            assert cookie["httpOnly"] and cookie["secure"] and cookie["sameSite"] == "Strict"
            assert "__Host-oe-passkey" not in page.evaluate("document.cookie")
            assert page.evaluate("!localStorage.length && !sessionStorage.length")

        first = device()
        admin = Api(app, token)
        admin.call("budget", {"daily_ceiling": 4_000_000}, prefix="")
        owner = admin.call("session", prefix="")["id"]
        employee = admin.call("employees", {"label": "Invitee"}, prefix="")["id"]
        employee_login = admin.call(f"employees/{employee}/session", {}, prefix="")["token"]

        def invite():
            with tempfile.TemporaryDirectory(dir=args.directory) as folder:
                output = Path(folder) / "invitation"
                status = subprocess.run(
                    [args.binary, "passkey-invitation", "--origin", origin, "--administrator", owner,
                     "--employee", employee, "--token-file", output], env=env, capture_output=True)
                if status.returncode:
                    return None
                assert output.stat().st_mode & 0o777 == 0o600
                return output.read_text().strip()

        with page.expect_response(origin + "/api/v1/local/passkeys/available", timeout=45000) as availability:
            page.goto(origin)
        assert availability.value.ok and availability.value.json()["enabled"]
        assert not errors, errors
        expect(page.locator("#passkey-actions")).to_be_visible()
        page.locator("#token").fill(token)
        page.locator("#enter").click()
        expect(page.locator("#inbox-heading")).to_be_visible()
        account()
        button("Set up a passkey").click()
        page.get_by_label("Passkey name").fill("Desk key")
        button("Create passkey").click()
        recovery = save_codes()
        for replica in (app, peer):
            try:
                Api(replica, token).call("session", prefix="")
            except RequestFailure as error:
                assert error.status == 401
            else:
                raise AssertionError("first credential change did not end the original sign-in")
        login()
        account()
        expect(page.locator(".passkey-settings")).to_contain_text("Desk key (this sign-in)")
        client.send("WebAuthn.removeVirtualAuthenticator", {"authenticatorId": first})
        second = device()
        button("Add another passkey").click()
        page.get_by_label("Passkey name").fill("Second key")
        button("Create passkey").click()
        expect(page.locator("#token")).to_be_visible()
        login()
        account()
        button("Remove").click()
        button("Remove passkey").click()
        expect(page.locator("#token")).to_be_visible()
        # Leave a reviewed change waiting for delivery on the old device.
        # Completing recovery in a different browser signs that device out.
        login()
        earlier = []
        sessions = origin + "/api/v1/local/sessions"
        page.route(sessions, lambda route: earlier.append(route), times=1)
        with page.expect_request(sessions):
            page.locator("#account").click()
        page.locator("[data-view=company]").click()
        button("Edit company limit").click()
        budget = page.get_by_role("dialog", name="Company daily limit")
        budget.get_by_label("Daily limit (USD)").fill("7")
        endpoint = origin + "/api/v1/budget"
        saves = []
        page.route(endpoint, lambda route: saves.append(route))
        with page.expect_request(endpoint):
            budget.get_by_role("button", name="Save", exact=True).press("Enter")
        expect(budget).to_contain_text("Saving budget")
        old = page
        client.send("WebAuthn.removeVirtualAuthenticator", {"authenticatorId": second})
        page, client = workspace(375)
        third = device()
        page.goto(origin)
        button("Invitation or recovery code").click()
        page.get_by_label("Invitation or recovery code", exact=True).fill(recovery[0])
        page.get_by_label("Passkey name").fill("Recovered")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        button("Create passkey").click()
        assert set(save_codes()).isdisjoint(recovery)
        with old.expect_response(endpoint) as denied:
            saves[0].continue_()
        assert denied.value.status == 401
        expect(old.locator("#signin-error")).to_contain_text("Your sign-in ended")
        expect(old.locator("#passkey-login")).to_be_focused()
        expect(old.locator("#usage")).to_be_empty()
        expect(budget).to_have_count(0)
        assert len(saves) == 1
        # The earlier read belongs to the previous login, even if its
        # response arrives after another employee opens their account.
        old.locator("#token").fill(employee_login)
        old.locator("#enter").click()
        expect(old.locator("#account-kind")).to_have_text("Employee")
        old.locator("#account").click()
        expect(old.locator(".passkey-settings")).to_contain_text("For first setup")
        with old.expect_response(sessions) as delayed:
            earlier.pop().continue_()
        assert delayed.value.status == 401
        old.evaluate("() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
        expect(old.locator("#account-name")).to_have_text("Invitee")
        expect(old.locator(".passkey-settings")).not_to_contain_text("Set up a passkey")
        expect(old.locator("#sign-ins")).to_be_visible()
        expect(old.locator("#usage")).to_be_empty()
        old.close()
        button("Invitation or recovery code").click()
        page.get_by_label("Invitation or recovery code", exact=True).fill(recovery[1])
        page.get_by_label("Passkey name").fill("Previous code")
        button("Create passkey").click()
        expect(page.locator(".passkey-dialog .error")).to_contain_text("Could not verify")
        button("Cancel").click()
        login()
        page.locator("#menu").click()
        page.locator("[data-view=company]").click()
        expect(page.locator(".usage-amount")).to_have_text("$4.00")
        print("PASS: recovery on another device ends a pending budget save without changing the limit")
        page.locator("#menu").click()
        page.locator("#leave").click()
        expect(page.locator("#token")).to_be_visible()
        assert not [c for c in page.context.cookies() if c["name"] == "__Host-oe-passkey"]
        client.send("WebAuthn.removeVirtualAuthenticator", {"authenticatorId": third})
        device()
        code = invite()
        assert code and code.startswith("invite-")
        page.set_viewport_size({"width": 1360, "height": 900})
        button("Invitation or recovery code").click()
        page.get_by_label("Invitation or recovery code", exact=True).fill(code)
        page.get_by_label("Passkey name").fill("Employee device")
        button("Create passkey").click()
        save_codes()
        assert invite() is None
        login()
        expect(page.locator("#account-kind")).to_have_text("Employee")
        account()
        button("My access").click()
        expect(page.locator("#sign-ins")).to_contain_text("cannot authorize use of your personal app access")
        page.locator("#leave").click()
        expect(page.locator("#token")).to_be_visible()
        assert not errors, errors
        for action in ("register", "recover", "login"):
            path = "/api/v1/local/passkeys/" + action
            assert (path + "/start", 0) in completed and (path + "/finish", 1) in completed
        browser.close()
        print("PASS: two API processes, enrollment, second key, removal, recovery, sign-out, private invitation and employee scope")


def parameters(description):
    cli = argparse.ArgumentParser(description=description)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    transport = cli.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    if not __debug__:
        cli.error("run without Python optimization")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if args.directory.is_relative_to(Path(__file__).resolve().parents[1]):
        cli.error("choose a private scratch directory outside the repository")
    return args


if __name__ == "__main__":
    exercise(parameters(__doc__))
