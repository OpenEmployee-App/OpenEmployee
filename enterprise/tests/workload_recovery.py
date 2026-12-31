"""Exercise a paused Enterprise restore with inert enrollment and pending-issue rows."""

import argparse
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from uuid import UUID

from installed_recovery import LICENSE, RETENTION, Terms
from activity_recovery import cli, sql
from fixture_api import Api, RequestFailure, database, empty_database, serving
from workload_browser import seed


BASE = "enterprise/workload-bindings"


def check(args):
    with ExitStack() as stack:
        root = Path(stack.enter_context(TemporaryDirectory(dir=args.directory)))
        source, token = stack.enter_context(database(args))
        target = stack.enter_context(empty_database(args))
        for env, name in [(source, "source"), (target, "target")]:
            env.pop("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", None)
            env["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / name)
        with serving(args.binary, source) as origin:
            client = Api(origin, token)

            def api(path, body=None):
                return client.call(path, body, prefix="")

            actor = str(UUID(api("session")["id"]))
            terms = Terms(SimpleNamespace(api=api))
            assert api(LICENSE, terms.term(1))["state"] == "active"
            worker = seed(api)
            lookup = BASE + "?seat_id=" + worker.seat
            stage = api(BASE, {
                "seat_id": worker.seat, "expected_seat_revision": 1, "client_id": worker.client,
                "tenant_id": worker.tenant, "binding_id": worker.grant, "minutes": 60,
                "issuer": "https://fixture.example.test/worker",
            })
            registration = str(UUID(stage["id"]))
            api(f"{BASE}/{registration}/review", {
                "digest": stage["digest"], "identity": stage["registration"]["identity"],
            })
            # The executable has no provider. Seed only database metadata for an
            # unfinished exchange, never a signer, credential or accepted proof.
            assert sql(args, source, f"""
                INSERT INTO oe_workload_enrollments(registration_id,generation,account_id,
                  verifier_sha256,registration_digest)
                SELECT id,1,gen_random_uuid(),repeat('a',64),digest
                FROM oe_workload_bindings WHERE id='{registration}';
                INSERT INTO oe_workload_issuance(id,registration_id,generation,request_sha256,
                  requested_at,valid_until,state)
                SELECT gen_random_uuid(),registration_id,generation,repeat('b',64),
                       now(),now()+interval '5 minutes','pending'
                FROM oe_workload_enrollments WHERE registration_id='{registration}' RETURNING 1;
            """) == "1"
            original = api(lookup)
            assert original["status"] == "reviewed"
            assert original["lifecycle"] == {"generation": 1, "unconfirmed": 1}
            epoch = sql(args, source, "SELECT stream_epoch FROM oe_audit_retention")
        cli(args, source, "backup", root / "snapshot")
        cli(args, target, "restore", root / "snapshot")
        assert sql(args, target, "SELECT stream_epoch FROM oe_audit_retention") != epoch
        assert sql(args, target, "SELECT bool_and(paused) FROM seats") == "t"
        recovery = root / "operator"
        cli(args, target, "recovery-session", "--administrator", actor, "--token-file", recovery)
        with serving(args.binary, target) as origin:
            try:
                Api(origin, token).call(lookup, prefix="")
            except RequestFailure as error:
                assert error.status == 401
            else:
                raise AssertionError("The pre-restore session still works")
            client = Api(origin, recovery.read_text().strip())
            restored = api(lookup)
            assert restored["status"] == "stale" and restored["digest"] == original["digest"]
            assert restored["lifecycle"] == original["lifecycle"]
            policy = api(RETENTION)["policy"]
            assert policy["review_required"]
            api(RETENTION, {"revision": policy["revision"],
                            "change": {"action": "reconcile", "reference": "WORKLOAD-RESTORE"}})
            api(f"seats/{worker.seat}/pause", {"paused": False})
            assert api(lookup)["status"] == "stale"
            api(f"{BASE}/{registration}/withdraw", {"digest": stage["digest"]})
        state = """SELECT i.state, e.retired_at IS NOT NULL, i.confirmed_withdrawal_at IS NULL
                   FROM oe_workload_issuance i JOIN oe_workload_enrollments e USING(registration_id,generation)"""
        assert sql(args, source, state) == "pending|f|t"
        assert sql(args, target, state) == "pending|t|t"
        guards = "SELECT seat_id FROM public.oe_managed_source_guards WHERE capability='chat.channel.read'"
        assert sql(args, source, guards) == worker.seat == sql(args, target, guards)
        print("PASS: paused restore, ended session, stale enrollment after reconciliation and resume; "
              "local withdrawal preserves unconfirmed external exposure and leaves the source unchanged.")


if __name__ == "__main__":
    cli_args = argparse.ArgumentParser(description=__doc__)
    cli_args.add_argument("--binary", type=Path, required=True)
    cli_args.add_argument("--postgres", required=True)
    cli_args.add_argument("--directory", type=Path, required=True)
    options = cli_args.parse_args()
    if not __debug__ or options.directory.resolve().is_relative_to(Path(__file__).resolve().parents[2]):
        cli_args.error("Use a private scratch directory outside the checkout with assertions enabled.")
    options.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    options.postgres_socket = True
    check(options)
