"""Exercise a trusted bundle on local Linux Docker using a disposable company."""

import argparse
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import io
import ipaddress
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time
from urllib import error, request
import uuid
import zipfile

from offline import V3_WORKERS, WORKERS, archive_ids, image_id, load, require, tag, verify


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True).strip()


def invoice():
    """Create a one-page text PDF without installing a host document processor."""
    line = b"BT /F1 14 Tf 50 720 Td (Invoice 203: paid) Tj ET"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
        b"/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(line), line),
    ]
    pdf = b"%PDF-1.4\n"
    offsets = b"xref\n0 6\n0000000000 65535 f \n"
    for index, obj in enumerate(objects, 1):
        offsets += b"%010d 00000 n \n" % len(pdf)
        pdf += b"%d 0 obj\n%s\nendobj\n" % (index, obj)
    return pdf + offsets + b"trailer\n<< /Root 1 0 R /Size 6 >>\nstartxref\n%d\n%%%%EOF\n" % len(pdf)


def local_api(url, token):
    client = request.build_opener(request.ProxyHandler({}))

    def api(path, body=None, raw=False, method=None):
        headers = {
            "Authorization": "Bearer " + token,
            "Content-Type": "application/octet-stream" if raw else "application/json",
            "Idempotency-Key": uuid.uuid4().hex,
        }
        if not raw and body is not None:
            body = json.dumps(body).encode()
        req = request.Request(url + "/api/v1/" + path, data=body, headers=headers, method=method)
        with client.open(req, timeout=60) as response:
            if response.status == 204:
                return None
            data = response.read()
            return data if raw else json.loads(data)

    return api


def check_files(api, folder, compose):
    team = api("teams", {"label": "PDF Team"})["id"]
    role = json.loads((folder / "roles/operations.json").read_text())
    role["capabilities"] = ["document.read"]
    digest = api("roles", role)["digest"]
    model = api("models", {"profile": {
        "label": "Unused endpoint", "endpoint": "http://127.0.0.1:1", "model": "local",
        "data": {"scope": "all_authorized"}, "max_call_micros": 0,
    }})["id"]
    seat = api("seats", {
        "team_id": team, "role": role["role"], "digest": digest,
        "name": "PDF agent", "mode": "supervised", "primary": model,
    })["id"]
    task = api("tasks", {"seat_id": seat, "title": "Invoice 203", "input": {}})["id"]
    pdf = invoice()
    rev = json.loads(api("artifacts?task=" + task + "&label=invoice.pdf", pdf, True))["id"]
    path = "artifacts/" + rev
    preview = api(path + "/preview", raw=True)
    require(b"Invoice 203: paid" in preview, "PDF reader did not extract the expected text")

    compose("stop", "--timeout", "2", "pdf")
    try:
        api(path + "/preview", raw=True)
    except error.HTTPError as exc:
        require(exc.code == 400, "Unexpected response when the reader was unavailable")
    else:
        raise ValueError("Preview must fail closed without the isolated reader")
    require(api(path, raw=True) == pdf, "Original download changed during reader outage")
    compose("up", "-d", "--wait", "--no-build", "--pull", "never", "--wait-timeout", "180", "pdf")
    require(api(path + "/preview", raw=True) == preview, "Preview did not recover on restart")
    return model, task


def check_workers(compose, network_id, version):
    workers = WORKERS if version >= 9 else V3_WORKERS
    compose("--profile", "*", "up", "-d", "--no-build", "--pull", "never", "--wait",
            "--wait-timeout", "240")
    for name in workers:
        ident = compose("--profile", "*", "ps", "-q", name)
        info = json.loads(docker("inspect", ident))[0]
        require(info["Args"] == [name] and info["State"]["Running"] and not info["RestartCount"],
                f"Worker did not start cleanly: {name}")
        require([net["NetworkID"] for net in info["NetworkSettings"]["Networks"].values()] == [network_id],
                f"Worker outside the disposable network: {name}")
        mounts = {m["Destination"]: m for m in info["Mounts"]}
        require(not mounts["/secrets/credential-key"]["RW"] and "/var/lib/openemployee" not in mounts
                and "/run/openemployee-pdf" not in mounts, f"Unexpected storage access for {name}")
        compose("--profile", "*", "exec", "-T", name, "openemployee", name, "--once")
    compose("--profile", "*", "stop", "--timeout", "15", *workers)
    print(f"Verified {len(workers)} optional worker commands, secret mounts and isolated network.", flush=True)


def sql(compose, text, database="openemployee"):
    return compose("exec", "-T", "db", "psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1",
                   "-U", "openemployee", "-d", database, stdin=text)


def check_migrations(compose, folder, database="openemployee"):
    expected = json.loads((folder / "database-migrations.json").read_text(encoding="utf-8"))
    actual = json.loads(sql(compose, """
        SELECT coalesce(json_agg(json_build_object(
            'version',version,'sha384',CASE WHEN success THEN encode(checksum,'hex') END)
            ORDER BY version),'[]'::json) FROM _sqlx_migrations;
        """, database))
    require(actual == expected, f"Database migration inventory mismatch: {database}")
    print(f"Verified {len(actual)} migrations in {database} through {actual[-1]['version']}.", flush=True)


