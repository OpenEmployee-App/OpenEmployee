"""Review lookalike inputs on an invented ledger without any model endpoint."""

import argparse
from fractions import Fraction
from pathlib import Path
from uuid import uuid4

from calculation_trace import amount as checked_amount, execute
from fixture_api import Api, RequestFailure, database, publish_file, serving


LEDGER = {
    "id": "North",
    "format": "csv",
    "title": "Branch adjustments",
    "table": [
        ["Office", "2025 USD", "2026 CAD", "2026 USD", "Adjustment USD"],
        ["Quai Nord", "125", "125", "125", "(15)"],
        ["Incomplete", "- 12", "12 %", "12 500", "12"],
        # Fees: two spellings of 1234.50, one invalid group and a 45.25 credit.
        [
            "\u0627\u0644\u0631\u0633\u0648\u0645",
            "\u0661\u066c\u0662\u0663\u0664\u066b\u0665\u0660",
            "\u0661\u0662\u066c\u0663\u0664",
            "\u06f1\u06f2\u06f3\u06f4\u066b\u06f5\u06f0",
            "(\u0664\u0665\u066b\u0662\u0665)",
        ],
    ],
}

FREIGHT = {
    "id": "Freight",
    "title": "Freight charges",
    "format": "csv",
    "table": [
        ["Account", "Currency", "Year", "Scale", "Amount"],
        ["Handling", "USD", "FY2026", "millions", "0.004"],
        ["Handling", "CAD", "FY2025", "thousands", "7"],
        ["Handling", "USD", "FY2025", "thousands", "3"],
        ["Handling", "EUR", "FY2025", "thousands", "0"],
        ["Handling", "EUR", "FY2026", "thousands", "4"],
        ["Handling", "GBP", "FY2025", "thousands", "(3)"],
        ["Handling", "GBP", "FY2026", "thousands", "4"],
        ["Rebates", "USD", "FY2026", "thousands", "1"],
    ],
}
CHANGE = "What was the percentage change in handling in USD from FY2025 to FY2026?"
SHARE = "Compare rebates to handling as a percentage in USD for FY2026?"
RATES = {
    "id": "Renewals",
    "title": "Quarterly retention",
    "format": "csv",
    "table": [
        ["Metric", "Period", "Unit", "Value"],
        ["Retention", "Q2 2026", "percent", "71.125%"],
        ["Retention", "Q1 2026", "fraction", "0.725"],
    ],
}
POINTS = "How many percentage points did retention change from Q1 2026 to Q2 2026?"


def check_change(reader, collection):
    anchor = reader.hits("Freight charges", collection)[0]["citation_id"]

    def ask(question):
        return reader.call(
            "calculations/table",
            {
                "citation_id": anchor,
                "request_id": str(uuid4()),
                "question": question,
                "places": 4,
            },
        )

    for unsupported in [
        CHANGE.replace("USD", "EUR"),
        CHANGE.replace("USD", "GBP"),
        CHANGE.replace("USD", "CAD"),
        CHANGE.replace("percentage change", "percentage point change"),
        SHARE.replace("FY2026", "FY2025"),
        SHARE.replace("USD", "GBP"),
        SHARE.replace("rebates", "handling"),
    ]:
        try:
            ask(unsupported)
        except RequestFailure as error:
            assert error.status == 400
        else:
            raise AssertionError("unsupported percentage change produced an answer")
    review = ask(CHANGE)
    assert review["cells"] == {"0": "E2", "1": "E4"}
    path = "calculations/" + review["id"]
    proof = reader.call(path + "/approve", {"digest": review["digest"]})
    reopened = reader.call(path)
    assert reopened == proof
    saved = reopened["review"]
    raw = [FREIGHT["table"][i][-1] for i in (1, 3)]
    assert [item["number"]["raw"] for item in saved["evidence"]] == raw
    steps = execute(saved["specification"]["formula"], list(map(checked_amount, raw)))
    assert steps == [4000, 3000, Fraction(100, 3)]
    assert steps == [
        Fraction(int(step["numerator"]), int(step["denominator"]))
        for step in reopened["steps"]
    ]
    assert reopened["steps"][-1]["display"] == "33.3333"
    reverse = ask(CHANGE.replace("FY2025 to FY2026", "FY2026 to FY2025"))
    assert reverse["cells"] == {"0": "E4", "1": "E2"}
    assert reverse["preview_steps"][-1]["display"] == "-25.0000"
    for kind, expected in [("percentage", "25.0000"), ("ratio", "0.2500")]:
        proposal = ask(SHARE.replace("percentage", kind))
        assert proposal["cells"] == {"0": "E9", "1": "E2"}
        assert proposal["preview_steps"][-1]["display"] == expected
        assert proposal["specification"]["output_unit"] == (
            "percent" if kind == "percentage" else "ratio"
        )
    print("PASS: normalized scales, signed order, independent fraction and refused bases")
    return path


