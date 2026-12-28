"""Exercise the compiled meeting supervisor with a private local pipe, never a real room."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep
from uuid import uuid4

from fixture_api import Api, RequestFailure, database, empty_database, serving


PROBE = """#!/usr/bin/python3 -B
import base64, json, os, pathlib, sys
packet = json.loads(sys.stdin.buffer.readline())
assert not any(name in os.environ for name in ["OPENEMPLOYEE_CREDENTIAL_KEY_FILE","DATABASE_URL"])
assert "api_secret" not in packet and "api_key" not in packet
claims = json.loads(base64.urlsafe_b64decode(packet["token"].split(".")[1]+"=="))
assert claims["sub"] == "oe-"+packet["principal"]
assert 0 < claims["exp"] - claims["nbf"] <= 30
assert claims["video"] == {
    "canPublish":packet["speak"],"canSubscribe":packet["listen"],
    "canPublishSources":["microphone"] if packet["speak"] else [],
    "room":packet["room"],"roomJoin":True,"canPublishData":False,"canUpdateOwnMetadata":False
}
assert packet["present"] is False
assert bool(packet["synthesize"]) is packet["speak"]
assert packet["recognize"] is None or packet["listen"]
print('{"event":"joined"}',flush=True)
if packet["room"] == "rolling":
    assert packet["recognize"] and packet["listen"]
    for turn in range(1, 81):
        print(json.dumps({"event":"transcript","text":f"Private turn {turn}"}),flush=True)
elif packet["recognize"]:
    print('{"event":"transcript","text":"A synthetic participant asked about the agenda."}',flush=True)
assert sys.stdin.buffer.read(1)==b"+"
if packet.get("promise"):
    print(json.dumps({"event":"promise_ready","recipient":packet["promise"]["recipient"],
                      "room_sid":"RM_fixture","participant_sid":"PA_peer"}),flush=True)
    pulse = sys.stdin.buffer.read(1)
    while pulse==b"+":
        pulse=sys.stdin.buffer.read(1)
    assert pulse==b"!"
pathlib.Path(__file__).with_suffix(".started").write_text(packet["room"])
while sys.stdin.buffer.read(1) == b"+":
    pass