def check_activity(compose, api):
    settings = api("local/activity")
    require(settings["endpoint"] == "https://telemetry.openemployee.app/v1/activity"
            and settings["include_usage"] is False and settings["usage_since"] is None
            and settings["delivered_at"] is None, "Unexpected initial reporting settings")
    update = {"revision": settings["revision"], "include_usage": True}
    controls = "include_counts" in settings
    if controls:
        require(settings["include_counts"] is True, "Expected workforce counts on by default")
        update["include_counts"] = True
    elif "enabled" in settings:
        update["enabled"] = True
    changed = api("local/activity", update, method="PUT")
    require(changed["include_usage"] is True and changed["usage_since"] is not None,
            "Could not enable optional reporting in the isolated company")
    # Simulate an unsent snapshot so restoring the backup exercises withdrawal
    # without waiting for a full UTC day or allowing any network delivery.
    snapshot = sql(compose, """
        UPDATE installation_activity SET
            report_day=(now() AT TIME ZONE 'UTC')::date, report_id=gen_random_uuid(),
            humans=1, agents=1, tasks_created=1, tasks_completed=0,
            attempts=1, next_attempt_at=now()+interval '15 minutes'
        WHERE usage_since IS NOT NULL AND delivered_at IS NULL
        RETURNING report_id;
    """)
    return controls, str(uuid.UUID(snapshot))


def check_restored_activity(compose, controls, snapshot):
    if controls:
        cleared = sql(compose, """
            SELECT report_id FROM installation_activity
            WHERE NOT include_counts AND usage_since IS NULL
              AND report_day IS NOT NULL AND humans IS NULL AND agents IS NULL
              AND tasks_created IS NULL AND tasks_completed IS NULL
              AND attempts=1 AND next_attempt_at IS NOT NULL AND delivered_at IS NULL;
        """, "oe_restored")
        require(cleared == snapshot, "Restore retained optional counts or lost the daily retry record")
        print("Verified workforce defaults and installation-only restore.", flush=True)
        return
    # Earlier packages retained the basic retry record on restore.
    retained = sql(compose, """
        SELECT report_id FROM installation_activity
        WHERE usage_since IS NULL AND tasks_created IS NULL AND tasks_completed IS NULL
          AND humans=1 AND agents=1 AND delivered_at IS NULL;
    """, "oe_restored")
    require(retained == snapshot, "Restore retained usage or lost the daily retry record")
    print("Verified first-run defaults and optional reporting reset on restore.", flush=True)


def check_workspace(client, url, folder, version):
    def fetch(path, mime):
        with client.open(url + path, timeout=10) as response:
            require(response.geturl() == url + path and response.headers.get_content_type() == mime,
                    f"Unexpected workspace response for {path}")
            return response.read()

    page = fetch("/", "text/html")
    styles = fetch("/assets/desk.css", "text/css")
    require(b"/assets/desk.js" in page and b"/assets/desk.css" in page
            and b"./workspace.js" in fetch("/assets/desk.js", "text/javascript")
            and b"/task-board" in fetch("/assets/workspace.js", "text/javascript"),
            "Missing offline task workspace")
    require(b"/assets/dm-sans.woff2" in styles and b"/assets/hills.svg" in styles
            and fetch("/assets/dm-sans.woff2", "font/woff2").startswith(b"wOF2")
            and b"SIL Open Font License" in fetch("/assets/dm-sans-license.txt", "text/plain")
            and b"<svg" in fetch("/assets/hills.svg", "image/svg+xml"),
            "Missing local typeface, license or sign-in illustration")
    print("Verified the disconnected task workspace, illustration and local font.", flush=True)
    if version >= 13:
        for name in ("passkey-notices.txt", "dm-sans-license.txt"):
            require(fetch("/assets/" + name, "text/plain") == (folder / name).read_bytes(),
                    f"The installed application has a different notice: {name}")
        require(b"passkey-login" in page and b"PublicKeyCredential" in
                fetch("/assets/passkeys.js", "text/javascript"),
                "Passkey sign-in assets missing")
        print("Verified local passkey assets and matching offline notices.", flush=True)
    if version >= 25:
        for asset, example in (("mcp-example", "invoice-connection"), ("mcp-lookup", "order-lookup")):
            require(fetch(f"/assets/{asset}.json", "application/json") ==
                    (folder / "fixtures/mcp" / (example + ".json")).read_bytes(),
                    "Installed MCP download differs from the offline example")


