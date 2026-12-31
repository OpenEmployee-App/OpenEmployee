#!/usr/bin/env python3
"""Run the iPhone/iPad checks, then optionally archive/export without uploading."""
import argparse
from contextlib import contextmanager
from hashlib import sha1, sha256
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
from tempfile import TemporaryDirectory

IOS = Path(__file__).resolve().parent
BUNDLE = "app.openemployee.mobile"
REQUIRED_CASES = frozenset({
    "DeviceAPITests/testBrowserPairingThenSignedDeskRequest()",
    "DeviceAPITests/testInvalidCallbackAndFailedExchangeNeverReplay()",
    "OperatorModelTests/testDecisionsMatchTheExactVisibleProposal()",
    "OperatorModelTests/testEmergencyStopBoundToActiveRunAndRevision()",
    "OperatorModelTests/testHTTPSOriginAndCallbackBinding()",
    "OperatorModelTests/testOfflineSnapshotContainsNoTaskIDsNamesOrDecisions()",
    "OperatorModelTests/testPairingRequiresAFutureExpiryAndCapsLocalAccess()",
    "OperatorModelTests/testSignInFailuresIdentifyTheStageWithoutLeakingPrivateData()",
    "OperatorUITests/testExplicitHTTPSOriginRequiredBeforeSignIn()",
    "OperatorModelTests/testAssignmentRequiresCurrentCapabilityAndBoundedInput()",
    "OperatorModelTests/testReviewPreservesDestinationAndEveryTypedChange()",
    "DeskInteractionTests/testDeniedTaskKeepsDeskAndOtherTasksReadable()",
    "DeskInteractionTests/testLateConfirmationCannotFollowNavigation()",
    "DeskInteractionTests/testLostAssignmentResponseChecksStatusWithoutReplay()",
    "DeskInteractionTests/testMissingAssignmentDoesNotBlockIndependentDecisions()",
    "DeskInteractionTests/testAcceptedAssignmentSurvivesFailedDeskRead()",
    "DeskInteractionTests/testMalformedDecisionReceiptIsNotSuccess()",
    "DeskInteractionTests/testLegacyEmployeeIsReadableAndRefreshInvalidatesDetail()",
    "OperatorUITests/testDeniedWorkDoesNotBlankTheListAndDecisionStaysInItsTab()",
    "OperatorUITests/testLargeTextKeepsTheLastRowAndReviewActionsReachable()",
    "OperatorUITests/testAssignFromEmployeeProfileAndReopenWork()",
})


def run(*args, capture=False):
    return subprocess.run(args, check=True, cwd=IOS, stdout=subprocess.PIPE if capture else None).stdout


def provisioning(directory, key_id, issuer):
    """Allow Xcode to use a local team key without reading it in this script."""
    if not key_id and not issuer:
        return []
    if not re.fullmatch(r"[A-Z0-9]{10}", key_id) or not re.fullmatch(
            r"[a-fA-F0-9]{8}(?:-[a-fA-F0-9]{4}){3}-[a-fA-F0-9]{12}", issuer):
        raise SystemExit("Set both App Store Connect identifiers on the signing Mac.")
    path = directory / f"AuthKey_{key_id}.p8"
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
            or info.st_nlink != 1 or info.st_mode & 0o077):
        raise SystemExit("Use a private, unlinked App Store Connect key owned by the signing user.")
    return ["-allowProvisioningUpdates", "-authenticationKeyPath", str(path),
            "-authenticationKeyID", key_id, "-authenticationKeyIssuerID", issuer]


def signing_options(team, identity, profile):
    options = {"method": "app-store-connect", "destination": "export", "teamID": team,
               "signingStyle": "automatic", "manageAppVersionAndBuildNumber": False}
    if not identity and not profile:
        return [], options
    if (not re.fullmatch(r"[0-9A-Fa-f]{40}", identity)
            or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9 ._-]{0,119}", profile)
            or profile != profile.strip()):
        raise SystemExit("Set a distribution certificate fingerprint and an installed App Store profile name.")
    options.update(signingStyle="manual", signingCertificate=identity.upper(),
                   provisioningProfiles={BUNDLE: profile})
    return ["CODE_SIGN_STYLE=Manual", "CODE_SIGN_IDENTITY=" + identity.upper(),
            "PROVISIONING_PROFILE_SPECIFIER=" + profile], options


