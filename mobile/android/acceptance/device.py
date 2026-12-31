#!/usr/bin/env python3
"""Exercise a real isolated OpenEmployee fixture install from a test AVD."""
import argparse
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shlex
import ssl
import subprocess
import threading
import time
from uuid import UUID, uuid4

from playwright.sync_api import sync_playwright
import requests

ROOT = Path(__file__).resolve().parents[3]
ORIGIN = "https://127.0.0.1:19443"
BACKEND = "http://127.0.0.1:19440"
APP = "app.openemployee.mobile"


def cli(*args):
    proc = subprocess.run([os.environ["OE_SERVER"], *args], capture_output=True)
    if proc.returncode:
        raise RuntimeError("Fixture command failed: " + args[0])
    return json.loads(proc.stdout)


def db(query):
    result = subprocess.run(["docker", "exec", "oe-mobile-device-pg", "psql", "-XAtq",
                             "-v", "ON_ERROR_STOP=1", "-U", "openemployee", "-d", "postgres",
                             "-c", query],capture_output=True,check=True)
    return result.stdout.decode().strip()


def check_fixture():
    # Never operate on a live server or forward a real human credential.
    if os.environ.get("DATABASE_URL", "").split("@")[-1].lower().find("%2fpgsocket/") == -1:
        raise RuntimeError("Use the isolated fixture socket.")
    if db("SELECT id FROM company") != str(UUID(int=0xf100)):
        raise RuntimeError("Dedicated reference company required.")


