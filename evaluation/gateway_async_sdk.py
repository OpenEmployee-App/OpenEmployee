#!/usr/bin/env python3
"""Exercise two independent async SDK clients on the compiled loopback gateway."""

import argparse
import asyncio
from contextlib import AsyncExitStack
from hashlib import file_digest
import json
import os
from pathlib import Path
from time import monotonic
from urllib.parse import urlencode
from uuid import uuid4

from fixture_api import Api, database, serving
from gateway import CEILING, EMBED, TEXT, VECTORS, Case, check, configure, lookup, provider


def client(origin, secret):
    from openai import AsyncOpenAI
    import httpx

    return AsyncOpenAI(
        api_key=secret, base_url=origin + "/api/v1/gateway/v1", max_retries=0, timeout=30,
        http_client=httpx.AsyncClient(trust_env=False, follow_redirects=False),
    )


def second_client(admin):
    source, = admin.call("gateway/services", prefix="")["items"]
    model, = [row for row in source["models"] if row["operation"] == "embeddings"]
    expiry = source["expires_at"]
    service = admin.call("gateway/services", {
        "label": "Search index", "expires_at": expiry, "requests_per_minute": 10,
        "daily_ceiling": 1000, "daily_tokens": 10000, "max_output_tokens": 16,
        "models": [dict(model, alias="catalog")],
    }, prefix="")["id"]
    key = admin.call(f"gateway/services/{service}/keys", {"expires_at": expiry}, prefix="")
    return service, key["secret"]


def headers(request_id):
    return {"Idempotency-Key": request_id}


async def streamed_chat(sdk, request_id):
    body = Case("buffered", stream=True).request()
    body.pop("stream")
    body["messages"][-1]["content"] = [
        {"type": "text", "text": "Check "},
        {"type": "text", "text": "\u00e9 and \u6771."},
    ]
    pieces = []
    async with sdk.chat.completions.stream(**body, extra_headers=headers(request_id)) as stream:
        async for event in stream:
            if event.type == "content.delta":
                pieces.append(event.delta)
        final = await stream.get_final_completion()
    choice, = final.choices
    check("".join(pieces) == TEXT == choice.message.content and choice.finish_reason == "stop"
          and final.id == "chatcmpl-" + request_id and final.model == "writer"
          and final.usage.total_tokens == 10 and final.usage.prompt_tokens_details.cached_tokens == 2
          and final.usage.completion_tokens_details.reasoning_tokens == 0,
          "stream helper lost text, identity, finish or measured usage")


async def embed(sdk, request_id, alias="vector", *, batch=False, explicit_float=False):
    args = Case("batch" if batch else "single", EMBED).request()
    args["model"] = alias
    if explicit_float:
        args["encoding_format"] = "float"
    else:
        args.pop("encoding_format")
    async with sdk.embeddings.with_streaming_response.create(**args, extra_headers=headers(request_id)) as raw:
        check("no-store" in raw.headers.get("cache-control", "") and "x-litellm-response-cost" not in raw.headers,
              "SDK exposed upstream price or cached a response")
        result = await raw.parse()
    check(result.model == alias and result.object == "list" and result.usage.total_tokens == (260 if batch else 5),
          "embedding alias or token count changed")
    expected = VECTORS if batch else VECTORS[:1]
    check([(row.index, row.embedding) for row in result.data] == list(enumerate(expected)),
          "SDK embedding order or decoding mismatch")


async def refused(call, status, code):
    from openai import APIStatusError

    try:
        await call
    except APIStatusError as error:
        check(error.status_code == status and error.code == code, f"expected {status} {code}")
        check(not any(marker in error.response.text for marker in ["oeg_", TEXT, "internal-", "Private", "embedding"]),
              "refusal exposed private content")
    else:
        raise RuntimeError(f"expected HTTP {status}")


def activity(admin, **selection):
    return admin.call("activity?" + urlencode(selection), prefix="gateway/")


