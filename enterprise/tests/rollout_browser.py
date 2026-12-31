"""Rehearse a multi-team role change and its inverse on a disposable installation."""

import argparse
from pathlib import Path
import subprocess
import sys
from types import SimpleNamespace
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evaluation"))
from fixture_api import Api, RequestFailure, database, serving
from operator_matrix import Desk, fingerprint
from operator_terms import LICENSE, Terms

ROLLOUTS = "enterprise/rollouts"


def fixture_sql(args, env, sql):
    name = urlsplit(env["DATABASE_URL"]).path.removeprefix("/")
    assert args.postgres_socket and name.startswith("oe_eval_")
    subprocess.run(
        [
            "docker",
            "exec",
            "-i",
            args.postgres,
            "psql",
            "-Xq",
            "-U",
            "openemployee",
            "-d",
            name,
            "-v",
            "ON_ERROR_STOP=1",
        ],
        input=sql,
        check=True,
        text=True,
    )


def stage(api, sql):
    # No controller or executor runs here. Give two of three employees
    # outstanding work, with no task or job contents in the release read.
    sql("""
        INSERT INTO teams VALUES (gen_random_uuid(),'Customer Care');
        UPDATE seats SET team_id=(SELECT id FROM teams WHERE label='Customer Care')
        WHERE role='customer-success';
        UPDATE seats SET name=CASE role WHEN 'billing' THEN 'Elena Ortiz'
            WHEN 'operations' THEN 'Owen Chen' ELSE 'Sam Rivers' END;
        INSERT INTO workspace_hosts(name,provider,capacity,warm_seconds) VALUES ('local-test','simulated',3,300);
        INSERT INTO workspaces(seat_id,host)
            SELECT id,'local-test' FROM seats WHERE role IN ('billing','customer-success')
            ON CONFLICT (seat_id) DO NOTHING;
        INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
            SELECT gen_random_uuid(),s.id,p.id,'PRIVATE job instructions','{}','running'
            FROM seats s CROSS JOIN principals p WHERE p.kind='admin' AND s.role IN ('billing','customer-success');
        INSERT INTO workspace_leases(id,seat_id,actor_id,purpose,expires_at,task_id)
            SELECT gen_random_uuid(),seat_id,requester_id,'code',now()+interval '10 minutes',id
            FROM tasks;
        INSERT INTO workspace_code_jobs(id,task_id,seat_id,lease_id,task_revision,policy_revision,script,state)
            SELECT gen_random_uuid(),l.task_id,s.id,l.id,1,s.policy_revision,'PRIVATE job body',
                CASE WHEN s.role='billing' THEN 'uncertain' ELSE 'queued' END
            FROM workspace_leases l JOIN seats s ON s.id=l.seat_id;
    """)
    revisions = []
    for seat in api(ROLLOUTS + "/choices")["items"]:
        pack = api("roles/" + seat["role"] + "/" + seat["digest"])
        pack["mission"] += " Check delivery reports before closing the period."
        revisions.append(
            {
                "seat": seat["id"],
                "expected_digest": seat["digest"],
                "expected_policy_revision": seat["policy_revision"],
                "digest": api("roles", pack)["digest"],
            }
        )
    assert len(revisions) == 3
    signed = api(ROLLOUTS, {"minutes": 60, "changes": revisions})
    assert len({s["team"] for s in signed["seats"]}) >= 2
    return signed