class DeviceRun:
    def __init__(self, port, folder):
        self.port = port
        self.avd = f"emulator-{port}"
        self.folder = folder
        self.auth = folder / ("fixture-" + uuid4().hex + ".session")
        self.http = requests.Session()
        self.http.trust_env = False
        self.events = []
        self.traffic = []
        self.run = None
        self.disconnect_once = True
        self.device = None
        self.failure = None
        self.employee = None
        self.assignment = None

    def adb(self, *args):
        result = subprocess.run(["adb", "-s", self.avd, *args],capture_output=True,timeout=20)
        if result.returncode:
            raise RuntimeError("AVD command failed.")
        return result.stdout.decode(errors="replace")

    def submit(self, title):
        request_id = uuid4().hex
        response = self.http.post(BACKEND + "/api/v1/tasks",
            headers={"Idempotency-Key":request_id}, json={"seat_id":str(UUID(int=0xf113)),
                "title":title,"input":{"resource":"demo/billing/" + request_id,
                    "field":"status","value":"matched","expected_revision":0}},timeout=10)
        response.raise_for_status()
        task = str(UUID(response.json()["id"]))
        step = cli("fixture-executor","--once")
        if task not in json.dumps(step):
            raise RuntimeError("Expected a fresh fixture approval for this exact task.")
        return task

    def start_run(self):
        parent = self.submit("Review attached work")
        plan = json.loads((ROOT / "fixtures/swarms/security-review.json").read_bytes())
        plan.update(id=str(uuid4()), parent_seat=str(UUID(int=0xf113)), task_id=parent,
                    title="Emergency exercise",topology="parallel")
        plan["nodes"] = plan["nodes"][:2]
        for node in plan["nodes"]:
            node.update(seat_id=None, role=None, required_evidence=[], risk="write",
                        capabilities=["fixture.record.put"])
        plan["policy"].update(allowed_destinations=["fixture"], allowed_capabilities=["fixture.record.put"],
                             allow_external_writes=True)
        plan["budget"]["max_parallel"] = 1
        path = self.folder / ("plan-" + str(self.port) + ".json")
        path.write_text(json.dumps(plan))
        cli("swarm","--token-file", self.auth,"create",path)
        self.run = cli("swarm","--token-file", self.auth,"start",plan["id"])["id"]
        assert str(UUID(self.run)) == self.run

    def open(self, link):
        # This callback contains an unusable-by-itself, single-use code.
        # Never pass the parent Work Desk bearer to adb or to the device.
        value = self.adb("shell","am","start","-W","-a","android.intent.action.VIEW","-d",
                         shlex.quote(link),APP)
        if "Status: ok" not in value:
            raise RuntimeError("Native callback was not handled.")

    def authorize(self, challenge, page):
        assert re.fullmatch("[a-f0-9]{64}",challenge)
        page.goto(ORIGIN + "/#mobile=" + challenge, wait_until="domcontentloaded")
        page.locator("#token").fill(self.auth.read_text().strip())
        page.locator("#enter").click()
        dialog = page.locator("dialog[open]").filter(has_text="Connect this device?")
        dialog.wait_for(timeout=20000)
        assert dialog.locator("strong").inner_text() == challenge[:8].upper()
        assert "#mobile" not in page.url
        cdp = page.context.new_cdp_session(page)
        callbacks = set()
        try:
            cdp.send("Page.enable")
            frame = cdp.send("Page.getFrameTree")["frameTree"]["frame"]["id"]

            def requested(event):
                if event["frameId"] == frame and event["url"].startswith("openemployee:"):
                    callbacks.add(event["url"])

            cdp.on("Page.frameRequestedNavigation", requested)
            with page.expect_response(ORIGIN + "/api/v1/mobile/authorize") as consent:
                dialog.get_by_role("button",name="Connect device",exact=True).click()
            response = consent.value
            assert response.status == 200
            self.device = str(UUID(response.json()["code"]))
            dialog.wait_for(state="detached")
            if not callbacks:
                # A browser may ignore the automatic scheme navigation. Use
                # the real user gesture without asking for another grant.
                resume = page.locator("dialog[open]").get_by_role("button", name="Return to OpenEmployee", exact=True)
                if resume.is_visible():
                    resume.click(timeout=5000)
                    resume.wait_for(state="hidden", timeout=5000)
            expected = f"openemployee://paired?code={self.device}&state={challenge}"
            if callbacks != {expected}:
                raise RuntimeError("No unambiguous browser return for the approved device.")
        finally:
            cdp.detach()
        self.open(callbacks.pop())

    def confirm(self):
        deadline = time.monotonic() + 25
        baseline = self.grant_count()
        while time.monotonic() < deadline:
            status = self.adb("shell","dumpsys","fingerprint")
            if re.search(r"Current operation:.*AuthenticationClient.*owner=app\.openemployee\.mobile,.*State: 2",status):
                self.adb("emu","finger","touch","1")
                time.sleep(0.35)
                self.adb("emu","finger","remove")
                if self.grant_count() > baseline:
                    return
            time.sleep(0.2)
        raise RuntimeError("Android did not offer an enrolled fingerprint.")

    def grant_count(self):
        info = self.adb("shell","dumpsys","fingerprint")
        return int(re.search(r'"accept":([0-9]+)',info).group(1))

    def handle(self, event, page):
        if event.startswith("pair:"):
            self.authorize(event.split(":",1)[1],page)
            event = "browser-confirmed"
        elif event == "device-confirmation":
            self.confirm()
        elif event == "lost-response":
            if self.failure:
                raise RuntimeError(self.failure)
        elif event == "revoke":
            assert self.device and self.run
            assert db("SELECT status FROM swarm_runs WHERE id='" + self.run + "'") == "canceled"
            assert db("SELECT count(*) FROM swarm_children WHERE run_id='" + self.run +
                      "' AND state IN ('leased','running')") == "0"
            assert db("SELECT count(*) FROM operator_devices WHERE id='" + self.device +
                      "' AND public_key IS NOT NULL AND push_channel='fcm' AND push_token IS NOT NULL") == "1"
            db("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=(SELECT parent_session "
               "FROM operator_devices WHERE id='" + self.device + "')")
            self.open("openemployee://review/" + self.task)
        elif event == "assignment-recovered":
            assert self.employee and self.assignment
        elif event not in ("private-alert-opened","verified-receipt","revoked"):
            raise RuntimeError("Unexpected device event.")
        self.events.append(event)
        print("AVD:", self.port, event, flush=True)

    def exercise(self, page):
        if self.adb("emu","avd","name").splitlines()[0] not in ("oe-phone","oe-tablet"):
            raise RuntimeError("The device is not a designated acceptance AVD.")
        subprocess.run([os.environ["OE_SERVER"],"fixture-session","--token-file",self.auth],
                       check=True,capture_output=True)
        self.http.headers["Authorization"] = "Bearer " + self.auth.read_text().strip()
        baseline = self.grant_count()
        self.task = self.submit("Review the statement")
        self.adb("reverse","tcp:19443","tcp:19443")
        self.adb("shell","pm","grant",APP,"android.permission.POST_NOTIFICATIONS")
        command = ["adb","-s",self.avd,"shell","am","instrument","-w","-r",
                   "-e","class",APP+".ServerAcceptanceTest","-e","oe_fixture","enabled","-e","oe_task",self.task,
                   APP+".test/androidx.test.runner.AndroidJUnitRunner"]
        if self.employee:
            employee = str(UUID(self.employee))
            assert db("SELECT count(*) FROM seats WHERE name='Avery Bell' AND mode='supervised' "
                      "AND NOT paused AND id='" + employee + "'") == "1"
            command[-1:-1] = ["-e", "oe_employee", employee]
        status = []
        client = subprocess.Popen(command,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True)
        try:
            for line in client.stdout:
                if "INSTRUMENTATION_STATUS: oe_device=" in line:
                    self.handle(line.strip().split("oe_device=",1)[1],page)
                elif "INSTRUMENTATION_STATUS: stack=" in line or "INSTRUMENTATION_CODE:" in line or "OK (" in line:
                    status.append(re.sub(r"[a-f0-9-]{32,}", "[redacted]", line[:200].strip()))
            if client.wait(timeout=15) or "INSTRUMENTATION_CODE: -1" not in status or "revoked" not in self.events:
                print(status, flush=True)
                raise RuntimeError("Instrumentation did not complete.")
        finally:
            if client.poll() is None:
                client.terminate()
                self.adb("shell","am","force-stop",APP)
            self.adb("reverse","--remove","tcp:19443")
        accepted = self.grant_count() - baseline
        assert accepted == (5 if self.employee else 2)
        assert self.traffic.count(["approve",200]) == 1
        assert self.traffic.count(["emergency_stop",200]) == 1
        assert self.traffic[-1] == ["task",401]
        assert db("SELECT count(*) FROM operator_devices WHERE id='" + self.device + "'") == "0"
        assert db("SELECT count(*) FROM receipts r JOIN attempts a ON a.id=r.attempt_id "
                  "JOIN proposals p ON p.id=a.proposal_id WHERE p.task_id='" + self.task + "' AND r.verified") == "1"
        results = {"server_sha256":hashlib.sha256(Path(os.environ["OE_SERVER"]).read_bytes()).hexdigest(),
            "android_sdk":self.adb("shell","getprop","ro.build.version.sdk").strip(),
            "avd":self.adb("emu","avd","name").splitlines()[0],"events":self.events,
            "fingerprint_acceptances":accepted,"requests":self.traffic,
            "verified_receipts":1,"notification":"local synthetic data-only message",
            "provider_delivery":False,"physical_device":False}
        if self.employee:
            assert self.assignment and self.events.count("assignment-recovered") == 1
            for op in ("pause_employee", "resume_employee", "assign_task", "assignment_status"):
                assert [status for name, status in self.traffic if name == op] == [200]
            assert self.traffic.count(["employee", 200]) >= 3
            request_id, task_id = self.assignment
            assert db("SELECT count(*) FROM intake i JOIN tasks t ON i.task_id=t.id "
                      "JOIN seats s ON s.id=t.seat_id WHERE i.provider='direct' "
                      "AND i.connection=t.requester_id AND i.event_id='mobile-" + request_id +
                      "' AND t.id='" + task_id + "' AND s.id='" + employee +
                      "' AND t.title='April close' AND NOT s.paused") == "1"
            results.update(assignment_verified=True, dropped_assignment_reply=True,
                           assignment_writes=1, status_reads=1, employee_resumed=True)
        (self.folder / f"device-{self.port}.json").write_text(json.dumps(results,indent=2)+"\n")


