"""Carry a real employee's pending masked request through upgrade and recovery."""

from types import SimpleNamespace
from uuid import UUID

from playwright.sync_api import expect

from quarantine_browser import blocked, button
from saml_browser import DESK, PROVIDER


class Requester:
    def __init__(self, site, browser, employee, *, origin=DESK, local_tls=False):
        invitation = site.credential("passkey-invitation", "--origin", origin, "--administrator",
                                     site.api("session")["id"], "--employee", employee)
        page = self.open(browser, (origin + "/",), local_tls=local_tls)
        page.goto(origin)
        button(page, "Invitation or recovery code").click()
        page.get_by_label("Invitation or recovery code", exact=True).fill(invitation)
        self.enroll("Request desk")
        with page.expect_response(origin + "/api/v1/local/passkeys/login/finish") as signed_in:
            page.locator("#passkey-login").click()
        assert signed_in.value.status == 200
        self.proof = signed_in.value.json()["desk"]
        assert self.request("session")["id"] == employee
        expect(page.locator("#account-kind")).to_have_text("Employee", timeout=30000)

    def open(self, browser, allowed, *, local_tls=False):
        page = browser.new_page(reduced_motion="reduce", ignore_https_errors=local_tls)
        self.page = page
        page.set_default_timeout(30000)
        page.route("**/*", lambda route: route.continue_() if route.request.url.startswith(allowed)
                   else route.abort())
        device = page.context.new_cdp_session(page)
        device.send("WebAuthn.enable")
        device.send("WebAuthn.addVirtualAuthenticator", {"options": {
            "protocol": "ctap2", "transport": "usb", "hasResidentKey": True,
            "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True,
        }})
        return page

    def enroll(self, label):
        page = self.page
        page.get_by_label("Passkey name").fill(label)
        button(page, "Create passkey").click()
        page.get_by_label("Single-use recovery codes").wait_for(state="visible")
        button(page, "I saved my codes").click()

    def request(self, path, data=None, status=200):
        # The real browser must supply the Secure HttpOnly half of the session.
        code, result = self.page.evaluate("""async ([path, proof, data]) => {
            const req = {headers: {"X-OpenEmployee-Desk":proof,"Content-Type":"application/json",
                                   "Idempotency-Key":crypto.randomUUID()}};
            if (data !== null) { req.method = "POST"; req.body = JSON.stringify(data); }
            const response = await fetch("/api/v1/" + path, req);
            return [response.status, response.ok && response.status !== 204 ? await response.json() : null];
        }""", [path, self.proof, data])
        assert code == status, (path, code, status)
        return result


class Paired(Requester):
    """A second user enrolls from a real OIDC session, not an invitation."""

    def __init__(self, site, browser):
        self.employee = str(UUID(site.api("employees", {"label": "Paired employee"})["id"]))
        recovery = site.root / "config/recovery"
        recovery.write_text(site.token)
        try:
            site.command("oidc", "--recovery-token-file", recovery, "bind", "paired-employee", self.employee)
        finally:
            recovery.unlink()
        page = self.open(browser, (DESK + "/", PROVIDER + "/signin?"))
        # First load checks for an existing handoff. Only the subsequent
        # provider round trip may issue an enrollment session.
        with page.expect_response(DESK + "/api/v1/enterprise/oidc/complete") as initial:
            page.goto(DESK)
        assert initial.value.status == 204
        with (page.expect_response(lambda response: response.url.startswith(DESK + "/api/v1/enterprise/oidc/callback?")) as returned,
              page.expect_response(DESK + "/api/v1/enterprise/oidc/complete") as landed):
            page.locator("#company-sign-in").click()
        assert returned.value.status == 303, returned.value.status
        assert landed.value.status == 200, landed.value.status
        expect(page.locator("#account-name")).to_have_text("Paired employee", timeout=30000)
        page.locator("#account").click()
        button(page, "Set up a passkey").click()
        self.enroll("Paired desk")
        with page.expect_response(DESK + "/api/v1/local/passkeys/login/finish") as alone:
            page.locator("#passkey-login").click()
        assert alone.value.status == 403, alone.value.status
        self.sign_in()

    def sign_in(self):
        page = self.page
        with page.expect_response(DESK + "/api/v1/local/passkeys/login/finish") as paired:
            page.locator("#company-sign-in").click()
        assert paired.value.status == 200, paired.value.status
        self.proof = paired.value.json()["desk"]
        self.check()

    def check(self):
        assert self.request("session")["id"] == self.employee
        expect(self.page.locator("#account-name")).to_have_text("Paired employee", timeout=30000)

    def check_parent(self, site, revision):
        self.check()
        # Match the browser proof to its employee, signed term and exact
        # parent identity without copying any session material out of Chrome.
        binding = site.sql(f"""
            SELECT b.issuer FROM sessions child
            JOIN sessions parent ON parent.session_id=child.passkey_parent
            JOIN local_passkey_accounts a ON a.principal_id=child.principal_id
            JOIN oe_enterprise_identity_sessions grant_ ON grant_.digest=parent.digest
            JOIN oe_oidc_bindings b ON b.principal_id=parent.principal_id
            WHERE child.principal_id='{self.employee}' AND child.passkey_id IS NOT NULL
              AND child.proof_kind='oidc' AND child.revoked_at IS NULL
              AND parent.principal_id=child.principal_id AND parent.proof_kind='oidc'
              AND parent.revoked_at IS NULL AND child.expires_at<=parent.expires_at
              AND grant_.license_revision={int(revision)} AND grant_.valid_until>clock_timestamp()
              AND a.require_oidc AND NOT a.suspended
              AND b.client_id='installed-desk' AND b.subject='paired-employee'
        """)
        assert binding == site.provider.base + "/example"

    def corrected(self):
        self.request("session", status=401)
        self.page.goto(DESK)
        self.sign_in()
        print("Browser pairing: passkey alone refused; a fresh signed company login was required after correction.")