def check_mcp(folder, api, model):
    """Configure the packaged lookup without calling an external server or starting work."""
    definition = json.loads((folder / "fixtures/mcp/order-lookup.json").read_bytes())
    require(definition["endpoint"] == "https://orders.example.invalid", "Unexpected example server")
    team = api("teams", {"label": "Offline dispatch"})["id"]
    connection = api("connections", dict(definition, team_id=team))["id"]
    grant = {"connection": connection, "capability": "orders.lookup", "require_review": True}
    scopes = {order: api("bindings", {"team_id": team, "grant": dict(grant, resource=order)})["id"]
              for order in ("ORD-42", "ORD-99")}
    role = json.loads((folder / "roles/operations.json").read_bytes())
    role["capabilities"] = ["orders.lookup"]
    seat = {"team_id": team, "role": role["role"], "digest": api("roles", role)["digest"],
            "mode": "supervised", "primary": model, "bindings": [], "start_paused": True}
    first, second = [api("seats", dict(seat, name=name))["id"] for name in ("Morgan", "Sam")]

    def check(worker, enabled):
        tool, = api(f"seats/{worker}/mcp-tools")["items"]
        require(tool["name"] == "lookup_order" and tool["connection_id"] == connection
                and {b["resource"]: b["id"] for b in tool["bindings"]} == scopes
                and all(b["require_review"] and not b["include_children"] for b in tool["bindings"])
                and {b["resource"] for b in tool["bindings"] if b["enabled"]} == enabled,
                "Unexpected offline MCP assignment")
        return tool["revision"]

    def change(revision, values):
        api(f"seats/{first}/mcp-tools", {"connection_id": connection, "name": "lookup_order",
            "expected_revision": revision, "enabled_bindings": [scopes[s] for s in values]}, method="PUT")

    original = check(first, set())
    change(original, ["ORD-42"])
    selected = check(first, {"ORD-42"})
    check(second, set())
    try:
        change(original, ["ORD-99"])
    except error.HTTPError as exc:
        exc.close()
        require(exc.code == 409, "Unexpected stale MCP selection response")
    else:
        raise ValueError("An outdated MCP selection changed access")
    require(check(first, {"ORD-42"}) == selected, "A stale save changed the selected resource")
    change(selected, [])
    check(first, set())
    check(second, set())
    print("Verified packaged MCP lookup, independent worker scopes, stale update and removal.", flush=True)


def check_chat(api, version):
    """Use real local setup endpoints, without any provider token or installation."""
    def fresh():
        return str(uuid.uuid4())

    origin = "https://desk.example.org"
    base = "chat-setup/"
    slack = api(base + "slack/preview", {
        "id": fresh(), "origin": origin, "workspace": "TFIXTURE", "name": "Offline desk",
    })
    require(slack["manifest"]["oauth_config"]["scopes"]["bot"] == ["app_mentions:read", "commands"],
            "Unexpected Slack permissions")
    google = api(base + "google/preview", {
        "id": fresh(), "origin": origin, "label": "Offline desk",
        "project_number": "123456789012", "domain_id": "company",
    })["review"]
    require(google["audience"] == origin + "/api/v1/ingress/google-chat/" + google["plan"]["id"],
            "Unexpected Google Chat audience")
    webex = api(base + "webex/preview", {
        "id": fresh(), "origin": origin, "label": "Offline desk", "org_id": "company", "bot_id": "bot",
    })["review"]
    hook = webex["webhook"]
    require(hook["filter"] == "roomType=direct" and hook["event"] == "created"
            and hook["resource"] == "messages"
            and hook["targetUrl"] == origin + "/api/v1/ingress/webex/" + webex["plan"]["id"],
            "Unexpected Webex subscription preview")
    if version >= 9:
        zoom = {"id": fresh(), "origin": origin, "label": "Zoom desk", "team_id": None,
                "account_id": "example", "bot_jid": "bot@xmpp.zoom.us"}
        reviewed = api(base + "zoom/preview", zoom)["review"]
        require(reviewed["plan"] == zoom and reviewed["event"] == "bot_notification"
                and reviewed["audience"] == origin + "/api/v1/ingress/zoom-chat/" + zoom["id"],
                "Unexpected Zoom delivery address or account")
        mm = {"id": fresh(), "label": "Mattermost desk", "team_id": fresh(),
              "approved_server": "https://chat.example.org", "remote_team": "a" * 26,
              "bot_id": "b" * 26}
        reviewed = api(base + "mattermost/preview", mm)["review"]
        require(reviewed == {"plan": mm, "scope": "mattermost.private_requests.v1"}
                and not api(base + "mattermost")["items"], "Unexpected Mattermost preview or registration")
        print("Verified offline Zoom and Mattermost receiver previews.", flush=True)
    if version >= 12:
        line = {"id": fresh(), "origin": origin, "label": "Private desk", "team_id": None,
                "domain_id": 12345678, "bot_id": 2000001}
        reviewed = api(base + "line-works/preview", line)["review"]
        require(reviewed["plan"] == line and reviewed["scope"] == "line_works.selected_private_requests.v1"
                and reviewed["audience"] == origin + "/api/v1/ingress/line-works/" + line["id"]
                and not api(base + "line-works")["items"], "Unexpected LINE WORKS receiver or registration")
        print("Verified the selected-member LINE WORKS receiver preview.", flush=True)
    require(not api(base + "webex")["items"] and not api(base + "slack")["items"]
            and not api(base + "intake")["items"], "A preview created a registration")

    connection, tenant, bot, app = fresh(), fresh(), fresh(), fresh()
    plan = {"id": connection, "label": "Offline receiver", "team_id": None,
            "tenant_id": tenant, "bot_id": bot, "service_url": "https://smba.trafficmanager.net/amer/"}
    preview = api(base + "teams/preview", plan)
    require(preview["review"]["plan"] == plan, "Teams preview changed the receiver")
    saved = api(base + "teams", {"plan": plan, "digest": preview["digest"]})
    require(saved["connection"] == connection, "Unexpected Teams receiver")
    package = api(base + "teams/package", {
        "connection": connection, "origin": origin, "app_id": app, "app_version": "1.0.0",
        "developer_name": "Example", "website_url": "https://example.org",
        "privacy_url": "https://example.org/privacy", "terms_url": "https://example.org/terms",
    })
    raw = base64.b64decode(package["zip_base64"], validate=True)
    require(hashlib.sha256(raw).hexdigest() == package["sha256"]
            and package["tenant_id"] == tenant
            and package["messaging_endpoint"] == origin + "/api/v1/ingress/teams/" + connection,
            "Teams ZIP verification failed")
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        require(sorted(archive.namelist()) == ["color.png", "manifest.json", "outline.png"]
                and archive.testzip() is None, "Unexpected Teams package contents")
        manifest = json.loads(archive.read("manifest.json"))
    require(manifest == package["manifest"] and manifest["id"] == app
            and [(b["botId"], b["scopes"]) for b in manifest["bots"]] == [(bot, ["personal"])],
            "Teams package does not match the reviewed personal bot")
    print("Verified offline Slack, Webex and Google Chat previews and the Teams receiver and ZIP.", flush=True)


