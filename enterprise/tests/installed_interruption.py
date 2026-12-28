"""Interrupt a disposable installed restore. Keep the original backup immutable."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from hashlib import sha256
import json
from pathlib import Path
import secrets
import tempfile
import time

from installed_recovery import (
    Company, Directory, Evidence, Installed, LICENSE, Stack, Terms, check_recovery,
    docker, release_change,
)
from ownership_upgrade import Sharing


def local(site, *args):
    return site.stack.compose("exec", "-T", "api", *args)


def failed_restore(site, path):
    try:
        site.cli("restore", "/tmp/" + path, "--artifact-root", site.artifacts)
    except RuntimeError:
        return
    raise AssertionError("expected restore rejection")


def empty(site):
    assert site.sql("""
        SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname='public';
    """) == "0"


def no_destinations(site):
    empty(site)
    for path in (site.artifacts, f"/tmp/{site.db}.key"):
        local(site, "test", "!", "-e", path)


def verify_archive(site):
    root = "/tmp/institution/"
    raw = local(site, "cat", root + "manifest.json")
    manifest = json.loads(raw)
    assert manifest["version"] == 1 and manifest["objects"] and manifest["credential_key"]
    files = {
        "database.dump": manifest["database"],
        "credential-key": manifest["credential_key"],
        **{"objects/" + digest: digest for digest in manifest["objects"]},
    }
    for path, expected in files.items():
        assert local(site, "sha256sum", root + path).split()[0].decode() == expected
    return manifest, sha256(raw).digest()


def verify_placed_files(site, manifest):
    files = {f"/tmp/{site.db}.key": manifest["credential_key"]}
    files.update({site.artifacts + "/" + key: key for key in manifest["objects"]})
    for path, digest in files.items():
        assert local(site, "sha256sum", path).split()[0].decode() == digest


def interrupt_import(site, manifest):
    # Pause only this empty target's first CREATE TABLE so we can simulate
    # losing the pg_restore connection after file placement, without a race.
    assert site.db == "oe_legacy"
    site.sql("""
        CREATE SCHEMA fault_fixture;
        CREATE FUNCTION fault_fixture.pause_import() RETURNS event_trigger
        LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(45); END $$;
        CREATE EVENT TRIGGER fixture_wait ON ddl_command_end WHEN TAG IN ('CREATE TABLE')
            EXECUTE FUNCTION fault_fixture.pause_import();
    """)
    with ThreadPoolExecutor(max_workers=1) as worker:
        result = worker.submit(failed_restore, site, "institution")
        deadline = time.monotonic() + 22
        while True:
            rows = site.sql("""
                SELECT pid FROM pg_stat_activity WHERE datname=current_database()
                AND pid<>pg_backend_pid() AND usename=current_user AND application_name='pg_restore'
                AND wait_event='PgSleep' AND query LIKE '%CREATE TABLE%';
            """)
            if rows:
                break
            assert not result.done() and time.monotonic() < deadline, "restore did not reach the fixture pause"
            time.sleep(0.25)
        pid = int(rows)
        assert site.sql(f"""
            SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
            WHERE datname='oe_legacy' AND datname=current_database() AND pid={pid}
            AND usename=current_user AND application_name='pg_restore'
            AND wait_event='PgSleep' AND query LIKE '%CREATE TABLE%';
        """) == "t"
        result.result(timeout=15)
    empty(site)
    verify_placed_files(site, manifest)
    site.sql("DROP EVENT TRIGGER fixture_wait; DROP SCHEMA fault_fixture CASCADE;")
    failed_restore(site, "institution")
    empty(site)
    verify_placed_files(site, manifest)
    print("Interrupted the active database import. SQL rolled back. Refused the already populated file paths.")


def exercise(stack, bundle, failures, previous=None):
    db = stack.install(previous or bundle)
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
    original = source.snapshot()
    if previous:
        wrong = source.put("previous-key", secrets.token_bytes(32))
        source.cli("--credential-key-file", wrong, "backup", "/tmp/legacy-mismatch",
                   "--artifact-root", source.artifacts)
        historical = local(source, "tar", "-C", "/tmp", "-cf", "-", "legacy-mismatch")
        assert stack.install(bundle) == db
        source.start()
        assert source.snapshot() == original
        stack.compose("exec", "-T", "api", "tar", "-C", "/tmp", "-xf", "-", data=historical)
        rejected = Company(stack, 1)
        rejected.db = "oe_mismatched_archive"
        stack.compose("exec", "-T", "db", "createdb", "-U", "openemployee", rejected.db)
        rejected.command("restore", "/tmp/legacy-mismatch", "--artifact-root", "/tmp/rejected.files",
                         expected_failure=True)
        assert rejected.snapshot() == original
        assert rejected.sql("""
            SELECT bool_and(paused) FROM seats;
            SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
            SELECT count(*) FROM leases;
        """) == "t\n0\n0"
        rejected.command("doctor", expected_failure=True)
        print("An internally consistent historical archive with an unrelated key was rejected after fencing.")
    source.backup("institution")
    manifest, original_digest = verify_archive(source)
    assert source.sql("SELECT count(*) FROM oe_audit_destinations WHERE secret IS NOT NULL") == "1"
    try:
        local(source, "env", "-u", "OPENEMPLOYEE_CREDENTIAL_KEY_FILE", "openemployee",
              "backup", "/tmp/no-key", "--artifact-root", source.artifacts)
    except RuntimeError:
        local(source, "test", "!", "-e", "/tmp/no-key")
        print("Source refused backup with no operator key.")
    else:
        raise AssertionError("backup completed without the operator key")
    other = source.put("other.key", secrets.token_bytes(32))
    try:
        source.cli("--credential-key-file", other, "backup", "/tmp/unrelated-key", "--artifact-root", source.artifacts)
    except RuntimeError:
        local(source, "test", "!", "-e", "/tmp/unrelated-key")
        print("Source refused backup with a different, well-formed key.")
    else:
        local(source, "test", "-s", "/tmp/unrelated-key/manifest.json")
        failures.append("backup accepted an unrelated operator key")
        print("FAIL: a backup completed with a different, well-formed key.")

    target = Company(stack, 1)
    stack.compose("exec", "-T", "db", "createdb", "-U", "openemployee", target.db)
    local(source, "cp", "-a", "/tmp/institution", "/tmp/incomplete")
    key = "/tmp/incomplete/credential-key"
    local(source, "mv", key, "/tmp/removed.key")
    failed_restore(target, "incomplete")
    no_destinations(target)
    local(source, "cp", other, key)
    failed_restore(target, "incomplete")
    no_destinations(target)
    print("Missing and mismatched snapshot keys rejected before writing any destination.")

    interrupt_import(target, manifest)
    assert verify_archive(source) == (manifest, original_digest) and source.snapshot() == original
    sharing.check_source(source)
    recovered = Company(stack, 2)
    check_recovery(source, recovered, team, evidence, original, change, approval, failures)
    verify_placed_files(recovered, manifest)
    sharing.check_recovery(recovered)
    sharing.check_source(source)
    assert source.snapshot() == original and verify_archive(source) == (manifest, original_digest)
    assert source.api("session", actor=team.session)["id"] == team.employee
    print("Fresh database and paths recovered from the original archive. Source remains active.")


def check(args):
    bundle = Installed(args.bundle, args.digest, args.revision)
    previous = None
    if args.previous:
        previous = Installed(args.previous, args.previous_digest, args.previous_revision)
        assert previous.images["database"] == bundle.images["database"]
        assert bundle.inventory[:len(previous.inventory)] == previous.inventory
    failures = []
    with tempfile.TemporaryDirectory(dir=args.scratch) as tmp, ExitStack() as cleanup:
        stack = Stack(previous or bundle, Path(tmp))
        cleanup.callback(stack.close)
        stack.receiver_image = docker("image", "inspect", "--format", "{{.Id}}", args.python_image)
        exercise(stack, bundle, failures, previous)
    assert not failures, failures


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--digest", required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--python-image", default="python:3.12-slim-bookworm")
    parser.add_argument("--previous", type=Path, help="An older fixture that accepted a wrong key at backup time")
    parser.add_argument("--previous-digest")
    parser.add_argument("--previous-revision")
    args = parser.parse_args()
    if any((args.previous, args.previous_digest, args.previous_revision)) and not all((
        args.previous, args.previous_digest, args.previous_revision,
    )):
        parser.error("provide all three predecessor arguments for the historical wrong-key check")
    if not __debug__:
        parser.error("Keep assertions enabled")
    check(args)
