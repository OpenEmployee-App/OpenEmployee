#!/usr/bin/env python3
"""Opt-in real FCM delivery to one disposable, explicitly paired Google APIs AVD."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import ssl
import subprocess
import threading
import time
from uuid import UUID
from xml.etree import ElementTree

from playwright.sync_api import sync_playwright

from device import APP, ORIGIN, DeviceRun, Forward, ThreadingHTTPServer, check_fixture, db


class Delivery(DeviceRun):
    def click_notification(self):
        self.adb("shell", "cmd", "statusbar", "expand-notifications")
        deadline = time.monotonic() + 18
        while time.monotonic() < deadline:
            snapshot = self.adb("exec-out", "uiautomator", "dump", "/dev/tty")
            if "</hierarchy>" not in snapshot:
                continue
            root = ElementTree.fromstring(snapshot.split("</hierarchy>")[0] + "</hierarchy>")
            matches = [node for node in root.iter()
                       if node.get("text") == "An item needs your attention."]
            if len(matches) == 1:
                x, y, right, bottom = map(int, re.findall("[0-9]+", matches[0].attrib["bounds"]))
                self.adb("shell", "input", "tap", str((x + right) // 2), str((y + bottom) // 2))
                return
        raise RuntimeError("No unique private notification in the system shade.")

    def send(self, project, background):
        if not self.device or self.traffic.count(["push", 200]) != 1:
            raise RuntimeError("Missing authenticated device registration.")
        if db("SELECT count(*) FROM operator_devices WHERE push_channel='fcm'") != "1" or db(
            "SELECT count(*) FROM operator_devices WHERE id='" + self.device +
            "' AND push_channel='fcm' AND push_token IS NOT NULL AND revoked_at IS NULL") != "1":
            raise RuntimeError("Expected only the paired fixture device.")
        if background:
            self.adb("shell", "input", "keyevent", "KEYCODE_HOME")
        expected = "launcher" if background else APP + "/"
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            focus = self.adb("shell", "dumpsys", "window")
            if any("mCurrentFocus=Window{" in line and expected in line.lower()
                   for line in focus.splitlines()):
                break
        else:
            raise RuntimeError("Unexpected activity in the foreground. Nothing sent.")
        result = subprocess.run([
            os.environ["OE_SERVER"], "--credential-key-file", self.folder / "fixture.key",
            "mobile-alerts", "--channel", "fcm", "--project", project,
            "--token-file", os.environ["OE_FCM_TOKEN_FILE"], "--once",
        ], capture_output=True, timeout=25)
        state = db("SELECT result FROM operator_alerts WHERE device_id='" + self.device +
                   "' AND task_id='" + self.task + "'")
        if result.returncode or state != "accepted":
            raise RuntimeError("No confirmed provider acceptance for this fixture. Inspect delivery state before retry.")
        print("Provider accepted one notification for the paired fixture.", flush=True)

    def exercise(self, page, args):
        if self.adb("emu", "avd", "name").splitlines()[0] != "oe-fcm-phone":
            raise RuntimeError("A dedicated FCM test AVD is required.")
        subprocess.run([os.environ["OE_SERVER"], "fixture-session", "--token-file", self.auth],
                       check=True, capture_output=True)
        self.http.headers["Authorization"] = "Bearer " + self.auth.read_text().strip()
        task_file = self.folder / "alert.task"
        if not task_file.exists():
            task_file.write_text(self.submit("Review the statement"))
        self.task = str(UUID(task_file.read_text().strip()))
        self.adb("reverse", "tcp:19443", "tcp:19443")
        self.adb("shell", "pm", "grant", APP, "android.permission.POST_NOTIFICATIONS")
        cmd = ["adb", "-s", self.avd, "shell", "am", "instrument", "-w", "-r",
               "-e", "class", APP + ".ProviderAlertTest", "-e", "oe_provider", "fcm",
               "-e", "oe_project", args.project, "-e", "oe_task", self.task,
               APP + ".test/androidx.test.runner.AndroidJUnitRunner"]
        ok = False
        try:
            with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) as proc:
                try:
                    for line in proc.stdout:
                        if "INSTRUMENTATION_STATUS: oe_device=" in line:
                            event = line.strip().split("oe_device=", 1)[1]
                            if event.startswith("pair:") and not self.events:
                                self.authorize(event.split(":", 1)[1], page)
                                event = "paired"
                            elif event == "registered" and self.events == ["paired"]:
                                self.send(args.project, args.background)
                            elif event == "received" and self.events == ["paired", "registered"]:
                                self.click_notification()
                            elif event not in ("opened", "disconnected"):
                                raise RuntimeError("Unexpected device event.")
                            self.events.append(event)
                            print("AVD:", event, flush=True)
                        elif "OK (1 test)" in line:
                            ok = True
                finally:
                    if proc.poll() is None:
                        proc.terminate()
        finally:
            self.adb("reverse", "--remove", "tcp:19443")
            self.adb("shell", "am", "force-stop", APP)
            if self.device:
                db("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=(SELECT parent_session "
                   "FROM operator_devices WHERE id='" + self.device + "')")
        assert ok and self.events == ["paired", "registered", "received", "opened", "disconnected"]
        assert self.traffic.count(["task", 200]) == 1 and self.traffic.count(["disconnect", 200]) == 1
        assert all(action in ("push", "task", "desk", "disconnect") for action, _ in self.traffic)
        assert db("SELECT count(*) FROM operator_devices WHERE id='" + self.device +
                  "' AND revoked_at IS NULL") == "0"
        return {"provider": "FCM", "provider_delivery": True, "physical_device": False,
                "mode": "background" if args.background else "foreground", "events": self.events,
                "requests": self.traffic, "project": args.project, "package": APP,
                "server_sha256": sha256(Path(os.environ["OE_SERVER"]).read_bytes()).hexdigest()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", required=True)
    parser.add_argument("--background", action="store_true")
    parser.add_argument("--result", type=Path, required=True)
    args = parser.parse_args()
    if not __debug__ or not re.fullmatch("[a-z][a-z0-9-]{4,28}[a-z0-9]", args.project):
        parser.error("Use an explicit Firebase project ID with assertions enabled.")
    os.umask(0o077)
    check_fixture()
    folder = Path(os.environ["OE_E2E"]).resolve()
    if (folder.is_relative_to(Path(__file__).resolve().parents[3]) or
            args.result.resolve().parent != folder or args.result.exists()):
        parser.error("Use a new result under the private fixture directory.")
    tls = Path(os.environ["OE_DEVICE_TLS"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls / "res/raw/loopback.pem", tls / "loopback.key")
    with ThreadingHTTPServer(("127.0.0.1", 19443), Forward) as server:
        server.case = Delivery(5664, folder)
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as playwright:
                browser = playwright.chromium.launch(executable_path="/usr/bin/google-chrome",
                    args=["--disable-background-networking", "--disable-default-apps", "--no-first-run"])
                page = browser.new_page(ignore_https_errors=True)
                page.route("**/*", lambda route: route.continue_() if route.request.url.startswith(ORIGIN + "/") else route.abort())
                result = server.case.exercise(page, args)
                browser.close()
        finally:
            server.case.auth.unlink(missing_ok=True)
            server.shutdown()
    with args.result.open("x") as output:
        json.dump(result, output, indent=2)
        output.write("\n")


if __name__ == "__main__":
    main()
