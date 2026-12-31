# Operator companion release preparation

Keep all archives, credentials, private provisioning profiles, real device
logs, review accounts and signing records outside the checkout. Version
the internal package independently of the server. Never replace a previous
store build, public release, or signing record with a qualification build.

## Validate the server and shared contracts

Use an isolated PostgreSQL cluster and private build directories. From the
application checkout:

```sh
cargo fmt --all -- --check
cargo clippy --locked -p openemployee -p openemployee-store --all-targets -- -D warnings
cargo test --locked -p openemployee --lib mobile -- --include-ignored
swift test --package-path mobile/ios
```

The Swift package deliberately tests the shared HTTP contract without a
device SDK. It does not compile the app or prove a working iPhone build.
The SQLx HTTP test uses a seeded company, an ephemeral signing key and
signed requests against the actual router; no APNs or FCM service is called.

## Android phone and tablet

Use JDK 21, Gradle 8.13, Android SDK platform and build tools 36.0.0.
Set `ANDROID_HOME`, `ANDROID_USER_HOME` and `GRADLE_USER_HOME` outside
Git. For push, point `OE_ANDROID_FIREBASE_RES_DIR` to the private Android
resource root with the project's `values/` XML (the Firebase client app
ID, project ID, sender ID and restricted client API key). Never use a
provider service account or its key in the mobile build. Without a Firebase
configuration the alert action is hidden.

Register `app.openemployee.mobile` in the intended Firebase project. Use
the Android **client** download, not the service account. Restrict the
client API key to the app and the correct distribution certificate in
Google Cloud. A local upload key and a Play-installed app can have
different certificate fingerprints. The client resources are readable
inside the APK and confer no authority to send notifications.

```sh
python3 -B mobile/android/firebase_client.py /private/google-services.json \
  --project YOUR_FIREBASE_PROJECT_ID --output /private/new-android-res
export OE_ANDROID_FIREBASE_RES_DIR=/private/new-android-res
```

Use a fresh output directory outside Git. The helper selects exactly one
matching package and checks the sender against the application ID. It
copies no unrelated client, OAuth or server credentials. After enrollment,
confirm that a foreground and background alert each open the authorized
review. Provider acceptance alone does not establish device delivery.

```sh
gradle -p mobile/android --no-daemon :app:lintDebug :app:testDebugUnitTest :app:assembleDebug :app:assembleDebugAndroidTest :app:assembleRelease :app:bundleRelease
gradle -p mobile/android --no-daemon :app:connectedDebugAndroidTest
```

Connect only the intended test devices, including one narrow phone and one
wide tablet. The fixture intercepts HTTP transport, signs with the real
Android Keystore and substitutes its own confirmation callback. A passing
fixture does not prove platform biometric prompts or provider delivery.

For local signing use a PKCS#12 keystore with a single password shared by
the store and signing key. Set `OE_ANDROID_STORE` and
`OE_ANDROID_PASSWORD_FILE` to private files outside the checkout.
Set `OE_ANDROID_KEY_ALIAS` to the intended alias and
`OE_ANDROID_CERT_SHA256` to the certificate fingerprint from the signing
record, independently of the artifact. This verifies alignment, signs APK
and AAB and verifies both against the pinned identity:

```sh
python3 -B mobile/android/sign.py /private/new-android-export
```

Recheck `manifest.json` and install the signed APK on the intended phone and
tablet. Use a fresh package version code for each Play upload. An internal
qualification key proves packaging only. Upload to Play internal testing
only after comparing the certificate with the registered upload identity,
checking the final app-signing certificate, privacy answers and full
device matrix. Keep the track, build number, processing outcome, access
group and verified download hash in the private release record.

## iPhone and iPad

Apple's ITMS-90725 notice changes the upload requirement starting in
April 2027. Before that cutoff, move the release builder to Apple silicon,
use Xcode 27 or newer with the iOS 27 SDK or newer, repeat both simulator
suites, and validate the archive with App Store Connect. Check the SDK in
the exported binary, independently of the minimum iOS deployment target.
Previously accepted builds do not need to be withdrawn for this notice.

For a Work Desk on the local network, test the system Local Network
permission on a physical device. Enter the approved HTTPS address. Confirm
that denying access does not establish a session, then allow access in
Settings and start a new pairing. Never disable certificate validation.

### Offline transfer from Linux

Generate the capsule on the private build volume with XcodeGen 2.49.1
on the preparation host. Use the full reviewed application commit ID.
The builder reads committed blobs only. It stages an explicit list of
Swift sources, tests, resources, build helpers and synthetic contract
fixtures, then adds the four generated Xcode project records. There is no
Git history, general build runner, server binary, signing material, Android
project or provider configuration in the capsule.

```sh
python3 -B mobile/ios/mac_handoff.py --revision FULL_COMMIT_ID /private/OpenEmployee-Apple.pyz
```

Transfer just `OpenEmployee-Apple.pyz` on private removable media. Compare
its SHA-256 with the preparation record through a trusted channel before
opening it. Keep the source capsule private. Do not transfer the checkout,
Mac account, signing keychain, developer account cookies or SSH credentials.

