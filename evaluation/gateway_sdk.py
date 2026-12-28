#!/usr/bin/env python3
"""Exercise a compiled Community gateway using the optional OpenAI Python client."""

import argparse
import base64
from hashlib import file_digest
import json
import os
from pathlib import Path
import struct
from time import monotonic
from uuid import uuid4

from fixture_api import Api, database, serving
from gateway import CEILING, CHAT, EMBED, TEXT, VECTORS, Case, check, configure, lookup, provider, views


def client(origin, secret):
    import httpx
    from openai import OpenAI

    return OpenAI(
        api_key=secret,
        base_url=origin + "/api/v1/gateway/v1",
        max_retries=0,
        timeout=20,
        http_client=httpx.Client(trust_env=False, follow_redirects=False),
    )


def refused(call, status, code):
    from openai import APIStatusError

    try:
        call()
    except APIStatusError as error:
        check(error.status_code == status and error.code == code, f"expected {status} {code}")
        check(not any(s in error.response.text for s in (TEXT, "Private", "internal-", "oeg_")),
              "provider content in SDK error")
    else:
        raise RuntimeError(f"expected HTTP {status}")


def aliases(sdk):
    models = [(m.id, m.operation, m.owned_by) for m in sdk.models.list()]
    check(models == [("vector", "embeddings", "openemployee"), ("writer", "chat", "openemployee")],
          "unexpected SDK model bindings")


def post(sdk, case, key, *, default_encoding=False, **changes):
    params = case.request() | changes
    headers = {"Idempotency-Key": key}
    if case.route == CHAT:
        return sdk.chat.completions.create(**params, extra_headers=headers)
    if default_encoding:
        # The SDK requests base64 itself and converts it to floats on delivery.
        params.pop("encoding_format")
    return sdk.embeddings.create(**params, extra_headers=headers)


def verify(case, response, key, *, default_encoding):
    if case.stream:
        with response:
            frames = list(response)
        check(len(frames) == 4 and all(
            f.id == "chatcmpl-" + key and f.model == "writer" and f.object == "chat.completion.chunk"
            for f in frames
        ), "wrong SDK stream identity")
        check([len(f.choices) for f in frames] == [1, 1, 1, 0]
              and frames[0].choices[0].delta.role == "assistant"
              and frames[1].choices[0].delta.content == TEXT
              and frames[2].choices[0].finish_reason == "stop"
              and all(f.usage is None for f in frames[:-1]), "wrong SDK stream sequence")
        response = frames[-1]
    elif case.route == CHAT:
        choice, = response.choices
        check(response.model == "writer" and response.id == "chatcmpl-" + key
              and choice.message.role == "assistant" and choice.message.content == TEXT
              and choice.finish_reason == "stop", "wrong SDK chat response")
    else:
        expected = VECTORS if case.name == "batch" else VECTORS[:1]
        check(response.model == "vector" and len(response.data) == len(expected), "wrong SDK vector count")
        for index, record in enumerate(response.data):
            result = record.embedding
            if case.name == "batch" and not default_encoding:
                result = list(struct.unpack("<ff", base64.b64decode(result, validate=True)))
            check(record.index == index and result == expected[index], "wrong SDK vector order or content")
    incoming, outgoing = case.usage()
    check(response.usage.prompt_tokens == incoming and response.usage.total_tokens == incoming + outgoing
          and (case.route != CHAT or response.usage.completion_tokens == outgoing),
          "SDK counts disagree with provider")
    if case.route == CHAT:
        expected = {"prompt_tokens": incoming, "completion_tokens": outgoing, "total_tokens": incoming + outgoing}
        if case.cached is not None:
            expected["prompt_tokens_details"] = {"cached_tokens": case.cached}
        if case.reasoning is not None:
            expected["completion_tokens_details"] = {"reasoning_tokens": case.reasoning}
        check(response.usage.model_dump(exclude_unset=True) == expected,
              "SDK usage lost measured details or exposed provider metadata")


def inspect(admin, service, case, key, reserved):
    row = lookup(admin, service, key)
    incoming, outgoing = case.usage()
    expected = {
        "service_id": service, "request_id": key, "alias": case.request()["model"],
        "input_tokens": incoming, "output_tokens": outgoing,
        "status": "invalid" if case.http == 502 else "success",
        "cost_nanos": str(case.price_nanos), "cost_source": "reported",
        "reserved_micros": CEILING[case.route], "reserved_tokens": max(incoming + outgoing, reserved),
    }
    check({k: row[k] for k in expected} == expected and set(row) == set(expected) | {"call_id", "reserved_at"},
          "request lookup disagrees with provider or contains unexpected fields")
    return expected | {"call_id": row["call_id"], "cached_tokens": case.cached, "reasoning_tokens": case.reasoning}


