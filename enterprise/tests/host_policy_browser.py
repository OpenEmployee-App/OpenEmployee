"""Exercise the Enterprise policy editor in Chrome with a local, intercepted host API."""

import argparse
from base64 import urlsafe_b64encode
from datetime import UTC, datetime, timedelta
from pathlib import Path
from uuid import UUID

from playwright.sync_api import expect, sync_playwright


ROOT = Path(__file__).resolve().parents[2]
CORE = ROOT / "crates/app/assets"
ASSETS = ROOT / "enterprise/assets"
ORIGIN = "http://127.0.0.1:41821"
POLICY = "/api/v1/enterprise/policy"
HOSTS = "/api/v1/enterprise/posture/hosts"
HOST = "build-01"
MACHINE = str(UUID(int=27))
IMAGE = "a9" * 32
HOST_KEY, DEVICE_KEY = (urlsafe_b64encode(bytes([n]) * 32).decode().rstrip("=") for n in (17, 29))
ITEM = {"backend": "libvirt", "machine_id": MACHINE, "image_sha256": IMAGE}
PROOF = {"provider": "host-fleet", "tenant": "north", "public_key": HOST_KEY, "hosts": {HOST: ITEM}}
DEVICE = {"provider": "devices", "tenant": "north", "public_key": DEVICE_KEY, "capabilities": ["calendar.create"]}
RULES = {"require_release_signoff": False, "deny_capabilities": [], "require_review": ["calendar.create"],
         "deny_model_sources": [], "review_proof": DEVICE}

PAGE = """<!doctype html>
<meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="stylesheet" href="/assets/desk.css">
<link rel="stylesheet" href="/assets/workspace.css">
<link rel="stylesheet" href="/assets/computer.css">
<link rel="stylesheet" href="/assets/enterprise.css">
<section id="administration" class="panel"><div></div></section>
<script type="module">
import {companyPolicy} from "/assets/company-policy.js";
import {computerPanel} from "/assets/computer.js";
function node(tag, text, style) {
  const result = document.createElement(tag);
  if (text) result.textContent = text;
  if (style) result.className = style;
  return result;
}
async function request(path, options) {
  const response = await fetch("/api/v1" + path, options);
  if (!response.ok) throw Object.assign(new Error("Could not load hosts."), {status:response.status});
  if (response.status !== 204) return response.json();
}
companyPolicy({node,request,supervision:document.querySelector("#administration>div"),
  date: stamp => new Date(stamp).toLocaleString("en", {timeZone:"UTC"}) + " UTC",
  current: () => true, expired: () => document.querySelector("#administration").remove()});
window.showComputer = () => document.body.replaceChildren(
  computerPanel({node,api:request,seat:{id:"test-worker",name:"Casey"}}));
</script>"""


