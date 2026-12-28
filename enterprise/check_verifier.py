"""Compare a previously authenticated Enterprise executable with its public issuer settings."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(items):
    obj = dict(items)
    require(len(obj) == len(items), "Duplicate metadata field")
    return obj


def read(path):
    require(path.is_file() and path.stat().st_size <= 65536, "Invalid metadata file")
    data = json.loads(path.read_bytes(), object_pairs_hook=unique)
    require(isinstance(data, dict), "Expected a metadata object")
    return data


def expected(path, *, staging=False):
    record = read(path)
    require(set(record) == {"OPENEMPLOYEE_ENTITLEMENT_KEY_ID", "OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY"},
            "Use only the public application verifier file")
    encoded = record["OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY"]
    require(isinstance(encoded, str) and re.fullmatch(r"[A-Za-z0-9_-]{43}", encoded),
            "Invalid public verification key")
    key = base64.urlsafe_b64decode(encoded + "=")
    require(any(key) and base64.urlsafe_b64encode(key).decode().rstrip("=") == encoded,
            "Expected a canonical Ed25519 key")
    fingerprint = hashlib.sha256(key).hexdigest()
    kid = ("staging-v1-" if staging else "oe-v1-") + fingerprint[:24]
    require(record["OPENEMPLOYEE_ENTITLEMENT_KEY_ID"] == kid, "Public key ID does not match its fingerprint")
    return {"entitlement_key_id": kid, "entitlement_public_key_sha256": fingerprint,
            "issuer": "sourcehat", "audience": "openemployee-enterprise",
            "algorithm": "EdDSA", "type": "openemployee-license+jws", "version": 1}


def check(args, *, staging_against=None):
    # The ordinary command accepts the release prefix only. A staging
    # comparison requires the other public descriptor and an isolated key.
    verifier = expected(args.descriptor, staging=staging_against is not None)
    if staging_against is not None:
        require(not args.build_record, "Staging cannot qualify release provenance")
        production = expected(staging_against)
        require(verifier["entitlement_public_key_sha256"] != production["entitlement_public_key_sha256"],
                "Staging must use a separate verifier")
    binary = args.executable.resolve(strict=True)
    with binary.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    require(digest == args.executable_sha256, "Executable differs from the trusted digest")
    if args.build_record:
        build = read(args.build_record)
        require(build.get("executable_sha256") == digest, "Build record identifies another executable")
        require(re.fullmatch("[0-9a-f]{40}", args.revision or "") and
                build.get("product_revision") == args.revision, "Build record identifies another revision")
        for field in ("entitlement_key_id", "entitlement_public_key_sha256"):
            require(build.get(field) == verifier[field], "Build record identifies another verifier")
    # No database, issuer settings or runtime credentials are inherited.
    probe = subprocess.run([binary, "license", "verifier"], env={}, capture_output=True, timeout=15)
    require(probe.returncode == 0, "No usable embedded verifier")
    actual = json.loads(probe.stdout, object_pairs_hook=unique)
    require(actual == verifier and type(actual["version"]) is int,
            "Embedded verifier differs from the public descriptor or protocol")
    return {**verifier, "executable_sha256": digest, "build_record_compared": bool(args.build_record)}


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--descriptor", required=True, type=Path)
    cli.add_argument("--executable", required=True, type=Path)
    cli.add_argument("--executable-sha256", required=True, help="Previously verified executable digest")
    mode = cli.add_mutually_exclusive_group(required=True)
    mode.add_argument("--build-record", type=Path)
    mode.add_argument("--rehearsal", action="store_true", help="Check the executable only, without release evidence")
    cli.add_argument(
        "--staging-against",
        type=Path,
        help="Compare a staging descriptor against a separate production descriptor; only valid with --rehearsal",
    )
    cli.add_argument("--revision", help="Reviewed private commit (required with --build-record)")
    args = cli.parse_args()
    if bool(args.build_record) != bool(args.revision):
        cli.error("Use --revision and --build-record together")
    if args.staging_against and args.build_record:
        cli.error("Staging verifier comparison cannot qualify release provenance")
    try:
        print(json.dumps(check(args, staging_against=args.staging_against), sort_keys=True))
    except (OSError, subprocess.SubprocessError, ValueError, TypeError) as error:
        cli.exit(1, (str(error) if type(error) is ValueError else "Could not read verifier evidence") + "\n")
