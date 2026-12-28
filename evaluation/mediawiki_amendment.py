"""Verify a reviewed MediaWiki amendment on local Core with a disposable database."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import subprocess
import tempfile
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import UUID

from playwright.sync_api import expect, sync_playwright

from fixture_api import Api, database, serving
from fixture_browser import Desk, ROOT

TITLE = "Service handbook"
ORIGINAL = "Review the request.\nNotify the owner within 48 hours.\nThe <owner> field identifies the recipient."
UPDATED = ORIGINAL.replace("48 hours", "24 hours")
WORKFLOW = {"wiki_id": "designwiki", "actor_id": 91, "actor_name": "Handbook editor",
            "conditional_updates_verified": True}
CSRF = "0123456789abcdef0123456789abcdef+\\"


class Wiki(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, data):
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        assert self.headers["Authorization"] == "Bearer fixture-work-account"
        route = urlsplit(self.path)
        args = parse_qs(route.query)
        assert route.path == "/w/api.php" and args["pageids"] == ["34"]
        assert args["assert"] == ["user"] and args["assertuser"] == [WORKFLOW["actor_name"]]
        edited = self.server.attempt is not None
        revision = {
            "revid": 115 if edited else 108, "parentid": 108 if edited else 100,
            "user": "Handbook editor" if edited else "Colleague", "userid": 91 if edited else 33,
            "comment": f"OpenEmployee amendment {self.server.attempt}" if edited else "First edit",
            "slots": {"main": {"contentmodel": "text", "contentformat": "text/plain",
                               "content": UPDATED if edited else ORIGINAL}},
        }
        query = {
            "general": {"wikiid": WORKFLOW["wiki_id"]}, "userinfo": {"id": 91, "name": "Handbook editor"},
            "pages": [{"pageid": 34, "title": TITLE, "ns": 0, "contentmodel": "text",
                       "lastrevid": revision["revid"], "revisions": [revision]}],
        }
        if "type" in args:
            assert not edited and self.server.reads == 1 and args["type"] == ["csrf"]
            query["tokens"] = {"csrftoken": CSRF}
        self.server.reads += 1
        self.reply({"batchcomplete": True, "query": query})

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/w/api.php":
            assert self.headers["Authorization"] == "Bearer fixture-work-account"
            args = parse_qs(data.decode())
            assert self.server.attempt is None and self.server.reads == 2
            assert args["baserevid"] == ["108"] and args["text"] == [UPDATED] and args["token"] == [CSRF]
            self.server.attempt = UUID(args["summary"][0].removeprefix("OpenEmployee amendment "))
            self.reply({"edit": {"result": "Success", "oldrevid": 108, "newrevid": 115, "title": TITLE, "pageid": 34}})
            return
        assert self.path == "/model" and b"fixture-work-account" not in data and CSRF[:-2].encode() not in data
        plan = json.loads(json.loads(data)["messages"][1]["content"])
        prior = plan["observations"]
        if len(prior) == 2:
            decision = {"kind": "outcome", "report": "Handbook updated.",
                        "evidence": [row["attempt_id"] for row in prior]}
        else:
            cap = "knowledge.wiki.amend" if prior else "knowledge.wiki.read"
            grant, = [t["grant"] for t in plan["allowed_tools"] if t["grant"]["capability"] == cap]
            args = {"workflow": WORKFLOW}
            if prior:
                args.update({key: prior[0]["evidence"][key] for key in ("original", "page_title", "revision")})
                args.update(before="48 hours", after="24 hours")
            decision = {"kind": "propose", "effect": {"capability": cap, "arguments": args,
                        "target": {"connection": grant["connection"], "resource": grant["resource"]}}}
        self.reply({"choices": [{"message": {"content": json.dumps(decision)}}]})


def provision(api, base):
    api("budget", {"daily_ceiling": 0})
    team = api("teams", {"label": "Architecture"})["id"]
    model = api("models", {"profile": {"label": "Fixture", "endpoint": base + "/model",
                "model": "fixture", "max_call_micros": 0, "data": {"scope": "all_authorized"}}})["id"]
    connection = api("connections/preset", {"team_id": team, "label": "Design wiki",
                     "preset": "mediawiki", "credential": "fixture-work-account", "endpoint": base + "/w"})["id"]
    bindings = [api("bindings", {"team_id": team, "grant": {
        "connection": connection, "capability": cap, "resource": "0/34",
        "require_review": cap == "knowledge.wiki.amend", "arguments": {"workflow": [WORKFLOW]},
    }})["id"] for cap in ["knowledge.wiki.read", "knowledge.wiki.amend"]]
    role = json.loads((ROOT / "fixtures/roles/it-architect.json").read_text())
    seat = api("seats", {"team_id": team, "name": "Alex Grey", "role": role["role"], "mode": "supervised",
               "digest": api("roles", role)["digest"], "primary": model, "bindings": bindings})["id"]
    api(f"seats/{seat}/budget", {"daily_ceiling": 0, "priority_reserve": 0, "reserve_priority": 80})
    task = api("tasks", {"seat_id": seat, "title": "Update the response deadline",
               "input": {"request": "Change the service handbook response deadline to 24 hours."}})
    return "tasks/" + task["id"]


def check(args):
    with (database(args) as (env, token), tempfile.NamedTemporaryFile(dir=args.directory) as key,
          ThreadingHTTPServer(("127.0.0.1", 0), Wiki) as wiki, sync_playwright() as pw):
        key.write(secrets.token_bytes(32))
        key.flush()
        env["OPENEMPLOYEE_CREDENTIAL_KEY_FILE"] = key.name
        wiki.attempt = None
        wiki.reads = 0
        Thread(target=wiki.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=args.browser, args=[
            "--disable-background-networking", "--disable-gpu", "--no-proxy-server",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ])
        desk = Desk(args, browser, "core")
        with serving(args.binary, env) as origin:
            admin = Api(origin, token)

            def api(path, data=None):
                return admin.call(path, data, prefix="")

            def step():
                subprocess.run([args.binary, "executor", "--once"], env=env, check=True,
                               stdout=subprocess.DEVNULL, timeout=60)

            path = provision(api, f"http://127.0.0.1:{wiki.server_port}")
            step()
            step()
            proposal = api(path)["review"]
            assert proposal["effect"]["arguments"]["original"] == ORIGINAL
            with desk.session(origin, token) as page:
                page.locator("[data-view=review]").press("Enter")
                page.locator(".decision-row").press("Enter")
                card = page.locator("#detail .wiki-amendment")
                expect(card.locator(".review-before dd")).to_have_text("48 hours")
                expect(card.locator(".review-after dd")).to_have_text("24 hours")
                expect(card).to_contain_text("Handbook editor")
                expect(card).to_contain_text("Revision 108")
                desk.record(page, "wiki-diff")
                card.get_by_text("Preview the full page", exact=True).press("Enter")
                expect(card.locator("mark")).to_have_text("24 hours")
                assert card.locator(".wiki-context").text_content() == UPDATED
                assert card.locator("owner").count() == 0
                assert CSRF[:-2] not in page.content() and "fixture-work-account" not in page.content()
                desk.record(page, "wiki-preview")
                card.get_by_text("Full action record", exact=True).press("Enter")
                assert json.loads(card.locator("pre").text_content()) == proposal["effect"]
                page.keyboard.press("Tab")
                expect(card.locator("pre")).to_be_focused()
                page.keyboard.press("Tab")
                expect(card.get_by_role("button", name="Approve text change")).to_be_focused()
                with page.expect_response("**/approve") as confirmed:
                    page.keyboard.press("Enter")
                assert confirmed.value.status == 204 and wiki.attempt is None
                assert confirmed.value.request.post_data_json == {"digest": proposal["digest"]}
            step()
            step()
            detail = api(path)
            assert wiki.attempt is not None and wiki.reads == 3 and len(detail["receipts"]) == 2
            updated, = (r for r in detail["receipts"] if r["attempt_id"] == str(wiki.attempt))
            assert updated["evidence"]["sha256"] == sha256(UPDATED.encode()).hexdigest()
            assert updated["evidence"]["parent_id"] == 108 and updated["evidence"]["revision"] == 115
            api(path + "/verify-outcome", {"revision": detail["task"]["revision"], "result": "Deadline updated."})
            assert CSRF[:-2] not in json.dumps(api(path))
        browser.close()
        wiki.shutdown()
        print("Passed: reviewed amendment, literal text preview, exact approval and one confirmed edit.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--browser", required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--screenshots", action="store_true")
    cli.set_defaults(postgres_socket=True)
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Use a private directory outside the repository and run without Python optimization.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(args)
