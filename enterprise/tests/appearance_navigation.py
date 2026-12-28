"""Keyboard navigation with a tall published identity in a local Enterprise fixture."""

from playwright.sync_api import expect

from desktop_zoom import capture, emulate


def reachable(target):
    expect(target).to_be_focused()
    # A clipped button still has a full bounding box and passes to_be_visible.
    assert target.evaluate("""async el => {
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const r = el.getBoundingClientRect();
        const hit = y => el.contains(document.elementFromPoint(r.left + r.width / 2, y));
        return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight &&
            hit(r.top + 2) && hit(r.bottom - 2);
    }"""), target


def check_reviewer(args, new_page, origin, call, execute, seat, look):
    team = next(t for t in call("teams")["items"] if t["label"] == seat["name"])
    reviewer = call("employees", {"label": "Ari Miller"})["id"]
    call("teams/" + team["id"] + "/members", {"employee_id": reviewer, "role": "reviewer"})
    key = call(f"employees/{reviewer}/session", {})["token"]
    task = call("tasks", {
        "seat_id": seat["id"], "title": "Confirm the delivery notice",
        "input": {"resource": "demo/billing/delivery-check", "field": "status",
                  "value": "reviewed", "expected_revision": 0},
    })["id"]
    execute()
    proposal = call("tasks/" + task)["review"]
    path = "**/proposals/" + proposal["id"] + "/approve"
    for width, height, factor in ((375, 812, 1), (320, 640, 1), (1280, 900, 2), (1280, 900, 4)):
        page = new_page()
        page.set_viewport_size({"width": width, "height": height})
        session = page.context.new_cdp_session(page)
        if factor > 1:
            emulate(page, session, factor)
        page.goto(origin)
        loc = page.locator
        expect(loc(".company-notice")).to_have_text(look["notice"])
        expect(loc(".brand")).to_contain_text(look["name"])
        loc("#token").fill(key)
        loc("#enter").press("Enter")
        expect(loc("#account-kind")).to_have_text("Employee")
        expect(loc("#account-name")).to_have_text("Ari Miller")
        expect(loc("#administration .appearance")).to_have_count(0)
        loc("#menu").press("Enter")
        expect(loc("#rail")).to_have_class("is-open")
        assert loc("#rail").evaluate("""el => {
            const blocks = [...el.children].filter(child => !child.hidden);
            return el.scrollWidth <= el.clientWidth + 1 &&
                blocks.every((child,i) => !i || blocks[i-1].getBoundingClientRect().bottom
                    <= child.getBoundingClientRect().top + 1);
        }""")
        for selector in (".brand", ".company-help", "#finder", "#account", "#leave"):
            loc(selector).focus()
            reachable(loc(selector))
        page.keyboard.press("Escape")
        reachable(loc("#menu"))
        page.keyboard.press("Enter")
        reachable(loc("[data-view=desk]"))
        page.keyboard.press("Tab")
        reachable(loc("[data-view=review]"))
        if args.screenshots:
            capture(page, session, args.directory / f"reviewer-menu-{width}-{factor}x.png")
        expect(loc("[data-view=review]")).to_be_focused()
        page.keyboard.press("Enter")
        expect(loc("#menu")).to_have_attribute("aria-expanded", "false")
        expect(loc("[data-view=review]")).to_have_attribute("aria-current", "page")
        expect(loc("#decisions")).not_to_have_attribute("aria-busy", "true", timeout=12000)
        expect(loc("#decision-status")).to_contain_text("1 task decision")
        item = loc(f'.decision-row[data-task="{task}"]')
        expect(item).to_contain_text("Confirm the delivery notice")
        item.press("Enter")
        card = loc(".approval-card")
        expect(card).to_contain_text(proposal["effect"]["target"]["resource"])
        expect(card).to_contain_text("reviewed")
        approve = card.get_by_role("button", name="Approve this action")
        approve.focus()
        reachable(approve)
        if args.screenshots:
            capture(page, session, args.directory / f"reviewer-action-{width}-{factor}x.png")
        if factor == 4:
            with page.expect_response(path) as confirmation:
                page.keyboard.press("Enter")
            assert confirmation.value.ok
            assert confirmation.value.request.post_data_json == {"digest": proposal["digest"]}
        else:
            page.keyboard.press("Escape")
            expect(item).to_be_focused()
        page.close()
    execute()
    receipt, = call("tasks/" + task)["receipts"]
    assert receipt["verified"] and receipt["evidence"]["source"] == "fixture-readback"
    print("A non-admin reviewer reached the full action and approved once at 400% reflow.")
