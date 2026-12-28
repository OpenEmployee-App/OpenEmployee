"""Controller for the supervised_room SDK test, inside its disposable network."""

import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
from time import monotonic
from uuid import UUID

from fixture_api import RequestFailure, serving
from meeting_visits import denied, provision, wait, prepare_promise


def control(root, scenario):
    binary = Path(os.environ["OE_MEETING_CORE"])
    database = os.environ["OE_MEETING_FIXTURE_DATABASE"]
    if (
        not __debug__
        or not binary.is_absolute()
        or not re.fullmatch("oe_meeting_[0-9a-f]{32}", database)
        or not root.is_absolute()
        or root.stat().st_mode & 0o077
    ):
        raise RuntimeError("expected an isolated meeting fixture")
    config = root / "host.json"
    assert config.stat().st_mode & 0o077 == 0
    host = json.loads(config.read_bytes())
    assert host["origin"] == "ws://127.0.0.1:17880"
    key = root / "credential-key"
    key.write_bytes(secrets.token_bytes(32))
    token = root / "bootstrap"
    env = {
        "DATABASE_URL": "postgres://openemployee:openemployee_fixture@127.0.0.1:5432/"
        + database,
        "OPENEMPLOYEE_CREDENTIAL_KEY_FILE": str(key),
        "OPENEMPLOYEE_MEETING_ORIGIN": host["origin"],
    }
    subprocess.run(
        [
            binary,
            "bootstrap",
            "--company",
            "Room fixture",
            "--administrator",
            "Owner",
            "--token-file",
            token,
        ],
        env=env,
        check=True,
        timeout=45,
        stdout=subprocess.DEVNULL,
    )
    with serving(binary, env) as url:
        post, _, human, owner, reviewer, fixture = provision(
            url, token.read_text().strip(), host["origin"]
        )
        caps = ["meeting.listen", "meeting.speak", "meeting.transcribe"]
        if scenario:
            assert scenario in {"submitted", "interrupted", "changed", "wrong"}
            caps.append("meeting.promise")
        path, scope = fixture("participant", caps)
        scope.update(speak=True, transcript_seconds=0 if scenario else 30)
        if scenario:
            post(
                f"seats/{scope['seat_id']}/requesters",
                {"employee_id": human, "allowed": True},
            )
        approved = owner.call(path, scope, prefix="")
        assert approved["room"] == "planning" and "token" not in approved
        (root / "participant").write_text("oe-" + str(UUID(approved["principal_id"])))
        current = path + "/" + approved["id"]
        text = current + "/transcript"
        if scenario:
            promise = prepare_promise(
                owner,
                reviewer,
                path,
                scope,
                recipient="another.person" if scenario == "wrong" else "colleague",
            )
            print(
                "PASS: exact approval and linked follow-up verified before host launch",
                flush=True,
            )
        with subprocess.Popen(
            [binary, "meeting-run", "--visit", approved["id"], "--config", config],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as child:
            try:
                if scenario:

                    def state():
                        return owner.call(path, prefix="")["promise"]["status"]

                    if scenario == "submitted":
                        wait(lambda: state() == "submitted")
                        owner.call(current, method="DELETE", prefix="")
                    child.wait(timeout=25)
                    expected = {"wrong": "held", "submitted": "submitted"}.get(
                        scenario, "uncertain"
                    )
                    assert state() == expected
                    follow = owner.call("tasks/" + promise["follow_up"], prefix="")[
                        "task"
                    ]
                    assert (
                        follow["seat_id"] == scope["seat_id"]
                        and follow["state"] == "queued"
                    )
                    assert owner.call(path, prefix="")["visit"]["status"] in {
                        "ended",
                        "revoked",
                    }
                    assert "promise_offer" not in owner.call(path, prefix="")
                    print(
                        f"PASS: {scenario} -> {expected}; follow-up still assigned",
                        flush=True,
                    )
                    return

                def transcribed():
                    if child.poll() is not None:
                        raise AssertionError(
                            "media host exited before the room exchange"
                        )
                    try:
                        rows = owner.call(text, prefix="")
                    except RequestFailure as error:
                        if error.status == 403:  # Permit may not yet be consumed.
                            return False
                        raise
                    return len(rows) == 1 and rows[0]["text"] == "Test turn"

                wait(transcribed)
                denied(reviewer, text, 404)
                print(
                    "PASS: owner retrieved the synthesized turn; reviewer denied",
                    flush=True,
                )
                started = monotonic()
                owner.call(current, method="DELETE", prefix="")
                (root / "withdrawn").touch()
                child.wait(timeout=5)
                denied(owner, text, 403)
                print(
                    f"PASS: owner revoked access; host stopped in {monotonic() - started:.2f}s; transcript denied",
                    flush=True,
                )
            finally:
                if child.poll() is None:
                    child.terminate()
                out, err = child.communicate(timeout=5)
                assert b"Test turn" not in out + err
                assert host["api_secret"].encode() not in out + err
        for status in (
            b"Joined meeting.",
            b"Introduction started.",
            b"Voice detected.",
            b"Introduction interrupted.",
        ):
            assert status in out, status


if __name__ == "__main__":
    os.umask(0o077)
    control(Path(sys.argv[1]), sys.argv[2] if len(sys.argv) > 2 else None)
