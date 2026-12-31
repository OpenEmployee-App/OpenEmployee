# Identity upgrade and recovery fixture

Run `identity_upgrade.py` from a private working tree with two Linux
Enterprise executables. Use the predecessor immediately before the
term-bound SCIM, OIDC and SAML change (`5f4de50e`) and a candidate with
the same or a newer Core schema. Keep the predecessor in its own checkout.
The driver verifies both embedded test keys and distinct binary hashes.
The predecessor inventory must be an exact prefix of the candidate's,
including every checksum. The driver verifies the installed schema before
and after upgrading and after restoring each archive. It never imports an
operational entitlement.

Use separate private build targets. Set `OE_TEST_TARGET` differently in each
checkout and use the public fixture key from that checkout:

```sh
python3 -B enterprise/tests/installed_recovery.py --public-key
OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY="$OE_TEST_PUBLIC_KEY" \
OPENEMPLOYEE_ENTITLEMENT_KEY_ID=oe-restore-fixture \
  cargo build --locked --offline --manifest-path enterprise/Cargo.toml --target-dir "$OE_TEST_TARGET"
```

`OE_TEST_PUBLIC_KEY` is the output of the first command. Never distribute
these builds. The driver requires the Linux, Bubblewrap, OpenJDK, OpenSSL,
Chrome and Python dependencies of the [SAML browser check](../README.md#saml-20-sign-in)
and matching PostgreSQL client utilities (`pg_dump`, `pg_restore`, `psql`).
Use the disposable Docker PostgreSQL setup from
[fixture_api.py](../../evaluation/fixture_api.py) with a loopback port or replace
`--port "$OE_TEST_PORT"` with `--postgres-socket` for a network-disabled
container with a private PostgreSQL socket directory. Only that directory
is mounted into the service's private namespace for database access. Set
`TMPDIR` to a short private path for Chrome sockets and keep the scratch
directory outside the checkout. Debian's system Playwright may need
`NODE_PATH=/usr/share/nodejs`.

```sh
python3 -B -u enterprise/tests/identity_upgrade.py \
  --previous "$OE_TEST_PREVIOUS/debug/openemployee" \
  --binary "$OE_TEST_TARGET/debug/openemployee" \
  --postgres "$OE_TEST_POSTGRES" --port "$OE_TEST_PORT" \
  --browser "$OE_TEST_CHROME" --directory "$OE_TEST_TMP"
```

For a positive restart control, replace `--previous PATH` with
`--restart-only`. This requires only the candidate and is not upgrade proof.

The fixture holds signed provider callbacks, one-time browser tickets, SCIM
tags and a passkey-confirmed masked request over a process replacement.
It checks ordinary restart, staged renewal and an effective correction. It
restores two distinct archives into separate new databases, verifies local
recovery, rotates the provisioning credential, refreshes membership, and
uses a fresh virtual authenticator to try the old request proof. It resumes
only the synthetic review seat for that last check, without an executor.
All restored seats must finish paused.

A separate employee uses the desk's OpenID sign-in against a second
loopback HTTPS origin. The browser enrolls a virtual user-verifying passkey
from this signed session. A passkey alone must fail. A company sign-in
with the passkey survives the pending renewal, but a correction requires
both factors again. The parent identity, enrollment, signed revision and
session lifetimes are checked, and neither archive may accept the source
browser proof. This is OIDC pairing, not SAML pairing.

Back on the source, the directory client sends a group replacement but
never reads the response. An independent read must see the withdrawal.
The stale version is refused, manual access still works and the test
reconciles the group from a fresh version. The local OpenID provider then
signs the wrong tenant, subject and audience in turn, and disconnects once
during token exchange and once during key retrieval. No session or handoff
may be issued. The administrator still has local access; coming back online
requires a new sign-in, not resubmitting the interrupted callback.

This is a source-built binary and database exercise. It does not qualify a
packaged rollout, production signing, physical hardware or an external IdP.
