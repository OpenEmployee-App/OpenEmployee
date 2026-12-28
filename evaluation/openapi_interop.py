"""Run explicit OpenAPI selections against two local synthetic ledgers via the real broker."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import subprocess
import tempfile
from threading import Thread

from fixture_api import Api, RequestFailure, database, serving


ROOT = Path(__file__).resolve().parents[1]
ROUTE = "/invoices/{invoice}"
CAP = "billing.reconcile"
SELECTION = {
    "path": ROUTE, "method": "patch", "capability": CAP,
    "resource_parameter": "invoice", "body_arguments": ["status"],
    "verification": {"kind": "readback", "path": [{"kind": "literal", "text": "invoices"},
                     {"kind": "resource"}], "pointer": "/status", "argument": "status"},
}
PRIVATE = "Internal remittance comment"
CREDENTIALS = {"original": "fixture-invoice-original", "replacement": "fixture-invoice-replacement"}


class LocalFixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def respond(self, body, status=200):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def body(self):
        return json.loads(self.rfile.read(int(self.headers["content-length"])))

    def do_POST(self):
        assert self.path == "/model" and "Authorization" not in self.headers
        data = self.body()
        assert PRIVATE not in str(data) and all(c not in str(data) for c in CREDENTIALS.values())
        plan = json.loads(data["messages"][1]["content"])
        tool, = plan["allowed_tools"]
        grant = tool["grant"]
        assert grant["capability"] == CAP and grant["require_review"]
        assert grant["resource"] == "INV-7" and not grant["include_children"]
        assert tool["operation"]["arguments"]["status"]["allowed"] == [self.server.status]
        if plan["observations"]:
            obs, = plan["observations"]
            assert obs["evidence"] == {"id": "INV-7", "status": self.server.status}
            decision = {"kind": "outcome", "report": "Ledger status confirmed.", "evidence": [obs["attempt_id"]]}
        else:
            decision = {"kind": "propose", "effect": {
                "capability": CAP, "arguments": {"status": self.server.status},
                "target": {"connection": grant["connection"], "resource": "INV-7"},
            }}
        self.respond({"choices": [{"message": {"content": json.dumps(decision)}}]})

    def record(self):
        self.server.calls.append((self.command, self.path))
        target = self.path.split("/")[1]
        assert self.path == f"/{target}/invoices/INV-7"
        assert self.headers["Authorization"] == "Bearer " + CREDENTIALS[target]

    def do_PATCH(self):
        self.record()
        assert self.body() == {"status": self.server.status}
        self.respond({"private": PRIVATE}, 202)

    def do_GET(self):
        self.record()
        assert self.headers["Cache-Control"] == "no-cache"
        self.respond({"id": "INV-7", "status": self.server.status, "private": PRIVATE})


def document(status):
    spec = json.loads((ROOT / "fixtures/openapi/invoice.json").read_text())
    spec["openapi"] = "3.1.0"
    body = spec["paths"][ROUTE]["patch"]["requestBody"]["content"]["application/json"]["schema"]
    body["properties"]["status"]["const"] = status
    body["properties"]["note"] = {"type": "string", "maxLength": 80}
    return spec


def exercise(args, env, admin, fixture):
    def api(path, data=None):
        return admin.call(path, data, prefix="")

    def refused(code, path, data):
        try:
            api(path, data)
        except RequestFailure as error:
            assert error.status == code, (path, error.status, code)
        else:
            raise AssertionError(f"Unexpectedly accepted {path}")

    def run():
        return json.loads(subprocess.check_output([args.binary, "executor", "--once"], env=env, timeout=60))

    base = f"http://127.0.0.1:{fixture.server_port}"
    team = api("teams", {"label": "Billing"})["id"]
    api("budget", {"daily_ceiling": 0})
    model = api("models", {"profile": {"label": "Local", "endpoint": base + "/model",
                "model": "local", "max_call_micros": 0, "data": {"scope": "all_authorized"}}})["id"]
    role = json.loads((ROOT / "fixtures/roles/billing.json").read_text())
    role["capabilities"] = [CAP]
    digest = api("roles", role)["digest"]

    def register(target, status):
        request = {"label": f"Invoice {target}", "team_id": team, "endpoint": f"{base}/{target}",
                   "credential": CREDENTIALS[target], "document": document(status), "operations": [SELECTION]}
        route = "connections/openapi"
        for invalid in ({"method": "delete"}, {"body_arguments": ["total"]},
                        {"query_arguments": ["include"]}, {"resource_parameter": "other"}):
            refused(422, route, dict(request, operations=[dict(SELECTION, **invalid)]))
        connection = api(route, request)["id"]
        grant = {"connection": connection, "resource": "INV-7", "capability": CAP,
                 "require_review": True, "arguments": {"status": [status]}}
        for capability in ("billing.delete", "billing.read"):
            refused(403, "bindings", {"team_id": team, "grant": dict(grant, capability=capability)})
        other = "needs_review" if status == "matched" else "matched"
        for argspec in ({"note": ["unselected"]}, {"status": [other]}):
            refused(422, "bindings", {"team_id": team, "grant": dict(grant, arguments=argspec)})
        binding = api("bindings", {"team_id": team, "grant": grant})["id"]
        seat = api("seats", {"name": target, "role": role["role"], "team_id": team, "primary": model,
                   "mode": "supervised", "digest": digest, "bindings": [binding]})["id"]
        api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
        return seat, connection

    def reviewed(seat, connection, status):
        fixture.status = status
        before = list(fixture.calls)
        task = api("tasks", {"seat_id": seat, "title": "Check invoice", "input": {"request": "Review INV-7"}})
        path = "tasks/" + task["id"]
        run()
        review = api(path)["review"]
        assert review["effect"] == {"capability": CAP, "arguments": {"status": status},
                                    "target": {"resource": "INV-7", "connection": connection}}
        api(f"proposals/{review['id']}/approve", {"digest": review["digest"]})
        assert fixture.calls == before
        return path

    first, original = register("original", "matched")
    assert not fixture.calls
    interrupted = reviewed(first, original, "matched")
    api(f"access/connection/{original}/revoke", {})
    second, replacement = register("replacement", "needs_review")
    assert replacement != original and not fixture.calls
    assert run() == {"held": {"task_id": interrupted.split("/")[1]}}
    assert not api(interrupted)["receipts"] and not fixture.calls
    print("PASS: unsupported selections, refused scopes, withdrawn target and no inherited approval", flush=True)

    accepted = reviewed(second, replacement, "needs_review")
    run()
    receipt, = api(accepted)["receipts"]
    assert receipt["verified"] and receipt["evidence"] == {"id": "INV-7", "status": "needs_review"}
    run()
    assert run() == "idle" and PRIVATE not in str(api(accepted))
    assert fixture.calls == [("PATCH", "/replacement/invoices/INV-7"), ("GET", "/replacement/invoices/INV-7")]
    print("PASS: a new review allowed only the replacement's PATCH and exact projected readback", flush=True)


def check(args):
    with (database(args) as (env, token), tempfile.NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), LocalFixture) as fixture):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        fixture.calls = []
        worker = Thread(target=fixture.serve_forever, daemon=True)
        worker.start()
        try:
            with serving(args.binary, env) as origin:
                exercise(args, env, Api(origin, token), fixture)
        finally:
            fixture.shutdown()
            worker.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--postgres", required=True)
    transport = parser.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", type=Path, required=True)
    args = parser.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        parser.error("Run with assertions and a new private output path outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
