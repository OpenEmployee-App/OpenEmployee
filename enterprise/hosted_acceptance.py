"""Offline PAY02 / KEY01 rehearsal. Never contacts a hosted site or reads issuer settings."""
import argparse
import base64
from contextlib import contextmanager
from datetime import datetime
from hashlib import sha256
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import tempfile
from uuid import UUID, uuid4

from check_verifier import check, require, unique


def run(argv, *, env=None, data=None, reject=False):
    result = subprocess.run(argv, env=env, input=data, capture_output=True, timeout=90)
    if reject:
        require(result.returncode == 1 and not result.stdout, "Unexpected license import result")
        return result.stderr
    require(result.returncode == 0, "Rehearsal command failed: " + Path(argv[0]).name)
    return result.stdout


def comparable(status):
    # Each observation samples the clock. Compare every count and the complete entitlement state.
    del status["seat_coverage"]["observed_at"]
    return status


def handoff(args):
    """Only the private staging manifest can identify a hosted test."""
    require(args.manifest.stat().st_size <= 65536, "Oversized staging manifest")
    raw = args.manifest.read_bytes()
    require(sha256(raw).hexdigest() == args.manifest_sha256, "Unexpected staging manifest")
    metadata = json.loads(raw, object_pairs_hook=unique)
    require(isinstance(metadata, dict) and metadata.get("environment") == "staging"
            and metadata.get("organization") == str(args.organization)
            and type(metadata.get("revision")) is int and metadata["revision"] > 0,
            "Unexpected staging environment, installation or revision")
    require(metadata.get("files") == {"current.jws": args.current_sha256,
                                      "application-verifier.json": args.descriptor_sha256},
            "Handoff does not identify these exact files")
    return metadata


