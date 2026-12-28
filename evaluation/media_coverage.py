"""Check recording coverage in the compiled app with an isolated reader and local vectors."""

import argparse
from base64 import b64encode
from http.server import ThreadingHTTPServer
from pathlib import Path
import re
import subprocess
from threading import Thread
from urllib.parse import urlsplit
from uuid import uuid4

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving
from media_fixture import Embeddings, generate
from fixture_browser import Desk, ROOT


def setup(args, env, api, endpoint):
    db = urlsplit(env["DATABASE_URL"]).path.lstrip("/")
    assert re.fullmatch(r"oe_eval_[0-9a-f]{32}", db)
    subprocess.run(["docker", "exec", args.postgres, "psql", "-U", "openemployee", "-d", db,
                    "-Xq", "-v", "ON_ERROR_STOP=1", "-c", "UPDATE sessions SET proof_kind='oidc'"],
                   check=True, timeout=20)
    api.call("budget", {"daily_ceiling": 100}, prefix="")
    model = api.call("models", {"profile": {"label": "Local samples", "model": "test",
                     "endpoint": endpoint, "data": {"scope": "all_authorized"},
                     "max_call_micros": 2}}, prefix="")["id"]
    source = api.call("collections", {"id": str(uuid4()), "label": "Fieldwork"})["id"]
    api.call(f"collections/{source}/media", {"settings": {
        "profile_id": model, "dimensions": 2, "model_revision": "coverage-1"}}, method="PUT")
    return source, db


def upgrade(args, model):
    previous = argparse.Namespace(**(vars(args) | {"binary": args.previous}))
    with database(previous) as (env, token):
        with serving(args.previous, env) as origin:
            publisher = Api(origin, token)
            source, _ = setup(args, env, publisher, f"http://127.0.0.1:{model.server_port}/fixture")
            path = f"collections/{source}/media"
            config = publisher.call(path)["active"]["id"]
            audio = b64encode(generate()[0][2]).decode()

            def consent():
                return {"request_id": str(uuid4()), "configuration": config, "process": True, "recording": True}

            def stage(name):
                return publisher.call(path + "/reviews", {
                    "external_id": name, "title": name, "expected_revision": 0, "consent": consent(),
                    "file": {"format": "wav", "content_base64": audio},
                })

            def publish(client, review):
                return client.call(f"media/reviews/{review['id']}/publish", {
                    "digest": review["digest"], "accept_partial": True,
                })

            first = stage("Historical")
            receipt = publish(publisher, first)
            waiting = stage("Waiting")
            assert all("transcript" not in part for part in waiting["payload"]["segments"])
            before = publisher.call(path + "/search", {"consent": consent(), "text": "Historical"})["hits"]
            assert len(before) == 2
        with serving(args.binary, env) as origin:
            current = Api(origin, token)
            count = len(model.batches)
            assert current.call(path + "/reviews") == [waiting]
            assert publish(current, first) == receipt
            assert len(model.batches) == count
            after = current.call(path + "/search", {"consent": consent(), "text": "Historical"})["hits"]
            assert after == before
            for hit in after:
                assert "transcript" not in current.call(f"citations/{hit['sample_id']}/media")
            assert publish(current, waiting)["revision"] == 1
            assert model.batches[count:] == [["text"]]
        print("PASS: pre-transcript publication, citations, approval digest and pending review survive upgrade.")


