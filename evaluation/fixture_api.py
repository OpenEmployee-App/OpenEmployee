"""Use the local HTTP API, reviewed files and a disposable PostgreSQL company."""

from __future__ import annotations

import base64
import contextlib
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import signal
import sys
import subprocess
import tempfile
import textwrap
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import wave


class RequestFailure(RuntimeError):
    def __init__(self, status, message):
        self.status = status
        super().__init__(message)


class ProcessingConflict(RequestFailure):
    interview_reason = None


def interview_reason(body):
    """Only record a fixed rejection category, never a model or provider response."""
    try:
        code = json.loads(body)["error"]["code"]
    except (ValueError, TypeError, KeyError):
        return None
    allowed = {
        "interview_unavailable", "interview_rejected", "interview_truncated",
        "interview_response", "interview_format", "interview_tool_request",
        "interview_duties", "interview_evidence", "interview_confirmation",
        "interview_topics", "interview_role", "interview_coverage", "interview_exercise",
        "interview_role_version", "interview_role_identifier", "interview_role_text",
        "interview_duty_identifier", "interview_duplicate_duty", "interview_duty_coverage",
        "interview_role_tools", "interview_private_role",
        "interview_draft_json", "interview_draft_kind", "interview_draft_missing",
        "interview_draft_extra", "interview_draft_type",
        "interview_round_json", "interview_round_kind", "interview_round_fields",
        "interview_round_topic", "interview_round_answer", "interview_round_question",
        "interview_round_evidence",
        "interview_text_limits", "interview_support", "interview_budget",
        "interview_in_progress", "interview_sources_changed",
    }
    return code if isinstance(code, str) and code in allowed else None


class Api:
    def __init__(self, url, token):
        self.url = url
        self.token = token
        self.client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.processing_retries = 0

    def call(
        self,
        path,
        body=None,
        *,
        method=None,
        prefix="knowledge/",
        missing_ok=False,
        timeout=105,
        idempotency_key=None,
    ):
        req = urllib.request.Request(
            self.url + "/api/v1/" + prefix + path,
            headers={
                "Authorization": "Bearer " + self.token,
                "Content-Type": "application/json",
                "Idempotency-Key": str(uuid.uuid4()) if idempotency_key is None else idempotency_key,
            },
            data=json.dumps(body).encode() if body is not None else None,
            method=method,
        )
        try:
            with self.client.open(req, timeout=timeout) as response:
                if prefix and "no-store" not in response.headers.get(
                    "Cache-Control", ""
                ):
                    raise RuntimeError("knowledge endpoint lacks private cache policy")
                content = response.read()
                return json.loads(content) if content else None
        except urllib.error.HTTPError as error:
            if missing_ok and error.code == 404:
                return None
            if error.code == 409:
                conflict = ProcessingConflict(409, f"{path}: conflict")
                if not prefix and path.startswith("onboarding/") and path.endswith("/round"):
                    conflict.interview_reason = interview_reason(error.read(4096))
                raise conflict from None
            raise RequestFailure(
                error.code, f"{req.get_method()} {path}: HTTP {error.code}"
            ) from None

    def processing(self, path, body, *, retry=False):
        # Only the fixture's additive index batch and read-only search may
        # retry. Re-enter the broker for a fresh budget/idempotency decision.
        for attempt in range(4):
            try:
                return self.call(path, dict(body, request_id=str(uuid.uuid4())))
            except ProcessingConflict:
                if not retry or attempt == 3:
                    raise
                self.processing_retries += 1
                print(
                    f"processor conflict on {path.rsplit('/', 1)[-1]}: retry {attempt + 1}",
                    file=sys.stderr,
                    flush=True,
                )
                time.sleep(2**attempt)

    def hits(self, text, collection=None):
        return self.call(
            "search", {"query": text, "collection_id": collection, "limit": 10}
        )

    def create_collection(self, label, employee_id):
        key = self.call("collections", {"label": label, "id": str(uuid.uuid4())})["id"]
        grant = self.call(
            f"collections/{key}/members/{employee_id}?revision=1",
            {
                "principal_id": employee_id,
                "can_publish": False,
                "can_delegate": False,
                "expires_at": None,
            },
            method="PUT",
        )
        return key, grant["generation"]


@contextlib.contextmanager
def empty_database(args):
    """A new disposable database for bootstrap or a real restore, never both."""
    name = "oe_eval_" + uuid.uuid4().hex
    if getattr(args, "postgres_socket", False):
        mode, mounts = subprocess.check_output(
            ["docker", "inspect", "--format", "{{.HostConfig.NetworkMode}} {{json .Mounts}}", args.postgres],
            text=True,
        ).strip().split(" ", 1)
        sockets = [Path(m["Source"]) for m in json.loads(mounts)
                   if m["Destination"] == "/var/run/postgresql" and m["Type"] == "bind"]
        if mode != "none" or len(sockets) != 1 or not (sockets[0] / ".s.PGSQL.5432").is_socket():
            raise RuntimeError("requires a network-disabled fixture with its own PostgreSQL socket")
        host = urllib.parse.quote(str(sockets[0]), safe="")
        url = f"postgres://openemployee@{host}/{name}"
    else:
        mapping = subprocess.check_output(
            ["docker", "port", args.postgres, "5432/tcp"], text=True
        ).strip()
        if mapping != f"127.0.0.1:{args.port}":
            raise RuntimeError(
                "fixture database must be published only on the specified loopback port"
            )
        url = f"postgres://openemployee:openemployee_fixture@127.0.0.1:{args.port}/{name}"

    # The only lifecycle commands permitted here address an isolated random name.
    def db_command(command):
        subprocess.run(
            ["docker", "exec", args.postgres, command, "-U", "openemployee", name],
            check=True,
        )

    env = os.environ.copy()
    env["DATABASE_URL"] = url
    db_command("createdb")
    try:
        yield env
    finally:
        db_command("dropdb")


