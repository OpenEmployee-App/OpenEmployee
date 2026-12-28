"""Run an exact order lookup against the official Python MCP SDK on loopback."""

import argparse
import asyncio
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib.metadata import version
import json
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
from threading import Thread
from time import monotonic, sleep

from mcp.server.fastmcp import FastMCP
from playwright.sync_api import expect, sync_playwright
from pydantic import BaseModel
from starlette.middleware.base import BaseHTTPMiddleware
import uvicorn

from fixture_api import Api, RequestFailure, database, serving
from fixture_browser import Desk, ROOT


EXAMPLE = ROOT / "fixtures/mcp/order-lookup.json"
PRIVATE = "Internal warehouse notes"
EXPECTED = {"resource": "ORD-42", "provider_receipt": "r7",
            "fields": {"status": "In transit", "packages": 2, "delayed": False}}


class Order(BaseModel):
    order_id: str
    revision: str
    status: str
    packages: int
    delayed: bool
    internal: str


class Transcript:
    """Observe the SDK's actual requests and pause one while access changes."""

    def __init__(self):
        self.methods = []
        self.during = {}
        self.expected_auth = None

    async def observe(self, request, call_next):
        if request.method == "POST":
            assert request.headers.get("authorization") == self.expected_auth
            method = (await request.json())["method"]
            self.methods.append(method)
            callback = self.during.pop(method, None)
            if callback:
                await asyncio.to_thread(callback)
        return await call_next(request)


