"""Independent diagnostics for calculation API proofs. No corpus or model access."""

from __future__ import annotations

from collections import Counter
from dataclasses import dataclass
from fractions import Fraction
import operator
import re


class InvalidFormula(ValueError):
    pass


class UnavailableOperand(ValueError):
    pass


def percentage_change(end, start):
    if start <= 0:
        raise InvalidFormula("nonpositive percentage base")
    return 100 * (end / start - 1)


CONSTANTS = {
    "one": 1,
    "two": 2,
    "three": 3,
    "four": 4,
    "hundred": 100,
    "thousand": 1000,
    "million": 1_000_000,
    "billion": 1_000_000_000,
}
BINARY = {
    "add": operator.add,
    "subtract": operator.sub,
    "multiply": operator.mul,
    "divide": operator.truediv,
    "percentage_change": percentage_change,
    "greater": operator.gt,
    "equal": operator.eq,
}
AGGREGATES = {
    "sum": sum,
    "minimum": min,
    "maximum": max,
    "count": lambda a: Fraction(len(a)),
    "average": lambda a: sum(a) / len(a),
}


def amount(raw):
    """Parse the complete authored spelling. Never guess a decimal locale."""
    if not isinstance(raw, str) or not 1 <= len(raw.encode()) <= 96:
        raise UnavailableOperand("unusable amount")
    accounting = raw.startswith("(") and raw.endswith(")")
    body = raw[1:-1] if accounting else raw.removeprefix("+").removeprefix("-")
    if not body.isascii():
        if not re.fullmatch(
            r"\$?(?:[\u0660-\u0669]+(?:[\u066b\u066c][\u0660-\u0669]+)*"
            r"|[\u06f0-\u06f9]+(?:[\u066b\u066c][\u06f0-\u06f9]+)*)[%\u066a]?",
            body,
        ):
            raise UnavailableOperand("mixed or missing numeral convention")
        body = "".join(str(int(c)) if c.isdecimal() else c for c in body)
        body = body.translate(str.maketrans("\u066b\u066c\u066a", ".,%"))
    if (
        raw.startswith("+-")
        or body.startswith("$")
        and body.endswith("%")
        or not re.fullmatch(
            r"\$?(?:(?:[1-9][0-9]{0,2}(?:,[0-9]{3})+|0|[1-9][0-9]*)"
            r"(?:\.[0-9]+)?|\.[0-9]+)%?",
            body,
        )
    ):
        raise UnavailableOperand("ambiguous or incomplete amount")
    value = Fraction(body.removeprefix("$").removesuffix("%").replace(",", ""))
    sign = -1 if accounting or raw.startswith("-") else 1
    return sign * value / (100 if body.endswith("%") else 1)


def display(value, places):
    # round(Fraction) uses nearest, ties to even, without a float conversion.
    scaled = round(value * 10**places)
    digits = str(abs(scaled)).zfill(places + 1)
    if places:
        digits = digits[:-places] + "." + digits[-places:]
    return ("-" if scaled < 0 else "") + digits