@contextlib.contextmanager
def database(args, *, pgvector=False, fixture=False):
    with empty_database(args) as env:
        name = env["DATABASE_URL"].rsplit("/", 1)[1]
        if pgvector:
            subprocess.run(
                [
                    "docker",
                    "exec",
                    args.postgres,
                    "psql",
                    "-q",
                    "-U",
                    "openemployee",
                    "-d",
                    name,
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-c",
                    "CREATE EXTENSION IF NOT EXISTS vector",
                ],
                check=True,
            )
        with tempfile.TemporaryDirectory(dir=args.directory) as private:
            token_file = Path(private) / "bootstrap"
            setup = ["fixture-session"] if fixture else [
                "bootstrap", "--company", "Retrieval evaluation", "--administrator", "Publisher",
            ]
            subprocess.run(
                [
                    args.binary,
                    *setup,
                    "--token-file",
                    token_file,
                ],
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
            )
            yield env, token_file.read_text().strip()


@contextlib.contextmanager
def serving(binary, env, *, stderr=None):
    server = subprocess.Popen(
        [binary, "serve", "--listen", "127.0.0.1:0"],
        env=env,
        stdout=subprocess.PIPE,
        stderr=stderr,
        text=True,
    )
    try:
        address = server.stdout.readline().strip().split()
        if not address or not address[-1].startswith("127.0.0.1:"):
            raise RuntimeError("API did not start on loopback")
        yield "http://" + address[-1]
    finally:
        if server.poll() is None:
            server.send_signal(signal.SIGINT)
            try:
                server.wait(timeout=20)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        server.stdout.close()


def render(source):
    kind = source["format"]
    if kind == "csv":
        stream = io.StringIO()
        csv.writer(stream).writerows(source["table"])
        return stream.getvalue().encode()
    output = io.BytesIO()
    if kind == "png":
        from PIL import Image, ImageFont, ImageDraw

        font = ImageFont.truetype(
            os.environ.get(
                "OE_EVAL_FONT", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
            ),
            28,
        )
        lines = textwrap.wrap(source["text"], width=78)
        image = Image.new(
            "RGB",
            (
                max(round(font.getlength(line)) for line in lines) + 120,
                100 + 44 * len(lines),
            ),
            "white",
        )
        draw = ImageDraw.Draw(image)
        for y, line in enumerate(lines):
            draw.text((50, 40 + y * 44), line, fill="black", font=font)
        image.save(output, "PNG")
    elif kind == "wav":
        options = [
            os.environ.get("OE_EVAL_ESPEAK", "espeak-ng"),
            "-s",
            "155",
            "--stdout",
            "--stdin",
        ]
        env = os.environ.copy()
        if lib := env.get("OE_EVAL_ESPEAK_LIB"):
            options.append("--path=" + lib)
            env["LD_LIBRARY_PATH"] = lib
        audio = subprocess.check_output(
            options, input=source["text"].encode(), env=env, timeout=30
        )
        # espeak streams a placeholder RIFF length; close the WAV with a real count.
        with wave.open(io.BytesIO(audio), "rb") as src, wave.open(output, "wb") as dst:
            dst.setparams(src.getparams())
            dst.writeframes(src.readframes(src.getnframes()))
    else:
        raise ValueError("unknown media type")
    return output.getvalue()


def reviewed_file(admin, collection, doc):
    kind = doc["format"]
    body = render(doc)
    review = admin.call(
        f"collections/{collection}/files",
        {
            "name": "source." + kind,
            "external_id": doc["id"],
            "title": doc["title"],
            "authority": "record",
            "expected_revision": 0,
            "allow_transcription": kind == "wav",
            "content_base64": base64.b64encode(body).decode(),
        },
    )
    method = {"png": "ocr", "wav": "transcription", "csv": "table"}[kind]
    fragments = review["extraction"]["records"]
    if not fragments or any(record["method"] != method for record in fragments):
        raise RuntimeError(f"{kind}: missing expected extraction")
    for record in fragments:
        if (kind == "png" and not record["region"]) or (
            kind == "wav" and not record["time_ms"]
        ):
            raise RuntimeError("missing location metadata")
    published = admin.call(
        "files/" + review["id"] + "/publish",
        {"digest": review["digest"], "accept_partial": True},
    )
    source = {
        "provider": "file",
        "sha256": hashlib.sha256(body).hexdigest(),
        "format": kind,
        "bytes": len(body),
        "warnings": review["extraction"]["warnings"],
    }
    return published, "file:sha256:" + source["sha256"], source, fragments


def publish_file(admin, collection, doc):
    return reviewed_file(admin, collection, doc)[:2]


def publish(admin, collection, doc, expected):
    if doc.get("format"):
        return publish_file(admin, collection, doc)
    body = {
        key: doc[key] for key in ("effective_from", "effective_until") if key in doc
    }
    version = f"r{expected + 1}"
    body.update(
        external_id=doc["id"],
        title=doc["title"],
        source_revision=version,
        authority=doc.get("authority", "procedure"),
        records=[{"locator": "Main", "text": doc["text"]}],
    )
    result = admin.call(
        f"collections/{collection}/documents",
        {"document": body, "expected_revision": expected},
    )
    return result, version
