"""Run one approved private sign-in on a managed, single-user workstation.

The workstation is the company's credential provider and proof issuer. The
application receives no interactive stream, DOM, password, or portal cookie.
"""

import argparse
import asyncio
import http.client
import json
import os
import re
import stat
import sys
from contextlib import suppress
from datetime import UTC, datetime
from pathlib import Path
from urllib.parse import urlsplit
from uuid import UUID


class Refused(Exception):
    """Generic refusal. Never print transport, driver or form errors."""


def require(ok):
    if not ok:
        raise Refused()


def private(path):
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    with os.fdopen(os.open(path, flags), "rb") as source:
        meta = os.fstat(source.fileno())
        require(
            stat.S_ISREG(meta.st_mode)
            and meta.st_uid == os.geteuid()
            and stat.S_IMODE(meta.st_mode) in (0o400, 0o600)
            and meta.st_nlink == 1
            and 0 < meta.st_size <= 16_384
        )
        data = source.read(16_385)
        require(len(data) == meta.st_size)
        return data


def unique(pairs):
    require(len(dict(pairs)) == len(pairs))
    return dict(pairs)


def origin(value):
    url = urlsplit(value)
    require(
        url.scheme == "https"
        and url.hostname
        and url.port != 0
        and re.fullmatch(r"https://[a-z0-9.-]+(?::[1-9]\d{0,4})?", value)
        and all(
            re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
            for label in url.hostname.split(".")
        )
    )
    return value


def trusted_profile(path):
    profile = json.loads(private(path), object_pairs_hook=unique)
    require(
        set(profile)
        == {
            "server",
            "origin",
            "role",
            "capability",
            "resource",
            "seat_id",
            "login_path",
            "submit_path",
            "readback_path",
            "username",
            "password_file",
            "signer_file",
        }
    )
    for key in ("server", "origin"):
        origin(profile[key])
    app, portal_url = (urlsplit(profile[k]) for k in ("server", "origin"))
    require(
        (app.hostname, app.port or 443) != (portal_url.hostname, portal_url.port or 443)
    )
    require(str(UUID(profile["seat_id"])) == profile["seat_id"])
    require(
        all(
            isinstance(profile[k], str)
            and profile[k].strip() == profile[k]
            and profile[k]
            and profile[k].isprintable()
            for k in ("role", "capability", "resource", "username")
        )
    )
    for key in ("login_path", "submit_path", "readback_path"):
        require(re.fullmatch(r"(?:/[a-zA-Z0-9_-]+)+", profile[key]))
    require(
        profile["readback_path"] not in {profile["login_path"], profile["submit_path"]}
    )
    for key in ("password_file", "signer_file"):
        require(Path(profile[key]).is_absolute())
    require(profile["password_file"] != profile["signer_file"])
    return profile


class Session:
    def __init__(self, server, token_file, handoff):
        self.host = urlsplit(origin(server)).netloc
        self.path = "/api/v1/browser-handoffs/" + str(UUID(handoff)) + "/"
        self.token_file = token_file

    def call(self, action, body=None):
        # No redirects, persistent cookies, environment proxy or auto-retry.
        token = private(self.token_file).decode("ascii").strip()
        require(token and not any(c.isspace() for c in token))
        connection = http.client.HTTPSConnection(self.host, timeout=5)
        try:
            connection.request(
                "POST",
                self.path + action,
                json.dumps(body or {}),
                {
                    "Authorization": "Bearer " + token,
                    "Content-Type": "application/json",
                    "Cache-Control": "no-store",
                },
            )
            response = connection.getresponse()
            require(response.status == 200)
            data = response.read(8193)
            require(len(data) < 8193)
            return json.loads(data, object_pairs_hook=unique)
        finally:
            connection.close()


def sign(signer, phase, challenge):
    fields = [
        "openemployee.private-login.v1",
        phase,
        *(
            challenge[k]
            for k in (
                "id",
                "task_id",
                "seat_id",
                "assigned_human",
                "task_revision",
                "origin",
                "grant_digest",
                "nonce",
            )
        ),
    ]
    return signer.sign(json.dumps(fields, separators=(",", ":")).encode("ascii")).hex()


def validate_challenge(profile, challenge):
    for key in ("origin", "role", "capability", "resource", "seat_id"):
        require(profile[key] == challenge[key])
    require(datetime.fromisoformat(challenge["expires_at"]) > datetime.now(UTC))


