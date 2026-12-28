"""Exercise inherited administrative access from the shared group browser fixture."""

from playwright.sync_api import expect

from quarantine_browser import button


def review(
    panel,
    reader,
    worker,
    other,
    group,
    role,
    holder,
    namesake,
    reviewer,
    layout,
    task,
    prior,
):
    owner = panel.page
    worker.request("employees", {"label": "Temporary colleague"})
    button(panel, "Group roles").press("Enter")
    choice = panel.get_by_label("Group and role")
    choice.select_option(value=group + "/" + role)
    picker = panel.get_by_role("combobox", name="Reviewer", exact=True)
    # One of the two Taylor Lees holds the role both directly and through
    # the group. Their namesake has to decide using a separate passkey.
    for excluded in [holder, namesake]:
        expect(picker.locator(f'option[value="{excluded}"]')).to_have_count(0)
    expect(picker.locator(f'option[value="{reviewer}"]')).to_contain_text(reviewer)
    picker.select_option(value=reviewer)
    panel.get_by_label("Why review this access?").fill("Seasonal staff rotation")
    panel.get_by_label("Request reference").fill("IAM-421")
    panel.get_by_label("Review within (hours)").fill("2")
    expect(panel).to_contain_text("1 would keep this role")
    expect(button(panel, "Suspend now")).to_have_count(0)
    layout(owner, panel, "assignment")
    button(panel, "Check request").press("Enter")
    dialog = panel.get_by_role("dialog")
    expect(button(dialog, "Back")).to_be_focused()
    expect(dialog).to_contain_text("Staff administration")
    expect(dialog).to_contain_text("create employees")
    expect(dialog).to_contain_text("2 hours")
    dialog.get_by_text("Grant details", exact=True).press("Enter")
    for identity in [role, group, reviewer]:
        expect(dialog).to_contain_text(identity)
    layout(owner, dialog, "request")
    button(dialog, "Request review").press("Enter")
    expect(panel).to_contain_text("Review requested.")
    assert other.request("enterprise/access-reviews/mine")["items"] == []
    reader.locator("#passkey-login").click()
    button(reader, "Access reviews").click()
    inbox = reader.locator(".access-review")
    expect(inbox).to_contain_text("Seasonal support")
    expect(inbox).to_contain_text("Staff administration")
    expect(inbox).to_contain_text("create employees, view usage")
    expect(inbox).not_to_contain_text("Quinn Grant")
    for name in ["Set time limit", "Remove request access", "Suspend access"]:
        expect(button(inbox, name)).to_have_count(0)
    layout(reader, inbox, "decision")
    button(inbox, "Remove group role").press("Enter")
    confirm = inbox.get_by_role("dialog")
    expect(confirm).to_contain_text("1 would keep this role")
    expect(confirm).to_contain_text("task requests stay unchanged")
    reference = confirm.get_by_label("Decision reference")
    expect(reference).to_be_focused()
    reference.fill("IAM-422")
    layout(reader, confirm, "removal")
    button(confirm, "Remove group role").press("Enter")
    expect(inbox).to_contain_text("No decisions waiting.")
    button(panel, "Refresh reviews").press("Enter")
    expect(panel).to_contain_text("IAM-422")
    expect(panel).to_contain_text("Removed")
    layout(owner, panel, "history")
    worker.request("employees", {"label": "Should be denied"}, status=403)
    other.request("employees", {"label": "Still assigned directly"})
    worker.request("teams", {"label": "Independent permission"})
    worker.request("tasks", dict(task, title="New receipt"), status=202)
    assert worker.request("tasks/" + prior)["task"]["id"] == prior
    print(
        "PASS: current passkey, separate admin role review, exact removal and surviving independent grants."
    )