def check_knowledge(compose, folder, api, model, profile):
    vector = profile == "pgvector"
    if vector:
        preparation = (folder / "postgres-vector.sql").read_text(encoding="utf-8")
        for _ in range(2):
            report = sql(compose, preparation)
            require(report.splitlines()[0] == "0" and "vector|" in report, "Vector setup failed")
    collection = str(uuid.uuid4())
    api("knowledge/collections", {"id": collection, "label": "Dispatch records"})
    path = "knowledge/collections/" + collection
    publication = api(path + "/documents", {"expected_revision": 0, "document": {
        "external_id": "OFFLINE-31", "source_revision": "initial", "authority": "reference",
        "title": "Dispatch", "records": [{"locator": "Warehouse", "text": "Oak Street"}],
    }})
    hits = api("knowledge/search", {"query": "OFFLINE-31", "collection_id": collection})
    require(len(hits) == 1 and hits[0]["digest"] == publication["digest"], "Published search failed")
    options = api(path + "/hybrid/options")
    require(options["pgvector"] == vector, "Installed database does not match the release profile")
    generation = None
    if vector:
        setup = api(path + "/hybrid", {"backend": {"kind": "pgvector"}, "dimensions": 2,
                    "embedding_profile": model, "rerank_profile": None, "team": None}, method="PUT")
        generation = uuid.UUID(setup["generation"]).hex
    print("Verified published search and database profile:", profile, flush=True)
    return publication["digest"], generation


def work_snapshot(compose, database):
    return json.loads(sql(compose, """
        WITH roster AS (
            SELECT id,team_id,principal_id,role,role_digest FROM seats
        ), work AS (
            SELECT t.id,t.seat_id,t.requester_id,t.state,
                (SELECT json_agg(a.id ORDER BY a.id) FROM attempts a
                 JOIN proposals p ON p.id=a.proposal_id WHERE p.task_id=t.id
                 AND a.outcome IN ('dispatching','uncertain')) AS outstanding
            FROM tasks t
        ), promises AS (
            SELECT c.id,c.seat_id,c.created_by,c.outcome,c.due_at,c.state,c.revision,ct.task_id
            FROM commitments c LEFT JOIN commitment_tasks ct ON ct.commitment_id=c.id
        )
        SELECT json_build_object(
            'seats', (SELECT json_agg(r ORDER BY r.id) FROM roster r),
            'tasks', (SELECT json_agg(w ORDER BY w.id) FROM work w),
            'promises', (SELECT coalesce(json_agg(p ORDER BY p.id,p.task_id),'[]') FROM promises p),
            'paused', (SELECT bool_and(paused) FROM seats),
            'leased', EXISTS (SELECT FROM leases),
            'dispatching', EXISTS (SELECT FROM attempts WHERE outcome='dispatching'));
    """, database))