def readback(response, profile):
    require(
        response.status == 200
        and response.url == profile["origin"] + profile["readback_path"]
    )
    require(
        response.headers.get("content-type", "").split(";")[0].strip()
        == "application/json"
    )
    require(
        "content-encoding" not in response.headers
        and 0 < int(response.headers["content-length"]) <= 4096
    )


def checked_status(raw, profile):
    obj = json.loads(raw, object_pairs_hook=unique)
    require(set(obj) == {"authenticated", "subject", "capability", "resource"})
    require(
        obj["authenticated"] is True
        and obj["subject"] == profile["username"]
        and obj["resource"] == profile["resource"]
        and obj["capability"] == profile["capability"]
    )


async def validate_form(page, login, submit):
    # Static form contract. JavaScript, subresources, redirects, base URLs,
    # subframes and submit overrides cannot influence the destination.
    require(page.url == login and len(page.frames) == 1)
    require(
        not await page.locator(
            "frame, iframe, object, embed, base, script, meta[http-equiv], [formaction], "
            "[formmethod], [formtarget], [formenctype], [target], [form], textarea, select"
        ).count()
    )
    form = page.locator("form")
    require(
        await form.count() == 1
        and (await form.get_attribute("method") or "").lower() == "post"
    )
    require(await form.get_attribute("action") == submit)
    require(
        await form.get_attribute("enctype")
        in (None, "application/x-www-form-urlencoded")
    )
    require(await page.locator("button").count() == 1)
    require(await form.locator("button[type=submit]:not([name])").count() == 1)
    user = form.locator("input[name=username][type=text]")
    password = form.locator("input[name=password][type=password]")
    require(await form.get_attribute("autocomplete") in (None, "off"))
    for element, expected in ((user, "username"), (password, "current-password")):
        require(
            await element.count() == 1
            and await element.is_visible()
            and await element.is_editable()
            and await element.get_attribute("autocomplete") in (None, "off", expected)
            and not await element.input_value()
        )
    otp = form.locator("input[name=otp][autocomplete=one-time-code]")
    second = await otp.count()
    require(second <= 1 and await page.locator("input").count() == 2 + second)
    if second:
        require(
            await otp.get_attribute("type") in ("text", "password", "tel")
            and await otp.is_visible()
            and await otp.is_editable()
            and not await otp.input_value()
        )
    return user, password


async def portal(browser, profile, c, signer, api):
    login = profile["origin"] + profile["login_path"]
    submit = profile["origin"] + profile["submit_path"]
    context = await browser.new_context(
        java_script_enabled=False, service_workers="block", accept_downloads=False
    )
    try:
        page = await context.new_page()
        closed = asyncio.Event()
        phase = "opening"
        page.on("close", lambda *_: closed.set())
        context.on("page", lambda *_: closed.set())

        async def intercept(route):
            nonlocal phase
            try:
                request = route.request
                require(
                    not closed.is_set()
                    and request.frame == page.main_frame
                    and request.is_navigation_request()
                )
                if (
                    phase == "opening"
                    and request.method == "GET"
                    and request.url == login
                ):
                    phase = "loading"
                    source = await route.fetch(
                        max_redirects=0, max_retries=0, timeout=10_000
                    )
                    require(source.status == 200 and source.url == login)
                    require(
                        source.headers.get("content-type", "").split(";")[0].strip()
                        == "text/html"
                    )
                    require(
                        "content-encoding" not in source.headers
                        and 0 < int(source.headers["content-length"]) <= 32768
                    )
                    require("refresh" not in source.headers)
                    response = await source.body()
                    require(len(response) <= 32768)
                    # Suppress target-controlled headers (downloads, refresh,
                    # reporting, alternate policies and speculative loads).
                    headers = {
                        "content-security-policy": "default-src 'none'; form-action 'self'; base-uri 'none'",
                        "content-type": "text/html; charset=utf-8",
                        "cache-control": "no-store",
                    }
                    await route.fulfill(status=200, headers=headers, body=response)
                    return
                require(
                    phase == "ready"
                    and request.method == "POST"
                    and request.url == submit
                )
                require(page.url == login and len(page.frames) == 1)
                validate_challenge(profile, c)
                phase = "authorizing"
                require(
                    api.call("submit", {"proof": sign(signer, "submit", c)})[
                        "authorized"
                    ]
                    is True
                )
                require(not closed.is_set() and page.url == login)
                phase = "attempted"
                sent = await route.fetch(max_redirects=0, max_retries=0, timeout=10_000)
                require(sent.status in (200, 204) and sent.url == submit)
                await route.fulfill(
                    status=200, content_type="text/plain", body="Checking sign-in."
                )
                phase = "checking"
                closed.set()
            except Exception:  # noqa: BLE001 - do not expose browser or transport details
                phase = "stopped"
                closed.set()
                with suppress(Exception):
                    await route.abort()

        await context.route("**/*", intercept)
        await page.goto(login, wait_until="domcontentloaded", timeout=15_000)
        require(not closed.is_set() and phase == "loading")
        user, password = await validate_form(page, login, profile["submit_path"])
        validate_challenge(profile, c)
        require(api.call("check")["active"] is True and not closed.is_set())
        await user.fill(profile["username"])
        secret = private(profile["password_file"]).decode("utf-8").removesuffix("\n")
        require(secret and not any(ch in secret for ch in "\r\n\0"))
        await password.fill(secret)
        del secret
        phase = "ready"
        # Only the person clicks Submit and handles any second factor. Keep
        # checking the controlling session until the browser action arrives.
        while not closed.is_set():
            try:
                await asyncio.wait_for(closed.wait(), timeout=2)
            except TimeoutError:
                validate_challenge(profile, c)
                require(api.call("check")["active"] is True)
        require(phase == "checking" and api.call("check")["active"] is True)
        status = await context.request.get(
            profile["origin"] + profile["readback_path"],
            headers={"Cache-Control": "no-store", "Accept-Encoding": "identity"},
            max_redirects=0,
            max_retries=0,
            timeout=10_000,
        )
        readback(status, profile)
        checked_status(await status.body(), profile)
    finally:
        await context.close()


