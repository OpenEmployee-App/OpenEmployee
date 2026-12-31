#!/usr/bin/env python3
"""Sign an existing Android release pair; never upload or create signing keys."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
OUTPUTS = ROOT / "mobile/android/app/build/outputs"


def private_path(name):
    value = Path(os.environ[name]).resolve(strict=True)
    if value.is_relative_to(ROOT) or not value.is_file() or value.stat().st_mode & 0o077:
        sys.exit(f"{name} must identify a private regular file outside the checkout.")
    return str(value)


def run(*args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE).stdout


def fingerprint(value):
    text = value.replace(":", "").lower()
    if not re.fullmatch("[0-9a-f]{64}", text):
        sys.exit("Expected an independently recorded SHA-256 signing certificate fingerprint.")
    return text


def main():
    os.umask(0o077)
    if len(sys.argv) != 2:
        sys.exit("Usage: python3 sign.py NEW_PRIVATE_OUTPUT_DIRECTORY")
    output = Path(sys.argv[1]).resolve()
    if output.is_relative_to(ROOT) or output.exists():
        sys.exit("Choose a new output directory outside the checkout.")
    apk = OUTPUTS / "apk/release/app-release-unsigned.apk"
    bundle = OUTPUTS / "bundle/release/app-release.aab"
    if not apk.is_file() or not bundle.is_file():
        sys.exit("Build :app:assembleRelease and :app:bundleRelease together first.")
    if run("git","-C",ROOT,"status","--porcelain","--","mobile/android/app",
           "mobile/android/build.gradle.kts","mobile/android/settings.gradle.kts","mobile/android/gradle.properties").strip():
        sys.exit("Build and sign only reviewed Android sources.")
    revision = run("git","-C",ROOT,"rev-parse","HEAD").decode().strip()
    tools = Path(os.environ["ANDROID_HOME"]) / "build-tools/36.0.0"
    alias = os.environ["OE_ANDROID_KEY_ALIAS"]
    store = private_path("OE_ANDROID_STORE")
    password = private_path("OE_ANDROID_PASSWORD_FILE")
    expected = fingerprint(os.environ["OE_ANDROID_CERT_SHA256"])
    auth = ["-keystore", store, "-storepass:file", password]
    certificate = run("keytool", "-exportcert", *auth, "-alias", alias)
    if sha256(certificate).hexdigest() != expected:
        sys.exit("The signing certificate does not match the recorded identity.")
    with TemporaryDirectory(dir=output.parent) as staging:
        root = Path(staging)
        signed = root / "OpenEmployee.apk"
        signed_bundle = root / "OpenEmployee.aab"
        run(tools / "zipalign", "-c", "-P", "16", "4", apk)
        run(tools / "apksigner", "sign", "--ks", store, "--ks-key-alias", alias,
            "--ks-pass", "file:" + password,
            "--out", signed, apk)
        verify = run(tools / "apksigner", "verify", "--print-certs", signed).decode()
        digests = re.findall(r"Signer #\d+ certificate SHA-256 digest: ([a-f0-9]+)", verify)
        if digests != [expected]:
            sys.exit("Unexpected APK signer.")
        run("jarsigner", *auth, "-signedjar", signed_bundle, bundle, alias)
        run("jarsigner", "-verify", "-strict", *auth, signed_bundle, alias)
        records = {"source_revision":revision,"signer_sha256": expected,
                   "files": {item.name: sha256(item.read_bytes()).hexdigest()
                             for item in (signed, signed_bundle)}}
        output.mkdir(mode=0o700)
        for item in (signed, signed_bundle):
            item.replace(output / item.name)
        (output / "manifest.json").write_text(json.dumps(records, indent=2) + "\n")
        print("Verified APK and AAB signatures and recorded checksums.")


if __name__ == "__main__":
    main()