def check_restored_work(before, after):
    require(before["seats"] and before["seats"] == after["seats"], "Restored worker identities or roles changed")
    require(after["paused"] is True and after["leased"] is False, "Restored worker active or lease retained")
    # Lease recovery can requeue unfinished planning, never a possible write.
    tasks = []
    for task in before["tasks"] or []:
        if task["state"] == "running":
            task = dict(task, state="needs_reconciliation" if task["outstanding"] else "queued")
        tasks.append(task)
    require(tasks and tasks == after["tasks"] and after["dispatching"] is False,
            "Restored task ownership, state or unresolved attempt changed")
    require(before["promises"] == after["promises"], "Restored commitment or task link changed")


def check_restore(compose, digest, generation, role_digest, api, invoice_task):
    # Restore to a different database and fresh paths inside the disposable API.
    # Credentials never enter the host command line.
    compose("stop", "--timeout", "15", "executor")
    if invoice_task:
        promise = api("commitments", {
            "task_id": invoice_task, "outcome": "Confirm the invoice with the requester",
            "due_at": (datetime.now(timezone.utc) + timedelta(days=2)).isoformat(),
        })
    before = work_snapshot(compose, "openemployee")
    if invoice_task:
        require(any(p["id"] == promise["id"] and p["task_id"] == invoice_task
                    and p["seat_id"] == promise["seat_id"] and p["state"] == "planned"
                    for p in before["promises"]), "Missing original invoice commitment")
    compose("exec", "-T", "api", "openemployee", "backup", "/tmp/oe-snapshot",
            "--artifact-root", "/var/lib/openemployee")
    compose("exec", "-T", "db", "createdb", "-U", "openemployee", "oe_restored")

    def restored(*args):
        return compose("exec", "-T", "-e", "DATABASE_URL", "api", "openemployee",
                       "--credential-key-file", "/tmp/recovered-key", *args, recovery=True)

    # Challenge the installed executable against the same dump and objects,
    # but omit the credential key. Never mutate the known-good backup.
    compose("exec", "-T", "-e", "DATABASE_URL", "api", "sh", "-eu", "-c", """
        cd /tmp
        test -s oe-snapshot/credential-key
        mkdir -m 700 oe-missing-key
        cp -a oe-snapshot/manifest.json oe-snapshot/database.dump oe-snapshot/objects oe-missing-key/
        test ! -e oe-missing-key/credential-key
        if openemployee --credential-key-file /tmp/recovered-key restore /tmp/oe-missing-key \
            --artifact-root /tmp/oe-artifacts > /tmp/missing-key.log 2>&1; then
            exit 1
        fi
        grep -q 'No such file or directory' /tmp/missing-key.log
        test ! -e /tmp/recovered-key
        test ! -e /tmp/oe-artifacts
    """, recovery=True)
    require(sql(compose, "SELECT count(*) FROM pg_class WHERE relnamespace='public'::regnamespace;",
                "oe_restored") == "0", "Missing-key restore modified the empty target")
    print("Verified missing-key restore rejection before writing the target.", flush=True)
    restored("restore", "/tmp/oe-snapshot", "--artifact-root", "/tmp/oe-artifacts")
    check_restored_work(before, work_snapshot(compose, "oe_restored"))
    check = sql(compose, """
        SELECT count(*)>0 AND bool_and(revoked_at IS NOT NULL) FROM sessions;
        SELECT digest FROM knowledge_revisions r JOIN knowledge_objects o ON o.id=r.object_id
            WHERE o.external_id='OFFLINE-31';
        SELECT id FROM principals WHERE kind='admin' AND enabled;
    """, "oe_restored").splitlines()
    require(len(check) == 3 and check[:2] == ["t", digest], "Restore lost content or retained access")
    if generation:
        kind = sql(compose, f"""SELECT format_type(atttypid, atttypmod) FROM pg_attribute
            WHERE attrelid='oe_dense_{generation}'::regclass AND attname='embedding';""", "oe_restored")
        require(kind == "vector(2)", "Vector generation did not survive restore")
    pdf_hash = hashlib.sha256(invoice()).hexdigest()
    require(compose("exec", "-T", "api", "sha256sum", "/tmp/oe-artifacts/" + pdf_hash).split()[0]
            == pdf_hash, "Restored artifact bytes changed")
    key_hashes = compose("exec", "-T", "api", "sha256sum", "/tmp/recovered-key", "/secrets/credential-key")
    require(len({line.split()[0] for line in key_hashes.splitlines()}) == 1, "Credential key changed")
    restored("recovery-session", "--administrator", str(uuid.UUID(check[2])),
             "--token-file", "/tmp/recovery.session")
    role = json.loads(restored("role-export", "operations", role_digest,
                               "--token-file", "/tmp/recovery.session"))
    require(role["role"] == "operations", "Restored operator could not read the original role")
    print("Verified installed backup and restore, paused roster, task and commitment ownership, "
          "cleared leases, revoked sessions, original role, "
          "knowledge, artifacts, key and recovery administrator.", flush=True)


