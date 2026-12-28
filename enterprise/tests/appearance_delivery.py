"""Exercise a real one-time download through a local mail receiver."""

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import re
from threading import Thread
from urllib.request import Request

from playwright.sync_api import expect


def check_delivery(admin, task, new_page, values):
    content = b"Independent delivery receipt.\n"
    recipient = "delivery@example.test"
    messages = []

    class Relay(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            assert self.path == "/mail" and not self.headers.get("Authorization")
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert set(body) == {"recipient", "code", "expires_at", "purpose"}
            assert body["recipient"] == recipient and body["purpose"] == "artifact_download"
            assert re.fullmatch("[a-f0-9]{8}", body["code"])
            messages.append(body["code"])
            self.send_response(204)
            self.end_headers()

    def call(path, body):
        return admin.call(path, body, prefix="")

    upload = Request(admin.url + "/api/v1/artifacts?task=" + task + "&label=Receipt.txt",
                     data=content, headers={"Authorization": "Bearer " + admin.token,
                                            "Content-Type": "application/octet-stream"})
    with admin.client.open(upload) as response:
        path = "artifacts/" + json.load(response)["id"]
    call(path + "/publish", {"audience": "team"})

    with HTTPServer(("127.0.0.1", 0), Relay) as relay:
        thread = Thread(target=relay.serve_forever, daemon=True)
        thread.start()
        try:
            call("artifact-delivery", {"endpoint": f"http://127.0.0.1:{relay.server_port}/mail"})
            link = call(path + "/external-link", {"recipient": recipient, "days": 1})["path"]
            reader = new_page()
            reader.goto(admin.url + link)
            expect(reader).to_have_title("Shared file | " + values["name"])
            expect(reader.locator(".company-help")).to_have_attribute("href", values["help_url"])
            expect(reader.locator(".company-notice")).to_have_text(values["delivery_notice"])
            assert values["notice"] not in reader.content() and recipient not in reader.content()
            reader.get_by_role("button", name="Email me a code").click()
            expect(reader.locator("#verification-status")).to_contain_text("Code sent")
            code, = messages
            field = reader.locator("#verification-code")
            assert code not in reader.content()
            field.fill(code)
            with reader.expect_download() as capture:
                field.press("Enter")
            assert capture.value.path().read_bytes() == content
            expect(reader.locator("#verification-status")).to_contain_text("Download ready")
            expect(field).to_have_value("")
            field.fill(code)
            field.press("Enter")
            expect(reader.locator("#verification-status")).to_contain_text("no longer valid")
            expect(field).to_have_value("")
            reader.close()
            print("One recipient, one relay code, original bytes downloaded once. Replay rejected.")
        finally:
            relay.shutdown()
            thread.join(timeout=5)
