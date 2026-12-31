"""Check diagnostic data in real PostgreSQL archives and a recovered local API."""

import argparse
from copy import copy
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from fixture_api import Api, RequestFailure, database, empty_database, serving


def assign(actor, seat):
    return actor.call(
        "tasks",
        {"seat_id": seat, "title": "Review a fixture", "input": {"note": "private"}},
        prefix="",
    )["id"]


def trace(actor, task):
    return actor.call(f"tasks/{task}/diagnostics", prefix="")["events"]


def tables(snapshot):
    with (snapshot / "database.dump").open("rb") as archive:
        listing = subprocess.check_output(
            ["pg_restore", "--list"], stdin=archive, timeout=60, text=True
        )
    prefix = " TABLE DATA public "
    return {line.split(prefix)[1].split()[0] for line in listing.splitlines() if prefix in line}


def migrations(args, env):
    name = urlsplit(env["DATABASE_URL"]).path.removeprefix("/")
    assert re.fullmatch(r"oe_eval_[a-f0-9]{32}", name)
    rows = subprocess.check_output([
        "docker", "exec", args.postgres, "psql", "-XAtq", "-v", "ON_ERROR_STOP=1",
        "-U", "openemployee", "-d", name, "-c",
        "SELECT version,success,encode(checksum,'hex') FROM _sqlx_migrations ORDER BY version",
    ], text=True, timeout=30).splitlines()
    assert rows and all(re.fullmatch(r"[0-9]+\|t\|[a-f0-9]{96}", row) for row in rows)
    return rows


def check(args, root, original, expected=None):
    legacy = expected is not None
    snapshot = root / "snapshot"
    # A legacy CLI dumping today's database would miss the upgrade path.
    source = copy(args)
    source.binary = original
    with database(source, fixture=True) as (env, old):
        before = migrations(args, env)
        with serving(original, env) as url:
            actor = Api(url, old)
            admin = actor.call("session", prefix="")["id"]
            seat = actor.call("seats", prefix="")["items"][0]["id"]
            capture = f"seats/{seat}/diagnostics"
            actor.call(capture, {"minutes": 30}, prefix="")
            task = assign(actor, seat)
            recorded = trace(actor, task)
            assert [event["event"] for event in recorded] == ["task.assigned"]
            subprocess.run([original, "backup", snapshot], env=env, timeout=120, check=True)
            # Backup must leave the source copy and the active window alone.
            assert trace(actor, task) == recorded
            assert trace(actor, assign(actor, seat))
            actor.call(capture, prefix="", method="DELETE")
        copied = tables(snapshot)
        assert {"tasks", "history"} <= copied
        transient = {"diagnostic_windows", "run_diagnostics"}
        assert copied & transient == (transient if legacy else set())

        with empty_database(args) as restored:
            session = root / "recovery"
            for command in [
                ["restore", snapshot],
                ["recovery-session", "--administrator", admin, "--token-file", session],
            ]:
                subprocess.run(
                    [args.binary, *command], env=restored, timeout=120, check=True,
                    stdout=subprocess.DEVNULL,
                )
            after = migrations(args, restored)
            assert after[:len(before)] == before
            assert after == (expected if legacy else before)
            with serving(args.binary, restored) as url:
                try:
                    trace(Api(url, old), task)
                except RequestFailure as error:
                    assert error.status == 401
                else:
                    raise AssertionError("restored session stayed valid")
                actor = Api(url, session.read_text().strip())
                session.unlink()
                assert actor.call(f"tasks/{task}", prefix="")["task"]["seat_id"] == seat
                assert trace(actor, task) == []
                assert trace(actor, assign(actor, seat)) == []
                actor.call(capture, {"minutes": 1}, prefix="")
                fresh = trace(actor, assign(actor, seat))
                assert [event["event"] for event in fresh] == ["task.assigned"]
                assert trace(actor, task) == []
    print("PASS:", "legacy" if legacy else "current", "backup and fresh diagnostic opt-in;",
          len(before), "to", len(after), "verified migrations, through", after[-1].split("|")[0])
    return after


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--legacy", type=Path, help="Compatible earlier CLI that copied diagnostic rows")
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", type=int, required=True)
    cli.add_argument("--directory", type=Path, required=True)
    options = cli.parse_args()
    options.directory = options.directory.resolve()
    if not __debug__ or options.directory.is_relative_to(Path(__file__).resolve().parents[1]):
        cli.error("use assertions and a private directory outside the checkout")
    options.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    for key in ("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", "OPENEMPLOYEE_ARTIFACT_ROOT"):
        os.environ.pop(key, None)
    with TemporaryDirectory(dir=options.directory) as work:
        current = check(options, Path(work), options.binary)
    if options.legacy:
        with TemporaryDirectory(dir=options.directory) as work:
            check(options, Path(work), options.legacy, current)