def wait_ready(client, url, *, timeout=120, progress=None):
    deadline = time.monotonic() + timeout
    report_after = deadline - timeout + 30
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            with client.open(url + "/readyz", timeout=min(2, remaining)) as response:
                ready = json.load(response)["ready"]
                require(type(ready) is bool, "Invalid API readiness response")
                if ready and time.monotonic() <= deadline:
                    return
        except error.HTTPError as exc:
            if exc.code != 503:
                raise
            exc.close()
        except error.URLError as exc:
            if not isinstance(exc.reason, (TimeoutError, ConnectionError)):
                raise
        except (TimeoutError, ConnectionError):
            # urllib can propagate a socket timeout after connecting, without a URLError wrapper.
            pass
        now = time.monotonic()
        if progress and report_after <= now < deadline:
            progress(min(15, deadline - now))
            report_after = time.monotonic() + 30
            continue
        time.sleep(max(0, min(0.25, deadline - now)))
    raise TimeoutError(f"API did not become ready within {timeout} seconds")


def migration_progress(command, env, seconds):
    # A count is safe to log; SQL statements, credentials and process logs are not.
    try:
        count = subprocess.check_output(
            [*command, "exec", "-T", "db", "psql", "-XqAt", "-U", "openemployee", "-d", "openemployee",
             "-c", "SELECT count(*) FROM _sqlx_migrations WHERE success"],
            text=True, env=env, timeout=seconds, stderr=subprocess.DEVNULL,
        ).strip()
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        count = ""
    print("Waiting for API readiness. Applied migrations:", count if count.isdecimal() else "unknown", flush=True)


def wait_database(ident, timeout=900):
    # A cold initdb can outlast Compose's initial health grace period.
    # The temporary socket-only server is not the final TCP service.
    deadline = time.monotonic() + timeout
    previous = None
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            state = subprocess.check_output([
                "docker", "inspect", "--type", "container", "--format",
                "{{.State.Status}} {{.RestartCount}} {{if .State.Health}}{{.State.Health.Status}}{{end}}",
                ident,
            ], text=True, timeout=min(30, remaining)).split()
        except subprocess.TimeoutExpired:
            # An unresponsive daemon cannot establish the database's health.
            if previous != "inspection timed out":
                previous = "inspection timed out"
                print("Waiting for PostgreSQL TCP readiness:", previous, flush=True)
            continue
        require(len(state) == 3 and state[:2] == ["running", "0"],
                "Database stopped, restarted or has no health check")
        status = state[2]
        if status == "healthy" and time.monotonic() <= deadline:
            return
        require(status in ("starting", "unhealthy", "healthy"), "Unknown database health")
        if status != previous:
            print("Waiting for PostgreSQL TCP readiness:", status, flush=True)
            previous = status
        time.sleep(max(0, min(2, deadline - time.monotonic())))
    if previous == "inspection timed out":
        raise TimeoutError(f"Docker inspection timed out checking database health within {timeout} seconds")
    raise TimeoutError(f"Database did not become healthy within {timeout} seconds")


def start_company(compose):
    compose("up", "-d", "--no-build", "--pull", "never", "db")
    ident = compose("ps", "--all", "-q", "db")
    require(len(ident.split()) == 1, "Expected a single database container")
    wait_database(ident)
    compose("up", "-d", "--wait", "--no-build", "--pull", "never", "--wait-timeout", "600")
    require(compose("ps", "-q", "db") == ident, "Database was replaced during startup")
    wait_database(ident)


def checked_images(folder, digest, reuse):
    images = verify(folder, digest)
    if not reuse:
        load(folder, images)
        return
    for kind, identity in images.items():
        accepted = archive_ids(folder / f"{kind}.tar", identity)
        require(image_id(tag(kind, identity)) in accepted, "Local image differs from verified archive")
    print("Verified installed images against both trusted archives.", flush=True)


def api_url(api, network, bridge, port):
    """Use the installed binding, never a guessed listener on the host."""
    require(bridge["Internal"] is True and bridge["Id"] == network["NetworkID"],
            "Acceptance stack must be offline")
    published = api["NetworkSettings"]["Ports"].get("8080/tcp")
    if published:
        require(published == [{"HostIp": "127.0.0.1", "HostPort": port}],
                "Unexpected API port binding")
        return "http://127.0.0.1:" + port
    # Some Linux engines suppress published ports on internal-only bridges.
    # Cross-check the bridge's independent endpoint inventory before login.
    member = bridge["Containers"].get(api["Id"], {})
    address = ipaddress.IPv4Address(network["IPAddress"])
    require(bridge["Driver"] == "bridge" and address.is_private
            and not (address.is_loopback or address.is_unspecified or address.is_link_local)
            and member.get("EndpointID") == network["EndpointID"]
            and member.get("IPv4Address", "").partition("/")[0] == str(address),
            "Cannot identify the installed API on the internal bridge")
    return f"http://{address}:8080"