class Review:
    queue = "enterprise/quarantine"

    def __init__(self, site, browser):
        self.employee, self.task = blocked(site.api, site.origin, SimpleNamespace(binary=site.binary), site.env)
        self.seat = site.api(f"tasks/{self.task}")["task"]["seat_id"]
        self.reader = Requester(site, browser, self.employee)
        self.case, self.proof = self.offer(site)

    def offer(self, site):
        case, = [r["id"] for r in site.api(self.queue)["items"] if r["status"] == "pending"]
        site.api(f"{self.queue}/{case}/decision", {"action": "offer_mask", "minutes": 30}, status=204)
        preview = self.reader.request(f"{self.queue}/{case}/preview", {})
        assert preview["request"] == "Check [redacted] with the finance team."
        assert preview["task_revision"] == 1
        return case, {"digest": preview["digest"], "task_revision": preview["task_revision"]}

    def after_upgrade(self, site):
        offered, = self.reader.request(f"{self.queue}/mine")["items"]
        assert offered["id"] == self.case
        # Block another task before the accepted revision re-enters the queue.
        self.second = self.reader.request("tasks", {
            "seat_id": self.seat, "title": "Check a second deadline",
            "input": {"request": "Check PRIVATE-CODE with the finance team."},
        }, status=202)["id"]
        site.command("executor", "--once")
        assert site.api(f"tasks/{self.second}")["task"]["state"] == "waiting"
        self.reader.request(f"{self.queue}/{self.case}/accept", self.proof, 204)
        self.reader.request(f"{self.queue}/{self.case}/accept", self.proof, 409)
        assert site.api(f"tasks/{self.task}")["task"]["revision"] == 2
        self.later, self.later_proof = self.offer(site)
        assert self.later != self.case and self.later_proof != self.proof

    def after_restore(self, site, browser, upgraded):
        case, proof = (self.later, self.later_proof) if upgraded else (self.case, self.proof)
        self.reader.request("session", status=401)
        assert site.api(self.queue)["items"] == []
        history = {r["id"]: r["status"] for r in site.api(self.queue + "?history=true")["items"]}
        assert history[case] == "stale"
        assert history[self.case] == ("released" if upgraded else "stale")
        assert (self.later in history) == upgraded
        replacement = Requester(site, browser, self.employee)
        # The restore pause alone must not explain the refusal. Re-open this
        # one synthetic seat without starting an executor, then pause it again.
        pause = f"seats/{self.seat}/pause"
        site.api(pause, {"paused": False}, status=204)
        assert replacement.request(f"{self.queue}/mine")["items"] == []
        replacement.request(f"{self.queue}/{case}/preview", {}, 409)
        replacement.request(f"{self.queue}/{case}/accept", proof, 409)
        site.api(pause, {"paused": True}, status=204)
        replacement.page.close()
        assert site.api(f"tasks/{self.task}")["task"]["revision"] == (2 if upgraded else 1)
        if upgraded:
            assert site.api(f"tasks/{self.second}")["task"]["revision"] == 1
        else:
            assert site.sql(f"SELECT count(*) FROM tasks WHERE id='{self.second}'") == "0"
        assert site.sql("SELECT count(*) FROM history WHERE event='quarantine.mask_accepted'") == str(int(upgraded))
