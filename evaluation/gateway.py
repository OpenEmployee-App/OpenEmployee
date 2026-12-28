#!/usr/bin/env python3
"""Exercise a compiled Community gateway and read its operator-visible accounting."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from hashlib import file_digest
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import struct
from threading import Barrier, Event, Thread
from time import monotonic, sleep
from uuid import uuid4

from fixture_api import Api, RequestFailure, database, serving


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def compact(data):
    return json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()


CHAT = "chat/completions"
EMBED = "embeddings"
VECTORS = [[0.25, -0.5], [0.75, 0.125]]
CEILING = {CHAT: 10, EMBED: 6}
TEXT = "Gateway fixture output"


@dataclass(frozen=True)
class Case:
    name: str
    route: str = CHAT
    price_nanos: int | None = 2_000
    http: int = 200
    stream: bool = False
    cached: int | None = None
    reasoning: int | None = None

    def request(self):
        if self.route == EMBED:
            batch = self.name == "batch"
            return {"model": "vector", "input": ["one", "two"] if batch else "one",
                    "dimensions": 2, "encoding_format": "base64" if batch else "float"}
        body = {"model": "writer", "messages": [
            {"role": "developer", "content": "Fixture only."},
            {"role": "user", "content": "Check \u00e9 and \u6771."},
        ]}
        if self.stream:
            body.update(stream=True, stream_options={"include_usage": True}, max_completion_tokens=12)
        else:
            body.update(max_tokens=16)
        return body

    def usage(self):
        if self.name in ("cutoff", "partial-vector", "partial-events"):
            return None, None
        if self.route == EMBED:
            # The larger count must win over the normalized input byte count.
            return (260 if self.name == "batch" else 5), 0
        return 6, 4


CASES = [
    Case("plain"),
    Case("buffered", stream=True),
    Case("single", EMBED, 0),
    Case("batch", EMBED, None),
    Case("cutoff", price_nanos=7_000, http=502, stream=True),
    Case("partial-vector", EMBED, 3_000, http=502),
    Case("partial-events", price_nanos=4_000, http=502, stream=True),
    Case("filtered", http=502, stream=True),
    Case("uncompleted-chunk", http=502, stream=True),
    Case("unexpected-delta", http=502),
    Case("wrong-dimensions", EMBED, http=502),
    Case("error-with-output", http=502),
    Case("error-with-vector", EMBED, http=502),
    Case("wrong-index", http=502),
    Case("refused", http=502),
    Case("tool-request", http=502),
    Case("empty-tools"),
    Case("revoked", http=401, stream=True),
]


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        case = self.server.case
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        check("authorization" not in self.headers and "idempotency-key" not in self.headers,
              "client headers reached the provider")
        check(self.path == "/v1/" + case.route and body.pop("model") == "internal-" + case.route,
              "private model routing mismatch")
        expected = case.request()
        expected.pop("model")
        if case.route == EMBED:
            expected["encoding_format"] = "float"
        else:
            expected.pop("stream_options", None)
            expected["stream"] = False
        check(body == expected, "unexpected upstream request")
        cap = body.pop("max_tokens", body.pop("max_completion_tokens", 0))
        self.server.calls.append((case.name, len(compact(body)) + cap))

        if case.route == EMBED:
            indices = [1, 0] if case.name == "batch" else [0]
            response = {"data": [{"index": i, "embedding": VECTORS[i]} for i in indices]}
            if case.name == "wrong-dimensions":
                response["data"][0]["embedding"] = [0.5]
        else:
            message = {"role": "assistant", "content": TEXT}
            if case.name == "tool-request":
                message["tool_calls"] = [{"type": "function"}]
            elif case.name == "empty-tools":
                message["tool_calls"] = []
            elif case.name == "refused":
                message["refusal"] = "Private refusal"
            response = {"choices": [{"message": message, "finish_reason": "stop",
                                     "index": int(case.name == "wrong-index")}]}
            if case.name == "filtered":
                response["choices"][0]["finish_reason"] = "content_filter"
            elif case.name == "uncompleted-chunk":
                response["object"] = "chat.completion.chunk"
                del response["choices"][0]["finish_reason"]
            elif case.name == "unexpected-delta":
                response["choices"][0]["delta"] = message
        if case.name.startswith("error-with"):
            response["error"] = {"message": "Private provider error"}
        # The interrupted reply has a syntactically complete JSON prefix. Its usage
        # is unconfirmed, but the price was already sent in a response header.
        incoming, outgoing = case.usage()
        if incoming is None:
            incoming, outgoing = 8, int(case.route == CHAT)
        usage = {"prompt_tokens": incoming, "total_tokens": incoming + outgoing}
        if case.route == CHAT:
            usage["completion_tokens"] = outgoing
            if case.cached is not None:
                usage["prompt_tokens_details"] = {"cached_tokens": case.cached, "provider_id": "internal-cache"}
            if case.reasoning is not None:
                usage["completion_tokens_details"] = {"reasoning_tokens": case.reasoning, "trace": "Private"}
        data = compact(dict(response, usage=usage, model="internal-only"))
        if case.name == "partial-events":
            data = b"data: " + data + b"\n\n"
        if case.name == "partial-vector":
            self.send_response(206)
            self.send_header("Content-Range", f"bytes 0-{len(data)-1}/{len(data)+20}")
        else:
            self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if case.name == "partial-events"
                         else "application/json")
        self.send_header("Content-Length", str(len(data) + int(case.name == "cutoff")))
        if case.price_nanos is not None:
            self.send_header("x-litellm-response-cost", f"{case.price_nanos / 1e9:.9f}")
        self.end_headers()
        self.wfile.write(data[:-1])
        if case.name in ("buffered", "revoked", "withdraw-model", "withdraw-service"):
            self.server.waiting.set()
            check(self.server.release.wait(timeout=20), "held reply timed out")
        self.wfile.write(data[-1:])


@contextmanager
def provider():
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.calls = []
        server.waiting, server.release = Event(), Event()
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.release.set()
            server.shutdown()
            thread.join()


def send(url, token, case, request_id, headers_arrived=None, **overrides):
    connection = HTTPConnection(url.removeprefix("http://"), timeout=25)
    try:
        connection.request("POST", "/api/v1/gateway/v1/" + case.route,
                           body=compact(dict(case.request(), **overrides)),
                           headers={"Authorization": "Bearer " + token,
                                    "Idempotency-Key": request_id, "Content-Type": "application/json"})
        response = connection.getresponse()
        if headers_arrived is not None:
            headers_arrived.set()
        raw = response.read()
        check(response.getheader("Cache-Control") == "private, no-store"
              and response.getheader("x-litellm-response-cost") is None,
              "cache or provider headers exposed")
        check(b"internal-" not in raw and b"Private" not in raw, "provider metadata exposed")
        return response.status, response.getheader("Content-Type").split(";")[0], raw
    finally:
        connection.close()


def expect_error(reply, status, code):
    actual, media, raw = reply
    check(actual == status and media == "application/json" and json.loads(raw)["error"]["code"] == code,
          f"expected {status} {code}, got HTTP {actual} ({media})")


def verify_result(case, reply, request_id):
    status, media, raw = reply
    check(status == case.http, f"{case.name}: expected HTTP {case.http}, got {status}")
    if status != 200:
        expect_error(reply, status, "access_denied" if status == 401 else "provider_error")
        check(TEXT.encode() not in raw, "rejected provider output disclosed")
        return
    if case.stream:
        check(media == "text/event-stream", "stream content type")
        frames = raw.split(b"\n\n")
        check(len(frames) == 6 and frames[-2:] == [b"data: [DONE]", b""], "stream terminator")
        chunks = [json.loads(row.removeprefix(b"data: ")) for row in frames[:-2]]
        check(all(c["object"] == "chat.completion.chunk" and c["id"] == "chatcmpl-" + request_id
                  and c["model"] == "writer" for c in chunks), "stream identity")
        check(chunks[0]["choices"][0]["delta"]["role"] == "assistant"
              and chunks[1]["choices"][0]["delta"]["content"] == TEXT
              and chunks[2]["choices"][0]["finish_reason"] == "stop"
              and chunks[3]["choices"] == [], "stream frame order")
        check(all("usage" in c and c["usage"] is None for c in chunks[:-1]),
              "include_usage requires null usage before the final usage chunk")
        result = chunks[-1]
    else:
        check(media == "application/json", "result content type")
        result = json.loads(raw)
        if case.route == CHAT:
            check(result["id"] == "chatcmpl-" + request_id and result["model"] == "writer"
                  and result["choices"][0]["message"] == {"role": "assistant", "content": TEXT},
                  "unexpected completion")
        else:
            vectors = result["data"]
            batch = case.name == "batch"
            expected = VECTORS if batch else VECTORS[:1]
            check(result["model"] == "vector" and len(vectors) == len(expected), "embedding count")
            for index, row in enumerate(vectors):
                vector = row["embedding"]
                if batch:
                    vector = list(struct.unpack("<ff", base64.b64decode(vector, validate=True)))
                check(row["index"] == index and vector == expected[index], "embedding order or encoding")
    check(result["usage"]["total_tokens"] == sum(case.usage()), "usage on the wire")


def configure(admin, server, *, requests_per_minute=len(CASES)):
    def post(path, body):
        return admin.call(path, body, prefix="")

    post("budget", {"daily_ceiling": 1000})
    bindings = []
    for alias, operation, route in [("writer", "chat", CHAT), ("vector", "embeddings", EMBED)]:
        model = post("models", {"profile": {
            "label": "Loopback " + alias, "model": "internal-" + route,
            "endpoint": f"http://127.0.0.1:{server.server_port}/v1/{route}",
            "data": {"scope": "sources", "names": ["gateway.external"]},
            "max_call_micros": CEILING[route],
        }})
        bindings.append({"alias": alias, "operation": operation, "profile_id": model["id"]})
    expiry = (datetime.now(UTC) + timedelta(hours=1)).isoformat()
    service = post("gateway/services", {
        "label": "Local gateway exercise", "expires_at": expiry,
        "requests_per_minute": requests_per_minute, "daily_ceiling": 1000,
        "daily_tokens": 10000, "max_output_tokens": 16, "models": bindings,
    })["id"]
    path = f"gateway/services/{service}/keys"
    primary, replacement = [post(path, {"expires_at": expiry}) for _ in range(2)]
    return service, primary, replacement["secret"]


def views(admin):
    service, = admin.call("gateway/services", prefix="")["items"]
    usage = admin.call("usage?purpose=gateway", prefix="")
    for data in (service, usage):
        check(not any(marker in compact(data) for marker in (b"oeg_", b"Fixture only.", TEXT.encode())),
              "private material in operator usage")
    return service["today"], usage


def lookup(admin, service, request_id):
    return admin.call(f"services/{service}/requests/lookup", {"request_id": request_id},
                      prefix="gateway/")


def held_call(admin, provider, arguments, other, service_id, withdraw=None):
    provider.waiting.clear()
    provider.release.clear()
    visible = Event()
    with ThreadPoolExecutor(max_workers=1) as pool:
        pending = pool.submit(send, *arguments, headers_arrived=visible)
        try:
            check(provider.waiting.wait(10), "provider was not contacted")
            service, usage = views(admin)
            row = usage["recent"][0]
            case, request_id = arguments[-2:]
            check(row["status"] == "pending" and row["input_tokens"] is None
                  and row["cost_nanos"] is None and service["unpriced"] >= 1
                  and int(usage["coverage"]["pending_reserved_micros"]) == CEILING[case.route],
                  "pending usage was presented as final")
            pending_record = lookup(admin, service_id, request_id)
            check(pending_record["status"] == "pending" and pending_record["call_id"] == row["id"]
                  and pending_record["cost_nanos"] is None and pending_record["input_tokens"] is None,
                  "client request did not resolve to its pending call")
            expect_error(send(admin.url, other, case, request_id), 409, "request_reserved")
            if withdraw:
                withdraw()
            check(not visible.is_set(), "client received headers before provider completed")
        finally:
            provider.release.set()
        return pending.result()


def exercise(admin, provider):
    service_id, primary, other = configure(admin, provider)
    check(admin.call("local/activity", prefix="")["mode"] == "fixture", "not a fixture")
    baseline, report = views(admin)
    check(not baseline["requests"] and not report["recent"], "expected a fresh installation")
    # Neither an unauthorized alias nor excessive output is a reservation.
    for field, status, code in [({"model": "unknown"}, 401, "access_denied"),
                                ({"max_tokens": 17}, 400, "invalid_request_error")]:
        expect_error(send(admin.url, other, CASES[0], str(uuid4()), **field), status, code)
    check(views(admin)[0] == baseline and not provider.calls, "declined requests consumed budget")

    evidence, failures, call_ids = [], [], set()
    def revoke_key():
        admin.call(f"gateway/services/{service_id}/keys/" + primary["id"], method="DELETE", prefix="")

    started = monotonic()
    for case in CASES:
        provider.case = case
        request_id = str(uuid4())
        args = (admin.url, primary["secret"], case, request_id)
        if case.name in ("buffered", "revoked"):
            reply = held_call(admin, provider, args, other, service_id,
                              revoke_key if case.name == "revoked" else None)
        else:
            reply = send(*args)
        try:
            verify_result(case, reply, request_id)
        except RuntimeError as exc:
            failures.append(str(exc))
        service, usage = views(admin)
        check(usage["today"] == report["today"], "UTC day changed during exercise; run again")
        check(len(provider.calls) == len(evidence) + 1 and provider.calls[-1][0] == case.name,
              "wrong number of upstream attempts")
        new = [row for row in usage["recent"] if row["id"] not in call_ids]
        check(len(new) == 1, "expected one additional call in Company usage")
        row, = new
        call_ids.add(row["id"])
        incoming, outgoing = case.usage()
        expected_price = case.price_nanos
        cost = None if row["cost_nanos"] is None else int(row["cost_nanos"])
        if row["status"] != ("invalid" if case.http == 502 else "success"):
            failures.append(case.name + ": wrong provider status in usage: " + row["status"])
        if ((row["input_tokens"], row["output_tokens"], cost, row["reserved_micros"])
                != (incoming, outgoing, expected_price, CEILING[case.route])):
            failures.append(case.name + ": wrong token, cost or ceiling on call")
        check(row["seat_id"] is None and row["task_id"] is None,
              "external call attributed to a worker")
        evidence.append({
            "case": case.name, "request_id": request_id, "call_id": row["id"], "http": reply[0],
            "status": row["status"], "latency_ms": row["latency_ms"],
            "input_tokens": incoming, "output_tokens": outgoing, "cost_nanos": cost,
            "reserved_micros": row["reserved_micros"],
            "reserved_tokens": max(provider.calls[-1][1], (incoming or 0) + (outgoing or 0)),
        })
    seconds = monotonic() - started
    check(seconds < 60, "exercise outlasted the rolling window; rerun on an idle host")
    expect_error(send(admin.url, other, CASES[0], str(uuid4())), 429, "rate_limit_error")
    check(views(admin)[0] == service, "throttled request changed usage")
    check(not failures, "\n".join(failures))

    def total(field):
        return sum(row[field] or 0 for row in evidence)

    check(service == {
        "requests": len(CASES), "reserved_micros": total("reserved_micros"),
        "reserved_tokens": total("reserved_tokens"), "known_nanos": total("cost_nanos"),
        "input_tokens": total("input_tokens"), "output_tokens": total("output_tokens"),
        "unpriced": 1,
    }, "service reservations do not match provider accounting")
    bucket, = [b for b in usage["series"] if b["dimension"] == "total"]
    check(bucket["calls"] == len(CASES) and bucket["metered"] == sum(c.usage()[0] is not None for c in CASES)
          and bucket["reported_nanos"] == service["known_nanos"] and bucket["unpriced"] == 1
          and bucket["pending"] == 0 and bucket["failed"] == sum(c.http == 502 for c in CASES)
          and usage["budget"]["processing_reservations"] == service["reserved_micros"],
          "company and service accounting disagree")
    return other, {
        "scope": "synthetic loopback HTTP; no live inference or billing",
        "day": usage["today"], "service_id": service_id, "requests": evidence, "service": service,
        "company": bucket, "coverage": usage["coverage"], "failure_costs": usage["failure_costs"],
        "elapsed_seconds": round(seconds, 4), "provider_attempts": len(provider.calls),
        "throttle_http": 429, "concurrent_duplicate_http": 409,
    }


def inspect_requests(admin, replacement, report):
    service = report["service_id"]
    for case, row in zip(CASES, report["requests"], strict=True):
        record = lookup(admin, service, row["request_id"])
        at = datetime.fromisoformat(record.pop("reserved_at"))
        check(at.astimezone(UTC).date().isoformat() == report["day"], "wrong reservation date")
        expected = {k: row[k] for k in (
            "request_id", "call_id", "status", "input_tokens", "output_tokens",
            "reserved_micros", "reserved_tokens",
        )}
        price = row["cost_nanos"]
        expected.update(service_id=service, alias=case.request()["model"],
                        cost_nanos=None if price is None else str(price),
                        cost_source=None if price is None else "reported")
        check(record == expected, case.name + ": lookup exposed extra fields or disagreed with usage")

    employee_id = admin.call("employees", {"label": "Local reader"}, prefix="")["id"]
    employee = admin.call(f"employees/{employee_id}/session", {}, prefix="")["token"]
    first, = admin.call("gateway/services", prefix="")["items"]
    second = admin.call("gateway/services", {
        "label": "Another service", "models": first["models"], "expires_at": first["expires_at"],
        "daily_ceiling": 100, "daily_tokens": 1000, "max_output_tokens": 16, "requests_per_minute": 1,
    }, prefix="")["id"]
    request_id = report["requests"][0]["request_id"]
    for client, target, key, expected in (
        (Api(admin.url, replacement), service, request_id, 401),
        (Api(admin.url, employee), service, request_id, 403),
        (admin, second, request_id, 404),
        (admin, service, str(uuid4()), 404),
        (admin, service, "not-a-request", 400),
    ):
        try:
            lookup(client, target, key)
        except RequestFailure as error:
            check(error.status == expected, "unexpected lookup denial")
        else:
            raise RuntimeError("unexpectedly returned a reservation")
    report["lookup"] = {"matched": len(CASES), "service_key": 401, "employee": 403,
                        "other_service": 404, "missing": 404, "malformed": 400}
    return second


def disconnect(admin, model, service, token, replacement):
    # Drop the caller only after the provider has written headers and almost
    # all its body. Hold back the last byte until the retry is refused.
    request_id = str(uuid4())
    model.case = Case("buffered", stream=True)
    connection = HTTPConnection(admin.url.removeprefix("http://"), timeout=25)
    try:
        connection.request("POST", "/api/v1/gateway/v1/" + CHAT, body=compact(model.case.request()),
                           headers={"Authorization": "Bearer " + token,
                                    "Idempotency-Key": request_id, "Content-Type": "application/json"})
        check(model.waiting.wait(10), "provider never started the interrupted request")
        pending = lookup(admin, service, request_id)
        check(pending["status"] == "pending", "interrupted call was not pending")
        connection.close()
        expect_error(send(admin.url, replacement, model.case, request_id), 409, "request_reserved")
    finally:
        connection.close()
        model.release.set()
    deadline = monotonic() + 10
    while (receipt := lookup(admin, service, request_id))["status"] == "pending":
        check(monotonic() < deadline, "client disconnect cancelled settlement")
        sleep(0.1)
    check(receipt["call_id"] == pending["call_id"] and receipt["status"] == "success"
          and receipt["cost_nanos"] == str(model.case.price_nanos)
          and (receipt["input_tokens"], receipt["output_tokens"]) == model.case.usage(),
          "interrupted client lost the provider result or price")
    expect_error(send(admin.url, replacement, model.case, request_id), 409, "request_reserved")
    check(len(model.calls) == 1, "disconnect repeated the request")
    return {"request_id": request_id, "call_id": receipt["call_id"], "provider_status": receipt["status"],
            "cost_nanos": receipt["cost_nanos"], "retry_http": 409}


def withdrawals(admin, model):
    """Withdraw a model, then the entire service, during charged calls."""
    service_id, primary, other = configure(admin, model)
    first, second = Api(admin.url, primary["secret"]), Api(admin.url, other)

    def denied(client, path, body=None):
        try:
            client.call(path, body, prefix="")
        except RequestFailure as error:
            check(error.status == 401, f"wrong service denial on {path}")
        else:
            raise RuntimeError(f"unexpected service access to {path}")

    def aliases(client, expected):
        models = client.call("v1/models", prefix="gateway/")["data"]
        check(models == [{"id": key, "object": "model", "owned_by": "openemployee",
                          "created": 0, "operation": value} for key, value in expected],
              "service model list leaked or retained another binding")

    chat = ("writer", "chat")
    aliases(first, [("vector", "embeddings"), chat])
    aliases(second, [("vector", "embeddings"), chat])
    seat = admin.call("seats", prefix="")["items"][0]["id"]
    for path in ("session", "seats", "tasks", "usage", "gateway/services"):
        denied(first, path)
    denied(first, "knowledge/search", {"query": "Only employees can ask"})
    denied(first, "tasks", {"seat_id": seat, "title": "Do not assign", "input": {"request": "Test"}})

    plain, vector = Case("plain"), Case("single", EMBED)
    for sample, override, status in [
        (plain, {"model": "vector"}, 401), (vector, {"model": "writer"}, 401),
        (plain, {"tools": []}, 400), (plain, {"messages": plain.request()["messages"] * 65}, 400),
        (vector, {"input": ["one"] * 65}, 400), (vector, {"dimensions": 16385}, 400),
        (vector, {"input": "A" * 10001}, 429),
    ]:
        expect_error(send(admin.url, other, sample, str(uuid4()), **override), status,
                     {400: "invalid_request_error", 401: "access_denied", 429: "rate_limit_error"}[status])
    check(not model.calls and not views(admin)[0]["requests"], "denial made a reservation")
    interrupted = disconnect(admin, model, service_id, primary["secret"], other)
    config, = admin.call("gateway/services", prefix="")["items"]
    profile, = [b["profile_id"] for b in config["models"] if b["alias"] == "vector"]

    def withdraw_model():
        admin.call(f"access/model/{profile}/revoke", {}, prefix="")
        for client in (first, second):
            aliases(client, [chat])

    def retire():
        admin.call(f"gateway/services/{service_id}", method="DELETE", prefix="")
        for client in (first, second):
            denied(client, "gateway/v1/models")

    evidence = []
    for case, change in [
        (Case("withdraw-model", EMBED, http=401), withdraw_model),
        (Case("withdraw-service", http=401, stream=True), retire),
    ]:
        model.case = case
        request_id = str(uuid4())
        args = admin.url, primary["secret"], case, request_id
        reply = held_call(admin, model, args, other, service_id, change)
        verify_result(case, reply, request_id)
        check(b'"embedding"' not in reply[2], "vector released after revocation")
        for key in (primary["secret"], other):
            expect_error(send(admin.url, key, case, str(uuid4())), 401, "access_denied")
        receipt = lookup(admin, service_id, request_id)
        usage = admin.call("usage?request=" + receipt["call_id"], prefix="")["request"]
        check(usage["status"] == receipt["status"] == "success"
              and usage["cost_nanos"] == receipt["cost_nanos"] == str(case.price_nanos)
              and usage["reserved_micros"] == receipt["reserved_micros"] == CEILING[case.route]
              and (usage["input_tokens"], usage["output_tokens"]) == case.usage(),
              "revocation lost provider settlement")
        evidence.append({"case": case.name, "request_id": request_id, "call_id": receipt["call_id"],
                         "client_http": reply[0], "provider_status": receipt["status"],
                         "cost_nanos": receipt["cost_nanos"], "reserved_micros": receipt["reserved_micros"]})
    today, usage = views(admin)
    check(len(model.calls) == today["requests"] == len(usage["recent"]) == 3
          and today["known_nanos"] == 6000 and today["reserved_micros"] == 26,
          "unexpected dispatch or spend after revocation")
    return {"requests": evidence, "disconnect": interrupted, "service": today, "keys_checked": 2,
            "service_actions_denied": 7, "input_or_binding_denials": 7}


def replica_burst(admin, peer, model):
    """Time a successful loopback burst, then race two replicas for the last slots."""
    service, primary, other = configure(admin, model, requests_per_minute=10)
    clients = [(admin.url, primary["secret"]), (peer.url, other)]
    model.case = Case("plain")
    gates = Barrier(9, timeout=15)

    def submit(i):
        request_id = str(uuid4())
        gates.wait()
        return request_id, send(*clients[i % 2], model.case, request_id)

    accepted, elapsed = [], []
    with ThreadPoolExecutor(max_workers=8) as pool:
        for expected in [8, 2]:
            requests = [pool.submit(submit, i) for i in range(8)]
            start = monotonic()
            gates.wait()
            results = [r.result() for r in requests]
            elapsed.append(monotonic() - start)
            for request_id, reply in results:
                if reply[0] == 200:
                    verify_result(model.case, reply, request_id)
                    accepted.append(request_id)
                else:
                    expect_error(reply, 429, "rate_limit_error")
            check(sum(reply[0] == 200 for _, reply in results) == expected, "shared rolling limit")
    check(sum(elapsed) < 60, "burst outlasted the rolling window")
    expect_error(send(*clients[1], model.case, accepted[0]), 409, "request_reserved")
    today, usage = views(peer)
    check(len(model.calls) == today["requests"] == len(usage["recent"]) == 10
          and today["known_nanos"] == 20000 and today["reserved_micros"] == 100,
          "replicas double-counted calls or charged a denied request")
    calls = {key: lookup(admin, service, key)["call_id"] for key in accepted}
    check(set(calls.values()) == {r["id"] for r in usage["recent"]}, "replica lookup mismatch")
    return {"scope": "synthetic loopback only, not model throughput",
            "replicas": 2, "concurrent_clients": 8, "attempts": 16, "accepted_ids": calls,
            "throttled": 6, "duplicate_http": 409, "service": today,
            "first_wave_seconds": round(elapsed[0], 6), "first_wave_requests_per_second": round(8 / elapsed[0], 2)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--postgres", required=True, help="Disposable local PostgreSQL container")
    transport = parser.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", required=True, type=Path, help="New private output directory")
    parser.add_argument("--browser", help="Also exercise Administration using local Chrome and Playwright")
    args = parser.parse_args()
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with args.binary.open("rb") as binary:
        digest = file_digest(binary, "sha256").hexdigest()
    with database(args, fixture=True) as (env, token), provider() as model:
        api_env = {"DATABASE_URL": env["DATABASE_URL"]}
        with serving(args.binary, api_env) as url:
            replacement, report = exercise(Api(url, token), model)
        with serving(args.binary, api_env) as url:
            for case, record in zip(CASES, report["requests"], strict=True):
                if case.name in ("plain", "cutoff", "revoked"):
                    expect_error(send(url, replacement, case, record["request_id"]), 409, "request_reserved")
            today, usage = views(Api(url, token))
            check(today == report["service"] and len(model.calls) == len(CASES)
                  and {r["id"] for r in usage["recent"]} == {r["call_id"] for r in report["requests"]},
                  "application restart or retry changed the ledger")
            report.update(binary_sha256=digest, replacement_key_after_restart_http=409)
            second = inspect_requests(Api(url, token), replacement, report)
            if args.browser:
                from gateway_desk import inspect_desk
                report["desk"] = inspect_desk(args, url, token, report, second)
            check(len(model.calls) == len(CASES), "inspection sent a model request")
    with database(args, fixture=True) as (env, token), provider() as model:
        with serving(args.binary, {"DATABASE_URL": env["DATABASE_URL"]}) as url:
            report["withdrawals"] = withdrawals(Api(url, token), model)
    with database(args, fixture=True) as (env, token), provider() as model:
        api_env = {"DATABASE_URL": env["DATABASE_URL"]}
        with serving(args.binary, api_env) as first, serving(args.binary, api_env) as peer:
            report["replica_burst"] = replica_burst(Api(first, token), Api(peer, token), model)
    with (args.directory / "gateway.json").open("x") as destination:
        print(json.dumps(report, indent=2), file=destination)
    print("PASS: compiled gateway, loopback responses and restart", report["service"])


if __name__ == "__main__":
    main()