@contextmanager
def orders(stateless):
    service = FastMCP("Orders", host="127.0.0.1", log_level="ERROR",
                      json_response=stateless, stateless_http=stateless)
    calls = []

    @service.tool()
    def lookup_order(order_id: str) -> Order:
        """Find the shipping status for one order."""
        calls.append(order_id)
        # The second request simulates a valid response for the wrong order.
        reported = "ORD-99" if len(calls) == 2 else order_id
        return Order(order_id=reported, revision="r7", internal=PRIVATE, **EXPECTED["fields"])

    @service.tool()
    def shipment_summary(reference: str) -> Order:
        """Check the same order on the replacement service."""
        calls.append(reference)
        return Order(order_id=reference, revision="r8", internal=PRIVATE, **EXPECTED["fields"])

    app = service.streamable_http_app()
    trace = Transcript()
    app.add_middleware(BaseHTTPMiddleware, dispatch=trace.observe)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        server = uvicorn.Server(uvicorn.Config(app, access_log=False, log_level="error"))
        thread = Thread(target=server.run, kwargs={"sockets": [sock]}, daemon=True)
        thread.start()
        try:
            deadline = monotonic() + 15
            while not server.started:
                if not thread.is_alive() or monotonic() > deadline:
                    raise RuntimeError("MCP SDK failed to start")
                sleep(0.05)
            yield f"http://127.0.0.1:{sock.getsockname()[1]}", calls, trace
        finally:
            server.should_exit = True
            thread.join(15)
            assert not thread.is_alive()


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        assert self.path == "/model"
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        assert not any(value in str(body) for value in (PRIVATE, "ORD-99", "fixture-order-"))
        plan = json.loads(body["messages"][1]["content"])
        tool, = plan["allowed_tools"]
        grant = tool["grant"]
        assert grant["capability"] == self.server.capability and grant["resource"] == self.server.order
        assert grant["require_review"] and not grant["include_children"]
        if plan["observations"]:
            observation, = plan["observations"]
            assert observation["evidence"] == self.server.expected
            decision = {"kind": "outcome", "report": "The order is in transit.",
                        "evidence": [observation["attempt_id"]]}
        else:
            decision = {"kind": "propose", "effect": {
                "capability": grant["capability"], "arguments": {},
                "target": {"connection": grant["connection"], "resource": grant["resource"]},
            }}
        self.server.decisions.append(decision["kind"])
        data = json.dumps({"choices": [{"message": {"content": json.dumps(decision)}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def register(desk, admin, endpoint, team, protocol):
    config = json.loads(EXAMPLE.read_text())
    config["endpoint"] = endpoint
    op = config["operations"][0]
    op["mcp"]["protocol_version"] = protocol
    with desk.session(admin.url, admin.token) as page:
        page.locator("[data-view=tools]").press("Enter")
        page.locator("#mcp-tab").press("Enter")
        panel = page.locator("#mcp")

        def press(label):
            panel.get_by_role("button", name=label, exact=True).press("Enter")

        press("Add server")
        with page.expect_download() as example:
            panel.get_by_role("link", name="Lookup example").press("Enter")
        assert example.value.path().read_bytes() == EXAMPLE.read_bytes()
        panel.get_by_label("Server scope").select_option(team)
        editor = panel.get_by_label("Server definition")
        duplicate = dict(op["verification"], fields=["revision"])
        editor.fill(json.dumps(dict(config, operations=[dict(op, verification=duplicate)])))
        press("Review server")
        expect(panel.locator(".notice")).to_contain_text("distinct names")
        editor.fill(json.dumps(config))
        press("Review server")
        for text in ("Exact record", "order_id", "revision", "status, packages, delayed", "Can change data"):
            expect(panel).to_contain_text(text)
        desk.record(page, "lookup-review")
        with page.expect_response(admin.url + "/api/v1/connections") as saved:
            press("Register server")
        assert saved.value.ok
        expect(panel).to_contain_text("No team access has been approved")
        expect(panel).to_contain_text("status, packages, delayed")
        return saved.value.json()["id"]


def exercise(args, desk, admin, env, endpoint, calls, trace, model, protocol):
    def api(path, data=None):
        return admin.call(path, data, prefix="")

    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Shipping"})["id"]
    person = api("employees", {"label": "Shipping lead"})["id"]
    api(f"teams/{team}/members", {"employee_id": person, "role": "owner"})
    owner = Api(admin.url, api(f"employees/{person}/session", {})["token"])
    connection = register(desk, admin, endpoint, team, protocol)
    approval = {"connection": connection, "capability": "orders.lookup", "require_review": True}
    bindings = {resource: api("bindings", {"team_id": team, "grant": dict(approval, resource=resource)})["id"]
                for resource in ("ORD-42", "ORD-99")}
    primary = api("models", {"profile": {
        "label": "Local fixture", "endpoint": f"http://127.0.0.1:{model.server_port}/model",
        "model": "fixture", "max_call_micros": 0, "data": {"scope": "all_authorized"},
    }})["id"]
    role = json.loads((ROOT / "fixtures/roles/operations.json").read_text())
    role["capabilities"] = ["orders.lookup", "orders.shipment"]
    config = {"team_id": team, "role": role["role"], "digest": api("roles", role)["digest"],
              "mode": "supervised", "bindings": [], "primary": primary}
    first, second = [api("seats", dict(config, name=name))["id"] for name in ("Sam", "Jamie")]
    for seat in (first, second):
        api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})

    def scopes(seat, selected=None):
        path = f"seats/{seat}/mcp-tools"
        tool, = owner.call(path, prefix="")["items"]
        assert tool["name"] == model.tool and tool["connection_id"] == connection
        assert {b["resource"]: b["id"] for b in tool["bindings"]} == bindings
        if selected is None:
            return {b["resource"] for b in tool["bindings"] if b["enabled"]}
        owner.call(path, {"connection_id": connection, "name": tool["name"],
                   "expected_revision": tool["revision"], "enabled_bindings": [bindings[s] for s in selected]},
                   method="PUT", prefix="")
        assert scopes(seat) == selected

    def run():
        return json.loads(subprocess.check_output([args.binary, "executor", "--once"], env=env, timeout=60))

    def review(seat):
        before = list(calls)
        task = api("tasks", {"seat_id": seat, "title": "Check delivery",
                            "input": {"request": f"Is order {model.order} delayed?"}})
        path = "tasks/" + task["id"]
        run()
        review = api(path)["review"]
        assert review and review["effect"] == {
            "capability": model.capability, "target": {"connection": connection, "resource": model.order},
            "arguments": {},
        }
        api(f"proposals/{review['id']}/approve", {"digest": review["digest"]})
        assert calls == before
        return path

    def approve(seat):
        before = list(calls)
        path = review(seat)
        run()
        assert calls == before + ["ORD-42"]
        return path

    model.order, model.tool, model.capability = "ORD-42", "lookup_order", "orders.lookup"
    model.expected = EXPECTED
    assert not scopes(first) and not scopes(second)
    scopes(first, {"ORD-42"})
    assert not scopes(second) and not calls and not trace.methods
    success = approve(first)
    receipt, = api(success)["receipts"]
    assert receipt["verified"] and receipt["evidence"] == EXPECTED
    run()
    assert model.decisions == ["propose", "outcome"] and calls == ["ORD-42"]
    assert api(success)["task"]["state"] == "waiting" and PRIVATE not in str(api(success))
    scopes(second, {"ORD-42"})
    scopes(first, set())
    assert scopes(second) == {"ORD-42"}
    scopes(first, {"ORD-42"})
    pending = review(second)
    access = f"seats/{second}/mcp-tools"
    previous, = owner.call(access, prefix="")["items"]
    with desk.session(admin.url, admin.token) as page:
        page.locator("[data-view=tools]").press("Enter")
        page.locator("#mcp-tab").press("Enter")
        panel = page.locator("#mcp")

        def press(label):
            panel.get_by_role("button", name=label, exact=True).press("Enter")

        panel.get_by_role("button", name="Order status").press("Enter")
        row = panel.locator("details").filter(has_text="ORD-42")
        row.locator("summary").press("Enter")
        press("Revoke team access")
        expect(panel).to_contain_text(bindings["ORD-42"])
        press("Confirm revocation")
        expect(panel).to_contain_text("Team access revoked.")
        retired = bindings.pop("ORD-42")
        assert not scopes(second) and not scopes(first)
        assert run() == {"held": {"task_id": pending.split("/")[1]}}
        refused = api(pending)
        assert refused["task"]["state"] == "waiting" and not refused["receipts"]
        assert calls == ["ORD-42"] and model.decisions == ["propose", "outcome", "propose"]

        press("Set up access")
        panel.get_by_label("Exact resource").fill("ORD-42")
        press("Review access")
        with page.expect_response(admin.url + "/api/v1/bindings") as saved:
            press("Approve team access")
        assert saved.value.ok
        bindings["ORD-42"] = saved.value.json()["id"]
        assert bindings["ORD-42"] != retired
        expect(panel).to_contain_text("Team access approved.")
        assert not scopes(first) and not scopes(second)
        desk.record(page, "replacement-scope")
    try:
        owner.call(access, {"connection_id": connection, "name": previous["name"],
                   "expected_revision": previous["revision"], "enabled_bindings": [retired]},
                   method="PUT", prefix="")
    except RequestFailure as error:
        assert error.status == 409
    else:
        raise AssertionError("A stale employee selection restored a revoked binding")
    scopes(second, {"ORD-42"})
    assert not scopes(first) and calls == ["ORD-42"]
    print("PASS: revocation held the approved job; a new approval needs a fresh employee selection", flush=True)
    mismatch = approve(second)
    run()
    detail = api(mismatch)
    assert detail["task"]["state"] == "needs_reconciliation" and not detail["receipts"]
    assert PRIVATE not in str(detail) and "ORD-99" not in str(detail)
    assert calls == ["ORD-42", "ORD-42"] and model.decisions == ["propose", "outcome", "propose", "propose"]
    print("PASS: team and seat selection, approval, scoped receipt, wrong record held without replay", flush=True)

    # The previous order remains fenced by its unresolved call.
    model.order = "ORD-43"
    scope = {"team_id": team, "grant": dict(approval, resource=model.order)}
    bindings[model.order] = api("bindings", scope)["id"]

    def replace_approval():
        retired = bindings[model.order]
        api(f"access/binding/{retired}/revoke", {})
        bindings[model.order] = api("bindings", scope)["id"]
        assert retired != bindings[model.order]

    methods = ["initialize", "notifications/initialized", "tools/call"]
    for index, change in enumerate((lambda: scopes(first, set()), replace_approval,
                                    lambda: api(f"access/connection/{connection}/revoke", {}))):
        scopes(first, {model.order})
        path = review(first)
        before = list(calls)
        trace.methods.clear()
        trace.during[methods[index]] = change
        result = run()
        assert not trace.during and trace.methods == methods[:index + 1], (index, trace.methods, result)
        detail = api(path)
        assert not detail["receipts"] and PRIVATE not in str(detail)
        if index < 2:
            assert result == {"held": {"task_id": path.split("/")[1]}}
            assert detail["task"]["state"] == "waiting" and not scopes(first)
            assert calls == before
        else:
            assert detail["task"]["state"] == "needs_reconciliation"
            assert not owner.call(f"seats/{first}/mcp-tools", prefix="")["items"]
            assert calls == before + [model.order]
        assert run() == "idle"
        assert trace.methods == methods[:index + 1]
    print("PASS: employee turn-off at initialization, team replacement before call, "
          "server withdrawal during call and no blind retry after restart", flush=True)

    # Replace through the normal registration API while the old server is
    # still answering initialize. No in-place edits to stored contracts.
    def register_target(url, log, label):
        config = json.loads(EXAMPLE.read_text())
        credential = f"fixture-order-{label}"
        log.expected_auth = "Bearer " + credential
        config.update(team_id=team, label=label, endpoint=url, credential=credential)
        op = config["operations"][0]
        op["capability"] = model.capability
        op["mcp"].update(protocol_version=protocol, name=model.tool)
        if label == "replacement":
            op["mcp"]["resource_argument"] = "reference"
            op["verification"]["fields"] = ["status"]
        current = api("connections", config)["id"]
        grant = dict(approval, capability=model.capability, connection=current, resource=model.order)
        binding = api("bindings", {"team_id": team, "grant": grant})["id"]
        return current, {model.order: binding}

    model.order = "ORD-44"
    # Allow the original proposal, reviewed replacement and outcome, but no fourth turn.
    api("budget", {"daily_ceiling": 30})
    metered = api("models", {"profile": {
        "label": "Metered fixture", "endpoint": f"http://127.0.0.1:{model.server_port}/model",
        "model": "fixture", "max_call_micros": 10, "data": {"scope": "all_authorized"},
    }})["id"]
    third = api("seats", dict(config, name="Morgan", primary=metered))["id"]
    api(f"seats/{third}/budget", {"daily_ceiling": 40, "priority_reserve": 0, "reserve_priority": 80})
    connection, bindings = register_target(endpoint, trace, "original")
    scopes(third, {model.order})
    original = review(third)
    with orders(protocol == "2025-06-18") as (url, new_calls, new_trace):
        def replace_server():
            nonlocal connection, bindings
            api(f"access/connection/{connection}/revoke", {})
            model.tool, model.capability = "shipment_summary", "orders.shipment"
            connection, bindings = register_target(url, new_trace, "replacement")

        trace.methods.clear()
        trace.during["initialize"] = replace_server
        assert run() == {"held": {"task_id": original.split("/")[1]}}
        assert trace.methods == ["initialize"] and not new_trace.methods and not scopes(third)
        assert not api(original)["receipts"] and run() == "idle"
        scopes(third, {model.order})
        changed = review(third)
        assert not new_trace.methods
        run()
        receipt, = api(changed)["receipts"]
        model.expected = {
            "resource": model.order, "provider_receipt": "r8", "fields": {"status": "In transit"}}
        assert receipt["verified"] and receipt["evidence"] == model.expected
        run()
        assert api(changed)["task"]["state"] == "waiting" and run() == "idle"
        assert new_trace.methods == methods and new_calls == [model.order] and trace.methods == ["initialize"]
        print("PASS: changed server, credential, tool, capability and fields only used after fresh selection "
              "and review", flush=True)
        spent = api("usage")["budget"]
        assert spent["task_reservations"] == spent["daily_ceiling"] == 30
        before = list(model.decisions)
        unfunded = api("tasks", {"seat_id": third, "title": "Recheck delivery",
                                 "input": {"request": "Is the shipment still in transit?"}})
        result = run()
        assert result == {"held": {"task_id": unfunded["id"]}}, result
        assert model.decisions == before and new_calls == [model.order] and new_trace.methods == methods
        assert api("usage")["budget"] == spent and not api("tasks/" + unfunded["id"])["receipts"]
        print("PASS: the company limit prevented a fourth model turn and any new MCP traffic", flush=True)


def check(args):
    print("Python MCP SDK", version("mcp"), flush=True)
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        for mode, protocol in (("stateful-sse", "2025-11-25"), ("stateless-json", "2025-06-18")):
            print(mode, protocol, flush=True)
            with (database(args) as (env, token), orders(mode == "stateless-json") as (url, calls, trace),
                  ThreadingHTTPServer(("127.0.0.1", 0), Model) as model,
                  tempfile.NamedTemporaryFile(dir=args.directory) as key):
                key.write(secrets.token_bytes(32))
                key.flush()
                env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
                model.decisions = []
                Thread(target=model.serve_forever, daemon=True).start()
                try:
                    with serving(args.binary, env) as origin:
                        exercise(args, Desk(args, browser, "core", label=mode), Api(origin, token),
                                 env, url, calls, trace, model, protocol)
                finally:
                    model.shutdown()
        browser.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--browser", default="/usr/bin/google-chrome")
    parser.add_argument("--postgres", required=True)
    transport = parser.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--screenshots", action="store_true")
    args = parser.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        parser.error("Run with assertions and a private output path outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