def check_profile(profile, signing_certificate, options, team):
    # Xcode identifies a distribution identity by its certificate's SHA-1 fingerprint.
    if (profile.get("Name") != options["provisioningProfiles"][BUNDLE]
            or profile.get("ProvisionedDevices") or profile.get("ProvisionsAllDevices")
            or signing_certificate not in profile.get("DeveloperCertificates", [])
            or sha1(signing_certificate).hexdigest().upper() != options["signingCertificate"]
            or profile.get("Entitlements", {}).get("application-identifier") != team + "." + BUNDLE):
        raise SystemExit("The exported profile or certificate does not match the selected App Store identity.")


def destinations(devices, settings):
    for family in ("iPhone", "iPad"):
        requested = settings.get("OE_APPLE_" + family.upper() + "_SIMULATOR")
        kind = "com.apple.CoreSimulator.SimDeviceType." + family + "-"
        available = [(tuple(int(value) for value in runtime.split("iOS-")[-1].split("-")), device)
                     for runtime, entries in devices.items() if "iOS-" in runtime
                     for device in entries if device.get("deviceTypeIdentifier", "").startswith(kind)
                     and device.get("isAvailable", False) and (requested is None or device["udid"] == requested)]
        if not available or max(version for version, _ in available) < (17,):
            raise SystemExit(f"Choose an available iOS 17 or later {family} simulator.")
        _, device = max(available, key=lambda pair: pair[0])
        yield family, "platform=iOS Simulator,id=" + device["udid"]


@contextmanager
def simulator(family, destination, settings):
    """Boot only an explicitly reserved simulator; never stop a shared device."""
    if settings.get("OE_APPLE_SERIAL_BOOT") != "1":
        yield
        return
    udid = settings.get("OE_APPLE_" + family.upper() + "_SIMULATOR", "")
    if not udid or destination != "platform=iOS Simulator,id=" + udid:
        raise SystemExit("Serial boot needs an explicit simulator ID for each family.")
    # 'boot' must succeed before cleanup is armed. An already-booted simulator
    # may belong to another build on this Mac.
    run("xcrun", "simctl", "boot", udid)
    try:
        run("xcrun", "simctl", "bootstatus", udid)
        yield
    finally:
        run("xcrun", "simctl", "shutdown", udid)


