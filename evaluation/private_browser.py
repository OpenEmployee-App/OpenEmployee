"""Private browser: drive a real Chromium instance against disposable HTTPS pages.

All identities and the temporary certificate are synthetic. No customer's
session, real sign-in, DNS, certificate store, or real portal is used.
"""

import asyncio
import importlib.util
import ipaddress
import json
import os
import ssl
import tempfile
import threading
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.parse import parse_qs
from uuid import uuid4

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.x509.oid import NameOID
from playwright.async_api import Error as PlaywrightError
from playwright.async_api import async_playwright

spec = importlib.util.spec_from_file_location(
    "managed_signin",
    Path(__file__).resolve().parents[1] / "deploy" / "private_browser.py",
)
managed = importlib.util.module_from_spec(spec)
spec.loader.exec_module(managed)

SECRET = "synthetic-private-password"
COOKIE = "synthetic-opaque-session"
FORM = (
    '<form method="post" action="/login"><input type="text" name="username">'
    '<input type="password" name="password"><button type="submit">Sign in</button></form>'
)


def serve(root):
    key = ec.generate_private_key(ec.SECP256R1())
    now = datetime.now(UTC)
    subject = x509.Name(
        [x509.NameAttribute(NameOID.COMMON_NAME, "private workstation fixture")]
    )
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(hours=1))
        .not_valid_after(now + timedelta(days=1))
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .add_extension(
            x509.SubjectAlternativeName(
                [x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]
            ),
            critical=False,
        )
        .sign(key, hashes.SHA256())
    )
    ca = root / "fixture.crt"
    ca.write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    pem = root / "fixture.key"
    pem.write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    pem.chmod(0o600)
    ssl_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ssl_context.load_cert_chain(ca, pem)
    srv = HTTPServer(("127.0.0.1", 0), Portal)
    srv.socket = ssl_context.wrap_socket(srv.socket, server_side=True)
    thread = threading.Thread(target=srv.serve_forever, daemon=True)
    thread.start()
    return ca, srv


class Portal(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body, status=200, mime="text/html"):
        raw = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(raw)))
        if status == 302:
            self.send_header("Location", "/outside")
        if self.command == "POST":
            self.send_header("Set-Cookie", "session=" + COOKIE + "; Secure; HttpOnly")
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        mode = self.server.mode
        self.server.requests.append(["GET", self.path])
        if self.path == "/status":
            authorized = self.headers.get("Cookie") == "session=" + COOKIE
            record = {
                "authenticated": authorized,
                "subject": "analyst",
                "resource": "1042",
                "capability": "invoice.reconcile",
            }
            if mode == "other_resource":
                record["resource"] = "1001"
            self.reply(json.dumps(record), mime="application/json")
        elif mode == "redirect":
            self.reply("", 302)
        elif mode == "foreign":
            self.reply(
                FORM.replace('action="/login"', 'action="https://other.invalid/login"')
            )
        elif mode == "frame":
            self.reply(FORM + '<iframe src="https://other.invalid/login"></iframe>')
        elif mode == "prefilled_otp":
            self.reply(
                FORM.replace(
                    "<button",
                    '<input type="text" name="otp" '
                    'autocomplete="one-time-code" value="123456"><button',
                )
            )
        elif mode == "card":
            self.reply(
                FORM.replace(
                    'name="username"', 'name="username" autocomplete="cc-number"'
                )
            )
        elif mode == "script":
            self.reply(FORM + "<script>document.forms[0].submit()</script>")
        else:
            self.reply(FORM)

    def do_POST(self):
        self.server.requests.append(["POST", self.path])
        data = self.rfile.read(int(self.headers["Content-Length"]))
        require = parse_qs(data.decode())
        if self.path != "/login" or require != {
            "username": ["analyst"],
            "password": [SECRET],
        }:
            self.reply("", 400)
        else:
            self.reply("", 302 if self.server.mode == "post_redirect" else 200)


class Observer:
    def __init__(self, mode):
        self.mode = mode
        self.actions = []

    def call(self, method, body=None):
        self.actions.append((method, body))
        if self.mode == "revoked":
            raise managed.Refused()
        return {"authorized": True, "active": True}


async def attempt(browser, root, srv, mode):
    pwd = root / "password"
    pwd.write_text(SECRET)
    pwd.chmod(0o600)
    srv.mode = mode
    srv.requests = []
    api = Observer(mode)
    profile = {
        "origin": f"https://127.0.0.1:{srv.server_port}",
        "role": "finance",
        "seat_id": str(uuid4()),
        "capability": "invoice.reconcile",
        "resource": "1042",
        "username": "analyst",
        "password_file": pwd,
        "login_path": "/sign-in",
        "submit_path": "/login",
        "readback_path": "/status",
    }
    c = {
        **profile,
        "id": str(uuid4()),
        "task_id": str(uuid4()),
        "assigned_human": str(uuid4()),
        "task_revision": 1,
        "nonce": str(uuid4()),
        "grant_digest": "a" * 64,
        "expires_at": (datetime.now(UTC) + timedelta(minutes=4)).isoformat(),
    }

    async def click():
        while not browser.contexts or not browser.contexts[0].pages:
            await asyncio.sleep(0.05)
        page = browser.contexts[0].pages[0]
        await page.locator('input[type="password"]:not(:placeholder-shown)').wait_for(
            state="visible", timeout=4000
        )
        for _ in range(80):
            if await page.locator('input[type="password"]').input_value() == SECRET:
                await page.locator("button").click(timeout=3000)
                return
            await asyncio.sleep(0.05)
        raise AssertionError("fixture form was not filled")

    will_submit = mode in ("good", "post_redirect", "other_resource")
    clicker = asyncio.create_task(click()) if will_submit else None
    ok = False
    try:
        await asyncio.wait_for(
            managed.portal(browser, profile, c, Ed25519PrivateKey.generate(), api),
            timeout=12,
        )
        ok = True
    except managed.Refused:
        pass
    except PlaywrightError as exc:
        if mode != "redirect":
            raise RuntimeError(
                f"browser driver failed in {mode}: {type(exc).__name__}"
            ) from None
    finally:
        if clicker:
            await clicker
    transcript = json.dumps(api.actions)
    assert SECRET not in transcript and COOKIE not in transcript
    assert all(path != "/outside" for _, path in srv.requests)
    assert [m for m, _ in srv.requests].count("POST") == int(will_submit), (
        mode,
        srv.requests,
    )
    assert ok == (mode == "good"), (mode, srv.requests)
    print(mode, ":", "verified" if ok else "refused", flush=True)