def amount(row, column, raw):
    # Use the authored column and UTF-8 span, not the first matching number.
    text = row["passage"]["excerpt"]
    index = text.index(column + ": ") + len(column) + 2
    start = text.index(raw, index)
    assert "\t" not in text[index:start]
    return {
        "citation_id": row["passage"]["citation_id"],
        "offset": len(text[:start].encode()),
    }


def preview(reader, inputs, columns=()):
    spec = {
        "inputs": inputs,
        "formula": {
            "places": 2,
            "steps": [
                {
                    "operator": "sum",
                    "arguments": [{"input": i} for i in range(len(inputs))],
                }
            ],
        },
    }
    if columns:
        spec["column_rows"] = list(columns)
    return reader.call(
        "calculations", {"request_id": str(uuid4()), "specification": spec}
    )


def old_receipt(args):
    with database(args) as (env, token):
        with serving(args.previous, env) as origin:
            admin = Api(origin, token)
            employee = admin.call("employees", {"label": "Archive reader"}, prefix="")[
                "id"
            ]
            collection, _ = admin.create_collection("Original accounts", employee)
            publish_file(admin, collection, LEDGER)
            anchor = admin.hits("Quai Nord", collection)[0]["citation_id"]
            broken = admin.call(f"citations/{anchor}/numbers")["rows"][2]
            inputs = [amount(broken, "B", "12")]
            first = preview(admin, inputs)
            pending = preview(admin, inputs)
            path = "calculations/" + first["id"]
            old = admin.call(path + "/approve", {"digest": first["digest"]})
        with serving(args.binary, env) as origin:
            current = Api(origin, token)
            assert current.call(path) == old
            try:
                current.call(
                    "calculations/" + pending["id"] + "/approve",
                    {"digest": pending["digest"]},
                )
            except RequestFailure as error:
                assert error.status == 422
            else:
                raise AssertionError("older incomplete draft was confirmed")
            print(
                "PASS: historical proof unchanged; pre-upgrade split-quantity draft refused"
            )


