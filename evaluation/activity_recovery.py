"""Check two development API replicas and an offline, paused activity restore.

Requires matching PostgreSQL client utilities on PATH and a dedicated
loopback or network-disabled socket fixture. This exercises local controls, not delivery.
"""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from fixture_api import Api, RequestFailure, database, empty_database, serving


def sql(args, env, statement):
    name = urlsplit(env["DATABASE_URL"]).path[1:]
    assert re.fullmatch("oe_eval_[a-f0-9]{32}", name)
    return subprocess.run([
        "docker", "exec", "-i", args.postgres, "psql", "-XqAt", "-v", "ON_ERROR_STOP=1",
        "-U", "openemployee", "-d", name,
    ], input=statement, text=True, stdout=subprocess.PIPE, timeout=120, check=True).stdout.strip()


def cli(args, env, *command):
    subprocess.run([args.binary, *command], check=True, env=env,
                   stdout=subprocess.DEVNULL, timeout=240)


def settings(api, body=None, expected_status=200):
    try:
        data = api.call("local/activity", body, prefix="", method="PUT" if body else "GET")
    except RequestFailure as error:
        assert error.status == expected_status, error.status
        return
    assert expected_status == 200
    # The release scheduler must be tested separately in a network-isolated installation.
    assert data["mode"] == "development" and data["fixture"] is False
    return data


def withheld(view):
    assert not view["include_counts"] and not view["include_usage"]
    assert all(view[key] is None for key in ("usage_since", "humans", "agents", "tasks_created", "tasks_completed"))


def check(args):
    with ExitStack() as stack:
        root = Path(stack.enter_context(TemporaryDirectory(dir=args.directory)))
        original, token = stack.enter_context(database(args))
        original.pop("OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT", None)
        original.pop("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", None)
        original["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / "objects")
        with serving(args.binary, original) as a, serving(args.binary, original) as b:
            left, right = Api(a, token), Api(b, token)
            initial = settings(left)
            assert initial == settings(right)
            assert initial["include_counts"] and not initial["include_usage"]
            assert initial["day"] is None and initial["attempts"] == 0

            admin_id = left.call("session", prefix="")["id"]
            opt_in = {"revision": initial["revision"], "include_counts": True, "include_usage": True}
            opted_in = settings(left, opt_in)
            assert opted_in == settings(right) and opted_in["include_usage"]
            settings(right, opt_in, expected_status=409)
            settings(right, dict(opt_in, revision=opted_in["revision"], include_counts=False), expected_status=422)

            # The development build has no scheduler. Stage a retry after
            # a missing response, plus a live worker the restore must pause.
            sql(args, original, """
                WITH team AS (
                    INSERT INTO teams(id,label) VALUES (gen_random_uuid(),'Review desk') RETURNING id
                ), principal AS (
                    INSERT INTO principals(id,name,kind) VALUES(gen_random_uuid(),'Reviewer','agent') RETURNING id
                ), pack AS (
                    INSERT INTO role_versions(role,digest,pack) VALUES('review','r1','{}') RETURNING role,digest
                )
                INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode,paused)
                    SELECT gen_random_uuid(),team.id,principal.id,'Reviewer',pack.role,pack.digest,'supervised',false
                    FROM team, principal, pack;
                UPDATE installation_activity SET usage_since=now()-interval '3 days',
                    report_day=(now() AT TIME ZONE 'UTC')::date,report_id=gen_random_uuid(),
                    humans=1,agents=1,tasks_created=7,tasks_completed=4,attempts=1,
                    next_attempt_at=now()+interval '15 minutes';
            """)
            pending = settings(right)
            assert pending == settings(left)
            assert pending["tasks_created"] == 7 and pending["tasks_completed"] == 4
            assert pending["humans"] == pending["agents"] == pending["attempts"] == 1
            assert pending["delivered_at"] is None and pending["next_attempt_at"]
            print("PASS: two API replicas agree on default, optional settings and staged retry.", flush=True)

        retry = """
            SELECT jsonb_build_array(report_id,report_day,attempts,next_attempt_at,delivered_at)
            FROM installation_activity;
        """
        frozen = json.loads(sql(args, original, retry))
        assert frozen[0] and frozen[1] == pending["utc_day"] and frozen[2] == 1
        snapshot = root / "snapshot"
        cli(args, original, "backup", snapshot)
        assert (snapshot / "manifest.json").is_file()
        with serving(args.binary, original) as a, serving(args.binary, original) as b:
            left, right = Api(a, token), Api(b, token)
            disabled = settings(left, {"revision": pending["revision"], "include_counts": False,
                                       "include_usage": False})
            withheld(disabled)
            assert settings(right) == disabled
            settings(right, dict(opt_in, revision=pending["revision"]), expected_status=409)
            assert json.loads(sql(args, original, retry)) == frozen
            enabled = settings(right, dict(opt_in, revision=disabled["revision"]))
            assert enabled["include_counts"] and enabled["include_usage"]
            assert all(enabled[key] is None for key in ("humans", "agents", "tasks_created", "tasks_completed"))
            assert settings(left) == enabled and json.loads(sql(args, original, retry)) == frozen
            print("PASS: restart, withdrawal and opt-in do not replace or refill today's retry.", flush=True)

        restored = stack.enter_context(empty_database(args))
        restored.pop("OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT", None)
        restored.pop("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", None)
        restored["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / "restored")
        assert restored["DATABASE_URL"] != original["DATABASE_URL"]
        cli(args, restored, "restore", snapshot)
        assert sql(args, restored, """
            SELECT count(*) FROM sessions WHERE revoked_at IS NULL;
            SELECT count(*) FROM seats WHERE paused;
            SELECT count(*) FROM seats WHERE NOT paused;
        """).splitlines() == ["0", "1", "0"]
        assert json.loads(sql(args, restored, retry)) == frozen
        recovery = root / "local-recovery"
        cli(args, restored, "recovery-session", "--administrator", admin_id, "--token-file", recovery)
        with serving(args.binary, restored) as origin:
            settings(Api(origin, token), expected_status=401)
            active = settings(Api(origin, recovery.read_text().strip()))
            withheld(active)
            assert active["revision"] == pending["revision"] + 1
            assert json.loads(sql(args, restored, retry)) == frozen
        assert sql(args, original, "SELECT count(*) FROM seats WHERE NOT paused") == "1"
        print("PASS: independent restore paused the worker, revoked sessions, removed counts and kept the daily retry.")


if __name__ == "__main__":
    cli_parser = argparse.ArgumentParser(description=__doc__)
    cli_parser.add_argument("--binary", type=Path, required=True, help="Local development build only")
    cli_parser.add_argument("--postgres", required=True)
    connection = cli_parser.add_mutually_exclusive_group(required=True)
    connection.add_argument("--port", type=int)
    connection.add_argument("--postgres-socket", action="store_true",
                            help="Require Docker network none and a private bind mount at /var/run/postgresql.")
    cli_parser.add_argument("--directory", type=Path, required=True)
    args = cli_parser.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(Path(__file__).resolve().parents[1]):
        cli_parser.error("Run without Python optimization in private scratch storage outside the checkout")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