def execute(formula, inputs):
    """Recompute each step; validate both reference safety and use of the whole plan."""
    if not isinstance(formula, dict) or set(formula) != {"steps", "places"}:
        raise InvalidFormula("formula shape")
    steps, places = formula["steps"], formula["places"]
    if (
        type(places) is not int
        or not 0 <= places <= 18
        or not isinstance(steps, list)
        or not 1 <= len(steps) <= 64
        or not 1 <= len(inputs) <= 128
    ):
        raise InvalidFormula("formula limits")
    values, used_inputs, used_steps = [], set(), set()
    for index, step in enumerate(steps):
        if not isinstance(step, dict) or set(step) != {"operator", "arguments"}:
            raise InvalidFormula("step shape")
        op, arguments = step["operator"], step["arguments"]
        if (
            not isinstance(op, str)
            or not isinstance(arguments, list)
            or not 1 <= len(arguments) <= 128
            or not (op in AGGREGATES or op in BINARY and len(arguments) == 2)
            or op in {"greater", "equal", "percentage_change"}
            and index != len(steps) - 1
        ):
            raise InvalidFormula("operator or arity")
        args, positions = [], set()
        constant_only = True
        for ref in arguments:
            if not isinstance(ref, dict) or len(ref) != 1:
                raise InvalidFormula("operand shape")
            kind, slot = next(iter(ref.items()))
            if op in AGGREGATES and kind != "input":
                raise InvalidFormula("aggregate requires source values")
            if kind == "input" and type(slot) is int and 0 <= slot < len(inputs):
                if op in AGGREGATES and slot in positions:
                    raise InvalidFormula("repeated aggregate operand")
                positions.add(slot)
                used_inputs.add(slot)
                args.append(inputs[slot])
            elif kind == "step" and type(slot) is int and 0 <= slot < index:
                used_steps.add(slot)
                args.append(values[slot])
            elif kind == "constant" and isinstance(slot, str) and slot in CONSTANTS:
                if op == "percentage_change":
                    raise InvalidFormula("percentage operand cannot be a constant")
                args.append(Fraction(CONSTANTS[slot]))
                continue
            else:
                raise InvalidFormula("unknown reference")
            constant_only = False
        if constant_only:
            raise InvalidFormula("constant-only step")
        try:
            value = AGGREGATES[op](args) if op in AGGREGATES else BINARY[op](*args)
        except ZeroDivisionError as exc:
            raise InvalidFormula("division by zero") from exc
        if max(value.numerator.bit_length(), value.denominator.bit_length()) > 4096:
            raise InvalidFormula("magnitude")
        values.append(value)
    if len(used_inputs) != len(inputs) or len(used_steps) != len(steps) - 1:
        raise InvalidFormula("unused data")
    return values


@dataclass(frozen=True)
class Fact:
    raw: str
    measure: str
    unit: str
    currency: str
    scale: str
    period: str
    source: str


@dataclass(frozen=True)
class Expectation:
    """Named arguments are authored independently of the API's numbered inputs."""

    steps: tuple
    exact: str | bool
    places: int


@dataclass(frozen=True)
class Decline:
    missing: str


def check_reference(facts, expected):
    """Recompute the hand-authored answer using named facts, never the observed program."""
    if isinstance(expected, Decline):
        if not expected.missing.strip():
            raise ValueError("missing refusal rationale")
        return None
    values = {key: amount(fact.raw) for key, fact in facts.items()}
    values.update({name: Fraction(n) for name, n in CONSTANTS.items()})
    for index, (op, *names) in enumerate(expected.steps):
        args = [values[name] for name in names]
        values[f"#{index}"] = (
            AGGREGATES[op](args) if op in AGGREGATES else BINARY[op](*args)
        )
    result = values[f"#{len(expected.steps) - 1}"]
    independent = (
        expected.exact if type(expected.exact) is bool else Fraction(expected.exact)
    )
    if type(result) is not type(independent) or result != independent:
        raise ValueError("reference formula disagrees with independent answer")
    return result


@dataclass(frozen=True)
class Occurrence:
    fact: str
    passage: dict
    cell: str | None = None
    column: dict | None = None


def whole_spelling(excerpt, offset, raw):
    """A byte prefix alone cannot distinguish 7.25 from 7.250, 7.25% or 7.25/10."""
    text, token = excerpt.encode(), raw.encode()
    if not text.startswith(token, offset):
        return False
    before = text[:offset].decode()
    after = text[offset + len(token) :].decode()
    edge = r"""[\s\[\]{};=|"']"""
    if before and not re.search(rf"(?:{edge}|:)\Z", before):
        return False
    if not re.match(rf"[.,]?(?:{edge}|\Z)", after):
        return False
    gap = r"[^\S\t\r\n]*"
    mark = r"[:.,'\u2019]"
    money = r"(?:[A-Z]{3}|[A-Z]{0,2}[$\u00a2-\u00a5\u20a0-\u20cf])"
    return not (
        re.search(rf"\d{gap}{mark}{gap}\Z", before)
        or re.match(rf"{gap}{mark}{gap}\d", after)
        or re.search(rf"[-+\u2212(]{gap}(?:{money}{gap})*\Z", before)
        or re.match(rf"{gap}[%\u066a\u2030]", after)
    )


