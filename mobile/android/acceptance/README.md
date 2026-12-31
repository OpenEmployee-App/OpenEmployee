# Android server acceptance

Run on a disposable installation only. This harness rewards neither a
successful HTTP response nor a simulated click: it reads the real fixture
receipt, run state, key lifetime and accepted Android fingerprints.

Use a locally built debug server, two disposable Android API 35 AVDs
named `oe-phone` and `oe-tablet`, and a dedicated Docker PostgreSQL 16
container named `oe-mobile-device-pg`. Give that container a private Unix
socket under `pgsocket` on the build volume, no published ports, database
`postgres`, and role `openemployee`. The server and CLI must use that
same PostgreSQL URL. The test refuses a nonfixture company. It revokes
only the browser session it created. The only notification is posted
locally on the selected AVD; do not start provider delivery during this test.

1. Set `OE_SERVER` to the debug binary, `DATABASE_URL` to that private
   socket and `OE_E2E` to a new mode-0700 folder outside Git. Supply Chrome
   at `/usr/bin/google-chrome`, Python Playwright and Requests, plus JDK 21,
   Gradle 8.13 and Android SDK 36. Use the test devices on emulator ports
   5660 and 5662. Enroll emulator fingerprint 1 using the system Settings
   screen with a disposable screen lock. Leave the test AVDs unlocked.
2. Set `OE_DEVICE_TLS` to a new path under `OE_E2E`. The test-only Gradle
   init file adds a temporary certificate for 127.0.0.1 to the debug
   source set. Never use this init file for a distribution build.
3. Run the steps below from the repository root. Run the server command in
   its own shell and wait for its actual listening message. Do not use
   optimized Python: the harness uses assertions to validate the receipts.

```sh
"$OE_SERVER" fixture-session --token-file "$OE_E2E/setup.session"
"$OE_SERVER" generate-credential-key "$OE_E2E/fixture.key"
"$OE_SERVER" --credential-key-file "$OE_E2E/fixture.key" serve --listen 127.0.0.1:19440
python3 -B mobile/android/acceptance/trust.py "$OE_DEVICE_TLS"
gradle -p mobile/android --init-script "$OE_DEVICE_TLS/debug.init.gradle" :app:assembleDebug :app:assembleDebugAndroidTest
```

Install the generated debug and instrumentation APKs on each test AVD.
Run one device at a time because both use the same loopback HTTPS port
and fixture executor.

```sh
python3 -B mobile/android/acceptance/device.py 5660
python3 -B mobile/android/acceptance/device.py 5662
```

For the optional employee workflow, deploy one supervised fixture employee
named `Avery Bell` with an authorized local model profile, company and seat
budgets, and permission to accept human requests. Leave the live executor
off. Pass `--employee <seat-uuid>` to each command. The test uses the
employee profile to pause, resume and assign work through Android's local
confirmation prompt. The relay drops the assignment response. A signed
status read must recover the same task without resubmitting it. The driver
checks one intake record for that task and five accepted fingerprints
including the original approval and emergency stop.

The host browser handles the real Work Desk confirmation after matching
the device challenge. Only the callback goes back through the Android
intent handler. Every subsequent mobile request is signed by Android
Keystore. A loopback test relay drops a successful approval reply after
the isolated fixture records one verified receipt. The test confirms that
reconnect reads the receipt without approving twice, an emergency stop
fences the child and revoking the parent removes the device key. It also
tests generic notifications using a synthetic data-only RemoteMessage;
this is not external FCM verification or physical-device acceptance.

Keep only sanitized `device-5660.json` and `device-5662.json` as release
evidence. Stop the disposable services, remove temporary sessions and
keys, and rebuild without the Gradle init file before packaging.

## Live Firebase delivery

Use a fresh, dedicated fixture server and database as above, with no other
devices, pending decisions or background delivery worker. Use a Google APIs
AVD named `oe-fcm-phone` on port 5664. Add the matched Firebase resources
from [release preparation](../../RELEASE.md) before building both debug
APKs with the loopback init file. Install them only on this test AVD.
Keep `OE_FCM_TOKEN_FILE` on the host: it points to a temporary mode-0600
OAuth token with Firebase Messaging scope and send access on the selected
project. No Google account login on the emulator is needed.

Each invocation authorizes a new device session, generates a real provider
notification for one synthetic decision, taps it in the Android system
shade, verifies the linked decision and disconnects. No approval is made.
Run sequentially from the checkout, with the same server and test task.

```sh
python3 -B mobile/android/acceptance/fcm.py --project "$OE_FCM_PROJECT" --result "$OE_E2E/foreground.json"
python3 -B mobile/android/acceptance/fcm.py --project "$OE_FCM_PROJECT" --background --result "$OE_E2E/background.json"
```

Retain only the two JSON checks. Never export registration tokens, session
files, private keys or raw emulator logs. An unconfirmed send requires a
delivery review before another attempt. These results cover a Google APIs
emulator and the selected client, not a physical phone or Play distribution.