def reconcile(admin, rows, model):
    service, usage = views(admin)
    calls = {r["id"]: r for r in usage["recent"]}
    check(len(calls) == len(model.calls) == len(rows) == len({r["call_id"] for r in rows}),
          "unexpected attempt count")
    for record in rows:
        call = calls[record["call_id"]]
        for key in ("status", "input_tokens", "output_tokens", "cost_nanos", "reserved_micros",
                    "cached_tokens", "reasoning_tokens"):
            check(call[key] == record[key], "company and request records disagree: " + key)
    totals = {k: sum(row[k] for row in rows) for k in
              ("input_tokens", "output_tokens", "reserved_micros", "reserved_tokens")}
    totals.update(requests=len(rows), unpriced=0, known_nanos=sum(int(r["cost_nanos"]) for r in rows))
    check(service == totals, "gateway service totals disagree")
    bucket, = [row for row in usage["series"] if row["dimension"] == "total"]
    check(bucket["calls"] == bucket["metered"] == len(rows)
          and bucket["failed"] == sum(r["status"] == "invalid" for r in rows)
          and bucket["reported_nanos"] == totals["known_nanos"]
          and usage["budget"]["processing_reservations"] == totals["reserved_micros"],
          "company totals disagree")
    return service


def exercise(args, env, token, model):
    api_env = {"DATABASE_URL": env["DATABASE_URL"]}
    plain = Case("plain", cached=3, reasoning=2)
    cases = [
        ("chat", plain),
        ("buffered", Case("buffered", stream=True, cached=0, reasoning=1)),
        ("early-close", Case("early-close", stream=True, cached=1)),
        ("no-details", Case("no-details")),
        ("default", Case("batch", EMBED)),
        ("float", Case("single", EMBED, price_nanos=0)),
        ("base64", Case("batch", EMBED)),
        ("refusal", Case("refused", http=502)),
        ("error", Case("error-with-vector", EMBED, http=502)),
    ]
    model.release.set()
    rows = []
    with serving(args.binary, api_env) as url:
        admin = Api(url, token)
        check(admin.call("local/activity", prefix="")["mode"] == "fixture", "fixture required")
        service, primary, replacement = configure(admin, model, requests_per_minute=len(cases))
        with client(url, primary["secret"]) as sdk, client(url, replacement) as other:
            aliases(sdk)
            refused(lambda: post(sdk, plain, str(uuid4()), max_tokens=17), 400, "invalid_request_error")
            refused(lambda: post(sdk, plain, str(uuid4()), model="vector"), 401, "access_denied")
            check(not model.calls and views(admin)[0]["requests"] == 0, "declined request was charged")
            start = monotonic()
            for label, case in cases:
                model.case = case
                key = str(uuid4())
                if case.http == 502:
                    refused(lambda: post(sdk, case, key), 502, "provider_error")
                elif label == "early-close":
                    with post(sdk, case, key) as stream:
                        first = next(stream)
                        check(first.id == "chatcmpl-" + key and first.choices[0].delta.role == "assistant"
                              and first.usage is None, "expected a role event before usage")
                    refused(lambda: post(other, case, key), 409, "request_reserved")
                else:
                    default = label == "default"
                    verify(case, post(sdk, case, key, default_encoding=default), key, default_encoding=default)
                check(len(model.calls) == len(rows) + 1 and model.calls[-1][0] == case.name,
                      "SDK request repeated or sent to the wrong operation")
                rows.append(inspect(admin, service, case, key, model.calls[-1][1]) | {"case": label})
            check(monotonic() - start < 60, "rolling limit elapsed; rerun on a quieter host")
            refused(lambda: post(other, plain, str(uuid4())), 429, "rate_limit_error")
            admin.call(f"gateway/services/{service}/keys/" + primary["id"], method="DELETE", prefix="")
            refused(sdk.models.list, 401, "access_denied")
            aliases(other)
            refused(lambda: post(other, plain, rows[0]["request_id"]), 409, "request_reserved")
            totals = reconcile(admin, rows, model)

    with serving(args.binary, api_env) as url, client(url, replacement) as other:
        admin = Api(url, token)
        aliases(other)
        for row, (label, case), (_, reserved) in zip(rows, cases, model.calls, strict=True):
            key = row["request_id"]
            refused(lambda: post(other, case, key, default_encoding=label == "default"), 409, "request_reserved")
            check(inspect(admin, service, case, key, reserved) | {"case": label} == row,
                  "restart changed the request ledger")
        check(reconcile(admin, rows, model) == totals, "restart changed spend")
    return {"requests": rows, "service": totals, "provider_attempts": len(model.calls),
            "restart_conflicts": len(rows), "revoked_http": 401, "throttle_http": 429}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--postgres", required=True, help="Disposable local PostgreSQL container")
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--port", type=int)
    where.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", required=True, type=Path)
    args = parser.parse_args()
    if args.directory.resolve().is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("use a new private directory outside the checkout")
    # Do not inherit client headers, routing, logging or credentials from a developer shell.
    for name in tuple(os.environ):
        if name.startswith(("OPENAI_", "AZURE_OPENAI_")):
            del os.environ[name]
    import httpx
    import openai

    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with args.binary.open("rb") as binary:
        digest = file_digest(binary, "sha256").hexdigest()
    with database(args, fixture=True) as (env, token), provider() as model:
        result = exercise(args, env, token, model)
    result.update(binary_sha256=digest, openai=openai.__version__, httpx=httpx.__version__,
                  scope="SDK and synthetic loopback HTTP; no live inference or billing")
    with (args.directory / "gateway-sdk.json").open("x") as output:
        print(json.dumps(result, indent=2), file=output)
    print("PASS: OpenAI Python SDK", result["openai"], result["service"])


if __name__ == "__main__":
    main()
