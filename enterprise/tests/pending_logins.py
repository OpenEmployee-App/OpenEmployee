"""Hold real, single-use OIDC and SAML browser flows over a local binary swap."""

from base64 import b64decode
from contextlib import contextmanager
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading
from time import monotonic
from urllib.parse import parse_qs, urlencode, urlsplit
from xml.etree import ElementTree
import zlib

from installed_recovery import OIDC, b64, begin_login, signed_identity
from saml_browser import ACS, DESK, SAML, assertion


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data):
        payload = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        url = urlsplit(self.path)
        if url.path == "/signin":
            params = parse_qs(url.query, strict_parsing=True)
            assert params["client_id"] == ["installed-desk"]
            assert params["redirect_uri"] == [DESK + OIDC + "callback"]
            assert params["code_challenge_method"] == ["S256"]
            assert not self.headers.get("Authorization") and not self.headers.get("Cookie")
            issuer = self.server.issuer
            issuer.keys, issuer.signed = signed_identity(
                params, issuer.base + "/example", subject="paired-employee"
            )
            issuer.challenge = params["code_challenge"][0]
            response = urlencode({"state": params["state"][0], "code": "company-fixture"})
            self.send_response(303)
            self.send_header("Location", DESK + OIDC + "callback?" + response)
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            return
        assert self.path == "/keys"
        if self.server.offline == "keys":
            self.close_connection = True
            return
        self.reply(self.server.keys)

    def do_POST(self):
        assert self.path == "/token"
        form = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        assert form["code"] == ["company-fixture"] and form["client_id"] == ["installed-desk"]
        assert b64(sha256(form["code_verifier"][0].encode()).digest()) == self.server.challenge
        self.server.exchanges += 1
        if self.server.offline == "token":
            self.close_connection = True
            return
        self.reply({"id_token": self.server.signed})


@contextmanager
def provider():
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as service:
        service.base = f"http://127.0.0.1:{service.server_port}"
        service.exchanges = 0
        service.offline = None
        thread = threading.Thread(target=service.serve_forever, daemon=True)
        thread.start()
        try:
            yield service
        finally:
            service.shutdown()
            thread.join()


def begin(site, flow):
    if flow == OIDC:
        return begin_login(site)
    code, headers, _ = site.request(site.api_port, SAML + "login")
    assert code == 303
    params = parse_qs(urlsplit(headers["Location"]).query)
    return params, headers["Set-Cookie"].split(";")[0]


def callback(site, flow, pending, expected=303, *, exchange=False, issuer=None, **identity):
    params, cookie = pending
    request = {"Cookie": cookie, "Sec-Fetch-Dest": "document"}
    before = site.provider.exchanges
    if flow == OIDC:
        site.provider.keys, site.provider.signed = signed_identity(
            params, issuer or site.provider.base + "/example", **identity
        )
        site.provider.challenge = params["code_challenge"][0]
        query = urlencode({"state": params["state"][0], "code": "company-fixture"})
        response = site.request(site.api_port, OIDC + "callback?" + query, request)
        assert site.provider.exchanges == before + int(expected == 303 or exchange)
    else:
        raw = zlib.decompress(b64decode(params["SAMLRequest"][0], validate=True), -15)
        authn = ElementTree.fromstring(raw)
        assert authn.attrib["AssertionConsumerServiceURL"] == ACS
        _, signed = assertion(site.root / "signing", authn.attrib["ID"])
        data = urlencode({"RelayState": params["RelayState"][0], "SAMLResponse": signed}).encode()
        request["Content-Type"] = "application/x-www-form-urlencoded"
        response = site.request(site.api_port, SAML + "callback", request, data, "POST")
    code, headers, raw = response
    assert code == expected, (flow, "callback", code)
    if expected in (401, 503):
        assert not headers.get("Set-Cookie")
        assert headers["Cache-Control"] == "no-store" and headers["Referrer-Policy"] == "no-referrer"
        assert b"Return to sign in" in raw and cookie.encode() not in raw
        assert not any(key in raw for key in (b"RelayState", b"SAMLResponse", b"company-fixture"))
        return None
    name = "__Host-oe-oidc-handoff=" if flow == OIDC else "__Host-oe-saml-handoff="
    ticket, = [v.split(";")[0] for v in headers.get_all("Set-Cookie") if v.startswith(name)]
    return ticket


def complete(site, flow, ticket, expected=200):
    code, _, raw = site.request(site.api_port, flow + "complete", {
        "Cookie": ticket, "X-OpenEmployee-Login": "complete",
    }, method="POST")
    assert code == expected, (flow, "complete", code)
    return json.loads(raw)["token"] if expected == 200 else None


def login(site, flow):
    ticket = callback(site, flow, begin(site, flow))
    token = complete(site, flow, ticket)
    complete(site, flow, ticket, 401)
    return token


def interrupted_provider(site, admin, employee):
    def attempts():
        return site.sql("""SELECT count(*) FROM oe_oidc_handoffs;
                           SELECT count(*) FROM history WHERE event='oidc.signed_in'""")

    before = attempts()
    for profile in ({"issuer": site.provider.base + "/other-tenant"},
                    {"subject": "unknown-employee"}, {"audience": "other-application"}):
        callback(site, OIDC, begin(site, OIDC), 401, exchange=True, **profile)
    for step in ("token", "keys"):
        pending = begin(site, OIDC)
        site.provider.offline = step
        try:
            callback(site, OIDC, pending, 503, exchange=True)
            assert site.api("session")["id"] == admin
        finally:
            site.provider.offline = None
        # A failed callback consumes this challenge. Restoring the provider
        # must not make the previous sign-in attempt usable again.
        callback(site, OIDC, pending, 401)
    assert attempts() == before
    site.check_sessions([login(site, OIDC)], employee)
    print("Provider interruption: rejected tenant, subject and audience; missing token and signing keys "
          "left local recovery available and required a fresh login.")


class Pending:
    def __init__(self, site):
        self.started = monotonic()
        self.challenges = {flow: begin(site, flow) for flow in (OIDC, SAML)}
        self.tickets = {flow: callback(site, flow, begin(site, flow)) for flow in (SAML, OIDC)}

    def reject(self, site, *, restored=False):
        for flow, ticket in self.tickets.items():
            complete(site, flow, ticket, 401)
        for flow, pending in self.challenges.items():
            callback(site, flow, pending, 401)
        if not restored:
            # On restore the tables must be empty regardless of age. For
            # live cutovers, do not credit normal 60-second handoff expiry.
            elapsed = monotonic() - self.started
            assert elapsed < 60, "inconclusive: handoff lifetime elapsed during the transition"
            print(f"Both interrupted providers refused in {elapsed:.1f}s, inside the handoff lifetime.")

    def finish(self, site, employee):
        for flow, ticket in self.tickets.items():
            ready = complete(site, flow, ticket)
            signed = complete(site, flow, callback(site, flow, self.challenges[flow]))
            site.check_sessions([ready, signed], employee)