def exercise(browser, width, screens):
    page = browser.new_page(viewport={"width": width, "height": 880}, reduced_motion="reduce")
    page.set_default_timeout(6000)
    errors, published, releases = [], [], []
    elapsed = 0
    page.clock.install(time=datetime.now(UTC))
    version = {"revision": 6, "rules": RULES}
    stale = False
    outcome = 204
    states = {HOST: "unmanaged", "spare": "unmanaged"}
    computer = {"state": "running", "provider": "libvirt", "controller_connected": True,
                "purposes": ["code"], "warm_seconds": 300, "host_check_required": True,
                "observed_at": datetime.now(UTC).isoformat()}
    reads = []
    files = {"desk.css": CORE / "desk.css", "workspace.css": CORE / "workspace.css",
             "dm-sans.woff2": CORE / "fonts/dm-sans.woff2",
             "enterprise.css": ASSETS / "enterprise.css", "company-policy.js": ASSETS / "company-policy.js",
             "computer.js": CORE / "computer.js", "computer.css": CORE / "computer.css"}

    def intercept(route):
        request = route.request
        path = request.url.removeprefix(ORIGIN)
        if path == "/":
            return route.fulfill(body=PAGE, content_type="text/html")
        if path.startswith("/assets/") and path[8:] in files:
            return route.fulfill(path=files[path[8:]])
        if path == "/api/v1/workspaces/test-worker/status" and request.method == "GET":
            reads.append(path)
            return route.fulfill(json=computer) if computer else route.fulfill(status=403)
        if path == POLICY:
            if request.method == "POST":
                submitted = request.post_data_json
                published.append(submitted)
                if submitted["expected_revision"] != version["revision"]:
                    return route.fulfill(status=409)
                version.update(revision=version["revision"] + 1, rules=submitted["rules"])
            return route.fulfill(json=version)
        if path == HOSTS and request.method == "GET":
            now = datetime.now(UTC) + timedelta(seconds=elapsed)
            rows = [{"host": name, "backend": "libvirt", "state": state, "controller_id": str(UUID(int=9)),
                     "observed_at": now.isoformat() if state != "offline" else None, "revision": 51,
                     "valid_until": (now + timedelta(seconds=-1 if name == "elapsed" else 150)).isoformat(),
                     "can_release": name == HOST and state == "held"} for name, state in states.items()]
            return route.fulfill(json={"policy_revision": version["revision"] + int(stale), "organization": str(UUID(int=4)),
                                       "configured": bool(version["rules"].get("workspace_proof")), "hosts": rows})
        if path == HOSTS + "/" + HOST + "/release" and request.method == "POST":
            releases.append(request.post_data_json)
            if outcome == "lost":
                return route.abort("connectionfailed")
            if outcome == 204:
                states[HOST] = "unknown"
            return route.fulfill(status=outcome)
        errors.append("Unexpected request")
        return route.abort()

    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/*", intercept)
    page.goto(ORIGIN)
    panel = page.locator(".company-policy")
    editor = panel.locator(".workspace-rules")

    def field(name):
        return panel.get_by_label(name, exact=True)

    def button(name):
        return panel.get_by_role("button", name=name, exact=True)

    def snap(stage):
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (width, stage)
        assert panel.evaluate("el => el.scrollWidth <= el.clientWidth + 1"), (width, stage)
        if screens:
            panel.screenshot(path=screens / f"{stage}-{width}.png", timeout=20000)

    panel.locator(":scope > summary").press("Enter")
    review, apply = button("Review changes"), button("Publish policy")
    toggle = field("Require signed workspace checks")
    editor.locator(":scope > summary").press("Enter")
    toggle.press("Space")
    field("Host provider").fill(PROOF["provider"])
    field("Host tenant").fill(PROOF["tenant"])
    field("Host public key").fill(DEVICE_KEY)
    field("Host name").fill(HOST)
    panel.get_by_role("combobox", name="Platform", exact=True).select_option(value="libvirt")
    field("Machine ID").fill(str(UUID(int=0)))
    field("Image SHA-256").fill(IMAGE.upper())
    review.press("Enter")
    expect(field("Host public key")).to_be_focused()
    expect(panel).to_contain_text("different key")
    field("Host public key").fill(HOST_KEY)
    review.press("Enter")
    expect(field("Machine ID")).to_be_focused()
    field("Machine ID").fill(MACHINE)
    review.press("Enter")
    expect(field("Image SHA-256")).to_be_focused()
    field("Image SHA-256").fill(IMAGE)
    button("Add host").press("Enter")
    duplicate = editor.locator(".host-entry").last
    duplicate.get_by_label("Host name").fill(HOST)
    review.press("Enter")
    expect(panel).to_contain_text("each host only once")
    duplicate.get_by_role("button", name="Remove host").press("Enter")
    stale = True
    review.press("Enter")
    expect(panel).to_contain_text("Host settings changed")
    expect(apply).to_have_count(0)
    assert not published
    stale = False
    snap("host-draft")
    review.press("Enter")
    back = button("Back to draft")
    expect(back).to_be_focused()
    panel.get_by_text("Allow " + HOST, exact=True).press("Enter")
    expect(panel.locator(".host-change dl")).to_be_visible()
    for value in (HOST, MACHINE, IMAGE, HOST_KEY, "Currently excluded: spare", "workspace leases"):
        expect(panel).to_contain_text(value)
    snap("host-review")
    back.press("Enter")
    expect(field("Image SHA-256")).to_have_value(IMAGE)
    review.press("Enter")
    apply.press("Enter")
    expect(panel).to_contain_text("Published revision 7.")
    assert published == [{"expected_revision": 6, "rules": dict(RULES, workspace_proof=PROOF),
                          "remove_review_proof": False}]

    editor.locator(":scope > summary").press("Enter")
    editor.locator(".host-entry > summary").press("Enter")
    panel.get_by_role("combobox", name="Platform", exact=True).select_option(value="windows_attached")
    alternate = "48" * 32
    field("Image SHA-256").fill(alternate)
    review.press("Enter")
    panel.get_by_text("Change " + HOST, exact=True).press("Enter")
    previous, proposed = panel.locator(".host-change dl").all()
    expect(previous).to_contain_text("Linux (libvirt)")
    expect(previous).to_contain_text(IMAGE)
    expect(proposed).to_contain_text("Windows (attached)")
    expect(proposed).to_contain_text(alternate)
    snap("host-change")
    back.press("Enter")
    button("Remove host").press("Enter")
    review.press("Enter")
    expect(panel).to_contain_text("Add a host or explicitly turn off")
    expect(toggle).to_be_checked()
    expect(apply).to_have_count(0)
    assert len(published) == 1

    states.update({HOST: "held", "spare": "unlisted", "queue": "unknown", "builder": "eligible",
                   "elapsed": "eligible", "asleep": "offline", "second": "held"})
    fleet = dict(PROOF, hosts={name: dict(ITEM, machine_id=str(UUID(int=27+i)))
                             for i, name in enumerate(states) if name != "spare"})
    version.update(revision=8, rules=dict(RULES, workspace_proof=fleet))
    button("Reload policy").press("Enter")
    expect(panel).to_contain_text("Revision 8")
    field("Blocked capabilities").fill("billing.write")
    status = panel.locator(".host-status")
    status.locator(":scope > summary").press("Enter")

    def row(name):
        return status.get_by_role("article", name=name, exact=True)

    for name, title in ((HOST, "On hold"), ("spare", "Not allowed"), ("builder", "Eligible"),
                        ("elapsed", "Check expired"), ("asleep", "Offline"), ("queue", "No current check")):
        expect(row(name)).to_contain_text(title)
    expect(status).not_to_contain_text(str(UUID(int=9)))
    expect(row("second").get_by_text("Review release")).to_have_count(0)
    expect(row("second")).to_contain_text("other than the policy publisher")
    ref = field("Case reference")
    release = button("Release hold")
    refresh = button("Refresh hosts")
    # Expiry on an open review cannot leave a stale release control active.
    row(HOST).get_by_text("Review release").press("Enter")
    ref.fill("OPS/142")
    elapsed = 170
    page.clock.fast_forward(elapsed * 1000)
    expect(row("builder")).to_contain_text("Check expired")
    expect(release).to_have_count(0)
    expect(refresh).to_be_focused()
    expect(status.locator("[role=status]")).to_contain_text("expired")
    assert not releases
    refresh.press("Enter")
    for outcome, notice in ((403, "other than the policy publisher must"), (409, "Host status changed"),
                            ("lost", "Release not confirmed"), (204, "new signed check is required")):
        row(HOST).get_by_text("Review release").press("Enter")
        if not releases:
            ref.fill("case with spaces")
            release.press("Enter")
            expect(ref).to_be_focused()
            assert ref.bounding_box()["width"] >= 200
            if width >= 700:
                assert release.bounding_box()["width"] < ref.bounding_box()["width"]
            assert not releases
            snap("host-status")
        ref.fill("OPS/143")
        before = len(releases)
        release.press("Enter")
        expect(status.locator("[role=status]")).to_contain_text(notice)
        expect(refresh).to_be_focused()
        expect(release).to_have_count(0)
        assert releases[before:] == [{"reference": "OPS/143", "revision": 51}]
        refresh.press("Enter")
        expect(row(HOST)).to_contain_text("No current check" if outcome == 204 else "On hold")
        assert len(releases) == before + 1
    expect(field("Blocked capabilities")).to_have_value("billing.write")
    review.press("Enter")
    expect(panel).to_contain_text("Publishing ends current workspace leases on every host.")
    expect(panel).to_contain_text("Each host needs a new signed check.")
    apply.press("Enter")
    expect(panel).to_contain_text("Published revision 9.")
    assert published[-1]["rules"]["workspace_proof"] == fleet
    assert "remove_workspace_proof" not in published[-1]

    editor.locator(":scope > summary").press("Enter")
    editor.locator(".host-entry > summary").first.press("Enter")
    button("Remove host").press("Enter")
    review.press("Enter")
    expect(panel).to_contain_text("Remove " + HOST)
    expect(panel).to_contain_text("All other hosts are blocked")
    back.press("Enter")
    toggle.press("Space")
    review.press("Enter")
    expect(panel).to_contain_text("Turn off workspace verification")
    expect(panel).to_contain_text("Stop trusting host checks")
    expect(panel).to_contain_text(HOST_KEY)
    assert len(published) == 2
    snap("host-removal")
    apply.press("Enter")
    expect(panel).to_contain_text("Published revision 10.")
    assert published[-1] == {"expected_revision": 9, "rules": dict(RULES, deny_capabilities=["billing.write"]),
                             "remove_review_proof": False, "remove_workspace_proof": True}
    # A controller can still report "running" while work is already fenced.
    page.evaluate("window.showComputer()")
    page.locator(".computer-panel > summary").press("Enter")
    card = page.locator(".computer-card")
    heading = card.locator(".computer-heading strong")
    expect(heading).to_have_text("Host check required")
    expect(card).to_contain_text("Ask an administrator")
    expect(card).not_to_contain_text("Keeping it awake")
    expect(card).not_to_contain_text("Idle period")
    assert card.evaluate("el => el.scrollWidth <= el.clientWidth")
    if screens:
        card.screenshot(path=screens / f"host-check-{width}.png")
    refresh_status = card.get_by_role("button", name="Refresh computer status for Casey")
    for changes, expected in [
        ({"controller_connected": False}, "Controller offline"),
        ({"controller_connected": True, "state": "stopping"}, "Host check required"),
        ({"state": "off", "purposes": []}, "Host check required"),
        ({"host_check_required": False}, "Asleep"),
        ({"state": "running", "purposes": ["code"]}, "Busy"),
    ]:
        computer.update(changes)
        with page.expect_response("**/workspaces/test-worker/status"):
            refresh_status.press("Enter")
        expect(heading).to_have_text(expected)
        expect(refresh_status).to_be_focused()
    computer.clear()
    refresh_status.press("Enter")
    expect(card).to_contain_text("Check that you still have owner access")
    expect(card).not_to_contain_text("Code execution")
    assert len(reads) == 7
    assert not errors, errors
    page.close()
    print(f"PASS {width}: host policy, release, owner hold, offline controller, recovery, access withdrawal.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--screens", type=Path)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    args = cli.parse_args()
    if not __debug__ or (args.screens and args.screens.resolve().is_relative_to(ROOT)):
        cli.error("Enable assertions and save screenshots outside the checkout.")
    if args.screens:
        args.screens.mkdir(parents=True, mode=0o700, exist_ok=False)
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        for width in (1360, 375, 320):
            exercise(browser, width, args.screens)
        browser.close()