def inputs_for(review, facts, positions):
    """Resolve references using independent locations, not the proof's claimed labels."""
    refs = review["specification"]["inputs"]
    evidence = review["evidence"]
    if not isinstance(refs, list) or not 1 <= len(refs) <= 128:
        raise InvalidFormula("invalid input list")
    if not isinstance(evidence, list) or len(evidence) != len(refs):
        raise UnavailableOperand("incomplete evidence")
    names, support, columns = [], {}, {}
    for i, (ref, item) in enumerate(zip(refs, evidence)):
        if (
            not isinstance(ref, dict)
            or set(ref) != {"citation_id", "offset"}
            or type(ref["offset"]) is not int
            or ref["offset"] < 0
            or not isinstance(ref["citation_id"], str)
        ):
            raise InvalidFormula("invalid source reference")
        location = positions.get((ref["citation_id"], ref["offset"]))
        if location is None:
            raise UnavailableOperand("unknown source occurrence")
        name = location.fact
        if name in names:
            raise InvalidFormula("duplicate source occurrence")
        names.append(name)
        raw = facts[name].raw
        parsed = amount(raw)
        original = location.passage
        if location.column is not None:
            columns[str(i)] = location.column
        token = {
            "raw": raw,
            "offset": ref["offset"],
            "numerator": str(parsed.numerator),
            "denominator": str(parsed.denominator),
        }
        support[name] = (
            item["passage"] == original
            and original["citation_id"] == ref["citation_id"]
            and whole_spelling(original["excerpt"], ref["offset"], raw)
            and type(item["number"]["offset"]) is int
            and item["number"] == token
            and review.get("cells", {}).get(str(i)) == location.cell
            and review.get("columns", {}).get(str(i)) == location.column
        )
    expected_rows = sorted({value["citation_id"] for value in columns.values()})
    if (
        sorted(review["specification"].get("column_rows", [])) != expected_rows
        or review.get("columns", {}).keys() != columns.keys()
    ):
        raise UnavailableOperand("incorrect first-row context")
    return names, support


def compare_inputs(required, selected, support, facts):
    # The API numbers inputs by first reference. Reordering a commutative
    # expression must not turn a correct occurrence into the wrong source.
    unmatched = [n for n in selected if n not in required]
    pairs = []
    for wanted in required:
        actual = (
            wanted if wanted in selected else unmatched.pop(0) if unmatched else None
        )
        pairs.append((wanted, actual))
    pairs.extend((None, extra) for extra in unmatched)
    checks = []
    for wanted, actual in pairs:
        match = {
            "expected": wanted,
            "selected": actual,
            "occurrence": wanted == actual,
            "support": support.get(actual, False),
        }
        if wanted is not None and actual is not None:
            left, right = facts[wanted], facts[actual]
            for field in ("measure", "unit", "currency", "scale", "period", "source"):
                match[field] = getattr(left, field) == getattr(right, field)
            match["sign"] = (amount(left.raw) < 0) == (amount(right.raw) < 0)
        checks.append(match)
    return checks


def operation_checks(expected, formula, names):
    observed = []
    for step in formula["steps"]:
        operands = []
        for ref in step["arguments"]:
            if "input" in ref:
                operands.append(names[ref["input"]])
            elif "step" in ref:
                operands.append(f"#{ref['step']}")
            else:
                operands.append(ref["constant"])
        observed.append((step["operator"], *operands))

    def normalize(step):
        op, *args = step
        if op in AGGREGATES or op in {"add", "multiply", "equal"}:
            args.sort()
        return op, args

    def factors(steps):
        return [
            (i, value)
            for i, step in enumerate(steps)
            for value in step[1:]
            if value in CONSTANTS
        ]

    return {
        "operations": [s[0] for s in observed] == [s[0] for s in expected.steps],
        "conversion_factors": factors(observed) == factors(expected.steps),
        "formula": [normalize(s) for s in observed]
        == [normalize(s) for s in expected.steps],
    }