async def work_desk(browser):
    assets = Path(__file__).resolve().parents[1] / "crates" / "app" / "assets"
    page = await browser.new_page(viewport={"width": 360, "height": 740})
    page.set_default_timeout(3500)

    async def fixture(route):
        if route.request.url == "https://desk.invalid/":
            await route.fulfill(
                content_type="text/html", body='<main id="detail"></main>'
            )
        elif route.request.url == "https://desk.invalid/task-activity.js":
            await route.fulfill(
                content_type="text/javascript", path=assets / "task-activity.js"
            )
        else:
            await route.abort()

    try:
        await page.route("**/*", fixture)
        await page.goto("https://desk.invalid/")
        await page.add_style_tag(path=assets / "task-activity.css")
        await page.evaluate("""async () => {
          const {browserSignIn} = await import("/task-activity.js");
          const node = (tag, text = "", name = "") => {
            const el = document.createElement(tag);
            el.textContent = text; el.className = name; return el;
          };
          const task = {id:crypto.randomUUID(), revision:7, seat_id:crypto.randomUUID()};
          const grant = {role:"billing", capability:"invoice.reconcile", resource:"1042",
            assigned_human:crypto.randomUUID(), origin:"https://example.invalid",
            grant_digest:"a".repeat(64), expires_at:new Date(Date.now()+60000).toISOString()};
          const pendingRequests = new Map();
          window.calls = [];
          const record = {task_id:task.id, task_revision:7, seat_id:task.seat_id,
            options:grant, handoff:null, events:[]};
          window.record = record;
          window.allowed = true;
          const api = async (path, options) => {
            if (!options && path.endsWith("/files")) return {items:[
              {seat_id:task.seat_id, label:"Status", audience:"team", id:"proof-revision"},
              {seat_id:task.seat_id, label:"Draft", audience:"draft", id:"draft"}]};
            if (!options) return record;
            const body = JSON.parse(options.body);
            calls.push([path,body]);
            if (path.endsWith("/browser-handoffs")) {
              record.options = null;
              record.handoff = {...body, is_assigned:true};
              record.events.push({event:"browser.private_step",at:new Date().toISOString(),
                detail:"NOT-FOR-REPLAY"});
              throw new Error("reply lost");
            }
            if (path.endsWith("/revoke")) record.handoff.state = "reconciliation";
            else record.handoff = null;
          };
          window.refresh = () => document.querySelector("main").replaceChildren(
            browserSignIn({api,node,current:()=>window.allowed,task,pendingRequests,refresh}));
          refresh();
        }""")
        request = page.get_by_role("button", name="Request private sign-in")
        await request.focus()
        await page.keyboard.press("Enter")
        await page.get_by_text("The change wasn’t confirmed", exact=False).wait_for()
        assert await page.evaluate("calls.length") == 1
        await page.get_by_role("button", name="Check status").click()
        await page.get_by_text("Sign-in request:", exact=False).wait_for()
        assert await page.evaluate("calls.length") == 1
        await page.get_by_text("Browser activity", exact=False).click()
        await page.get_by_text("contents hidden", exact=False).wait_for()
        assert "NOT-FOR-REPLAY" not in await page.locator("main").text_content()
        assert await page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        await page.get_by_role("button", name="Stop private sign-in").click()
        verify = page.get_by_role("button", name="Record result check")
        await verify.wait_for()
        assert await verify.is_disabled()
        assert not await page.get_by_text("Draft", exact=False).count()
        await page.get_by_label("Published result check").select_option(
            value="proof-revision"
        )
        await verify.click()
        actions = await page.evaluate("calls")
        assert len(actions) == 3 and actions[0][1]["task_revision"] == 7
        assert actions[-1][1] == {"task_revision": 7, "artifact_id": "proof-revision"}
        await page.evaluate("record.task_revision=8; refresh()")
        assert not await page.get_by_role("region", name="Private sign-in").count()
        print(
            "work desk: keyboard, lost reply, stop, replay and recovery verified",
            flush=True,
        )
    finally:
        await page.close()


async def exercise(root):
    ca, srv = serve(root)
    try:
        # Trust only this ephemeral TLS fixture for Node's request transport.
        os.environ["NODE_EXTRA_CA_CERTS"] = str(ca)
        async with async_playwright() as pw:
            browser = await pw.chromium.launch(
                channel="chrome", headless=True, chromium_sandbox=True
            )
            try:
                for mode in (
                    "good",
                    "frame",
                    "foreign",
                    "script",
                    "prefilled_otp",
                    "card",
                    "redirect",
                    "revoked",
                    "other_resource",
                    "post_redirect",
                ):
                    await attempt(browser, root, srv, mode)
                await work_desk(browser)
            finally:
                await browser.close()
    finally:
        srv.shutdown()
        srv.server_close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        asyncio.run(exercise(Path(directory)))
