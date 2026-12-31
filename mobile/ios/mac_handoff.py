#!/usr/bin/env python3
"""Build a deterministic, offline Apple source capsule from a reviewed revision."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory
import zipfile

ROOT = Path(__file__).resolve().parents[2]
FILES = (
    "ios/project.yml",
    "ios/package.py",
    "ios/Package.swift",
    "ios/Notifications.entitlements",
    "ios/Sources/DeviceAPI.swift",
    "ios/Sources/OperatorContract.swift",
    "ios/Sources/OperatorModel.swift",
    "ios/Sources/OpenEmployeeApp.swift",
    "ios/Tests/DeviceAPITests.swift",
    "ios/Tests/OperatorModelTests.swift",
    "ios/UITests/OperatorUITests.swift",
    "ios/Resources/PrivacyInfo.xcprivacy",
    "ios/Resources/Assets.xcassets/Contents.json",
    "ios/Resources/Assets.xcassets/AppIcon.appiconset/Contents.json",
    "ios/Resources/Assets.xcassets/AppIcon.appiconset/OpenEmployee.png",
    "ios/Resources/Assets.xcassets/OpenEmployeeMark.imageset/Contents.json",
    "ios/Resources/Assets.xcassets/OpenEmployeeMark.imageset/mark.svg",
    "contracts/v1/desk.fixture.json",
    "contracts/v1/task.fixture.json",
    "contracts/v1/offline.fixture.json",
    "contracts/v1/operator-companion.json",
    "contracts/v1/offline-policy.json",
)


def snapshot(revision):
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("Use the complete reviewed Git commit ID.")
    if subprocess.check_output(["git", "cat-file", "-t", revision], cwd=ROOT).strip() != b"commit":
        raise ValueError("Expected a commit, not an arbitrary Git object.")
    files = {}
    for name in (*FILES, "ios/run_apple.py"):
        path = "mobile/" + name
        entry = subprocess.check_output(["git", "ls-tree", revision, "--", path], cwd=ROOT)
        if not entry.startswith((b"100644 blob ", b"100755 blob ")):
            raise ValueError(f"Expected a committed regular file: {path}")
        raw = subprocess.check_output(["git", "cat-file", "blob", revision + ":" + path], cwd=ROOT)
        if len(raw) > 1_048_576:
            raise ValueError(f"Unexpectedly large source: {path}")
        files["__main__.py" if name == "ios/run_apple.py" else path] = raw
    return files


def generate_project(files, parent):
    # Include only the four derived project records. The isolated Mac needs
    # just its existing Python and Xcode installation, not a package manager.
    generator = shutil.which("xcodegen")
    if generator is None:
        raise ValueError("Install XcodeGen on the preparation host.")
    with TemporaryDirectory(dir=parent) as temporary:
        stage = Path(temporary)
        for name, body in files.items():
            path = stage / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)
        ios = stage / "mobile/ios"
        subprocess.run([generator, "generate", "--spec", str(ios / "project.yml")],
                       stdout=subprocess.DEVNULL, check=True)
        for name in ("Generated/Info.plist", "OpenEmployee.xcodeproj/project.pbxproj",
                     "OpenEmployee.xcodeproj/project.xcworkspace/contents.xcworkspacedata",
                     "OpenEmployee.xcodeproj/xcshareddata/xcschemes/OpenEmployee.xcscheme"):
            body = (ios / name).read_bytes()
            if any(term in body for term in (str(stage).encode(), b"PBXShellScriptBuildPhase",
                                             b"XCRemoteSwiftPackageReference", b"ExecutionAction")):
                raise ValueError("Unexpected project build action or non-portable path.")
            files["mobile/ios/" + name] = body


def write_archive(output, revision, files):
    manifest = {"revision": revision, "files": {name: sha256(raw).hexdigest() for name, raw in files.items()}}
    inventory = json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()
    with zipfile.ZipFile(output, "x") as archive:
        for name, raw in sorted({**files, "source.json": inventory}.items()):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100600 << 16
            archive.writestr(entry, raw)
    return {"revision": revision, "sha256": sha256(output.read_bytes()).hexdigest(),
            "source_sha256": sha256(inventory).hexdigest(), "file_count": len(files)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True, help="Exact reviewed private application commit ID")
    parser.add_argument("output", type=Path, help="New .pyz outside Git on the private build volume")
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    if output.is_relative_to(ROOT) or output.exists() or output.suffix != ".pyz":
        parser.error("Choose a new .pyz outside the checkout.")
    try:
        files = snapshot(args.revision)
        generate_project(files, output.parent)
        result = write_archive(output, args.revision, files)
    except ValueError as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
