"""Compare authorized usage details with a normalized, private statement. No network."""

import argparse
from collections import Counter
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import sys
from uuid import UUID


TOKENS = ("input_tokens", "cached_tokens", "output_tokens")
STATEMENT_FIELDS = {"call_id", "profile_id", "started_at", "cost_nanos", *TOKENS}
OPTIONAL_FIELDS = {"overhead_nanos", "rounding_nanos", "reasoning_tokens"}


def require(condition):
    if not condition:
        raise ValueError("invalid or ambiguous usage evidence")


def identifier(value):
    require(isinstance(value, str) and str(UUID(value)) == value and UUID(value).int)
    return value


def nanos(value, *, signed=False):
    require(isinstance(value, str) and re.fullmatch(r"0|-?[1-9][0-9]{0,18}", value))
    require(signed or not value.startswith("-"))
    return int(value)


def day(row):
    instant = datetime.fromisoformat(row["started_at"].replace("Z", "+00:00"))
    require(instant.utcoffset() is not None)
    return instant.astimezone(timezone.utc).date().isoformat()


def units(row):
    inputs, cached, outputs = (row[key] for key in TOKENS)
    reasoning = row.get("reasoning_tokens")
    for count in (inputs, cached, outputs, reasoning):
        require(count is None or type(count) is int and count >= 0)
    require(cached is None or inputs is not None and cached <= inputs)
    require(reasoning is None or outputs is not None and reasoning <= outputs)


def estimate(detail):
    row = detail["request"]
    card = detail["dispatch_rates"]
    require(nanos(card["revision"]) > 0)
    rates = card["rates"]
    regular, discounted, output = (rates[key] for key in
                                   ("input_nanos", "cached_input_nanos", "output_nanos"))
    for rate in (regular, discounted, output):
        require(type(rate) is int and rate >= 0)
    cached = row["cached_tokens"] or 0
    return ((row["input_tokens"] - cached) * regular
            + cached * discounted + row["output_tokens"] * output)


def compare(details, statement):
    require(isinstance(details, list) and isinstance(statement, list) and (details or statement))
    calls, billed, issues = {}, {}, []
    counts, amounts = Counter(), Counter()
    # The same company call can also appear in a team export. Never mix scopes.
    for index, detail in enumerate(details, 1):
        team = detail["team"]
        require(team == details[0]["team"])
        if team is not None:
            identifier(team)
        row = detail["request"]
        call = identifier(row["id"])
        require(call not in calls and day(row) == detail["day"])
        identifier(row["profile_id"])
        units(row)
        require(row["status"] in ("pending", "success", "invalid", "unavailable", "rejected"))
        source = row["cost_source"]
        require(source in (None, "reported", "estimate", "free"))
        require((source is None) == (row["cost_nanos"] is None))
        require(row["status"] != "pending" or source is None)
        price = "pending" if row["status"] == "pending" else source or "unpriced"
        counts[price] += 1
        if source:
            cost = nanos(row["cost_nanos"])
            require(source != "free" or cost == 0)
            amounts[source] += cost
        calls[call] = index, detail

    for index, row in enumerate(statement, 1):
        require(STATEMENT_FIELDS <= row.keys() <= STATEMENT_FIELDS | OPTIONAL_FIELDS)
        identifier(row["profile_id"])
        units(row)
        day(row)
        amounts["billed"] += nanos(row["cost_nanos"])
        amounts["overhead"] += nanos(row.get("overhead_nanos", "0"))
        amounts["rounding"] += nanos(row.get("rounding_nanos", "0"), signed=True)
        if row["call_id"] is None:
            issues.append({"statement": index, "reasons": ["unmapped"]})
            continue
        call = identifier(row["call_id"])
        require(call not in billed)
        billed[call] = index, row

    exact = 0
    for call, (index, detail) in calls.items():
        if call not in billed:
            issues.append({"local": index, "reasons": ["missing_statement"]})
            continue
        line, provider = billed[call]
        row = detail["request"]
        reasons = []
        if day(provider) != detail["day"]:
            reasons.append("utc_day")
        if row["profile_id"] != provider["profile_id"]:
            reasons.append("profile")
        # Older statements lack a reasoning breakdown. When supplied, compare
        # it as a subset of output; it never adds a separate charge.
        fields = TOKENS + ("reasoning_tokens",) if "reasoning_tokens" in provider else TOKENS
        for key in fields:
            if row.get(key) is None or provider[key] is None:
                reasons.append("unknown_" + key)
            elif row[key] != provider[key]:
                reasons.append(key)
        if row["cost_source"] == "estimate":
            if detail.get("dispatch_rates") is None:
                reasons.append("missing_dispatch_rates")
            elif row["input_tokens"] is None or row["output_tokens"] is None:
                reasons.append("unverifiable_estimate")
            elif estimate(detail) != nanos(row["cost_nanos"]):
                reasons.append("rate_card")
        if row["cost_nanos"] is None:
            reasons.append("pending" if row["status"] == "pending" else "unpriced")
        else:
            expected = (nanos(row["cost_nanos"]) + nanos(provider.get("overhead_nanos", "0"))
                        + nanos(provider.get("rounding_nanos", "0"), signed=True))
            if expected != nanos(provider["cost_nanos"]):
                reasons.append("cost")
        if reasons:
            issues.append({"local": index, "statement": line, "reasons": reasons})
        else:
            exact += 1
    for call, (line, _) in billed.items():
        if call not in calls:
            issues.append({"statement": line, "reasons": ["missing_local"]})
    return {
        "local_rows": len(details), "statement_rows": len(statement),
        "matched": exact, "issues": issues, "counts": dict(counts),
        "known_nanos": {key: str(value) for key, value in amounts.items()},
    }


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs))
    return obj


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("details", type=Path)
    parser.add_argument("statement", type=Path)
    args = parser.parse_args()
    try:
        result = compare(*(json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)
                           for path in (args.details, args.statement)))
    except (ValueError, AttributeError, TypeError, KeyError, OverflowError, RecursionError, OSError):
        print("Invalid, inaccessible or ambiguous usage evidence.", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 1 if result["issues"] else 0


if __name__ == "__main__":
    sys.exit(main())