def exercise(desk, page, api, sql, signed):
    release = signed["signoff"]["id"]
    path = ROLLOUTS + "/" + release
    panel = page.locator("#administration .releases")
    heading = panel.locator("h3")
    summary = panel.locator(":scope > summary")

    def button(name):
        return panel.get_by_role("button", name=name, exact=True)

    def open_release():
        page.locator("[data-view=enterprise]").press("Enter")
        summary.press("Enter")
        button("Inspect " + release[:12]).press("Enter")

    open_release()
    expect(heading).to_have_text("Release on hold")
    apply = button("Apply release")
    refresh = button("Refresh release")
    expect(apply).to_have_count(0)
    rows = panel.locator(".release-member")
    expect(rows.locator("strong")).to_have_text(
        ["Elena Ortiz", "Sam Rivers", "Owen Chen"]
    )
    expect(rows.locator(".release-flag")).to_have_text(
        ["Unsettled work", "Busy", "At checkpoint"]
    )
    assert "PRIVATE" not in str(signed)
    assert {s["role"]: s["checkpoint"] for s in signed["seats"]} == {
        "billing": "reconcile",
        "customer-success": "busy",
        "operations": "clear",
    }
    assert api(path)["seats"] == signed["seats"]

    def capture(state):
        panel.evaluate("el => el.scrollIntoView()")
        desk.record(page, state)
        if desk.args.screenshots:
            before = page.viewport_size
            page.set_viewport_size({"width": 320, "height": 830})
            panel.screenshot(path=desk.args.directory / f"panel-{state}-320.png")
            page.set_viewport_size(before)

    capture("held")

    # An uncertain job holds all three. A running job is still a hold
    # after the first job's review closes without a verified result.
    def refuse():
        try:
            api(path + "/apply", {})
        except RequestFailure as error:
            assert error.status == 409
        else:
            raise AssertionError("Held release applied")
        result = api(path)
        assert result["signoff"]["applied_at"] is None
        assert all(s["from_digest"] == s["current_digest"] for s in result["seats"])

    refuse()
    summary.press("Enter")
    sql("""UPDATE workspace_code_jobs SET state=CASE state
        WHEN 'uncertain' THEN 'unconfirmed' ELSE 'running' END;""")
    refuse()
    summary.press("Enter")
    expect(panel).to_contain_text("1 of 3 seats holding this release")
    expect(rows.first).to_contain_text("Sam Rivers")
    expect(rows.first).to_contain_text("Busy")
    expect(apply).to_have_count(0)
    sql("""UPDATE workspace_code_jobs SET state='done' WHERE state='running';
        UPDATE seats SET mode='autonomous' WHERE role='operations';""")
    refresh.press("Enter")
    expect(rows.first).to_contain_text("Owen Chen")
    expect(rows.first).to_contain_text("Replay needed")
    expect(apply).to_have_count(0)
    refuse()
    sql("UPDATE seats SET mode='replay' WHERE role='operations';")
    refresh.press("Enter")
    expect(heading).to_have_text("Signed release")

    # A new job races the operator: the authoritative refusal must
    # refresh the same release instead of leaving a stale Apply button.
    sql("UPDATE workspace_code_jobs SET state='queued' WHERE state='done';")
    with page.expect_response("**/api/v1/" + path + "/apply") as refused:
        apply.press("Enter")
    assert refused.value.status == 409
    expect(heading).to_have_text("Release on hold")
    expect(apply).to_have_count(0)
    expect(rows.first).to_contain_text("Sam Rivers")
    sql("UPDATE workspace_code_jobs SET state='done' WHERE state='queued';")
    refresh.press("Enter")
    expect(heading).to_have_text("Signed release")
    capture("ready")
    rows.first.get_by_text("Versions and policy", exact=True).press("Enter")
    rows.first.locator("details details summary").last.press("Enter")
    expect(rows.first.locator("pre")).to_contain_text("Check delivery reports")

    calls = []

    def interrupt(route):
        calls.append(route.request.method)
        if route.request.method == "GET":
            if fail_read:
                return route.fulfill(status=503, json={"error": {"message": "PRIVATE"}})
            return route.continue_()
        response = route.fetch(max_redirects=0)
        assert response.status == 204
        return route.abort("connectionfailed")

    fail_read = False
    page.route("**/api/v1/" + path, interrupt)
    page.route("**/api/v1/" + path + "/apply", interrupt)
    apply.press("Enter")
    expect(heading).to_have_text("Applied release")
    assert calls == ["POST", "GET"], calls
    expect(apply).to_have_count(0)
    expect(rows.locator(".release-flag")).to_have_text(["Applied"] * 3)
    applied = api(path)
    assert applied["signoff"]["applied_at"]
    panel.get_by_text("Signoff details").press("Enter")
    expect(panel.locator(".release-record")).to_contain_text(
        "Applied by " + applied["signoff"]["applied_by"]
    )
    panel.get_by_text("Signoff details").press("Enter")
    assert all(s["to_digest"] == s["current_digest"] for s in applied["seats"])
    capture("applied")
    # Later work can hold the inverse, but the release is still applied.
    sql("UPDATE workspace_code_jobs SET state='running' WHERE state='done';")
    with page.expect_response("**/api/v1/" + path) as reread:
        refresh.press("Enter")
    assert reread.value.ok
    expect(panel).not_to_have_attribute("aria-busy", "true")
    expect(heading).to_have_text("Applied release")
    expect(rows.locator(".release-flag")).to_have_text(["Applied"] * 3)
    button("Review rollback").press("Enter")
    with page.expect_response("**/api/v1/" + path + "/rollback") as signed_inverse:
        button("Sign off rollback").press("Enter")
    assert signed_inverse.value.status == 201
    inverse = signed_inverse.value.json()
    assert inverse["signoff"]["rollback_of"] == release
    rollback = ROLLOUTS + "/" + inverse["signoff"]["id"]
    expect(heading).to_have_text("Rollback on hold")
    expect(apply).to_have_count(0)
    expect(rows.first).to_contain_text("Sam Rivers")
    capture("held-inverse")
    sql("UPDATE workspace_code_jobs SET state='done' WHERE state='running';")
    refresh.press("Enter")
    expect(heading).to_have_text("Signed rollback")

    calls.clear()
    fail_read = True
    page.route("**/api/v1/" + rollback, interrupt)
    page.route("**/api/v1/" + rollback + "/apply", interrupt)
    apply.press("Enter")
    expect(heading).to_have_text("Release status unavailable")
    expect(panel).not_to_contain_text("PRIVATE")
    expect(apply).to_have_count(0)
    expect(button("Review rollback")).to_have_count(0)
    assert calls == ["POST", "GET"], calls
    capture("unavailable")
    fail_read = False
    refresh.press("Enter")
    expect(heading).to_have_text("Applied rollback")
    assert calls == ["POST", "GET", "GET"]
    restored = api(rollback)
    assert restored["signoff"]["applied_at"]
    assert all(s["current_digest"] == s["to_digest"] for s in restored["seats"])
    assert {s["seat_id"]: s["current_digest"] for s in restored["seats"]} == {
        s["seat_id"]: s["from_digest"] for s in signed["seats"]
    }
    assert api(path)["signoff"] == applied["signoff"]
    button("Release history").press("Enter")
    button("Inspect " + release[:12]).press("Enter")
    expect(heading).to_have_text("Applied release")
    expect(rows.locator(".release-flag")).to_have_text(["Drifted"] * 3)
    expect(button("Review rollback")).to_have_count(0)
    capture("drift")
    print(
        "PASS: two teams; mixed holds, reopen, 409, dropped replies, inverse, read-only recovery and drift."
    )


def check(args):
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    print("Executable SHA-256:", fingerprint(args.binary), flush=True)
    with (
        database(args, fixture=True) as (env, token),
        serving(args.binary, env) as origin,
        sync_playwright() as pw,
    ):
        admin = Api(origin, token)

        def api(path, body=None):
            return admin.call(path, body, prefix="")

        def sql(command):
            fixture_sql(args, env, command)

        assert api("local/activity")["mode"] == "fixture"
        terms = Terms(SimpleNamespace(api=api))
        assert api(LICENSE, terms.term(1))["state"] == "active"
        signed = stage(api, sql)
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--no-proxy-server",
                "--disable-gpu",
                "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
            ],
        )
        try:
            print("Chrome", browser.version, flush=True)
            desk = Desk(args, browser, "official", label="release")
            with desk.session(origin, token) as page:
                exercise(desk, page, api, sql, signed)
        finally:
            browser.close()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--postgres-socket", action="store_true", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    check(cli.parse_args())