async def execute(args):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from playwright.async_api import async_playwright

    profile = trusted_profile(args.profile)
    signer = Ed25519PrivateKey.from_private_bytes(private(profile["signer_file"]))
    api = Session(profile["server"], args.session_file, args.handoff)
    require(sys.stdin.isatty() and sys.stdout.isatty())
    require(api.call("take-over")["state"] == "human_active")
    try:
        c = api.call("fill")
        validate_challenge(profile, c)
        require(c["id"] == str(UUID(args.handoff)))
        print("Task:", str(UUID(c["task_id"])), "for", origin(c["origin"]))
        require(input("Open private sign-in? Type OPEN: ") == "OPEN")
        require(api.call("check")["active"] is True)
        async with async_playwright() as pw:
            browser = await pw.chromium.launch(
                channel="chrome", chromium_sandbox=True, headless=False
            )
            try:
                await portal(browser, profile, c, signer, api)
            finally:
                await browser.close()
        require(
            input("Sign-in verified. Return control to the employee? Type RESUME: ")
            == "RESUME"
        )
        validate_challenge(profile, c)
        payload = {k: c[k] for k in ("task_revision", "origin", "grant_digest")}
        payload["proof"] = sign(signer, "verified-return", c)
        require(api.call("resume", payload)["state"] == "returned")
    except BaseException:
        # Server-side submission journal overrides a blocked status with
        # reconciliation, including a lost response. Never retry a write.
        with suppress(Exception):
            api.call("blocked")
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("handoff", type=str)
    parser.add_argument("--profile", type=Path, required=True)
    parser.add_argument("--session-file", type=Path, required=True)
    args = parser.parse_args()
    try:
        require(
            not any(
                os.environ.get(name)
                for name in (
                    "DEBUG",
                    "DEBUG_FILE",
                    "PWDEBUG",
                    "SSLKEYLOGFILE",
                    "PYTHONASYNCIODEBUG",
                    "PLAYWRIGHT_DEBUG",
                    "NODE_OPTIONS",
                    "NODE_DEBUG",
                    "NODE_EXTRA_CA_CERTS",
                    "SSL_CERT_FILE",
                    "SSL_CERT_DIR",
                    "PLAYWRIGHT_NODEJS_PATH",
                    "PW_TEST_HTML_REPORT_OPEN",
                    "PW_TEST_REUSE_CONTEXT",
                )
            )
        )
        asyncio.run(execute(args))
    except (Exception, KeyboardInterrupt):  # noqa: BLE001 - fail closed without printing secrets
        print(
            "Private sign-in stopped. Check the original task before any further attempt.",
            file=sys.stderr,
        )
        return 1
    print("Control returned. This is not a business-action receipt.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