def test_counts(summary, tests):
    passed = summary.get("passedTests")
    if (summary.get("result") != "Passed" or type(passed) is not int or passed < len(REQUIRED_CASES)
            or passed != summary.get("totalTestCount") or summary.get("failedTests") != 0
            or summary.get("skippedTests") != 0):
        raise SystemExit("Expected a complete passing contract and UI suite.")
    # A green summary can omit an entire test target from the scheme.
    pending = list(tests.get("testNodes", []))
    seen = set()
    while pending:
        node = pending.pop()
        pending.extend(node.get("children", []))
        if node.get("nodeType") == "Test Case":
            name = node.get("nodeIdentifier")
            if node.get("result") != "Passed" or not name or name in seen:
                raise SystemExit("Expected a single passing result for each simulator test.")
            seen.add(name)
    if len(seen) != passed or not REQUIRED_CASES.issubset(seen):
        raise SystemExit("Missing a required operator contract or sign-in UI test.")
    return passed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="New private output folder outside the repository")
    parser.add_argument("--archive", action="store_true", help="Also export an App Store Connect package")
    parser.add_argument("--push", action="store_true", help="Include the APNs entitlement and opt-in setting")
    parser.add_argument("--generated", action="store_true", help="Use the project staged in the source capsule")
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    if output.is_relative_to(IOS.parents[1]) or output.exists():
        parser.error("Choose a fresh private directory outside Git.")
    team, number = os.getenv("OE_APPLE_TEAM", ""), os.getenv("OE_APPLE_BUILD", "")
    if args.archive and (not re.fullmatch("[A-Z0-9]{10}", team) or not re.fullmatch("[1-9][0-9]*", number)):
        parser.error("Set OE_APPLE_TEAM and a fresh positive OE_APPLE_BUILD for export.")
    output.mkdir(mode=0o700)
    if not args.generated:
        run("xcodegen", "generate", "--spec", "project.yml")
    base = ["xcodebuild", "-project", "OpenEmployee.xcodeproj", "-scheme", "OpenEmployee",
            "-derivedDataPath", str(output / "DerivedData"),
            "-disableAutomaticPackageResolution", "-skipPackageUpdates"]
    run(*base, "-destination", "generic/platform=iOS", "-configuration", "Release",
        "CODE_SIGNING_ALLOWED=NO", "CODE_SIGNING_REQUIRED=NO", "build")
    (output / "unsigned-sdk-build.ok").touch()
    counts = {}
    devices = json.loads(run("xcrun", "simctl", "list", "devices", "available", "--json", capture=True))["devices"]
    for family, destination in destinations(devices, os.environ):
        result = output / (family + ".xcresult")
        with simulator(family, destination, os.environ):
            run(*base, "-destination", destination, "-resultBundlePath", result,
                "-parallel-testing-enabled", "NO", "test")
        summary = json.loads(run("xcrun", "xcresulttool", "get", "test-results", "summary",
                                 "--path", result, capture=True))
        tests = json.loads(run("xcrun", "xcresulttool", "get", "test-results", "tests",
                               "--path", result, capture=True))
        counts[family] = test_counts(summary, tests)
    (output / "tests.json").write_text(json.dumps(counts, indent=2) + "\n")
    if not args.archive:
        return
    manual, options = signing_options(team, os.getenv("OE_APPLE_DISTRIBUTION_SHA1", ""),
                                      os.getenv("OE_APPLE_PROFILE", ""))
    auth = [] if manual else provisioning(Path.home() / ".appstoreconnect/private_keys",
                                          os.getenv("ASC_KEY_ID", ""), os.getenv("ASC_ISSUER_ID", ""))
    archive = output / "OpenEmployee.xcarchive"
    settings = ["DEVELOPMENT_TEAM=" + team, "CURRENT_PROJECT_VERSION=" + number, *manual]
    if args.push:
        settings.extend(["CODE_SIGN_ENTITLEMENTS=Notifications.entitlements",
                         "SWIFT_ACTIVE_COMPILATION_CONDITIONS=$(inherited) MOBILE_PUSH"])
    run(*base, "-destination", "generic/platform=iOS", "-configuration", "Release",
        "-archivePath", archive, *auth, *settings, "archive")
    export = output / "ExportOptions.plist"
    export.write_bytes(plistlib.dumps(options))
    run("xcodebuild", "-exportArchive", "-archivePath", archive, "-exportOptionsPlist", export,
        "-exportPath", output / "TestFlight", *auth)
    ipa, = (output / "TestFlight").glob("*.ipa")
    with TemporaryDirectory(dir=output) as extracted:
        run("ditto", "-x", "-k", ipa, extracted)
        app, = (Path(extracted) / "Payload").glob("*.app")
        run("codesign", "--verify", "--deep", "--strict", app)
        info = plistlib.loads((app / "Info.plist").read_bytes())
        entitlements = plistlib.loads(run("codesign", "-d", "--entitlements", "-", "--xml", app, capture=True))
        if manual:
            prefix = Path(extracted) / "signer"
            run("codesign", "-d", "--extract-certificates=" + str(prefix), app)
            profile = plistlib.loads(run("security", "cms", "-D", "-i", app / "embedded.mobileprovision",
                                         capture=True))
            check_profile(profile, (Path(extracted) / "signer0").read_bytes(), options, team)
        if (info.get("CFBundleIdentifier") != BUNDLE or info.get("CFBundleVersion") != number
                or set(info.get("UIDeviceFamily", [])) != {1, 2}
                or not info.get("NSLocalNetworkUsageDescription")
                or not info.get("NSFaceIDUsageDescription")
                or entitlements.get("com.apple.developer.team-identifier") != team
                or entitlements.get("application-identifier") != team + "." + BUNDLE
                or entitlements.get("get-task-allow", False)
                or (not args.push and "aps-environment" in entitlements)
                or (args.push and entitlements.get("aps-environment") != "production")):
            raise SystemExit("Exported app identity, device families, build or entitlements do not match.")
    record = {"file": ipa.name, "sha256": sha256(ipa.read_bytes()).hexdigest(),
              "bundle": BUNDLE, "build": number, "push": args.push, "submitted": False}
    (output / "manifest.json").write_text(json.dumps(record, indent=2) + "\n")


if __name__ == "__main__":
    main()