def reconcile(admin, expected, provider):
    check(len(provider.calls) == len(expected), "wrong provider attempt count")
    calls, receipts = set(), {}
    for (service, key, alias, case), (name, reserved) in zip(expected, provider.calls, strict=True):
        row = lookup(admin, service, key)
        incoming, outgoing = case.usage()
        price = None if case.price_nanos is None else str(case.price_nanos)
        check(name == case.name and row["service_id"] == service and row["request_id"] == key
              and row["call_id"] and row["call_id"] not in calls and row["alias"] == alias
              and row["status"] == ("invalid" if case.http == 502 else "success")
              and row["cost_nanos"] == price and row["cost_source"] == ("reported" if price is not None else None)
              and row["reserved_micros"] == CEILING[case.route]
              and row["reserved_tokens"] == max(reserved, incoming + outgoing)
              and (row["input_tokens"], row["output_tokens"]) == (incoming, outgoing),
              "client lookup or reservation attributed to the wrong call")
        calls.add(row["call_id"])
        receipts[service, key] = row

    overview = activity(admin)
    check(len(overview["groups"]) == 2 and overview["total"]["requests"] == len(expected),
          "application usage omitted or duplicated a client")
    daily = {row["id"]: row["today"] for row in admin.call("gateway/services", prefix="")["items"]}
    ledger = admin.call("usage?purpose=gateway", prefix="")
    by_id = {row["id"]: row for row in ledger["recent"]}
    check(calls == by_id.keys() and len(by_id) == len(ledger["recent"]),
          "company requests disagree with client lookups")
    for service, key, _, case in expected:
        row = by_id[receipts[service, key]["call_id"]]
        check((row["cached_tokens"], row["reasoning_tokens"]) == (case.cached, case.reasoning),
              "company token details disagree with the provider")
    total, = [row for row in ledger["series"] if row["dimension"] == "total"]
    check(total["calls"] == total["metered"] == len(expected) and total["failed"] == total["unpriced"] == 1
          and total["input_tokens"] == 546 and total["output_tokens"] == 4
          and total["reported_nanos"] == 22713 and ledger["budget"]["processing_reservations"] == 46,
          "company ledger does not agree with the seven synthetic attempts")
    groups = {}
    for service, today in daily.items():
        report = activity(admin, service=service)
        local = [case for client_id, _, _, case in expected if client_id == service]
        records = [receipt for (sid, _), receipt in receipts.items() if sid == service]
        check({row["call_id"] for row in report["recent"]} == {row["call_id"] for row in records},
              "history included another application's calls")
        check(today["requests"] == len(local) and today["reserved_tokens"] == sum(r["reserved_tokens"] for r in records)
              and today["reserved_micros"] == sum(CEILING[c.route] for c in local)
              and today["known_nanos"] == sum(c.price_nanos or 0 for c in local)
              and today["unpriced"] == sum(c.price_nanos is None for c in local)
              and today["input_tokens"] == sum(c.usage()[0] for c in local)
              and today["output_tokens"] == sum(c.usage()[1] for c in local), "service accounting mismatch")
        for group in report["groups"]:
            alias = group["alias"]
            matches = [case for sid, _, name, case in expected if (sid, name) == (service, alias)]
            check(group["requests"] == group["dispatched"] == len(matches)
                  and group["tokens"] == str(sum(sum(c.usage()) for c in matches))
                  and group["failed"] == sum(c.http == 502 for c in matches)
                  and group["unpriced"] == sum(c.price_nanos is None for c in matches)
                  and group["known_nanos"] == str(sum(c.price_nanos or 0 for c in matches)),
                  "application alias received another application's usage")
            groups[alias] = {k: group[k] for k in ("requests", "tokens", "known_nanos", "failed", "unpriced", "state")}
    check(set(groups) == {"writer", "vector", "catalog"} and groups["catalog"]["state"] == "revoked",
          "retired application or alias missing from activity")
    return groups, receipts