class Lab:
    def __init__(self, args, scratch):
        self.scratch = scratch
        self.args = args
        require(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]+", args.postgres), "Expected a fixture container")
        port = run(["docker", "port", args.postgres, "5432/tcp"]).strip()
        require(port == f"127.0.0.1:{args.port}".encode(), "Expected the isolated loopback database")
        self.public = check(argparse.Namespace(descriptor=args.production_descriptor,
                            executable=args.comparison_binary, executable_sha256=args.comparison_sha256,
                            build_record=None))
        self.comparison = args.comparison_binary.resolve(strict=True)

    def sql(self, command, *options, data=None):
        return run(["docker", "exec", "-i", self.args.postgres, command, "-U", "openemployee", *options],
                   data=data)

    @contextmanager
    def fresh(self):
        database = "oe_hosted_" + uuid4().hex
        self.sql("createdb", database)
        try:
            yield database
        finally:
            self.sql("dropdb", database)

    def app_env(self, database):
        return {"TMPDIR": str(self.scratch), "PATH": os.environ["PATH"], "DATABASE_URL":
                f"postgres://openemployee:openemployee_fixture@127.0.0.1:{self.args.port}/{database}"}

    def app(self, database, binary, *command, reject=False):
        return run([binary, *command], env=self.app_env(database), reject=reject)

    def status(self, db, binary):
        return comparable(json.loads(self.app(db, binary, "license", "status")))

    def recovered_operator(self, db, binary, status):
        admin = UUID(self.sql("psql", "-XAt", "-d", db, "-c",
                              "SELECT id FROM principals WHERE kind='admin'").decode().strip())
        token = self.scratch / (uuid4().hex + ".session")
        self.app(db, binary, "recovery-session", "--administrator", str(admin), "--token-file", token)
        with subprocess.Popen([binary, "serve", "--listen", "127.0.0.1:0"], cwd=self.scratch,
                              env=self.app_env(db), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
            try:
                require(select.select([process.stdout], [], [], 30)[0], "Local service did not start")
                match = re.search(rb"127\.0\.0\.1:(\d+)$", process.stdout.readline().strip())
                require(match, "Expected a loopback listener")
                headers = {"authorization": "Bearer " + token.read_text().strip()}
                token.unlink()
                for route, code in [("session", 200), ("enterprise/license", 200),
                                    ("enterprise/supervision", 200 if status["state"] == "active" else 402)]:
                    client = HTTPConnection("127.0.0.1", int(match[1]), timeout=10)
                    try:
                        client.request("GET", "/api/v1/" + route, headers=headers)
                        response = client.getresponse()
                        require(response.status == code, "Unexpected access after local recovery")
                        if route == "session":
                            require(json.load(response)["id"] == str(admin), "Unexpected operator")
                        if route == "enterprise/license":
                            require(comparable(json.load(response)) == status, "Recovered status differs from CLI")
                    finally:
                        client.close()
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGINT)
                    try:
                        process.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        process.kill()

    def bootstrap(self, db):
        token = self.scratch / (uuid4().hex + ".session")
        self.app(db, self.comparison, "bootstrap", "--company", "Synthetic activation check",
                 "--administrator", "Synthetic operator", "--token-file", token)
        token.unlink()
        status = self.status(db, self.comparison)
        require(status["state"] == "unlicensed", "Bootstrap already has a license")
        return status["organization_id"]

    def term(self, name, expected_id):
        path, digest = getattr(self.args, name), getattr(self.args, name + "_sha256")
        require(path.is_file() and not path.is_symlink() and not path.stat().st_mode & 0o077
                and not path.parent.stat().st_mode & 0o077 and path.stat().st_size <= 8192,
                "Use a private sandbox download in a private directory")
        raw = path.read_bytes()
        require(sha256(raw).hexdigest() == digest, "Unexpected sandbox download checksum")
        pieces = raw.strip().split(b".")
        require(len(pieces) == 3 and all(re.fullmatch(rb"[A-Za-z0-9_-]+", part) for part in pieces),
                "Expected a compact JWS")
        # This only restricts the handoff. The product independently checks the signature and claims.
        header, claims = (json.loads(base64.urlsafe_b64decode(part + b"=="), object_pairs_hook=unique)
                          for part in pieces[:2])
        kid = header.get("kid") if isinstance(header, dict) else None
        identity_ok = (isinstance(kid, str) and kid.startswith("preview-")) if name == "preview" else kid == expected_id
        require(identity_ok
                and isinstance(claims, dict) and claims.get("organization_id") == str(self.args.organization),
                "Unexpected signing identity or synthetic organization")
        dest = self.scratch / (name + ".jws")
        dest.write_bytes(raw)
        return dest

    def refuse(self, db, binary, path, reason):
        before = self.status(db, binary)
        error = self.app(db, binary, "license", "import", path, reject=True)
        require(reason in error.lower(), "Import failed for an unexpected reason")
        require(self.status(db, binary) == before, "Rejected import changed installed terms")

    def verify(self):
        args = self.args
        self.manifest = handoff(args) if args.manifest else None
        require(sha256(args.descriptor.read_bytes()).hexdigest() == args.descriptor_sha256,
                "Staging descriptor checksum changed")
        args.build_record = None
        key = check(args, staging_against=args.production_descriptor)
        binary = args.executable.resolve(strict=True)
        snapshot = (args.directory / "blank-installation.dump").read_bytes()
        require(sha256(snapshot).hexdigest() == args.snapshot_sha256, "Unexpected installation backup")
        summary = {"comparison": self.public, "staging": key, "organization": str(args.organization),
                   "snapshot_sha256": args.snapshot_sha256, "release_qualified": False}
        with self.fresh() as db:
            self.sql("pg_restore", "--no-owner", "--no-privileges", "--exit-on-error", "-d", db, data=snapshot)
            blank = self.status(db, binary)
            require(blank["organization_id"] == str(args.organization) and blank["state"] == "unlicensed"
                    and blank == self.status(db, self.comparison), "Wrong or nonempty synthetic installation")
            self.recovered_operator(db, binary, blank)
            summary["blank_recovery"] = True
            if args.preview:
                preview = self.term("preview", None)
                for build in (binary, self.comparison):
                    self.refuse(db, build, preview, b"invalid entitlement")
                summary["preview_refused_by_both"] = args.preview_sha256
            if args.current:
                self.exercise(db, binary, key["entitlement_key_id"], summary)
        return summary

    def exercise(self, db, binary, kid, summary):
        args = self.args
        files = {name: self.term(name, kid) for name in ("current", "renewal") if getattr(args, name)}
        with self.fresh() as other:
            require(self.bootstrap(other) != str(args.organization), "Expected distinct installations")
            for path in files.values():
                self.refuse(db, self.comparison, path, b"invalid entitlement")
                self.refuse(other, binary, path, b"different organization")
        if "renewal" in files:
            first = comparable(json.loads(self.app(db, binary, "license", "import", files["renewal"])))
            require(first["state"] == "pending" and first["effective"] is None, "Expected a future renewal")
            self.recovered_operator(db, binary, first)
        active = comparable(json.loads(self.app(db, binary, "license", "import", files["current"])))
        current, pending = active["effective"], active["pending"]
        require(active["state"] == "active" and current["organization_id"] == str(args.organization),
                "Current term did not activate")
        if self.manifest:
            require(self.manifest["revision"] == current["revision"]
                    and all(self.manifest[k].endswith("Z")
                            and datetime.fromisoformat(self.manifest[k]) == datetime.fromisoformat(current[k])
                            for k in ("valid_from", "valid_until")),
                    "Imported revision or UTC interval differs from the handoff")
            summary["verified_current_manifest_sha256"] = args.manifest_sha256
        if "renewal" in files:
            require(pending == first["pending"] and pending["license_id"] == current["license_id"]
                    and pending["revision"] == current["revision"] + 1
                    and current["valid_until"] == pending["valid_from"], "Inconsistent renewal or series")
        for path in files.values():
            require(comparable(json.loads(self.app(db, binary, "license", "import", path))) == active,
                    "Repeat import changed the active or pending term")
        corrupted = self.scratch / "altered.jws"
        corrupted.write_bytes(files["current"].read_bytes().strip() + b"x")
        self.refuse(db, binary, corrupted, b"invalid entitlement")
        self.recovered_operator(db, binary, active)
        require(self.status(db, binary) == active, "Restart changed the installed terms")
        summary.update({"staging_import": True, "revision": current["revision"],
                        "pending_revision": pending["revision"] if pending else None,
                        "file_sha256": {name: sha256(path.read_bytes()).hexdigest() for name, path in files.items()},
                        "wrong_organization_refused": True, "comparison_refused": True,
                        "corrupt_refused": True, "repeat_preserved": True, "operator_recovered": True})

    def prepare(self):
        # The installation identity comes from the product, never from a supplied term.
        with self.fresh() as db:
            organization = self.bootstrap(db)
            snapshot = self.sql("pg_dump", "-Fc", "--no-owner", db)
        with (self.args.directory / "blank-installation.dump").open("xb") as fp:
            fp.write(snapshot)
        return {"synthetic_organization_id": organization, "snapshot_sha256": sha256(snapshot).hexdigest(),
                "comparison": self.public, "hosted_import": False}


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--directory", required=True, type=Path)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--port", required=True, type=int)
    cli.add_argument("--production-descriptor", required=True, type=Path)
    cli.add_argument("--comparison-binary", required=True, type=Path)
    cli.add_argument("--comparison-sha256", required=True)
    commands = cli.add_subparsers(dest="action", required=True)
    commands.add_parser("prepare")
    verify = commands.add_parser("verify")
    verify.add_argument("--organization", required=True, type=UUID)
    verify.add_argument("--snapshot-sha256", required=True)
    verify.add_argument("--descriptor", required=True, type=Path)
    verify.add_argument("--descriptor-sha256", required=True)
    verify.add_argument("--executable", required=True, type=Path)
    verify.add_argument("--executable-sha256", required=True)
    verify.add_argument("--manifest", type=Path, help="Pin the hosted staging handoff to the current term")
    verify.add_argument("--manifest-sha256")
    for name in ("current", "renewal", "preview"):
        verify.add_argument("--" + name, type=Path)
        verify.add_argument("--" + name + "-sha256")
    args = cli.parse_args()
    if args.action == "verify":
        if bool(args.manifest) != bool(args.manifest_sha256) or (args.manifest and not args.current):
            cli.error("A hosted manifest requires its digest and the current file")
        if args.renewal and not args.current:
            cli.error("Provide the current term together with its renewal")
        if any(bool(getattr(args, name)) != bool(getattr(args, name + "_sha256"))
               for name in ("current", "renewal", "preview")):
            cli.error("Pin each sandbox file and its SHA-256 together")
    os.umask(0o077)
    try:
        args.directory = args.directory.resolve(strict=True)
        require(not args.directory.is_relative_to(Path(__file__).resolve().parents[1])
                and not args.directory.stat().st_mode & 0o077, "Use a private directory outside Git")
        with tempfile.TemporaryDirectory(dir=args.directory) as scratch:
            lab = Lab(args, Path(scratch))
            result = lab.prepare() if args.action == "prepare" else lab.verify()
        print(json.dumps(result, sort_keys=True))
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, AttributeError) as error:
        cli.exit(1, (str(error) if type(error) is ValueError else "Rehearsal input or operation failed") + "\n")


if __name__ == "__main__":
    main()