"""


def denied(client, path, status, body=None, **options):
    try:
        client.call(path, body, prefix="", **options)
    except RequestFailure as error:
        assert error.status == status, (status, error.status)
    else:
        raise AssertionError("unexpected meeting authorization")


def wait(predicate):
    until = monotonic() + 16
    while monotonic() < until:
        if predicate():
            return
        sleep(0.05)
    raise AssertionError("meeting state not reached")


READ = "planning.record.read"
UPDATE = "Planning update: Operations will check the supplier schedule on Friday. The launch date still needs approval."
ATTENDED = "The attendance register confirms the worker joined the planning meeting."
RECORDS = {
    "attendance": {"meeting": "planning", "attendance": "joined"},
    "notes": {
        "meeting": "planning",
        "owner": "Operations",
        "action": "check the supplier schedule",
        "when": "Friday",
        "launch": "needs approval",
    },
}


class PlanningRecords(BaseHTTPRequestHandler):
    """Fixed fixture decisions and independent source records. No inference or outbound writes."""

    def log_message(self, *_):
        pass

    def reply(self, data):
        payload = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        record = self.path.removeprefix("/records/")
        assert self.path == "/records/" + record and record in RECORDS
        assert not self.headers.get("Authorization")
        self.server.reads.append(record)
        self.reply(RECORDS[record])

    def do_POST(self):
        assert self.path == "/decisions" and not self.headers.get("Authorization")
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        plan = json.loads(data["messages"][1]["content"])
        assert "A synthetic participant" not in str(plan)
        request = plan["request"]
        record = "notes" if "commitment_id" in request else "attendance"
        if record == "notes":
            assert request["commitment_id"] == self.server.promise["commitment_id"]
            assert request["due_at"] == self.server.promise["due_at"]
            assert (
                "Do not send it" in request["request"] and "transcript" not in request
            )
        (grant,) = [t["grant"] for t in plan["allowed_tools"]]
        assert (
            grant["capability"] == READ
            and grant["connection"] == self.server.connection
        )
        if not plan["observations"]:
            action = {
                "kind": "propose",
                "effect": {
                    "capability": READ,
                    "arguments": {},
                    "target": {
                        "connection": grant["connection"],
                        "resource": "records/" + record,
                    },
                },
            }
        else:
            (proof,) = plan["observations"]
            assert proof["evidence"] == RECORDS[record]
            action = {
                "kind": "outcome",
                "report": UPDATE if record == "notes" else ATTENDED,
                "evidence": [proof["attempt_id"]],
            }
        self.server.decisions.append((record, action["kind"]))
        self.reply({"choices": [{"message": {"content": json.dumps(action)}}]})


@contextmanager
def planning_records(enabled):
    if not enabled:
        yield None
        return
    with ThreadingHTTPServer(("127.0.0.1", 0), PlanningRecords) as server:
        server.reads, server.decisions = [], []
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def provision(url, token, origin):
    admin = Api(url, token)

    def post(path, body):
        return admin.call(path, body, prefix="")

    team = post("teams", {"label": "Meetings"})["id"]

    def member(name, role):
        person = post("employees", {"label": name})["id"]
        post(f"teams/{team}/members", {"employee_id": person, "role": role})
        return person, Api(url, post(f"employees/{person}/session", {})["token"])

    human, owner = member("Duty owner", "owner")
    _, reviewer = member("Duty reviewer", "reviewer")
    model = post(
        "models",
        {
            "profile": {
                "label": "Unused",
                "model": "unused",
                "max_call_micros": 0,
                "endpoint": url + "/unused",
                "data": {"scope": "all_authorized"},
            }
        },
    )["id"]

    def fixture(role, capabilities, name=None, *, records=None):
        bindings = []
        primary = model
        if records:
            base = f"http://127.0.0.1:{records.server_port}"
            post("budget", {"daily_ceiling": 0})
            primary = post(
                "models",
                {
                    "profile": {
                        "label": "Scripted meeting decisions",
                        "model": "fixture",
                        "max_call_micros": 0,
                        "endpoint": base + "/decisions",
                        "data": {"scope": "all_authorized"},
                    }
                },
            )["id"]
            capabilities = [*capabilities, READ]
            records.connection = post(
                "connections",
                {
                    "team_id": team,
                    "label": "Planning register",
                    "provider": "fixture-planning",
                    "endpoint": base,
                    "operations": [
                        {
                            "capability": READ,
                            "method": "get",
                            "path": [{"kind": "resource"}],
                            "resource_depth": 2,
                            "verification": {"kind": "read"},
                        }
                    ],
                },
            )["id"]
            bindings.append(
                post(
                    "bindings",
                    {
                        "team_id": team,
                        "grant": {
                            "capability": READ,
                            "connection": records.connection,
                            "resource": "records",
                            "include_children": True,
                            "require_review": False,
                        },
                    },
                )["id"]
            )

        pack = json.loads(
            (
                Path(__file__).resolve().parents[1] / "fixtures/roles/operations.json"
            ).read_bytes()
        )
        pack.update(role=role, capabilities=capabilities)
        digest = post("roles", pack)["digest"]
        seat = post(
            "seats",
            {
                "name": name or role,
                "role": role,
                "team_id": team,
                "digest": digest,
                "mode": "supervised",
                "primary": primary,
                "bindings": bindings,
            },
        )["id"]
        task = post(
            "tasks",
            {
                "seat_id": seat,
                "title": "Join the planning meeting",
                "input": {},
            },
        )
        path = f"tasks/{task['id']}/meetings"
        return path, {
            "id": str(uuid4()),
            "seat_id": seat,
            "task_revision": task["revision"],
            "role_digest": digest,
            "origin": origin,
            "room": "planning",
            "seconds": 60,
            "listen": True,
            "speak": False,
            "present": False,
            "transcript_seconds": 0,
        }

    return post, team, human, owner, reviewer, fixture


WORDS = "I will prepare a written update within 24 hours."


def prepare_promise(owner, reviewer, path, scope, recipient="colleague"):
    current = path + "/" + scope["id"]
    offer = current + "/promise"
    grant = {
        k: scope[k]
        for k in ("seat_id", "task_revision", "role_digest", "origin", "room")
    }
    grant.update(recipient=recipient, words=WORDS)
    assert owner.call(path, prefix="")["promise_offer"] == WORDS
    denied(reviewer, offer, 404, grant)
    denied(owner, offer, 422, dict(grant, words="An arbitrary new statement"))
    denied(owner, offer, 403, dict(grant, room="elsewhere"))
    approved = owner.call(offer, grant, prefix="")
    assert approved["status"] == "approved" and approved["words"] == WORDS
    assert approved["recipient"] == recipient
    denied(owner, offer, 403, grant)
    desk = owner.call(path, prefix="")
    assert desk["promise"] == approved and "promise_offer" not in desk
    child = owner.call("tasks/" + approved["follow_up"], prefix="")["task"]
    assert child["seat_id"] == scope["seat_id"] and child["state"] == "queued"
    for task in [path.split("/")[1], child["id"]]:
        board = owner.call("commitment-board?filter=open&task=" + task, prefix="")
        assert [row["id"] for row in board["items"]] == [approved["commitment_id"]]
        assert board["items"][0]["seat_id"] == scope["seat_id"]
        assert board["items"][0]["due_at"] == approved["due_at"]
    return approved


def complete_update(args, env, admin, human, path, scope, promise, records):
    """Both real task outcomes need their own receipt and separate human review."""
    parent = path.split("/")[1]
    follow_up = promise["follow_up"]
    commitment = promise["commitment_id"]
    base = f"commitments/{commitment}"
    session = admin.call(f"employees/{human}/session", {}, prefix="")
    owner = Api(admin.url, session["token"])

    def api(route, body=None):
        return owner.call(route, body, prefix="")

    def step():
        run = subprocess.run(
            [args.binary, "executor", "--once"],
            env=env,
            stdout=subprocess.PIPE,
            check=True,
            timeout=20,
        )
        return json.loads(run.stdout)

    admin.call(
        f"seats/{scope['seat_id']}/budget",
        {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80},
        prefix="",
    )
    records.promise = promise
    expected = {parent: ("attendance", ATTENDED), follow_up: ("notes", UPDATE)}

    def assignments(revision):
        page = api(base + "/tasks?revision=" + str(revision))
        assert page["commitment_id"] == commitment and not page["next_after"]
        assert len(page["items"]) == 2 and {row["id"] for row in page["items"]} == set(
            expected
        )
        assert all(row["seat_id"] == scope["seat_id"] for row in page["items"])
        return {t["id"]: t["state"] for t in page["items"]}

    assert assignments(1) == {parent: "queued", follow_up: "queued"}
    for _ in range(4):
        result = step()
        assert isinstance(result, dict) and not (
            {"held", "reconciliation", "awaiting_approval"} & result.keys()
        ), result
    assert step() == "idle"
    assert sorted(records.reads) == ["attendance", "notes"]
    assert sorted(records.decisions) == [
        (r, k) for r in ("attendance", "notes") for k in ("outcome", "propose")
    ]
    assert assignments(1) == {parent: "waiting", follow_up: "waiting"}
    receipts = set()
    for task, (record, report) in expected.items():
        detail = api("tasks/" + task)
        (proof,) = detail["receipts"]
        assert proof["verified"] and proof["evidence"] == RECORDS[record]
        outcome = detail["outcome"]
        assert outcome["check"]["status"] == "ready" and outcome["report"] == report
        assert (
            outcome["evidence"] == [proof["attempt_id"]] and not outcome["reviewed_by"]
        )
        receipts.add(proof["attempt_id"])
        denied(owner, base + "/fulfill", 409, {"revision": 1})
        verify = "tasks/" + task + "/verify-outcome"
        denied(owner, verify, 409, {"revision": detail["task"]["revision"] + 1})
        api(verify, {"revision": detail["task"]["revision"]})
        denied(owner, verify, 409, {"revision": detail["task"]["revision"]})
        accepted = api("tasks/" + task)
        assert (
            accepted["task"]["state"] == "done"
            and accepted["outcome"]["reviewed_by"] == human
        )
        assert (
            accepted["outcome"]["report"] == report
            and accepted["shared_result"] is None
        )
        assert api(path)["promise"] == promise
        assert api("tasks/" + parent)["can_manage_meeting"]
    assert len(receipts) == 2 and assignments(1) == {parent: "done", follow_up: "done"}
    api(base + "/fulfill", {"revision": 1})
    denied(owner, base + "/fulfill", 409, {"revision": 1})
    assert assignments(2) == {parent: "done", follow_up: "done"}
    desk = api(path)
    assert "promise_offer" not in desk and desk["options"] is None
    assert (
        desk["promise"] == dict(promise, fulfilled=True)
        and promise["status"] == "uncertain"
    )
    (row,) = api("commitment-board?task=" + parent)["items"]
    assert (
        row["state"] == "fulfilled" and row["revision"] == 2 and row["id"] == commitment
    )
    assert row["due_at"] == promise["due_at"] and row["seat_id"] == scope["seat_id"]
    seat = scope["seat_id"]
    tasks = api(f"task-board?seat={seat}")
    assert tasks["counts"]["all"] == 2 and {t["id"] for t in tasks["items"]} == set(
        expected
    )
    assert api(f"commitment-board?seat={seat}")["counts"] == {
        "all": 1,
        "open": 0,
        "late": 0,
        "ended": 1,
    }
    # Recovering a session, or sharing a team, does not confer visit management.
    (team,) = admin.call("teams", prefix="")["items"]
    member = admin.call("employees", {"label": "Meeting observer"}, prefix="")["id"]
    admin.call(
        f"teams/{team['id']}/members",
        {"employee_id": member, "role": "member"},
        prefix="",
    )
    observer = Api(
        admin.url, admin.call(f"employees/{member}/session", {}, prefix="")["token"]
    )
    denied(observer, path, 404)
    assert "can_manage_meeting" not in observer.call("tasks/" + parent, prefix="")
    assert observer.call("tasks/" + follow_up, prefix="")["shared_result"] is None
    unrelated = admin.call("employees", {"label": "Another team"}, prefix="")["id"]
    outsider = Api(
        admin.url, admin.call(f"employees/{unrelated}/session", {}, prefix="")["token"]
    )
    denied(outsider, "tasks/" + follow_up, 404)
    denied(outsider, path, 404)
    assert step() == "idle" and len(records.decisions) == 4 and len(records.reads) == 2
    print(
        "PASS: two assigned tasks, two independent reads, private written update reviewed, stale and premature approvals refused; one fulfillment, audio still uncertain"
    )


def restore_promise(
    args, env, root, admin_id, owner, path, scope, saved, human, records
):
    """Restore the uncertain attempt and the newer, unused visit together."""
    snapshot = root / "snapshot"
    subprocess.run([args.binary, "backup", snapshot], env=env, check=True, timeout=90)
    with empty_database(args) as restored:
        assert restored["DATABASE_URL"] != env["DATABASE_URL"]
        restored["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = str(root / "restored-key")
        restored["OPENEMPLOYEE_MEETING_ORIGIN"] = scope["origin"]
        restored["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / "restored-files")
        recovery = root / "recovery"
        for command in [
            ["restore", snapshot],
            ["recovery-session", "--administrator", admin_id, "--token-file", recovery],
        ]:
            subprocess.run(
                [args.binary, *command],
                env=restored,
                check=True,
                timeout=90,
                stdout=subprocess.DEVNULL,
            )
        with serving(args.binary, restored) as url:
            denied(Api(url, owner.token), path, 401)
            admin = Api(url, recovery.read_text().strip())
            recovery.unlink()
            desk = admin.call(path, prefix="")
            assert desk["visit"]["id"] == saved["visit"]["id"]
            assert desk["visit"]["status"] == "revoked"
            assert desk["promise"] == saved["promise"]
            assert desk["promise"]["status"] == "uncertain"
            assert "promise_offer" not in desk
            seats = admin.call("seats", prefix="")["items"]
            assert seats and all(s["paused"] for s in seats)
            seat = next(s for s in seats if s["id"] == scope["seat_id"])
            promise = desk["promise"]
            task = admin.call("tasks/" + promise["follow_up"], prefix="")["task"]
            assert task["state"] == "queued" and task["seat_id"] == seat["id"]
            for task_id in [task["id"], path.split("/")[1]]:
                board = admin.call(
                    "commitment-board?filter=open&task=" + task_id, prefix=""
                )
                [row] = board["items"]
                assert row["id"] == promise["commitment_id"]
                assert (
                    row["seat_id"] == seat["id"] and row["due_at"] == promise["due_at"]
                )
            admin.call(
                f"seats/{seat['id']}/pause",
                {"paused": False, "expected_revision": seat["control_revision"]},
                prefix="",
            )
            admin.call(path, dict(scope, id=str(uuid4())), prefix="")
            resumed = admin.call(path, prefix="")
            assert resumed["visit"]["status"] == "pending"
            assert "promise_offer" not in resumed and resumed["promise"] == promise
            denied(
                admin,
                path + "/" + resumed["visit"]["id"] + "/promise",
                403,
                {
                    **{
                        k: scope[k]
                        for k in (
                            "seat_id",
                            "task_revision",
                            "role_digest",
                            "origin",
                            "room",
                        )
                    },
                    "words": WORDS,
                    "recipient": promise["recipient"],
                },
            )
            admin.call(path + "/" + resumed["visit"]["id"], method="DELETE", prefix="")
            complete_update(args, restored, admin, human, path, scope, promise, records)
        print(
            "PASS: paused restore retains one uncertain promise, deadline and queued follow-up; no repeat"
        )


def check(args):
    with (
        database(args) as (env, token),
        planning_records(args.restore) as records,
        TemporaryDirectory(dir=args.directory) as private,
    ):
        root = Path(private)
        media = root / "fixture-media"
        media.write_text(PROBE)
        media.chmod(0o700)
        ready = media.with_suffix(".started")
        origin = "ws://127.0.0.1:17880"
        env["OPENEMPLOYEE_MEETING_ORIGIN"] = origin
        config = root / "host.json"
        config.write_text(
            json.dumps(
                {
                    "media": str(media),
                    "origin": origin,
                    "api_key": "fixture",
                    "api_secret": secrets.token_hex(32),
                    "recognize": str(root / "recognize"),
                    "synthesize": str(root / "synthesize"),
                }
            )
        )
        config.chmod(0o600)
        key = root / "key"
        key.write_bytes(secrets.token_bytes(32))
        key.chmod(0o600)
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = str(key)
        env["OPENEMPLOYEE_ARTIFACT_ROOT"] = str(root / "artifacts")
        with serving(args.binary, env) as url:
            admin_id = Api(url, token).call("session", prefix="")["id"]
            post, team, human, owner, reviewer, fixture = provision(url, token, origin)
            path, scope = fixture("calendaronly", ["calendar.event.create"])
            denied(owner, path, 403, scope)
            assert "can_manage_meeting" not in owner.call(
                path.removesuffix("/meetings"), prefix=""
            )
            path, scope = fixture("listener", ["meeting.listen"])
            replacement = scope["seat_id"]
            assert owner.call(path, prefix="")["options"] == {
                "origin": origin,
                "listen": True,
                "speak": False,
                "transcribe": False,
            }
            denied(owner, path, 403, dict(scope, speak=True))
            denied(owner, path, 403, dict(scope, transcript_seconds=30))
            path, scope = fixture(
                "participant", ["meeting.listen", "meeting.speak", "meeting.transcribe"]
            )
            denied(reviewer, path, 404, scope)
            denied(reviewer, path, 404)
            denied(owner, path, 409, dict(scope, origin="wss://elsewhere.example"))
            assert owner.call(path.removesuffix("/meetings"), prefix="")[
                "can_manage_meeting"
            ]
            for change in (
                {"present": True},
                {"listen": False},
                {"origin": "ws://example.test"},
                {"room": "   "},
                {"seconds": 3601},
                {"listen": False, "speak": True, "transcript_seconds": 5},
            ):
                denied(owner, path, 422, {**scope, **change})
            denied(
                owner, path, 409, dict(scope, task_revision=scope["task_revision"] + 1)
            )
            print("PASS: owner, room, role and independent direction checks")

            approved = owner.call(path, scope, prefix="")
            pending = owner.call(path, prefix="")
            assert pending["options"] is None
            assert pending["visit"]["id"] == approved["id"]
            assert pending["visit"]["status"] == "pending"
            assert pending["visit"]["seconds"] == 60
            current = path + "/" + approved["id"]
            denied(reviewer, current, 404, method="DELETE")
            changed = "wss://other.example"
            with serving(
                args.binary, dict(env, OPENEMPLOYEE_MEETING_ORIGIN=changed)
            ) as alternative:
                other = Api(alternative, owner.token)
                assert other.call(path, prefix="") == pending
            with serving(
                args.binary, dict(env, OPENEMPLOYEE_MEETING_ORIGIN="")
            ) as disabled:
                other = Api(disabled, owner.token)
                assert other.call(path, prefix="") == pending
                other.call(current, method="DELETE", prefix="")
                other.call(current, method="DELETE", prefix="")
                ended = other.call(path, prefix="")
                assert (
                    ended["options"] is None and ended["visit"]["status"] == "revoked"
                )
                denied(other, path, 409, dict(scope, id=str(uuid4())))
            print(
                "PASS: fixed origin, prior scope and revocation with new approvals disabled"
            )

            @contextmanager
            def visit(**options):
                approved = owner.call(
                    path, dict(scope, id=str(uuid4()), **options), prefix=""
                )
                assert "token" not in approved
                current = path + "/" + approved["id"]
                cmd = [
                    args.binary,
                    "meeting-run",
                    "--visit",
                    approved["id"],
                    "--config",
                    config,
                ]
                with subprocess.Popen(
                    cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE
                ) as child:
                    try:
                        wait(lambda: ready.exists() or child.poll() is not None)
                        assert ready.is_file() and child.poll() is None, (
                            "media admission failed"
                        )
                        ready.unlink()
                        yield current, cmd, child
                    finally:
                        if child.poll() is None:
                            child.terminate()
                        out, err = child.communicate(timeout=6)
                        assert b"synthetic participant" not in out + err
                        assert b"Private turn" not in out + err

            with visit(transcript_seconds=2) as (current, cmd, child):
                active = owner.call(path, prefix="")
                assert (
                    active["visit"]["status"] == "active" and active["options"] is None
                )
                text = current + "/transcript"

                def read():
                    return owner.call(text, prefix="")

                wait(lambda: len(read()) == 1)
                denied(reviewer, text, 404)
                assert "synthetic participant" in read()[0]["text"]
                denied(owner, path, 409, scope)
                wait(lambda: read() == [])
                owner.call(current, method="DELETE", prefix="")
                child.wait(timeout=5)
                denied(owner, text, 403)
                assert (
                    subprocess.run(
                        cmd, env=env, capture_output=True, timeout=20
                    ).returncode
                    != 0
                )
                assert not ready.exists()
            print(
                "PASS: one-use scoped token, encrypted transcript access, expiry and revocation"
            )
            with visit(room="rolling", transcript_seconds=300) as (current, _, child):
                text = current + "/transcript"

                def latest_turn():
                    assert child.poll() is None, (
                        "the transcript limit ended the meeting"
                    )
                    rows = owner.call(text, prefix="")
                    return rows and rows[-1]["text"] == "Private turn 80"

                wait(latest_turn)
                assert [row["text"] for row in owner.call(text, prefix="")] == [
                    f"Private turn {turn}" for turn in range(17, 81)
                ]
                denied(reviewer, text, 404)
                assert owner.call(path, prefix="")["visit"]["status"] == "active"
                owner.call(current, method="DELETE", prefix="")
                child.wait(timeout=5)
                denied(owner, text, 403)
            print(
                "PASS: latest 64 of 80 turns retained until withdrawal; host stays active"
            )
            with visit(listen=False, speak=True) as (current, _, child):
                denied(owner, current + "/transcript", 403)
                post(f"teams/{team}/members", {"employee_id": human, "role": "member"})
                denied(owner, path, 404)
                denied(owner, current, 404, method="DELETE")
                post(f"teams/{team}/members", {"employee_id": human, "role": "owner"})
                child.wait(timeout=5)
            with visit() as (_, _, child):
                post(f"seats/{scope['seat_id']}/pause", {"paused": True})
                child.wait(timeout=5)
            print(
                "PASS: speaking without listening, owner removal and seat pause stop the media host"
            )
            path, scope = fixture(
                "transferring", ["meeting.listen", "meeting.transcribe"]
            )
            with visit(transcript_seconds=30) as (current, _, child):
                text = current + "/transcript"
                wait(lambda: bool(owner.call(text, prefix="")))
                post(
                    path.removesuffix("/meetings") + "/change",
                    {
                        "kind": "transfer",
                        "revision": scope["task_revision"],
                        "seat_id": replacement,
                    },
                )
                child.wait(timeout=5)
                refreshed = owner.call(path, prefix="")
                assert (
                    refreshed["seat_id"] == replacement and refreshed["visit"] is None
                )
                denied(owner, path, 409, dict(scope, id=str(uuid4())))
                denied(owner, current, 404, method="DELETE")
                denied(owner, text, 403)
            print(
                "PASS: transfer fences the old host and removes the previous visit from the desk"
            )
            path, scope = fixture(
                "promising",
                ["meeting.listen", "meeting.speak", "meeting.promise"],
                records=records,
            )
            scope["speak"] = True
            owner.call(path, scope, prefix="")
            assert "promise_offer" not in owner.call(path, prefix="")
            post(
                f"seats/{scope['seat_id']}/requesters",
                {"employee_id": human, "allowed": True},
            )
            grant = prepare_promise(owner, reviewer, path, scope)
            cmd = [
                args.binary,
                "meeting-run",
                "--visit",
                scope["id"],
                "--config",
                config,
            ]
            with subprocess.Popen(
                cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
            ) as host:
                try:
                    wait(lambda: ready.exists() or host.poll() is not None)
                    assert ready.exists() and host.poll() is None
                    assert (
                        owner.call(path, prefix="")["promise"]["status"] == "uncertain"
                    )
                    post(
                        f"seats/{scope['seat_id']}/requesters",
                        {"employee_id": human, "allowed": False},
                    )
                    host.wait(timeout=5)
                finally:
                    if host.poll() is None:
                        host.terminate()
            assert owner.call(path, prefix="")["promise"]["status"] == "uncertain"
            assert (
                subprocess.run(cmd, env=env, capture_output=True, timeout=10).returncode
                != 0
            )
            post(
                f"seats/{scope['seat_id']}/requesters",
                {"employee_id": human, "allowed": True},
            )
            owner.call(path, dict(scope, id=str(uuid4())), prefix="")
            second = owner.call(path, prefix="")
            assert "promise_offer" not in second
            assert second["promise"]["visit_id"] == scope["id"]
            assert second["promise"]["status"] == "uncertain"
            assert (
                owner.call("tasks/" + grant["follow_up"], prefix="")["task"]["state"]
                == "queued"
            )
            print(
                "PASS: exact review and follow-up before release; lost authority stops host; no second promise"
            )
        if args.restore:
            restore_promise(
                args, env, root, admin_id, owner, path, scope, second, human, records
            )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--postgres", required=True)
    connection = cli.add_mutually_exclusive_group(required=True)
    connection.add_argument("--port", type=int)
    connection.add_argument("--postgres-socket", action="store_true")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument(
        "--restore", action="store_true", help="Also exercise pg_dump and pg_restore"
    )
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(
        Path(__file__).resolve().parents[1]
    ):
        cli.error("use assertions and a private directory outside the checkout")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