def check_browser(args, origin, session):
    from playwright.sync_api import expect, sync_playwright

    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path=args.browser,
            args=[
                "--disable-background-networking",
                "--disable-gpu",
                "--no-proxy-server",
                "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
            ],
        )
        page = browser.new_page(viewport={"width": 1360, "height": 950})
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))

        def local(route):
            if route.request.url.startswith(
                origin + "/"
            ) and not route.request.url.endswith("/calculations/suggest"):
                route.continue_()
            else:
                errors.append("unexpected non-local or suggestion request")
                route.abort()

        page.route("**/*", local)
        page.set_default_timeout(12000)
        page.goto(origin)
        page.locator("#token").fill(session)
        page.locator("#enter").press("Enter")
        expect(page.locator("#inbox-heading")).to_be_visible()

        def button(label):
            return page.get_by_role("button", name=label, exact=True)

        button("Knowledge").press("Enter")
        query = page.get_by_label("Search company knowledge", exact=True)
        query.fill("Quai Nord")
        query.press("Enter")
        page.locator(".knowledge-hit-actions summary").first.press("Enter")
        button("Calculate from source").first.press("Enter")
        rows = page.locator(".calculation-row")
        complete = rows.nth(2).locator(".calculation-values button")
        expect(complete).to_have_count(2)
        expect(complete.first).to_contain_text("12 %")
        regional = rows.nth(3).locator(".calculation-values button")
        expect(regional).to_have_count(3)
        for cell in ("D4", "E4"):
            regional.filter(has_text=cell).press("Enter")
        button("Review formula").press("Enter")
        review = page.locator(".calculation-review")
        expect(review.locator("output")).to_have_text("1189.25")
        expect(review.locator(".quantity-context")).to_have_text(
            [
                LEDGER["table"][3][0] + " \u00b7 D1: 2026 USD \u00b7 Uses 1234.5",
                LEDGER["table"][3][0] + " \u00b7 E1: Adjustment USD \u00b7 Uses -45.25",
            ]
        )
        expect(review.locator("mark").first).to_have_text(LEDGER["table"][3][3])
        expect(button("Confirm calculation")).to_be_disabled()
        for width in (1360, 375, 320):
            page.set_viewport_size({"width": width, "height": 940})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert review.evaluate("el=>el.scrollWidth <= el.clientWidth + 1")
            assert review.locator(".quantity-context").first.evaluate(
                "el => Math.abs(el.firstElementChild.getBoundingClientRect().left"
                " - el.getBoundingClientRect().left) < 2"
            )
            if args.screenshots:
                review.screenshot(path=args.directory / f"arabic-{width}.png")
        page.set_viewport_size({"width": 1360, "height": 950})
        button("Clear selection").press("Enter")
        for cell in ("D2", "E2"):
            rows.nth(1).locator("button").filter(has_text=cell).press("Enter")
        button("Review formula").press("Enter")

        def labels():
            expect(review.locator("output")).to_have_text("110.00")
            expect(review.locator(".quantity-context")).to_have_text(
                [
                    "Quai Nord \u00b7 D1: 2026 USD",
                    "Quai Nord \u00b7 E1: Adjustment USD \u00b7 Uses -15",
                ]
            )
            expect(review).not_to_contain_text("2026 CAD")

        labels()
        expect(button("Confirm calculation")).to_be_disabled()
        expect(review.locator(".quantity-check")).to_contain_text("D2")
        expect(review.locator("mark").first).to_have_text("125")
        assert review.locator("mark").first.evaluate(
            "m=>m.previousSibling.textContent.endsWith('D: ')"
        )
        for width in (1360, 375, 320):
            page.set_viewport_size({"width": width, "height": 940})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert review.evaluate("el=>el.scrollWidth <= el.clientWidth + 1")
            if args.screenshots:
                review.screenshot(path=args.directory / f"ledger-{width}.png")
        review.locator(".quantity-check input").press("Space")
        expect(button("Confirm calculation")).to_be_enabled()
        button("Confirm calculation").press("Enter")
        expect(review.get_by_role("heading", name="Confirmed result")).to_be_visible()
        labels()
        button("Tools").click()
        button("Calculation history").press("Enter")
        page.locator(".calculation-recent button").first.press("Enter")
        expect(review.get_by_role("heading", name="Confirmed result")).to_be_visible()
        labels()
        expect(review.locator(".quantity-check")).to_have_count(0)
        button("Close calculations").click()
        query.fill("Freight charges")
        query.press("Enter")
        freight = page.locator(".knowledge-hit").filter(has_text="Freight charges").first
        freight.locator(".knowledge-hit-actions summary").press("Enter")
        freight.get_by_role("button", name="Calculate from source").press("Enter")
        lookup = page.locator(".calculation-table > summary")
        expect(lookup).to_be_visible()
        lookup.press("Enter")
        table = page.get_by_label("Table question", exact=True)
        for kind, expected in [("percentage", "25.00%"), ("ratio", "0.25")]:
            table.fill(SHARE.replace("percentage", kind))
            table.press("Enter")
            expect(review.locator("output")).to_have_text(expected)
            expect(review.locator("mark")).to_have_text(["1", "0.004"])
        print("PASS: local ratio and percentage resolve distinct measures and scales")
        table.fill(CHANGE)
        table.press("Enter")
        expect(review.locator("output")).to_have_text("33.33%")
        expect(review.locator("mark")).to_have_text(["0.004", "3"])
        expect(review.locator(".calculation-steps strong")).to_have_text(
            ["\u2192 4000.00", "\u2192 3000.00", "\u2192 33.33%"]
        )
        def verify_periods():
            for role, amount in (("New amount", "0.004"), ("Starting amount", "3")):
                side = review.get_by_role("group", name=role + " for step 3")
                expect(side.locator(".trace-amount")).to_have_text(amount)
                side.get_by_role("button").press("Enter")
                expect(review.locator("summary:focus").locator("..").locator("mark")).to_have_text(amount)

        verify_periods()
        for width in (1360, 375, 320):
            page.set_viewport_size({"width": width, "height": 940})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert review.evaluate("el=>el.scrollWidth <= el.clientWidth + 1")
            if args.screenshots:
                review.screenshot(path=args.directory / f"percentage-{width}.png")
        button("Confirm calculation").press("Enter")
        expect(review.get_by_role("heading", name="Confirmed result")).to_be_visible()
        button("Tools").click()
        button("Calculation history").press("Enter")
        page.locator(".calculation-recent button").first.press("Enter")
        expect(review.locator("output")).to_have_text("33.33%")
        expect(review.locator("mark")).to_have_text(["0.004", "3"])
        verify_periods()
        print("PASS: scaled percentage change and both source periods on preview and in history")
        button("Close calculations").press("Enter")
        query.fill(RATES["title"])
        query.press("Enter")
        rates = page.locator(".knowledge-hit").filter(has_text=RATES["title"]).first
        rates.locator(".knowledge-hit-actions summary").press("Enter")
        rates.get_by_role("button", name="Calculate from source").press("Enter")
        expect(lookup).to_be_visible()
        lookup.press("Enter")
        expect(table).to_be_visible()
        page.locator(".calculation-examples > summary").press("Enter")
        expect(page.locator(".calculation-examples li").filter(has_text=POINTS)).to_be_visible()
        table.fill(POINTS)
        table.press("Enter")
        expect(review.locator("output")).to_have_text("-1.38 pp")
        expect(review.locator("mark")).to_have_text(["71.125%", "0.725"])
        expect(review).to_contain_text("Percentage-point difference")
        for width in (320, 1360):
            page.set_viewport_size({"width": width, "height": 940})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
            if args.screenshots:
                review.screenshot(path=args.directory / f"points-{width}.png")
        with page.expect_response("**/calculations/*/approve") as approval:
            button("Confirm calculation").press("Enter")
        proof = approval.value.json()
        assert proof["review"]["specification"]["output_unit"] == "percentage_points"
        final = proof["steps"][-1]
        assert Fraction(int(final["numerator"]), int(final["denominator"])) == Fraction(-11, 8)
        button("Tools").click()
        button("Calculation history").press("Enter")
        page.locator(".calculation-recent button").first.press("Enter")
        expect(review.locator("output")).to_have_text("-1.38 pp")
        expect(review.get_by_role("heading", name="Confirmed result")).to_be_visible()
        print("PASS: printed percent and fractional rates, signed points and confirmed history")
        assert not errors, errors
        browser.close()
        print(
            "PASS: repeated amount, negative interpretation, keyboard sign-off and history at desktop and phone widths"
        )
        return "calculations/" + proof["review"]["id"]