def exercise(folder, tmp, *, slow_storage=False):
    config = json.loads((folder / "compose.json").read_text())
    manifest = json.loads((folder / "manifest.json").read_text())
    current = manifest["version"] >= 3
    image = config["services"]["api"]["image"]
    source = tmp / "operator"
    source.write_bytes(os.urandom(32))
    source.chmod(0o600)
    docker("run", "--rm", "--network", "none", "--pull", "never", "--user", "0",
           "-v", str(tmp) + ":/files", "--entrypoint", "/usr/bin/install", image,
           "-o", "999", "-g", "999", "-m", "0600", "/files/operator", "/files/key")
    password = secrets.token_hex()
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = str(sock.getsockname()[1])
    env = dict(
        os.environ, OPENEMPLOYEE_DATABASE_URL=f"postgres://openemployee:{password}@db/openemployee",
        OPENEMPLOYEE_DB_PASSWORD=password, OPENEMPLOYEE_CREDENTIAL_KEY_FILE=str(tmp / "key"),
        OPENEMPLOYEE_HTTP_PORT=port,
    )
    env.pop("COMPOSE_PROFILES", None)
    env.pop("DATABASE_URL", None)
    override = tmp / "override.json"
    overrides = {"networks": {"default": {"internal": True}}}
    if slow_storage:
        overrides["services"] = {"db": {"environment": {"PGCTLTIMEOUT": "360"},
                                         "healthcheck": {"start_period": "600s"}}}
        print("Using database startup override: PGCTLTIMEOUT=360, health grace 600s.", flush=True)
    override.write_text(json.dumps(overrides))
    project = "oe-offline-" + uuid.uuid4().hex[:12]
    command = ["docker", "compose", "--env-file", os.devnull, "-p", project,
               "-f", str(folder / "compose.json"), "-f", str(override)]

    def compose(*args, stdin=None, recovery=False):
        context = env if not recovery else dict(env, DATABASE_URL=f"postgres://openemployee:{password}@db/oe_restored")
        return subprocess.check_output(command + list(args), env=context, input=stdin, text=True).strip()

    try:
        start_company(compose)
        running = compose("ps", "--services", "--status", "running").split()
        require(set(running) == {"api", "executor", "db", "pdf"}, "Missing service")
        worker = json.loads(docker("inspect", compose("ps", "-q", "pdf")))[0]
        host = worker["HostConfig"]
        require(host["NetworkMode"] == "none" and host["ReadonlyRootfs"], "Reader isolation")
        require("ALL" in host["CapDrop"] and "no-new-privileges:true" in host["SecurityOpt"],
                "Reader privileges")
        writable = {m["Destination"] for m in worker["Mounts"] if m["RW"]}
        require(writable == {"/run/openemployee-pdf"}, "Unexpected writable reader mount")
        require(set(host["Tmpfs"]) == {"/var/lib/postgresql/data"}, "Inherited data volume")
        compose("exec", "-T", "pdf", "test", "!", "-w", "/var/lib/postgresql/data")
        require(not any(v.startswith(("DATABASE_URL=", "OPENEMPLOYEE_CREDENTIAL_KEY_FILE="))
                        for v in worker["Config"]["Env"]), "Reader has control plane credentials")
        compose("exec", "-T", "pdf", "openemployee", "pdf-worker", "--check")
        compose("exec", "-T", "executor", "sh", "-ec",
                "test -r /var/lib/openemployee && test ! -w /var/lib/openemployee")
        for service in ("executor", "api"):
            compose("exec", "-T", service, "test", "!", "-w", "/run/openemployee-pdf")
        api = json.loads(docker("inspect", compose("ps", "-q", "api")))[0]
        network, = api["NetworkSettings"]["Networks"].values()
        bridge, = json.loads(docker("network", "inspect", network["NetworkID"]))
        url = api_url(api, network, bridge, port)
        client = request.build_opener(request.ProxyHandler({}))
        wait_ready(client, url, timeout=900 if slow_storage else 120,
                   progress=lambda seconds: migration_progress(command, env, seconds))
        print("Verified API readiness after database initialization.", flush=True)
        if manifest["version"] >= 14:
            check_migrations(compose, folder)
        if manifest["version"] >= 12:
            check_workspace(client, url, folder, manifest["version"])
        auth = ["--token-file", "/tmp/fixture.session"]
        cli = ["exec", "-T", "api", "openemployee"]
        compose(*cli, "bootstrap", "--company", "Offline fixture", "--administrator", "Operator", *auth)
        digests = {}
        for role in sorted((folder / "roles").glob("*.json")):
            # Compose copies 0600 roles as root. Stream to the installed CLI
            # instead so private packages work without changing their modes.
            imported = compose(*cli, "role-import", "/dev/stdin", *auth,
                               stdin=role.read_text(encoding="utf-8")).strip()
            digests[role.stem] = imported
            if (folder / "replay").is_dir():
                for area in ("replay", "qualification/reference"):
                    example = json.loads((folder / area / role.name).read_text(encoding="utf-8"))
                    require((example["role"], example["role_digest"]) == (role.stem, imported),
                            f"{area} example does not match imported role: {role.name}")
        print(f"Verified offline bootstrap and {len(digests)} role imports.", flush=True)
        if current:
            check_workers(compose, network["NetworkID"], manifest["version"])
        token = compose("exec", "-T", "api", "cat", auth[1])
        call = local_api(url, token)
        model, invoice_task = check_files(call, folder, compose)
        print("Verified file access, PDF isolation, outage and restart.", flush=True)
        if current:
            digest, generation = check_knowledge(compose, folder, call, model, manifest["database_profile"])
            if manifest["version"] >= 25:
                check_mcp(folder, call, model)
            if manifest["version"] >= 8:
                check_chat(call, manifest["version"])
            if manifest["version"] >= 10:
                line = json.loads(compose(
                    "exec", "-T", "api", "openemployee", "chat-setup", "line-works", "preview",
                    "--domain-id", "12345678", "--operator-id", "fixture-admin",
                    "--bot-name", "Offline desk", "--description", "Private requests",
                    "--photo-url", "https://desk.example.org/bot.png",
                ))["review"]
                body = line["request"]
                require(line["operation"] == "register" and body["allowDomains"] == [12345678]
                        and body["administrators"] == ["fixture-admin"]
                        and body["enableCallback"] is False and body["enableGroupJoin"] is False,
                        "Unexpected LINE WORKS tenant preview")
                print("Verified restricted LINE WORKS registration preview.", flush=True)
            if manifest["version"] >= 11:
                check_operator_previews(compose, cli, manifest["version"])
            if manifest["version"] >= 6:
                controls, snapshot = check_activity(compose, call)
            check_restore(compose, digest, generation, digests["operations"], call,
                          invoice_task if manifest["version"] >= 26 else None)
            if manifest["version"] >= 14:
                check_migrations(compose, folder, "oe_restored")
            if manifest["version"] >= 6:
                check_restored_activity(compose, controls, snapshot)
    finally:
        compose("--profile", "*", "down", "--volumes", "--timeout", "4")