async def exercise(binary, env, token, model):
    from openai import ConflictError

    api_env = {"DATABASE_URL": env["DATABASE_URL"]}
    expected = []
    with serving(binary, api_env) as first, serving(binary, api_env) as second:
        admin = Api(first, token)
        check(admin.call("local/activity", prefix="")["mode"] == "fixture", "fixture session required")
        service, primary, replacement = configure(admin, model)
        other, other_key = second_client(admin)
        async with AsyncExitStack() as stack:
            a = await stack.enter_async_context(client(first, primary["secret"]))
            rotated = await stack.enter_async_context(client(second, replacement))
            b = await stack.enter_async_context(client(second, other_key))
            check([row.id async for row in b.models.list()] == ["catalog"], "unbound model listed")
            for parts in [[], [{"type": "text", "text": "hello", "metadata": "unsupported"}],
                          [{"type": "image_url", "image_url": {"url": "unused"}}]]:
                await refused(a.chat.completions.create(model="writer", messages=[{"role": "user", "content": parts}],
                              extra_headers=headers(str(uuid4()))), 400, "invalid_request_error")
            await refused(embed(b, str(uuid4())), 401, "access_denied")
            check(not model.calls and not activity(admin)["total"]["requests"], "refusal reserved an attempt")

            model.case = Case("buffered", stream=True, cached=2, reasoning=0)
            key = str(uuid4())
            task = asyncio.create_task(streamed_chat(a, key))
            try:
                check(await asyncio.to_thread(model.waiting.wait, 12), "provider did not start multipart chat")
                check(not task.done() and lookup(admin, service, key)["status"] == "pending", "unsettled chat released")
                await refused(embed(rotated, key), 409, "request_reserved")
            finally:
                model.release.set()
            await task
            expected.append((service, key, "writer", model.case))

            # The same UUID belongs to different services, even with an identical
            # backing profile. Each receives its own alias, receipt and price.
            model.case = Case("batch", EMBED, 3001)
            shared = str(uuid4())
            await asyncio.gather(embed(a, shared, batch=True),
                                 embed(b, shared, "catalog", batch=True, explicit_float=True))
            expected += [(service, shared, "vector", model.case), (other, shared, "catalog", model.case)]
            check(lookup(admin, service, shared)["call_id"] != lookup(admin, other, shared)["call_id"],
                  "independent apps shared one receipt")

            model.case = Case("single", EMBED, 0)
            collision = str(uuid4())
            attempts = await asyncio.gather(embed(a, collision), embed(rotated, collision), return_exceptions=True)
            check(attempts.count(None) == 1 and any(isinstance(e, ConflictError) and e.code == "request_reserved"
                                                    for e in attempts), "same-service collision did not stop one caller")
            expected.append((service, collision, "vector", model.case))
            model.case = Case("wrong-dimensions", EMBED, 3700, http=502)
            invalid = str(uuid4())
            await refused(embed(b, invalid, "catalog"), 502, "provider_error")
            expected.append((other, invalid, "catalog", model.case))

            # Withdraw or disconnect only after provider dispatch. Settlement
            # survives both; neither result is delivered to the application.
            for name, sdk, sid, alias, price in [("withdraw-model", a, service, "vector", None),
                                                 ("withdraw-service", b, other, "catalog", 11011)]:
                model.case = Case(name, EMBED, price)
                model.waiting.clear()
                model.release.clear()
                key = str(uuid4())
                task = asyncio.create_task(embed(sdk, key, alias))
                try:
                    check(await asyncio.to_thread(model.waiting.wait, 12), "held embedding did not start")
                    row = lookup(admin, sid, key)
                    check(not task.done() and row["status"] == "pending", "early vector release")
                    if sid == service:
                        task.cancel()
                        await asyncio.gather(task, return_exceptions=True)
                        check(task.cancelled(), "SDK did not cancel the request")
                        await refused(embed(rotated, key), 409, "request_reserved")
                    else:
                        admin.call("gateway/services/" + sid, method="DELETE", prefix="")
                finally:
                    model.release.set()
                if sid == other:
                    await refused(task, 401, "access_denied")
                deadline = monotonic() + 10
                while (receipt := lookup(admin, sid, key))["status"] == "pending":
                    check(monotonic() < deadline, "disconnected request did not settle")
                    await asyncio.sleep(0.05)
                check(receipt["call_id"] == row["call_id"] and receipt["status"] == "success",
                      "held request lost its original receipt")
                expected.append((sid, key, alias, model.case))
            groups, receipts = reconcile(admin, expected, model)

    with serving(binary, api_env) as origin:
        admin = Api(origin, token)
        async with client(origin, replacement) as valid, client(origin, other_key) as retired:
            for sid, key, alias, _ in expected:
                if sid == service:
                    await refused(embed(valid, key), 409, "request_reserved")
                else:
                    await refused(embed(retired, key, alias), 401, "access_denied")
            check(reconcile(admin, expected, model) == (groups, receipts), "receipts changed after restart")
    return {"provider_attempts": len(model.calls), "services": 2, "replicas": 2,
            "restart_refusals": len(expected), "aliases": groups}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--postgres", required=True)
    transport = parser.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", type=Path, required=True)
    args = parser.parse_args()
    if args.directory.resolve().is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("Use a new private directory outside the checkout.")
    for name in tuple(os.environ):
        if name.startswith(("OPENAI_", "AZURE_OPENAI_")):
            del os.environ[name]
    import openai
    import httpx

    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with args.binary.open("rb") as binary:
        digest = file_digest(binary, "sha256").hexdigest()
    with database(args, fixture=True) as (env, token), provider() as model:
        result = asyncio.run(exercise(args.binary, env, token, model))
    result.update(binary_sha256=digest, openai=openai.__version__, httpx=httpx.__version__,
                  scope="Synthetic local SDK calls only; no live model or provider statement")
    with (args.directory / "gateway-async.json").open("x") as out:
        print(json.dumps(result, indent=2), file=out)
    print("PASS: asynchronous SDK, two services, restart and alias accounting", result["aliases"])


if __name__ == "__main__":
    main()
