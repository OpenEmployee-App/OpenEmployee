"""Crash an installed restore after pg_restore commits and before the controller can pause seats."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import tempfile
from uuid import UUID

from installed_interruption import local, verify_archive, verify_placed_files
from installed_recovery import (
    Company, Directory, Evidence, Installed, LICENSE, Stack, Terms, check_recovery, docker, release_change,
)
from ownership_upgrade import Sharing

# Only the single restore exec on a throwaway company gets this PATH.
# The API (PID 1), source database and Docker host are never signalled.
AFTER_COMMIT = b"""#!/bin/sh
set -eu
test "$PPID" -gt 1
test "$(readlink /proc/$PPID/exe)" = /usr/local/bin/openemployee
/usr/bin/pg_restore "$@"
if test "$OE_FIXTURE_DB" = oe_legacy; then
    touch /tmp/fixture-import-committed
    kill -KILL "$PPID"
else
    /usr/bin/psql --no-password -Xq -h db -U openemployee -d "$OE_FIXTURE_DB" -v ON_ERROR_STOP=1 -f /tmp/fixture.sql
    touch /tmp/"$OE_FIXTURE_DB".injected
fi
"""

# Fixed SQL in a disposable target only. Remove the injected obstacle before
# trying ordinary commands, so it cannot be mistaken for the product guard.
FAULTS = {
    "upgrade": b"CREATE TABLE employee_request_receipts (fixture boolean);",
    "pause": b"""
        CREATE SEQUENCE fixture_pauses;
        CREATE FUNCTION fixture_pause() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            PERFORM nextval('fixture_pauses');
            RAISE EXCEPTION 'fixture stopped the pause';
        END $$;
        CREATE TRIGGER pause_attempt BEFORE UPDATE OF paused ON seats
            FOR EACH ROW EXECUTE FUNCTION fixture_pause();
    """,
}


def interrupt(site, stage=None):
    if stage:
        site.db = "oe_failed_" + stage
        site.artifacts = f"/tmp/{site.db}.files"
        site.prefix = ["--credential-key-file", f"/tmp/{site.db}.key"]
        site.put("fixture.sql", FAULTS[stage])
    else:
        assert site.db == "oe_legacy"
    site.stack.compose("exec", "-T", "db", "createdb", "-U", "openemployee", site.db)
    wrapper = site.put("pg_restore", AFTER_COMMIT)
    local(site, "chmod", "0700", wrapper)
    try:
        site.stack.compose(
            "exec", "-T", "-e", "DATABASE_URL", "api", "env", "PATH=/tmp:/usr/local/bin:/usr/bin:/bin",
            "OE_FIXTURE_DB=" + site.db,
            "/usr/local/bin/openemployee", *site.prefix, "restore", "/tmp/institution",
            "--artifact-root", site.artifacts, database=site.db,
        )
    except RuntimeError:
        local(site, "test", "-f", f"/tmp/{site.db}.injected" if stage else "/tmp/fixture-import-committed")
    else:
        raise AssertionError("expected the disposable restore CLI to exit abnormally")
    finally:
        local(site, "rm", wrapper)
    if stage == "upgrade":
        site.sql("DROP TABLE employee_request_receipts")
    elif stage == "pause":
        assert site.sql("SELECT is_called FROM fixture_pauses") == "t"
        site.sql("DROP TRIGGER pause_attempt ON seats; DROP FUNCTION fixture_pause(); DROP SEQUENCE fixture_pauses")
    else:
        print("The real pg_restore committed. The fixture stopped only its restore CLI before pause.")


def state(site):
    return site.sql("""
        SELECT max(version) FROM _sqlx_migrations;
        SELECT count(*) FROM seats WHERE NOT paused;
        SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
        SELECT count(*) FROM artifact_links WHERE revoked_at IS NULL;
    """)


def rejected(site, *args):
    # A parse error, missing prerequisite or timeout cannot count as a refusal.
    check = """
        message=$(timeout 15s openemployee "$@" 2>&1) && exit 1
        case "$message" in
            *"incomplete restore; retry the original verified backup"*) exit 0 ;;
            *) exit 1 ;;
        esac
    """
    try:
        site.stack.compose(
            "exec", "-T", "-e", "DATABASE_URL", "-e", "OPENEMPLOYEE_CREDENTIAL_KEY_FILE=/tmp/" + site.db + ".key",
            "api", "sh", "-c", check, "verify-restore", *args, database=site.db,
        )
    except RuntimeError:
        raise AssertionError(f"{args[0]} did not report an incomplete restore") from None


def require_closed(site, expected, destination):
    assert state(site) == expected
    rejected(site, "doctor")
    rejected(site, "serve", "--listen", "127.0.0.1:18210", "--artifact-root", site.artifacts)
    rejected(site, "fixture-executor", "--once")
    rejected(site, "audit", "health", destination)
    admin = UUID(site.sql("SELECT id FROM principals WHERE kind='admin'"))
    rejected(site, "recovery-session", "--administrator", str(admin), "--token-file", "/tmp/invalid.session")
    rejected(site, "backup", "/tmp/invalid.backup", "--artifact-root", site.artifacts)
    local(site, "test", "!", "-e", "/tmp/invalid.session")
    local(site, "test", "!", "-e", "/tmp/invalid.backup")
    assert state(site) == expected
    print("Startup, executor, Enterprise audit, recovery and re-backup refused. No migrations ran.")


def exercise(stack, previous, current):
    first = stack.install(previous)
    source = Company(stack)
    source.start()
    assert len(json.loads(source.cli("demo"))) == 3
    source.session()
    terms = Terms(source)
    assert source.api(LICENSE, terms.term(1))["state"] == "active"
    source.api("enterprise/policy", {
        "expected_revision": 0,
        "rules": {"require_release_signoff": True, "deny_capabilities": ["workspace.preview"]},
    })
    team = Directory(source)
    change = release_change(source)
    approval = source.stage(change)
    evidence = Evidence(source)
    sharing = Sharing(source, team.task, stack.receiver_image)
    original, before = source.snapshot(), state(source)
    version, active, sessions, links = map(int, before.splitlines())
    assert version == previous.inventory[-1]["version"] and active and sessions and links
    source.backup("institution")
    archive = verify_archive(source)
    if previous.images != current.images:
        data = local(source, "tar", "-C", "/tmp", "-cf", "-", "institution")
        assert stack.install(current) == first
        source.start()
        stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=data)
    assert source.snapshot() == original and verify_archive(source) == archive
    target = Company(stack, 1)
    interrupt(target)
    verify_placed_files(target, archive[0])
    assert target.snapshot() == original and state(target) == before
    print("The committed copy still has unpaused seats, old sessions and live file invitations.")
    require_closed(target, before, evidence.destination)
    stack.compose("restart", "db")
    source.wait(source.api_port, "/readyz", 200)
    require_closed(target, before, evidence.destination)
    print("The incomplete restore stayed closed across a PostgreSQL restart.")
    for stage in ("upgrade", "pause"):
        if stage == "upgrade" and version != 134:
            continue  # This fixture conflicts only with migration 135.
        stopped = Company(stack, 1)
        interrupt(stopped, stage)
        verify_placed_files(stopped, archive[0])
        assert stopped.snapshot() == original
        expected = before
        if stage == "pause":
            expected = str(current.inventory[-1]["version"]) + "\n" + before.split("\n", 1)[1]
        require_closed(stopped, expected, evidence.destination)
        print(f"Failed {stage} stayed closed after removing the fixture fault.")
    assert verify_archive(source) == archive and source.snapshot() == original
    failures = []
    restored = Company(stack, 2)
    check_recovery(source, restored, team, evidence, original, change, approval, failures)
    sharing.check_recovery(restored)
    sharing.check_source(source)
    verify_placed_files(restored, archive[0])
    assert not failures, failures
    assert verify_archive(source) == archive and source.snapshot() == original
    assert target.snapshot() == original and state(target) == before
    assert source.api("session", actor=team.session)["id"] == team.employee
    print("A clean retry of the same archive is paused, with fresh local recovery and reconciled audit.")


def check(args):
    previous = Installed(args.previous, args.previous_digest, args.previous_revision)
    current = Installed(args.bundle, args.digest, args.revision)
    assert previous.images["database"] == current.images["database"]
    assert current.inventory[:len(previous.inventory)] == previous.inventory
    assert current.inventory[-1]["version"] >= 136
    with tempfile.TemporaryDirectory(dir=args.scratch) as tmp, ExitStack() as cleanup:
        stack = Stack(previous, Path(tmp))
        cleanup.callback(stack.close)
        stack.receiver_image = docker("image", "inspect", "--format", "{{.Id}}", args.python_image)
        exercise(stack, previous, current)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("previous", "bundle", "scratch"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("previous-digest", "previous-revision", "digest", "revision"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--python-image", default="python:3.12-slim-bookworm")
    if not __debug__:
        parser.error("Keep assertions enabled")
    check(parser.parse_args())
