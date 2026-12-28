"""Optional browser checks for the local gateway operator exercise."""
from playwright.sync_api import expect, sync_playwright


def inspect_desk(args, url, token, report, second):
    widths = [1360, 375, 320]
    records = {row["case"]: row for row in report["requests"]}
    errors = []
    lookups = []

    def local(route):
        target = route.request.url
        if not target.startswith(url + "/"):
            errors.append("external request")
            return route.abort()
        if "/requests/lookup" in target:
            if route.request.method != "POST" or not target.endswith("/requests/lookup"):
                errors.append("unexpected lookup URL")
            lookups.append(route.request.post_data_json["request_id"])
        return route.continue_()

    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        page = browser.new_page(viewport={"width": widths[0], "height": 900}, reduced_motion="reduce")
        page.set_default_timeout(8_000)
        page.on("pageerror", lambda _: errors.append("page error"))
        page.route("**/*", local)
        page.goto(url)
        page.locator("#token").fill(token)
        page.locator("#enter").press("Enter")
        page.get_by_role("button", name="Administration", exact=True).press("Enter")
        area = page.locator("#local-admin")
        area.get_by_role("button", name="Model gateway", exact=True).press("Enter")
        expect(area.locator("h2")).to_have_text("Model gateway")
        expect(area.locator(".notice.error")).to_have_count(0)
        services = area.get_by_role("combobox", name="Gateway service", exact=True)
        services.select_option(report["service_id"])
        search = area.get_by_label("Client request ID", exact=True)
        result = area.locator(".local-page [role=status]")

        def find(name, *expected):
            record = records[name]
            search.fill(record["request_id"])
            expect(result).to_be_empty()
            search.press("Enter")
            expect(result).to_contain_text(record["call_id"])
            for value in expected:
                expect(result).to_contain_text(value)

        find("single", "Reported $0.00", "5 in / 0 out")
        find("batch", "Cost unknown", "260 tokens")
        find("cutoff", "Unusable provider reply", "Reported $0.000007", "Tokens unknown",
             "Reserved: $0.00001")
        for width in widths:
            page.set_viewport_size({"width": width, "height": 900})
            if not page.evaluate("document.documentElement.scrollWidth <= innerWidth"):
                raise RuntimeError(f"horizontal overflow at {width}px")
            if not area.locator(".gateway-usage strong").last.evaluate(
                "el => el.clientHeight <= Math.ceil(parseFloat(getComputedStyle(el).lineHeight))"
            ):
                raise RuntimeError(f"split spend amount at {width}px")
            area.locator(".local-page").screenshot(path=args.directory / f"gateway-{width}.png")

        search.fill("not-a-uuid")
        expect(result).to_be_empty()
        search.press("Enter")
        expect(result).to_contain_text("Idempotency-Key")
        find("revoked", "Provider succeeded")
        services.select_option(second)
        expect(search).to_have_value("")
        expect(result).to_be_empty()
        search.fill(records["revoked"]["request_id"])
        search.press("Enter")
        expect(result).to_contain_text("No reservation found")
        expect(result).not_to_contain_text(records["revoked"]["call_id"])
        browser.close()
    if errors or lookups != [records[name]["request_id"] for name in
                             ("single", "batch", "cutoff", "revoked", "revoked")]:
        raise RuntimeError("unexpected browser request or page error")
    return {"widths": widths, "lookup_posts": len(lookups), "keyboard": True,
            "clears_on_edit": True, "isolated_services": True}
