"""Loopback event receiver and independent receipt verifier for the v1 hook."""
import argparse
from contextlib import closing
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import sqlite3
import stat
import time
from uuid import UUID

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import (
    Ed25519PrivateKey, Ed25519PublicKey,
)
from jsonschema import Draft202012Validator, FormatChecker, ValidationError

SCHEMA = Path(__file__).resolve().parents[2] / "schemas/event-hook-v1.json"
SPEC = json.loads(SCHEMA.read_text())
VALIDATOR = Draft202012Validator(SPEC, format_checker=FormatChecker())


def frame(kind, at, attempt, digest):
    if str(UUID(attempt)) != attempt or str(int(at)) != str(at):
        raise ValueError("Non-canonical signature headers")
    return f"openemployee:{kind}:v1\n{at}\n{attempt}\n{digest}".encode("ascii")


def check_body(config, body, at, attempt, signature):
    digest = hashlib.sha256(body).hexdigest()
    config.sender.verify(bytes.fromhex(signature), frame("hook", at, attempt, digest))
    message = json.loads(body)
    VALIDATOR.validate(message)
    if message["hook_id"] != str(config.hook):
        raise ValueError("Different hook")
    if message["kind"] == "event" and (
        message["seat_id"] != str(config.seat) or message["event"] not in config.event
    ):
        raise ValueError("Outside the configured subscription")
    return message, digest


def verify(config):
    row = json.loads(config.proof.read_text())
    attempt, at = row["attempt_id"], row["signed_at"]
    message, digest = check_body(
        config, row["body"].encode("utf-8"), at, attempt, row["signature"]
    )
    if digest != row["body_sha256"] or message["kind"] != "event" or message != row["event"]:
        raise ValueError("The displayed event does not match its signed body")
    config.receiver.verify(
        bytes.fromhex(row["receipt"]), frame("receipt", at, attempt, digest)
    )
    print("Verified both signatures for delivery", message["delivery_id"])


def record(db, message, digest):
    # Commit the local inbox before acknowledging. Real consumers must couple
    # their own durable operation to this deduplication decision.
    identity = (message["hook_id"], message["delivery_id"])
    with db:
        db.execute("INSERT OR IGNORE INTO inbox VALUES (?, ?, ?)", (*identity, digest))
        stored = db.execute(
            "SELECT sha256 FROM inbox WHERE hook=? AND delivery=?", identity
        ).fetchone()[0]
        if stored != digest:
            raise ValueError("Delivery ID reused with a different body")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def one(self, name):
        values = self.headers.get_all(name) or []
        if len(values) != 1:
            raise ValueError("Expected exactly one header")
        return values[0]

    def do_POST(self):
        self.connection.settimeout(5)
        try:
            if self.path != "/events" or self.headers.get("Transfer-Encoding"):
                raise ValueError("Expected fixed-size POST /events")
            size = int(self.one("Content-Length"))
            if not 0 < size <= 4096 or self.one("Content-Type") != "application/json":
                raise ValueError("Unexpected payload")
            attempt = self.one("X-OpenEmployee-Attempt")
            at = self.one("X-OpenEmployee-Time")
            if abs(int(time.time()) - int(at)) > 60:
                raise ValueError("Stale attempt")
            body = self.rfile.read(size)
            if len(body) != size:
                raise ValueError("Truncated payload")
            message, digest = check_body(
                self.server.config, body, at, attempt, self.one("X-OpenEmployee-Signature")
            )
            if self.one("Idempotency-Key") != message["delivery_id"]:
                raise ValueError("Idempotency key mismatch")
            if message["kind"] == "event":
                record(self.server.db, message, digest)
            proof = self.server.key.sign(frame("receipt", at, attempt, digest))
        except (ValueError, InvalidSignature, ValidationError, TimeoutError):
            self.send_response(400)
        except sqlite3.Error:
            self.send_response(503)
        else:
            self.send_response(204)
            self.send_header("X-OpenEmployee-Receipt", proof.hex())
        self.end_headers()


def serve(config):
    info = config.key.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
        raise ValueError("Use an owner-only key file")
    with closing(sqlite3.connect(config.ledger)) as db, HTTPServer(("127.0.0.1", config.port), Handler) as server:
        db.execute("CREATE TABLE IF NOT EXISTS inbox (hook TEXT, delivery TEXT, sha256 TEXT, PRIMARY KEY (hook,delivery))")
        server.key = Ed25519PrivateKey.from_private_bytes(config.key.read_bytes())
        server.config, server.db = config, db
        print(f"Listening on http://127.0.0.1:{server.server_port}/events", flush=True)
        server.serve_forever()


def public_key(value):
    return Ed25519PublicKey.from_public_bytes(bytes.fromhex(value))


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="command", required=True)
    init = actions.add_parser("init")
    init.add_argument("key", type=Path)
    listen = actions.add_parser("serve")
    listen.add_argument("--port", type=int, default=9151)
    listen.add_argument("--key", type=Path, required=True)
    listen.add_argument("--ledger", type=Path, required=True)
    proof = actions.add_parser("verify")
    proof.add_argument("--receiver", type=public_key, required=True)
    proof.add_argument("proof", type=Path)
    for command in (listen, proof):
        command.add_argument("--hook", type=UUID, required=True)
        command.add_argument("--seat", type=UUID, required=True)
        command.add_argument("--sender", type=public_key, required=True)
        command.add_argument("--event", action="append", choices=SPEC["$defs"]["event"]["enum"], required=True)
    config = parser.parse_args()
    if config.command == "init":
        key = Ed25519PrivateKey.generate()
        with config.key.open("xb") as dest:
            dest.write(key.private_bytes_raw())
        print(key.public_key().public_bytes_raw().hex())
    elif config.command == "serve":
        serve(config)
    else:
        verify(config)


if __name__ == "__main__":
    main()
