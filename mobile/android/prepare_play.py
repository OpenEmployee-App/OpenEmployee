#!/usr/bin/env python3
"""Validate a signed operator App Bundle and stage only internal-track upload material."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import ssl
import subprocess
from tempfile import TemporaryDirectory
from xml.etree import ElementTree
from zipfile import ZipFile

APP = "app.openemployee.mobile"
BUNDLETOOL = "a099cfa1543f55593bc2ed16a70a7c67fe54b1747bb7301f37fdfd6d91028e29"
ROOT = Path(__file__).resolve().parents[2]
ANDROID = "{http://schemas.android.com/apk/res/android}"


def require(value, message):
    if not value:
        raise SystemExit(message)


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def run(*args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("signed", type=Path, help="Private export from sign.py")
    parser.add_argument("output", type=Path, help="New upload-only directory outside Git")
    parser.add_argument("--bundletool", type=Path, required=True, help="Official bundletool-all-1.18.3.jar")
    parser.add_argument("--version-code", type=int, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    require(not output.is_relative_to(ROOT) and not output.exists(), "Choose a new output outside Git.")
    require(digest(args.bundletool) == BUNDLETOOL, "Unexpected bundletool version or digest.")
    source = args.signed / "OpenEmployee.aab"
    signed = json.loads((args.signed / "manifest.json").read_text())
    expected = os.environ["OE_ANDROID_CERT_SHA256"].replace(":", "").lower()
    require(signed["signer_sha256"] == expected and digest(source) == signed["files"][source.name],
            "Signed export and recorded upload identity do not match.")
    revision = signed.get("source_revision","")
    require(re.fullmatch("[a-f0-9]{40}", revision), "Missing build source revision.")
    require(run("git","-C",ROOT,"cat-file","-t",revision).strip() == b"commit", "Unknown build revision.")
    command = ["java","-jar",args.bundletool]
    run(*command, "validate", "--bundle=" + str(source))
    manifest = ElementTree.fromstring(run(*command,"dump","manifest","--bundle=" + str(source),"--module=base"))
    require(manifest.get("package") == APP, "Unexpected Android application identifier.")
    require(manifest.get(ANDROID+"versionCode") == str(args.version_code), "Wrong Play version code.")
    require(manifest.find("uses-sdk").get(ANDROID+"targetSdkVersion") == "36", "Unexpected target SDK.")
    android = manifest.find("application")
    require(android.get(ANDROID+"allowBackup") == "false" and android.get(ANDROID+"usesCleartextTraffic") == "false"
            and android.get(ANDROID+"debuggable", "false") == "false" and android.get(ANDROID+"testOnly", "false") == "false"
            and android.get(ANDROID+"networkSecurityConfig") is None, "Unexpected release permissions or trust settings.")
    with ZipFile(source) as bundle:
        require(not any(re.search(r"(?i)(?:loopback|device_check|\.fixture\.json|\.jks$|\.p12$|\.pem$|\.keystore$|google-services\.json$|service[-_]?account[^/]*\.json$)", name)
                        for name in bundle.namelist()), "Unexpected fixture or credential material.")
    pem = run("keytool","-printcert","-rfc","-jarfile",source).decode()
    certs = re.findall("-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", pem, flags=re.S)
    require(len(certs) == 1 and sha256(ssl.PEM_cert_to_DER_cert(certs[0])).hexdigest() == expected,
            "Unexpected bundle signer.")
    with TemporaryDirectory(dir=output.parent) as temporary:
        directory = Path(temporary)
        # Trust only the pinned public upload certificate when verifying the
        # self-signed JAR. The truststore and private key are never exported.
        certificate = directory/"upload-certificate.pem"
        certificate.write_text(certs[0]+"\n")
        trust = directory/"verify.p12"
        run("keytool","-importcert","-noprompt","-alias","pinned","-file",certificate,"-keystore",trust,
            "-storepass","public-cert-only")
        run("jarsigner","-verify","-strict","-keystore",trust,"-storepass","public-cert-only",source,"pinned")
        output.mkdir(mode=0o700)
        shutil.copyfile(certificate,output/certificate.name)
        shutil.copyfile(source,output/source.name)
        require(digest(output/source.name) == digest(source),"Bundle copy mismatch.")
    release = {"track":"internal","published":False,"submitted":False,
               "applicationId":APP,"versionCode":args.version_code,
               "versionName":manifest.get(ANDROID+"versionName"),"targetSdk":36,
               "revision":revision,"upload_certificate_sha256":expected,
               "bundle_sha256":digest(source),"bundletool_sha256":BUNDLETOOL}
    (output / "release.json").write_text(json.dumps(release,indent=2)+"\n")
    (output / "en-US.txt").write_text("Use Work Desk on your Android phone or tablet. Review decisions, "
        "inspect evidence, follow team progress and confirm emergency stops. "
        "Requires your company's OpenEmployee installation and HTTPS sign-in.\n")
    print("Verified internal-track upload bundle. No upload performed.")


if __name__ == "__main__":
    main()
