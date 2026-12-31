"""Exercise a co-authored, teacher-written role without a model or provider."""

from hashlib import sha256
import json
from uuid import uuid4

from playwright.sync_api import expect

from fixture_api import Api, RequestFailure
from role_handoff import capture
from role_practice import GUIDANCE


def check_publication(desk, origin, token, team, person):
    def api(key, route, body=None):
        return Api(origin, key).call(route, body, prefix="")

    def refused(status, key, route, body=None):
        try:
            api(key, route, body)
        except RequestFailure as error:
            assert error.status == status, (route, error.status)
        else:
            raise AssertionError(f"unexpected access to {route}")

    title = "Loan movement records"
    book = api(token, "onboarding", {
        "team_id": team, "brief": {"title": title, "inputs": [
            {"kind": "goal", "text": "Private brief: apply museum reference LOAN-758."},
        ]},
    })
    root = "onboarding/" + book["id"]
    shared = "enterprise/interviews/" + book["id"]

    def version():
        return {"request_id": str(uuid4()), "revision": book["revision"]}

    while book["next_topics"]:
        book = api(token, root + "/direct-answers", {
            "version": version(),
            "answers": [{"topic": topic, "answer": GUIDANCE[topic]} for topic in book["next_topics"]],
        })
    book = api(token, root + "/teacher-draft", {
        "version": version(), "title": title, "mission": "Prepare movement records.",
        "duties": [{
            "description": "Check the movement date.", "check": "Match the signed form.",
            "routine": {"situation": "Private case M-431 is signed.", "expected": "Draft the record."},
            "exception": {"situation": "Private case M-714 is unsigned.", "expected": "Escalate."},
        }],
    })
    role = book["workbook"]["draft"]["role"]
    digest = book["readiness"]["draft_digest"]
    assert sha256(json.dumps(role, sort_keys=True, separators=(",", ":")).encode()).hexdigest() == digest
    library = "roles/" + role["role"] + "/" + digest
    before = api(token, "seats")["items"]
    teacher, guest = person("Movement specialist")
    reviewer, independent = person("Independent registrar")

    def edit(view, action):
        return {"revision": view["revision"], "request_id": str(uuid4()),
                "invitation_id": view.get("invitation_id"), "action": action}

    def invite(who, permission):
        return api(token, shared, edit(book, {
            "kind": "invite", "participant": who, "permission": permission, "minutes": 10,
        }))["invitation"]

    grant = invite(teacher, "coauthor")
    invite(reviewer, "reviewer")
    publish = {"kind": "publish", "digest": digest}
    approve = {"kind": "review", "approve": True, "digest": digest, "note": "Checked both examples."}
    writer = api(guest, shared)
    old = api(independent, shared)
    assert writer["invitations"] == [] and writer["team"] == []
    assert not writer["can_publish"] and not writer["can_review"]
    refused(403, guest, shared, edit(writer, approve))
    refused(403, guest, shared, edit(writer, publish))
    refused(403, guest, "roles", role)
    refused(404, guest, root)
    refused(404, token, library)
    api(independent, shared, edit(old, approve))
    assert api(token, shared)["can_publish"]

    def session(page, owner=False):
        page.locator("[data-view=studio]").press("Enter")
        panel = page.locator("#shared-interviews")
        panel.get_by_text("Shared role interviews", exact=True).press("Enter")
        row = panel.locator(".shared-row").filter(has_text=title if owner else book["id"][:8])
        row.get_by_role("button", name="Open interview", exact=True).press("Enter")
        expect(panel.locator("h3")).to_have_text(title)
        return panel

    def open_draft(panel):
        panel.get_by_text("Review the role, handbook and scenarios", exact=True).press("Enter")

    def revise(page, panel, value, status):
        open_draft(panel)
        panel.get_by_text("Edit outputs", exact=True).press("Enter")
        line = panel.locator(".handbook-line").filter(has_text="Edit outputs")
        line.get_by_label("New guidance").fill(value)
        if status == 404:
            current = api(token, shared)
            api(token, shared, edit(current, {"kind": "revoke", "invitation": grant}))
        with page.expect_response(
            lambda r: r.url.endswith("/" + shared) and r.request.method == "POST"
        ) as saved:
            line.get_by_role("button", name="Save new version").press("Enter")
        assert saved.value.status == status

    guidance = "Private guidance: reconcile form BLUE-34 with the register."
    with desk.session(origin, guest) as page:
        panel = session(page)
        revise(page, panel, guidance, 200)
        expect(panel).to_contain_text("corrected.")
        current = api(token, shared)
        assert current["revision"] == book["revision"] + 1
        assert current["workbook"]["draft"]["role"] == role
        assert not current["can_publish"] and current["review"]["pending"] == 1
        refused(409, token, shared, edit(book, publish))
        refused(409, token, shared, edit(current, publish))
        refused(409, independent, shared, edit(old, approve))
        revise(page, panel, "Late unsaved guidance.", 404)
        expect(panel).not_to_contain_text(guidance)
        expect(page.locator("[data-view=studio]")).to_have_count(0)
        refused(404, guest, shared)
    print("Passed independent approval reset, competing old revision and guest withdrawal before save.")

    with desk.session(origin, independent) as page:
        panel = session(page)
        open_draft(panel)
        expect(panel.get_by_role("button", name="Open decisions")).to_have_count(0)
        expect(panel).to_contain_text(guidance)
        expect(panel).not_to_contain_text("Late unsaved guidance.")
        panel.get_by_role("combobox", name="Decision", exact=True).select_option("approved")
        panel.get_by_label("Review note").fill("Checked the corrected guidance.")
        panel.get_by_role("button", name="Record review").press("Enter")
        expect(panel).to_contain_text("Ready for publication")
        expect(panel.get_by_role("button", name="Publish reviewed version")).to_have_count(0)
        expect(panel).to_contain_text("Review approved.")
        expect(panel.locator(".review-sheet")).not_to_contain_text("0 pending")
        capture(desk.args, page, panel.locator(".review-sheet"), "approved-revision")
    with desk.session(origin, token) as page:
        panel = session(page, owner=True)
        open_draft(panel)
        shortcut = panel.get_by_role("button", name="Open decisions", exact=True)
        expect(shortcut).to_have_count(1)
        shortcut.press("Enter")
        decisions = panel.locator("summary").filter(has_text="Decisions (")
        expect(decisions).to_be_focused()
        expect(panel.get_by_label("authority", exact=True)).to_be_visible()
        decisions.press("Enter")
        publish_button = panel.get_by_role("button", name="Publish reviewed version")
        capture(desk.args, page, publish_button, "reviewed-publication")
        publish_button.press("Enter")
        expect(panel.locator(".review-sheet")).to_contain_text("Published")
        capture(desk.args, page, panel.locator(".review-sheet"), "published-library")
    latest = api(token, shared)
    assert latest["review"]["published"] and not latest["can_publish"]
    assert not latest["can_review"] and latest["revision"] == current["revision"]
    assert api(token, library) == role == api(token, root + "/role", {
        "revision": current["revision"], "confirm_portable": True, "role_digest": digest,
    })
    for key in (guest, independent):
        refused(404, key, library)
        refused(403, key, "roles", role)
    assert api(token, "seats")["items"] == before
    print("Passed exact reviewed library and portable handoff, private example exclusion and non-admin isolation.")
