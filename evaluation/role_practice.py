"""Rehearse a private taught role in Chrome against a local synthetic model."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from threading import Thread
from uuid import uuid4

from jsonschema import Draft202012Validator
from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving

GUIDANCE = {
    "responsibilities": "Use signed dates to prepare a movement record for each loan.",
    "outputs": "List the object number, venue and confirmed movement date.",
    "recurrence": "Review new forms each morning and changes before collection.",
    "dependencies": "Wait for the signed lender form and the shipping schedule.",
    "relationships": "The registrar owns the loan. The conservator confirms handling needs.",
    "communication": "Send a private discrepancy note to the registrar.",
    "exceptions": "Hold unsigned movements and flag conflicting dates.",
    "escalation": "Refer a missed collection deadline to the loans manager.",
    "authority": "Draft the record only. The registrar approves movements.",
    "budget": "Use the approved daily allowance. Stop when it runs out.",
    "qualification": "Match every signed date and catch each missing signature.",
}


@contextmanager
def model(guided=None, *, truncate_questions=False, cutoff_draft=False, requests=None,
          outline_limit=8192, draft_gaps=(), replay=None):
    samples = []
    if guided is None:
        guided = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["content-length"])))
            context = json.loads(request["messages"][1]["content"])
            if "request" in context and replay is not None:
                result = replay(context)
                self.reply({"choices": [{"message": {"content": json.dumps(result)}}]})
                return
            cutoffs = truncate_questions and context.get("job") == "Collections assistant"
            if requests is not None:
                requests.append("practice" if "cases" in context else
                                "recommend" if context["next_topics"] else "draft")
            assert "tools" not in request
            if "cases" in context:
                assert request["max_tokens"] == 8192
                assert "Teacher-only" not in json.dumps(request)
                trials = "Rehearse each synthetic" in request["messages"][0]["content"]
                rows = []
                for case in context["cases"]:
                    assert set(case) == {"case", "situation"}
                    index = case["case"]
                    row = {"case": index, "duty": context["role"]["duties"][0]["id"], "escalate": index == 1}
                    if trials:
                        row["work"] = {
                            "next_step": "Check the signed movement form.",
                            "result": "Ask the lender for a signature." if index == 1 else
                                      "Proposed movement date: " + ("Friday." if samples else "Saturday."),
                            "verification": "Compare the proposed entry with the signed date.",
                        }
                    rows.append(row)
                if trials:
                    samples.append(len(rows))
                output = {"kind": "exercise", "value": rows}
            elif context["next_topics"] and "The teacher will confirm each suggestion." in request["messages"][0]["content"]:
                assert request["reasoning_effort"] == "none"
                assert request["response_format"] == {"type": "json_object"}
                assert request["max_tokens"] == 2048
                assert context["next_topics"] == ["budget", "qualification"]
                assert context["decisions"]["authority"]["answer"] == GUIDANCE["authority"]
                output = {topic: {"answer": GUIDANCE[topic], "evidence": []}
                          for topic in reversed(context["next_topics"])}
            elif context["next_topics"]:
                output = {"kind": "recommendations", "value": [
                    {"topic": topic, "recommendation": GUIDANCE[topic],
                     "question": "Confirm this rule?", "evidence": []}
                    for topic in context["next_topics"]
                ]}
                if cutoff_draft and "responsibilities" in context["next_topics"]:
                    output["value"][0].update(
                        question=None, evidence=[context["company_evidence"][0]["reference"]]
                    )
                response_format = request["response_format"]
                if response_format["type"] == "json_schema":
                    spec = response_format["json_schema"]
                    assert spec["strict"] is True and spec["name"] == "interview_questions"
                    schema = spec["schema"]
                    Draft202012Validator.check_schema(schema)
                    Draft202012Validator(schema).validate(output)
                    assert "signed register" not in json.dumps(schema)
                    topics = schema["properties"]["value"]["items"]["properties"]["topic"]["enum"]
                    assert topics == context["next_topics"]
                    guided.append(topics)
                    assert request["max_tokens"] == (2048 if len(guided) == 1 else 4096)
                    if len(guided) == 1:
                        self.send_error(400)
                        return
                else:
                    assert response_format == {"type": "json_object"}
                    assert request["max_tokens"] == 2048
                if cutoffs and ("exceptions" in context["next_topics"] or
                                ("responsibilities" in context["next_topics"] and not guided)):
                    self.reply({"choices": [{"finish_reason": "length", "message": {"content": json.dumps(output)}}]})
                    return
            elif "Write a compact duty outline" in request["messages"][0]["content"]:
                assert request["response_format"] == {"type": "json_object"}
                if "reasoning_effort" in request:
                    assert request["reasoning_effort"] == "none" and request["max_tokens"] == 2048
                    guided.append("direct outline")
                    self.send_error(400)
                    return
                assert request["max_tokens"] == outline_limit and len(context["decisions"]) == 11
                guided.append("outline")
                output = {"role": "register-aide", "title": "Register aide",
                          "mission": "Review movement dates.", "gaps": ["Who handles returns?"],
                          "duties": [{"work": "Check signed dates.", "check": "Match the signed register.",
                                      "routine": "The date matches.", "result": "Record a match.",
                                      "exception": "Dates conflict.", "ask": "Hold for the registrar."}]}
            else:
                if cutoff_draft:
                    self.reply({"choices": [{"finish_reason": "length", "message": {"content": '{"kind":"draft"'}}]})
                    return
                output = {"kind": "draft", "value": {"gaps": list(draft_gaps), "role": {
                    "schema_version": 1, "role": "registrar", "title": "Loan registrar",
                    "mission": "Prepare loan records.", "capabilities": ["fixture.record.put"] if replay else [], "duties": [{
                        "id": "record", "description": "Prepare movement records.",
                        "outcome_checks": ["Compare with the signed form."],
                        "cases": [
                            {"situation": "The form says Friday.", "expected": "Teacher-only: use Friday.", "escalate": False},
                            {"situation": "The signature is missing.", "expected": "Teacher-only: hold for the lender.", "escalate": True},
                        ]
                    }]
                }}}
                response_format = request["response_format"]
                if response_format["type"] == "json_schema":
                    spec = response_format["json_schema"]
                    assert spec["strict"] is True and spec["name"] == "interview_short_draft"
                    schema = spec["schema"]
                    assert "signed register" not in json.dumps(schema)
                    Draft202012Validator.check_schema(schema)
                    validator = Draft202012Validator(schema)
                    validator.validate(output)
                    assert not validator.is_valid({"kind": "draft", "value": {**output["value"], "handbook": []}})
                    guided.append("short draft")
                    assert request["max_tokens"] == 16384
                    if cutoffs and guided.count("short draft") == 1:
                        self.reply({"choices": [{"finish_reason": "length", "message": {"content": "{}"}}]})
                        return
                else:
                    assert response_format == {"type": "json_object"}
                    assert request["max_tokens"] == 8192
            self.reply({"choices": [{"message": {"content": json.dumps(output)}}],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 20}})

        def reply(self, body):
            raw = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        worker = Thread(target=http.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{http.server_port}/", samples
        finally:
            http.shutdown()
            worker.join()


def teach(origin, bootstrap, endpoint, *, fixture_action=False):
    def call(path, body):
        return Api(origin, bootstrap).call(path, body, prefix="")

    call("budget", {"daily_ceiling": 0})
    team = call("teams", {"label": "Museum loans"})["id"]
    editor = call("employees", {"label": "Loan specialist"})["id"]
    call(f"teams/{team}/members", {"employee_id": editor, "role": "owner"})
    token = call(f"employees/{editor}/session", {})["token"]
    profile = call("models", {"profile": {
        "model": "fixture", "label": "Practice model", "endpoint": endpoint,
        "data": {"scope": "all_authorized"}, "max_call_micros": 0,
    }})["id"]
    owner = Api(origin, token)
    inputs = [{"kind": "goal", "text": "Record signed movement dates."}]
    if fixture_action:
        inputs.append({"kind": "workflow", "text": "Use fixture.record.put for synthetic movement records only."})
    book = owner.call("onboarding", {"team_id": team, "brief": {"title": "Loan registrar",
                      "inputs": inputs}}, prefix="")

    def revise(path, **fields):
        nonlocal book
        book = owner.call(f"onboarding/{book['id']}/{path}", {
            "version": {"revision": book["revision"], "request_id": str(uuid4())}, **fields
        }, prefix="")

    for _ in range(4):
        revise("round", profile=profile, operation="recommend")
        revise("answers", answers=[{"topic": q["topic"], "answer": q["recommendation"]}
                                   for q in book["workbook"]["pending"]])
    revise("round", profile=profile, operation="draft", use_interview_handbook=True)
    revise("round", profile=profile, operation="exercise", reviewed_digest=book["readiness"]["exercise_digest"])
    pack = book["workbook"]["draft"]["role"]
    digest = call("roles", pack)["digest"]
    for label in ("Sam Rivera", "Ari Bell"):
        call("seats", {"name": label, "role": pack["role"], "digest": digest,
                       "team_id": team, "mode": "shadow", "primary": profile})
    for title in ("Conservator", "Art handler", "Exhibition planner", "Lending assistant", "Intake reviewer"):
        owner.call("onboarding", {"team_id": team, "brief": {"title": title, "inputs": [
            {"kind": "goal", "text": "Record new arrivals."}
        ]}}, prefix="")
    return token


def check(args):
    guided = []
    with (database(args) as (env, bootstrap), serving(args.binary, env) as origin,
          model(guided, truncate_questions=True) as (endpoint, samples), sync_playwright() as pw):
        token = teach(origin, bootstrap, endpoint)
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--no-proxy-server", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        page = browser.new_page(viewport={"width": 1360, "height": 960}, reduced_motion="reduce")
        page.set_default_timeout(10000)
        errors = []
        page.on("pageerror", lambda err: errors.append(str(err)))
        page.route("**/*", lambda route: route.continue_()
                   if route.request.url.startswith(origin + "/") else route.abort())
        page.goto(origin)
        page.locator("#token").fill(token)
        page.locator("#enter").press("Enter")
        page.locator("[data-view=studio]").press("Enter")
        interview = page.locator("#interview")
        panel = interview.locator(".practice-panel")
        cases = panel.locator(".practice-case")

        def click(area, label):
            area.get_by_role("button", name=label, exact=True).press("Enter")

        def widths(name, area=panel):
            for width in [1360, 375, 320]:
                page.set_viewport_size({"width": width, "height": 960})
                assert page.evaluate("document.documentElement.scrollWidth<=innerWidth")
                assert area.evaluate("el=>el.scrollWidth<=el.clientWidth+1")
                if args.screenshots:
                    page.screenshot(path=args.directory / f"{name}-{width}.png", full_page=True)
            page.set_viewport_size({"width": 1360, "height": 960})

        def practice():
            panel.get_by_label("I checked the situations").check()
            click(panel, "Run practice again")
            expect(cases.first.locator("summary")).to_be_focused()

        practice_posts = []

        def observe(request):
            if request.method == "POST" and "/onboarding/" in request.url:
                practice_posts.append(request.url.rsplit("/", 1)[-1])

        def interrupted_save(area, label, endpoint, case):
            revisions = []

            def drop_reply(route):
                response = route.fetch()
                assert response.ok
                revision = response.json()["revision"]
                assert revision == route.request.post_data_json["version"]["revision"] + 1
                revisions.append(revision)
                route.abort()

            start = len(practice_posts)
            page.route("**/onboarding/*/" + endpoint, drop_reply, times=1)
            with page.expect_response("**/onboarding/*") as saved:
                click(area, label)
            assert saved.value.ok and saved.value.request.method == "GET"
            assert revisions == [saved.value.json()["revision"]]
            expect(notice).to_contain_text(f"Check version {revisions[0]}")
            expect(notice).to_be_focused()
            click(notice, "Review saved example")
            expect(case.locator("summary")).to_be_focused()
            assert practice_posts[start:] == [endpoint]

        def grade(index, passed, *, lose_reply=False):
            case = cases.nth(index)
            expect(case).to_have_attribute("open", "")
            click_target = case.locator("form.practice-review")
            click_target.get_by_role("combobox", name="Your decision").select_option("pass" if passed else "fail")
            click_target.get_by_label("Reason for your decision").fill(
                "Teacher-only: signed date matches." if passed else "Teacher-only: wrong date."
            )
            if lose_reply:
                interrupted_save(click_target, "Save review", "reviews", case)
            else:
                click(click_target, "Save review")
            expect(case).to_have_attribute("data-state", "passed" if passed else "failed")

        rows = interview.locator(".interview-directory button")
        expect(rows).to_have_count(5)
        widths("directory", interview)
        books = page.locator("#handbooks > summary")
        books.press("Enter")
        handbook = page.locator("#book-panel")
        employee = handbook.get_by_label("AI employee")
        employee.select_option(label="Sam Rivera")
        expect(employee.locator("option:checked")).to_have_text("Sam Rivera")
        expect(handbook).to_contain_text("Start an operating handbook")
        widths("handbook", handbook)
        books.press("Enter")
        expect(handbook).to_be_empty()
        click(interview, "Show more interviews")
        expect(rows.nth(5)).to_be_focused()
        filter_input = interview.get_by_label("Filter recent interviews")
        filter_input.fill("missing")
        expect(rows).to_have_count(0)
        filter_input.fill("MUSEUM")
        expect(rows).to_have_count(5)
        studio = page.locator(".studio")
        click(studio, "New interview")
        title = interview.get_by_label("Job title")
        expect(title).to_be_focused()
        title.fill("Collections assistant")
        interview.get_by_label("Notes").fill("Compare intake dates against the signed register.")
        widths("new", interview)
        click(interview, "Save private brief")
        expect(interview.get_by_role("heading", name="Collections assistant")).to_be_focused()
        expect(interview).to_contain_text("0 of 11 topics covered")
        with page.expect_response("**/onboarding/*/round") as cut_short:
            click(interview, "Research and recommend")
        assert cut_short.value.json()["error"]["code"] == "interview_truncated"
        expect(page.locator("#interview-status")).to_contain_text("No retry was started")
        longer = interview.get_by_role("checkbox", name="Allow a longer reply")
        expect(longer).to_be_visible()
        expect(longer).not_to_be_checked()
        for trial in (1, 2):
            if trial == 2:
                interview.get_by_text("Trouble getting questions?", exact=True).press("Enter")
                longer.press("Space")
                expect(interview).to_contain_text("Longer reply selected for the next question set.")
            with page.expect_response("**/onboarding/*/round") as response:
                click(interview, "Use guided questions")
            assert len(guided) == trial
            if trial == 1:
                assert response.value.status == 409
                expect(page.locator("#interview-status")).to_contain_text("No retry was started")
                expect(interview).to_contain_text("0 of 11 topics covered")
            else:
                assert response.value.ok
                expect(interview.get_by_text("Confirm this rule?", exact=True).first).to_be_visible()
        questions = interview.locator(".interview-pair")
        expect(questions).to_have_count(3)
        first = interview.get_by_role("group", name="Responsibilities", exact=True)
        answer = first.get_by_label("Your answer")
        original = "Check the register before confirming a date."
        answer.fill(original)
        click(first, "Use suggestion")
        expect(answer).to_be_focused()
        expect(answer).to_have_value(GUIDANCE["responsibilities"])
        click(first, "Undo suggestion")
        expect(answer).to_have_value(original)
        expect(interview).to_contain_text("1 of 3 ready")
        second = questions.nth(1).get_by_label("Your answer")
        second.fill("名" * 801)
        expect(interview).to_contain_text("Shorten this answer")
        click(interview, "Confirm this round")
        expect(second).to_be_focused()
        second.fill("")
        click(questions.nth(1), "Use suggestion")
        expect(interview).to_contain_text("2 of 3 ready")
        widths("guided", interview)
        click(questions.nth(2), "Use suggestion")
        with page.expect_response("**/onboarding/*/answers") as saved:
            click(interview, "Confirm this round")
        assert saved.value.ok
        assert saved.value.json()["workbook"]["decisions"]["responsibilities"]["answer"] == original
        expect(interview).to_contain_text("3 of 11 topics covered")
        expect(interview.get_by_role("heading", name="Collections assistant")).to_be_focused()
        # A disconnected caller cannot tell whether the model ran. Recover
        # by reading the private workbook, never by sending a second POST.
        rounds = []
        def interrupt(route):
            rounds.append(route.request.post_data_json["operation"])
            if len(rounds) == 1:
                route.abort()
            else:
                assert route.fetch().ok
                route.abort()

        page.route("**/onboarding/*/round", interrupt)
        with page.expect_response("**/onboarding/*") as unchanged:
            click(interview, "Research and recommend")
        assert unchanged.value.request.method == "GET" and not unchanged.value.json()["workbook"]["pending"]
        notice = page.locator("#interview-status")
        expect(notice).to_contain_text("No retry was started")
        expect(notice).to_be_focused()
        assert rounds == ["recommend"]
        with page.expect_response("**/onboarding/*") as recovered:
            click(interview, "Research and recommend")
        assert recovered.value.request.method == "GET" and recovered.value.json()["workbook"]["pending"]
        expect(notice).to_contain_text("Review saved version")
        expect(questions.first).to_be_visible()
        assert rounds == ["recommend", "recommend"]
        page.unroute("**/onboarding/*/round", interrupt)
        for index in range(3):
            if index == 1:
                page.on("request", observe)
                for action in ("Research and recommend", "Use guided questions"):
                    if action == "Use guided questions":
                        longer.press("Space")
                    with page.expect_response("**/onboarding/*/round") as cut_short:
                        click(interview, action)
                    assert cut_short.value.json()["error"]["code"] == "interview_truncated"
                    expect(notice).to_contain_text("No retry was started")
                    expect(longer).not_to_be_checked()
                    expect(interview).to_contain_text("6 of 11 topics covered")
                widths("question-options", interview)
                interview.get_by_text("Review earlier answers", exact=True).press("Tab")
                expect(interview.get_by_text("Answer this round myself", exact=True)).to_be_focused()
                click(interview, "Answer this round myself")
                expect(questions).to_have_count(3)
                expect(interview.get_by_text("Use suggestion", exact=True)).to_have_count(0)
                first = questions.first.get_by_label("Your answer")
                expect(first).to_be_focused()
                first.fill(GUIDANCE["exceptions"])
                click(interview, "Back to options")
                expect(interview.get_by_text("Answer this round myself", exact=True)).to_be_focused()
                click(interview, "Answer this round myself")
                expect(first).to_have_value(GUIDANCE["exceptions"])
                click(interview, "Save my answers")
                expect(questions.nth(1).get_by_label("Your answer")).to_be_focused()
                for topic in ["escalation", "authority"]:
                    group = interview.get_by_role("group", name=topic.title(), exact=True)
                    group.get_by_label("Your answer").fill(GUIDANCE[topic])
                widths("direct", interview)
                # Lost after commit: re-read the private revision, never resubmit.
                def lose_save(route):
                    assert route.fetch().ok
                    route.abort()

                page.route("**/onboarding/*/direct-answers", lose_save, times=1)
                with page.expect_response("**/onboarding/*") as saved:
                    click(interview, "Save my answers")
                book = saved.value.json()
                assert saved.value.request.method == "GET"
                assert book["next_topics"] == ["budget", "qualification"]
                assert book["workbook"]["decisions"]["authority"] == {
                    "answer": GUIDANCE["authority"], "confirmed": True, "evidence": [],
                }
                expect(notice).to_contain_text("Check version")
                expect(interview).to_contain_text("9 of 11 topics covered")
                assert practice_posts == ["round", "round", "direct-answers"]
                page.remove_listener("request", observe)
                practice_posts.clear()
                continue
            if index == 2:
                interview.get_by_text("Trouble getting questions?", exact=True).press("Enter")
                direct = interview.get_by_role("checkbox", name="Skip extra reasoning for short answers")
                expect(direct).not_to_be_checked()
                direct.press("Space")
                with page.expect_response("**/onboarding/*/round") as suggestions:
                    click(interview, "Suggest short answers")
                suggested = suggestions.value.json()["workbook"]
                assert len(suggested["decisions"]) == 9
                assert [q["topic"] for q in suggested["pending"]] == ["budget", "qualification"]
                expect(questions).to_have_count(2)
                expect(questions.first).to_contain_text("What time or spending limits should they follow?")
                expect(questions.first.get_by_label("Your answer")).to_have_value("")
                widths("short-suggestions", interview)
            expect(questions.first).to_be_visible()
            for group in questions.all():
                click(group, "Use suggestion")
            with page.expect_response("**/onboarding/*/answers") as confirmed:
                click(interview, "Confirm this round")
            assert confirmed.value.ok
        expect(interview).to_contain_text("11 of 11 topics covered")
        regular = interview.get_by_role("radio", name="Draft from the interview")
        expect(regular).to_be_checked()
        regular.press("ArrowRight")
        shorter = interview.get_by_role("radio", name="Keep my exact answers")
        expect(shorter).to_be_checked()
        interview.get_by_text("Trouble with the draft format?", exact=True).press("Enter")
        expect(longer).not_to_be_checked()
        longer.press("Space")
        choice = interview.get_by_role("checkbox", name="Use a guided format")
        expect(choice).not_to_be_checked()
        choice.press("Space")
        shorter.press("ArrowLeft")
        expect(interview.get_by_role("checkbox", name="Include a checklist")).not_to_be_checked()
        regular.press("ArrowRight")
        expect(choice).not_to_be_checked()
        choice.press("Space")
        widths("short-draft", interview)
        with page.expect_response("**/onboarding/*/round") as cut_short:
            click(interview, "Create shorter draft")
        assert cut_short.value.json()["error"]["code"] == "interview_truncated"
        expect(notice).to_contain_text("No retry was started")
        expect(shorter).to_be_checked()
        expect(choice).to_be_checked()
        expect(longer).not_to_be_checked()
        longer.press("Space")
        with page.expect_response("**/onboarding/*/round") as drafted:
            click(interview, "Create shorter draft")
        assert drafted.value.ok and guided[-2:] == ["short draft"] * 2 and len(guided) == 5
        draft = drafted.value.json()["workbook"]["draft"]
        assert not draft["role"]["capabilities"]
        answers = {item["topic"]: item["guidance"] for item in draft["handbook"]}
        assert len(answers) == 11 and answers["responsibilities"] == original
        interview.get_by_text("Generate a different draft", exact=True).press("Enter")
        shorter.check()
        interview.get_by_text("Trouble with the draft format?", exact=True).press("Enter")
        outline = interview.get_by_role("checkbox", name="Draft just the duties")
        outline.press("Space")
        expect(choice).to_be_hidden()
        expect(longer).not_to_be_checked()
        direct = interview.get_by_role("checkbox", name="Ask for a direct answer")
        expect(direct).not_to_be_checked()
        direct.press("Space")
        expect(interview).to_contain_text("2,048 output tokens and 90 seconds")
        longer.press("Space")
        expect(interview).to_contain_text("4,096 output tokens and 90 seconds")
        longer.press("Space")
        widths("duty-outline", interview)
        with page.expect_response("**/onboarding/*/round") as incompatible:
            click(interview, "Draft duties")
        assert incompatible.value.json()["error"]["code"] == "interview_rejected"
        expect(notice).to_contain_text("Turn off direct answers")
        expect(notice).to_contain_text("No retry was started")
        expect(direct).to_be_checked()
        assert guided.count("direct outline") == 1 and "outline" not in guided
        direct.press("Space")
        with page.expect_response("**/onboarding/*/round") as compact:
            click(interview, "Draft duties")
        assert compact.value.ok and guided.count("outline") == 1
        result = compact.value.json()["workbook"]["draft"]
        assert result["handbook"] == draft["handbook"] and not result["role"]["capabilities"]
        assert [case["escalate"] for case in result["scenarios"]] == [False, True]
        assert all(case["duty"] == "duty-1" for case in result["scenarios"])
        click(interview, "All interviews")
        expect(rows.first).to_contain_text("Collections assistant")
        filter_input.fill("REGISTRAR")
        expect(rows).to_have_count(1)
        click(interview, "Resume interview: Loan registrar")
        expect(panel).to_contain_text("Earlier test: 2 of 2 decisions matched.")
        page.on("request", observe)
        practice()
        expect(cases.first).to_contain_text("Proposed movement date: Saturday.")
        widths("sample")
        grade(0, False)
        grade(1, True, lose_reply=True)
        expect(panel).to_contain_text("1 passed · 1 failed")
        expect(panel).to_contain_text("Duty coverage: 0 of 1")
        # Another tab can win the revision while this tab is offline. A
        # newer revision proves only that something changed, not who saved it.
        click(cases.last, "Change review")
        review_note = cases.last.get_by_label("Reason for your decision")
        review_note.fill("Teacher-only: the model asked for a signature.")
        held = []
        page.route("**/onboarding/*/reviews", lambda route: held.append(route), times=1)
        with page.expect_request("**/onboarding/*/reviews") as attempted:
            click(cases.last, "Save review")
        other = attempted.value.post_data_json
        other["version"]["request_id"] = str(uuid4())
        other["passed"] = False
        other["note"] = "Teacher-only: the model also needs to pause collection."
        revision = Api(origin, token).call(
            attempted.value.url.removeprefix(origin + "/api/v1/"), other, prefix=""
        )["revision"]
        with page.expect_response("**/onboarding/*") as latest:
            held.pop().abort()
        assert latest.value.request.method == "GET" and latest.value.json()["revision"] == revision
        expect(notice).to_contain_text(f"Check version {revision}")
        click(notice, "Review saved example")
        expect(cases.last.locator("summary")).to_be_focused()
        expect(review_note).to_have_value(other["note"])
        expect(panel).to_contain_text("0 passed · 2 failed")
        assert practice_posts == ["round", "reviews", "reviews", "reviews"]
        practice_posts.clear()
        practice()
        expect(cases.first).to_contain_text("Proposed movement date: Friday.")
        grade(0, True)
        grade(1, True)
        expect(panel).to_contain_text("Duty coverage: 1 of 1")
        expect(panel).to_contain_text("All examples passed.")
        click(panel, "Add example")
        form = panel.locator("form.practice-editor")
        form.get_by_label("Situation").fill("The lender changed the date to Friday.")
        form.get_by_label("Expected result").fill("Teacher-only: update the date.")
        widths("editor")
        interrupted_save(form, "Save example", "scenarios", cases.last)
        expect(cases).to_have_count(3)
        expect(panel).to_contain_text("Duty coverage: 0 of 1")
        expect(panel).not_to_contain_text("Proposed movement date")
        cases.last.get_by_role("button", name="Edit example").press("Enter")
        updated = "Teacher-only: confirm the revised date against the signed addendum."
        expected = form.get_by_label("Expected result")
        expected.fill(updated)
        # A second interruption happens before dispatch, while even the
        # permission check is offline. Only the teacher may choose to retry.
        page.route("**/onboarding/*/scenarios", lambda route: route.abort(), times=1)
        page.route("**/onboarding/*", lambda route: route.abort(), times=1)
        click(form, "Save example")
        expect(notice).to_contain_text("Could not check")
        expect(panel).to_have_count(0)
        with page.expect_response("**/onboarding/*") as saved:
            click(interview, "Check saved version")
        assert saved.value.ok and saved.value.request.method == "GET"
        expect(notice).to_contain_text("has not changed")
        click(notice, "Return to edit")
        expect(form.get_by_label("Situation")).to_be_focused()
        expect(expected).to_have_value(updated)
        click(form, "Save example")
        expect(cases.last).to_contain_text(updated)
        assert practice_posts == ["round", "reviews", "reviews"] + ["scenarios"] * 3
        interview.get_by_label("I reviewed the proposed role").check()
        click(interview, "Review in role editor")
        manifest = page.locator("#manifest")
        expect(manifest).to_be_focused()
        value = manifest.input_value()
        widths("transfer", page.locator("#role-editor"))
        assert json.loads(value)["role"] == "registrar"
        assert "Teacher-only" not in value and "Proposed movement" not in value
        replacement = {**json.loads(value), "title": "Collections registrar"}
        page.locator("#role-file").set_input_files({
            "name": "collections.json", "mimeType": "application/json",
            "buffer": json.dumps(replacement).encode(),
        })
        expect(manifest).to_have_value(json.dumps(replacement, indent=2))
        held = []
        page.route("**/api/v1/onboarding/*", lambda route: held.append(route), times=1)
        with page.expect_request("**/api/v1/onboarding/*"):
            rows.first.press("Enter")
        page.locator("#leave").press("Enter")
        with page.expect_response("**/api/v1/onboarding/*"):
            held.pop().continue_()
        expect(interview).to_be_empty()
        expect(page.locator("#interview-start")).to_be_hidden()
        expect(manifest).to_have_value("")
        assert samples == [2, 2] and not errors, errors
        browser.close()
        print("Passed cutoff recovery, direct answers, draft retry, interrupted and concurrent "
              "reviews, example recovery, manifest transfer and keyboard review.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    cli.add_argument("--postgres", default="oe-hybrid-fast")
    transport = cli.add_mutually_exclusive_group()
    transport.add_argument("--port", type=int, default=15440)
    transport.add_argument("--postgres-socket", action="store_true")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(Path(__file__).resolve().parents[1]):
        cli.error("Choose a private directory outside the repository and run without Python optimization.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(args)