class Forward(BaseHTTPRequestHandler):
    """Drop successful replies only after the signed operation has committed."""
    def log_message(self, *args):
        pass

    def dispatch(self):
        proxy = http.client.HTTPConnection("127.0.0.1",19440,timeout=25)
        try:
            if not self.path.startswith("/") or self.path.startswith("//"):
                return self.send_error(400)
            length = int(self.headers.get("Content-Length","0"))
            if length > 16384:
                return self.send_error(413)
            body = self.rfile.read(length)
            headers = {k:v for k,v in self.headers.items() if k.lower() not in
                       {"connection","accept-encoding","transfer-encoding"}}
            action = None
            if self.path == "/api/v1/mobile/request":
                action = json.loads(body)["action"]
                assert self.headers.get("Authorization","").startswith("Bearer om_")
                assert self.headers.get("X-OE-Nonce") and self.headers.get("X-OE-Signature")
            proxy.request(self.command,self.path,body,headers)
            response = proxy.getresponse()
            content = response.read()
            if self.path.startswith("/api/v1/mobile/"):
                print("Server:", action or self.path.rsplit("/", 1)[1], response.status, flush=True)
            if action:
                case = self.server.case
                case.traffic.append([action,response.status])
                if action == "assign_task" and case.employee and response.status == 200:
                    request = json.loads(body)
                    task = json.loads(content)["task"]
                    assert request["seat_id"] == task["seat_id"] == case.employee
                    assert not case.assignment
                    case.assignment = str(UUID(request["request_id"])), str(UUID(task["id"]))
                    self.close_connection = True
                    return
                if action == "assignment_status" and case.employee and response.status == 200:
                    assert case.assignment
                    assert json.loads(body)["request_id"] == case.assignment[0]
                    assert json.loads(content)["task"]["id"] == case.assignment[1]
                if action == "approve" and case.disconnect_once and response.status == 200:
                    case.disconnect_once = False
                    try:
                        step = cli("fixture-executor","--once")
                        if case.task not in json.dumps(step):
                            case.failure = "Expected verification of the approved task"
                        else:
                            case.start_run()
                    except Exception:
                        case.failure = "Fixture executor failed to verify an approved task"
                    self.close_connection = True
                    return
            self.send_response(response.status)
            for k,v in response.getheaders():
                if k.lower() not in {"connection","transfer-encoding","content-length","server","date"}:
                    self.send_header(k,v)
            self.send_header("Content-Length",str(len(content)))
            self.send_header("Connection","close")
            self.end_headers()
            self.wfile.write(content)
        finally:
            proxy.close()

    do_POST = do_GET = dispatch


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port",type=int,choices=[5660,5662])
    parser.add_argument("--employee", type=UUID, help="Supervised Avery Bell test seat in this fixture only")
    args = parser.parse_args()
    os.umask(0o077)
    check_fixture()
    tls = Path(os.environ["OE_DEVICE_TLS"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls/"res/raw/loopback.pem",tls/"loopback.key")
    with ThreadingHTTPServer(("127.0.0.1",19443),Forward) as server:
        server.case = DeviceRun(args.port,Path(os.environ["OE_E2E"]))
        if args.employee:
            server.case.employee = str(args.employee)
        server.socket = context.wrap_socket(server.socket,server_side=True)
        threading.Thread(target=server.serve_forever,daemon=True).start()
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(executable_path="/usr/bin/google-chrome",
                args=["--disable-background-networking","--disable-default-apps","--no-first-run"])
            page = browser.new_page(ignore_https_errors=True)
            page.route("**/*",lambda route: route.continue_() if route.request.url.startswith(ORIGIN+"/") else route.abort())
            try:
                server.case.exercise(page)
            finally:
                server.case.auth.unlink(missing_ok=True)
                browser.close()
        server.shutdown()