def check(args):
    if args.previous:
        old_receipt(args)
    with database(args) as (env, token), serving(args.binary, env) as origin:
        admin = Api(origin, token)
        employee = admin.call("employees", {"label": "Branch reviewer"}, prefix="")[
            "id"
        ]
        session = admin.call(f"employees/{employee}/session", {}, prefix="")["token"]
        reader = Api(origin, session)
        collection, revision = admin.create_collection("Branch accounts", employee)
        publish_file(admin, collection, LEDGER)
        anchor = reader.hits("Quai Nord", collection)[0]["citation_id"]
        publish_file(admin, collection, FREIGHT)
        relative_path = check_change(reader, collection)
        header, row, broken, regional = reader.call(f"citations/{anchor}/numbers")[
            "rows"
        ]
        assert [n["raw"] for n in regional["numbers"]] == [
            LEDGER["table"][3][i] for i in (1, 3, 4)
        ]
        assert regional["cells"] == {"0": "B4", "1": "D4", "2": "E4"}
        local_inputs = [
            amount(regional, key, raw)
            for key, raw in zip(("D", "E"), LEDGER["table"][3][3:], strict=True)
        ]
        for bad in (
            amount(regional, "C", LEDGER["table"][3][2]),
            dict(local_inputs[0], offset=local_inputs[0]["offset"] + 2),
        ):
            try:
                preview(reader, [bad])
            except RequestFailure as error:
                assert error.status == 422
            else:
                raise AssertionError("malformed or partial amount became selectable")
        selected = preview(reader, local_inputs, [header["passage"]["citation_id"]])
        assert selected["cells"] == {"0": "D4", "1": "E4"}
        local_path = "calculations/" + selected["id"]
        local_proof = reader.call(
            local_path + "/approve", {"digest": selected["digest"]}
        )
        assert reader.call(local_path) == local_proof
        result = local_proof["steps"][0]
        assert Fraction(int(result["numerator"]), int(result["denominator"])) == sum(
            map(checked_amount, LEDGER["table"][3][3:])
        ) == Fraction(4757, 4)
        print(
            "PASS: both digit sets, exact independently checked sum, reopened proof and malformed grouping withheld"
        )
        accepted = []
        for column in ("B", "D"):
            for raw in ("12", "500") if column == "D" else ("12",):
                try:
                    review = preview(reader, [amount(broken, column, raw)])
                except RequestFailure as error:
                    assert error.status == 422
                else:
                    accepted.append((column, review["preview_steps"][0]["display"]))
        assert not accepted, ("partial quantities became complete amounts", accepted)
        assert [n["raw"] for n in broken["numbers"]] == ["12 %", "12"]
        rate = preview(reader, [amount(broken, "C", "12")])
        assert rate["evidence"][0]["number"]["raw"] == "12 %"
        assert rate["preview_steps"][0]["display"] == "0.12"
        print(
            "PASS: whole rate retained; detached signs and grouping did not supply amounts"
        )
        if args.browser:
            publish_file(admin, collection, RATES)
            points_path = check_browser(args, origin, session)
        inputs = [amount(row, "D", "125"), amount(row, "E", "(15)")]
        column = header["passage"]["citation_id"]
        chosen = preview(reader, inputs, [column])
        earlier = preview(reader, [amount(row, "B", "125"), inputs[1]], [column])
        assert earlier["preview_steps"] == chosen["preview_steps"]
        assert chosen["preview_steps"][0]["display"] == "110.00"
        assert earlier["columns"]["0"]["text"] == "2025 USD"
        context = chosen["columns"]["0"]
        assert context["address"] == "D1" and context["text"] == "2026 USD"
        assert (
            context["digest"] == header["passage"]["digest"]
            and context["citation_id"] == column
        )
        assert (
            header["passage"]["excerpt"]
            .encode()[context["offset"] :]
            .startswith(b"2026 USD")
        )
        path = "calculations/" + chosen["id"]
        proof = reader.call(path + "/approve", {"digest": chosen["digest"]})
        assert (
            reader.call(path) == proof
            and proof["review"]["columns"] == chosen["columns"]
        )
        second = dict(
            LEDGER,
            id="South",
            table=[LEDGER["table"][0], ["Quai Sud", "125", "125", "125", "(15)"]],
        )
        publish_file(admin, collection, second)
        sibling = reader.hits("Sud", collection)[0]["citation_id"]
        other = reader.call(f"citations/{sibling}/numbers")["rows"][0]["passage"][
            "citation_id"
        ]
        assert column != other
        for bad in ([other], [column, column], [row["passage"]["citation_id"]]):
            try:
                preview(reader, inputs, bad)
            except RequestFailure as error:
                assert error.status == 422
            else:
                raise AssertionError(
                    "wrong document, duplicate or data row accepted as a first row"
                )
        assert reader.call(path) == proof
        admin.call(
            f"collections/{collection}/members/{employee}?revision={revision}",
            method="DELETE",
        )
        assert reader.call(path, missing_ok=True) is None
        assert reader.call(local_path, missing_ok=True) is None
        assert reader.call(relative_path, missing_ok=True) is None
        if args.browser:
            assert reader.call(points_path, missing_ok=True) is None
        print(
            "PASS: same numerical answer, different periods; exact label survives reopen; unrelated first rows and revoked access rejected"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--browser")
    parser.add_argument("--screenshots", action="store_true")
    parser.add_argument("--postgres", required=True)
    transport = parser.add_mutually_exclusive_group(required=True)
    transport.add_argument("--port", type=int)
    transport.add_argument("--postgres-socket", action="store_true")
    parser.add_argument("--directory", type=Path, required=True)
    args = parser.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(
        Path(__file__).resolve().parents[1]
    ):
        parser.error("use assertions and a private directory outside the checkout")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    check(args)