For a disposable macOS guest on an Apple silicon Mac mini, prepare a clean
guest with a supported macOS image, Xcode, accepted Xcode license, Python
3.9+, iOS 17+ phone and tablet simulator runtimes and the selected Xcode
command-line tools. Verify the runtimes are actually available in that guest.
Use a separate standard local account with no personal accounts, signing
identities or secrets. Disable Remote Login, host folders, shared clipboard
and network after setup. Take a clean snapshot. Transfer the reviewed capsule
only; do not expose the Linux installation or attach a general CI runner.
The Mac does not need XcodeGen, package downloads, an agent or a listener.

Run this one command locally on the Mac:

```sh
python3 -I OpenEmployee-Apple.pyz
```

The script checks the inventory, parses Swift, validates the project,
builds the unsigned device target and runs the unit and UI suites on
iPhone and iPad simulators. To select a specific available simulator, set
`OE_APPLE_IPHONE_SIMULATOR` or `OE_APPLE_IPAD_SIMULATOR` to its UDID
on the Mac. A missing or wrong-family selection stops the build. Both
families must pass all named contract, transport, interaction and UI tests
in `ios/package.py`. Check the legacy directory, denied task, navigation
during a decision, malformed receipts, assignment and recovery when the
request, response or subsequent list refresh is lost. The UI tests use
an in-memory desk and a simulated unlock on debug simulators only.
The transport tests exercise the callback, one-time
exchange and signed Work Desk read. They intercept HTTP inside the simulator;
they cannot establish physical network permission or Secure Enclave behavior.
On a resource-constrained Mac, reserve two shut-down simulators, set both
UDIDs and set `OE_APPLE_SERIAL_BOOT=1`. The packager waits for each
simulator to boot and shuts it down before starting the next family, even
on test failure. Already running simulators are left alone.
Only `evidence.json` is for return to the
private release record; logs, device names, result bundles and products
remain private on the Mac. The source digest and capsule digest must match
the Linux record. A `project-only` result checks project wiring without
building. A failed simulator stage can independently record an unsigned
device SDK build. Neither is full platform acceptance.

Some macOS guests cannot run Simulator or attach an iPhone. In that case
use a separate standard, non-administrator account on the physical Mac
mini or laptop with Xcode and both runtimes installed, no access to the
owner's files and no remote login. Rerun the exact capsule locally.
For a physical device test, attach the intended device directly to that
Mac, pair in Xcode and use a development provisioning identity in the
appropriate local account. Simulator results are not physical-device proof.
After copying the small test record out, revert the disposable guest.

### Separate local signing

Use the same verified capsule and its successful unsigned `evidence.json`.
Use a dedicated signing account on the Mac with the correct team, private
Keychain and provisioning profiles already set up. Set `OE_APPLE_TEAM`
locally and supply a new build number. Inspect the matching unsigned build
record before signing. The signer rechecks the capsule, repeats the native
tests, archives locally and verifies bundle, team, signature, build number,
entitlements and device families. No signing key or IPA is returned to
Linux. The build script never uploads to App Store Connect.

For automatic provisioning, set both `ASC_KEY_ID` and `ASC_ISSUER_ID` on
the signing Mac. Xcode uses the team key at
`~/.appstoreconnect/private_keys/AuthKey_<KEY_ID>.p8`. It must be a
private, regular file owned by the signing user, without other hard links.
Never put the key contents in arguments or environment variables. Leave
both identifiers unset to use locally provisioned signing instead.

For an existing App Store distribution identity, set both
`OE_APPLE_DISTRIBUTION_SHA1` (the 40-character certificate fingerprint
shown by Keychain Access) and `OE_APPLE_PROFILE` (the installed profile
name). The helper uses that identity during archive and export, skips
automatic provisioning and checks the exported certificate against the
embedded App Store profile. The private key stays in the Mac keychain.

```sh
python3 -I OpenEmployee-Apple.pyz --sign /private/unsigned/evidence.json --build 2 --push
```

Omit `--push` if APNs is not provisioned. Return only the new
`evidence.json` with the IPA hash. The number above is an example.

### Direct build from a private source checkout

Use macOS, an App Store-supported Xcode version with iOS 17+ simulators,
XcodeGen 2.38+, Python 3.9+ and the Apple Developer team's provisioned
signing identities. Use a new destination outside the repository. The
helper runs app and UI tests on both simulator classes, writes separate
result bundles and optionally archives and verifies a local TestFlight
export. It does not upload. Only an archive with both team key identifiers
configured requests provisioning updates.

```sh
python3 -B mobile/ios/package.py /private/new-simulator-results
python3 -B mobile/ios/package.py /private/new-testflight-export --archive --push
```

For the second command set `OE_APPLE_TEAM` and a fresh positive
`OE_APPLE_BUILD`. The app identifier is `app.openemployee.mobile`.
The `--push` flag requires APNs for this identifier and a matching
distribution profile. Omit it to leave private alerts hidden. For a
development device with APNs, enable the `MOBILE_PUSH` Swift condition and
the project's `Notifications.entitlements` on the app target in Debug.
Use the Xcode-generated scheme to build and run on the paired iPhone and
iPad with the approved team. TestFlight must use a distribution profile,
the production push entitlement when present and both device families.
Verify Apple's processing state, selected internal group, privacy summary,
export compliance and actual installation separately from the local IPA.

