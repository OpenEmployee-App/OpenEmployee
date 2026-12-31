"""Exercise the actual Enterprise executor's refusal to fall back after registration."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import subprocess
from tempfile import NamedTemporaryFile
from threading import Thread
from time import monotonic, sleep
from types import SimpleNamespace
from uuid import uuid4

from installed_recovery import LICENSE, Terms
from activity_recovery import sql
from fixture_api import Api, database, serving

ROOT = Path(__file__).resolve().parents[2]
BASE = "enterprise/workload-bindings"
CAP = "chat.channel.read"
DUMMY = "synthetic-static-only"


class Channel(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, data):
        raw = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        self.server.reads.append(self.path)
        assert self.headers["Authorization"] == "Bearer " + DUMMY
        assert self.path == f"/teams/{self.server.team}/channels/channel-7"
        if self.server.register is not None:
            self.server.register()
            self.server.register = None
        self.reply({"id": "channel-7", "displayName": "Team room"})

    def do_POST(self):
        assert self.path == "/model"
        data = json.loads(self.rfile.read(int(self.headers["content-length"])))
        assert DUMMY not in str(data)
        plan = json.loads(data["messages"][1]["content"])
        if plan["observations"]:
            obs, = plan["observations"]
            decision = {"kind": "outcome", "report": "Found the requested team room.",
                        "evidence": [obs["attempt_id"]]}
        else:
            decision = {"kind": "propose", "effect": {"capability": CAP, "arguments": {},
                        "target": {"connection": self.server.static, "resource": self.server.resource}}}
        self.reply({"choices": [{"message": {"content": json.dumps(decision)}}]})


def exercise(args, env, client, fixture):
    def api(path, body=None):
        return client.call(path, body, prefix="")

    def step():
        return json.loads(subprocess.check_output(
            [args.executor or args.binary, "executor", "--once"], env=env, timeout=90))

    if not args.community:
        terms = Terms(SimpleNamespace(api=api))
        assert api(LICENSE, terms.term(1))["state"] == "active"
    team = api("teams", {"label": "Operations"})["id"]
    tenant = str(uuid4())
    graph = api("connections/preset", {"label": "Registration only", "team_id": team, "preset": "teams"})["id"]
    api(f"connections/{graph}/teams", {"tenant": tenant, "bot_app_id": str(uuid4()),
        "service_url": "https://smba.trafficmanager.net/amer/"})
    url = f"http://127.0.0.1:{fixture.server_port}"
    fixture.static = api("connections/preset", {"label": "Local static fixture", "team_id": team,
                         "preset": "teams", "endpoint": url, "credential": DUMMY})["id"]
    fixture.team = str(uuid4())
    fixture.resource = f"{fixture.team}/channel-7"
    grants = [api("bindings", {"team_id": team, "grant": {"connection": connection, "resource": fixture.resource,
              "capability": CAP, "require_review": True}})["id"] for connection in (graph, fixture.static)]
    pack = json.loads((ROOT / "fixtures/roles/operations.json").read_bytes())
    pack["capabilities"].append(CAP)
    digest = api("roles", pack)["digest"]
    model = api("models", {"profile": {"label": "Local", "endpoint": url + "/model", "model": "fixture",
                "max_call_micros": 0, "data": {"scope": "all_authorized"}}})["id"]
    seat = api("seats", {"name": "Channel checker", "team_id": team, "role": pack["role"],
                         "digest": digest, "primary": model, "mode": "supervised", "bindings": grants})["id"]
    api("budget", {"daily_ceiling": 0})
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})

    def approved(label):
        task = api("tasks", {"seat_id": seat, "title": label, "input": {"request": "Read channel-7"}})
        path = "tasks/" + task["id"]
        step()
        review = api(path)["review"]
        assert review["effect"]["target"]["connection"] == fixture.static
        api(f"proposals/{review['id']}/approve", {"digest": review["digest"]})
        return task["id"]

    def held(task):
        assert step() == {"held": {"task_id": task}}
        detail = api("tasks/" + task)
        assert detail["task"]["state"] == "waiting" and not detail["receipts"]
        assert step() == "idle" and len(fixture.reads) == expected_reads

    fixture.register = None
    original = approved("Before registration")
    assert "verified" in step()
    assert len(api("tasks/" + original)["receipts"]) == 1
    step()
    assert step() == "idle" and len(fixture.reads) == 1
    if args.community:
        assert client.call(LICENSE, prefix="", missing_ok=True) is None
        expected_reads = 1
        # This disposable database now models a damaged extension install.
        # A lookup error is different from a clean, unconfigured deployment.
        sql(args, env, "CREATE VIEW public.oe_managed_source_guards AS SELECT NULL::uuid AS seat_id")
        held(approved("Unreadable guard"))
        print("PASS: clean Community read worked; a damaged guard withheld the next request.")
        return
    old = approved("Approved before staging")
    plan = None
    expected_reads = 2 if args.during_read else 1

    def register():
        nonlocal plan
        plan = api(BASE, {"seat_id": seat, "expected_seat_revision": 1, "binding_id": grants[0],
                          "tenant_id": tenant, "client_id": str(uuid4()), "minutes": 60,
                          "issuer": "https://fixture.example.test/workload"})

    if args.during_read:
        fixture.register = register
    else:
        register()
    held(old)
    api(f"{BASE}/{plan['id']}/review", {"digest": plan["digest"], "identity": plan["registration"]["identity"]})
    held(approved("Reviewed, without a provider"))
    pending = approved("Approved before the cutoff")
    assert api(LICENSE, terms.term(2, end=4))["state"] == "active"
    deadline = monotonic() + 25
    while api(LICENSE)["state"] == "active":
        assert monotonic() < deadline
        sleep(0.2)
    held(pending)
    api(f"{BASE}/{plan['id']}/withdraw", {"digest": plan["digest"]})
    held(approved("Withdrawn locally"))
    assert api(LICENSE, terms.term(3))["state"] == "active"
    held(approved("Renewed without re-enrollment"))
    print("PASS: first registration", "during read" if args.during_read else "before dispatch",
          "held the old task. No fallback after review, signed cutoff, withdrawal or renewal.")


def check(args):
    with (database(args) as (env, token), NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), Channel) as fixture):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        fixture.reads = []
        server = Thread(target=fixture.serve_forever, daemon=True)
        server.start()
        try:
            with serving(args.binary, env) as origin:
                exercise(args, env, Api(origin, token), fixture)
        finally:
            fixture.shutdown()
            server.join()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--during-read", action="store_true")
    cli.add_argument("--executor", type=Path, help="Run this separate Community executor on the same database")
    cli.add_argument("--community", action="store_true", help="Use a clean Community-only installation")
    options = cli.parse_args()
    if not __debug__ or options.directory.resolve().is_relative_to(ROOT):
        cli.error("Use a private scratch directory outside the checkout with assertions enabled.")
    options.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    options.postgres_socket = True
    check(options)
