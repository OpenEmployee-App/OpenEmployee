"""Entrypoint of the offline source capsule. No account, network or runner needed."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path, PurePosixPath
import platform
import plistlib
import re
import secrets
import shutil
import stat
import subprocess
import sys
from xml.etree import ElementTree
import zipfile


def stage(archive_path, folder):
    with zipfile.ZipFile(archive_path) as archive:
        names = archive.namelist()
        if len(names) != len(set(names)) or len(names) > 40 or any(
                info.file_size > 1_048_576 or not stat.S_ISREG(info.external_attr >> 16)
                for info in archive.infolist()):
            raise ValueError("Unexpected file type, size or duplicate source")
        raw = archive.read("source.json")
        manifest = json.loads(raw)
        if not re.fullmatch("[a-f0-9]{40}", manifest["revision"]):
            raise ValueError("Invalid revision")
        if set(names) != set(manifest["files"]) | {"source.json"}:
            raise ValueError("Unexpected capsule contents")
        for name, digest in manifest["files"].items():
            body = archive.read(name)
            if sha256(body).hexdigest() != digest:
                raise ValueError("Source integrity check failed")
            if name == "__main__.py":
                continue
            path = PurePosixPath(name)
            if (not name.startswith(("mobile/ios/", "mobile/contracts/v1/")) or ".." in path.parts
                    or str(path) != name or "\\" in name):
                raise ValueError("Unexpected source path")
            target = folder / path
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as file:
                file.write(body)
        return {"revision": manifest["revision"], "source_sha256": sha256(raw).hexdigest(),
                "capsule_sha256": sha256(archive_path.read_bytes()).hexdigest()}


def verify_project(ios):
    project = ios / "OpenEmployee.xcodeproj"
    pbx = (project / "project.pbxproj").read_text()
    plist = plistlib.loads((ios / "Generated/Info.plist").read_bytes())
    scheme = ElementTree.parse(project / "xcshareddata/xcschemes/OpenEmployee.xcscheme")
    targets = {ref.get("BlueprintName") for ref in scheme.findall(".//TestableReference/BuildableReference")}
    if targets != {"OpenEmployeeTests", "OpenEmployeeUITests"}:
        raise ValueError("The shared scheme must run both test targets")
    if (plist["CFBundleURLTypes"][0]["CFBundleURLSchemes"] != ["openemployee"]
            or not plist.get("NSFaceIDUsageDescription")
            or not plist.get("NSLocalNetworkUsageDescription")
            or 'TARGETED_DEVICE_FAMILY = "1,2";' not in pbx
            or "PRODUCT_BUNDLE_IDENTIFIER = app.openemployee.mobile;" not in pbx):
        raise ValueError("Incorrect app identifier, device families or sign-in declaration")
    for path in ios.glob("*/**/*.swift"):
        if path.name + " in Sources" not in pbx:
            raise ValueError("Missing app or test source")
    for name in ["PrivacyInfo.xcprivacy", "Assets.xcassets", "desk.fixture.json", "task.fixture.json"]:
        if name + " in Resources" not in pbx:
            raise ValueError("Missing resource")


def current_tests(counts):
    return (isinstance(counts, dict) and set(counts) == {"iPhone", "iPad"}
            and all(type(value) is int and 21 <= value < 10000 for value in counts.values()))


def require_evidence(path, source):
    evidence = json.loads(path.read_bytes())
    if (any(evidence.get(key) != value for key, value in source.items())
            or evidence.get("status") != "tested" or not current_tests(evidence.get("tests"))
            or evidence.get("signed") is not False or evidence.get("submitted") is not False):
        raise ValueError("Use successful unsigned test evidence for this exact capsule")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, help="New private output folder; defaults to Library/Developer/OpenEmployee")
    parser.add_argument("--project-only", action="store_true", help="Validate project generation without the Apple SDK")
    parser.add_argument("--sign", type=Path, metavar="EVIDENCE", help="Separately archive after successful unsigned tests")
    parser.add_argument("--build", help="New positive Apple build number, required only for signing")
    parser.add_argument("--push", action="store_true", help="Include the APNs entitlement when signing")
    args = parser.parse_args()
    if args.sign:
        if args.project_only or not re.fullmatch("[1-9][0-9]*", args.build or ""):
            parser.error("Use --sign with --build and a fresh positive build number.")
        if not re.fullmatch("[A-Z0-9]{10}", os.environ.get("OE_APPLE_TEAM", "")):
            parser.error("Set OE_APPLE_TEAM locally on the signing Mac.")
    elif args.push or args.build:
        parser.error("Use --push and --build only with --sign.")
    if platform.system() != "Darwin" and not args.project_only:
        parser.error("Native compilation requires macOS and Xcode.")
    os.umask(0o077)
    output = (args.output or Path.home() / "Library/Developer/OpenEmployee" / secrets.token_hex(8)).resolve()
    output.mkdir(mode=0o700, parents=True)
    source = stage(Path(sys.argv[0]).resolve(), output / "source")
    if args.sign:
        require_evidence(args.sign, source)
    result = dict(source, status="failed", signed=False, submitted=False)
    ios = output / "source/mobile/ios"
    builds = output / "build"
    message = "project"
    try:
        with (output / "build.log").open("wb") as log:
            def run(*cmd):
                subprocess.run(cmd, check=True, cwd=ios, stdout=log, stderr=subprocess.STDOUT)

            verify_project(ios)
            run("swiftc", "-frontend", "-parse", *sorted(ios.glob("Sources/*.swift")),
                *sorted(ios.glob("Tests/*.swift")), *sorted(ios.glob("UITests/*.swift")))
            if args.project_only:
                result["status"] = "project-only"
            else:
                message = "device-sdk"
                if not all(shutil.which(item) for item in ["xcrun", "xcodebuild", "codesign"]):
                    raise ValueError("Missing native SDK tools")
                options = ["--generated"]
                if args.sign:
                    options.append("--archive")
                    os.environ["OE_APPLE_BUILD"] = args.build
                    if args.push:
                        options.append("--push")
                run(sys.executable, "-I", str(ios / "package.py"), builds, *options)
                counts = json.loads((builds / "tests.json").read_bytes())
                if not current_tests(counts):
                    raise ValueError("Missing test results")
                result.update(status="tested", tests=counts)
                if args.sign:
                    message = "signing"
                    signed = json.loads((builds / "manifest.json").read_bytes())
                    if (signed["bundle"] != "app.openemployee.mobile" or signed["build"] != args.build
                            or signed["submitted"] is not False or signed["push"] != args.push
                            or not re.fullmatch("[0-9a-f]{64}", signed["sha256"])):
                        raise ValueError("Unexpected exported identity")
                    result.update(status="archived", signed=True, build=args.build,
                                  push=args.push, ipa_sha256=signed["sha256"])
    except (OSError, ValueError, subprocess.CalledProcessError, KeyError):
        if (builds / "unsigned-sdk-build.ok").is_file():
            result["unsigned_sdk_build"] = True
            message = "signing" if args.sign and (builds / "tests.json").is_file() else "simulators"
        result.update(status="failed", stage=message)
    evidence = output / "evidence.json"
    evidence.write_text(json.dumps(result, indent=2) + "\n")
    print("Result:", result["status"])
    print("Share only:", evidence)
    if result["status"] == "failed":
        raise SystemExit("Check the private build log on this machine. In a VM, simulator access may be unavailable.")


if __name__ == "__main__":
    main()