## Device acceptance

Record platform, device family, OS, build, exact application/server
revisions, test profile, expected and actual results, evidence location
and remaining limitations. Use non-customer fixtures and a trusted test
origin. Keep live provider tests distinct from local tests.

For a local HTTPS server, allow Local Network access when prompted.
Browser access and the app's permission are separate. Only the one-time
pairing request waits for connectivity. If the app reports that pairing
failed, check the server address, network permission and certificate.
If it reports that Work Desk could not open, check the signed desk read.
Start a fresh sign-in after a lost exchange; never reuse its callback.
Record the failing stage and response status, not the URL, codes or keys.

1. Sign in using the ordinary browser or passkey, compare the code and deny
   an unrelated challenge. Cancel and re-pair. Confirm an untrusted origin
   and a changed callback cannot establish a device.
2. Open an authorized review link with and without an active sign-in. Deny
   a different person's private task. Inspect argument, destination and
   digest-bound decision; change the proposal and verify stale action refusal.
3. Cancel and then complete device authentication. Perform exactly one
   approval. Interrupt the response, reconnect and confirm one receipt.
   Verify an unconfirmed decision is never silently replayed.
4. Inspect an active team, its owner, spend and waits. Confirm emergency
   stop and check server-side fencing. Verify completed runs lose the action.
   Read a handoff, browser sign-in state, citation, commitment and outcome.
5. In airplane mode confirm that only stale counts remain after a failed
   refresh. Restore connectivity, revoke the parent session and verify
   cached content and the signing key are cleared on rejection or expiry.
6. Opt into alerts, test a foreground and background notification on each
   enabled production channel, verify generic lock-screen text and exact
   task readback. Disconnect, revoke access and verify no further dispatch.
7. From Work and an employee profile, assign a task with non-ASCII
   instructions. Check the reopened task, requester and exact text.
   Disconnect once before submission and once after server acceptance.
   Refresh Work and verify the original request created at most one
   assignment. A missing reply must not block unrelated decisions.
8. Pause and resume a supervised employee. Test a stale revision, denied
   item, revoked device, and a legacy directory without mobile controls.
   Change tabs while a decision is pending. Confirm its message never
   follows navigation or reappears on return.
9. Check VoiceOver/TalkBack, keyboard-only selection, large text, portrait,
   landscape and split layouts. Check both cold launch and a resumed app.
   Inspect the synthetic desk screenshots as well as the accessibility
   tree: tabs must leave both decision buttons visible and tappable.
   Check a long change at large text size. Scroll the confirmation,
   inspect the exact arguments and cancel without acting. Repeat with
   a fresh proposal. Withhold the list refresh after a receipt, switch
   to People, then return to Work. Only the offline indicator should remain.

## Internal listing and privacy worksheet

**Listing name:** OpenEmployee. **Subtitle:** Your company's Work Desk.
**Category:** Business. **Support:** https://openemployee.app/.
**Short description:** Assign tasks, supervise employees and review decisions from Work Desk.

**Description:** Connect to your company's self-hosted OpenEmployee server.
Assign a task and check its progress. Open an employee's profile to see
their work, or pause and resume an employee you supervise. Review proposed
changes, receipts, team spending and handoffs. Confirm sensitive actions
with device unlock. If you lose the connection, refresh Work to check
the original request without sending it again. A compatible company
server and sign-in are required. Your company controls your access.

**Review notes:** Supply a short-lived invitation to a dedicated synthetic
review installation privately through the store review process. Include a
sample review and active run and instructions to confirm the browser code.
Do not send an administrator credential or an employee/customer database.
Capture current phone and tablet screenshots from synthetic accounts only.

| Data | Destination and purpose | Retention and store disclosure |
| --- | --- | --- |
| Account and device identifiers | Company server authorizes requests; public device key binds a short session. | Account-linked functionality. Revocation ends access; device rows are removed on disconnect, parent revocation or cleanup. |
| Task titles and instructions, employee controls, decisions, task references, searches | Company server records assignments, retrieves authorized records and verifies the exact action. | Account-linked functionality. Work and audit retention follow company policy; search content retention depends on company configuration. |
| Notification token and opaque task reference | Optional: company server, APNs or Firebase Messaging routes a generic alert. | Token stored sealed by the server, route tied to the device session. Verify provider retention and SDK disclosures for the exact build. |
| Biometric or device credential | Platform user-presence API only. | App receives success or refusal; biometric samples and unlock secrets never reach the server. |

No advertising or cross-app tracking is implemented. Confirm the final
privacy policy URL, company contact, deletion/access process, encryption
declarations, Apple privacy report, third-party SDK disclosures and Google
Data Safety answers against the exact signed package and deployment.
Complete each store's review and independently verify availability before
claiming distribution. OpenEmployee™ is a trademark of MCP Capital, LLC.
