"""Local worker handoff check. Uses synthetic CSV and scripted loopback responses."""

import argparse
from copy import copy
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
from threading import Thread
from uuid import uuid4

from jsonschema import Draft202012Validator, FormatChecker

from fixture_api import Api, RequestFailure, database, publish_file, serving


LEDGER = {
    "id": "Depot",
    "title": "Depot costs",
    "format": "csv",
    "table": [
        ["Account", "Currency", "Year", "Scale", "Amount"],
        ["Freight", "USD", "FY2026", "millions", "0.005"],
        ["Freight", "CAD", "FY2025", "thousands", "4"],
        ["Freight", "USD", "FY2025", "thousands", "4"],
    ],
}
QUESTION = "What was the percentage change in freight in USD from FY2025 to FY2026?"
DIFFERENCE = "How did freight in USD change from FY2025 to FY2026?"


class Reply(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        assert self.path == "/reply"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        plan = json.loads(body["messages"][1]["content"])
        calc = plan["knowledge"]["reviewed_calculation"]
        self.server.seen.append((body, plan, calc))
        field, = plan["request"]["research_brief"]["fields"]
        finding = {
            "decision": "prepare",
            "facts": {field: self.server.value},
            "citations": calc["dependencies"],
            "support": {field: "calculation"},
        }
        result = json.dumps({"kind": "brief", "finding": finding})
        data = json.dumps({"choices": [{"message": {"content": result}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


@contextmanager
def responder():
    with ThreadingHTTPServer(("127.0.0.1", 0), Reply) as handler:
        handler.seen = []
        Thread(target=handler.serve_forever, daemon=True).start()
        try:
            yield handler
        finally:
            handler.shutdown()


def setup(api, reply):
    def admin(path, body):
        return api.call(path, body, prefix="")

    admin("budget", {"daily_ceiling": 100})
    team = admin("teams", {"label": "Accounts"})["id"]
    profile = admin("models", {"profile": {
        "label": "Scripted brief replies",
        "endpoint": f"http://127.0.0.1:{reply.server_port}/reply",
        "model": "local", "data": {"scope": "all_authorized"}, "max_call_micros": 1,
    }})["id"]
    role = {
        "schema_version": 1, "role": "cost-review", "title": "Cost review",
        "mission": "Review freight bills.", "capabilities": ["document.read"],
        "duties": [{"id": "costs", "description": "Compare costs.",
                    "evidence": ["Reviewed source records."]}],
    }
    digest = admin("roles", role)["digest"]
    seat = admin("seats", {
        "name": "Reese", "team_id": team, "mode": "supervised", "role": role["role"],
        "digest": digest, "primary": profile, "bindings": [],
    })["id"]
    admin(f"seats/{seat}/budget", {
        "daily_ceiling": 100, "priority_reserve": 0, "reserve_priority": 80,
    })
    research = f"seats/{seat}/research"
    config = api.call(research)
    worker = config["principal_id"]
    source, revision = api.create_collection("Cost records", worker)
    publish_file(api, source, LEDGER)
    api.call(research, {
        "revision": config["revision"], "role_digest": config["role_digest"],
        "policy": {"duty": "costs", "collections": [source], "deep": False},
    }, method="PUT")
    return seat, worker, source, revision


def confirm(api, collection, question):
    anchor = api.hits("Depot costs", collection)[0]["citation_id"]
    draft = api.call("calculations/table", {
        "request_id": str(uuid4()), "question": question,
        "citation_id": anchor, "places": 2,
    })
    assert draft["cells"] == {"0": "E2", "1": "E4"}
    return api.call(f"calculations/{draft['id']}/approve", {"digest": draft["digest"]})


def assign(api, seat, proof, kind, question=QUESTION):
    return api.call("tasks", {
        "title": "Review depot costs", "seat_id": seat,
        "input": {
            "reviewed_calculation": {
                "id": proof["review"]["id"], "digest": proof["digest"], "seat_id": seat,
            },
            "research_brief": {
                "question": question, "fields": ["change"],
                "field_specs": {"change": {"kind": kind, "support": "calculation"}},
            },
        },
    }, prefix="")["id"]


def perform(api, env, binary, reply, task, value):
    reply.value = value
    before = len(reply.seen)
    subprocess.run(
        [binary, "executor", "--once"], check=True, env=env,
        stdout=subprocess.DEVNULL, timeout=60,
    )
    assert len(reply.seen) == before + 1
    details = api.call(f"tasks/{task}", prefix="")
    assert details["task"]["state"] == "waiting" and not details.get("receipts")
    return details.get("research_brief")


def proof_path(proof):
    return "calculations/" + proof["review"]["id"]


def browser_assignment(args, origin, token, seat, proof):
    from playwright.sync_api import expect, sync_playwright

    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=["--disable-background-networking", "--disable-gpu", "--no-proxy-server",
                  "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1"],
        )
        page = browser.new_page(viewport={"width": 1360, "height": 950})
        page.route("**/*", lambda route: (
            route.continue_() if route.request.url.startswith(origin + "/") else route.abort()
        ))
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.set_default_timeout(12000)

        def button(label):
            return page.get_by_role("button", name=label, exact=True)

        page.goto(origin)
        page.locator("#token").fill(token)
        page.locator("#enter").press("Enter")
        expect(page.locator("#inbox-heading")).to_be_visible()
        button("Knowledge").click()
        button("Tools").click()
        button("Calculation history").click()
        page.locator(".calculation-recent button").filter(has_text=proof["review"]["id"][:8]).click()
        expect(page.locator(".calculation-review output")).to_have_text("25.00%")
        button("Use in research brief").click()
        dialog = page.locator("#assignment-dialog")
        expect(dialog).to_be_visible()
        page.locator("#seat").select_option(seat)
        page.locator("#title").fill("Check freight growth")
        page.locator("#brief-question").fill(QUESTION)
        expect(page.locator("#brief-fields")).to_have_value("Percentage change")
        page.locator("#brief-formats > summary").click()
        kind, support = dialog.locator(".brief-kind"), dialog.locator(".brief-check")
        expect(kind).to_have_value("text")
        expect(support).to_have_value("calculation")
        kind.select_option("number")
        expect(support.locator("option[value=calculation]")).to_have_count(0)
        kind.select_option("text")
        support.select_option("calculation")
        for width in (1360, 375, 320):
            page.set_viewport_size({"width": width, "height": 950})
            assert dialog.evaluate("d => d.scrollWidth <= d.clientWidth+1")
            if args.screenshots:
                dialog.screenshot(path=args.directory / f"handoff-{width}.png")
        with page.expect_response(
            lambda r: r.url.endswith("/api/v1/tasks") and r.request.method == "POST"
        ) as response:
            button("Request research").click()
        sent = response.value
        assert sent.ok and not errors, (sent.status, errors)
        task = sent.json()["id"]
        data = sent.request.post_data_json["input"]
        assert data["reviewed_calculation"] == {
            "id": proof["review"]["id"], "digest": proof["digest"], "seat_id": seat,
        }
        browser.close()
        return task


def check(args):
    schema = json.loads(
        (Path(__file__).resolve().parents[1] / "schemas/runtime-v1.json").read_bytes()
    )
    validator = Draft202012Validator(
        dict(schema, **{"$ref": "#/$defs/TaskDetail"}), format_checker=FormatChecker()
    )
    seed = copy(args)
    seed.binary = args.legacy or args.binary
    with responder() as reply, database(seed) as (env, token):
        with serving(seed.binary, env) as origin:
            api = Api(origin, token)
            seat, worker, collection, revision = setup(api, reply)
            plain = confirm(api, collection, DIFFERENCE)
            assert plain["steps"][-1]["display"] == "1000.00"
            if args.legacy:
                try:
                    confirm(api, collection, QUESTION)
                except RequestFailure as error:
                    assert error.status == 400
                else:
                    raise AssertionError("expected a reader predating percentage change")

        # Do not restart the legacy reader after a newer formula is stored.
        prior = args.previous or args.binary
        old_tasks = []
        with serving(prior, env) as origin:
            api = Api(origin, token)
            assert api.call(proof_path(plain)) == plain
            proof = confirm(api, collection, QUESTION)
            assert proof["steps"][-1]["display"] == "25.00"
            if args.previous:
                for kind, raw in (("number", 25), ("text", "25.00")):
                    task = assign(api, seat, proof, kind)
                    result = perform(api, env, prior, reply, task, raw)
                    assert result["facts"]["change"] == raw
                    old_tasks.append(task)
                queued = assign(api, seat, proof, "number")
                print("PASS: reproduced both unmarked checked results before upgrade")

        with serving(args.binary, env) as origin:
            api = Api(origin, token)
            assert api.call(proof_path(plain)) == plain
            assert api.call(proof_path(proof)) == proof
            for task in old_tasks:
                held = api.call(f"tasks/{task}", prefix="")
                validator.validate(held)
                assert "research_brief" not in held
                assert held["research_gaps"] == [
                    {"stage": "calculation", "reason": "percentage_unit_missing"}
                ]
            if old_tasks:
                print("PASS: older proof unchanged, unmarked worker claims withheld")
                count = len(reply.seen)
                subprocess.run(
                    [args.binary, "executor", "--once"], check=True, env=env,
                    stdout=subprocess.DEVNULL, timeout=60,
                )
                held = api.call(f"tasks/{queued}", prefix="")
                validator.validate(held)
                assert held["task"]["state"] == "waiting"
                assert held["wait"]["kind"] == "operator_review"
                assert "research_brief" not in held and len(reply.seen) == count
                print("PASS: older pending numeric assignment paused before a model call")

            ordinary = assign(api, seat, plain, "number", DIFFERENCE)
            assert perform(api, env, args.binary, reply, ordinary, 1000)["facts"] == {
                "change": 1000
            }
            for kind in ("integer", "number", "boolean"):
                try:
                    assign(api, seat, proof, kind)
                except RequestFailure as error:
                    assert error.status == 409
                else:
                    raise AssertionError("unsupported output type reached the worker")
            for raw in ("25.00", "25%", "0.25", "25.00 USD", "25.00 points", "25.00%"):
                task = assign(api, seat, proof, "text")
                result = perform(api, env, args.binary, reply, task, raw)
                if raw != "25.00%":
                    assert result is None
                else:
                    assert result["facts"] == {"change": raw}
                    assert result["support"] == {"change": {"kind": "calculation"}}
            print("PASS: exact percentage text required, ordinary number unchanged")
            body, plan, calc = reply.seen[-1]
            assert "percentage_display" in calc
            assert calc["percentage_display"] == "25.00%"
            assert calc["formula"] == proof["review"]["specification"]["formula"]
            assert calc["steps"] == proof["steps"]
            assert "percentage_display" in body["messages"][0]["content"]
            assert "tools" not in body and "reviewed_calculation" not in plan["request"]
            for private in (worker, collection, seat, proof["review"]["id"], proof["digest"]):
                assert private not in json.dumps(body)
            passages = {p["citation"]: p for p in plan["knowledge"]["passages"]}
            assert len(calc["dependencies"]) == 3
            assert set(calc["dependencies"]) <= passages.keys()
            for item, original in zip(calc["inputs"], proof["review"]["evidence"], strict=True):
                assert item["number"] == original["number"]
                assert passages[item["citation"]]["text"] == original["passage"]["excerpt"]
            assert any("C: Year" in p["text"] for p in passages.values())
            assert len(result["citations"]) == 3
            print("PASS: exact periods, currencies, scales and offsets, local citation labels")
            if args.browser:
                requested = browser_assignment(args, origin, token, seat, proof)
                answer = perform(api, env, args.binary, reply, requested, "25.00%")
                assert answer["facts"] == {"Percentage_change": "25.00%"}
                print("PASS: responsive assignment, typed support and proof-bound submission")

        with serving(args.binary, env) as origin:
            api = Api(origin, token)
            current = api.call(f"tasks/{task}", prefix="")
            validator.validate(current)
            assert current["research_brief"] == result
            assert api.call(proof_path(proof)) == proof
            api.call(f"collections/{collection}/members/{worker}?revision={revision}", method="DELETE")
            # The collection generation changed. A fresh owner proof isolates
            # the worker's missing access from that earlier invalidation.
            try:
                api.call(proof_path(proof))
            except RequestFailure as error:
                assert error.status == 409
            else:
                raise AssertionError("old proof survived the changed reader generation")
            assert "research_brief" not in api.call(f"tasks/{task}", prefix="")
            proof = confirm(api, collection, QUESTION)
            try:
                assign(api, seat, proof, "text")
            except RequestFailure as error:
                assert error.status == 403
            else:
                raise AssertionError("worker without access received the calculation")
            assert api.call(proof_path(proof)) == proof
            source = proof["review"]["evidence"][0]["passage"]
            api.call(
                f"collections/{collection}/documents/{source['object_id']}?revision={source['revision']}",
                method="DELETE",
            )
            assert api.call(proof_path(proof), missing_ok=True) is None
            for key in (task, *old_tasks):
                detail = api.call(f"tasks/{key}", prefix="")
                assert "research_brief" not in detail and "research_gaps" not in detail
            print("PASS: process restart, separate worker rights, withdrawal and owner readback")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--legacy", type=Path, help="Compatible reader predating percentage change")
    parser.add_argument("--previous", type=Path, help="Compatible reader that accepted bare percentages")
    parser.add_argument("--postgres", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--browser")
    parser.add_argument("--screenshots", action="store_true")
    args = parser.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("use assertions and a new private directory outside the checkout")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