def review(args, browser, env, origin, token, model):
    api = Api(origin, token)
    source, db = setup(args, env, api, f"http://127.0.0.1:{model.server_port}/fixture")
    desk = Desk(args, browser, "media")
    with desk.session(origin, token) as page:
        loc = page.locator
        panel = loc(".media-panel")
        loc("[data-view=knowledge]").press("Enter")
        root = loc("#knowledge")
        root.get_by_role("combobox", name="Search in", exact=True).select_option(source)
        expect(root.locator(".knowledge-tools button").filter(has_text="Media search")).to_have_count(1)
        root.get_by_role("button", name="Tools", exact=True).click()
        root.get_by_role("button", name="Media search", exact=True).click()

        def click(label):
            panel.get_by_role("button", name=label, exact=True).click()

        def shot(target, name):
            for width in (1280, 320):
                page.set_viewport_size({"width": width, "height": 780})
                target.evaluate("el => el.scrollIntoView({block:'center'})")
                assert page.evaluate("""() => document.documentElement.scrollWidth <= innerWidth &&
                    [...document.querySelectorAll('.media-panel, .media-coverage, .file-check, .media-panel article, .media-transcript')]
                    .every(el => el.scrollWidth <= el.clientWidth + 1)"""), (name, width)
                if args.screenshots:
                    page.screenshot(path=args.directory / f"{name}-{width}.png")
            page.set_viewport_size({"width": 1280, "height": 900})

        files = generate()
        for i, (title, mime, contents) in enumerate(files):
            click("Index media")
            panel.get_by_label("Media to index").set_input_files({
                "name": title, "mimeType": mime, "buffer": contents
            })
            allow = panel.get_by_label("I am authorized to process this recording")
            transcribe = panel.get_by_label("Include timed transcript excerpts")
            once = panel.get_by_label("Send this file's normalized samples", exact=False)
            once.check()
            if i == 0:
                expect(transcribe).not_to_be_checked()
                transcribe.check()
                expect(once).not_to_be_checked()
                once.check()
            else:
                expect(transcribe).to_be_hidden()
            click("Prepare media for review")
            assert len(model.batches) == i
            allow.check()
            with page.expect_response("**/media/reviews", timeout=90000) as prepared:
                click("Prepare media for review")
            assert prepared.value.ok, prepared.value.status
            scope = panel.get_by_role("group", name="What will be indexed")
            if i == 0:
                expect(scope).to_contain_text("Audio: 0:00 to 1:00.")
                expect(scope).to_contain_text("Nothing after 1:00 was included.")
                click("Pending reviews")
                click("Audio notes")
                expect(scope).to_contain_text("Processing stopped early.")
                cues = panel.get_by_role("group", name="Machine transcript")
                expect(cues).to_have_count(6)
                expect(cues.first).to_contain_text("No transcript returned")
                expect(cues.nth(2).locator("dt")).to_have_text(["0:20.125 to 0:20.895", "0:22.050 to 0:24.215"])
                expect(cues.nth(2).locator("dd")).to_have_text(["Quayside dispatch", "Review Thursday"])
                shot(cues.nth(2), "review-transcript")
                accept = panel.get_by_label("I understand this recording is only partially indexed")
                expect(accept).not_to_be_checked()
                click("Publish media to Fieldwork")
                expect(scope).to_be_visible()
                accept.check()
            else:
                expect(panel.get_by_role("group", name="Machine transcript")).to_have_count(0)
                expect(scope).to_contain_text("Still frames at 0:00, 0:05, 0:10.")
                expect(scope).to_contain_text("Soundtrack not included.")
                expect(scope).to_contain_text("Nothing between those frames")
                expect(scope).not_to_contain_text("stopped early")
            shot(scope, "review-" + str(i))
            with page.expect_response("**/publish") as published:
                click("Publish media to Fieldwork")
            assert published.value.ok
            expect(panel.get_by_label("Media search phrase")).to_be_visible()
        click("Find similar media")
        title, mime, contents = files[1]
        panel.get_by_label("Comparison file").set_input_files({"name": title, "mimeType": mime, "buffer": contents})
        panel.get_by_label("I am authorized to process this recording").check()
        panel.get_by_label("Send this file's normalized samples", exact=False).check()
        with page.expect_response("**/media/search", timeout=90000) as reply:
            click("Find matches")
        assert reply.value.ok
        result = reply.value.json()
        assert result["comparison_coverage"]["sample_times_ms"] == [0, 5000, 10000]
        assert model.batches == [["audio"] * 6, ["image"] * 3, ["image"] * 3]
        expect(panel.get_by_role("group", name="Your comparison file")).to_contain_text("Soundtrack not included")
        for title, summary in [("Site visit", "Still frames at 0:00, 0:05, 0:10."), ("Audio notes", "Audio: 0:00 to 1:00.")]:
            cards = panel.locator("article").filter(has_text=title)
            expect(cards).to_have_count(2)
            info = cards.first.get_by_role("group", name="Indexed in this recording")
            expect(info).to_contain_text(summary)
            shot(info, "source-" + title.split()[0])
            hit = next(row for row in result["hits"] if row["hit"]["title"] == title)
            proof = api.call("citations/" + hit["hit"]["citation_id"] + "/media")
            assert proof["coverage"] == hit["coverage"]
        print("PASS: recording consent, resumed partial review, no soundtrack, comparison and per-source coverage.")

        click("Search by phrase")
        panel.get_by_label("Media search phrase").fill("Quayside")
        panel.get_by_label("Send this phrase", exact=False).check()
        with page.expect_response("**/media/search") as response:
            click("Find matches")
        assert response.value.ok
        hit = response.value.json()["hits"][0]
        assert hit["location"] == {"kind": "audio", "start_ms": 20000, "end_ms": 30000}
        assert api.call("citations/" + hit["sample_id"] + "/media")["transcript"] == hit["transcript"]
        excerpt = panel.locator("article").first.get_by_role("group", name="Machine transcript")
        expect(excerpt).to_contain_text("0:20.125 to 0:20.895")
        expect(excerpt).to_contain_text("Quayside dispatch")
        shot(excerpt, "search-transcript")
        print("PASS: opt-in time-aligned excerpts survive review, lexical search and citation checks.")

        # A legacy publication has no completeness flag. Simulate a missing
        # indexed clip in the disposable company without altering the upload.
        subprocess.run(["docker", "exec", "-i", args.postgres, "psql", "-U", "openemployee",
                        "-d", db, "-Xq", "-v", "ON_ERROR_STOP=1"], check=True, text=True, timeout=20,
                       input="""
                       DELETE FROM knowledge_media_segments
                         WHERE locator->>'kind'='audio' AND locator->>'start_ms'='10000';
                       UPDATE knowledge_media_segments SET source_truncated=NULL, transcript=NULL
                         WHERE locator->>'kind'='audio';
                       """)
        click("Search by phrase")
        panel.get_by_label("Media search phrase").fill("Audio notes")
        panel.get_by_label("Send this phrase", exact=False).check()
        with page.expect_response("**/media/search") as response:
            click("Find matches")
        assert response.value.ok and model.batches[-1] == ["text"]
        audio = panel.locator("article").filter(has_text="Audio notes").first
        expect(audio.get_by_role("group", name="Machine transcript")).to_have_count(0)
        info = audio.get_by_role("group", name="Indexed in this recording")
        expect(info).to_contain_text("Audio: 0:00 to 0:10, 0:20 to 1:00.")
        expect(info).to_contain_text("Missing audio: 0:10 to 0:20.")
        expect(info).to_contain_text("Unknown whether processing stopped early.")
        expect(panel.get_by_role("group", name="Your comparison file")).to_have_count(0)
        shot(info, "legacy-gap")
        print("PASS: sparse legacy audio exposes the missing interval and unknown truncation.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--previous", type=Path, help="Also upgrade a pre-transcript binary with media coverage")
    cli.add_argument("--browser", default="/usr/bin/google-chrome")
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--postgres", default="oe-hybrid-fast")
    cli.add_argument("--port", type=int, default=15440)
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    if not __debug__ or args.directory.resolve().is_relative_to(ROOT):
        cli.error("Use an external private folder and leave assertions enabled.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with (database(args) as (env, token), serving(args.binary, env) as origin,
          ThreadingHTTPServer(("127.0.0.1", 0), Embeddings) as model, sync_playwright() as pw):
        model.batches = []
        Thread(target=model.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--no-proxy-server", "--disable-background-networking", "--disable-gpu",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        try:
            if args.previous:
                upgrade(args, model)
                model.batches.clear()
            review(args, browser, env, origin, token, model)
        finally:
            browser.close()
            model.shutdown()
