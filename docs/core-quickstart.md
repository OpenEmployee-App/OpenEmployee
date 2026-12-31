# OpenEmployee Core

OpenEmployee is a self-hosted Rust platform for handing over ongoing digital
work. A seat owns tasks and commitments, and an agent-worker acts within
authority granted by its human owner.

Try the fixture without model credits or app credentials:

```sh
./scripts/demo.sh --cycle
```

This uses Docker, Compose, Rust 1.97.1, and a disposable Postgres database. The
reference tasks exercise assignment, exact approval, and verified outcomes.
The fixture sends no installation report. Before setting up a company, read
[installation activity](../deploy/activity.md). Release installations send a
required daily check-in. Administrators can turn off human and AI employee
counts. Set `OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT=true` before starting
any API to omit those counts from the start. Task totals default to off.
Offline use does not require successful delivery.

Each demo uses the fixture queue exclusively. If another run or step is
using it, let that finish first. After an interrupted run, start the local
API on the same fixture database and use `openemployee fixture-session`
with `--token-file` and a new private file. Check **Tasks**, receipts and
paused employees before continuing. You can use another disposable database
for a clean demonstration without discarding the original work.

See `fixtures/roles` for example role packs, `schemas` for versioned contracts,
and `deploy/README.md` for installation and backup instructions.
See `deploy/skills.md` for testing and reviewing seat-local methods.
See [model usage and spend](../deploy/README.md#model-usage-and-spend) for
administrator and team-owner dashboards, token metering and pricing.
Use [Add an AI employee](../deploy/README.md#add-an-ai-employee) to choose
a published role, review authority and check a new employee's budget.

## License

Self-host and modify Core for personal use or your own business, including
production, for free. No registration, license key, employee limit or sales
contact is required. You can also provide professional services to a licensed
user. Using this code to offer a competing commercial product, including a
hosted clone or a competing distribution for customers to install, requires
a separate agreement during the first two years. Contact sales@openemployee.app
about those rights.

Under the [Functional Source License 1.1, MIT Future License (FSL-1.1-MIT)](../LICENSE), each version also
becomes available under the MIT License on the second anniversary of its
first availability under FSL. The clock runs separately for each version.
See the release record for dates. The [connector library, public schemas,
role templates and integration examples](../LICENSE-MIT) are MIT from the start.
Enterprise has separate commercial terms and never converts under this grant.
Third-party notices govern their components. See [how to contribute](../CONTRIBUTING.md)
and [how to report a security issue privately](../SECURITY.md).
For Linux x86-64, see the [Rust library index](../crates/app/assets/passkey-notices.txt).
After fetching the locked dependencies, run `python3 -B scripts/check-library-notices.py`
with Python 3.11 or newer. This checks package versions, declared licenses,
archive hashes, notice references and MPL source links. Review actual
upstream permissions and any additional notices when changing dependencies.

## Local checks

The source checkout includes the local exercises named in the deployment
guides. For example, the [gateway exercise](../deploy/gateway.md) uses a
loopback provider, and the [calculation checks](../deploy/calculations.md)
use sample tables. Follow each guide for its optional dependencies.
Run exercises against disposable databases and keep the output outside
the checkout. The installed runtime does not include these scripts.

Core builds without commercial artifacts.
`cargo fmt --all --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`,
and `cargo test --locked --workspace` run local checks. Set `DATABASE_URL`
to a disposable Postgres cluster and use `-- --include-ignored` for the
database and HTTP fixture tests. Keep contributed fixtures synthetic and
exclude secrets and customer data.

On Linux x86-64 with Python 3.12 or newer you can run the same isolated
PostgreSQL checks as CI without installing a database service:

```sh
python3 -B scripts/ci-postgres.py cargo test --locked --workspace -- --include-ignored
```

Run as an ordinary user. The helper downloads a pinned PostgreSQL 16
fixture, checks its SHA-256 and starts a private Unix socket in a temporary
directory. It overrides `DATABASE_URL` only for the requested command and
removes the cluster on exit. For offline checks, supply your own disposable
PostgreSQL instance instead.