def verify_steps(actual, computed, places):
    if not isinstance(actual, list) or len(actual) != len(computed):
        return False, False
    arithmetic, rounding = True, True
    for proof, value in zip(actual, computed):
        if not isinstance(proof, dict):
            return False, False
        if type(value) is bool:
            arithmetic &= proof.get("type") == "boolean" and proof.get("value") is value
        else:
            arithmetic &= (
                proof.get("type") == "decimal"
                and proof.get("numerator") == str(value.numerator)
                and proof.get("denominator") == str(value.denominator)
            )
            rounding &= proof.get("display") == display(value, places)
    return arithmetic, rounding


def diagnose(expected, facts, positions, observation, *, origin):
    if origin not in {"supplied", "scripted", "independent"}:
        raise ValueError("unknown provenance")
    return {"origin": origin, **_diagnose(expected, facts, positions, observation)}


def _diagnose(expected, facts, positions, observation):
    """Only an explicit no-answer response can count as a decline."""
    reference = check_reference(facts, expected)
    status = observation["status"]
    if status in {
        "invalid_formula",
        "unavailable_operand",
        "processing_error",
        "missing",
    }:
        row = {"outcome": status}
        if type(observation.get("http")) is int:
            row["http"] = observation["http"]
        return row
    if status == "declined":
        response = observation.get("response")
        if (
            set(observation) != {"status", "response"}
            or not isinstance(response, dict)
            or set(response) != {"insufficient"}
            or response["insufficient"] is not True
        ):
            return {"outcome": "invalid_formula"}
        if isinstance(expected, Decline):
            return {"outcome": "justified_decline", "reason": expected.missing}
        return {"outcome": "false_decline"}
    if status != "calculated":
        raise ValueError("unknown observation status")
    if "reopened" not in observation:
        return {"outcome": "missing"}
    if observation["reopened"] is None:
        return {"outcome": "unavailable_operand"}
    try:
        review, proof = observation["review"], observation["proof"]
        formula = review["specification"]["formula"]
        names, support = inputs_for(review, facts, positions)
        values = execute(formula, [amount(facts[name].raw) for name in names])
        arithmetic, rounding = verify_steps(proof["steps"], values, formula["places"])
        preview = review["preview_steps"]
        unchanged = {k: v for k, v in review.items() if k != "preview_steps"}
        current = proof == observation["reopened"] and proof["review"] == unchanged
    except UnavailableOperand:
        return {"outcome": "unavailable_operand"}
    except InvalidFormula:
        return {"outcome": "invalid_formula"}
    except (IndexError, KeyError, TypeError, AttributeError):
        return {"outcome": "malformed_proof"}
    checks = {
        "support": all(support.values()),
        "reopened": current,
        "execution": arithmetic,
        "rounding": rounding,
        "preview": preview == proof["steps"],
    }
    if isinstance(expected, Decline):
        return {
            "outcome": "unsupported_answer",
            "reason": expected.missing,
            "checks": checks,
        }
    required = list(
        dict.fromkeys(x for _, *args in expected.steps for x in args if x in facts)
    )
    inputs = compare_inputs(required, names, support, facts)
    checks.update(operation_checks(expected, formula, names))
    checks.update(
        {
            "selection": set(required) == set(names),
            "places": formula["places"] == expected.places,
            "result": verify_steps(proof["steps"][-1:], [reference], expected.places)[
                0
            ],
        }
    )
    return {
        "outcome": "correct" if all(checks.values()) else "wrong",
        "inputs": inputs,
        "checks": checks,
    }


def summarize(expected_ids, rows, *, origin):
    """Never pool supplied formula replay or synthetic choices with independent work."""
    if origin not in {"supplied", "scripted", "independent"}:
        raise ValueError("unknown provenance")
    if (
        list(rows) != list(expected_ids)
        or not rows
        or any(row["origin"] != origin for row in rows.values())
    ):
        raise ValueError("case inventory is incomplete or reordered")
    totals = Counter(row["outcome"] for row in rows.values())
    return {
        "origin": origin,
        "cases": len(rows),
        "outcomes": dict(totals),
        "independent_attempts": len(rows) if origin == "independent" else 0,
        "independent_correct": totals["correct"] if origin == "independent" else 0,
        "traces": rows,
    }
