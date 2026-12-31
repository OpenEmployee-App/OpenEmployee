# Google Play internal testing

The Android ID is `app.openemployee.mobile`. Create a free Business app
named OpenEmployee in the existing company Play Console account. Upload
only to Internal testing. Keep a release in draft until the intended
test accounts, license terms and privacy answers have been reviewed.
This flow does not require a billing subscription, a cloud runner or a
Firebase project.

## Prepare the next bundle

Start from a clean, reviewed Android checkout with the toolchain specified
in [the release guide](../RELEASE.md). Use a different, strictly increasing
`operatorVersionCode` for each upload. Do not include the device test
init script in this build. Leave `OE_ANDROID_FIREBASE_RES_DIR` unset for
the no-provider build; the notification opt-in action stays hidden.

Use the private upload identity, not a qualification keystore. Set
`OE_ANDROID_STORE`, `OE_ANDROID_KEY_ALIAS`, `OE_ANDROID_PASSWORD_FILE`
and `OE_ANDROID_CERT_SHA256` locally as documented in the release guide.
Keep the password file and keystore separate, confidential and outside
Git. Do not transfer either with the bundle. Download Google's
`bundletool-all-1.18.3.jar` from the official google/bundletool release;
the preparation tool checks its SHA-256 before running it.

```sh
gradle -p mobile/android -PoperatorVersionCode=1 clean :app:lintDebug :app:testDebugUnitTest :app:assembleRelease :app:bundleRelease
python3 -B mobile/android/sign.py /private/new-signed
python3 -B mobile/android/prepare_play.py /private/new-signed /private/new-internal --bundletool /private/bundletool-all-1.18.3.jar --version-code 1
```

The handoff includes only the validated AAB, the **public** upload
certificate, release notes and a digest record. Validation checks the
application ID, target SDK, version code, upload certificate, signed
contents, backup restrictions and absence of the debug trust fixture.
Keep any adjacent locally signed APK private. A local package install
does not establish Play installation or Play signing proof.

## Console steps

1. Confirm the account and new app identity. In Play App Signing select
   the Google-managed app signing key. The AAB's upload identity is
   separate from the key that signs the APKs installed by testers.
2. Select Internal testing, define the authorized tester list and create
   a draft. Upload only `OpenEmployee.aab`. Supply the public certificate
   if the Console requests it, and compare the displayed upload SHA-256
   with `release.json`. Record the distinct Play app-signing certificate
   separately.
3. Use the supplied release notes and the listing and privacy worksheet
   in the release guide. Confirm the actual privacy/support URLs and
   information requested for this account in Console. Do not describe
   the test as a public listing or offer unverified push delivery.
4. When the internal release is authorized, confirm Play processing and
   installation through the tester opt-in link. Verify package name,
   version code, signer, tested phone/tablet variants and upgrade from
   the previous Play-signed package. Record these results privately
   without sharing account details, invitation URLs or tester identities.
5. For a later FCM-enabled build, register this application ID with
   Firebase and provide the matching Android client resources. Register
   the **Play app-signing** fingerprint when binding Play-installed apps
   to provider access. Keep provider OAuth credentials on the server only.
   Test a deliberately authorized notification and record actual receipt
   separately from the local synthetic notification scenario.

A private upload-key reset is a Play Console operation. Losing the upload
key does not transfer custody of the Google-managed app-signing key. Never
replace the established upload certificate merely to get a local build.
