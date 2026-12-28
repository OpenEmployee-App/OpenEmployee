"""Browser session and responsive checks shared by local Core exercises."""

from contextlib import contextmanager
from pathlib import Path

from playwright.sync_api import expect

ROOT = Path(__file__).resolve().parents[1]
WIDTHS = (1360, 375, 320)


def tab_to(page, target):
    # Locator.press focuses an element even when a user could not tab to it.
    for _ in range(30):
        if target.evaluate("el => el === document.activeElement"):
            assert target.evaluate("""el => {
                const box = el.getBoundingClientRect();
                return el.contains(document.elementFromPoint(
                    box.left + box.width / 2, box.top + box.height / 2));
            }"""), "Focused control is obscured"
            return
        page.keyboard.press("Tab")
    raise AssertionError(f"Cannot reach {target} by keyboard")


class Desk:
    def __init__(self, args, browser, edition, *, label=None):
        self.args = args
        self.browser = browser
        self.edition = edition
        self.label = label or edition
        self.routes = {}
        self.checks = []
        self.follow_up = []

    @contextmanager
    def session(self, origin, token):
        page = self.browser.new_page(
            viewport={"width": 1360, "height": 900}, reduced_motion="reduce"
        )
        page.set_default_timeout(8000)
        problems = []
        page.on("pageerror", lambda _: problems.append("uncaught browser error"))

        def local(route):
            if route.request.url.startswith(origin + "/"):
                return route.continue_()
            problems.append("non-local request")
            route.abort()

        page.route("**/*", local)
        try:
            page.goto(origin)
            page.locator("#token").fill(token)
            page.locator("#enter").press("Enter")
            expect(page.locator("#inbox-heading")).to_be_visible()
            expect(page.locator("#account-kind")).not_to_be_empty()
            yield page
            assert not problems, problems
        finally:
            page.close()

    def record(self, page, state):
        before = page.viewport_size
        for width in WIDTHS:
            page.set_viewport_size({"width": width, "height": 830})
            overflow = page.evaluate("""() => [document.documentElement, ...document.querySelectorAll(
              "dialog[open], .person-card, .task-row, .task-card, .approval-card, "
              + "#administration, #administration .periods, #administration .workforce li"
            )].filter(e => e.clientWidth && e.scrollWidth > e.clientWidth + 1)
              .map(e => e.id || e.className || e.tagName)""")
            assert not overflow, (self.edition, state, width, overflow)
            if self.args.screenshots:
                page.screenshot(
                    path=self.args.directory / f"{self.label}-{state}-{width}.png"
                )
        page.set_viewport_size(before)
        if page.locator("#inbox-heading").is_visible() and before["width"] == 1360:
            expect(page.locator("#rail")).not_to_have_attribute("inert", "")
        self.checks.append(state)
        print(self.label, state, flush=True)