def check_operator_previews(compose, cli, version):
    def preview(*args):
        return json.loads(compose(*cli, "chat-setup", *args))

    cliq = preview("zoho-cliq", "preview", "--region", "us", "--operator-id", "1234567",
                   "--organization-id", "671001", "--operator-subject", "537.782",
                   "--name", "Queue Helper", "--description", "Private setup")["review"]
    require(cliq["url"] == "https://cliq.zoho.com/api/v3/bots" and cliq["request"] == {
        "name": "Queue Helper", "description": "Private setup", "scope": "personal",
        "execution_type": "deluge", "calls": "disabled", "channel_participation": [],
    }, "Unexpected Cliq reach or handler")
    rocket = preview("rocket-chat", "verify-bot", "--approved-server", "https://chat.example.org",
                     "--operator-id", "OperatorUser12345", "--bot-id", "InactiveBot123456",
                     "--username", "desk.bot")
    require(rocket["status"] == "review_required" and rocket["plan"]["method"] == "GET"
            and rocket["plan"]["required_bot"] == {"active": False, "roles": ["bot"], "rooms": []},
            "Unexpected Rocket.Chat account check")
    print("Verified private Cliq registration and read-only Rocket.Chat previews.", flush=True)
    if version < 12:
        return
    matrix = preview("matrix", "preview", "--server-name", "example.org", "--service-id", "queue",
                     "--sender-localpart", "_oe_queue", "--service-url", "https://service.example.org/matrix",
                     "--output-dir", "/private/matrix/queue")["review"]
    require(matrix["sender"] == "@_oe_queue:example.org" and matrix["registration"] == {
        "id": "queue", "url": "https://service.example.org/matrix", "sender_localpart": "_oe_queue",
        "namespaces": {"users": [], "aliases": [], "rooms": []}, "protocols": [],
        "rate_limited": True, "receive_ephemeral": False,
    }, "Unexpected Matrix registration authority")
    app, team, guild, owner = (str(10**17 + i) for i in range(1, 5))
    discord = preview("discord", "preview", "--application-id", app, "--bot-id", app,
                      "--team-id", team, "--guild-id", guild, "--guild-owner-id", owner)["plan"]
    install = (f"https://discord.com/oauth2/authorize?client_id={app}&scope=bot&permissions=0"
               f"&integration_type=0&guild_id={guild}&disable_guild_select=true")
    require(discord["install_url_sha256"] == hashlib.sha256(install.encode()).hexdigest()
            and discord["target"]["team_id"] == team and discord["target"]["guild_owner_id"] == owner,
            "Unexpected Discord installation target or permissions")
    print("Verified single-sender Matrix and single-server Discord previews.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--digest", required=True)
    parser.add_argument("--use-loaded-images", action="store_true",
                        help="Check and use previously loaded offline images without importing them again")
    parser.add_argument("--slow-storage", action="store_true",
                        help="Apply a longer PostgreSQL initialization deadline and health grace to older bundles")
    args = parser.parse_args()
    root = args.folder.resolve()
    checked_images(root, args.digest, args.use_loaded_images)
    with tempfile.TemporaryDirectory() as directory:
        exercise(root, Path(directory), slow_storage=args.slow_storage)
